//! Direct2D renderers for PoC-2.5 Dual-Layer Soft Recycle Bin:
//! 1. `SoftBinLook`: customizable Liquid Glass / Frosted appearance shared with「设置 › 栅栏 › 外观」.
//! 2. `TrashDockPill`: pure iconic 76×76 DIP floating drag-time trash tile (zero clutter text,
//!    instant rose-red glow + lifted lid on drag hover).
//! 3. `MasterBinTile`: desktop-resident 84×84 DIP Master Recycle Bin tile with sculpted vector
//!    trash icon and sleek count badge.
//! 4. `SoftBinPanel`: expanded Global Soft Recycle Bin fence list + pinned bottom action bar.

use crate::backdrop::Image;
use crate::bitmaps::BitmapCache;
use crate::theme::{Theme, font_icons, font_text, with_alpha};
use windows_canvas::{
    ColorF, DrawingSession, FontWeight, ParagraphAlignment, Rect, RoundedRect, TextAlignment,
    TextFormat, Vector2, WordWrapping,
};
use windows_core::Result;

/// Segoe Fluent Icons glyphs for list rows.
const GLYPH_TRASH: &str = "\u{E74D}";
const GLYPH_FOLDER: &str = "\u{E8B7}";
const GLYPH_FILE: &str = "\u{E8A5}";
const GLYPH_CHECK: &str = "\u{E73E}";

/// Compact iconic square size (DIPs) of the floating drag-time trash dock.
pub const DOCK_SIZE_DIP: f32 = 76.0;
/// Desktop-resident Master Recycle Bin tile size (DIPs) — golden 84×84 proportion.
pub const MASTER_TILE_DIP: f32 = 84.0;

/// Logical DIP height of each row and the persistent bottom bar inside the expanded SoftBin fence.
pub const ROW_HEIGHT_DIP: f32 = 44.0;
pub const ROW_GAP_DIP: f32 = 4.0;
pub const FOOTER_HEIGHT_DIP: f32 = 46.0;
pub const LIST_PAD_DIP: f32 = 8.0;

/// Visual parameters synced live from the「软回收站」fence's「设置 › 栅栏 › 外观」override.
#[derive(Clone, Copy, Debug)]
pub struct SoftBinLook {
    pub bg: ColorF,
    pub sheen: ColorF,
    pub rim: ColorF,
    pub rim_width: f32,
    pub icon: ColorF,
    pub accent: ColorF,
    pub corner_radius: f32,
}

impl Default for SoftBinLook {
    fn default() -> Self {
        Self {
            bg: ColorF {
                r: 0.08,
                g: 0.10,
                b: 0.15,
                a: 0.72,
            },
            sheen: ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.10,
            },
            rim: ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.24,
            },
            rim_width: 1.0,
            icon: ColorF {
                r: 0.96,
                g: 0.97,
                b: 1.0,
                a: 0.94,
            },
            accent: ColorF {
                r: 0.36,
                g: 0.64,
                b: 1.0,
                a: 1.0,
            },
            corner_radius: 22.0,
        }
    }
}

