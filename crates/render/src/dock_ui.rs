//! Direct2D + real GPU Liquid Glass renderer for the built-in Dock Bar plugin.
//!
//! Aesthetic & motion principles:
//! - Unified Liquid Glass material matching normal folder fences (`draw_plate` translucent veil
//!   and synced blur/refraction/rim parameters).
//! - Rock-steady Liquid Glass capsule: the capsule shell NEVER wobbles or slides during hover —
//!   only the icons (and optional merged recycle bin) gently scale (`1.0x..=1.24x`) in place.
//! - True Liquid Glass water-ripple reflection beneath each bottom-docked icon: vertically
//!   mirrored icon slices clipped cleanly inside the glass shelf with soft ripple phase shifts,
//!   smooth alpha decay, and a delicate water-surface sheen line.
//! - Optional macOS-style right/bottom merged Soft Recycle Bin separated by a crisp hairline
//!   divider, complete with 24° tilted lid hover cue, 420 ms liquid gulp animation, and count badge.

use crate::backdrop::Image;
use crate::soft_bin_ui::{SoftBinLook, TileGlassBackdrop, draw_trash_icon_animated};
use crate::theme::{Lens, font_text, with_alpha};
use pecofence_core::model::DockEdge;
use windows_canvas::{
    ColorF, DrawingSession, FontWeight, GradientStop, Matrix3x2, ParagraphAlignment, Rect,
    RoundedRect, TextAlignment, TextFormat, Vector2, WordWrapping,
};
use windows_core::Result;

/// Restrained, elegant peak hover magnification (`1.0x` at rest, `1.24x` peak under pointer).
pub const DOCK_MAG_PEAK: f32 = 1.24;
/// Base padding inside the glass capsule along the main axis (DIPs).
pub const PILL_PAD_MAIN_DIP: f32 = 14.0;
/// Extra grab-handle width on each end of the capsule when unlocked (DIPs).
pub const GRIP_PAD_DIP: f32 = 14.0;
/// Standard cross-axis padding inside the glass capsule (DIPs).
pub const PILL_PAD_CROSS_DIP: f32 = 9.0;
/// Bottom shelf room on `DockEdge::Bottom` to host the Liquid Glass water-ripple reflection (DIPs).
pub const REFLECTION_SHELF_DIP: f32 = 15.0;
/// Extra room on the outward side for lifted icon + floating name micro-pill (DIPs).
pub const POPOUT_HEADROOM_DIP: f32 = 46.0;
/// Outer breathing margin around the capsule so anti-aliased edges and guide lines never clip.
pub const OUTER_MARGIN_DIP: f32 = 10.0;
/// Empty-state pill length along the main axis (DIPs) when no apps and no merged bin.
pub const EMPTY_PILL_MAIN_DIP: f32 = 256.0;
/// Divider spacing between pinned apps and the merged Soft Recycle Bin slot (DIPs).
pub const BIN_DIVIDER_DIP: f32 = 16.0;

#[inline]
fn item_gap_for(base: f32) -> f32 {
    // Guarantees zero overlap at peak 1.24x in-place scaling across all icon sizes (40..=64 DIP).
    (base * 0.25).max(10.0)
}

/// One pinned item passed into [`DockRenderer::draw`].
pub struct DockItemDraw<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub icon: Option<&'a Image>,
    pub hovered: bool,
    pub pressed: bool,
    /// True while this item is actively lifted by the user for reordering or drag-out removal.
    pub hidden_for_drag: bool,
}

/// Optional merged Soft Recycle Bin slot rendered at the right/bottom end of the Dock capsule.
#[derive(Clone, Copy, Debug, Default)]
pub struct DockBinDraw {
    pub count: usize,
    pub hovered: bool,
    pub pressed: bool,
    pub hot_drop: bool,
    /// `0.0..=1.0` progress of the 420 ms liquid gulp animation when items land in the bin.
    pub gulp_t: f32,
}

/// Floating icon visual rendered directly under the cursor while reordering or dragging out.
pub struct DockDragVisual<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub icon: Option<&'a Image>,
    /// Cursor position in Dock window DIP coordinates.
    pub pos_dip: (f32, f32),
    /// True when the user dragged far enough outside the Dock to unpin on release.
    pub removing: bool,
}

/// Extra transient overlay state passed to [`DockRenderer::draw`].
pub struct DockOverlayState<'a> {
    pub hot_drop: bool,
    pub drop_slot: Option<usize>,
    pub pointer_in: bool,
    pub hover_alpha: f32,
    pub grip_hover: bool,
    pub locked: bool,
    pub dragging_bar: bool,
    pub snapped_center: bool,
    pub drag_visual: Option<DockDragVisual<'a>>,
    pub bin: Option<DockBinDraw>,
}

/// Complete layout geometry of the Dock window in logical DIPs, shared between renderer and hit-test.
#[derive(Clone, Debug)]
pub struct DockLayout {
    pub win_w: f32,
    pub win_h: f32,
    pub pill: Rect,
    pub grip_start: Option<Rect>,
    pub grip_end: Option<Rect>,
    pub item_rects: Vec<Rect>,
    pub item_scales: Vec<f32>,
    pub bin_divider: Option<(Vector2, Vector2)>,
    pub bin_rect: Option<Rect>,
    pub bin_scale: f32,
    pub edge: DockEdge,
    pub icon_size: f32,
    pub item_gap: f32,
    pub rest_center_main: f32,
}

