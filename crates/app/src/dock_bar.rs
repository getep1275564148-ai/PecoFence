//! Built-in Liquid Glass Dock Bar plugin (`PecoFence.DockBar`).
//!
//! Standalone, toggleable plugin controlled from「设置 › 小工具」(`tools.dockEnabled`), with its
//! own persisted pin list (`<config_dir>\dock.json`) decoupled from `config.json`.
//!
//! Capabilities:
//! - Unified Liquid Glass material matching normal folder fences + live Wallpaper Engine frames
//! - Rock-steady capsule + gentle in-place `1.24x` icon magnification driven by damped springs
//!   (0% idle CPU — timer stops cleanly as soon as springs, bounces, and bin gulp settle)
//! - True macOS-style icon drag: lift & reorder freely inside Dock, or drag >44 DIP outside to unpin
//! - Free Dock bar repositioning via end grab handles / blank capsule / Alt+drag with magnetic
//!   centerline snap guide ("已居中") + lock toggle (`dock_locked`) to prevent accidental moves
//! - Optional merged Soft Recycle Bin at the right/bottom end (`dock_merge_recycle_bin`), with
//!   smart OLE drag-drop routing (drop on bin -> SoftBinTrash + 420 ms liquid gulp; drop on apps -> pin)

use crate::anchor::AnchorCell;
use crate::commands::{Command, CommandQueue};
use crate::fence_window::{BackdropMode, BackdropSets, FenceContext, LiveFrames};
use pecofence_core::model::DockEdge;
use pecofence_platform::dragdrop::{
    self, DragPoint, DropEffect, DropHandler, DropTargetRegistration, IDataObject,
};
use pecofence_platform::filedialog;
use pecofence_platform::shell;
use pecofence_platform::tray::PopupMenu;
use pecofence_platform::window::{
    self, ClassOptions, StandardCursor, Window, WindowBuilder, WindowClass, style,
};
use pecofence_platform::{HWND, POINT, RECT, monitors, msg};
use pecofence_render::backdrop::Image;
use pecofence_render::dock_ui::{
    DockBinDraw, DockDragVisual, DockItemDraw, DockLayout, DockOverlayState, DockRenderer,
};
use pecofence_render::gpu_glass::GpuGlass;
use pecofence_render::soft_bin_ui::{SoftBinLook, TileGlassBackdrop};
use pecofence_render::{BitmapCache, DesktopWindowTarget, Panel, RenderStack};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_core::Result;

pub const DOCK_BAR_CLASS: &str = "PecoFence.DockBar";
const TIMER_DOCK_ANIM: usize = 81;
const ANIM_INTERVAL_MS: u32 = 12;
const BOUNCE_DURATION: Duration = Duration::from_millis(280);
const BIN_GULP_DURATION: Duration = Duration::from_millis(420);
const EDGE_MARGIN_DIP: f32 = 8.0;
const REMOVE_THRESHOLD_DIP: f32 = 44.0;
const CENTER_SNAP_DIP: f32 = 18.0;
const EDGE_SNAP_DIP: f32 = 16.0;
const WM_NCHITTEST: u32 = 0x0084;
const HTCLIENT: isize = 1;
const HTTRANSPARENT: isize = -1;

/// One pinned application / shortcut / folder stored in `<config_dir>\dock.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DockEntry {
    pub name: String,
    pub path: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DockStore {
    #[serde(default)]
    items: Vec<DockEntry>,
}

/// Configuration passed into [`DockBar`] from `settings.tools`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DockConfig {
    pub edge: DockEdge,
    pub icon_size: u16,
    pub magnify: bool,
    pub topmost: bool,
    pub locked: bool,
    pub custom_pos: Option<[i32; 2]>,
    pub merge_recycle_bin: bool,
}

#[derive(Clone, Copy, Default)]
struct Spring1D {
    value: f32,
    velocity: f32,
}

impl Spring1D {
    fn snap(&mut self, value: f32) {
        self.value = value;
        self.velocity = 0.0;
    }

