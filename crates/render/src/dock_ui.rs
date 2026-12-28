//! Direct2D + real GPU Liquid Glass renderer for the built-in Dock Bar plugin.
//!
//! Renders a floating Liquid Glass capsule pill along any monitor edge (Bottom / Top / Left /
//! Right), with:
//! - Real `GpuGlass` wallpaper refraction + live Wallpaper Engine frame support + Fresnel rim
//! - macOS-style smooth parabolic hover magnification (icons naturally lift out of the capsule)
//! - Crisp floating app-name micro-pill tooltip above/beside the hovered icon
//! - Luminous drop-insertion indicator bar when dragging apps/files from desktop, fences, or Explorer
//! - Clean empty-state guidance when no apps are pinned yet

use crate::backdrop::Image;
use crate::soft_bin_ui::{SoftBinLook, TileGlassBackdrop};
use crate::theme::{Lens, font_text, with_alpha};
use pecofence_core::model::DockEdge;
use windows_canvas::{
    ColorF, DrawingSession, FontWeight, GradientStop, ParagraphAlignment, Rect, RoundedRect,
    TextAlignment, TextFormat, Vector2, WordWrapping,
};
use windows_core::Result;

/// Maximum parabolic hover scale factor (`1.0` at rest, up to `1.42×` at cursor center).
pub const DOCK_MAG_PEAK: f32 = 1.42;
/// Padding inside the glass capsule around icons along the main axis (DIPs).
pub const PILL_PAD_MAIN_DIP: f32 = 14.0;
/// Padding inside the glass capsule along the cross axis (DIPs).
pub const PILL_PAD_CROSS_DIP: f32 = 9.0;
/// Gap between adjacent icons inside the capsule (DIPs).
pub const ITEM_GAP_DIP: f32 = 8.0;
/// Extra room above/beside the capsule for magnified icon pop-out + floating name pill (DIPs).
pub const POPOUT_HEADROOM_DIP: f32 = 44.0;
/// Outer breathing margin around the glass capsule so anti-aliased edges never clip (DIPs).
pub const OUTER_MARGIN_DIP: f32 = 8.0;
/// Empty-state pill width along main axis (DIPs).
pub const EMPTY_PILL_MAIN_DIP: f32 = 244.0;

/// One pinned item passed into [`DockRenderer::draw`].
pub struct DockItemDraw<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub icon: Option<&'a Image>,
    /// Current animated scale (`1.0..=DOCK_MAG_PEAK`).
    pub scale: f32,
    /// Brief launch/click bounce progress (`0.0..=1.0`).
    pub bounce: f32,
    pub hovered: bool,
    pub pressed: bool,
}

/// Complete layout geometry of the Dock window in logical DIPs, shared between renderer and hit-test.
#[derive(Clone, Debug)]
pub struct DockLayout {
    pub win_w: f32,
    pub win_h: f32,
    pub pill: Rect,
    pub item_rects: Vec<Rect>,
    pub edge: DockEdge,
    pub icon_size: f32,
}

