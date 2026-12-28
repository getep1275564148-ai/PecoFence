//! Built-in minimalist line-art vector preset icons (Lucide Icons, ISC License, 24×24 grid)
//! and custom uploaded image renderer for fences/folders.
//!
//! Designed specifically for Liquid Glass: pure crisp rounded-cap strokes with subtle glass
//! engraving depth and zero opaque backing slabs, so the underlying wallpaper refraction and
//! chromatic dispersion stay 100% visible through the 84×84 DIP collapsed tile.

use crate::backdrop::Image;
use crate::bitmaps::BitmapCache;
use crate::theme::with_alpha;
use kurbo::{BezPath, PathEl};
use windows_canvas::{
    CapStyle, ColorF, DrawingSession, LineJoin, Path, PathBuilder, PathFigure, Rect,
    StrokeStyleBuilder, Vector2,
};
use windows_core::Result;

/// Available built-in line-art vector preset icons `(id, Chinese display label)`.
pub const PRESET_ICONS: &[(&str, &str)] = &[
    ("folder", "文件夹"),
    ("docs", "文件文档"),
    ("games", "游戏"),
    ("booster", "加速器"),
    ("ai", "AI 助手"),
    ("sparkles", "AI 灵感"),
    ("system", "系统核心"),
    ("monitor", "电脑主机"),
    ("dev", "编程开发"),
    ("web", "网络浏览"),
    ("chat", "聊天社交"),
    ("media", "影音视频"),
    ("music", "音乐音频"),
    ("office", "办公商务"),
    ("tools", "系统工具"),
    ("download", "下载"),
    ("cloud", "网盘云端"),
    ("star", "常用收藏"),
];

/// Lucide Icons (ISC License) 24×24 pure-stroke SVG path sequences for each built-in preset.
pub fn preset_svg_paths(id: &str) -> &'static [&'static str] {
    match id {
        // Lucide `file-text`
        "docs" => &[
            "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
            "M14 2v4a2 2 0 0 0 2 2h4",
            "M10 9H8",
            "M16 13H8",
            "M16 17H8",
        ],
        // Lucide `gamepad-2`
        "games" => &[
            "M6 11h4",
            "M8 9v4",
            "M17 11h.01",
            "M14 14h.01",
            "M17.32 5H6.68a4 4 0 0 0-3.978 3.59l-.017.152C2.604 9.416 2 14.456 2 16a3 3 0 0 0 3 3c1 0 1.5-.5 2-1l1.414-1.414A2 2 0 0 1 9.828 16h4.344a2 2 0 0 1 1.414.586L17 18c.5.5 1 1 2 1a3 3 0 0 0 3-3c0-1.545-.604-6.584-.685-7.258q-.01-.075-.017-.151A4 4 0 0 0 17.32 5Z",
        ],
        // Lucide `zap`
        "booster" => &[
            "M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.9 6.02A1 1 0 0 0 13 9h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.9-6.02A1 1 0 0 0 11 15z",
        ],
        // Lucide `bot`
        "ai" => &[
            "M12 8V4H8",
            "M6 8h12a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2Z",
            "M2 14h2",
            "M20 14h2",
            "M9 13v2",
            "M15 13v2",
        ],
        // Lucide `sparkles`
        "sparkles" => &[
            "M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z",
            "M20 3v4",
            "M22 5h-4",
            "M4 17v2",
            "M5 18H3",
        ],
        // Lucide `cpu`
        "system" => &[
            "M6 4h12a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z",
            "M10 9h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1Z",
            "M15 2v2",
            "M15 20v2",
            "M2 15h2",
            "M2 9h2",
            "M20 15h2",
            "M20 9h2",
            "M9 2v2",
            "M9 20v2",
        ],
        // Lucide `monitor`
        "monitor" => &[
            "M4 3h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Z",
            "M8 21h8",
            "M12 17v4",
        ],
        // Lucide `terminal`
        "dev" => &["m4 17 6-6-6-6", "M12 19h8"],
        // Lucide `globe`
        "web" => &[
            "M22 12A10 10 0 1 1 2 12a10 10 0 1 1 20 0Z",
            "M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z",
            "M2 12h20",
        ],
        // Lucide `message-circle`
        "chat" => &["M7.9 20A9 9 0 1 0 4 16.1L2 22Z"],
        // Lucide `clapperboard`
        "media" => &[
            "M20.2 6 3 11l-.9-2.4c-.3-1.1.3-2.2 1.3-2.5l13.5-4c1.1-.3 2.2.3 2.5 1.3Z",
            "m6.2 5.3 3.1 8.6",
            "m11.2 3.8 3.1 8.6",
            "M2 12h20v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z",
        ],
        // Lucide `music`
        "music" => &[
            "M9 18V5l12-2v13",
            "M9 18a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z",
            "M21 16a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z",
        ],
        // Lucide `briefcase`
        "office" => &[
            "M16 20V4a2 2 0 0 0-2-2h-4a2 2 0 0 0-2 2v16",
            "M4 6h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2Z",
        ],
        // Lucide `wrench`
        "tools" => &[
            "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z",
        ],
        // Lucide `download`
        "download" => &[
            "M12 15V3",
            "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
            "m7 10 5 5 5-5",
        ],
        // Lucide `cloud`
        "cloud" => &["M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z"],
        // Lucide `star`
        "star" => &[
            "M11.525 2.295a.53.53 0 0 1 .95 0l2.31 4.679a2.123 2.123 0 0 0 1.595 1.16l5.166.756a.53.53 0 0 1 .294.904l-3.736 3.638a2.123 2.123 0 0 0-.611 1.878l.882 5.144a.53.53 0 0 1-.771.56l-4.618-2.428a2.122 2.122 0 0 0-1.973 0L6.396 21.01a.53.53 0 0 1-.77-.56l.881-5.144a2.123 2.123 0 0 0-.611-1.878L2.16 9.795a.53.53 0 0 1 .294-.906l5.165-.755a2.122 2.122 0 0 0 1.597-1.16z",
        ],
        // Lucide `folder` (default)
        _ => &[
            "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
        ],
    }
}