    fn step(&mut self, target: f32, dt: f32, omega: f32, zeta: f32) -> bool {
        let dt = dt.clamp(0.001, 0.05);
        let h = dt * 0.5;
        for _ in 0..2 {
            let accel =
                -omega * omega * (self.value - target) - 2.0 * zeta * omega * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }
        if (self.value - target).abs() < 0.0015 && self.velocity.abs() < 0.02 {
            self.value = target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

#[derive(Clone, Copy)]
enum DragAction {
    Item {
        index: usize,
        start_screen: POINT,
        active: bool,
        removing: bool,
    },
    Bar {
        start_screen: POINT,
        win_origin: (i32, i32),
        moved: bool,
        snapped_center: bool,
    },
    BinPress,
}

struct DockView {
    hwnd: HWND,
    panel: Panel,
    stack: Rc<RenderStack>,
    renderer: DockRenderer,
    gpu_glass: GpuGlass,
    bitmaps: Rc<RefCell<BitmapCache>>,
    backdrops: Rc<BackdropSets>,
    live_frames: Rc<LiveFrames>,
    look: SoftBinLook,
    cfg: DockConfig,
    store_path: PathBuf,
    entries: Vec<DockEntry>,
    icons: HashMap<String, Image>,
    bounces: Vec<Option<Instant>>,
    hover_spring: Spring1D,
    cursor_spring: Spring1D,
    cursor_target_main: Option<f32>,
    last_tick: Instant,
    layout: DockLayout,
    dpi: u32,
    win_w_px: i32,
    win_h_px: i32,
    pointer_in: bool,
    cursor_dip: Option<(f32, f32)>,
    hovered_idx: Option<usize>,
    bin_hovered: bool,
    bin_count: usize,
    bin_hot_drop: bool,
    bin_gulp_started: Option<Instant>,
    grip_hover: bool,
    drag: Option<DragAction>,
    hot_drop: bool,
    drop_slot: Option<usize>,
    anim_running: bool,
}

impl DockView {
    fn key_for(path: &str) -> String {
        format!("dock:{}", path.to_ascii_lowercase())
    }

    fn load_icon_if_needed(&mut self, path: &str) {
        let key = Self::key_for(path);
        if self.icons.contains_key(&key) {
            return;
        }
        let p = Path::new(path);
        if let Ok(img) = shell::shell_image(p, 96, true) {
            self.icons.insert(
                key,
                Image {
                    width: img.width,
                    height: img.height,
                    bgra: img.bgra,
                },
            );
        }
    }

    fn ensure_all_icons(&mut self) {
        let paths: Vec<String> = self.entries.iter().map(|e| e.path.clone()).collect();
        for p in paths {
            self.load_icon_if_needed(&p);
        }
    }

    fn save_entries(&self) {
        if let Some(parent) = self.store_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let store = DockStore {
            items: self.entries.clone(),
        };
        match serde_json::to_string_pretty(&store) {
            Ok(json) => {
                if let Err(e) = std::fs::write(&self.store_path, json) {
                    tracing::warn!(error = %e, path = %self.store_path.display(), "failed to save dock.json");
                }
            }
            Err(e) => tracing::warn!(error = %e, "failed to serialize dock.json"),
        }
    }

    fn sync_vectors(&mut self) {
        self.bounces.resize(self.entries.len(), None);
    }

    fn bounce_values(&mut self) -> (Vec<f32>, bool) {
        let mut out = Vec::with_capacity(self.bounces.len());
        let mut any = false;
        for slot in &mut self.bounces {
            if let Some(started) = *slot {
                let t = (started.elapsed().as_secs_f32() / BOUNCE_DURATION.as_secs_f32())
                    .clamp(0.0, 1.0);
                if t >= 1.0 {
                    *slot = None;
                    out.push(0.0);
                } else {
                    any = true;
                    out.push((t * std::f32::consts::PI).sin());
                }
            } else {
                out.push(0.0);
            }
        }
        (out, any)
    }

    fn bin_gulp_progress(&mut self) -> (f32, bool) {
        let Some(started) = self.bin_gulp_started else {
            return (0.0, false);
        };
        let t = (started.elapsed().as_secs_f32() / BIN_GULP_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        if t >= 1.0 {
            self.bin_gulp_started = None;
            (0.0, false)
        } else {
            (t, true)
        }
    }

    fn effective_hover_alpha(&self) -> f32 {
        if self.cfg.magnify {
            self.hover_spring.value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn active_cursor_main(&self) -> Option<f32> {
        if self.effective_hover_alpha() > 0.001 && self.cursor_target_main.is_some() {
            Some(self.cursor_spring.value)
        } else {
            None
        }
    }

    fn bin_screen_rect(&self) -> RECT {
        let wr = window::window_rect(self.hwnd);
        let Some(br) = self.layout.bin_rect else {
            return wr;
        };
        let scale = self.dpi.max(96) as f32 / 96.0;
        RECT {
            left: wr.left + (br.left * scale).round() as i32,
            top: wr.top + (br.top * scale).round() as i32,
            right: wr.left + (br.right * scale).round() as i32,
            bottom: wr.top + (br.bottom * scale).round() as i32,
        }
    }

    fn recompute_layout_and_resize(&mut self) {
        self.sync_vectors();
        let (bounces, _) = self.bounce_values();
        let alpha = self.effective_hover_alpha();
        let cur_m = self.active_cursor_main();
        let layout = DockLayout::compute(
            self.cfg.edge,
            f32::from(self.cfg.icon_size),
            self.entries.len(),
            alpha,
            cur_m,
            &bounces,
            self.cfg.locked,
            self.cfg.merge_recycle_bin,
        );
        let probe = self.cfg.custom_pos.unwrap_or([0, 0]);
        let mon = monitor_at(probe[0], probe[1]);
        let dpi = mon.as_ref().map(|m| m.dpi.max(96)).unwrap_or(96);
        let scale = dpi as f32 / 96.0;
        let new_w = (layout.win_w * scale).ceil().max(1.0) as i32;
        let new_h = (layout.win_h * scale).ceil().max(1.0) as i32;
        let work = mon.as_ref().map(|m| m.work_area).unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        });
        let margin = (EDGE_MARGIN_DIP * scale).round() as i32;

        let (x, y) = if let Some([cx, cy]) = self.cfg.custom_pos {
            let old_w = self.win_w_px.max(1);
            let old_h = self.win_h_px.max(1);
            let adj_x = cx - (new_w - old_w) / 2;
            let adj_y = cy - (new_h - old_h) / 2;
            let (fx, fy) = clamp_to_work(adj_x, adj_y, new_w, new_h, work);
            self.cfg.custom_pos = Some([fx, fy]);
            (fx, fy)
        } else {
            calc_dock_origin(self.cfg.edge, work, new_w, new_h, margin)
        };

        let size_changed = new_w != self.win_w_px || new_h != self.win_h_px || dpi != self.dpi;
        self.dpi = dpi;
        self.layout = layout;
        if size_changed {
            self.win_w_px = new_w;
            self.win_h_px = new_h;
            let _ = self.panel.resize(new_w, new_h);
        }
        move_dock_window(self.hwnd, x, y, new_w, new_h, self.cfg.topmost);
    }

    fn want_magnify(&self) -> bool {
        self.cfg.magnify
            && self.pointer_in
            && !self.hot_drop
            && !self.bin_hot_drop
            && !self.grip_hover
            && !matches!(
                self.drag,
                Some(DragAction::Item { active: true, .. } | DragAction::Bar { .. })
            )
            && (!self.entries.is_empty() || self.cfg.merge_recycle_bin)
    }

    fn ensure_anim_timer(&mut self) {
        if !self.anim_running {
            self.anim_running = true;
            self.last_tick = Instant::now();
            window::set_timer(self.hwnd, TIMER_DOCK_ANIM, ANIM_INTERVAL_MS);
        }
    }

    fn update_pointer_state(&mut self, x: f32, y: f32) {
        self.cursor_dip = Some((x, y));
        let horizontal = matches!(self.cfg.edge, DockEdge::Bottom | DockEdge::Top);
        let main_coord = if horizontal { x } else { y };
        self.grip_hover = !self.cfg.locked && self.layout.hit_grip(x, y);
        let over_items = self.layout.hit_dock(x, y) && !self.grip_hover;

        if over_items {
            if self.hover_spring.value < 0.02 || self.cursor_target_main.is_none() {
                self.cursor_spring.snap(main_coord);
            }
            self.cursor_target_main = Some(main_coord);
        }

        if self.grip_hover {
            self.hovered_idx = None;
            self.bin_hovered = false;
        } else if self.cfg.merge_recycle_bin && self.layout.hit_bin(x, y) {
            self.hovered_idx = None;
            self.bin_hovered = true;
        } else {
            self.bin_hovered = false;
            self.hovered_idx = self.layout.hit_item(x, y);
        }
        if self.cfg.magnify {
            self.ensure_anim_timer();
        }
    }

    fn tick_anim(&mut self) {
        self.sync_vectors();
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;

        let target_alpha = if self.want_magnify() { 1.0 } else { 0.0 };
        let alpha_moving = self.hover_spring.step(target_alpha, dt, 16.0, 0.96);

        let mut cursor_moving = false;
        if let Some(target_c) = self.cursor_target_main {
            cursor_moving = self.cursor_spring.step(target_c, dt, 28.0, 1.0);
        }
        if !alpha_moving && self.hover_spring.value <= 0.001 {
            self.cursor_target_main = None;
        }

        let (bounces, bouncing) = self.bounce_values();
        let (_, gulping) = self.bin_gulp_progress();
        let alpha = self.effective_hover_alpha();
        let cur_m = self.active_cursor_main();
        self.layout = DockLayout::compute(
            self.cfg.edge,
            f32::from(self.cfg.icon_size),
            self.entries.len(),
            alpha,
            cur_m,
            &bounces,
            self.cfg.locked,
            self.cfg.merge_recycle_bin,
        );
        if let Some((x, y)) = self.cursor_dip {
            if self.grip_hover {
                self.hovered_idx = None;
                self.bin_hovered = false;
            } else if self.cfg.merge_recycle_bin && self.layout.hit_bin(x, y) {
                self.hovered_idx = None;
                self.bin_hovered = true;
            } else {
                self.bin_hovered = false;
                self.hovered_idx = self.layout.hit_item(x, y);
            }
        }
        self.draw();

        if !alpha_moving && !cursor_moving && !bouncing && !gulping && self.anim_running {
            self.anim_running = false;
            window::kill_timer(self.hwnd, TIMER_DOCK_ANIM);
        }
    }

    fn draw(&mut self) -> bool {
        let dpi = self.dpi;
        let scale = dpi as f32 / 96.0;
        let wr = window::window_rect(self.hwnd);
        let screen_rect = [wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top];
        let wallpaper = self.backdrops.for_mode(BackdropMode::Acrylic).clone();
        let live_frames = self.live_frames.clone();
        let live = live_frames
            .under((screen_rect[0], screen_rect[1], screen_rect[2], screen_rect[3]))
            .map(|f| f.glass(scale));
        let bitmaps_rc = self.bitmaps.clone();

        let (bin_gulp_t, _) = self.bin_gulp_progress();
        let (pressed_idx, hidden_idx, drag_visual_info, dragging_bar, snapped_center, bin_pressed) =
            match self.drag {
                Some(DragAction::Item {
                    index,
                    active: false,
                    ..
                }) => (Some(index), None, None, false, false, false),
                Some(DragAction::Item {
                    index,
                    active: true,
                    removing,
                    ..
                }) => (None, Some(index), Some((index, removing)), false, false, false),
                Some(DragAction::Bar {
                    moved,
                    snapped_center,
                    ..
                }) => (None, None, None, moved, snapped_center, false),
                Some(DragAction::BinPress) => (None, None, None, false, false, true),
                None => (None, None, None, false, false, false),
            };

        let keys: Vec<String> = self.entries.iter().map(|e| Self::key_for(&e.path)).collect();
        let items: Vec<DockItemDraw<'_>> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| DockItemDraw {
                key: &keys[i],
                label: &e.name,
                icon: self.icons.get(&keys[i]),
                hovered: self.hovered_idx == Some(i),
                pressed: pressed_idx == Some(i),
                hidden_for_drag: hidden_idx == Some(i),
            })
            .collect();

        let drag_visual = drag_visual_info.and_then(|(idx, removing)| {
            let e = self.entries.get(idx)?;
            let k = keys.get(idx)?;
            let pos = self
                .cursor_dip
                .unwrap_or((self.layout.win_w * 0.5, self.layout.win_h * 0.5));
            Some(DockDragVisual {
                key: k,
                label: &e.name,
                icon: self.icons.get(k),
                pos_dip: pos,
                removing,
            })
        });

        let bin = self.cfg.merge_recycle_bin.then_some(DockBinDraw {
            count: self.bin_count,
            hovered: self.bin_hovered,
            pressed: bin_pressed,
            hot_drop: self.bin_hot_drop,
            gulp_t: bin_gulp_t,
        });

        let overlay = DockOverlayState {
            hot_drop: self.hot_drop,
            drop_slot: self.drop_slot,
            pointer_in: self.pointer_in,
            hover_alpha: self.effective_hover_alpha(),
            grip_hover: self.grip_hover,
            locked: self.cfg.locked,
            dragging_bar,
            snapped_center,
            drag_visual,
            bin,
        };

        let look = self.look;
        let layout = &self.layout;
        let renderer = &self.renderer;

        let ok = {
            let mut bitmaps = bitmaps_rc.borrow_mut();
            let glass_bg = TileGlassBackdrop {
                gpu_glass: &mut self.gpu_glass,
                bitmaps: &mut bitmaps,
                wallpaper: &wallpaper,
                screen_rect,
                scale,
                live,
            };
            !matches!(
                self.panel.draw(dpi, |s, _, _| {
                    renderer.draw(s, layout, &items, &look, &overlay, Some(glass_bg))
                }),
                Ok(false)
            )
        };
        if ok {
            return true;
        }
        if self.panel.recreate(&self.stack).is_ok() {
            let mut bitmaps = bitmaps_rc.borrow_mut();
            let live = live_frames
                .under((screen_rect[0], screen_rect[1], screen_rect[2], screen_rect[3]))
                .map(|f| f.glass(scale));
            let glass_bg = TileGlassBackdrop {
                gpu_glass: &mut self.gpu_glass,
                bitmaps: &mut bitmaps,
                wallpaper: &wallpaper,
                screen_rect,
                scale,
                live,
            };
            return !matches!(
                self.panel.draw(dpi, |s, _, _| {
                    renderer.draw(s, layout, &items, &look, &overlay, Some(glass_bg))
                }),
                Ok(false)
            );
        }
        false
    }

    fn pin_paths(&mut self, paths: Vec<PathBuf>, at_slot: Option<usize>) {
        let mut insert_idx = at_slot
            .unwrap_or(self.entries.len())
            .min(self.entries.len());
        let mut added = 0usize;
        for path in paths {
            let path_str = path.to_string_lossy().trim().to_string();
            if path_str.is_empty() {
                continue;
            }
            if self
                .entries
                .iter()
                .any(|e| e.path.eq_ignore_ascii_case(&path_str))
            {
                continue;
            }
            let name = friendly_name(&path);
            self.entries.insert(
                insert_idx,
                DockEntry {
                    name,
                    path: path_str.clone(),
                },
            );
            self.bounces.insert(insert_idx, Some(Instant::now()));
            self.load_icon_if_needed(&path_str);
            insert_idx += 1;
            added += 1;
        }
        if added > 0 {
            self.save_entries();
            self.recompute_layout_and_resize();
            self.ensure_anim_timer();
            self.draw();
        }
    }

    fn unpin_index(&mut self, idx: usize) {
        if idx >= self.entries.len() {
            return;
        }
        self.entries.remove(idx);
        if idx < self.bounces.len() {
            self.bounces.remove(idx);
        }
        self.hovered_idx = None;
        self.hover_spring.snap(0.0);
        self.cursor_target_main = None;
        self.save_entries();
        self.recompute_layout_and_resize();
        self.draw();
    }

    fn move_entry(&mut self, from: usize, to: usize) {
        if from >= self.entries.len() {
            return;
        }
        let target = to.min(self.entries.len().saturating_sub(1));
        if from == target {
            return;
        }
        let entry = self.entries.remove(from);
        self.entries.insert(target, entry);
        self.save_entries();
        self.recompute_layout_and_resize();
        self.draw();
    }

    fn launch_index(&mut self, idx: usize) {
        let Some(entry) = self.entries.get(idx) else {
            return;
        };
        let path = PathBuf::from(&entry.path);
        if let Err(e) = shell::shell_execute(&path, None, Some(self.hwnd)) {
            tracing::warn!(error = %e, path = %path.display(), "dock launch failed");
        }
        if let Some(slot) = self.bounces.get_mut(idx) {
            *slot = Some(Instant::now());
            self.ensure_anim_timer();
        }
    }

    fn start_bin_gulp(&mut self) {
        self.bin_gulp_started = Some(Instant::now());
        self.ensure_anim_timer();
        self.draw();
    }

    fn screen_to_dip(&self, pt: POINT) -> (f32, f32) {
        let wr = window::window_rect(self.hwnd);
        let scale = self.dpi.max(96) as f32 / 96.0;
        ((pt.x - wr.left) as f32 / scale, (pt.y - wr.top) as f32 / scale)
    }
}

struct DockDropHandler {
    view: Rc<RefCell<Option<Rc<RefCell<DockView>>>>>,
    queue: CommandQueue,
    accepts: bool,
    over_bin: bool,
}

impl DockDropHandler {
    fn extract_external_paths(data: &IDataObject, desktop_only_guard: bool) -> Vec<PathBuf> {
        let mut paths = dragdrop::hdrop_paths(data);
        let desktop_shell = dragdrop::is_desktop_shell_drag(data);
        if paths.is_empty() && desktop_shell {
            paths = dragdrop::desktop_ida_paths(data);
        }
        if desktop_only_guard && (desktop_shell || dragdrop::has_desktop_namespace_item(data)) {
            let desktops = [shell::user_desktop(), shell::public_desktop()];
            paths.retain(|p| {
                p.parent().is_some_and(|parent| {
                    desktops
                        .iter()
                        .flatten()
                        .any(|d| parent.as_os_str().eq_ignore_ascii_case(d.as_os_str()))
                })
            });
        }
        paths
    }

    fn has_payload(data: &IDataObject) -> bool {
        if let Some((_, items, paths)) = crate::fence_window::internal_drag_snapshot()
            && (!items.is_empty() || !paths.is_empty())
        {
            return true;
        }
        !Self::extract_external_paths(data, false).is_empty()
    }
}

impl DropHandler for DockDropHandler {
    fn drag_enter(
        &mut self,
        data: &IDataObject,
        _key_state: u32,
        pt: DragPoint,
        allowed: u32,
    ) -> DropEffect {
        self.accepts = Self::has_payload(data);
        self.over_bin = false;
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            if self.accepts {
                let (x, y) = v.screen_to_dip(POINT { x: pt.x, y: pt.y });
                self.over_bin = v.cfg.merge_recycle_bin && v.layout.hit_bin(x, y);
                v.bin_hot_drop = self.over_bin;
                v.hot_drop = !self.over_bin;
                v.drop_slot = if self.over_bin {
                    None
                } else {
                    Some(v.layout.drop_slot(x, y))
                };
                v.ensure_anim_timer();
            } else {
                v.hot_drop = false;
                v.bin_hot_drop = false;
                v.drop_slot = None;
            }
            v.draw();
        }
        if !self.accepts {
            DropEffect::None
        } else if self.over_bin {
            dragdrop::resolve(DropEffect::Move, allowed)
        } else {
            dragdrop::resolve(DropEffect::Copy, allowed)
        }
    }

    fn drag_over(&mut self, _key_state: u32, pt: DragPoint, allowed: u32) -> DropEffect {
        if !self.accepts {
            return DropEffect::None;
        }
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            let (x, y) = v.screen_to_dip(POINT { x: pt.x, y: pt.y });
            let now_bin = v.cfg.merge_recycle_bin && v.layout.hit_bin(x, y);
            let new_slot = if now_bin {
                None
            } else {
                Some(v.layout.drop_slot(x, y))
            };
            if self.over_bin != now_bin || v.drop_slot != new_slot {
                self.over_bin = now_bin;
                v.bin_hot_drop = now_bin;
                v.hot_drop = !now_bin;
                v.drop_slot = new_slot;
                v.draw();
            }
        }
        if self.over_bin {
            dragdrop::resolve(DropEffect::Move, allowed)
        } else {
            dragdrop::resolve(DropEffect::Copy, allowed)
        }
    }

