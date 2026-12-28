//! Built-in Liquid Glass Dock Bar plugin (`PecoFence.DockBar`).
//!
//! Standalone, toggleable plugin controlled from「设置 › 小工具」(`tools.dockEnabled`), with its
//! own persisted pin list (`<config_dir>\dock.json`) decoupled from `config.json`.
//!
//! Capabilities:
//! - Real GPU Liquid Glass capsule pill synced with PecoFence's backdrop & live Wallpaper Engine
//! - Four monitor edges (`Bottom` / `Top` / `Left` / `Right`) with automatic work-area centering
//! - Smooth macOS parabolic hover magnification (0% idle CPU — timer stops as soon as scales settle)
//! - Transparent headroom click-through via `WM_NCHITTEST` (`HTTRANSPARENT` outside pill & icons)
//! - Full OLE `IDropTarget`: drag apps/shortcuts/folders from desktop, fences, or Explorer to pin
//!   (copy semantics only — never moves or deletes original desktop files)
//! - Left-click to launch with gentle bounce, drag inside Dock to reorder, right-click Win11 menu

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
use pecofence_render::dock_ui::{DOCK_MAG_PEAK, DockItemDraw, DockLayout, DockRenderer};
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
const ANIM_INTERVAL_MS: u32 = 16;
const BOUNCE_DURATION: Duration = Duration::from_millis(280);
const EDGE_MARGIN_DIP: f32 = 8.0;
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
}

#[derive(Clone, Copy)]
struct PressState {
    index: usize,
    start_screen: POINT,
    dragging: bool,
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
    scales: Vec<f32>,
    target_scales: Vec<f32>,
    bounces: Vec<Option<Instant>>,
    layout: DockLayout,
    dpi: u32,
    win_w_px: i32,
    win_h_px: i32,
    pointer_in: bool,
    cursor_dip: Option<(f32, f32)>,
    hovered_idx: Option<usize>,
    press: Option<PressState>,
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
        let n = self.entries.len();
        self.scales.resize(n, 1.0);
        self.target_scales.resize(n, 1.0);
        self.bounces.resize(n, None);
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
                    // Smooth sine arch bounce.
                    out.push((t * std::f32::consts::PI).sin());
                }
            } else {
                out.push(0.0);
            }
        }
        (out, any)
    }

    fn recompute_layout_and_resize(&mut self) {
        self.sync_vectors();
        let (bounces, _) = self.bounce_values();
        let layout = DockLayout::compute(
            self.cfg.edge,
            f32::from(self.cfg.icon_size),
            &self.scales,
            &bounces,
        );
        let mon = primary_monitor();
        let dpi = mon.as_ref().map(|m| m.dpi.max(96)).unwrap_or(96);
        let scale = dpi as f32 / 96.0;
        let new_w = (layout.win_w * scale).ceil().max(1.0) as i32;
        let new_h = (layout.win_h * scale).ceil().max(1.0) as i32;
        let work = mon
            .as_ref()
            .map(|m| m.work_area)
            .unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            });
        let margin = (EDGE_MARGIN_DIP * scale).round() as i32;
        let (x, y) = calc_dock_origin(self.cfg.edge, work, new_w, new_h, margin);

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

    fn update_hover_targets(&mut self) {
        let base = f32::from(self.cfg.icon_size);
        let horizontal = matches!(self.cfg.edge, DockEdge::Bottom | DockEdge::Top);
        let cursor_main = self.cursor_dip.and_then(|(x, y)| {
            if self.layout.hit_dock(x, y) {
                Some(if horizontal { x } else { y })
            } else {
                None
            }
        });
        // Use unmagnified base pill start so target scales stay completely stable without feedback oscillation.
        let rest_scales = vec![1.0; self.entries.len()];
        let rest_layout = DockLayout::compute(self.cfg.edge, base, &rest_scales, &[]);
        let pill_start = if horizontal {
            rest_layout.pill.left
        } else {
            rest_layout.pill.top
        };
        self.target_scales = DockLayout::target_scales(
            self.entries.len(),
            base,
            pill_start,
            cursor_main,
            self.cfg.magnify && self.pointer_in && !self.hot_drop,
        );
        self.hovered_idx = self
            .cursor_dip
            .and_then(|(x, y)| self.layout.hit_item(x, y));
        self.ensure_anim_timer();
    }

    fn ensure_anim_timer(&mut self) {
        if !self.anim_running {
            self.anim_running = true;
            window::set_timer(self.hwnd, TIMER_DOCK_ANIM, ANIM_INTERVAL_MS);
        }
    }

    fn tick_anim(&mut self) {
        self.sync_vectors();
        let mut changed = false;
        let lerp = 0.28_f32;
        for (cur, &tgt) in self.scales.iter_mut().zip(self.target_scales.iter()) {
            let diff = tgt - *cur;
            if diff.abs() > 0.0025 {
                *cur = (*cur + diff * lerp).clamp(1.0, DOCK_MAG_PEAK);
                changed = true;
            } else if (*cur - tgt).abs() > f32::EPSILON {
                *cur = tgt;
                changed = true;
            }
        }
        let (bounces, bouncing) = self.bounce_values();
        if changed || bouncing {
            self.layout = DockLayout::compute(
                self.cfg.edge,
                f32::from(self.cfg.icon_size),
                &self.scales,
                &bounces,
            );
            if let Some((x, y)) = self.cursor_dip {
                self.hovered_idx = self.layout.hit_item(x, y);
            }
            self.draw();
        } else if self.anim_running {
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

        let (bounces, _) = self.bounce_values();
        let pressed_idx = self.press.filter(|p| !p.dragging).map(|p| p.index);
        let keys: Vec<String> = self.entries.iter().map(|e| Self::key_for(&e.path)).collect();
        let items: Vec<DockItemDraw<'_>> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| DockItemDraw {
                key: &keys[i],
                label: &e.name,
                icon: self.icons.get(&keys[i]),
                scale: self.scales.get(i).copied().unwrap_or(1.0),
                bounce: bounces.get(i).copied().unwrap_or(0.0),
                hovered: self.hovered_idx == Some(i),
                pressed: pressed_idx == Some(i),
            })
            .collect();

        let look = self.look;
        let hot = self.hot_drop;
        let slot = self.drop_slot;
        let ptr_in = self.pointer_in;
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
                    renderer.draw(s, layout, &items, &look, hot, slot, ptr_in, Some(glass_bg))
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
                    renderer.draw(s, layout, &items, &look, hot, slot, ptr_in, Some(glass_bg))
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
            self.scales.insert(insert_idx, 1.0);
            self.target_scales.insert(insert_idx, 1.0);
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
        if idx < self.scales.len() {
            self.scales.remove(idx);
        }
        if idx < self.target_scales.len() {
            self.target_scales.remove(idx);
        }
        if idx < self.bounces.len() {
            self.bounces.remove(idx);
        }
        self.hovered_idx = None;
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

    fn screen_to_dip(&self, pt: POINT) -> (f32, f32) {
        let wr = window::window_rect(self.hwnd);
        let scale = self.dpi.max(96) as f32 / 96.0;
        ((pt.x - wr.left) as f32 / scale, (pt.y - wr.top) as f32 / scale)
    }
}

