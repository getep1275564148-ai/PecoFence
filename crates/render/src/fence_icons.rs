//! Built-in vector preset icons and custom uploaded image renderer for fences/folders.
//!
//! Used on both the collapsed 84×84 DIP Liquid Glass tile and the expanded title bar's
//! leading icon slot so every fence can carry a crisp, scalable custom emblem.

use crate::backdrop::Image;
use crate::bitmaps::BitmapCache;
use crate::theme::with_alpha;
use windows_canvas::{ColorF, DrawingSession, Ellipse, Rect, RoundedRect, Vector2};
use windows_core::Result;

/// Available built-in vector preset icons `(id, Chinese display label)`.
pub const PRESET_ICONS: &[(&str, &str)] = &[
    ("folder", "文件夹"),
    ("docs", "文件文档"),
    ("games", "游戏"),
    ("booster", "加速器"),
    ("dev", "编程开发"),
    ("media", "影音图片"),
    ("tools", "系统工具"),
    ("download", "下载"),
    ("cloud", "网盘云端"),
    ("star", "常用收藏"),
];

/// A resolved custom icon ready to draw on a fence's 84×84 collapsed tile or title bar.
#[derive(Clone, Copy)]
pub enum CustomFenceIcon<'a> {
    Preset(&'a str),
    Image { key: &'a str, image: &'a Image },
}

/// Draws either a built-in vector preset icon or a user-uploaded image fitted cleanly inside `rect`.
pub fn draw_custom_icon(
    session: &DrawingSession<'_>,
    bitmaps: &mut BitmapCache,
    icon: CustomFenceIcon<'_>,
    rect: Rect,
    alpha: f32,
) -> Result<()> {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.005 {
        return Ok(());
    }
    match icon {
        CustomFenceIcon::Preset(id) => draw_preset_icon(session, id, rect, a),
        CustomFenceIcon::Image { key, image } => {
            if let Ok(bmp) = bitmaps.get_or_upload(session, key, image) {
                // Aspect-fit centered inside `rect` so rectangular logos never distort.
                let rw = rect.width().max(1.0);
                let rh = rect.height().max(1.0);
                let iw = image.width.max(1) as f32;
                let ih = image.height.max(1) as f32;
                let s = (rw / iw).min(rh / ih);
                let dw = iw * s;
                let dh = ih * s;
                let dst = Rect::from_xywh(
                    rect.left + (rw - dw) * 0.5,
                    rect.top + (rh - dh) * 0.5,
                    dw,
                    dh,
                );
                session.draw_bitmap(&bmp, &dst, a);
            }
            Ok(())
        }
    }
}

