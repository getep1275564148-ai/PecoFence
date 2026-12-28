//! Direct2D + real GPU Liquid Glass renderer for the built-in Dock Bar plugin.
//!
//! Spatial magnification uses the pointer-invariant Raised-Cosine (Hann window) closed-form
//! integral inspired by macOS Dock / Muelle / dash2dock-motion / Fluctus:
//!   w(u) = (1 + cos(pi * u)) / 2
//!   W(u) = u / 2 + sin(pi * u) / (2 * pi)
//!   X(r) = r + sign(r - p) * (M - 1) * alpha * R * W(u)
//!   S(r) = base * (1 + (M - 1) * alpha * w(u))
//!
//! Because X(p) == p and X'(r) >= 1 everywhere, the icon directly beneath the pointer never
//! drifts away, neighbors part symmetrically without overlap or oscillation, and the glass
//! capsule breathes organically around the icons.

use crate::backdrop::Image;
use crate::soft_bin_ui::{SoftBinLook, TileGlassBackdrop};
use crate::theme::{Lens, font_text, with_alpha};
use pecofence_core::model::DockEdge;
use windows_canvas::{
    ColorF, DrawingSession, Ellipse, FontWeight, GradientStop, ParagraphAlignment, Rect,
    RoundedRect, TextAlignment, TextFormat, Vector2, WordWrapping,
};
use windows_core::Result;

/// Maximum hover magnification factor (`1.0` at rest, `1.48x` peak under pointer).
pub const DOCK_MAG_PEAK: f32 = 1.48;
/// Base padding inside the glass capsule along the main axis (DIPs).
pub const PILL_PAD_MAIN_DIP: f32 = 12.0;
/// Extra grab-handle width on each end of the capsule when the Dock position is unlocked (DIPs).
pub const GRIP_PAD_DIP: f32 = 14.0;
/// Padding inside the glass capsule along the cross axis (DIPs).
pub const PILL_PAD_CROSS_DIP: f32 = 9.0;
/// Resting gap between adjacent icons inside the capsule (DIPs).
pub const ITEM_GAP_DIP: f32 = 8.0;
/// Room on the outward side for magnified icon lift + floating tooltip pill (DIPs).
pub const POPOUT_HEADROOM_DIP: f32 = 52.0;
/// Outer breathing margin around the capsule so anti-aliased edges and guide lines never clip.
pub const OUTER_MARGIN_DIP: f32 = 10.0;
/// Empty-state pill length along the main axis (DIPs).
pub const EMPTY_PILL_MAIN_DIP: f32 = 256.0;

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

/// Floating icon visual rendered directly under the cursor while reordering or dragging out.
pub struct DockDragVisual<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub icon: Option<&'a Image>,
    /// Cursor position in Dock window DIP coordinates (clamped into visible window for feedback).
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
    pub edge: DockEdge,
    pub icon_size: f32,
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

#[inline]
fn hann_integral(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    0.5 * u + (std::f32::consts::PI * u).sin() / (2.0 * std::f32::consts::PI)
}

/// Maps a resting main-axis coordinate `r` through the pointer-invariant Hann integral field.
#[inline]
fn map_coord(r: f32, pointer: f32, radius: f32, peak_delta: f32) -> f32 {
    if peak_delta <= 0.0001 || radius <= 1.0 {
        return r;
    }
    let d = r - pointer;
    let u = (d.abs() / radius).min(1.0);
    r + d.signum() * peak_delta * radius * hann_integral(u)
}

