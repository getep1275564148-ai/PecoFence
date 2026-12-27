//! Zero-latency floating drag-time Liquid Glass trash dock (`PecoFence.SoftBinDock`).
//!
//! - Appears centered near the bottom of the active monitor ONLY while dragging icons/files
//!   (`shadow::set_drag`), never when dragging/resizing a fence window.
//! - Pure 76×76 DIP iconic Liquid Glass squircle + sculpted vector trash icon (zero clutter text).
//! - Uses DWM `Windows.UI.Composition` GPU animations (`fade_to` / `scale_to`) + synchronous
//!   frame-0 redraw in `drag_enter`/`drag_leave` so hover-red response is < 1 ms with zero
//!   `WM_TIMER` starvation during Windows' modal `DoDragDrop` loop.
//! - Syncs its glass appearance live from「设置 › 栅栏 › 外观」of the「软回收站」fence.

use crate::commands::{Command, CommandQueue};
use crate::fence_window::FenceContext;
use pecofence_platform::dragdrop::{
    self, DragPoint, DropEffect, DropHandler, DropTargetRegistration, IDataObject,
};
use pecofence_platform::window::{
    self, ClassOptions, Window, WindowBuilder, WindowClass, style,
};
use pecofence_platform::{HWND, monitors, msg};
use pecofence_render::motion::{self, Curve, Motion};
use pecofence_render::soft_bin_ui::{DOCK_SIZE_DIP, SoftBinLook, TrashDockPill};
use pecofence_render::{ContainerVisual, DesktopWindowTarget, Panel, RenderStack};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use windows_core::Result;

pub const SOFT_BIN_DOCK_CLASS: &str = "PecoFence.SoftBinDock";

/// Posted from `shadow::set_drag` when icon/file drag state toggles.
const WM_DOCK_DRAG: u32 = msg::WM_APP + 77;
/// Bottom margin above taskbar work-area edge in DIPs.
const BOTTOM_MARGIN_DIP: f32 = 24.0;

thread_local! {
    /// Active floating trash dock HWND on the UI thread (0 when not created).
    static DOCK_HWND: Cell<isize> = const { Cell::new(0) };
}

/// Notifies the floating trash dock that an icon/file drag started or ended.
/// Called exclusively from `shadow::set_drag`, so dragging a fence window never calls this.
pub fn on_drag_active(active: bool) {
    let raw = DOCK_HWND.with(Cell::get);
    if raw != 0 {
        window::post_message(
            HWND(raw as *mut core::ffi::c_void),
            WM_DOCK_DRAG,
            usize::from(active),
            0,
        );
    }
}

struct DockView {
    panel: Panel,
    stack: Rc<RenderStack>,
    pill: TrashDockPill,
    root: ContainerVisual,
    motion: Rc<Motion>,
    look: SoftBinLook,
    dpi: u32,
    size_dip: f32,
    size_px: i32,
    visible: bool,
    hot: bool,
    drag_count: usize,
}

impl DockView {
    fn draw(&mut self) -> bool {
        let (sz, look, hot, count) = (self.size_dip, self.look, self.hot, self.drag_count);
        let drawn = |v: &Self| {
            v.panel
                .draw(v.dpi, |s, _, _| v.pill.draw(s, sz, sz, &look, hot, count))
        };
        let ok = !matches!(drawn(self), Ok(false));
        ok || (self.panel.recreate(&self.stack).is_ok() && !matches!(drawn(self), Ok(false)))
    }

    /// Synchronous frame-0 hover state change + DWM GPU scale pop (zero WM_TIMER lag!).
    fn set_hot(&mut self, hot: bool, count: usize) {
        if self.hot == hot && self.drag_count == count {
            return;
        }
        self.hot = hot;
        self.drag_count = count;
        self.draw();
        let center = self.size_px as f32 * 0.5;
        self.motion.set_center(&self.root, center, center);
        let target_scale = if hot { 1.10 } else { 1.0 };
        let _ = self
            .motion
            .scale_to(&self.root, target_scale, motion::FASTER, Curve::Decelerate);
    }