/// Draws a crisp vector sculpted trash-can icon centered at `(cx, cy)` with nominal size `sz` DIPs.
/// When `open_lid` is true (drag hovering over the bin), the lid lifts upward cleanly.
fn draw_trash_icon(
    s: &DrawingSession<'_>,
    cx: f32,
    cy: f32,
    sz: f32,
    open_lid: bool,
    ink: ColorF,
) -> Result<()> {
    let brush = s.create_solid_brush(ink)?;
    let subtle = s.create_solid_brush(with_alpha(ink, ink.a * 0.62))?;

    let stroke = (sz * 0.072).clamp(1.6, 2.8);
    let body_w = sz * 0.64;
    let body_h = sz * 0.62;
    let lid_w = sz * 0.80;
    let lid_h = stroke * 1.15;
    let handle_w = sz * 0.28;
    let handle_h = sz * 0.14;

    let body_top = cy - body_h * 0.34;
    let body_r = Rect::from_xywh(cx - body_w * 0.5, body_top, body_w, body_h);
    let body_rad = (sz * 0.14).clamp(3.0, 6.0);

    // Subtle translucent fill inside bin body for glass depth.
    s.fill_rounded_rect(
        &RoundedRect::uniform(body_r, body_rad),
        &s.create_solid_brush(with_alpha(ink, ink.a * 0.14))?,
    );
    s.draw_rounded_rect(&RoundedRect::uniform(body_r, body_rad), &brush, stroke);

    // Three vertical flutes inside bin body.
    let flute_top = body_r.top + body_h * 0.22;
    let flute_bot = body_r.bottom - body_h * 0.20;
    for dx in [-body_w * 0.22, 0.0, body_w * 0.22] {
        let fx = cx + dx;
        s.draw_line(
            Vector2::new(fx, flute_top),
            Vector2::new(fx, flute_bot),
            &subtle,
            (stroke * 0.85).max(1.4),
        );
    }

    // Lid + handle (lifts cleanly when drag hovers over bin).
    let lift = if open_lid { sz * 0.13 } else { 0.0 };
    let lid_y = body_top - stroke * 1.55 - lid_h - lift;
    let lid_r = Rect::from_xywh(cx - lid_w * 0.5, lid_y, lid_w, lid_h);
    s.fill_rounded_rect(&RoundedRect::uniform(lid_r, lid_h * 0.5), &brush);

    let handle_r = Rect::from_xywh(
        cx - handle_w * 0.5,
        lid_y - handle_h + stroke * 0.35,
        handle_w,
        handle_h,
    );
    s.draw_rounded_rect(
        &RoundedRect::uniform(handle_r, handle_h * 0.45),
        &brush,
        stroke * 0.92,
    );
    Ok(())
}

