//! Direct2D renderers for PoC-2 Dual-Layer Soft Recycle Bin:
//! 1. `TrashDockPill`: floating Liquid Glass drop-to-trash pill shown only while dragging icons.
//! 2. `SoftBinPanel`: persistent Global Soft Recycle Bin fence content + pinned bottom action bar
//!    (`还原选中` / `清空至备份`) with single-click toggle selection and shrink-fade empty motion.

use crate::backdrop::Image;
use crate::bitmaps::BitmapCache;
use crate::theme::{Theme, font_icons, font_text, lerp, with_alpha};
use windows_canvas::{
    ColorF, DrawingSession, FontWeight, ParagraphAlignment, Rect, RoundedRect, TextAlignment,
    TextFormat, WordWrapping,
};
use windows_core::Result;

/// Segoe Fluent Icons glyphs.
const GLYPH_TRASH: &str = "\u{E74D}";
const GLYPH_RESTORE: &str = "\u{E777}";
const GLYPH_ARCHIVE: &str = "\u{E7B8}";
const GLYPH_FOLDER: &str = "\u{E8B7}";
const GLYPH_FILE: &str = "\u{E8A5}";
const GLYPH_CHECK: &str = "\u{E73E}";

/// Logical DIP dimensions of the floating drag-time trash dock pill.
pub const DOCK_WIDTH_DIP: f32 = 256.0;
pub const DOCK_HEIGHT_DIP: f32 = 60.0;

/// Logical DIP height of each row and the persistent bottom bar inside the Soft Recycle Bin fence.
pub const ROW_HEIGHT_DIP: f32 = 44.0;
pub const ROW_GAP_DIP: f32 = 4.0;
pub const FOOTER_HEIGHT_DIP: f32 = 46.0;
pub const LIST_PAD_DIP: f32 = 8.0;

/// Renders the floating Liquid Glass drag-time trash pill.
pub struct TrashDockPill {
    title_fmt: TextFormat,
    sub_fmt: TextFormat,
    glyph_fmt: TextFormat,
}

impl TrashDockPill {
    pub fn new(locale: &str) -> Result<Self> {
        let mk = |font: &str, size: f32, weight: FontWeight| -> Result<TextFormat> {
            Ok(TextFormat::with_locale(font, size, weight, locale)?
                .with_alignment(TextAlignment::Leading)
                .with_paragraph_alignment(ParagraphAlignment::Center)
                .with_word_wrapping(WordWrapping::NoWrap))
        };
        Ok(Self {
            title_fmt: mk(font_text(), 13.5, FontWeight(600))?,
            sub_fmt: mk(font_text(), 11.0, FontWeight::NORMAL)?,
            glyph_fmt: TextFormat::with_locale(font_icons(), 20.0, FontWeight::NORMAL, locale)?
                .with_alignment(TextAlignment::Center)
                .with_paragraph_alignment(ParagraphAlignment::Center)
                .with_word_wrapping(WordWrapping::NoWrap),
        })
    }

    /// Draws the floating pill. `hover` is in `0.0..=1.0` (0 = visible idle, 1 = drag hovering).
    pub fn draw(
        &self,
        s: &DrawingSession<'_>,
        width: f32,
        height: f32,
        hover: f32,
        drag_count: usize,
    ) -> Result<()> {
        let h = hover.clamp(0.0, 1.0);
        s.clear(ColorF {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        });

        let pad = 2.0;
        let rect = Rect::new(pad, pad, width - pad, height - pad);
        let radius = (height - pad * 2.0) * 0.5;

        // Smoked Liquid Glass base transitioning smoothly into warm rose-red glow on drag hover.
        let idle_bg = ColorF {
            r: 0.07,
            g: 0.09,
            b: 0.13,
            a: 0.80,
        };
        let hot_bg = ColorF {
            r: 0.62,
            g: 0.11,
            b: 0.17,
            a: 0.88,
        };
        let fill = lerp(idle_bg, hot_bg, h);
        s.fill_rounded_rect(
            &RoundedRect::uniform(rect, radius),
            &s.create_solid_brush(fill)?,
        );

        // Soft top glass sheen highlight.
        let sheen_rect = Rect::new(rect.left + 10.0, rect.top + 1.5, rect.right - 10.0, rect.top + 16.0);
        let sheen = ColorF {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.07 + 0.07 * h,
        };
        s.fill_rounded_rect(
            &RoundedRect::uniform(sheen_rect, 8.0),
            &s.create_solid_brush(sheen)?,
        );

        // Subtle anti-aliased Liquid Glass rim.
        let idle_rim = ColorF {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 0.22,
        };
        let hot_rim = ColorF {
            r: 1.0,
            g: 0.68,
            b: 0.72,
            a: 0.72,
        };
        let inset = Rect::new(rect.left + 0.5, rect.top + 0.5, rect.right - 0.5, rect.bottom - 0.5);
        s.draw_rounded_rect(
            &RoundedRect::uniform(inset, (radius - 0.5).max(1.0)),
            &s.create_solid_brush(lerp(idle_rim, hot_rim, h))?,
            1.0 + 0.5 * h,
        );

        // Circular icon badge on the left.
        let badge_d = 36.0;
        let badge_x = rect.left + 12.0;
        let badge_y = rect.top + (rect.bottom - rect.top - badge_d) * 0.5;
        let badge_r = Rect::from_xywh(badge_x, badge_y, badge_d, badge_d);
        let badge_bg = lerp(
            ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.10,
            },
            ColorF {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.22,
            },
            h,
        );
        s.fill_rounded_rect(
            &RoundedRect::uniform(badge_r, badge_d * 0.5),
            &s.create_solid_brush(badge_bg)?,
        );

