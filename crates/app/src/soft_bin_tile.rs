//! Desktop-resident 84×84 DIP Master Soft Recycle Bin tile (`PecoFence.SoftBinTile`).
//!
//! Sits permanently on the desktop just like Windows' native Recycle Bin (anchored via
//! `DesktopAnchor::register_fence` for full Win+D protection), freely draggable anywhere on the
//! desktop, and live-synced with「设置 › 栅栏 › 外观」of the「软回收站」fence.
//!
//! Interactions:
//! - Drag icons onto it -> instant < 1 ms rose-red highlight + lifted lid -> soft-delete + Ctrl+Z toast.
//! - Left-drag the tile -> smoothly reposition anywhere on the desktop (never triggers drag dock).
//! - Single-click / Double-click -> toggle the expanded Liquid Glass「软回收站」panel beside it.
//! - Right-click -> open/collapse, customize appearance (jumps to「设置 › 栅栏」), empty to backup, open backups.

use crate::anchor::AnchorCell;
use crate::commands::{Command, CommandQueue};
use crate::fence_window::{BackdropMode, BackdropSets, FenceContext, LiveFrames};
use pecofence_platform::dragdrop::{
    self, DragPoint, DropEffect, DropHandler, DropTargetRegistration, IDataObject,
};
use pecofence_platform::tray::PopupMenu;
use pecofence_platform::window::{
    self, ClassOptions, StandardCursor, Window, WindowBuilder, WindowClass, style,
};
use pecofence_platform::{HWND, POINT, RECT, monitors, msg};
use pecofence_render::gpu_glass::GpuGlass;
use pecofence_render::motion::{self, Curve, Motion};
use pecofence_render::soft_bin_ui::{
    MASTER_TILE_DIP, MasterBinTile, SoftBinLook, TileGlassBackdrop,
};
use pecofence_render::{
    BitmapCache, ContainerVisual, DesktopWindowTarget, Panel, RenderStack,
};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows_core::Result;

pub const SOFT_BIN_TILE_CLASS: &str = "PecoFence.SoftBinTile";
/// Posted from `shadow::set_drag` when icon/file drag state toggles so the single 84×84 Master
/// Recycle Bin subtly cues the user without spawning a duplicate floating trash dock.
const WM_TILE_DRAG: u32 = msg::WM_APP + 77;
/// Lightweight 280 ms GPU elastic "gulp" animation timer when items land in the bin (0% CPU at rest).
const TIMER_TILE_GULP: usize = 71;
const GULP_DURATION: Duration = Duration::from_millis(280);

thread_local! {
    static TILE_HWND: Cell<isize> = const { Cell::new(0) };
}

/// Notifies the single desktop Master Soft Recycle Bin tile that an icon/file drag began or ended.
pub fn on_drag_active(active: bool) {
    let raw = TILE_HWND.with(Cell::get);
    if raw != 0 {
        window::post_message(
            HWND(raw as *mut core::ffi::c_void),
            WM_TILE_DRAG,
            usize::from(active),
            0,
        );
    }
}

struct TileView {
    hwnd: HWND,
    panel: Panel,
    stack: Rc<RenderStack>,
    tile: MasterBinTile,
    root: ContainerVisual,
    motion: Rc<Motion>,
    gpu_glass: GpuGlass,
    bitmaps: Rc<RefCell<BitmapCache>>,
    backdrops: Rc<BackdropSets>,
    live_frames: Rc<LiveFrames>,
    look: SoftBinLook,
    dpi: u32,
    size_dip: f32,
    size_px: i32,
    item_count: usize,
    hot_drop: bool,
    pointer_hover: bool,
    drag_active: bool,
    gulp_started: Option<Instant>,
    /// Left-button press state for distinguishing click vs free desktop drag.
    press: Option<TilePress>,
}

#[derive(Clone, Copy)]
struct TilePress {
    start_screen: POINT,
    win_origin: (i32, i32),
    moved: bool,
}

