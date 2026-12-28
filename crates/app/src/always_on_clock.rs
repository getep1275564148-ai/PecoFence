//! Native Rust plugin module porting `always_on_clock.py` v4 into PecoFence:
//! - Borderless transparent topmost clock (`104×28 DIP`, `Segoe UI Bold 16px`, zero background box)
//! - Soft-white (`#E6E6E6 @ 175/255`) and soft-black (`#1C1C1E @ 215/255`) themes
//! - 500ms `SetWindowPos(HWND_TOPMOST, SWP_NOACTIVATE)` re-assertion for borderless fullscreen
//!   games & video players without stealing focus (Windows DWM cannot cover Exclusive Fullscreen)
//! - Drag-to-move with persisted position + Win11-styled right-click menu

use crate::commands::{Command, CommandQueue};
use crate::fence_window::FenceContext;
use pecofence_platform::tray::PopupMenu;
use pecofence_platform::window::{ClassOptions, Window, WindowBuilder, WindowClass, style};
use pecofence_platform::{HWND, POINT, Result, monitors, msg, window};
use pecofence_render::{
    ColorF, DesktopWindowTarget, FontWeight, Panel, ParagraphAlignment, Rect, RenderStack,
    TextAlignment, TextFormat, WordWrapping,
};
use std::cell::RefCell;
use std::rc::Rc;

const CLOCK_CLASS: &str = "PecoFence.AlwaysOnClock";
const CLOCK_W_DIP: f32 = 104.0;
const CLOCK_H_DIP: f32 = 28.0;
const MARGIN_X_DIP: f32 = 10.0;
const MARGIN_Y_DIP: f32 = 10.0;
const TIMER_CLOCK_TICK: usize = 1;
const TICK_MS: u32 = 500;

struct DragState {
    start_screen: POINT,
    win_origin: (i32, i32),
    moved: bool,
}

struct ClockView {
    hwnd: HWND,
    panel: Panel,
    stack: Rc<RenderStack>,
    format: TextFormat,
    dpi: u32,
    w_px: i32,
    h_px: i32,
    dark_text: bool,
    visible: bool,
    custom_pos: Option<[i32; 2]>,
    last_text: String,
    drag: Option<DragState>,
}

impl ClockView {
    fn calc_position(&self) -> (i32, i32) {
        if let Some([x, y]) = self.custom_pos {
            return (x, y);
        }
        let scale = self.dpi.max(96) as f32 / 96.0;
        let mon = monitors::query(monitors::monitor_from_point(0, 0));
        let work = mon.map(|m| m.work_area).unwrap_or(pecofence_platform::RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        });
        let mx = (MARGIN_X_DIP * scale).round() as i32;
        let my = (MARGIN_Y_DIP * scale).round() as i32;
        (
            (work.right - self.w_px - mx).max(work.left),
            (work.bottom - self.h_px - my).max(work.top),
        )
    }

    fn draw(&mut self, text: &str) {
        let color = if self.dark_text {
            // Soft black (#1C1C1E @ alpha 215/255) for light content
            ColorF {
                r: 28.0 / 255.0,
                g: 28.0 / 255.0,
                b: 30.0 / 255.0,
                a: 215.0 / 255.0,
            }
        } else {
            // Soft white (#E6E6E6 @ alpha 175/255) for dark content
            ColorF {
                r: 230.0 / 255.0,
                g: 230.0 / 255.0,
                b: 230.0 / 255.0,
                a: 175.0 / 255.0,
            }
        };
        let fmt = &self.format;
        let ok = !matches!(
            self.panel.draw(self.dpi, |s, wd, hd| {
                s.clear(ColorF::TRANSPARENT);
                let brush = s.create_solid_brush(color)?;
                let rect = Rect::from_xywh(0.0, 0.0, wd, hd);
                s.draw_text(text, fmt, &rect, &brush);
                Ok(())
            }),
            Ok(false)
        );
        if !ok && self.panel.recreate(&self.stack).is_ok() {
            let _ = self.panel.draw(self.dpi, |s, wd, hd| {
                s.clear(ColorF::TRANSPARENT);
                let brush = s.create_solid_brush(color)?;
                let rect = Rect::from_xywh(0.0, 0.0, wd, hd);
                s.draw_text(text, fmt, &rect, &brush);
                Ok(())
            });
        }
    }

    fn tick(&mut self, force_redraw: bool) {
        if !self.visible {
            return;
        }
        if self.drag.is_none() {
            let (x, y) = self.calc_position();
            set_topmost_pos(self.hwnd, x, y, self.w_px, self.h_px);
        }
        let now_text = current_hhmmss();
        if force_redraw || now_text != self.last_text {
            self.draw(&now_text);
            self.last_text = now_text;
        }
    }
}