/// A resolved custom icon ready to draw on a fence's 84×84 collapsed tile or title bar.
#[derive(Clone, Copy)]
pub enum CustomFenceIcon<'a> {
    Preset(&'a str),
    Image { key: &'a str, image: &'a Image },
}

/// Draws either a built-in pure-stroke vector preset icon (tinted with `ink` to harmonize with
/// the glass surface) or a user-uploaded image fitted cleanly inside `rect`.
pub fn draw_custom_icon(
    session: &DrawingSession<'_>,
    bitmaps: &mut BitmapCache,
    icon: CustomFenceIcon<'_>,
    rect: Rect,
    ink: ColorF,
    alpha: f32,
) -> Result<()> {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.005 {
        return Ok(());
    }
    match icon {
        CustomFenceIcon::Preset(id) => draw_preset_icon(session, id, rect, ink, a),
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

/// Converts a `kurbo::BezPath` (in 24×24 SVG icon coordinates) into a scaled Direct2D `Path`.
fn build_scaled_path(
    session: &DrawingSession<'_>,
    shape: &BezPath,
    ox: f32,
    oy: f32,
    scale: f32,
) -> Result<Path> {
    enum Pen {
        Up(PathBuilder),
        Down(PathFigure),
    }
    let map = |p: kurbo::Point| Vector2::new(ox + p.x as f32 * scale, oy + p.y as f32 * scale);
    let mut pen = Pen::Up(session.path_builder(true)?);
    let mut at = kurbo::Point::ZERO;
    for el in shape.elements() {
        pen = match (pen, *el) {
            (Pen::Up(path), PathEl::MoveTo(p)) => Pen::Down(path.begin(map(p))),
            (Pen::Down(figure), PathEl::MoveTo(p)) => Pen::Down(figure.end_open().begin(map(p))),
            (Pen::Down(figure), PathEl::LineTo(p)) => Pen::Down(figure.line_to(map(p))),
            (Pen::Down(figure), PathEl::QuadTo(c, p)) => {
                let (a, b) = (at + (c - at) * (2.0 / 3.0), p + (c - p) * (2.0 / 3.0));
                Pen::Down(figure.bezier_to(map(a), map(b), map(p)))
            }
            (Pen::Down(figure), PathEl::CurveTo(a, b, p)) => {
                Pen::Down(figure.bezier_to(map(a), map(b), map(p)))
            }
            (Pen::Down(figure), PathEl::ClosePath) => Pen::Up(figure.close()),
            (up, _) => up,
        };
        at = el.end_point().unwrap_or(at);
    }
    match pen {
        Pen::Up(path) => path.build(),
        Pen::Down(figure) => figure.end_open().build(),
    }
}

/// Renders one of the 10 crisp Lucide pure-line vector preset icons scaled smoothly to `rect`.
/// Uses zero opaque fills so the Liquid Glass backdrop and specular rim remain fully visible.
pub fn draw_preset_icon(
    session: &DrawingSession<'_>,
    id: &str,
    rect: Rect,
    ink: ColorF,
    alpha: f32,
) -> Result<()> {
    let s = rect.width().min(rect.height()).max(8.0);
    let ox = rect.left + (rect.width() - s) * 0.5;
    let oy = rect.top + (rect.height() - s) * 0.5;
    let k = s / 24.0;
    // Slightly lighter proportional weight at large 42 DIP tile sizes for refined Liquid Glass feel,
    // staying crisp (>=1.3 DIP) at 18 DIP title-bar sizes.
    let stroke_w = (k * 1.62).clamp(1.30, 2.75);

    let style_builder = StrokeStyleBuilder::new()
        .caps(CapStyle::Round)
        .dash_cap(CapStyle::Round)
        .line_join(LineJoin::Round);
    let stroke_style = session.stroke_style(&style_builder, &[]).ok();

    let is_light_ink = (0.299 * ink.r + 0.587 * ink.g + 0.114 * ink.b) > 0.5;
    let shadow_color = if is_light_ink {
        ColorF {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.24 * alpha,
        }
    } else {
        ColorF {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.30 * alpha,
        }
    };
    let main_color = with_alpha(ink, (ink.a.max(0.92)) * 0.92 * alpha);
    let shadow_brush = session.create_solid_brush(shadow_color)?;
    let main_brush = session.create_solid_brush(main_color)?;
    let shadow_dy = (s * 0.025).clamp(0.45, 1.15);

    let paths = preset_svg_paths(id);
    for &d in paths {
        let Ok(bez) = BezPath::from_svg(d) else {
            continue;
        };
        // Subtle etched-glass drop shadow so thin strokes remain crisp over busy wallpapers.
        if let Ok(sh_path) = build_scaled_path(session, &bez, ox, oy + shadow_dy, k) {
            if let Some(st) = &stroke_style {
                session.draw_path_styled(&sh_path, &shadow_brush, stroke_w, st);
            } else {
                session.draw_path(&sh_path, &shadow_brush, stroke_w);
            }
        }
        if let Ok(main_path) = build_scaled_path(session, &bez, ox, oy, k) {
            if let Some(st) = &stroke_style {
                session.draw_path_styled(&main_path, &main_brush, stroke_w, st);
            } else {
                session.draw_path(&main_path, &main_brush, stroke_w);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;

    #[test]
    fn all_preset_svg_paths_parse_cleanly() {
        for &(id, _) in PRESET_ICONS {
            let paths = preset_svg_paths(id);
            assert!(!paths.is_empty(), "preset {id} must have SVG paths");
            for &d in paths {
                let bez = BezPath::from_svg(d)
                    .unwrap_or_else(|e| panic!("preset {id} SVG parse failed: {e:?} for `{d}`"));
                let bb = bez.bounding_box();
                assert!(
                    bb.x0 >= -0.5 && bb.y0 >= -0.5 && bb.x1 <= 24.5 && bb.y1 <= 24.5,
                    "preset {id} bounds out of 24x24 viewBox: {bb:?}"
                );
            }
        }
    }
}
