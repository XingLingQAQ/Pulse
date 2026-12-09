//! Fixed shell tree using Taffy's Flexbox solver and pixel rounding.

use taffy::{
    AvailableSpace, CoreStyle, Dimension, FlexDirection, FlexboxContainerStyle, FlexboxItemStyle,
    Layout, LayoutFlexboxContainer, LayoutInput, LayoutOutput, LayoutPartialTree, NodeId,
    RoundTree, Size, TraversePartialTree, TraverseTree, compute_flexbox_layout,
    compute_leaf_layout, compute_root_layout, round_layout,
};

use crate::painter::Rect;
use crate::{HEADER_H, SIDEBAR_W};

#[derive(Clone, Copy)]
pub(crate) enum ShellStyle {
    Root,
    Sidebar,
    Main,
    Header,
    Body,
}

const STYLES: [ShellStyle; 5] = [
    ShellStyle::Root,
    ShellStyle::Sidebar,
    ShellStyle::Main,
    ShellStyle::Header,
    ShellStyle::Body,
];

impl CoreStyle for ShellStyle {
    fn min_size(&self) -> Size<Dimension> {
        // Empty shell nodes have no intrinsic content minimum.
        Size {
            width: Dimension::Length(0.0),
            height: Dimension::Length(0.0),
        }
    }

    fn size(&self) -> Size<Dimension> {
        use Dimension::{Auto, Length, Percent};
        let (width, height) = match self {
            Self::Root => (Percent(1.0), Percent(1.0)),
            Self::Sidebar => (Length(SIDEBAR_W), Percent(1.0)),
            Self::Main => (Auto, Percent(1.0)),
            Self::Header => (Percent(1.0), Length(HEADER_H)),
            Self::Body => (Percent(1.0), Auto),
        };
        Size { width, height }
    }
}

impl FlexboxContainerStyle for ShellStyle {
    fn flex_direction(&self) -> FlexDirection {
        match self {
            Self::Main => FlexDirection::Column,
            _ => FlexDirection::Row,
        }
    }
}

impl FlexboxItemStyle for ShellStyle {
    fn flex_grow(&self) -> f32 {
        match self {
            Self::Main | Self::Body => 1.0,
            _ => 0.0,
        }
    }

    fn flex_shrink(&self) -> f32 {
        0.0
    }

    fn flex_basis(&self) -> Dimension {
        Dimension::Length(match self {
            Self::Sidebar => SIDEBAR_W,
            Self::Header => HEADER_H,
            _ => 0.0,
        })
    }
}

#[derive(Default)]
pub(crate) struct ShellLayout {
    unrounded: [Layout; 5],
    rounded: [Layout; 5],
}

impl ShellLayout {
    pub(crate) fn compute(&mut self, width: f32, height: f32) -> (Rect, Rect, Rect) {
        let root = NodeId::new(0);
        compute_root_layout(
            self,
            root,
            Size {
                width: AvailableSpace::Definite(width),
                height: AvailableSpace::Definite(height),
            },
        );
        round_layout(self, root);
        let [_, sidebar, main, header, body] = self.rounded;
        (
            Rect::new(
                sidebar.location.x,
                sidebar.location.y,
                sidebar.size.width,
                sidebar.size.height,
            ),
            Rect::new(
                main.location.x + header.location.x,
                main.location.y + header.location.y,
                header.size.width,
                header.size.height,
            ),
            Rect::new(
                main.location.x + body.location.x,
                main.location.y + body.location.y,
                body.size.width,
                body.size.height,
            ),
        )
    }

    fn children(node: NodeId) -> &'static [NodeId] {
        const ROOT: [NodeId; 2] = [NodeId::new(1), NodeId::new(2)];
        const MAIN: [NodeId; 2] = [NodeId::new(3), NodeId::new(4)];
        match usize::from(node) {
            0 => &ROOT,
            2 => &MAIN,
            _ => &[],
        }
    }
}

impl TraversePartialTree for ShellLayout {
    type ChildIter<'a> = std::iter::Copied<std::slice::Iter<'a, NodeId>>;

    fn child_ids(&self, node: NodeId) -> Self::ChildIter<'_> {
        Self::children(node).iter().copied()
    }

    fn child_count(&self, node: NodeId) -> usize {
        Self::children(node).len()
    }

    fn get_child_id(&self, node: NodeId, index: usize) -> NodeId {
        Self::children(node)[index]
    }
}

impl TraverseTree for ShellLayout {}

impl LayoutPartialTree for ShellLayout {
    type CoreContainerStyle<'a> = ShellStyle;

    fn get_core_container_style(&self, node: NodeId) -> ShellStyle {
        STYLES[usize::from(node)]
    }

    fn set_unrounded_layout(&mut self, node: NodeId, layout: &Layout) {
        self.unrounded[usize::from(node)] = *layout;
    }

    fn compute_child_layout(&mut self, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
        if Self::children(node).is_empty() {
            compute_leaf_layout(inputs, &STYLES[usize::from(node)], |_, _| Size::ZERO)
        } else {
            compute_flexbox_layout(self, node, inputs)
        }
    }
}

impl LayoutFlexboxContainer for ShellLayout {
    type FlexboxContainerStyle<'a> = ShellStyle;
    type FlexboxItemStyle<'a> = ShellStyle;

    fn get_flexbox_container_style(&self, node: NodeId) -> ShellStyle {
        STYLES[usize::from(node)]
    }

    fn get_flexbox_child_style(&self, node: NodeId) -> ShellStyle {
        STYLES[usize::from(node)]
    }
}

impl RoundTree for ShellLayout {
    fn get_unrounded_layout(&self, node: NodeId) -> &Layout {
        &self.unrounded[usize::from(node)]
    }

    fn set_final_layout(&mut self, node: NodeId, layout: &Layout) {
        self.rounded[usize::from(node)] = *layout;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use taffy::{Style, TaffyError, TaffyTree};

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
        let mut fixed = ShellLayout::default();
        for width in [
            0.0, 1.0, 63.5, SIDEBAR_W, 279.9, 640.0, 940.25, 1280.0, 3840.0, 16384.0,
        ] {
            for height in [
                0.0, 1.0, 47.5, HEADER_H, 80.2, 360.0, 800.0, 2160.75, 8192.0,
            ] {
                fixed.compute(width, height);
                tree.compute_layout(
                    root,
                    Size {
                        width: AvailableSpace::Definite(width),
                        height: AvailableSpace::Definite(height),
                    },
                )?;
                for (actual, node) in fixed
                    .rounded
                    .iter()
                    .zip([root, sidebar, main, header, body])
                {
                    assert_eq!(actual, tree.layout(node)?, "viewport {width} x {height}");
                }
            }
        }
        Ok(())
    }
}