    fn show_for_drag(&mut self, hwnd: HWND) {
        self.visible = true;
        self.hot = false;
        self.drag_count = 0;
        self.place_on_cursor_monitor(hwnd);
        self.draw();
        let center = self.size_px as f32 * 0.5;
        self.motion.set_center(&self.root, center, center);
        self.root.set_opacity(0.0);
        self.motion.set_scale(&self.root, 0.84);
        show_hwnd_no_activate(hwnd);
        let _ = self
            .motion
            .fade_to(&self.root, 1.0, motion::FASTER, Curve::Decelerate);
        let _ = self
            .motion
            .scale_to(&self.root, 1.0, motion::FASTER, Curve::Decelerate);
    }

    fn hide_immediately(&mut self, hwnd: HWND) {
        self.visible = false;
        self.hot = false;
        self.drag_count = 0;
        self.root.set_opacity(0.0);
        self.motion.set_scale(&self.root, 1.0);
        hide_hwnd(hwnd);
    }

    fn place_on_cursor_monitor(&mut self, hwnd: HWND) {
        let pt = window::cursor_pos();
        let Some(mon) = monitors::query(monitors::monitor_from_point(pt.x, pt.y)) else {
            return;
        };
        let dpi = mon.dpi.max(96);
        let scale = dpi as f32 / 96.0;
        let sz = (DOCK_SIZE_DIP * scale).ceil() as i32;
        let margin = (BOTTOM_MARGIN_DIP * scale).round() as i32;
        let work = mon.work_area;
        let x = work.left + ((work.right - work.left - sz) / 2).max(0);
        let y = (work.bottom - sz - margin).max(work.top);

        if dpi != self.dpi || sz != self.size_px {
            self.dpi = dpi;
            self.size_px = sz;
            let _ = self.panel.resize(sz, sz);
        }
        self.size_dip = sz as f32 / scale;
        set_bounds_topmost_no_activate(hwnd, x, y, sz, sz);
    }
}

fn set_bounds_topmost_no_activate(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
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
    const SWP_NOACTIVATE: u32 = 0x0010;
    // SAFETY: valid top-level HWND.
    unsafe {
        SetWindowPos(
            hwnd.0,
            HWND_TOPMOST as *mut core::ffi::c_void,
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE,
        );
    }
}

fn show_hwnd_no_activate(hwnd: HWND) {
    windows_core::link!("user32.dll" "system" fn ShowWindow(
        hwnd: *mut core::ffi::c_void,
        cmd: i32,
    ) -> i32);
    const SW_SHOWNOACTIVATE: i32 = 4;
    // SAFETY: valid HWND.
    unsafe {
        ShowWindow(hwnd.0, SW_SHOWNOACTIVATE);
    }
}

fn hide_hwnd(hwnd: HWND) {
    windows_core::link!("user32.dll" "system" fn ShowWindow(
        hwnd: *mut core::ffi::c_void,
        cmd: i32,
    ) -> i32);
    const SW_HIDE: i32 = 0;
    // SAFETY: valid HWND.
    unsafe {
        ShowWindow(hwnd.0, SW_HIDE);
    }
}

struct DockDropHandler {
    hwnd: HWND,
    view: Rc<RefCell<Option<Rc<RefCell<DockView>>>>>,
    queue: CommandQueue,
    accepts: bool,
}