    fn drag_leave(&mut self) {
        self.accepts = false;
        self.over_bin = false;
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            v.hot_drop = false;
            v.bin_hot_drop = false;
            v.drop_slot = None;
            v.draw();
        }
    }

    fn drop(
        &mut self,
        data: &IDataObject,
        _key_state: u32,
        pt: DragPoint,
        allowed: u32,
    ) -> DropEffect {
        let accepted = self.accepts;
        self.accepts = false;
        let mut dropped_on_bin = false;
        let mut slot = 0usize;
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            let (x, y) = v.screen_to_dip(POINT { x: pt.x, y: pt.y });
            dropped_on_bin = accepted && v.cfg.merge_recycle_bin && v.layout.hit_bin(x, y);
            slot = v.layout.drop_slot(x, y);
            v.hot_drop = false;
            v.bin_hot_drop = false;
            v.drop_slot = None;
            v.draw();
        }
        self.over_bin = false;
        if !accepted {
            return DropEffect::None;
        }

        if dropped_on_bin {
            if let Some((from, items, paths)) = crate::fence_window::internal_drag_snapshot() {
                self.queue.push(Command::SoftBinTrash {
                    paths,
                    items,
                    from_fence: Some(from),
                });
                return DropEffect::None;
            }
            let paths = Self::extract_external_paths(data, true);
            if !paths.is_empty() {
                self.queue.push(Command::SoftBinTrash {
                    paths,
                    items: Vec::new(),
                    from_fence: None,
                });
                if allowed & DropEffect::Move.to_raw() != 0 {
                    dragdrop::tell_target_moves(data);
                }
            }
            return DropEffect::None;
        }

        // Dropped on the Dock app strip: copy paths to pin (never move/delete originals).
        let paths = if let Some((_, _, paths)) = crate::fence_window::internal_drag_snapshot()
            && !paths.is_empty()
        {
            paths
        } else {
            Self::extract_external_paths(data, false)
        };
        if !paths.is_empty()
            && let Some(shared) = self.view.borrow().as_ref()
        {
            shared.borrow_mut().pin_paths(paths, Some(slot));
        }
        DropEffect::None
    }
}