struct DockDropHandler {
    view: Rc<RefCell<Option<Rc<RefCell<DockView>>>>>,
    accepts: bool,
}

impl DockDropHandler {
    fn extract_paths(data: &IDataObject) -> Vec<PathBuf> {
        if let Some((_, _, paths)) = crate::fence_window::internal_drag_snapshot()
            && !paths.is_empty()
        {
            return paths;
        }
        let mut paths = dragdrop::hdrop_paths(data);
        if paths.is_empty() && dragdrop::is_desktop_shell_drag(data) {
            paths = dragdrop::desktop_ida_paths(data);
        }
        paths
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
        let paths = Self::extract_paths(data);
        self.accepts = !paths.is_empty();
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            v.hot_drop = self.accepts;
            if self.accepts {
                let (x, y) = v.screen_to_dip(POINT { x: pt.x, y: pt.y });
                v.drop_slot = Some(v.layout.drop_slot(x, y));
            } else {
                v.drop_slot = None;
            }
            v.draw();
        }
        if self.accepts {
            dragdrop::resolve(DropEffect::Copy, allowed)
        } else {
            DropEffect::None
        }
    }

    fn drag_over(&mut self, _key_state: u32, pt: DragPoint, allowed: u32) -> DropEffect {
        if !self.accepts {
            return DropEffect::None;
        }
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            let (x, y) = v.screen_to_dip(POINT { x: pt.x, y: pt.y });
            let new_slot = Some(v.layout.drop_slot(x, y));
            if v.drop_slot != new_slot {
                v.drop_slot = new_slot;
                v.draw();
            }
        }
        dragdrop::resolve(DropEffect::Copy, allowed)
    }

    fn drag_leave(&mut self) {
        self.accepts = false;
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            v.hot_drop = false;
            v.drop_slot = None;
            v.draw();
        }
    }

    fn drop(
        &mut self,
        data: &IDataObject,
        _key_state: u32,
        pt: DragPoint,
        _allowed: u32,
    ) -> DropEffect {
        let accepted = self.accepts;
        self.accepts = false;
        let paths = if accepted {
            Self::extract_paths(data)
        } else {
            Vec::new()
        };
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            let (x, y) = v.screen_to_dip(POINT { x: pt.x, y: pt.y });
            let slot = v.layout.drop_slot(x, y);
            v.hot_drop = false;
            v.drop_slot = None;
            if !paths.is_empty() {
                v.pin_paths(paths, Some(slot));
            } else {
                v.draw();
            }
        }
        // Return None so neither Explorer nor internal fences ever delete/move the source file.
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
    ) -> Result<Self> {
        let entries = load_or_seed_entries(&store_path);
        let n = entries.len();
        let scales = vec![1.0; n];
        let layout = DockLayout::compute(cfg.edge, f32::from(cfg.icon_size), &scales, &[]);

        let mon = primary_monitor();
        let dpi = mon.as_ref().map(|m| m.dpi.max(96)).unwrap_or(96);
        let scale = dpi as f32 / 96.0;
        let w_px = (layout.win_w * scale).ceil().max(1.0) as i32;
        let h_px = (layout.win_h * scale).ceil().max(1.0) as i32;
        let work = mon
            .as_ref()
            .map(|m| m.work_area)
            .unwrap_or(RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            });
        let margin = (EDGE_MARGIN_DIP * scale).round() as i32;
        let (x, y) = calc_dock_origin(cfg.edge, work, w_px, h_px, margin);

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
            scales: scales.clone(),
            target_scales: scales,
            bounces: vec![None; n],
            layout,
            dpi,
            win_w_px: w_px,
            win_h_px: h_px,
            pointer_in: false,
            cursor_dip: None,
            hovered_idx: None,
            press: None,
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
                accepts: false,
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
                v.scales.fill(1.0);
                v.target_scales.fill(1.0);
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
            let cursor = if shared.borrow().hovered_idx.is_some() {
                StandardCursor::Hand
            } else {
                StandardCursor::Arrow
            };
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
            v.cursor_dip = Some((x, y));

            if let Some(mut press) = v.press {
                let dx = pt.x - press.start_screen.x;
                let dy = pt.y - press.start_screen.y;
                let (tx, ty) = window::drag_threshold();
                if !press.dragging && (dx.abs() >= tx || dy.abs() >= ty) {
                    press.dragging = true;
                }
                v.press = Some(press);
                if press.dragging {
                    let slot = v.layout.drop_slot(x, y);
                    if v.drop_slot != Some(slot) {
                        v.drop_slot = Some(slot);
                        v.draw();
                    }
                    return Some(0);
                }
            }

            let prev_hover = v.hovered_idx;
            v.update_hover_targets();
            if prev_hover != v.hovered_idx || !v.cfg.magnify {
                v.draw();
            }
            Some(0)
        }
        msg::WM_MOUSELEAVE => {
            let mut v = shared.borrow_mut();
            v.pointer_in = false;
            v.cursor_dip = None;
            v.hovered_idx = None;
            if v.press.is_none() {
                v.drop_slot = None;
            }
            v.update_hover_targets();
            v.draw();
            Some(0)
        }
        msg::WM_LBUTTONDOWN => {
            let pt = window::cursor_pos();
            let mut v = shared.borrow_mut();
            let (x, y) = v.screen_to_dip(pt);
            if let Some(idx) = v.layout.hit_item(x, y) {
                v.press = Some(PressState {
                    index: idx,
                    start_screen: pt,
                    dragging: false,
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
            let press = v.press.take();
            let drop_slot = v.drop_slot.take();
            if let Some(p) = press {
                if p.dragging {
                    let (x, y) = v.screen_to_dip(pt);
                    let raw_slot = drop_slot.unwrap_or_else(|| v.layout.drop_slot(x, y));
                    let target = if raw_slot > p.index {
                        raw_slot.saturating_sub(1)
                    } else {
                        raw_slot
                    };
                    v.move_entry(p.index, target);
                } else {
                    v.launch_index(p.index);
                    v.draw();
                }
            }
            Some(0)
        }
        msg::WM_RBUTTONUP => {
            let pt = window::cursor_pos();
            let (hit_idx, item_name, item_path, count, cfg) = {
                let v = shared.borrow();
                let (x, y) = v.screen_to_dip(pt);
                let idx = v.layout.hit_item(x, y);
                let (nm, pth) = idx
                    .and_then(|i| v.entries.get(i))
                    .map(|e| (e.name.clone(), e.path.clone()))
                    .unwrap_or_default();
                (idx, nm, pth, v.entries.len(), v.cfg)
            };

            let menu = PopupMenu::new();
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
            menu.separator();
            menu.item(40, "悬停波浪放大", cfg.magnify, false);
            menu.item(41, "悬浮在所有窗口之上", cfg.topmost, false);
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
                    if let Ok(Some(picked)) =
                        filedialog::pick_file(Some(hwnd), "选择要固定到 Dock 栏的程序或快捷方式", true)
                    {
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
                40 => queue.push(Command::DockToggleMagnify),
                41 => queue.push(Command::DockToggleTopmost),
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
    // First-time seed with guaranteed-present Windows Explorer so the Dock looks crisp immediately.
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

fn primary_monitor() -> Option<monitors::MonitorInfo> {
    monitors::query(monitors::monitor_from_point(0, 0))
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