/// Draws a sleek liquid-glass squircle icon tile (used by both the 76×76 drag dock and 84×84
/// desktop Master Recycle Bin tile). Zero clutter text; only icon + optional numeric count badge.
fn draw_bin_tile(
    s: &DrawingSession<'_>,
    badge_fmt: &TextFormat,
    width: f32,
    height: f32,
    look: &SoftBinLook,
    hot_drop: bool,
    pointer_hover: bool,
    drag_cue: bool,
    badge_count: usize,
) -> Result<()> {
    s.clear(ColorF {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    });

    // Leave 4 DIP breathing room around tile so DWM scale pop never clips anti-aliased edges.
    let pad = 4.0;
    let rect = Rect::new(pad, pad, width - pad, height - pad);
    let max_r = ((rect.right - rect.left).min(rect.bottom - rect.top)) * 0.5;
    let radius = look.corner_radius.clamp(6.0, max_r);

    let (fill, rim_color, rim_w, icon_color) = if hot_drop {
        (
            ColorF {
                r: 0.78,
                g: 0.13,
                b: 0.21,
                a: 0.90,
            },
            ColorF {
                r: 1.0,
                g: 0.68,
                b: 0.72,
                a: 0.85,
            },
            1.6,
            ColorF {
                r: 1.0,
                g: 0.97,
                b: 0.97,
                a: 1.0,
            },
        )
    } else if drag_cue {
        let cued_bg = ColorF {
            r: (look.bg.r + 0.08).min(1.0),
            g: look.bg.g,
            b: look.bg.b,
            a: (look.bg.a + 0.10).min(0.86),
        };
        let cued_rim = ColorF {
            r: 1.0,
            g: 0.62,
            b: 0.68,
            a: 0.55,
        };
        (cued_bg, cued_rim, 1.25, look.icon)
    } else if pointer_hover {
        let boosted_bg = ColorF {
            r: (look.bg.r + 0.06).min(1.0),
            g: (look.bg.g + 0.06).min(1.0),
            b: (look.bg.b + 0.06).min(1.0),
            a: (look.bg.a + 0.08).min(0.95),
        };
        let boosted_rim = with_alpha(look.rim, (look.rim.a + 0.18).min(0.9));
        (boosted_bg, boosted_rim, look.rim_width.max(1.0), look.icon)
    } else {
        (look.bg, look.rim, look.rim_width, look.icon)
    };

    // Main glass squircle fill.
    s.fill_rounded_rect(
        &RoundedRect::uniform(rect, radius),
        &s.create_solid_brush(fill)?,
    );

    // Subtle upper liquid-glass specular sheen.
    let sheen_r = Rect::new(
        rect.left + 8.0,
        rect.top + 1.5,
        rect.right - 8.0,
        rect.top + (rect.bottom - rect.top) * 0.34,
    );
    let sheen_c = if hot_drop {
        ColorF {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.16,
        }
    } else {
        look.sheen
    };
    if sheen_c.a > 0.005 {
        s.fill_rounded_rect(
            &RoundedRect::uniform(sheen_r, (radius - 6.0).max(4.0)),
            &s.create_solid_brush(sheen_c)?,
        );
    }

    // Soft anti-aliased hairline rim (omitted cleanly when user sets 边框高光 = 0%).
    if rim_w > 0.05 && rim_color.a > 0.01 {
        let inset = Rect::new(
            rect.left + 0.5,
            rect.top + 0.5,
            rect.right - 0.5,
            rect.bottom - 0.5,
        );
        s.draw_rounded_rect(
            &RoundedRect::uniform(inset, (radius - 0.5).max(1.0)),
            &s.create_solid_brush(rim_color)?,
            rim_w,
        );
    }

    // Centered sculpted vector trash can icon.
    let cx = (rect.left + rect.right) * 0.5;
    let cy = (rect.top + rect.bottom) * 0.5 + 1.5;
    let icon_sz = (rect.right - rect.left) * 0.48;
    draw_trash_icon(s, cx, cy, icon_sz, hot_drop, icon_color)?;

    // Optional compact numeric badge in the top-right corner (only when count > 0).
    if badge_count > 0 {
        let text = if badge_count > 99 {
            "99+".to_string()
        } else {
            badge_count.to_string()
        };
        let bh = 18.0;
        let bw = if text.len() >= 3 {
            28.0
        } else if text.len() == 2 {
            22.0
        } else {
            18.0
        };
        let bx = rect.right - bw - 3.0;
        let by = rect.top + 3.0;
        let br = Rect::from_xywh(bx, by, bw, bh);
        let badge_bg = if hot_drop {
            ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.94,
            }
        } else {
            with_alpha(look.accent, 0.92)
        };
        let badge_fg = if hot_drop {
            ColorF {
                r: 0.68,
                g: 0.10,
                b: 0.18,
                a: 1.0,
            }
        } else {
            ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.98,
            }
        };
        s.fill_rounded_rect(
            &RoundedRect::uniform(br, bh * 0.5),
            &s.create_solid_brush(badge_bg)?,
        );
        s.draw_text(&text, badge_fmt, &br, &s.create_solid_brush(badge_fg)?);
    }
    Ok(())
}

/// Pure iconic floating drag-time trash tile renderer (zero text).
pub struct TrashDockPill {
    badge_fmt: TextFormat,
}

impl TrashDockPill {
    pub fn new(locale: &str) -> Result<Self> {
        let badge_fmt = TextFormat::with_locale(font_text(), 10.5, FontWeight(700), locale)?
            .with_alignment(TextAlignment::Center)
            .with_paragraph_alignment(ParagraphAlignment::Center)
            .with_word_wrapping(WordWrapping::NoWrap);
        Ok(Self { badge_fmt })
    }

    pub fn draw(
        &self,
        s: &DrawingSession<'_>,
        width: f32,
        height: f32,
        look: &SoftBinLook,
        hot: bool,
        drag_count: usize,
    ) -> Result<()> {
        let badge = if hot && drag_count > 1 { drag_count } else { 0 };
        draw_bin_tile(s, &self.badge_fmt, width, height, look, hot, false, false, badge)
    }
}

/// Desktop-resident 84×84 DIP Master Recycle Bin tile renderer.
pub struct MasterBinTile {
    badge_fmt: TextFormat,
}