/// Built-in floating Liquid Glass Dock bar plugin window.
pub struct DockBar {
    _drop_target: Option<DropTargetRegistration>,
    window: Window,
    anchor: AnchorCell,
    topmost: bool,
    view: Rc<RefCell<Option<Rc<RefCell<DockView>>>>>,
    _target: DesktopWindowTarget,
    _class: WindowClass,
}

impl DockBar {
    pub fn new(
        ctx: &FenceContext,
        store_path: PathBuf,
        cfg: DockConfig,
        look: SoftBinLook,
        bin_count: usize,
    ) -> Result<Self> {
        let entries = load_or_seed_entries(&store_path);
        let n = entries.len();
        let layout = DockLayout::compute(
            cfg.edge,
            f32::from(cfg.icon_size),
            n,
            0.0,
            None,
            &[],
            cfg.locked,
            cfg.merge_recycle_bin,
        );

        let probe = cfg.custom_pos.unwrap_or([0, 0]);
        let mon = monitor_at(probe[0], probe[1]);
        let dpi = mon.as_ref().map(|m| m.dpi.max(96)).unwrap_or(96);
        let scale = dpi as f32 / 96.0;
        let w_px = (layout.win_w * scale).ceil().max(1.0) as i32;
        let h_px = (layout.win_h * scale).ceil().max(1.0) as i32;
        let work = mon.as_ref().map(|m| m.work_area).unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        });
        let margin = (EDGE_MARGIN_DIP * scale).round() as i32;
        let (x, y) = match cfg.custom_pos {
            Some([sx, sy]) => clamp_to_work(sx, sy, w_px, h_px, work),
            None => calc_dock_origin(cfg.edge, work, w_px, h_px, margin),
        };

        let renderer = DockRenderer::new(crate::notice::locale())?;
        let class = WindowClass::register(DOCK_BAR_CLASS, ClassOptions::default())?;
        let view: Rc<RefCell<Option<Rc<RefCell<DockView>>>>> = Rc::new(RefCell::new(None));
        let handler_view = view.clone();
        let queue = ctx.queue.clone();

        let mut ex = style::EX_TOOLWINDOW | style::EX_NOACTIVATE | style::EX_NOREDIRECTIONBITMAP;
        if cfg.topmost {
            ex |= style::EX_TOPMOST;
        }
        let window = WindowBuilder::new(&class)
            .title("液态玻璃 Dock 栏")
            .style(style::POPUP)
            .ex_style(ex)
            .bounds(x, y, w_px, h_px)
            .create(Box::new(move |hwnd, m, wparam, lparam| {
                let shared = handler_view.borrow().clone()?;
                handle_msg(hwnd, m, wparam, lparam, &shared, &queue)
            }))?;

        let hwnd = window.hwnd();
        let target = ctx.stack.create_target(hwnd)?;
        let root = ctx.stack.compositor.create_container_visual();
        target.set_root(&root);
        let mut panel = Panel::new(&ctx.stack)?;
        panel.resize(w_px, h_px)?;
        root.children().insert_at_top(&panel.visual);
        root.set_opacity(1.0);

        let shared = Rc::new(RefCell::new(DockView {
            hwnd,
            panel,
            stack: ctx.stack.clone(),
            renderer,
            gpu_glass: GpuGlass::default(),
            bitmaps: ctx.bitmaps.clone(),
            backdrops: ctx.backdrops.borrow().clone(),
            live_frames: ctx.live_frames.borrow().clone(),
            look,
            cfg,
            store_path,
            entries,
            icons: HashMap::new(),
            bounces: vec![None; n],
            hover_spring: Spring1D::default(),
            cursor_spring: Spring1D::default(),
            cursor_target_main: None,
            last_tick: Instant::now(),
            layout,
            dpi,
            win_w_px: w_px,
            win_h_px: h_px,
            pointer_in: false,
            cursor_dip: None,
            hovered_idx: None,
            bin_hovered: false,
            bin_count,
            bin_hot_drop: false,
            bin_gulp_started: None,
            grip_hover: false,
            drag: None,
            hot_drop: false,
            drop_slot: None,
            anim_running: false,
        }));
        {
            let mut v = shared.borrow_mut();
            v.ensure_all_icons();
            v.draw();
        }
        *view.borrow_mut() = Some(shared);

        if !cfg.topmost
            && let Some(a) = ctx.anchor.borrow_mut().as_mut()
        {
            a.register_fence(hwnd, None);
            a.reanchor("liquid glass dock bar");
        }
        window.show_no_activate();
        move_dock_window(hwnd, x, y, w_px, h_px, cfg.topmost);

        let drop_target = DropTargetRegistration::register(
            hwnd,
            Box::new(DockDropHandler {
                view: view.clone(),
                queue: ctx.queue.clone(),
                accepts: false,
                over_bin: false,
            }),
        )
        .map_err(|e| tracing::warn!(error = %e, "dock bar drop target registration failed"))
        .ok();

        tracing::info!(
            x,
            y,
            w_px,
            h_px,
            dpi,
            edge = ?cfg.edge,
            icon_size = cfg.icon_size,
            topmost = cfg.topmost,
            locked = cfg.locked,
            merged_bin = cfg.merge_recycle_bin,
            items = n,
            "liquid glass dock plugin ready"
        );
        Ok(Self {
            _drop_target: drop_target,
            window,
            anchor: ctx.anchor.clone(),
            topmost: cfg.topmost,
            view,
            _target: target,
            _class: class,
        })
    }

    pub fn topmost(&self) -> bool {
        self.topmost
    }

    pub fn update_config(&self, cfg: DockConfig) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            if v.cfg != cfg {
                v.cfg = cfg;
                v.hover_spring.snap(0.0);
                v.cursor_target_main = None;
                v.recompute_layout_and_resize();
                v.draw();
            }
        }
    }

    pub fn set_look(&self, look: SoftBinLook) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            v.look = look;
            v.draw();
        }
    }

    pub fn set_backdrops(&self, backdrops: Rc<BackdropSets>) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            v.backdrops = backdrops;
            v.draw();
        }
    }

    pub fn set_live_frames(&self, live_frames: Rc<LiveFrames>) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            v.live_frames = live_frames;
            if v.look.use_gpu_glass {
                v.draw();
            }
        }
    }

    pub fn set_recycle_count(&self, count: usize) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            if v.bin_count != count {
                v.bin_count = count;
                if v.cfg.merge_recycle_bin {
                    v.draw();
                }
            }
        }
    }

    pub fn play_trash_anim(&self) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            if v.cfg.merge_recycle_bin {
                v.start_bin_gulp();
            }
        }
    }
}

