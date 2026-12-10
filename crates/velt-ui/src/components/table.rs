//! Shared virtualized table primitives (header row, row shell, inline actions).

use crate::painter::{FontStyle, Painter, Rect, TextAlign};
use crate::theme::Theme;
use crate::{HitRegion, UiAction};

/// Precomputed visible row slice for a fixed-height virtualized list.
#[derive(Debug, Clone, Copy)]
pub(crate) struct VisibleRows {
    pub first: usize,
    pub count: usize,
    pub stride: f32,
    pub row_h: f32,
    pub list_y: f32,
    pub bottom_y: f32,
    pub offset: f32,
}

impl VisibleRows {
    #[inline(never)]
    pub(crate) fn from_scroll(viewport: Rect, bottom_y: f32, row_h: f32, offset: f32) -> Self {
        let stride = row_h + 1.0;
        let first = (offset / stride).floor().max(0.0) as usize;
        let count = ((viewport.h / stride).ceil() as usize) + 2;
        Self {
            first,
            count,
            stride,
            row_h,
            list_y: viewport.y,
            bottom_y,
            offset,
        }
    }

    #[inline(never)]
    pub(crate) fn row_rect(&self, body: Rect, idx: usize) -> Option<Rect> {
        let ry = (self.list_y + 2.0 + idx as f32 * self.stride - self.offset).round();
        if ry + self.row_h < self.list_y || ry > self.bottom_y {
            return None;
        }
        Some(Rect::new(body.x + 10.0, ry, body.w - 22.0, self.row_h))
    }
}

/// Static (non-resizable) column header descriptor.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StaticCol<'a> {
    pub label: &'a str,
    pub width: f32,
    pub align: TextAlign,
    pub mono: bool,
}

/// Draws a horizontal sequence of static table column headers separated by subtle dividers.
#[inline(never)]
pub(crate) fn draw_static_headers(
    painter: &Painter,
    theme: &Theme,
    hdr: Rect,
    cols: &[StaticCol<'_>],
) {
    let mut cx = hdr.x;
    let y0 = (hdr.y + 6.0).round();
    let y1 = (hdr.y + hdr.h - 6.0).round();
    for (i, col) in cols.iter().enumerate() {
        if i > 0 {
            let line_x = cx.round() + 0.5;
            painter.draw_line(line_x, y0, line_x, y1, 1.0, &theme.border);
        }
        let text_r = if col.align == TextAlign::Left {
            Rect::new(cx + 12.0, hdr.y, (col.width - 12.0).max(20.0), hdr.h)
        } else {
            Rect::new(cx, hdr.y, col.width, hdr.h)
        };
        painter.draw_text(
            col.label,
            text_r,
            if col.mono {
                FontStyle::SmallMono
            } else {
                FontStyle::Small
            },
            col.align,
            &theme.text_3,
        );
        cx += col.width;
    }
}

/// Draws a standard table row background (selected + accent overlay, or hover highlight).
#[inline(never)]
pub(crate) fn draw_row_shell(
    painter: &Painter,
    theme: &Theme,
    rr: Rect,
    selected: bool,
    hovered: bool,
) {
    if selected {
        painter.fill_rounded_rect(rr, 8.0, &theme.selected);
        painter.fill_rounded_rect(rr, 6.0, &theme.accent_soft);
    } else if hovered {
        painter.fill_rounded_rect(rr, 8.0, &theme.hover);
    }
}

/// Inline text action link rendered inside a table's trailing action column.
#[derive(Clone, Copy)]
pub(crate) struct InlineAction<'a> {
    pub label: &'a str,
    pub width: f32,
    pub danger: bool,
    pub enabled: bool,
}

/// Draws horizontally centered inline action links inside `[cell_x, cell_x + cell_w]`.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
pub(crate) fn draw_inline_actions(
    painter: &Painter,
    theme: &Theme,
    hit_regions: &mut Vec<HitRegion>,
    cell_x: f32,
    cell_w: f32,
    rr: Rect,
    gap: f32,
    actions: &[InlineAction<'_>],
    make_action: &mut dyn FnMut(usize) -> Option<UiAction>,
) {
    if actions.is_empty() {
        return;
    }
    let mut total_w = gap * (actions.len().saturating_sub(1)) as f32;
    for act in actions.iter() {
        total_w += act.width;
    }
    let mut x = (cell_x + (cell_w - total_w) * 0.5).round();
    for (i, act) in actions.iter().enumerate() {
        let ar = Rect::new(x, rr.y, act.width, rr.h);
        let color = if !act.enabled {
            &theme.text_3
        } else if act.danger {
            &theme.danger
        } else {
            &theme.text_2
        };
        painter.draw_text(act.label, ar, FontStyle::Small, TextAlign::Center, color);
        if let Some(ui_action) = make_action(i) {
            hit_regions.push(HitRegion {
                rect: ar,
                action: ui_action,
            });
        }
        x += act.width + gap;
    }
}