impl MasterBinTile {
    pub fn new(locale: &str) -> Result<Self> {
        let badge_fmt = TextFormat::with_locale(font_text(), 10.5, FontWeight(700), locale)?
            .with_alignment(TextAlignment::Center)
            .with_paragraph_alignment(ParagraphAlignment::Center)
            .with_word_wrapping(WordWrapping::NoWrap);
        Ok(Self { badge_fmt })
    }

    pub fn draw(
        &self,
        s: &DrawingSession<'_>,
        width: f32,
        height: f32,
        look: &SoftBinLook,
        hot_drop: bool,
        pointer_hover: bool,
        drag_cue: bool,
        item_count: usize,
    ) -> Result<()> {
        draw_bin_tile(
            s,
            &self.badge_fmt,
            width,
            height,
            look,
            hot_drop,
            pointer_hover,
            drag_cue,
            item_count,
        )
    }
}

/// Interactive hit zone inside the expanded persistent Soft Recycle Bin fence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SoftBinHit {
    #[default]
    None,
    Item(usize),
    RestoreBtn,
    EmptyBtn,
}

/// One row passed into `SoftBinPanel::draw`.
pub struct SoftBinDrawRow<'a> {
    pub name: &'a str,
    pub subtitle: &'a str,
    pub icon_key: &'a str,
    pub icon: Option<&'a Image>,
    pub is_folder: bool,
    pub selected: bool,
    pub hovered: bool,
}

/// Inputs to draw the persistent Soft Recycle Bin fence body.
pub struct SoftBinDraw<'a> {
    pub rows: &'a [SoftBinDrawRow<'a>],
    pub selected_count: usize,
    pub footer_summary: &'a str,
    pub scroll_y: f32,
    pub hover: SoftBinHit,
    pub drop_highlight: f32,
    /// `0.0` normal; `0.0..=1.0` lightweight shrink-fade animation when emptying to backup.
    pub destroy_progress: f32,
}

/// Computes hit-testing geometry for the persistent Soft Recycle Bin fence in DIPs.
pub fn soft_bin_hit_test(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    row_count: usize,
    scroll_y: f32,
) -> SoftBinHit {
    let footer_top = (height - FOOTER_HEIGHT_DIP).max(0.0);
    if y >= footer_top {
        let (restore_r, empty_r) = footer_button_rects(width, height);
        if point_in_rect(x, y, restore_r) {
            return SoftBinHit::RestoreBtn;
        }
        if point_in_rect(x, y, empty_r) {
            return SoftBinHit::EmptyBtn;
        }
        return SoftBinHit::None;
    }
    if x < LIST_PAD_DIP || x > (width - LIST_PAD_DIP) || y < LIST_PAD_DIP {
        return SoftBinHit::None;
    }
    let step = ROW_HEIGHT_DIP + ROW_GAP_DIP;
    let rel_y = (y - LIST_PAD_DIP) + scroll_y;
    if rel_y < 0.0 {
        return SoftBinHit::None;
    }
    let idx = (rel_y / step).floor() as usize;
    let in_row = rel_y - (idx as f32 * step);
    if idx < row_count && in_row <= ROW_HEIGHT_DIP {
        SoftBinHit::Item(idx)
    } else {
        SoftBinHit::None
    }
}

/// Total scrollable content height (DIPs) of the item list above the pinned bottom bar.
pub fn soft_bin_content_height(row_count: usize) -> f32 {
    if row_count == 0 {
        return 0.0;
    }
    LIST_PAD_DIP * 2.0
        + row_count as f32 * ROW_HEIGHT_DIP
        + (row_count.saturating_sub(1)) as f32 * ROW_GAP_DIP
}

/// Viewport height (DIPs) available for the scrollable list above the pinned bottom bar.
pub fn soft_bin_viewport_height(total_height: f32) -> f32 {
    (total_height - FOOTER_HEIGHT_DIP).max(0.0)
}

fn footer_button_rects(width: f32, height: f32) -> (Rect, Rect) {
    let top = (height - FOOTER_HEIGHT_DIP).max(0.0) + 8.0;
    let btn_h = 30.0;
    let pad_x = 10.0;
    let gap = 8.0;
    let avail = (width - pad_x * 2.0 - gap).max(80.0);
    let left_w = (avail * 0.54).floor();
    let right_w = (avail - left_w).max(40.0);
    let restore = Rect::from_xywh(pad_x, top, left_w, btn_h);
    let empty = Rect::from_xywh(restore.right + gap, top, right_w, btn_h);
    (restore, empty)
}