impl Drop for DockBar {
    fn drop(&mut self) {
        window::kill_timer(self.window.hwnd(), TIMER_DOCK_ANIM);
        if !self.topmost
            && let Some(a) = self.anchor.borrow_mut().as_mut()
        {
            a.unregister_fence(self.window.hwnd());
        }
        *self.view.borrow_mut() = None;
        self.window.hide();
    }
}

fn handle_msg(
    hwnd: HWND,
    m: u32,
    wparam: usize,
    lparam: isize,
    shared: &Rc<RefCell<DockView>>,
    queue: &CommandQueue,
) -> Option<isize> {
    match m {
        msg::WM_MOUSEACTIVATE => Some(msg::MA_NOACTIVATE),
        WM_NCHITTEST => {
            let sx = (lparam as i16) as i32;
            let sy = ((lparam >> 16) as i16) as i32;
            let v = shared.borrow();
            let (x, y) = v.screen_to_dip(POINT { x: sx, y: sy });
            if v.layout.hit_dock(x, y) {
                Some(HTCLIENT)
            } else {
                Some(HTTRANSPARENT)
            }
        }
        msg::WM_TIMER if wparam == TIMER_DOCK_ANIM => {
            shared.borrow_mut().tick_anim();
            Some(0)
        }
        msg::WM_SETCURSOR => {
            let v = shared.borrow();
            let cursor = match v.drag {
                Some(DragAction::Bar { .. }) => StandardCursor::SizeAll,
                Some(DragAction::Item { .. } | DragAction::BinPress) => StandardCursor::Hand,
                None if v.grip_hover => StandardCursor::SizeAll,
                None if v.hovered_idx.is_some() || v.bin_hovered => StandardCursor::Hand,
                _ => StandardCursor::Arrow,
            };
            drop(v);
            window::set_standard_cursor(cursor);
            Some(1)
        }
        msg::WM_MOUSEMOVE => {
            let pt = window::cursor_pos();
            let mut v = shared.borrow_mut();
            let (x, y) = v.screen_to_dip(pt);
            if !v.pointer_in {
                v.pointer_in = true;
                track_mouse_leave(hwnd);
            }

            if let Some(drag) = v.drag {
                match drag {
                    DragAction::BinPress => return Some(0),
                    DragAction::Item {
                        index,
                        start_screen,
                        mut active,
                        ..
                    } => {
                        v.cursor_dip = Some((x, y));
                        let dx = pt.x - start_screen.x;
                        let dy = pt.y - start_screen.y;
                        if !active && (dx.abs() >= 6 || dy.abs() >= 6) {
                            active = true;
                            v.ensure_anim_timer();
                        }
                        let removing =
                            active && v.layout.distance_outside_pill(x, y) > REMOVE_THRESHOLD_DIP;
                        v.drag = Some(DragAction::Item {
                            index,
                            start_screen,
                            active,
                            removing,
                        });
                        if active {
                            v.drop_slot = if removing {
                                None
                            } else {
                                Some(v.layout.drop_slot(x, y))
                            };
                            v.draw();
                        }
                        return Some(0);
                    }
                    DragAction::Bar {
                        start_screen,
                        win_origin,
                        mut moved,
                        ..
                    } => {
                        let dx = pt.x - start_screen.x;
                        let dy = pt.y - start_screen.y;
                        let (tx, ty) = window::drag_threshold();
                        if !moved && (dx.abs() >= tx.min(5) || dy.abs() >= ty.min(5)) {
                            moved = true;
                        }
                        let mut nx = win_origin.0 + dx;
                        let mut ny = win_origin.1 + dy;
                        let mut snapped_center = false;
                        if moved {
                            let scale = v.dpi.max(96) as f32 / 96.0;
                            let mon = monitor_at(pt.x, pt.y);
                            let work = mon.as_ref().map(|m| m.work_area).unwrap_or(RECT {
                                left: 0,
                                top: 0,
                                right: 1920,
                                bottom: 1040,
                            });
                            let (w, h) = (v.win_w_px, v.win_h_px);
                            let snap_c = (CENTER_SNAP_DIP * scale).round() as i32;
                            let snap_e = (EDGE_SNAP_DIP * scale).round() as i32;
                            let margin = (EDGE_MARGIN_DIP * scale).round() as i32;
                            let work_w = (work.right - work.left).max(1);
                            let work_h = (work.bottom - work.top).max(1);
                            match v.cfg.edge {
                                DockEdge::Bottom | DockEdge::Top => {
                                    let cx = work.left + (work_w - w) / 2;
                                    if (nx - cx).abs() <= snap_c {
                                        nx = cx;
                                        snapped_center = true;
                                    }
                                    let bot_y = (work.bottom - h - margin).max(work.top);
                                    let top_y =
                                        (work.top + margin).min((work.bottom - h).max(work.top));
                                    if (ny - bot_y).abs() <= snap_e {
                                        ny = bot_y;
                                    } else if (ny - top_y).abs() <= snap_e {
                                        ny = top_y;
                                    }
                                }
                                DockEdge::Left | DockEdge::Right => {
                                    let cy = work.top + (work_h - h) / 2;
                                    if (ny - cy).abs() <= snap_c {
                                        ny = cy;
                                        snapped_center = true;
                                    }
                                    let left_x =
                                        (work.left + margin).min((work.right - w).max(work.left));
                                    let right_x = (work.right - w - margin).max(work.left);
                                    if (nx - left_x).abs() <= snap_e {
                                        nx = left_x;
                                    } else if (nx - right_x).abs() <= snap_e {
                                        nx = right_x;
                                    }
                                }
                            }
                            let (cx, cy) = clamp_to_work(nx, ny, w, h, work);
                            nx = cx;
                            ny = cy;
                        }
                        v.drag = Some(DragAction::Bar {
                            start_screen,
                            win_origin,
                            moved,
                            snapped_center,
                        });
                        if moved {
                            let (w, h, topmost) = (v.win_w_px, v.win_h_px, v.cfg.topmost);
                            v.cfg.custom_pos = Some([nx, ny]);
                            drop(v);
                            move_dock_window(hwnd, nx, ny, w, h, topmost);
                            shared.borrow_mut().draw();
                        }
                        return Some(0);
                    }
                }
            }

            let prev_hover = v.hovered_idx;
            let prev_bin = v.bin_hovered;
            let prev_grip = v.grip_hover;
            v.update_pointer_state(x, y);
            if prev_hover != v.hovered_idx
                || prev_bin != v.bin_hovered
                || prev_grip != v.grip_hover
                || !v.cfg.magnify
            {
                v.draw();
            }
            Some(0)
        }
        msg::WM_MOUSELEAVE => {
            let mut v = shared.borrow_mut();
            v.pointer_in = false;
            v.grip_hover = false;
            v.hovered_idx = None;
            v.bin_hovered = false;
            if v.drag.is_none() {
                v.cursor_dip = None;
                v.drop_slot = None;
            }
            if v.cfg.magnify {
                v.ensure_anim_timer();
            }
            v.draw();
            Some(0)
        }
        msg::WM_LBUTTONDOWN => {
            let pt = window::cursor_pos();
            let mut v = shared.borrow_mut();
            let (x, y) = v.screen_to_dip(pt);
            let alt_down = is_alt_down();
            let on_grip = !v.cfg.locked && v.layout.hit_grip(x, y);
            let hit_bin = v.cfg.merge_recycle_bin && v.layout.hit_bin(x, y);
            let hit_item = if hit_bin {
                None
            } else {
                v.layout.hit_item(x, y)
            };

            if !v.cfg.locked
                && (on_grip
                    || alt_down
                    || (!hit_bin && hit_item.is_none() && v.layout.hit_dock(x, y)))
            {
                let r = window::window_rect(hwnd);
                v.drag = Some(DragAction::Bar {
                    start_screen: pt,
                    win_origin: (r.left, r.top),
                    moved: false,
                    snapped_center: false,
                });
                v.ensure_anim_timer();
                v.draw();
                drop(v);
                window::set_capture(hwnd);
            } else if hit_bin {
                v.drag = Some(DragAction::BinPress);
                v.draw();
                drop(v);
                window::set_capture(hwnd);
            } else if let Some(idx) = hit_item {
                v.drag = Some(DragAction::Item {
                    index: idx,
                    start_screen: pt,
                    active: false,
                    removing: false,
                });
                v.draw();
                drop(v);
                window::set_capture(hwnd);
            }
            Some(0)
        }
        msg::WM_LBUTTONUP => {
            if window::get_capture() == hwnd {
                window::release_capture();
            }
            let pt = window::cursor_pos();
            let mut v = shared.borrow_mut();
            let drag = v.drag.take();
            let drop_slot = v.drop_slot.take();
            if let Some(action) = drag {
                match action {
                    DragAction::BinPress => {
                        let (x, y) = v.screen_to_dip(pt);
                        let anchor = v.bin_screen_rect();
                        let still_over = v.layout.hit_bin(x, y);
                        v.draw();
                        if still_over {
                            queue.push(Command::ToggleMasterSoftBin { anchor });
                        }
                    }
                    DragAction::Item {
                        index,
                        active,
                        removing,
                        ..
                    } => {
                        if active {
                            if removing {
                                v.unpin_index(index);
                            } else {
                                let (x, y) = v.screen_to_dip(pt);
                                let raw_slot =
                                    drop_slot.unwrap_or_else(|| v.layout.drop_slot(x, y));
                                let target = if raw_slot > index {
                                    raw_slot.saturating_sub(1)
                                } else {
                                    raw_slot
                                };
                                if target != index {
                                    v.move_entry(index, target);
                                } else {
                                    v.draw();
                                }
                            }
                        } else {
                            v.launch_index(index);
                            v.draw();
                        }
                    }
                    DragAction::Bar { moved, .. } => {
                        v.draw();
                        if moved {
                            let r = window::window_rect(hwnd);
                            v.cfg.custom_pos = Some([r.left, r.top]);
                            queue.push(Command::DockMoved { x: r.left, y: r.top });
                        }
                    }
                }
            }
            Some(0)
        }
        msg::WM_RBUTTONUP => {
            let pt = window::cursor_pos();
            let (hit_bin, bin_anchor, bin_count, hit_idx, item_name, item_path, count, cfg) = {
                let v = shared.borrow();
                let (x, y) = v.screen_to_dip(pt);
                let is_bin = v.cfg.merge_recycle_bin && v.layout.hit_bin(x, y);
                let idx = if is_bin {
                    None
                } else {
                    v.layout.hit_item(x, y)
                };
                let (nm, pth) = idx
                    .and_then(|i| v.entries.get(i))
                    .map(|e| (e.name.clone(), e.path.clone()))
                    .unwrap_or_default();
                (
                    is_bin,
                    v.bin_screen_rect(),
                    v.bin_count,
                    idx,
                    nm,
                    pth,
                    v.entries.len(),
                    v.cfg,
                )
            };

            let menu = PopupMenu::new();
            if hit_bin {
                menu.item(60, "打开 / 收起软回收站", false, false);
                menu.separator();
                let perm_lbl = if bin_count > 0 {
                    format!("彻底清空软回收站（{bin_count} 项）…")
                } else {
                    "彻底清空软回收站…".to_string()
                };
                menu.item(61, &perm_lbl, false, bin_count == 0);
                menu.item(62, "移至系统回收站", false, bin_count == 0);
                menu.item(63, "归档至本地备份（零删除）", false, bin_count == 0);
                menu.item(64, "打开备份文件夹", false, false);
                menu.separator();
                menu.item(43, "拆分为独立桌面回收站", false, false);
                menu.windows_11_look();
                match menu.show_context(hwnd, pt.x, pt.y) {
                    60 => queue.push(Command::ToggleMasterSoftBin { anchor: bin_anchor }),
                    61 if bin_count > 0 => {
                        queue.push(Command::SoftBinPermanentDelete { ids: Vec::new() })
                    }
                    62 if bin_count > 0 => queue.push(Command::SoftBinEmptyToSystemRecycle),
                    63 if bin_count > 0 => queue.push(Command::SoftBinEmptyToBackup),
                    64 => queue.push(Command::SoftBinOpenBackups),
                    43 => queue.push(Command::DockToggleMergeRecycleBin),
                    _ => {}
                }
                return Some(0);
            }

            if let Some(idx) = hit_idx {
                let open_lbl = format!("打开 {}", item_name);
                menu.item(10, &open_lbl, false, false);
                menu.item(11, "打开文件所在位置", false, false);
                menu.separator();
                menu.item(12, "向左 / 上移一位", false, idx == 0);
                menu.item(13, "向右 / 下移一位", false, idx + 1 >= count);
                menu.item(14, "从 Dock 移除", false, false);
                menu.separator();
            }
            menu.item(20, "添加程序或快捷方式…", false, false);
            menu.item(21, "添加文件夹…", false, false);
            menu.separator();
            menu.item(30, "停靠在底部", cfg.edge == DockEdge::Bottom, false);
            menu.item(31, "停靠在顶部", cfg.edge == DockEdge::Top, false);
            menu.item(32, "停靠在左侧", cfg.edge == DockEdge::Left, false);
            menu.item(33, "停靠在右侧", cfg.edge == DockEdge::Right, false);
            menu.item(34, "复位到默认居中位置", false, cfg.custom_pos.is_none());
            menu.separator();
            menu.item(40, "悬停波浪放大", cfg.magnify, false);
            menu.item(41, "悬浮在所有窗口之上", cfg.topmost, false);
            menu.item(42, "固定 Dock 位置（防误拖）", cfg.locked, false);
            menu.item(43, "合并软回收站到 Dock 右侧", cfg.merge_recycle_bin, false);
            menu.separator();
            menu.item(50, "关闭 Dock 栏插件", false, false);
            menu.windows_11_look();

            match menu.show_context(hwnd, pt.x, pt.y) {
                10 => {
                    if let Some(idx) = hit_idx {
                        shared.borrow_mut().launch_index(idx);
                    }
                }
                11 => {
                    if !item_path.is_empty() {
                        reveal_in_explorer(Path::new(&item_path));
                    }
                }
                12 => {
                    if let Some(idx) = hit_idx
                        && idx > 0
                    {
                        shared.borrow_mut().move_entry(idx, idx - 1);
                    }
                }
                13 => {
                    if let Some(idx) = hit_idx {
                        shared.borrow_mut().move_entry(idx, idx + 1);
                    }
                }
                14 => {
                    if let Some(idx) = hit_idx {
                        shared.borrow_mut().unpin_index(idx);
                    }
                }
                20 => {
                    if let Ok(Some(picked)) = filedialog::pick_file(
                        Some(hwnd),
                        "选择要固定到 Dock 栏的程序或快捷方式",
                        true,
                    ) {
                        shared.borrow_mut().pin_paths(vec![picked], None);
                    }
                }
                21 => {
                    if let Ok(Some(picked)) =
                        filedialog::pick_folder(Some(hwnd), "选择要固定到 Dock 栏的文件夹")
                    {
                        shared.borrow_mut().pin_paths(vec![picked], None);
                    }
                }
                30 => queue.push(Command::DockSetEdge(DockEdge::Bottom)),
                31 => queue.push(Command::DockSetEdge(DockEdge::Top)),
                32 => queue.push(Command::DockSetEdge(DockEdge::Left)),
                33 => queue.push(Command::DockSetEdge(DockEdge::Right)),
                34 => queue.push(Command::DockResetPos),
                40 => queue.push(Command::DockToggleMagnify),
                41 => queue.push(Command::DockToggleTopmost),
                42 => queue.push(Command::DockToggleLocked),
                43 => queue.push(Command::DockToggleMergeRecycleBin),
                50 => queue.push(Command::DockDisable),
                _ => {}
            }
            Some(0)
        }
        _ => None,
    }
}