impl DockDropHandler {
    pub(crate) fn extract_external_paths(data: &IDataObject) -> Vec<PathBuf> {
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

impl DropHandler for DockDropHandler {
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
            shared.borrow_mut().set_hot(self.accepts, count);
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
            shared.borrow_mut().set_hot(false, 0);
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
            shared.borrow_mut().hide_immediately(self.hwnd);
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

/// Persistent hidden floating dock window; lives for the lifetime of `App`.
pub struct SoftBinDock {
    // Declared before `window` so RevokeDragDrop runs while HWND is still alive.
    _drop_target: Option<DropTargetRegistration>,
    window: Window,
    view: Rc<RefCell<Option<Rc<RefCell<DockView>>>>>,
    _target: DesktopWindowTarget,
    _class: WindowClass,
}

impl SoftBinDock {
    pub fn new(ctx: &FenceContext, look: SoftBinLook) -> Result<Self> {
        let mon = monitors::query(monitors::monitor_from_point(0, 0))
            .ok_or_else(windows_core::Error::empty)?;
        let dpi = mon.dpi.max(96);
        let scale = dpi as f32 / 96.0;
        let sz = (DOCK_SIZE_DIP * scale).ceil() as i32;

        let pill = TrashDockPill::new(crate::notice::locale())?;
        let class = WindowClass::register(SOFT_BIN_DOCK_CLASS, ClassOptions::default())?;
        let view: Rc<RefCell<Option<Rc<RefCell<DockView>>>>> = Rc::new(RefCell::new(None));
        let handler_view = view.clone();

        let window = WindowBuilder::new(&class)
            .title("软回收站")
            .style(style::POPUP)
            .ex_style(
                style::EX_TOPMOST
                    | style::EX_TOOLWINDOW
                    | style::EX_NOACTIVATE
                    | style::EX_NOREDIRECTIONBITMAP,
            )
            .bounds(0, 0, sz, sz)
            .create(Box::new(move |hwnd, m, wparam, _lparam| {
                let shared = handler_view.borrow().clone()?;
                handle_msg(hwnd, m, wparam, &shared)
            }))?;

        let hwnd = window.hwnd();
        let target = ctx.stack.create_target(hwnd)?;
        let root = ctx.stack.compositor.create_container_visual();
        target.set_root(&root);
        let mut panel = Panel::new(&ctx.stack)?;
        panel.resize(sz, sz)?;
        root.children().insert_at_top(&panel.visual);
        root.set_opacity(0.0);

        let shared = Rc::new(RefCell::new(DockView {
            panel,
            stack: ctx.stack.clone(),
            pill,
            root,
            motion: ctx.motion.clone(),
            look,
            dpi,
            size_dip: sz as f32 / scale,
            size_px: sz,
            visible: false,
            hot: false,
            drag_count: 0,
        }));
        shared.borrow_mut().draw();
        *view.borrow_mut() = Some(shared);

        let drop_target = DropTargetRegistration::register(
            hwnd,
            Box::new(DockDropHandler {
                hwnd,
                view: view.clone(),
                queue: ctx.queue.clone(),
                accepts: false,
            }),
        )
        .map_err(|e| tracing::warn!(error = %e, "soft bin dock drop target registration failed"))
        .ok();

        DOCK_HWND.with(|slot| slot.set(hwnd.0 as isize));
        tracing::info!(sz, dpi, "soft bin zero-latency icon dock ready");
        Ok(Self {
            _drop_target: drop_target,
            window,
            view,
            _target: target,
            _class: class,
        })
    }

    /// Updates the floating trash icon's Liquid Glass look live from fence appearance settings.
    pub fn set_look(&self, look: SoftBinLook) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            v.look = look;
            if v.visible {
                v.draw();
            }
        }
    }
}

impl Drop for SoftBinDock {
    fn drop(&mut self) {
        let raw = self.window.hwnd().0 as isize;
        DOCK_HWND.with(|slot| {
            if slot.get() == raw {
                slot.set(0);
            }
        });
        self.window.hide();
    }
}

fn handle_msg(
    hwnd: HWND,
    m: u32,
    wparam: usize,
    shared: &Rc<RefCell<DockView>>,
) -> Option<isize> {
    match m {
        msg::WM_MOUSEACTIVATE => Some(msg::MA_NOACTIVATE),
        WM_DOCK_DRAG => {
            let active = wparam != 0;
            let mut v = shared.borrow_mut();
            if active {
                if !v.visible {
                    v.show_for_drag(hwnd);
                }
            } else if v.visible {
                v.hide_immediately(hwnd);
            }
            Some(0)
        }
        _ => None,
    }
}