/// Renders one of the 10 crisp Direct2D vector preset icons scaled smoothly to `rect`.
pub fn draw_preset_icon(
    session: &DrawingSession<'_>,
    id: &str,
    rect: Rect,
    alpha: f32,
) -> Result<()> {
    let x = rect.left;
    let y = rect.top;
    let s = rect.width().min(rect.height()).max(8.0);
    let ox = x + (rect.width() - s) * 0.5;
    let oy = y + (rect.height() - s) * 0.5;
    let pt = |nx: f32, ny: f32| Vector2::new(ox + nx * s, oy + ny * s);
    let rc = |nx: f32, ny: f32, nw: f32, nh: f32| {
        Rect::from_xywh(ox + nx * s, oy + ny * s, nw * s, nh * s)
    };
    let rgba = |r: u8, g: u8, b: u8, af: f32| {
        with_alpha(
            ColorF {
                r: f32::from(r) / 255.0,
                g: f32::from(g) / 255.0,
                b: f32::from(b) / 255.0,
                a: 1.0,
            },
            af * alpha,
        )
    };
    let stroke_w = (s * 0.065).clamp(1.2, 3.0);

    match id {
        "docs" => {
            // Crisp sky-blue document sheet with subtle folded corner & text lines.
            let back = session.create_solid_brush(rgba(56, 139, 253, 0.94))?;
            let top = session.create_solid_brush(rgba(130, 192, 255, 0.96))?;
            let line = session.create_solid_brush(rgba(255, 255, 255, 0.90))?;
            let rim = session.create_solid_brush(rgba(255, 255, 255, 0.32))?;
            let body = RoundedRect::uniform(rc(0.16, 0.10, 0.68, 0.80), s * 0.12);
            session.fill_rounded_rect(&body, &back);
            session.draw_rounded_rect(&body, &rim, (s * 0.025).max(0.8));
            session.fill_rounded_rect(
                &RoundedRect::uniform(rc(0.56, 0.10, 0.28, 0.22), s * 0.08),
                &top,
            );
            session.draw_line(pt(0.28, 0.42), pt(0.72, 0.42), &line, stroke_w);
            session.draw_line(pt(0.28, 0.58), pt(0.72, 0.58), &line, stroke_w);
            session.draw_line(pt(0.28, 0.74), pt(0.56, 0.74), &line, stroke_w);
        }
        "games" => {
            // Vivid violet-indigo gamepad controller with D-pad & glowing action buttons.
            let body_br = session.create_solid_brush(rgba(124, 92, 255, 0.95))?;
            let grip_br = session.create_solid_brush(rgba(96, 68, 224, 0.95))?;
            let rim = session.create_solid_brush(rgba(255, 255, 255, 0.34))?;
            let dpad = session.create_solid_brush(rgba(255, 255, 255, 0.92))?;
            let btn_a = session.create_solid_brush(rgba(52, 211, 153, 0.96))?;
            let btn_b = session.create_solid_brush(rgba(251, 113, 133, 0.96))?;
            session.fill_ellipse(&Ellipse::circle(pt(0.24, 0.56), s * 0.20), &grip_br);
            session.fill_ellipse(&Ellipse::circle(pt(0.76, 0.56), s * 0.20), &grip_br);
            let pad = RoundedRect::uniform(rc(0.14, 0.28, 0.72, 0.44), s * 0.20);
            session.fill_rounded_rect(&pad, &body_br);
            session.draw_rounded_rect(&pad, &rim, (s * 0.025).max(0.8));
            // Left D-pad cross.
            session.draw_line(pt(0.24, 0.50), pt(0.42, 0.50), &dpad, stroke_w);
            session.draw_line(pt(0.33, 0.41), pt(0.33, 0.59), &dpad, stroke_w);
            // Right ABXY dots.
            let r = (s * 0.055).max(1.5);
            session.fill_ellipse(&Ellipse::circle(pt(0.65, 0.45), r), &btn_a);
            session.fill_ellipse(&Ellipse::circle(pt(0.75, 0.55), r), &btn_b);
        }
        "booster" => {
            // Neon emerald-cyan game accelerator badge with lightning bolt.
            let disc = session.create_solid_brush(rgba(16, 185, 165, 0.94))?;
            let glow = session.create_solid_brush(rgba(52, 232, 200, 0.30))?;
            let rim = session.create_solid_brush(rgba(255, 255, 255, 0.42))?;
            let bolt = session.create_solid_brush(rgba(255, 255, 255, 0.98))?;
            let card = RoundedRect::uniform(rc(0.10, 0.10, 0.80, 0.80), s * 0.24);
            session.fill_rounded_rect(&card, &disc);
            session.fill_ellipse(&Ellipse::circle(pt(0.50, 0.46), s * 0.30), &glow);
            session.draw_rounded_rect(&card, &rim, (s * 0.025).max(0.8));
            // Stylized lightning bolt.
            let bw = (s * 0.095).clamp(1.6, 4.2);
            session.draw_line(pt(0.56, 0.22), pt(0.36, 0.52), &bolt, bw);
            session.draw_line(pt(0.36, 0.52), pt(0.60, 0.52), &bolt, bw);
            session.draw_line(pt(0.60, 0.52), pt(0.42, 0.80), &bolt, bw);
        }
        "dev" => {
            // Deep slate-navy developer terminal badge with prompt `>_`.
            let bg = session.create_solid_brush(rgba(30, 41, 59, 0.95))?;
            let bar = session.create_solid_brush(rgba(51, 65, 85, 0.95))?;
            let rim = session.create_solid_brush(rgba(148, 163, 184, 0.45))?;
            let accent = session.create_solid_brush(rgba(56, 189, 248, 0.98))?;
            let card = RoundedRect::uniform(rc(0.10, 0.14, 0.80, 0.72), s * 0.14);
            session.fill_rounded_rect(&card, &bg);
            session.fill_rounded_rect(
                &RoundedRect::uniform(rc(0.10, 0.14, 0.80, 0.18), s * 0.10),
                &bar,
            );
            session.draw_rounded_rect(&card, &rim, (s * 0.025).max(0.8));
            session.draw_line(pt(0.26, 0.46), pt(0.42, 0.58), &accent, stroke_w);
            session.draw_line(pt(0.42, 0.58), pt(0.26, 0.70), &accent, stroke_w);
            session.draw_line(pt(0.50, 0.70), pt(0.72, 0.70), &accent, stroke_w);
        }
        "media" => {
            // Warm coral-rose media badge with crisp play emblem.
            let bg = session.create_solid_brush(rgba(244, 63, 94, 0.94))?;
            let rim = session.create_solid_brush(rgba(255, 255, 255, 0.36))?;
            let play = session.create_solid_brush(rgba(255, 255, 255, 0.96))?;
            let card = RoundedRect::uniform(rc(0.10, 0.14, 0.80, 0.72), s * 0.20);
            session.fill_rounded_rect(&card, &bg);
            session.draw_rounded_rect(&card, &rim, (s * 0.025).max(0.8));
            let pw = (s * 0.085).clamp(1.6, 3.8);
            session.draw_line(pt(0.40, 0.34), pt(0.68, 0.50), &play, pw);
            session.draw_line(pt(0.68, 0.50), pt(0.40, 0.66), &play, pw);
            session.draw_line(pt(0.40, 0.66), pt(0.40, 0.34), &play, pw);
        }
        "tools" => {
            // Sleek metallic steel gear / utility emblem.
            let bg = session.create_solid_brush(rgba(100, 116, 139, 0.94))?;
            let ring = session.create_solid_brush(rgba(241, 245, 249, 0.95))?;
            let rim = session.create_solid_brush(rgba(255, 255, 255, 0.36))?;
            let card = RoundedRect::uniform(rc(0.10, 0.10, 0.80, 0.80), s * 0.22);
            session.fill_rounded_rect(&card, &bg);
            session.draw_rounded_rect(&card, &rim, (s * 0.025).max(0.8));
            session.draw_ellipse(&Ellipse::circle(pt(0.50, 0.50), s * 0.22), &ring, stroke_w * 1.15);
            for k in 0..6 {
                let ang = k as f32 * std::f32::consts::FRAC_PI_3;
                let c = ang.cos();
                let sn = ang.sin();
                session.draw_line(
                    pt(0.50 + c * 0.20, 0.50 + sn * 0.20),
                    pt(0.50 + c * 0.31, 0.50 + sn * 0.31),
                    &ring,
                    stroke_w,
                );
            }
        }
        "download" => {
            // Clean azure download tray + downward arrow.
            let bg = session.create_solid_brush(rgba(14, 165, 233, 0.94))?;
            let rim = session.create_solid_brush(rgba(255, 255, 255, 0.38))?;
            let ink = session.create_solid_brush(rgba(255, 255, 255, 0.96))?;
            let card = RoundedRect::uniform(rc(0.10, 0.10, 0.80, 0.80), s * 0.22);
            session.fill_rounded_rect(&card, &bg);
            session.draw_rounded_rect(&card, &rim, (s * 0.025).max(0.8));
            session.draw_line(pt(0.50, 0.26), pt(0.50, 0.62), &ink, stroke_w * 1.1);
            session.draw_line(pt(0.34, 0.48), pt(0.50, 0.64), &ink, stroke_w * 1.1);
            session.draw_line(pt(0.66, 0.48), pt(0.50, 0.64), &ink, stroke_w * 1.1);
            session.draw_line(pt(0.28, 0.74), pt(0.72, 0.74), &ink, stroke_w * 1.1);
        }
        "cloud" => {
            // Bright sky-blue cloud drive emblem.
            let c_main = session.create_solid_brush(rgba(96, 165, 250, 0.95))?;
            let c_hi = session.create_solid_brush(rgba(191, 219, 254, 0.96))?;
            session.fill_ellipse(&Ellipse::circle(pt(0.32, 0.58), s * 0.19), &c_main);
            session.fill_ellipse(&Ellipse::circle(pt(0.68, 0.58), s * 0.18), &c_main);
            session.fill_ellipse(&Ellipse::circle(pt(0.50, 0.44), s * 0.24), &c_hi);
            session.fill_rounded_rect(
                &RoundedRect::uniform(rc(0.26, 0.54, 0.48, 0.22), s * 0.10),
                &c_main,
            );
        }
        "star" => {
            // Warm golden favorites badge with crisp 5-point star silhouette.
            let bg = session.create_solid_brush(rgba(245, 158, 11, 0.95))?;
            let rim = session.create_solid_brush(rgba(255, 255, 255, 0.42))?;
            let star = session.create_solid_brush(rgba(255, 251, 235, 0.98))?;
            let card = RoundedRect::uniform(rc(0.10, 0.10, 0.80, 0.80), s * 0.24);
            session.fill_rounded_rect(&card, &bg);
            session.draw_rounded_rect(&card, &rim, (s * 0.025).max(0.8));
            let mut pts = [Vector2::new(0.0, 0.0); 5];
            for (k, slot) in pts.iter_mut().enumerate() {
                let ang = -std::f32::consts::FRAC_PI_2 + k as f32 * 2.0 * std::f32::consts::PI / 5.0;
                *slot = pt(0.50 + ang.cos() * 0.27, 0.52 + ang.sin() * 0.27);
            }
            let sw = (s * 0.075).clamp(1.4, 3.4);
            for k in 0..5 {
                session.draw_line(pts[k], pts[(k + 2) % 5], &star, sw);
            }
        }
        _ => {
            // "folder" (default): warm amber-gold classic folder with layered front flap.
            let tab = session.create_solid_brush(rgba(217, 148, 28, 0.96))?;
            let body = session.create_solid_brush(rgba(251, 191, 36, 0.96))?;
            let sheen = session.create_solid_brush(rgba(254, 240, 138, 0.45))?;
            let rim = session.create_solid_brush(rgba(255, 255, 255, 0.34))?;
            session.fill_rounded_rect(
                &RoundedRect::uniform(rc(0.10, 0.18, 0.38, 0.20), s * 0.08),
                &tab,
            );
            let front = RoundedRect::uniform(rc(0.10, 0.28, 0.80, 0.56), s * 0.13);
            session.fill_rounded_rect(&front, &body);
            session.fill_rounded_rect(
                &RoundedRect::uniform(rc(0.14, 0.32, 0.72, 0.12), s * 0.06),
                &sheen,
            );
            session.draw_rounded_rect(&front, &rim, (s * 0.025).max(0.8));
        }
    }
    Ok(())
}
