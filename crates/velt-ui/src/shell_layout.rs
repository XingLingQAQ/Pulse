//! Fixed 3-pane shell layout (sidebar + stacked header/body) matching Taffy's
//! Flexbox solver and cumulative pixel rounding without pulling `taffy` into
//! the runtime binary.

use crate::painter::Rect;
use crate::{HEADER_H, SIDEBAR_W};

#[derive(Default)]
pub(crate) struct ShellLayout;

impl ShellLayout {
    pub(crate) fn compute(&mut self, width: f32, height: f32) -> (Rect, Rect, Rect) {
        let sidebar_x = SIDEBAR_W.round();
        let header_y = HEADER_H.round();
        let main_w = (width - SIDEBAR_W).max(0.0);
        let body_h = (height - HEADER_H).max(0.0);
        let rounded_h = height.round();
        let rounded_main_w = (SIDEBAR_W + main_w).round() - sidebar_x;
        let rounded_body_h = (HEADER_H + body_h).round() - header_y;

        (
            Rect::new(0.0, 0.0, sidebar_x, rounded_h),
            Rect::new(sidebar_x, 0.0, rounded_main_w, header_y),
            Rect::new(sidebar_x, header_y, rounded_main_w, rounded_body_h),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use taffy::{AvailableSpace, Dimension, FlexDirection, Size, Style, TaffyError, TaffyTree};

    #[test]
    fn fixed_shell_matches_dynamic_flexbox_tree() -> Result<(), TaffyError> {
        let mut tree = TaffyTree::<()>::new();
        let sidebar = tree.new_leaf(Style {
            size: Size {
                width: Dimension::Length(SIDEBAR_W),
                height: Dimension::Percent(1.0),
            },
            flex_shrink: 0.0,
            ..Style::DEFAULT
        })?;
        let header = tree.new_leaf(Style {
            size: Size {
                width: Dimension::Percent(1.0),
                height: Dimension::Length(HEADER_H),
            },
            flex_shrink: 0.0,
            ..Style::DEFAULT
        })?;
        let body = tree.new_leaf(Style {
            flex_grow: 1.0,
            size: Size {
                width: Dimension::Percent(1.0),
                height: Dimension::Auto,
            },
            ..Style::DEFAULT
        })?;
        let main = tree.new_with_children(
            Style {
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                size: Size {
                    width: Dimension::Auto,
                    height: Dimension::Percent(1.0),
                },
                ..Style::DEFAULT
            },
            &[header, body],
        )?;
        let root = tree.new_with_children(
            Style {
                flex_direction: FlexDirection::Row,
                size: Size {
                    width: Dimension::Percent(1.0),
                    height: Dimension::Percent(1.0),
                },
                ..Style::DEFAULT
            },
            &[sidebar, main],
        )?;
        let mut fixed = ShellLayout;
        for width in [
            0.0, 1.0, 63.5, SIDEBAR_W, 279.9, 640.0, 940.25, 1280.0, 3840.0, 16384.0,
        ] {
            for height in [
                0.0, 1.0, 47.5, HEADER_H, 80.2, 360.0, 800.0, 2160.75, 8192.0,
            ] {
                let (sb_r, hdr_r, body_r) = fixed.compute(width, height);
                tree.compute_layout(
                    root,
                    Size {
                        width: AvailableSpace::Definite(width),
                        height: AvailableSpace::Definite(height),
                    },
                )?;
                let sb = tree.layout(sidebar)?;
                let mn = tree.layout(main)?;
                let hd = tree.layout(header)?;
                let bd = tree.layout(body)?;
                let as_tuple = |r: Rect| (r.x, r.y, r.w, r.h);
                assert_eq!(
                    as_tuple(sb_r),
                    (sb.location.x, sb.location.y, sb.size.width, sb.size.height),
                    "sidebar viewport {width} x {height}"
                );
                assert_eq!(
                    as_tuple(hdr_r),
                    (
                        mn.location.x + hd.location.x,
                        mn.location.y + hd.location.y,
                        hd.size.width,
                        hd.size.height,
                    ),
                    "header viewport {width} x {height}"
                );
                assert_eq!(
                    as_tuple(body_r),
                    (
                        mn.location.x + bd.location.x,
                        mn.location.y + bd.location.y,
                        bd.size.width,
                        bd.size.height,
                    ),
                    "body viewport {width} x {height}"
                );
            }
        }
        Ok(())
    }
}