fn point_in_rect(x: f32, y: f32, r: Rect) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

/// Direct2D drawer for the expanded persistent Global Soft Recycle Bin fence body.
pub struct SoftBinPanel {
    name_fmt: TextFormat,
    sub_fmt: TextFormat,
    btn_fmt: TextFormat,
    empty_title_fmt: TextFormat,
    empty_sub_fmt: TextFormat,
    glyph_fmt: TextFormat,
    small_glyph_fmt: TextFormat,
}

impl SoftBinPanel {
    pub fn new(locale: &str) -> Result<Self> {
        let mk = |font: &str, size: f32, weight: FontWeight, align: TextAlignment| -> Result<TextFormat> {
            Ok(TextFormat::with_locale(font, size, weight, locale)?
                .with_alignment(align)
                .with_paragraph_alignment(ParagraphAlignment::Center)
                .with_word_wrapping(WordWrapping::NoWrap))
        };
        Ok(Self {
            name_fmt: mk(font_text(), 13.0, FontWeight(500), TextAlignment::Leading)?,
            sub_fmt: mk(font_text(), 11.0, FontWeight::NORMAL, TextAlignment::Leading)?,
            btn_fmt: mk(font_text(), 12.0, FontWeight(600), TextAlignment::Center)?,
            empty_title_fmt: mk(font_text(), 13.5, FontWeight(600), TextAlignment::Center)?,
            empty_sub_fmt: mk(font_text(), 11.5, FontWeight::NORMAL, TextAlignment::Center)?,
            glyph_fmt: mk(font_icons(), 18.0, FontWeight::NORMAL, TextAlignment::Center)?,
            small_glyph_fmt: mk(font_icons(), 12.0, FontWeight::NORMAL, TextAlignment::Center)?,
        })
    }