        let icon_color = lerp(
            ColorF {
                r: 0.94,
                g: 0.96,
                b: 1.0,
                a: 0.92,
            },
            ColorF {
                r: 1.0,
                g: 0.96,
                b: 0.96,
                a: 1.0,
            },
            h,
        );
        s.draw_text(
            GLYPH_TRASH,
            &self.glyph_fmt,
            &badge_r,
            &s.create_solid_brush(icon_color)?,
        );

        // Title & subtitle.
        let text_x = badge_r.right + 10.0;
        let text_w = (rect.right - 14.0 - text_x).max(40.0);
        let title_r = Rect::from_xywh(text_x, rect.top + 9.0, text_w, 20.0);
        let sub_r = Rect::from_xywh(text_x, rect.top + 30.0, text_w, 17.0);

        let title = if h > 0.35 {
            if drag_count > 1 {
                format!("松手移入软回收站 ({drag_count} 项)")
            } else {
                "松手移入软回收站".to_string()
            }
        } else {
            "拖至此处移入软回收站".to_string()
        };
        let sub = if h > 0.35 {
            "支持 Ctrl+Z 撤销 · 绝不硬删"
        } else {
            "零硬删 · 可在总回收站还原"
        };

        let title_brush = s.create_solid_brush(ColorF {
            r: 0.98,
            g: 0.98,
            b: 1.0,
            a: 0.96,
        })?;
        let sub_brush = s.create_solid_brush(ColorF {
            r: 0.88,
            g: 0.90,
            b: 0.95,
            a: 0.72 + 0.16 * h,
        })?;
        s.draw_text(&title, &self.title_fmt, &title_r, &title_brush);
        s.draw_text(sub, &self.sub_fmt, &sub_r, &sub_brush);
        Ok(())
    }
}

/// Interactive hit zone inside the persistent Soft Recycle Bin fence.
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
    LIST_PAD_DIP * 2.0 + row_count as f32 * ROW_HEIGHT_DIP + (row_count.saturating_sub(1)) as f32 * ROW_GAP_DIP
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

/// Direct2D drawer for the persistent Global Soft Recycle Bin fence body.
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
        let footer_top = (height - FOOTER_HEIGHT_DIP).max(0.0);
        let drop_h = data.drop_highlight.clamp(0.0, 1.0);

        // Optional drag-over rose-tinted highlight frame around list area.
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

        // Scrollable item rows or empty state.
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

                // Selection indicator circle (left).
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

                // Item icon (28x28 DIP).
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

                // Name + subtitle.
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

        // Pinned bottom bar separator + persistent action buttons (`还原选中` / `清空至备份`).
        let sep_r = Rect::from_xywh(8.0, footer_top, (width - 16.0).max(8.0), 1.0);
        s.fill_rounded_rect(
            &RoundedRect::uniform(sep_r, 0.5),
            &s.create_solid_brush(with_alpha(theme.stroke, 0.55))?,
        );

        let (restore_r, empty_r) = footer_button_rects(width, height);
        let btn_radius = if theme.liquid_glass { 15.0 } else { 6.0 };

        // Left button: 还原选中 (enabled when selected_count > 0).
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
            format!("{GLYPH_RESTORE} 还原选中 ({})", data.selected_count)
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

        // Right button: 清空至备份 (enabled when !rows.is_empty()).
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
            &format!("{GLYPH_ARCHIVE} 清空至备份"),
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
        // Fence 280x300 DIP, 3 rows, scroll=0.
        assert_eq!(soft_bin_hit_test(60.0, 20.0, 280.0, 300.0, 3, 0.0), SoftBinHit::Item(0));
        assert_eq!(soft_bin_hit_test(60.0, 65.0, 280.0, 300.0, 3, 0.0), SoftBinHit::Item(1));
        assert_eq!(soft_bin_hit_test(60.0, 120.0, 280.0, 300.0, 3, 0.0), SoftBinHit::Item(2));
        // Below rows in list area -> None.
        assert_eq!(soft_bin_hit_test(60.0, 210.0, 280.0, 300.0, 3, 0.0), SoftBinHit::None);
        // Bottom bar left -> RestoreBtn, right -> EmptyBtn.
        assert_eq!(soft_bin_hit_test(50.0, 275.0, 280.0, 300.0, 3, 0.0), SoftBinHit::RestoreBtn);
        assert_eq!(soft_bin_hit_test(220.0, 275.0, 280.0, 300.0, 3, 0.0), SoftBinHit::EmptyBtn);
    }
}