impl DockLayout {
    /// Computes window bounds, glass capsule rectangle, and every icon's animated bounding rect.
    pub fn compute(edge: DockEdge, icon_size: f32, scales: &[f32], bounces: &[f32]) -> Self {
        let base = icon_size.clamp(36.0, 68.0);
        let horizontal = matches!(edge, DockEdge::Bottom | DockEdge::Top);
        let n = scales.len();

        // Main-axis span of all icons (at their current animated scales).
        let content_main = if n == 0 {
            EMPTY_PILL_MAIN_DIP - PILL_PAD_MAIN_DIP * 2.0
        } else {
            let sum: f32 = scales.iter().map(|&s| base * s.clamp(1.0, DOCK_MAG_PEAK)).sum();
            sum + ITEM_GAP_DIP * (n.saturating_sub(1) as f32)
        };
        let pill_main = (content_main + PILL_PAD_MAIN_DIP * 2.0).max(base + PILL_PAD_MAIN_DIP * 2.0);
        let pill_cross = base + PILL_PAD_CROSS_DIP * 2.0;

        // Reserve space for maximum magnification along main axis so the window never jitters on hover.
        let max_mag_extra = if n == 0 {
            0.0
        } else {
            // Up to ~3.2 neighbors expand simultaneously under the cosine bell.
            base * (DOCK_MAG_PEAK - 1.0) * (n.min(4) as f32) * 0.72 + 12.0
        };
        let total_main = (pill_main.max(
            (n as f32 * base + ITEM_GAP_DIP * n.saturating_sub(1) as f32 + PILL_PAD_MAIN_DIP * 2.0)
                + max_mag_extra,
        ) + OUTER_MARGIN_DIP * 2.0)
            .ceil();
        let total_cross = (pill_cross + POPOUT_HEADROOM_DIP + OUTER_MARGIN_DIP * 2.0).ceil();

        let (win_w, win_h, pill) = match edge {
            DockEdge::Bottom => {
                let px = (total_main - pill_main) * 0.5;
                let py = POPOUT_HEADROOM_DIP + OUTER_MARGIN_DIP;
                (
                    total_main,
                    total_cross,
                    Rect::from_xywh(px, py, pill_main, pill_cross),
                )
            }
            DockEdge::Top => {
                let px = (total_main - pill_main) * 0.5;
                let py = OUTER_MARGIN_DIP;
                (
                    total_main,
                    total_cross,
                    Rect::from_xywh(px, py, pill_main, pill_cross),
                )
            }
            DockEdge::Left => {
                let px = OUTER_MARGIN_DIP;
                let py = (total_main - pill_main) * 0.5;
                (
                    total_cross,
                    total_main,
                    Rect::from_xywh(px, py, pill_cross, pill_main),
                )
            }
            DockEdge::Right => {
                let px = POPOUT_HEADROOM_DIP + OUTER_MARGIN_DIP;
                let py = (total_main - pill_main) * 0.5;
                (
                    total_cross,
                    total_main,
                    Rect::from_xywh(px, py, pill_cross, pill_main),
                )
            }
        };

        let mut item_rects = Vec::with_capacity(n);
        if n > 0 {
            let mut cursor = if horizontal {
                pill.left + PILL_PAD_MAIN_DIP
            } else {
                pill.top + PILL_PAD_MAIN_DIP
            };
            for i in 0..n {
                let sc = scales[i].clamp(1.0, DOCK_MAG_PEAK);
                let sz = base * sc;
                let bounce_dip = bounces.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0) * 10.0;
                // Anchored to the inner edge so magnified icons gracefully lift outward from the bar.
                let rect = match edge {
                    DockEdge::Bottom => {
                        let bottom = pill.bottom - PILL_PAD_CROSS_DIP - bounce_dip;
                        Rect::from_xywh(cursor, bottom - sz, sz, sz)
                    }
                    DockEdge::Top => {
                        let top = pill.top + PILL_PAD_CROSS_DIP + bounce_dip;
                        Rect::from_xywh(cursor, top, sz, sz)
                    }
                    DockEdge::Left => {
                        let left = pill.left + PILL_PAD_CROSS_DIP + bounce_dip;
                        Rect::from_xywh(left, cursor, sz, sz)
                    }
                    DockEdge::Right => {
                        let right = pill.right - PILL_PAD_CROSS_DIP - bounce_dip;
                        Rect::from_xywh(right - sz, cursor, sz, sz)
                    }
                };
                item_rects.push(rect);
                cursor += sz + ITEM_GAP_DIP;
            }
        }

        Self {
            win_w,
            win_h,
            pill,
            item_rects,
            edge,
            icon_size: base,
        }
    }

    /// Computes parabolic target scale for every icon given the cursor's main-axis coordinate.
    pub fn target_scales(
        count: usize,
        base: f32,
        pill_start_main: f32,
        cursor_main: Option<f32>,
        magnify: bool,
    ) -> Vec<f32> {
        if count == 0 {
            return Vec::new();
        }
        let Some(c) = cursor_main.filter(|_| magnify) else {
            return vec![1.0; count];
        };
        let radius = (base * 2.55).max(105.0);
        let stride = base + ITEM_GAP_DIP;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let center = pill_start_main + PILL_PAD_MAIN_DIP + i as f32 * stride + base * 0.5;
            let dist = (c - center).abs();
            if dist < radius {
                let u = dist / radius;
                let cos_v = (u * std::f32::consts::FRAC_PI_2).cos();
                out.push(1.0 + (DOCK_MAG_PEAK - 1.0) * cos_v * cos_v);
            } else {
                out.push(1.0);
            }
        }
        out
    }

    /// Hit-tests a DIP point against icons (with generous vertical/horizontal hover apron).
    pub fn hit_item(&self, x: f32, y: f32) -> Option<usize> {
        for (i, r) in self.item_rects.iter().enumerate() {
            let pad = ITEM_GAP_DIP * 0.5;
            if x >= r.left - pad && x <= r.right + pad && y >= r.top - pad && y <= r.bottom + pad {
                return Some(i);
            }
        }
        None
    }

    /// Returns whether `(x, y)` lies on the glass capsule or any icon.
    pub fn hit_dock(&self, x: f32, y: f32) -> bool {
        if self.hit_item(x, y).is_some() {
            return true;
        }
        x >= self.pill.left && x <= self.pill.right && y >= self.pill.top && y <= self.pill.bottom
    }

    /// Computes the insertion slot index `0..=len` for drag-drop or internal reorder.
    pub fn drop_slot(&self, x: f32, y: f32) -> usize {
        let horizontal = matches!(self.edge, DockEdge::Bottom | DockEdge::Top);
        let coord = if horizontal { x } else { y };
        for (i, r) in self.item_rects.iter().enumerate() {
            let mid = if horizontal {
                (r.left + r.right) * 0.5
            } else {
                (r.top + r.bottom) * 0.5
            };
            if coord < mid {
                return i;
            }
        }
        self.item_rects.len()
    }
}