impl TileView {
    fn gulp_flash(&self) -> f32 {
        let Some(started) = self.gulp_started else {
            return 0.0;
        };
        let t = (started.elapsed().as_secs_f32() / GULP_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        // Quick bright peak in the first 90ms, smooth fade-out through 280ms.
        if t < 0.25 {
            t / 0.25
        } else {
            (1.0 - (t - 0.25) / 0.75).max(0.0)
        }
    }

    fn draw(&mut self) -> bool {
        let (sz, look, hot, hover, drag_cue, count, dpi) = (
            self.size_dip,
            self.look,
            self.hot_drop,
            self.pointer_hover,
            self.drag_active,
            self.item_count,
            self.dpi,
        );
        let scale = dpi as f32 / 96.0;
        let gulp_flash = self.gulp_flash();
        let wr = window::window_rect(self.hwnd);
        let screen_rect = [wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top];
        let wallpaper = self
            .backdrops
            .for_mode(BackdropMode::Acrylic)
            .clone();
        let live_frames = self.live_frames.clone();
        let live = live_frames
            .under((screen_rect[0], screen_rect[1], screen_rect[2], screen_rect[3]))
            .map(|f| f.glass(scale));
        let bitmaps_rc = self.bitmaps.clone();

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
                    self.tile.draw(
                        s,
                        sz,
                        sz,
                        &look,
                        hot,
                        hover,
                        drag_cue,
                        gulp_flash,
                        count,
                        Some(glass_bg),
                    )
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
                    self.tile.draw(
                        s,
                        sz,
                        sz,
                        &look,
                        hot,
                        hover,
                        drag_cue,
                        gulp_flash,
                        count,
                        Some(glass_bg),
                    )
                }),
                Ok(false)
            );
        }
        false
    }

    fn start_gulp(&mut self) {
        self.gulp_started = Some(Instant::now());
        let center = self.size_px as f32 * 0.5;
        self.motion.set_center(&self.root, center, center);
        self.motion.set_scale(&self.root, 0.86);
        self.draw();
        window::set_timer(self.hwnd, TIMER_TILE_GULP, 16);
    }

    fn tick_gulp(&mut self) {
        let Some(started) = self.gulp_started else {
            window::kill_timer(self.hwnd, TIMER_TILE_GULP);
            return;
        };
        let t = (started.elapsed().as_secs_f32() / GULP_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        let center = self.size_px as f32 * 0.5;
        self.motion.set_center(&self.root, center, center);
        if t >= 1.0 {
            self.gulp_started = None;
            window::kill_timer(self.hwnd, TIMER_TILE_GULP);
            self.motion.set_scale(&self.root, 1.0);
            self.draw();
            return;
        }
        // 3-phase elastic gulp: squash (0.86) -> rebound overshoot (1.07) -> smooth settle (1.0).
        let scale = if t < 0.35 {
            let u = t / 0.35;
            0.86 + (1.07 - 0.86) * (1.0 - (1.0 - u) * (1.0 - u))
        } else {
            let u = (t - 0.35) / 0.65;
            1.07 - 0.07 * (1.0 - (1.0 - u).powi(3))
        };
        self.motion.set_scale(&self.root, scale);
        self.draw();
    }

    fn set_hot_drop(&mut self, hot: bool) {
        if self.hot_drop == hot {
            return;
        }
        self.hot_drop = hot;
        self.draw();
        let center = self.size_px as f32 * 0.5;
        self.motion.set_center(&self.root, center, center);
        let target_scale = if hot {
            1.12
        } else if self.drag_active {
            1.06
        } else {
            1.0
        };
        let _ = self.motion.scale_to(
            &self.root,
            target_scale,
            motion::FASTER,
            Curve::Decelerate,
        );
    }

    fn set_drag_active(&mut self, active: bool) {
        if self.drag_active == active {
            return;
        }
        self.drag_active = active;
        if !active {
            self.hot_drop = false;
        }
        self.draw();
        let center = self.size_px as f32 * 0.5;
        self.motion.set_center(&self.root, center, center);
        let target_scale = if active { 1.06 } else { 1.0 };
        let _ = self.motion.scale_to(
            &self.root,
            target_scale,
            motion::FASTER,
            Curve::Decelerate,
        );
    }
}

struct TileDropHandler {
    view: Rc<RefCell<Option<Rc<RefCell<TileView>>>>>,
    queue: CommandQueue,
    accepts: bool,
}