impl DockLayout {
    /// Computes window bounds, glass capsule rect, grab handles, and every icon's exact
    /// pointer-invariant magnified bounding rect.
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        edge: DockEdge,
        icon_size: f32,
        count: usize,
        hover_alpha: f32,
        cursor_main: Option<f32>,
        bounces: &[f32],
        locked: bool,
    ) -> Self {
        let base = icon_size.clamp(36.0, 68.0);
        let horizontal = matches!(edge, DockEdge::Bottom | DockEdge::Top);
        let stride = base + ITEM_GAP_DIP;
        let end_pad = PILL_PAD_MAIN_DIP + if locked { 0.0 } else { GRIP_PAD_DIP };
        let radius = (stride * 2.45).max(118.0);
        let max_expand_total = if count == 0 {
            0.0
        } else {
            // Maximum total expansion across the entire Hann kernel: (M - 1) * R (integral over [-R, R] = R).
            (DOCK_MAG_PEAK - 1.0) * radius + 16.0
        };

        let rest_content = if count == 0 {
            EMPTY_PILL_MAIN_DIP - end_pad * 2.0
        } else {
            count as f32 * base + ITEM_GAP_DIP * count.saturating_sub(1) as f32
        };
        let rest_pill_main = (rest_content + end_pad * 2.0).max(base + end_pad * 2.0);
        let pill_cross = base + PILL_PAD_CROSS_DIP * 2.0;

        // Window main span is fixed for a given item count so hovering NEVER resizes or shifts the HWND.
        let total_main = (rest_pill_main + max_expand_total + OUTER_MARGIN_DIP * 2.0).ceil();
        let total_cross = (pill_cross + POPOUT_HEADROOM_DIP + OUTER_MARGIN_DIP * 2.0).ceil();

        let rest_center_main = total_main * 0.5;
        let rest_content_start = rest_center_main - rest_content * 0.5;
        let rest_content_end = rest_center_main + rest_content * 0.5;

        let alpha = hover_alpha.clamp(0.0, 1.0);
        let peak_delta = if count > 0 && cursor_main.is_some() {
            (DOCK_MAG_PEAK - 1.0) * alpha
        } else {
            0.0
        };
        let pointer = cursor_main.unwrap_or(rest_center_main);

        // Compute mapped capsule span along main axis.
        let (pill_start_main, pill_end_main) = if count == 0 {
            (
                rest_center_main - rest_pill_main * 0.5,
                rest_center_main + rest_pill_main * 0.5,
            )
        } else {
            let mapped_left = map_coord(rest_content_start, pointer, radius, peak_delta);
            let mapped_right = map_coord(rest_content_end, pointer, radius, peak_delta);
            let s = (mapped_left - end_pad).max(OUTER_MARGIN_DIP);
            let e = (mapped_right + end_pad).min(total_main - OUTER_MARGIN_DIP);
            (s, e.max(s + base + end_pad))
        };
        let pill_main = pill_end_main - pill_start_main;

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

        let mut item_rects = Vec::with_capacity(count);
        let mut item_scales = Vec::with_capacity(count);
        for i in 0..count {
            let r_center = rest_content_start + i as f32 * stride + base * 0.5;
            let u = ((r_center - pointer).abs() / radius).min(1.0);
            let sc = 1.0 + peak_delta * hann_weight(u);
            let sz = base * sc;
            let mapped_center = map_coord(r_center, pointer, radius, peak_delta);
            let bounce_dip = bounces.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0) * 11.0;
            // Smooth upward pop-out lift proportional to magnification so magnified icons float gracefully.
            let mag_lift = (sc - 1.0) * 5.0;
            let rect = match edge {
                DockEdge::Bottom => {
                    let bottom = pill.bottom - PILL_PAD_CROSS_DIP - bounce_dip - mag_lift;
                    Rect::from_xywh(mapped_center - sz * 0.5, bottom - sz, sz, sz)
                }
                DockEdge::Top => {
                    let top = pill.top + PILL_PAD_CROSS_DIP + bounce_dip + mag_lift;
                    Rect::from_xywh(mapped_center - sz * 0.5, top, sz, sz)
                }
                DockEdge::Left => {
                    let left = pill.left + PILL_PAD_CROSS_DIP + bounce_dip + mag_lift;
                    Rect::from_xywh(left, mapped_center - sz * 0.5, sz, sz)
                }
                DockEdge::Right => {
                    let right = pill.right - PILL_PAD_CROSS_DIP - bounce_dip - mag_lift;
                    Rect::from_xywh(right - sz, mapped_center - sz * 0.5, sz, sz)
                }
            };
            item_rects.push(rect);
            item_scales.push(sc);
        }

        Self {
            win_w,
            win_h,
            pill,
            grip_start,
            grip_end,
            item_rects,
            item_scales,
            edge,
            icon_size: base,
            rest_center_main,
        }
    }

    /// Hit-tests a DIP point against icons (tight enough not to steal the grip handles).
    pub fn hit_item(&self, x: f32, y: f32) -> Option<usize> {
        let pad = ITEM_GAP_DIP * 0.42;
        for (i, r) in self.item_rects.iter().enumerate() {
            if x >= r.left - pad && x <= r.right + pad && y >= r.top - pad && y <= r.bottom + pad {
                return Some(i);
            }
        }
        None
    }

    /// Returns true if `(x, y)` lies on either end grab handle when unlocked.
    pub fn hit_grip(&self, x: f32, y: f32) -> bool {
        let in_r = |r: Rect| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
        self.grip_start.is_some_and(in_r) || self.grip_end.is_some_and(in_r)
    }

    /// Returns whether `(x, y)` lies on the glass capsule or any icon.
    pub fn hit_dock(&self, x: f32, y: f32) -> bool {
        if self.hit_item(x, y).is_some() {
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
        let radius = (min_side * 0.36).clamp(16.0, 26.0);
        let removing_drag = overlay.drag_visual.as_ref().is_some_and(|d| d.removing);

        // 0. Center-alignment magnetic guide line (drawn cleanly behind & through capsule when snapped).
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
                rim_light: if overlay.hot_drop || overlay.dragging_bar {
                    (look.rim_light + 0.55).max(1.0)
                } else {
                    look.rim_light
                },
            });
            let hover_lift = if overlay.hot_drop || overlay.dragging_bar {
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

        // 2. Translucent smoked/light veil over refracted GPU glass.
        let veil_scale = if drew_gpu_glass { 0.54 } else { 0.92 };
        let fill = if removing_drag {
            ColorF {
                r: look.bg.r * 0.72 + 0.28 * 0.85,
                g: look.bg.g * 0.72 + 0.28 * 0.16,
                b: look.bg.b * 0.72 + 0.28 * 0.24,
                a: (look.bg.a * veil_scale + 0.08).clamp(0.14, 0.86),
            }
        } else {
            ColorF {
                a: (look.bg.a * veil_scale + if overlay.pointer_in { 0.04 } else { 0.0 })
                    .clamp(0.08, 0.86),
                ..look.bg
            }
        };
        s.fill_rounded_rect(
            &RoundedRect::uniform(pill, radius),
            &s.create_solid_brush(fill)?,
        );

        // 3. Diagonal Liquid Glass Fresnel specular sheen.
        let sheen_a = if overlay.hot_drop || overlay.dragging_bar {
            0.22
        } else {
            look.sheen.a.max(0.08)
        };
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

        // 4. Fresnel directional rim.
        let rim_color = if removing_drag {
            ColorF::new(0.96, 0.34, 0.42, 0.92)
        } else if overlay.hot_drop || (overlay.dragging_bar && overlay.snapped_center) {
            with_alpha(look.accent, 0.94)
        } else if overlay.pointer_in || overlay.dragging_bar {
            with_alpha(look.rim, (look.rim.a + 0.16).min(0.84))
        } else {
            look.rim
        };
        let rim_w = if overlay.hot_drop || removing_drag || overlay.dragging_bar {
            1.6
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

        // 4.5 Subtle frosted end grab-handle bars when unlocked so users immediately see Dock is draggable.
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

        // 5. Empty state hint or pinned icons.
        if items.is_empty() {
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
                let shrink = rect.width() * 0.055;
                Rect::new(
                    rect.left + shrink,
                    rect.top + shrink,
                    rect.right - shrink,
                    rect.bottom - shrink,
                )
            } else {
                rect
            };

            // Soft ground contact shadow beneath elevated/magnified icons for organic 3D float.
            if matches!(layout.edge, DockEdge::Bottom) && sc > 1.02 {
                let lift_t = ((sc - 1.0) / (DOCK_MAG_PEAK - 1.0)).clamp(0.0, 1.0);
                let sh_rx = draw_r.width() * (0.34 + 0.06 * lift_t);
                let sh_ry = 2.6 + 1.4 * lift_t;
                let sh_cx = (draw_r.left + draw_r.right) * 0.5;
                let sh_cy = pill.bottom - 5.0;
                let sh_br = s.create_solid_brush(ColorF::new(0.0, 0.0, 0.0, 0.20 * lift_t))?;
                s.fill_ellipse(
                    &Ellipse::new(Vector2::new(sh_cx, sh_cy), sh_rx, sh_ry),
                    &sh_br,
                );
            }

            Self::draw_icon_bitmap(s, &mut glass_bg, item.key, item.icon, draw_r, look, 1.0)?;

            if item.hovered && overlay.drag_visual.is_none() && !overlay.dragging_bar {
                hovered_tip = Some((item.label, rect));
                let dot_br = s.create_solid_brush(with_alpha(look.icon, 0.88))?;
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

        // 6. Luminous insertion indicator bar while dragging external files or reordering inside Dock.
        if let Some(slot) = overlay.drop_slot
            && !removing_drag
        {
            let horizontal = matches!(layout.edge, DockEdge::Bottom | DockEdge::Top);
            let accent_br = s.create_solid_brush(with_alpha(look.accent, 0.96))?;
            let glow_br = s.create_solid_brush(with_alpha(look.accent, 0.28))?;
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
                Rect::from_xywh(bx - 1.5, pill.top + 9.0, 3.0, pill.height() - 18.0)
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
                Rect::from_xywh(pill.left + 9.0, by - 1.5, pill.width() - 18.0, 3.0)
            };
            let glow = Rect::new(bar.left - 2.0, bar.top - 2.0, bar.right + 2.0, bar.bottom + 2.0);
            s.fill_rounded_rect(&RoundedRect::uniform(glow, 3.5), &glow_br);
            s.fill_rounded_rect(&RoundedRect::uniform(bar, 1.5), &accent_br);
        }

        // 7. Lifted floating icon following cursor during reorder or drag-out removal.
        if let Some(drag) = &overlay.drag_visual {
            let sz = layout.icon_size * if drag.removing { 0.88 } else { 1.12 };
            let cx = drag.pos_dip.0.clamp(sz * 0.5 + 4.0, (layout.win_w - sz * 0.5 - 4.0).max(sz * 0.5 + 4.0));
            let cy = drag.pos_dip.1.clamp(sz * 0.5 + 4.0, (layout.win_h - sz * 0.5 - 4.0).max(sz * 0.5 + 4.0));
            let r = Rect::from_xywh(cx - sz * 0.5, cy - sz * 0.5, sz, sz);
            let alpha = if drag.removing { 0.62 } else { 0.96 };
            Self::draw_icon_bitmap(s, &mut glass_bg, drag.key, drag.icon, r, look, alpha)?;

            if drag.removing {
                // Vivid rose-red "×" badge on top-right of dragged icon + crisp remove pill.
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

        // 8. Floating frosted micro-pill tooltip for hovered app name.
        if let Some((label, icon_r)) = hovered_tip
            && !label.is_empty()
            && matches!(layout.edge, DockEdge::Bottom | DockEdge::Top)
        {
            let tip_a = if overlay.hover_alpha > 0.05 {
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
            let tip_bg = if dark_bg {
                ColorF::new(0.08, 0.10, 0.15, 0.80 * tip_a)
            } else {
                ColorF::new(0.96, 0.97, 1.0, 0.88 * tip_a)
            };
            let tip_rim = if dark_bg {
                ColorF::new(1.0, 1.0, 1.0, 0.24 * tip_a)
            } else {
                ColorF::new(0.10, 0.14, 0.22, 0.16 * tip_a)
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
                &s.create_solid_brush(with_alpha(look.icon, look.icon.a * tip_a))?,
            );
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
    fn hann_integral_is_pointer_invariant_and_monotonic() {
        let layout = DockLayout::compute(DockEdge::Bottom, 48.0, 6, 1.0, Some(220.0), &[], false);
        assert_eq!(layout.item_rects.len(), 6);
        for w in layout.item_rects.windows(2) {
            assert!(
                w[0].right < w[1].left,
                "magnified icons must never overlap: {:?} vs {:?}",
                w[0],
                w[1]
            );
        }
        // Pointer coordinate must remain strictly fixed under mapping.
        let p = 220.0;
        assert!((map_coord(p, p, 140.0, 0.48) - p).abs() < 1e-4);
    }
}