#[inline]
fn hann_weight(u: f32) -> f32 {
    if u >= 1.0 {
        0.0
    } else {
        0.5 * (1.0 + (std::f32::consts::PI * u).cos())
    }
}

impl DockLayout {
    /// Computes rock-steady capsule geometry and gentle in-place magnified icon rects
    /// (plus an optional macOS-style right/bottom merged Soft Recycle Bin slot).
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        edge: DockEdge,
        icon_size: f32,
        count: usize,
        hover_alpha: f32,
        cursor_main: Option<f32>,
        bounces: &[f32],
        locked: bool,
        has_bin: bool,
    ) -> Self {
        let base = icon_size.clamp(36.0, 68.0);
        let gap = item_gap_for(base);
        let horizontal = matches!(edge, DockEdge::Bottom | DockEdge::Top);
        let stride = base + gap;
        let end_pad = PILL_PAD_MAIN_DIP + if locked { 0.0 } else { GRIP_PAD_DIP };
        let radius = (stride * 2.0).max(96.0);

        let apps_main = if count == 0 {
            if has_bin {
                0.0
            } else {
                EMPTY_PILL_MAIN_DIP - end_pad * 2.0
            }
        } else {
            count as f32 * base + gap * count.saturating_sub(1) as f32
        };
        let bin_extra = if has_bin {
            if count > 0 {
                BIN_DIVIDER_DIP + base
            } else {
                base
            }
        } else {
            0.0
        };
        let content_main = apps_main + bin_extra;
        // Capsule size stays 100% invariant during hover — zero wobble!
        let pill_main = (content_main + end_pad * 2.0).max(base + end_pad * 2.0);
        let pill_cross = if matches!(edge, DockEdge::Bottom) {
            base + PILL_PAD_CROSS_DIP + REFLECTION_SHELF_DIP
        } else {
            base + PILL_PAD_CROSS_DIP * 2.0
        };

        let total_main = (pill_main + OUTER_MARGIN_DIP * 2.0).ceil();
        let total_cross = (pill_cross + POPOUT_HEADROOM_DIP + OUTER_MARGIN_DIP * 2.0).ceil();
        let rest_center_main = total_main * 0.5;
        let pill_start_main = rest_center_main - pill_main * 0.5;
        let content_start = rest_center_main - content_main * 0.5;

        let (win_w, win_h, pill) = match edge {
            DockEdge::Bottom => (
                total_main,
                total_cross,
                Rect::from_xywh(
                    pill_start_main,
                    POPOUT_HEADROOM_DIP + OUTER_MARGIN_DIP,
                    pill_main,
                    pill_cross,
                ),
            ),
            DockEdge::Top => (
                total_main,
                total_cross,
                Rect::from_xywh(pill_start_main, OUTER_MARGIN_DIP, pill_main, pill_cross),
            ),
            DockEdge::Left => (
                total_cross,
                total_main,
                Rect::from_xywh(OUTER_MARGIN_DIP, pill_start_main, pill_cross, pill_main),
            ),
            DockEdge::Right => (
                total_cross,
                total_main,
                Rect::from_xywh(
                    POPOUT_HEADROOM_DIP + OUTER_MARGIN_DIP,
                    pill_start_main,
                    pill_cross,
                    pill_main,
                ),
            ),
        };

        let (grip_start, grip_end) = if locked {
            (None, None)
        } else if horizontal {
            let gw = GRIP_PAD_DIP + 4.0;
            (
                Some(Rect::from_xywh(pill.left, pill.top, gw, pill.height())),
                Some(Rect::from_xywh(pill.right - gw, pill.top, gw, pill.height())),
            )
        } else {
            let gh = GRIP_PAD_DIP + 4.0;
            (
                Some(Rect::from_xywh(pill.left, pill.top, pill.width(), gh)),
                Some(Rect::from_xywh(pill.left, pill.bottom - gh, pill.width(), gh)),
            )
        };

        let alpha = hover_alpha.clamp(0.0, 1.0);
        let peak_delta = if (count > 0 || has_bin) && cursor_main.is_some() {
            (DOCK_MAG_PEAK - 1.0) * alpha
        } else {
            0.0
        };
        let pointer = cursor_main.unwrap_or(rest_center_main);

        let place_slot = |center: f32, sc: f32, bounce: f32| -> Rect {
            let sz = base * sc;
            let bounce_dip = bounce.clamp(0.0, 1.0) * 9.0;
            let mag_lift = (sc - 1.0) * 18.0;
            match edge {
                DockEdge::Bottom => {
                    let bottom = pill.bottom - REFLECTION_SHELF_DIP - bounce_dip - mag_lift;
                    Rect::from_xywh(center - sz * 0.5, bottom - sz, sz, sz)
                }
                DockEdge::Top => {
                    let top = pill.top + PILL_PAD_CROSS_DIP + bounce_dip + mag_lift;
                    Rect::from_xywh(center - sz * 0.5, top, sz, sz)
                }
                DockEdge::Left => {
                    let left = pill.left + PILL_PAD_CROSS_DIP + bounce_dip + mag_lift;
                    Rect::from_xywh(left, center - sz * 0.5, sz, sz)
                }
                DockEdge::Right => {
                    let right = pill.right - PILL_PAD_CROSS_DIP - bounce_dip - mag_lift;
                    Rect::from_xywh(right - sz, center - sz * 0.5, sz, sz)
                }
            }
        };

        let mut item_rects = Vec::with_capacity(count);
        let mut item_scales = Vec::with_capacity(count);
        for i in 0..count {
            let center = content_start + i as f32 * stride + base * 0.5;
            let u = ((center - pointer).abs() / radius).min(1.0);
            let sc = 1.0 + peak_delta * hann_weight(u);
            let bounce = bounces.get(i).copied().unwrap_or(0.0);
            item_rects.push(place_slot(center, sc, bounce));
            item_scales.push(sc);
        }

        let (bin_divider, bin_rect, bin_scale) = if has_bin {
            let divider = if count > 0 {
                let d_main = content_start + apps_main + BIN_DIVIDER_DIP * 0.5;
                if horizontal {
                    let top = pill.top + 11.0;
                    let bot = if matches!(edge, DockEdge::Bottom) {
                        pill.bottom - REFLECTION_SHELF_DIP - 2.0
                    } else {
                        pill.bottom - 11.0
                    };
                    Some((Vector2::new(d_main, top), Vector2::new(d_main, bot)))
                } else {
                    Some((
                        Vector2::new(pill.left + 11.0, d_main),
                        Vector2::new(pill.right - 11.0, d_main),
                    ))
                }
            } else {
                None
            };
            let bin_center =
                content_start + apps_main + if count > 0 { BIN_DIVIDER_DIP } else { 0.0 } + base * 0.5;
            let u = ((bin_center - pointer).abs() / radius).min(1.0);
            let sc = 1.0 + peak_delta * hann_weight(u);
            (divider, Some(place_slot(bin_center, sc, 0.0)), sc)
        } else {
            (None, None, 1.0)
        };

        Self {
            win_w,
            win_h,
            pill,
            grip_start,
            grip_end,
            item_rects,
            item_scales,
            bin_divider,
            bin_rect,
            bin_scale,
            edge,
            icon_size: base,
            item_gap: gap,
            rest_center_main,
        }
    }

    /// Hit-tests a DIP point against pinned app icons (excludes the merged recycle bin).
    pub fn hit_item(&self, x: f32, y: f32) -> Option<usize> {
        let pad = self.item_gap * 0.40;
        for (i, r) in self.item_rects.iter().enumerate() {
            if x >= r.left - pad && x <= r.right + pad && y >= r.top - pad && y <= r.bottom + pad {
                return Some(i);
            }
        }
        None
    }

    /// Hit-tests a DIP point against the merged Soft Recycle Bin slot (with generous drag apron).
    pub fn hit_bin(&self, x: f32, y: f32) -> bool {
        let Some(r) = self.bin_rect else {
            return false;
        };
        let pad = 6.0;
        x >= r.left - pad && x <= r.right + pad && y >= r.top - pad && y <= r.bottom + pad
    }

    /// Returns true if `(x, y)` lies on either end grab handle when unlocked.
    pub fn hit_grip(&self, x: f32, y: f32) -> bool {
        let in_r = |r: Rect| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
        self.grip_start.is_some_and(in_r) || self.grip_end.is_some_and(in_r)
    }

    /// Returns whether `(x, y)` lies on the glass capsule, any icon, or the merged recycle bin.
    pub fn hit_dock(&self, x: f32, y: f32) -> bool {
        if self.hit_item(x, y).is_some() || self.hit_bin(x, y) {
            return true;
        }
        x >= self.pill.left && x <= self.pill.right && y >= self.pill.top && y <= self.pill.bottom
    }

    /// Shortest perpendicular distance (in DIPs) outside the glass capsule (0.0 when inside).
    pub fn distance_outside_pill(&self, x: f32, y: f32) -> f32 {
        let dx = if x < self.pill.left {
            self.pill.left - x
        } else if x > self.pill.right {
            x - self.pill.right
        } else {
            0.0
        };
        let dy = if y < self.pill.top {
            self.pill.top - y
        } else if y > self.pill.bottom {
            y - self.pill.bottom
        } else {
            0.0
        };
        dx.hypot(dy)
    }

    /// Computes the insertion slot index `0..=len` for external drop or internal reorder.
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
    badge_fmt: TextFormat,
}