    pub fn draw(
        &self,
        s: &DrawingSession<'_>,
        theme: &Theme,
        bitmaps: &mut BitmapCache,
        width: f32,
        height: f32,
        data: &SoftBinDraw<'_>,
    ) -> Result<()> {
        // Clear the entire DirectComposition content surface so atlas leftovers never ghost through.
        s.clear(ColorF {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        });
        let footer_top = (height - FOOTER_HEIGHT_DIP).max(0.0);
        let drop_h = data.drop_highlight.clamp(0.0, 1.0);

        if drop_h > 0.01 {
            let glow_r = Rect::new(4.0, 4.0, (width - 4.0).max(8.0), (footer_top - 4.0).max(8.0));
            s.fill_rounded_rect(
                &RoundedRect::uniform(glow_r, 10.0),
                &s.create_solid_brush(ColorF {
                    r: 0.85,
                    g: 0.22,
                    b: 0.28,
                    a: 0.14 * drop_h,
                })?,
            );
            s.draw_rounded_rect(
                &RoundedRect::uniform(glow_r, 10.0),
                &s.create_solid_brush(ColorF {
                    r: 1.0,
                    g: 0.48,
                    b: 0.54,
                    a: 0.55 * drop_h,
                })?,
                1.5,
            );
        }

        if data.rows.is_empty() {
            let cy = footer_top * 0.5;
            let icon_r = Rect::from_xywh((width - 36.0) * 0.5, (cy - 38.0).max(8.0), 36.0, 28.0);
            let title_r = Rect::from_xywh(12.0, icon_r.bottom + 4.0, (width - 24.0).max(40.0), 20.0);
            let sub_r = Rect::from_xywh(12.0, title_r.bottom + 2.0, (width - 24.0).max(40.0), 18.0);
            let muted = s.create_solid_brush(with_alpha(theme.text_secondary, 0.85))?;
            let primary = s.create_solid_brush(with_alpha(theme.text_primary, 0.90))?;
            s.draw_text(GLYPH_TRASH, &self.glyph_fmt, &icon_r, &muted);
            s.draw_text("软回收站为空", &self.empty_title_fmt, &title_r, &primary);
            s.draw_text("拖入图标即可暂存 · 零硬删", &self.empty_sub_fmt, &sub_r, &muted);
        } else {
            let step = ROW_HEIGHT_DIP + ROW_GAP_DIP;
            let destroy = data.destroy_progress.clamp(0.0, 1.0);
            let row_alpha = (1.0 - destroy).clamp(0.0, 1.0);
            let shrink = destroy * 8.0;

            for (idx, row) in data.rows.iter().enumerate() {
                let y = LIST_PAD_DIP + idx as f32 * step - data.scroll_y;
                if y + ROW_HEIGHT_DIP < 0.0 || y > footer_top {
                    continue;
                }
                let r = Rect::from_xywh(
                    LIST_PAD_DIP + shrink,
                    y + shrink * 0.25,
                    (width - LIST_PAD_DIP * 2.0 - shrink * 2.0).max(40.0),
                    (ROW_HEIGHT_DIP - shrink * 0.5).max(16.0),
                );
                let radius = 9.0;

                if row.selected {
                    s.fill_rounded_rect(
                        &RoundedRect::uniform(r, radius),
                        &s.create_solid_brush(with_alpha(theme.accent, 0.24 * row_alpha))?,
                    );
                    s.draw_rounded_rect(
                        &RoundedRect::uniform(r, radius),
                        &s.create_solid_brush(with_alpha(theme.accent, 0.72 * row_alpha))?,
                        1.0,
                    );
                } else if row.hovered {
                    s.fill_rounded_rect(
                        &RoundedRect::uniform(r, radius),
                        &s.create_solid_brush(with_alpha(theme.subtle_hover, 0.9 * row_alpha))?,
                    );
                }

                let chk_d = 16.0;
                let chk_r = Rect::from_xywh(
                    r.left + 8.0,
                    r.top + (r.bottom - r.top - chk_d) * 0.5,
                    chk_d,
                    chk_d,
                );
                if row.selected {
                    s.fill_rounded_rect(
                        &RoundedRect::uniform(chk_r, chk_d * 0.5),
                        &s.create_solid_brush(with_alpha(theme.accent, 0.95 * row_alpha))?,
                    );
                    s.draw_text(
                        GLYPH_CHECK,
                        &self.small_glyph_fmt,
                        &chk_r,
                        &s.create_solid_brush(ColorF {
                            r: 1.0,
                            g: 1.0,
                            b: 1.0,
                            a: row_alpha,
                        })?,
                    );
                } else {
                    s.draw_rounded_rect(
                        &RoundedRect::uniform(chk_r, chk_d * 0.5),
                        &s.create_solid_brush(with_alpha(theme.text_secondary, 0.45 * row_alpha))?,
                        1.0,
                    );
                }

                let icon_sz = 26.0;
                let icon_r = Rect::from_xywh(
                    chk_r.right + 8.0,
                    r.top + (r.bottom - r.top - icon_sz) * 0.5,
                    icon_sz,
                    icon_sz,
                );
                if let Some(img) = row.icon
                    && let Ok(bmp) = bitmaps.get_or_upload(s, row.icon_key, img)
                {
                    s.draw_bitmap(&bmp, &icon_r, row_alpha);
                } else {
                    let g = if row.is_folder { GLYPH_FOLDER } else { GLYPH_FILE };
                    s.draw_text(
                        g,
                        &self.glyph_fmt,
                        &icon_r,
                        &s.create_solid_brush(with_alpha(theme.text_primary, 0.85 * row_alpha))?,
                    );
                }

                let tx = icon_r.right + 8.0;
                let tw = (r.right - 8.0 - tx).max(24.0);
                let name_r = Rect::from_xywh(tx, r.top + 4.0, tw, 19.0);
                let sub_r = Rect::from_xywh(tx, r.top + 23.0, tw, 16.0);
                s.draw_text(
                    row.name,
                    &self.name_fmt,
                    &name_r,
                    &s.create_solid_brush(with_alpha(theme.text_primary, 0.96 * row_alpha))?,
                );
                s.draw_text(
                    row.subtitle,
                    &self.sub_fmt,
                    &sub_r,
                    &s.create_solid_brush(with_alpha(theme.text_secondary, 0.78 * row_alpha))?,
                );
            }
        }

        let sep_r = Rect::from_xywh(8.0, footer_top, (width - 16.0).max(8.0), 1.0);
        s.fill_rounded_rect(
            &RoundedRect::uniform(sep_r, 0.5),
            &s.create_solid_brush(with_alpha(theme.stroke, 0.55))?,
        );

        let (restore_r, empty_r) = footer_button_rects(width, height);
        let btn_radius = if theme.liquid_glass { 15.0 } else { 6.0 };

        let can_restore = data.selected_count > 0;
        let restore_hot = can_restore && data.hover == SoftBinHit::RestoreBtn;
        let restore_bg = if can_restore {
            with_alpha(theme.accent, if restore_hot { 0.95 } else { 0.80 })
        } else {
            with_alpha(theme.subtle_hover, 0.35)
        };
        s.fill_rounded_rect(
            &RoundedRect::uniform(restore_r, btn_radius),
            &s.create_solid_brush(restore_bg)?,
        );
        let restore_text = if can_restore {
            format!("还原选中 ({})", data.selected_count)
        } else if !data.footer_summary.is_empty() {
            format!("还原选中 · {}", data.footer_summary)
        } else {
            "还原选中".to_string()
        };
        let restore_ink = if can_restore {
            ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.98,
            }
        } else {
            with_alpha(theme.text_secondary, 0.58)
        };
        s.draw_text(
            &restore_text,
            &self.btn_fmt,
            &restore_r,
            &s.create_solid_brush(restore_ink)?,
        );