fn load_or_seed_entries(store_path: &Path) -> Vec<DockEntry> {
    if let Ok(raw) = std::fs::read_to_string(store_path)
        && let Ok(store) = serde_json::from_str::<DockStore>(&raw)
    {
        return store.items;
    }
    let mut seed = Vec::new();
    let explorer = PathBuf::from(r"C:\Windows\explorer.exe");
    if explorer.exists() {
        seed.push(DockEntry {
            name: "文件资源管理器".to_string(),
            path: explorer.to_string_lossy().to_string(),
        });
    }
    if let Some(parent) = store_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let store = DockStore {
        items: seed.clone(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&store) {
        let _ = std::fs::write(store_path, json);
    }
    seed
}

fn friendly_name(path: &Path) -> String {
    if let Some(name) = shell::display_name(path)
        && !name.trim().is_empty()
    {
        return name;
    }
    path.file_stem()
        .or_else(|| path.file_name())
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn reveal_in_explorer(path: &Path) {
    let arg = format!("/select,{}", path.display());
    let _ = std::process::Command::new("explorer.exe").arg(arg).spawn();
}

fn monitor_at(x: i32, y: i32) -> Option<monitors::MonitorInfo> {
    monitors::query(monitors::monitor_from_point(x, y))
}

fn clamp_to_work(x: i32, y: i32, w: i32, h: i32, work: RECT) -> (i32, i32) {
    (
        x.clamp(work.left, (work.right - w).max(work.left)),
        y.clamp(work.top, (work.bottom - h).max(work.top)),
    )
}

fn calc_dock_origin(edge: DockEdge, work: RECT, w: i32, h: i32, margin: i32) -> (i32, i32) {
    let work_w = (work.right - work.left).max(1);
    let work_h = (work.bottom - work.top).max(1);
    match edge {
        DockEdge::Bottom => (
            work.left + (work_w - w) / 2,
            (work.bottom - h - margin).max(work.top),
        ),
        DockEdge::Top => (
            work.left + (work_w - w) / 2,
            (work.top + margin).min((work.bottom - h).max(work.top)),
        ),
        DockEdge::Left => (
            (work.left + margin).min((work.right - w).max(work.left)),
            work.top + (work_h - h) / 2,
        ),
        DockEdge::Right => (
            (work.right - w - margin).max(work.left),
            work.top + (work_h - h) / 2,
        ),
    }
}

fn is_alt_down() -> bool {
    windows_core::link!("user32.dll" "system" fn GetKeyState(vk: i32) -> i16);
    const VK_MENU: i32 = 0x12;
    // SAFETY: standard Win32 keyboard state query.
    unsafe { (GetKeyState(VK_MENU) as u16 & 0x8000) != 0 }
}

fn move_dock_window(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, topmost: bool) {
    windows_core::link!("user32.dll" "system" fn SetWindowPos(
        hwnd: *mut core::ffi::c_void,
        after: *mut core::ffi::c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32);
    const HWND_TOPMOST: isize = -1;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_NOOWNERZORDER: u32 = 0x0200;
    let (after, flags) = if topmost {
        (HWND_TOPMOST as *mut core::ffi::c_void, SWP_NOACTIVATE)
    } else {
        (
            std::ptr::null_mut(),
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )
    };
    // SAFETY: valid HWND and well-defined Win32 flags.
    unsafe {
        SetWindowPos(hwnd.0, after, x, y, w, h, flags);
    }
}

fn track_mouse_leave(hwnd: HWND) {
    #[repr(C)]
    struct TrackMouseEventData {
        cb_size: u32,
        dw_flags: u32,
        hwnd_track: *mut core::ffi::c_void,
        dw_hover_time: u32,
    }
    windows_core::link!("user32.dll" "system" fn TrackMouseEvent(lp: *mut TrackMouseEventData) -> i32);
    const TME_LEAVE: u32 = 0x0000_0002;
    let mut tme = TrackMouseEventData {
        cb_size: std::mem::size_of::<TrackMouseEventData>() as u32,
        dw_flags: TME_LEAVE,
        hwnd_track: hwnd.0,
        dw_hover_time: 0,
    };
    // SAFETY: valid struct pointer and HWND.
    unsafe {
        TrackMouseEvent(&mut tme);
    }
}