pub struct AlwaysOnClock {
    window: Window,
    view: Rc<RefCell<Option<Rc<RefCell<ClockView>>>>>,
    _target: DesktopWindowTarget,
    _class: WindowClass,
}

impl AlwaysOnClock {
    pub fn new(
        ctx: &FenceContext,
        dark_text: bool,
        saved_pos: Option<[i32; 2]>,
    ) -> Result<Self> {
        let probe = saved_pos.unwrap_or([0, 0]);
        let mon = monitors::query(monitors::monitor_from_point(probe[0], probe[1]));
        let dpi = mon.as_ref().map(|m| m.dpi.max(96)).unwrap_or(96);
        let scale = dpi as f32 / 96.0;
        let w_px = (CLOCK_W_DIP * scale).round() as i32;
        let h_px = (CLOCK_H_DIP * scale).round() as i32;
        let work = mon.as_ref().map(|m| m.work_area).unwrap_or(pecofence_platform::RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        });
        let (x, y) = match saved_pos {
            Some([sx, sy]) => (
                sx.clamp(work.left, (work.right - w_px).max(work.left)),
                sy.clamp(work.top, (work.bottom - h_px).max(work.top)),
            ),
            None => (
                (work.right - w_px - (MARGIN_X_DIP * scale).round() as i32).max(work.left),
                (work.bottom - h_px - (MARGIN_Y_DIP * scale).round() as i32).max(work.top),
            ),
        };

        let format = TextFormat::with_locale(
            "Segoe UI",
            16.0,
            FontWeight::BOLD,
            crate::notice::locale(),
        )?
        .with_alignment(TextAlignment::Center)
        .with_paragraph_alignment(ParagraphAlignment::Center)
        .with_word_wrapping(WordWrapping::NoWrap);

        let class = WindowClass::register(CLOCK_CLASS, ClassOptions::default())?;
        let view: Rc<RefCell<Option<Rc<RefCell<ClockView>>>>> = Rc::new(RefCell::new(None));
        let handler_view = view.clone();
        let queue = ctx.queue.clone();

        let window = WindowBuilder::new(&class)
            .title("常现时钟")
            .style(style::POPUP)
            .ex_style(
                style::EX_TOPMOST
                    | style::EX_TOOLWINDOW
                    | style::EX_NOACTIVATE
                    | style::EX_NOREDIRECTIONBITMAP,
            )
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

        let shared = Rc::new(RefCell::new(ClockView {
            hwnd,
            panel,
            stack: ctx.stack.clone(),
            format,
            dpi,
            w_px,
            h_px,
            dark_text,
            visible: true,
            custom_pos: saved_pos.map(|_| [x, y]),
            last_text: String::new(),
            drag: None,
        }));
        shared.borrow_mut().tick(true);
        *view.borrow_mut() = Some(shared);

        window.show_no_activate();
        set_topmost_pos(hwnd, x, y, w_px, h_px);
        window::set_timer(hwnd, TIMER_CLOCK_TICK, TICK_MS);
        tracing::info!(x, y, w_px, h_px, dpi, dark_text, "always-on clock plugin ready");
        Ok(Self {
            window,
            view,
            _target: target,
            _class: class,
        })
    }

    pub fn set_dark_text(&self, dark: bool) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            if v.dark_text != dark {
                v.dark_text = dark;
                v.tick(true);
            }
        }
    }

    pub fn reset_position(&self) {
        if let Some(shared) = self.view.borrow().as_ref() {
            let mut v = shared.borrow_mut();
            v.custom_pos = None;
            v.tick(true);
        }
    }
}