pub struct DockRenderer {
    tip_fmt: TextFormat,
    hint_fmt: TextFormat,
}

impl DockRenderer {
    pub fn new(locale: &str) -> Result<Self> {
        let tip_fmt = TextFormat::with_locale(font_text(), 12.0, FontWeight::SEMI_BOLD, locale)?
            .with_alignment(TextAlignment::Center)
            .with_paragraph_alignment(ParagraphAlignment::Center)
            .with_word_wrapping(WordWrapping::NoWrap);
        let hint_fmt = TextFormat::with_locale(font_text(), 12.5, FontWeight::MEDIUM, locale)?
            .with_alignment(TextAlignment::Center)
            .with_paragraph_alignment(ParagraphAlignment::Center)
            .with_word_wrapping(WordWrapping::NoWrap);
        Ok(Self { tip_fmt, hint_fmt })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        s: &DrawingSession<'_>,
        layout: &DockLayout,
        items: &[DockItemDraw<'_>],
        look: &SoftBinLook,
        hot_drop: bool,
        drop_slot: Option<usize>,
        pointer_in: bool,
        mut glass_bg: Option<TileGlassBackdrop<'_>>,
    ) -> Result<()> {
        s.clear(ColorF::TRANSPARENT);

        let pill = layout.pill;
        let min_side = pill.width().min(pill.height());
        let radius = (min_side * 0.36).clamp(16.0, 26.0);

        // 1. Real GPU Liquid Glass pass scoped strictly to the capsule rect.
        let mut drew_gpu_glass = false;
        if look.use_gpu_glass
            && let Some(bg_ctx) = glass_bg.as_mut()
            && !bg_ctx.wallpaper.is_empty()
        {
            let sc = bg_ctx.scale;
            let px_off_x = (pill.left * sc).round() as i32;
            let px_off_y = (pill.top * sc).round() as i32;
            let px_w = (pill.width() * sc).round().max(1.0) as i32;
            let px_h = (pill.height() * sc).round().max(1.0) as i32;
            let inner_px = [
                bg_ctx.screen_rect[0] + px_off_x,
                bg_ctx.screen_rect[1] + px_off_y,
                px_w,
                px_h,
            ];
            bg_ctx.gpu_glass.set_frost_dip(Some(look.blur_dip));
            bg_ctx.gpu_glass.set_lens(Lens {
                refraction: look.refraction,
                rim_light: if hot_drop {
                    (look.rim_light + 0.55).max(1.0)
                } else {
                    look.rim_light
                },
            });
            let hover_lift = if hot_drop {
                1.0
            } else if pointer_in {
                0.45
            } else {
                0.0
            };
            let mut live = bg_ctx.live;
            if let Some(l) = live.as_mut() {
                l.frost_sigma = look.blur_dip * sc;
            }
            if bg_ctx
                .gpu_glass
                .draw(
                    s,
                    &mut bg_ctx.bitmaps.glass_wallpaper,
                    bg_ctx.wallpaper,
                    inner_px,
                    px_h,
                    Vector2::new(px_off_x as f32, px_off_y as f32),
                    sc,
                    radius,
                    1.0,
                    hover_lift,
                    live.as_ref(),
                )
                .is_ok()
            {
                drew_gpu_glass = true;
            }
        }

        // 2. Translucent smoked/light veil over refracted GPU glass.
        let veil_scale = if drew_gpu_glass { 0.54 } else { 0.92 };
        let fill = ColorF {
            a: (look.bg.a * veil_scale + if pointer_in { 0.04 } else { 0.0 }).clamp(0.08, 0.86),
            ..look.bg
        };
        s.fill_rounded_rect(
            &RoundedRect::uniform(pill, radius),
            &s.create_solid_brush(fill)?,
        );

        // 3. Diagonal Liquid Glass Fresnel specular sheen.
        let sheen_a = if hot_drop { 0.20 } else { look.sheen.a.max(0.08) };
        let sheen_grad = s.create_linear_gradient(
            Vector2::new(pill.left, pill.top),
            Vector2::new(pill.right * 0.78, pill.bottom * 0.85),
            &[
                GradientStop::new(0.0, ColorF::new(1.0, 1.0, 1.0, sheen_a)),
                GradientStop::new(0.42, ColorF::TRANSPARENT),
                GradientStop::new(1.0, ColorF::new(1.0, 1.0, 1.0, sheen_a * 0.25)),
            ],
        )?;
        s.fill_rounded_rect(&RoundedRect::uniform(pill, radius), &sheen_grad);

        // 4. Fresnel directional rim (highlights with accent tint during OLE drag-over).
        let rim_color = if hot_drop {
            with_alpha(look.accent, 0.92)
        } else if pointer_in {
            with_alpha(look.rim, (look.rim.a + 0.14).min(0.82))
        } else {
            look.rim
        };
        let rim_w = if hot_drop {
            1.65
        } else {
            look.rim_width.max(0.85)
        };
        if rim_w > 0.05 && rim_color.a > 0.01 {
            let inset = Rect::new(
                pill.left + 0.5,
                pill.top + 0.5,
                pill.right - 0.5,
                pill.bottom - 0.5,
            );
            let rim_grad = s.create_linear_gradient(
                Vector2::new(inset.left, inset.top),
                Vector2::new(inset.right, inset.bottom),
                &[
                    GradientStop::new(0.0, rim_color),
                    GradientStop::new(0.5, with_alpha(rim_color, rim_color.a * 0.30)),
                    GradientStop::new(1.0, with_alpha(rim_color, rim_color.a * 0.72)),
                ],
            )?;
            s.draw_rounded_rect(
                &RoundedRect::uniform(inset, (radius - 0.5).max(1.0)),
                &rim_grad,
                rim_w,
            );
        }

        // 5. Empty state hint or pinned icons.
        if items.is_empty() {
            let text_br = s.create_solid_brush(with_alpha(look.icon, 0.80))?;
            let msg = if hot_drop {
                "松手固定到 Dock 栏"
            } else {
                "拖入应用固定到 Dock · 右键添加"
            };
            s.draw_text(msg, &self.hint_fmt, &pill, &text_br);
            return Ok(());
        }

        let mut hovered_tip: Option<(&str, Rect)> = None;
        for (i, item) in items.iter().enumerate() {
            let Some(&rect) = layout.item_rects.get(i) else {
                continue;
            };
            let draw_r = if item.pressed {
                let shrink = rect.width() * 0.05;
                Rect::new(
                    rect.left + shrink,
                    rect.top + shrink,
                    rect.right - shrink,
                    rect.bottom - shrink,
                )
            } else {
                rect
            };

            if let Some(img) = item.icon
                && let Some(bg_ctx) = glass_bg.as_mut()
                && let Ok(bmp) = bg_ctx.bitmaps.get_or_upload(s, item.key, img)
            {
                // Aspect-fit inside draw_r so wide/tall icons never stretch.
                let iw = img.width.max(1) as f32;
                let ih = img.height.max(1) as f32;
                let fit = (draw_r.width() / iw).min(draw_r.height() / ih);
                let dw = iw * fit;
                let dh = ih * fit;
                let dst = Rect::from_xywh(
                    draw_r.left + (draw_r.width() - dw) * 0.5,
                    draw_r.top + (draw_r.height() - dh) * 0.5,
                    dw,
                    dh,
                );
                s.draw_bitmap(&bmp, &dst, 1.0);
            } else {
                // Minimalist rounded-square stroke placeholder while icon loads.
                let stroke_br = s.create_solid_brush(with_alpha(look.icon, 0.65))?;
                let inner = Rect::new(
                    draw_r.left + 4.0,
                    draw_r.top + 4.0,
                    draw_r.right - 4.0,
                    draw_r.bottom - 4.0,
                );
                s.draw_rounded_rect(&RoundedRect::uniform(inner, 10.0), &stroke_br, 1.5);
            }

            // Subtle hover indicator dot beneath/beside the icon.
            if item.hovered {
                hovered_tip = Some((item.label, rect));
                let dot_br = s.create_solid_brush(with_alpha(look.icon, 0.86))?;
                let dot_r = 2.1;
                let (dx, dy) = match layout.edge {
                    DockEdge::Bottom => ((rect.left + rect.right) * 0.5, pill.bottom - 4.5),
                    DockEdge::Top => ((rect.left + rect.right) * 0.5, pill.top + 4.5),
                    DockEdge::Left => (pill.left + 4.5, (rect.top + rect.bottom) * 0.5),
                    DockEdge::Right => (pill.right - 4.5, (rect.top + rect.bottom) * 0.5),
                };
                s.fill_rounded_rect(
                    &RoundedRect::uniform(
                        Rect::from_xywh(dx - dot_r, dy - dot_r, dot_r * 2.0, dot_r * 2.0),
                        dot_r,
                    ),
                    &dot_br,
                );
            }
        }

        // 6. Luminous drop-insertion indicator bar while dragging files/apps over Dock.
        if let Some(slot) = drop_slot {
            let horizontal = matches!(layout.edge, DockEdge::Bottom | DockEdge::Top);
            let accent_br = s.create_solid_brush(with_alpha(look.accent, 0.96))?;
            let bar = if horizontal {
                let bx = if slot == 0 {
                    layout
                        .item_rects
                        .first()
                        .map_or(pill.left + PILL_PAD_MAIN_DIP, |r| r.left - ITEM_GAP_DIP * 0.5)
                } else if slot >= layout.item_rects.len() {
                    layout
                        .item_rects
                        .last()
                        .map_or(pill.right - PILL_PAD_MAIN_DIP, |r| r.right + ITEM_GAP_DIP * 0.5)
                } else {
                    (layout.item_rects[slot - 1].right + layout.item_rects[slot].left) * 0.5
                };
                Rect::from_xywh(bx - 1.5, pill.top + 10.0, 3.0, pill.height() - 20.0)
            } else {
                let by = if slot == 0 {
                    layout
                        .item_rects
                        .first()
                        .map_or(pill.top + PILL_PAD_MAIN_DIP, |r| r.top - ITEM_GAP_DIP * 0.5)
                } else if slot >= layout.item_rects.len() {
                    layout
                        .item_rects
                        .last()
                        .map_or(pill.bottom - PILL_PAD_MAIN_DIP, |r| r.bottom + ITEM_GAP_DIP * 0.5)
                } else {
                    (layout.item_rects[slot - 1].bottom + layout.item_rects[slot].top) * 0.5
                };
                Rect::from_xywh(pill.left + 10.0, by - 1.5, pill.width() - 20.0, 3.0)
            };
            s.fill_rounded_rect(&RoundedRect::uniform(bar, 1.5), &accent_br);
        }

        // 7. Floating frosted micro-pill tooltip for hovered app name (horizontal edges).
        if let Some((label, icon_r)) = hovered_tip
            && !label.is_empty()
            && matches!(layout.edge, DockEdge::Bottom | DockEdge::Top)
        {
            let char_w = label
                .chars()
                .map(|c| if c.is_ascii() { 7.2 } else { 12.6 })
                .sum::<f32>();
            let tip_w = (char_w + 20.0).clamp(48.0, (layout.win_w - 16.0).max(48.0));
            let tip_h = 22.0;
            let cx = (icon_r.left + icon_r.right) * 0.5;
            let tx = (cx - tip_w * 0.5).clamp(4.0, (layout.win_w - tip_w - 4.0).max(4.0));
            let ty = match layout.edge {
                DockEdge::Bottom => (icon_r.top - tip_h - 6.0).max(2.0),
                DockEdge::Top => (icon_r.bottom + 6.0).min((layout.win_h - tip_h - 2.0).max(2.0)),
                _ => 2.0,
            };
            let tip_r = Rect::from_xywh(tx, ty, tip_w, tip_h);
            let dark_bg = look.bg.r + look.bg.g + look.bg.b < 1.5;
            let tip_bg = if dark_bg {
                ColorF::new(0.08, 0.10, 0.15, 0.80)
            } else {
                ColorF::new(0.96, 0.97, 1.0, 0.86)
            };
            let tip_rim = if dark_bg {
                ColorF::new(1.0, 1.0, 1.0, 0.22)
            } else {
                ColorF::new(0.10, 0.14, 0.22, 0.16)
            };
            s.fill_rounded_rect(
                &RoundedRect::uniform(tip_r, tip_h * 0.5),
                &s.create_solid_brush(tip_bg)?,
            );
            s.draw_rounded_rect(
                &RoundedRect::uniform(tip_r, tip_h * 0.5),
                &s.create_solid_brush(tip_rim)?,
                0.8,
            );
            s.draw_text(
                label,
                &self.tip_fmt,
                &tip_r,
                &s.create_solid_brush(look.icon)?,
            );
        }

        Ok(())
    }
}