impl DockRenderer {
    pub fn new(locale: &str) -> Result<Self> {
        let tip_fmt = TextFormat::with_locale(font_text(), 12.0, FontWeight(600), locale)?
            .with_alignment(TextAlignment::Center)
            .with_paragraph_alignment(ParagraphAlignment::Center)
            .with_word_wrapping(WordWrapping::NoWrap);
        let hint_fmt = TextFormat::with_locale(font_text(), 12.5, FontWeight(500), locale)?
            .with_alignment(TextAlignment::Center)
            .with_paragraph_alignment(ParagraphAlignment::Center)
            .with_word_wrapping(WordWrapping::NoWrap);
        let badge_fmt = TextFormat::with_locale(font_text(), 11.0, FontWeight(700), locale)?
            .with_alignment(TextAlignment::Center)
            .with_paragraph_alignment(ParagraphAlignment::Center)
            .with_word_wrapping(WordWrapping::NoWrap);
        Ok(Self {
            tip_fmt,
            hint_fmt,
            badge_fmt,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        s: &DrawingSession<'_>,
        layout: &DockLayout,
        items: &[DockItemDraw<'_>],
        look: &SoftBinLook,
        overlay: &DockOverlayState<'_>,
        mut glass_bg: Option<TileGlassBackdrop<'_>>,
    ) -> Result<()> {
        s.clear(ColorF::TRANSPARENT);

        let pill = layout.pill;
        let min_side = pill.width().min(pill.height());
        let radius = (min_side * 0.34).clamp(16.0, 26.0);
        let removing_drag = overlay.drag_visual.as_ref().is_some_and(|d| d.removing);
        let bin_hot = overlay.bin.is_some_and(|b| b.hot_drop);

        // 0. Center-alignment magnetic guide line while dragging and snapped to monitor centerline.
        if overlay.dragging_bar && overlay.snapped_center {
            self.draw_center_guide(s, layout, look)?;
        }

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
                rim_light: if overlay.hot_drop || overlay.dragging_bar || bin_hot {
                    (look.rim_light + 0.55).max(1.0)
                } else {
                    look.rim_light
                },
            });
            let hover_lift = if overlay.hot_drop || overlay.dragging_bar || bin_hot {
                1.0
            } else if overlay.pointer_in {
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

        // 2. Unified translucent glass veil matching normal folder fences (`draw_plate`).
        let fill = if removing_drag {
            ColorF {
                r: look.bg.r * 0.72 + 0.28 * 0.85,
                g: look.bg.g * 0.72 + 0.28 * 0.16,
                b: look.bg.b * 0.72 + 0.28 * 0.24,
                a: (look.bg.a + 0.12).clamp(0.16, 0.78),
            }
        } else if drew_gpu_glass {
            ColorF {
                a: (look.bg.a + if overlay.pointer_in { 0.025 } else { 0.0 }).clamp(0.03, 0.86),
                ..look.bg
            }
        } else {
            ColorF {
                a: (look.bg.a.max(0.45)).clamp(0.45, 0.88),
                ..look.bg
            }
        };
        s.fill_rounded_rect(
            &RoundedRect::uniform(pill, radius),
            &s.create_solid_brush(fill)?,
        );

        // 3. Delicate diagonal Liquid Glass Fresnel specular sheen.
        let sheen_a = if overlay.hot_drop || overlay.dragging_bar {
            0.18
        } else {
            look.sheen.a
        };
        if sheen_a > 0.005 {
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
        }

        // 3.5 Delicate reflective water-shelf horizon line inside Bottom Dock capsule.
        if matches!(layout.edge, DockEdge::Bottom) && (!items.is_empty() || overlay.bin.is_some()) {
            let shelf_y = pill.bottom - REFLECTION_SHELF_DIP + 1.0;
            let horizon_grad = s.create_linear_gradient(
                Vector2::new(pill.left + 12.0, shelf_y),
                Vector2::new(pill.right - 12.0, shelf_y),
                &[
                    GradientStop::new(0.0, ColorF::TRANSPARENT),
                    GradientStop::new(0.18, ColorF::new(1.0, 1.0, 1.0, 0.13)),
                    GradientStop::new(0.50, ColorF::new(1.0, 1.0, 1.0, 0.20)),
                    GradientStop::new(0.82, ColorF::new(1.0, 1.0, 1.0, 0.13)),
                    GradientStop::new(1.0, ColorF::TRANSPARENT),
                ],
            )?;
            s.draw_line(
                Vector2::new(pill.left + 12.0, shelf_y),
                Vector2::new(pill.right - 12.0, shelf_y),
                &horizon_grad,
                0.85,
            );
        }

        // 4. Fresnel directional rim.
        let rim_color = if removing_drag || bin_hot {
            ColorF::new(0.96, 0.34, 0.42, 0.90)
        } else if overlay.hot_drop || (overlay.dragging_bar && overlay.snapped_center) {
            with_alpha(look.accent, 0.94)
        } else if overlay.pointer_in || overlay.dragging_bar {
            with_alpha(look.rim, (look.rim.a + 0.14).min(0.82))
        } else {
            look.rim
        };
        let rim_w = if overlay.hot_drop || removing_drag || bin_hot || overlay.dragging_bar {
            1.5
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

        // 4.5 Subtle frosted end grab-handle bars when unlocked.
        if !overlay.locked {
            let grip_a = if overlay.dragging_bar {
                0.78
            } else if overlay.grip_hover {
                0.62
            } else if overlay.pointer_in {
                0.34
            } else {
                0.18
            };
            let grip_br = s.create_solid_brush(with_alpha(look.icon, grip_a))?;
            let horizontal = matches!(layout.edge, DockEdge::Bottom | DockEdge::Top);
            for gr in [layout.grip_start, layout.grip_end].into_iter().flatten() {
                let cx = (gr.left + gr.right) * 0.5;
                let cy = (gr.top + gr.bottom) * 0.5;
                let bar = if horizontal {
                    Rect::from_xywh(cx - 1.5, cy - 10.0, 3.0, 20.0)
                } else {
                    Rect::from_xywh(cx - 10.0, cy - 1.5, 20.0, 3.0)
                };
                s.fill_rounded_rect(&RoundedRect::uniform(bar, 1.5), &grip_br);
            }
        }

        // 5. Empty state hint (only when both app list and merged recycle bin are absent).
        if items.is_empty() && overlay.bin.is_none() {
            let text_br = s.create_solid_brush(with_alpha(look.icon, 0.82))?;
            let msg = if overlay.hot_drop {
                "松手固定到 Dock 栏"
            } else {
                "拖入应用固定到 Dock · 右键添加"
            };
            s.draw_text(msg, &self.hint_fmt, &pill, &text_br);
            return Ok(());
        }

        let mut hovered_tip: Option<(&str, Rect)> = None;
        for (i, item) in items.iter().enumerate() {
            if item.hidden_for_drag {
                continue;
            }
            let Some(&rect) = layout.item_rects.get(i) else {
                continue;
            };
            let sc = layout.item_scales.get(i).copied().unwrap_or(1.0);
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

            if matches!(layout.edge, DockEdge::Bottom) {
                let lift_t = ((sc - 1.0) / (DOCK_MAG_PEAK - 1.0)).clamp(0.0, 1.0);
                Self::draw_water_reflection(
                    s,
                    &mut glass_bg,
                    item.key,
                    item.icon,
                    draw_r,
                    pill,
                    lift_t,
                )?;
            }

            Self::draw_icon_bitmap(s, &mut glass_bg, item.key, item.icon, draw_r, look, 1.0)?;

            if item.hovered && overlay.drag_visual.is_none() && !overlay.dragging_bar {
                hovered_tip = Some((item.label, rect));
                Self::draw_hover_dot(s, layout.edge, rect, pill, look.icon)?;
            }
        }

        // 5.5 macOS-style hairline divider + merged Soft Recycle Bin slot at the right/bottom end.
        if let (Some(bin), Some(bin_r)) = (overlay.bin, layout.bin_rect) {
            if let Some((p0, p1)) = layout.bin_divider {
                let div_grad = s.create_linear_gradient(
                    p0,
                    p1,
                    &[
                        GradientStop::new(0.0, ColorF::TRANSPARENT),
                        GradientStop::new(0.5, with_alpha(look.icon, 0.28)),
                        GradientStop::new(1.0, ColorF::TRANSPARENT),
                    ],
                )?;
                s.draw_line(p0, p1, &div_grad, 1.0);
            }
            let draw_r = if bin.pressed {
                let shrink = bin_r.width() * 0.05;
                Rect::new(
                    bin_r.left + shrink,
                    bin_r.top + shrink,
                    bin_r.right - shrink,
                    bin_r.bottom - shrink,
                )
            } else {
                bin_r
            };
            // Warm rose-red glass aura when dragging files over the merged recycle bin.
            if bin.hot_drop || (bin.gulp_t > 0.01 && bin.gulp_t < 0.85) {
                let aura_a = if bin.hot_drop {
                    0.44
                } else {
                    0.34 * (1.0 - bin.gulp_t / 0.85).max(0.0)
                };
                let pad = 3.0;
                let aura_r = Rect::new(
                    draw_r.left - pad,
                    draw_r.top - pad,
                    draw_r.right + pad,
                    draw_r.bottom + pad,
                );
                s.fill_rounded_rect(
                    &RoundedRect::uniform(aura_r, 12.0),
                    &s.create_solid_brush(ColorF::new(0.86, 0.18, 0.26, aura_a))?,
                );
            }
            let bin_ink = if bin.hot_drop {
                ColorF::new(1.0, 0.96, 0.97, 0.98)
            } else {
                look.icon
            };
            let cx = (draw_r.left + draw_r.right) * 0.5;
            let cy = (draw_r.top + draw_r.bottom) * 0.5 + 1.0;
            let sz = draw_r.width().min(draw_r.height()) * 0.78;
            draw_trash_icon_animated(
                s,
                cx,
                cy,
                sz,
                if bin.hot_drop { 1.0 } else { 0.0 },
                bin.gulp_t,
                bin_ink,
                look.accent,
            )?;

            // Delicate water-surface glint below the merged recycle bin on Bottom edge.
            if matches!(layout.edge, DockEdge::Bottom) {
                let glint_y = pill.bottom - REFLECTION_SHELF_DIP + 2.2;
                let lift_t = ((layout.bin_scale - 1.0) / (DOCK_MAG_PEAK - 1.0)).clamp(0.0, 1.0);
                let glint_a = if bin.hot_drop {
                    0.36
                } else {
                    0.16 + 0.12 * lift_t
                };
                let glint_c = if bin.hot_drop {
                    ColorF::new(0.98, 0.45, 0.52, glint_a)
                } else {
                    with_alpha(look.icon, glint_a)
                };
                let glint_grad = s.create_linear_gradient(
                    Vector2::new(draw_r.left, glint_y),
                    Vector2::new(draw_r.right, glint_y),
                    &[
                        GradientStop::new(0.0, ColorF::TRANSPARENT),
                        GradientStop::new(0.5, glint_c),
                        GradientStop::new(1.0, ColorF::TRANSPARENT),
                    ],
                )?;
                s.draw_line(
                    Vector2::new(draw_r.left + 2.0, glint_y),
                    Vector2::new(draw_r.right - 2.0, glint_y),
                    &glint_grad,
                    1.2,
                );
            }

            // Compact numeric count badge in top-right corner when count > 0.
            if bin.count > 0 {
                let text = if bin.count > 99 {
                    "99+".to_string()
                } else {
                    bin.count.to_string()
                };
                let bh = 16.0;
                let bw = if text.len() >= 3 {
                    25.0
                } else if text.len() == 2 {
                    20.0
                } else {
                    16.0
                };
                let br = Rect::from_xywh(draw_r.right - bw + 3.0, draw_r.top - 3.0, bw, bh);
                let b_bg = if bin.hot_drop {
                    ColorF::new(1.0, 1.0, 1.0, 0.96)
                } else {
                    with_alpha(look.accent, 0.92)
                };
                let b_fg = if bin.hot_drop {
                    ColorF::new(0.72, 0.12, 0.20, 1.0)
                } else {
                    ColorF::new(1.0, 1.0, 1.0, 0.98)
                };
                s.fill_rounded_rect(
                    &RoundedRect::uniform(br, bh * 0.5),
                    &s.create_solid_brush(b_bg)?,
                );
                s.draw_text(&text, &self.badge_fmt, &br, &s.create_solid_brush(b_fg)?);
            }

            if (bin.hovered || bin.hot_drop) && overlay.drag_visual.is_none() && !overlay.dragging_bar
            {
                hovered_tip = Some((if bin.hot_drop { "松手移入软回收站" } else { "软回收站" }, bin_r));
                Self::draw_hover_dot(s, layout.edge, bin_r, pill, bin_ink)?;
            }
        }

        // 6. Luminous insertion indicator bar while dragging external files or reordering inside Dock.
        if let Some(slot) = overlay.drop_slot
            && !removing_drag
            && !bin_hot
        {
            let horizontal = matches!(layout.edge, DockEdge::Bottom | DockEdge::Top);
            let accent_br = s.create_solid_brush(with_alpha(look.accent, 0.96))?;
            let glow_br = s.create_solid_brush(with_alpha(look.accent, 0.28))?;
            let bar = if horizontal {
                let bx = if slot == 0 {
                    layout
                        .item_rects
                        .first()
                        .map_or(pill.left + PILL_PAD_MAIN_DIP, |r| {
                            r.left - layout.item_gap * 0.5
                        })
                } else if slot >= layout.item_rects.len() {
                    layout
                        .item_rects
                        .last()
                        .map_or(pill.right - PILL_PAD_MAIN_DIP, |r| {
                            r.right + layout.item_gap * 0.5
                        })
                } else {
                    (layout.item_rects[slot - 1].right + layout.item_rects[slot].left) * 0.5
                };
                Rect::from_xywh(bx - 1.5, pill.top + 9.0, 3.0, pill.height() - 18.0)
            } else {
                let by = if slot == 0 {
                    layout
                        .item_rects
                        .first()
                        .map_or(pill.top + PILL_PAD_MAIN_DIP, |r| {
                            r.top - layout.item_gap * 0.5
                        })
                } else if slot >= layout.item_rects.len() {
                    layout
                        .item_rects
                        .last()
                        .map_or(pill.bottom - PILL_PAD_MAIN_DIP, |r| {
                            r.bottom + layout.item_gap * 0.5
                        })
                } else {
                    (layout.item_rects[slot - 1].bottom + layout.item_rects[slot].top) * 0.5
                };
                Rect::from_xywh(pill.left + 9.0, by - 1.5, pill.width() - 18.0, 3.0)
            };
            let glow = Rect::new(
                bar.left - 2.0,
                bar.top - 2.0,
                bar.right + 2.0,
                bar.bottom + 2.0,
            );
            s.fill_rounded_rect(&RoundedRect::uniform(glow, 3.5), &glow_br);
            s.fill_rounded_rect(&RoundedRect::uniform(bar, 1.5), &accent_br);
        }

        // 7. Lifted floating icon following cursor during reorder or drag-out removal.
        if let Some(drag) = &overlay.drag_visual {
            let sz = layout.icon_size * if drag.removing { 0.88 } else { 1.08 };
            let cx = drag.pos_dip.0.clamp(
                sz * 0.5 + 4.0,
                (layout.win_w - sz * 0.5 - 4.0).max(sz * 0.5 + 4.0),
            );
            let cy = drag.pos_dip.1.clamp(
                sz * 0.5 + 4.0,
                (layout.win_h - sz * 0.5 - 4.0).max(sz * 0.5 + 4.0),
            );
            let r = Rect::from_xywh(cx - sz * 0.5, cy - sz * 0.5, sz, sz);
            let alpha = if drag.removing { 0.62 } else { 0.96 };
            Self::draw_icon_bitmap(s, &mut glass_bg, drag.key, drag.icon, r, look, alpha)?;

            if drag.removing {
                let bsz = 18.0;
                let badge_r = Rect::from_xywh(r.right - bsz * 0.72, r.top - bsz * 0.25, bsz, bsz);
                s.fill_rounded_rect(
                    &RoundedRect::uniform(badge_r, bsz * 0.5),
                    &s.create_solid_brush(ColorF::new(0.88, 0.18, 0.26, 0.96))?,
                );
                s.draw_text(
                    "×",
                    &self.badge_fmt,
                    &badge_r,
                    &s.create_solid_brush(ColorF::new(1.0, 1.0, 1.0, 1.0))?,
                );
                let tip_w = 104.0;
                let tip_h = 22.0;
                let tx = ((pill.left + pill.right) * 0.5 - tip_w * 0.5)
                    .clamp(4.0, (layout.win_w - tip_w - 4.0).max(4.0));
                let ty = match layout.edge {
                    DockEdge::Bottom => (pill.top - tip_h - 8.0).max(2.0),
                    DockEdge::Top => (pill.bottom + 8.0).min((layout.win_h - tip_h - 2.0).max(2.0)),
                    _ => 4.0,
                };
                let tip_r = Rect::from_xywh(tx, ty, tip_w, tip_h);
                s.fill_rounded_rect(
                    &RoundedRect::uniform(tip_r, tip_h * 0.5),
                    &s.create_solid_brush(ColorF::new(0.82, 0.16, 0.24, 0.90))?,
                );
                s.draw_text(
                    "松手移出 Dock",
                    &self.tip_fmt,
                    &tip_r,
                    &s.create_solid_brush(ColorF::new(1.0, 1.0, 1.0, 0.98))?,
                );
            }
        }

        // 8. Floating frosted micro-pill tooltip for hovered app or recycle bin.
        if let Some((label, icon_r)) = hovered_tip
            && !label.is_empty()
            && matches!(layout.edge, DockEdge::Bottom | DockEdge::Top)
        {
            let tip_a = if bin_hot {
                1.0
            } else if overlay.hover_alpha > 0.05 {
                overlay.hover_alpha.clamp(0.0, 1.0)
            } else {
                1.0
            };
            let char_w = label
                .chars()
                .map(|c| if c.is_ascii() { 7.2 } else { 12.6 })
                .sum::<f32>();
            let tip_w = (char_w + 20.0).clamp(48.0, (layout.win_w - 16.0).max(48.0));
            let tip_h = 22.0;
            let cx = (icon_r.left + icon_r.right) * 0.5;
            let tx = (cx - tip_w * 0.5).clamp(4.0, (layout.win_w - tip_w - 4.0).max(4.0));
            let ty = match layout.edge {
                DockEdge::Bottom => (icon_r.top - tip_h - 7.0).max(2.0),
                DockEdge::Top => (icon_r.bottom + 7.0).min((layout.win_h - tip_h - 2.0).max(2.0)),
                _ => 2.0,
            };
            let tip_r = Rect::from_xywh(tx, ty, tip_w, tip_h);
            let dark_bg = look.bg.r + look.bg.g + look.bg.b < 1.5;
            let tip_bg = if bin_hot {
                ColorF::new(0.80, 0.16, 0.24, 0.90)
            } else if dark_bg {
                ColorF::new(0.08, 0.10, 0.15, 0.68 * tip_a)
            } else {
                ColorF::new(0.96, 0.97, 1.0, 0.78 * tip_a)
            };
            let tip_rim = if dark_bg || bin_hot {
                ColorF::new(1.0, 1.0, 1.0, 0.24 * tip_a)
            } else {
                ColorF::new(0.10, 0.14, 0.22, 0.16 * tip_a)
            };
            let tip_fg = if bin_hot {
                ColorF::new(1.0, 1.0, 1.0, 0.98)
            } else {
                with_alpha(look.icon, look.icon.a * tip_a)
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
            s.draw_text(label, &self.tip_fmt, &tip_r, &s.create_solid_brush(tip_fg)?);
        }

        // 9. "已居中" micro-badge while dragging and magnetically snapped to monitor centerline.
        if overlay.dragging_bar && overlay.snapped_center {
            let tip_w = 62.0;
            let tip_h = 20.0;
            let (tx, ty) = match layout.edge {
                DockEdge::Bottom => (
                    (layout.win_w - tip_w) * 0.5,
                    (pill.top - tip_h - 8.0).max(2.0),
                ),
                DockEdge::Top => (
                    (layout.win_w - tip_w) * 0.5,
                    (pill.bottom + 8.0).min((layout.win_h - tip_h - 2.0).max(2.0)),
                ),
                DockEdge::Left => (
                    (pill.right + 6.0).min((layout.win_w - tip_w - 2.0).max(2.0)),
                    (layout.win_h - tip_h) * 0.5,
                ),
                DockEdge::Right => (
                    (pill.left - tip_w - 6.0).max(2.0),
                    (layout.win_h - tip_h) * 0.5,
                ),
            };
            let r = Rect::from_xywh(tx, ty, tip_w, tip_h);
            s.fill_rounded_rect(
                &RoundedRect::uniform(r, tip_h * 0.5),
                &s.create_solid_brush(with_alpha(look.accent, 0.92))?,
            );
            s.draw_text(
                "已居中",
                &self.badge_fmt,
                &r,
                &s.create_solid_brush(ColorF::new(1.0, 1.0, 1.0, 0.98))?,
            );
        }

        Ok(())
    }

    fn draw_hover_dot(
        s: &DrawingSession<'_>,
        edge: DockEdge,
        rect: Rect,
        pill: Rect,
        ink: ColorF,
    ) -> Result<()> {
        let dot_br = s.create_solid_brush(with_alpha(ink, 0.88))?;
        let dot_r = 2.0;
        let (dx, dy) = match edge {
            DockEdge::Bottom => ((rect.left + rect.right) * 0.5, pill.bottom - 4.0),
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
        Ok(())
    }

    fn draw_center_guide(
        &self,
        s: &DrawingSession<'_>,
        layout: &DockLayout,
        look: &SoftBinLook,
    ) -> Result<()> {
        let glow_br = s.create_solid_brush(with_alpha(look.accent, 0.30))?;
        let line_br = s.create_solid_brush(with_alpha(look.accent, 0.94))?;
        let horizontal = matches!(layout.edge, DockEdge::Bottom | DockEdge::Top);
        if horizontal {
            let cx = layout.win_w * 0.5;
            s.draw_line(
                Vector2::new(cx, 2.0),
                Vector2::new(cx, layout.win_h - 2.0),
                &glow_br,
                4.5,
            );
            s.draw_line(
                Vector2::new(cx, 2.0),
                Vector2::new(cx, layout.win_h - 2.0),
                &line_br,
                1.4,
            );
        } else {
            let cy = layout.win_h * 0.5;
            s.draw_line(
                Vector2::new(2.0, cy),
                Vector2::new(layout.win_w - 2.0, cy),
                &glow_br,
                4.5,
            );
            s.draw_line(
                Vector2::new(2.0, cy),
                Vector2::new(layout.win_w - 2.0, cy),
                &line_br,
                1.4,
            );
        }
        Ok(())
    }

    /// Draws a crisp vertically mirrored water-ripple reflection of the icon across 5 thin
    /// clipped horizontal slices inside the bottom Liquid Glass shelf.
    fn draw_water_reflection(
        s: &DrawingSession<'_>,
        glass_bg: &mut Option<TileGlassBackdrop<'_>>,
        key: &str,
        icon: Option<&Image>,
        draw_r: Rect,
        pill: Rect,
        lift_t: f32,
    ) -> Result<()> {
        let Some(img) = icon else {
            return Ok(());
        };
        let Some(bg_ctx) = glass_bg.as_mut() else {
            return Ok(());
        };
        let Ok(bmp) = bg_ctx.bitmaps.get_or_upload(s, key, img) else {
            return Ok(());
        };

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

        let shelf_top = pill.bottom - REFLECTION_SHELF_DIP + 1.5;
        let shelf_bot = pill.bottom - 2.2;
        let band_h = shelf_bot - shelf_top;
        if band_h < 3.0 {
            return Ok(());
        }

        let water_y = shelf_top + lift_t * 1.4;
        let sy = 0.42_f32;
        let fade = 1.0 - 0.28 * lift_t;
        let ripple_amp = 1.0 + 0.85 * lift_t;
        let clip_l = (dst.left - 3.0).max(pill.left + 6.0);
        let clip_r = (dst.right + 3.0).min(pill.right - 6.0);
        if clip_r <= clip_l {
            return Ok(());
        }

        const SLICES: [(f32, f32); 5] = [
            (0.24, 0.45),
            (0.15, -0.85),
            (0.09, 1.15),
            (0.045, -0.95),
            (0.018, 0.65),
        ];
        let slice_h = band_h / SLICES.len() as f32;
        let prev_xf = s.transform();

        for (idx, &(base_a, base_dx)) in SLICES.iter().enumerate() {
            let y0 = shelf_top + idx as f32 * slice_h;
            let y1 = (y0 + slice_h + 0.35).min(shelf_bot);
            let Ok(_clip) =
                pecofence_platform::d2d::push_axis_aligned_clip(s.raw(), clip_l, y0, clip_r, y1)
            else {
                continue;
            };
            let dx = base_dx * ripple_amp;
            let flip = Matrix3x2 {
                m11: 1.0,
                m12: 0.0,
                m21: 0.0,
                m22: -sy,
                m31: dx,
                m32: water_y + dst.bottom * sy,
            };
            s.set_transform(&(flip * prev_xf));
            s.draw_bitmap(&bmp, &dst, (base_a * fade).clamp(0.0, 0.4));
            s.set_transform(&prev_xf);
        }

        let glint_y = shelf_top + 0.6;
        let glint_a = 0.14 + 0.12 * lift_t;
        let glint_grad = s.create_linear_gradient(
            Vector2::new(dst.left, glint_y),
            Vector2::new(dst.right, glint_y),
            &[
                GradientStop::new(0.0, ColorF::TRANSPARENT),
                GradientStop::new(0.5, ColorF::new(1.0, 1.0, 1.0, glint_a)),
                GradientStop::new(1.0, ColorF::TRANSPARENT),
            ],
        )?;
        s.draw_line(
            Vector2::new(dst.left + 2.0, glint_y),
            Vector2::new(dst.right - 2.0, glint_y),
            &glint_grad,
            1.0,
        );
        Ok(())
    }

    fn draw_icon_bitmap(
        s: &DrawingSession<'_>,
        glass_bg: &mut Option<TileGlassBackdrop<'_>>,
        key: &str,
        icon: Option<&Image>,
        draw_r: Rect,
        look: &SoftBinLook,
        alpha: f32,
    ) -> Result<()> {
        if let Some(img) = icon
            && let Some(bg_ctx) = glass_bg.as_mut()
            && let Ok(bmp) = bg_ctx.bitmaps.get_or_upload(s, key, img)
        {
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
            s.draw_bitmap(&bmp, &dst, alpha);
        } else {
            let stroke_br = s.create_solid_brush(with_alpha(look.icon, 0.65 * alpha))?;
            let inner = Rect::new(
                draw_r.left + 4.0,
                draw_r.top + 4.0,
                draw_r.right - 4.0,
                draw_r.bottom - 4.0,
            );
            s.draw_rounded_rect(&RoundedRect::uniform(inner, 10.0), &stroke_br, 1.5);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_pill_and_non_overlapping_gentle_magnification_with_merged_bin() {
        for has_bin in [false, true] {
            for base in [40.0_f32, 48.0, 56.0, 64.0] {
                let rest =
                    DockLayout::compute(DockEdge::Bottom, base, 6, 0.0, None, &[], false, has_bin);
                if has_bin {
                    assert!(rest.bin_rect.is_some() && rest.bin_divider.is_some());
                }
                let mid = DockLayout::compute(
                    DockEdge::Bottom,
                    base,
                    6,
                    1.0,
                    Some(rest.rest_center_main),
                    &[],
                    false,
                    has_bin,
                );
                assert!(
                    (mid.pill.left - rest.pill.left).abs() < 1e-4
                        && (mid.pill.right - rest.pill.right).abs() < 1e-4,
                    "dock capsule must stay rock-steady during hover (has_bin={has_bin})"
                );
                for w in mid.item_rects.windows(2) {
                    assert!(
                        w[0].right <= w[1].left + 0.1,
                        "gentle magnified icons at base={base} must not overlap"
                    );
                }
                if let Some(br) = mid.bin_rect {
                    assert!(
                        mid.item_rects.last().unwrap().right < br.left,
                        "merged bin must stay cleanly separated from last icon"
                    );
                }
            }
        }
    }
}