impl TileDropHandler {
    fn extract_external_paths(data: &IDataObject) -> Vec<PathBuf> {
        let mut paths = dragdrop::hdrop_paths(data);
        let desktop_shell = dragdrop::is_desktop_shell_drag(data);
        if paths.is_empty() && desktop_shell {
            paths = dragdrop::desktop_ida_paths(data);
        }
        if desktop_shell || dragdrop::has_desktop_namespace_item(data) {
            let desktops = [
                pecofence_platform::shell::user_desktop(),
                pecofence_platform::shell::public_desktop(),
            ];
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
}

impl DropHandler for TileDropHandler {
    fn drag_enter(
        &mut self,
        data: &IDataObject,
        _key_state: u32,
        _pt: DragPoint,
        allowed: u32,
    ) -> DropEffect {
        let count = if let Some((_, items, paths)) = crate::fence_window::internal_drag_snapshot() {
            items.len().max(paths.len())
        } else {
            Self::extract_external_paths(data).len()
        };
        self.accepts = count > 0;
        if let Some(shared) = self.view.borrow().as_ref() {
            shared.borrow_mut().set_hot_drop(self.accepts);
        }
        if self.accepts {
            dragdrop::resolve(DropEffect::Move, allowed)
        } else {
            DropEffect::None
        }
    }

    fn drag_over(&mut self, _key_state: u32, _pt: DragPoint, allowed: u32) -> DropEffect {
        if self.accepts {
            dragdrop::resolve(DropEffect::Move, allowed)
        } else {
            DropEffect::None
        }
    }

    fn drag_leave(&mut self) {
        self.accepts = false;
        if let Some(shared) = self.view.borrow().as_ref() {
            shared.borrow_mut().set_hot_drop(false);
        }
    }

    fn drop(
        &mut self,
        data: &IDataObject,
        _key_state: u32,
        _pt: DragPoint,
        allowed: u32,
    ) -> DropEffect {
        let accepted = self.accepts;
        self.accepts = false;
        if let Some(shared) = self.view.borrow().as_ref() {
            shared.borrow_mut().set_hot_drop(false);
        }
        if !accepted {
            return DropEffect::None;
        }
        if let Some((from, items, paths)) = crate::fence_window::internal_drag_snapshot() {
            self.queue.push(Command::SoftBinTrash {
                paths,
                items,
                from_fence: Some(from),
            });
            return DropEffect::None;
        }
        let paths = Self::extract_external_paths(data);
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
        DropEffect::None
    }
}

/// Desktop-anchored 84×84 Master Soft Recycle Bin tile window.
pub struct SoftBinTile {
    _drop_target: Option<DropTargetRegistration>,
    window: Window,
    anchor: AnchorCell,
    view: Rc<RefCell<Option<Rc<RefCell<TileView>>>>>,
    _target: DesktopWindowTarget,
    _class: WindowClass,
}

impl SoftBinTile {
    pub fn new(
        ctx: &FenceContext,
        saved_pos: Option<[i32; 2]>,
        look: SoftBinLook,
        item_count: usize,
    ) -> Result<Self> {
        let probe = saved_pos.unwrap_or([0, 0]);
        let mon = monitors::query(monitors::monitor_from_point(probe[0], probe[1]))
            .ok_or_else(windows_core::Error::empty)?;
        let dpi = mon.dpi.max(96);
        let scale = dpi as f32 / 96.0;
        let sz = (MASTER_TILE_DIP * scale).ceil() as i32;
        let work = mon.work_area;
        let margin = (20.0 * scale).round() as i32;
        let (x, y) = match saved_pos {
            Some([sx, sy]) => (
                sx.clamp(work.left, (work.right - sz).max(work.left)),
                sy.clamp(work.top, (work.bottom - sz).max(work.top)),
            ),
            None => (
                (work.right - sz - margin).max(work.left),
                (work.bottom - sz - margin).max(work.top),
            ),
        };

        let tile = MasterBinTile::new(crate::notice::locale())?;
        let class = WindowClass::register(SOFT_BIN_TILE_CLASS, ClassOptions::default())?;
        let view: Rc<RefCell<Option<Rc<RefCell<TileView>>>>> = Rc::new(RefCell::new(None));
        let handler_view = view.clone();
        let queue = ctx.queue.clone();

        let window = WindowBuilder::new(&class)
            .title("软回收站")
            .style(style::POPUP)
            .ex_style(style::EX_TOOLWINDOW | style::EX_NOACTIVATE | style::EX_NOREDIRECTIONBITMAP)
            .bounds(x, y, sz, sz)
            .create(Box::new(move |hwnd, m, wparam, lparam| {
                let shared = handler_view.borrow().clone()?;
                handle_msg(hwnd, m, wparam, lparam, &shared, &queue)
            }))?;

        let hwnd = window.hwnd();
        let target = ctx.stack.create_target(hwnd)?;
        let root = ctx.stack.compositor.create_container_visual();
        target.set_root(&root);
        let mut panel = Panel::new(&ctx.stack)?;
        panel.resize(sz, sz)?;
        root.children().insert_at_top(&panel.visual);
        root.set_opacity(1.0);

        let shared = Rc::new(RefCell::new(TileView {
            hwnd,
            panel,
            stack: ctx.stack.clone(),
            tile,
            root,
            motion: ctx.motion.clone(),
            gpu_glass: GpuGlass::default(),
            bitmaps: ctx.bitmaps.clone(),
            backdrops: ctx.backdrops.borrow().clone(),
            live_frames: ctx.live_frames.borrow().clone(),
            look,
            dpi,
            size_dip: sz as f32 / scale,
            size_px: sz,
            item_count,
            hot_drop: false,
            pointer_hover: false,
            drag_active: false,
            gulp_started: None,
            press: None,
        }));
        shared.borrow_mut().draw();
        *view.borrow_mut() = Some(shared);

        if let Some(a) = ctx.anchor.borrow_mut().as_mut() {
            a.register_fence(hwnd, None);
            a.reanchor("master soft bin tile");
        }
        window.show_no_activate();

        let drop_target = DropTargetRegistration::register(
            hwnd,
            Box::new(TileDropHandler {
                view: view.clone(),
                queue: ctx.queue.clone(),
                accepts: false,
            }),
        )
        .map_err(|e| tracing::warn!(error = %e, "master soft bin tile drop target failed"))
        .ok();

        TILE_HWND.with(|slot| slot.set(hwnd.0 as isize));
        tracing::info!(x, y, sz, dpi, item_count, "desktop 84x84 master soft bin tile ready");
        Ok(Self {
            _drop_target: drop_target,
            window,
            anchor: ctx.anchor.clone(),
            view,
            _target: target,
            _class: class,
        })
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

    pub fn play_trash_anim(&self) {
        if let Some(shared) = self.view.borrow().as_ref() {
            shared.borrow_mut().start_gulp();
        }
    }

    pub fn set_count(&self, count: usize) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            if v.item_count != count {
                v.item_count = count;
                v.draw();
            }
        }
    }

    pub fn rect(&self) -> RECT {
        self.window.window_rect()
    }
}

impl Drop for SoftBinTile {
    fn drop(&mut self) {
        let raw = self.window.hwnd().0 as isize;
        TILE_HWND.with(|slot| {
            if slot.get() == raw {
                slot.set(0);
            }
        });
        if let Some(a) = self.anchor.borrow_mut().as_mut() {
            a.unregister_fence(self.window.hwnd());
        }
        self.window.hide();
    }
}

fn handle_msg(
    hwnd: HWND,
    m: u32,
    _wparam: usize,
    _lparam: isize,
    shared: &Rc<RefCell<TileView>>,
    queue: &CommandQueue,
) -> Option<isize> {
    match m {
        msg::WM_MOUSEACTIVATE => Some(msg::MA_NOACTIVATE),
        WM_TILE_DRAG => {
            shared.borrow_mut().set_drag_active(_wparam != 0);
            Some(0)
        }
        msg::WM_TIMER if _wparam == TIMER_TILE_GULP => {
            shared.borrow_mut().tick_gulp();
            Some(0)
        }
        msg::WM_SETCURSOR => {
            window::set_standard_cursor(StandardCursor::Hand);
            Some(1)
        }
        msg::WM_MOUSEMOVE => {
            let mut v = shared.borrow_mut();
            if let Some(mut press) = v.press {
                let pt = window::cursor_pos();
                let dx = pt.x - press.start_screen.x;
                let dy = pt.y - press.start_screen.y;
                let (tx, ty) = window::drag_threshold();
                if !press.moved && (dx.abs() >= tx || dy.abs() >= ty) {
                    press.moved = true;
                }
                v.press = Some(press);
                if press.moved {
                    let nx = press.win_origin.0 + dx;
                    let ny = press.win_origin.1 + dy;
                    let sz = v.size_px;
                    drop(v);
                    move_tile_no_activate(hwnd, nx, ny, sz, sz);
                    // Live-refract the wallpaper beneath the tile's new position & keep expanded
                    // SoftBin panel gliding right beside the tile.
                    shared.borrow_mut().draw();
                    queue.push(Command::SoftBinTileMoved {
                        x: nx,
                        y: ny,
                        dragging: true,
                    });
                }
                return Some(0);
            }
            if !v.pointer_hover {
                v.pointer_hover = true;
                v.draw();
                track_mouse_leave(hwnd);
            }
            Some(0)
        }
        msg::WM_MOUSELEAVE => {
            let mut v = shared.borrow_mut();
            if v.pointer_hover {
                v.pointer_hover = false;
                v.draw();
            }
            Some(0)
        }
        msg::WM_LBUTTONDOWN => {
            let pt = window::cursor_pos();
            let r = window::window_rect(hwnd);
            shared.borrow_mut().press = Some(TilePress {
                start_screen: pt,
                win_origin: (r.left, r.top),
                moved: false,
            });
            window::set_capture(hwnd);
            Some(0)
        }
        msg::WM_LBUTTONUP => {
            let press = shared.borrow_mut().press.take();
            if window::get_capture() == hwnd {
                window::release_capture();
            }
            if let Some(p) = press {
                let r = window::window_rect(hwnd);
                if p.moved {
                    queue.push(Command::SoftBinTileMoved {
                        x: r.left,
                        y: r.top,
                        dragging: false,
                    });
                } else {
                    queue.push(Command::ToggleMasterSoftBin { anchor: r });
                }
            }
            Some(0)
        }
        msg::WM_LBUTTONDBLCLK => {
            let r = window::window_rect(hwnd);
            queue.push(Command::ToggleMasterSoftBin { anchor: r });
            Some(0)
        }
        msg::WM_RBUTTONUP => {
            let count = shared.borrow().item_count;
            let pt = window::cursor_pos();
            let r = window::window_rect(hwnd);
            let menu = PopupMenu::new();
            menu.item(1, "打开 / 收起软回收站", false, false);
            menu.item(2, "自定义回收站外观…", false, false);
            menu.separator();
            let perm_lbl = if count > 0 {
                format!("彻底清空软回收站（{count} 项）…")
            } else {
                "彻底清空软回收站…".to_string()
            };
            menu.item(3, &perm_lbl, false, count == 0);
            menu.item(4, "移至系统回收站", false, count == 0);
            menu.item(5, "归档至本地备份（零删除）", false, count == 0);
            menu.item(6, "打开备份文件夹", false, false);
            menu.windows_11_look();
            match menu.show_context(hwnd, pt.x, pt.y) {
                1 => queue.push(Command::ToggleMasterSoftBin { anchor: r }),
                2 => queue.push(Command::OpenSoftBinAppearance),
                3 if count > 0 => queue.push(Command::SoftBinPermanentDelete { ids: Vec::new() }),
                4 if count > 0 => queue.push(Command::SoftBinEmptyToSystemRecycle),
                5 if count > 0 => queue.push(Command::SoftBinEmptyToBackup),
                6 => queue.push(Command::SoftBinOpenBackups),
                _ => {}
            }
            Some(0)
        }
        _ => None,
    }
}

fn move_tile_no_activate(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    windows_core::link!("user32.dll" "system" fn SetWindowPos(
        hwnd: *mut core::ffi::c_void,
        after: *mut core::ffi::c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32);
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_NOOWNERZORDER: u32 = 0x0200;
    // SAFETY: valid HWND.
    unsafe {
        SetWindowPos(
            hwnd.0,
            std::ptr::null_mut(),
            x,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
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