impl Drop for AlwaysOnClock {
    fn drop(&mut self) {
        window::kill_timer(self.window.hwnd(), TIMER_CLOCK_TICK);
        *self.view.borrow_mut() = None;
    }
}

fn handle_msg(
    hwnd: HWND,
    m: u32,
    wparam: usize,
    _lparam: isize,
    shared: &Rc<RefCell<ClockView>>,
    queue: &CommandQueue,
) -> Option<isize> {
    match m {
        msg::WM_TIMER if wparam == TIMER_CLOCK_TICK => {
            shared.borrow_mut().tick(false);
            Some(0)
        }
        msg::WM_LBUTTONDOWN => {
            let pt = window::cursor_pos();
            let r = window::window_rect(hwnd);
            shared.borrow_mut().drag = Some(DragState {
                start_screen: pt,
                win_origin: (r.left, r.top),
                moved: false,
            });
            window::set_capture(hwnd);
            Some(0)
        }
        msg::WM_MOUSEMOVE => {
            let mut v = shared.borrow_mut();
            if let Some(mut d) = v.drag.take() {
                let pt = window::cursor_pos();
                let dx = pt.x - d.start_screen.x;
                let dy = pt.y - d.start_screen.y;
                let (tx, ty) = window::drag_threshold();
                if !d.moved && (dx.abs() >= tx || dy.abs() >= ty) {
                    d.moved = true;
                }
                let moved = d.moved;
                let nx = d.win_origin.0 + dx;
                let ny = d.win_origin.1 + dy;
                let (w, h) = (v.w_px, v.h_px);
                v.drag = Some(d);
                if moved {
                    v.custom_pos = Some([nx, ny]);
                    drop(v);
                    set_topmost_pos(hwnd, nx, ny, w, h);
                }
                return Some(0);
            }
            Some(0)
        }
        msg::WM_LBUTTONUP => {
            let drag = shared.borrow_mut().drag.take();
            if window::get_capture() == hwnd {
                window::release_capture();
            }
            if let Some(d) = drag
                && d.moved
            {
                let r = window::window_rect(hwnd);
                shared.borrow_mut().custom_pos = Some([r.left, r.top]);
                queue.push(Command::AlwaysOnClockMoved { x: r.left, y: r.top });
            }
            Some(0)
        }
        msg::WM_RBUTTONUP => {
            let dark = shared.borrow().dark_text;
            let pt = window::cursor_pos();
            let menu = PopupMenu::new();
            menu.item(1, "复位到右下角", false, false);
            let theme_lbl = if dark {
                "文字配色 → 柔白（适合深色画面）"
            } else {
                "文字配色 → 柔黑（适合浅色画面）"
            };
            menu.item(2, theme_lbl, false, false);
            menu.separator();
            menu.item(3, "关闭常现时钟插件", false, false);
            menu.windows_11_look();
            match menu.show_context(hwnd, pt.x, pt.y) {
                1 => queue.push(Command::AlwaysOnClockResetPos),
                2 => queue.push(Command::AlwaysOnClockToggleDark),
                3 => queue.push(Command::AlwaysOnClockDisable),
                _ => {}
            }
            Some(0)
        }
        _ => None,
    }
}

fn current_hhmmss() -> String {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    windows_core::link!("kernel32.dll" "system" fn GetLocalTime(lp: *mut SystemTimeWin));
    let mut st = SystemTimeWin::default();
    // SAFETY: valid SYSTEMTIME struct pointer.
    unsafe { GetLocalTime(&mut st) };
    format!("{:02}:{:02}:{:02}", st.hour, st.minute, st.second)
}

fn set_topmost_pos(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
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
    // SAFETY: valid HWND and HWND_TOPMOST sentinel.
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