        let can_empty = !data.rows.is_empty();
        let empty_hot = can_empty && data.hover == SoftBinHit::EmptyBtn;
        let empty_bg = if can_empty {
            ColorF {
                r: 0.78,
                g: 0.20,
                b: 0.26,
                a: if empty_hot { 0.72 } else { 0.45 },
            }
        } else {
            with_alpha(theme.subtle_hover, 0.35)
        };
        s.fill_rounded_rect(
            &RoundedRect::uniform(empty_r, btn_radius),
            &s.create_solid_brush(empty_bg)?,
        );
        if can_empty {
            s.draw_rounded_rect(
                &RoundedRect::uniform(empty_r, btn_radius),
                &s.create_solid_brush(ColorF {
                    r: 1.0,
                    g: 0.55,
                    b: 0.60,
                    a: if empty_hot { 0.65 } else { 0.32 },
                })?,
                1.0,
            );
        }
        let empty_ink = if can_empty {
            ColorF {
                r: 1.0,
                g: 0.95,
                b: 0.96,
                a: 0.96,
            }
        } else {
            with_alpha(theme.text_secondary, 0.55)
        };
        s.draw_text(
            "清空至备份",
            &self.btn_fmt,
            &empty_r,
            &s.create_solid_brush(empty_ink)?,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_distinguishes_rows_and_footer_buttons() {
        assert_eq!(soft_bin_hit_test(60.0, 20.0, 280.0, 300.0, 3, 0.0), SoftBinHit::Item(0));
        assert_eq!(soft_bin_hit_test(60.0, 65.0, 280.0, 300.0, 3, 0.0), SoftBinHit::Item(1));
        assert_eq!(soft_bin_hit_test(60.0, 120.0, 280.0, 300.0, 3, 0.0), SoftBinHit::Item(2));
        assert_eq!(soft_bin_hit_test(60.0, 210.0, 280.0, 300.0, 3, 0.0), SoftBinHit::None);
        assert_eq!(soft_bin_hit_test(50.0, 275.0, 280.0, 300.0, 3, 0.0), SoftBinHit::RestoreBtn);
        assert_eq!(soft_bin_hit_test(220.0, 275.0, 280.0, 300.0, 3, 0.0), SoftBinHit::EmptyBtn);
    }
}
