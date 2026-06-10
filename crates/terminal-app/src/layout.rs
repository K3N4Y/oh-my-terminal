//! Hyprland-style "dwindle" split layout.
//!
//! Panes are organized in a binary tree. Splitting the active pane replaces its leaf with
//! a `Split` node whose first child is the existing pane and whose second child is the new
//! pane — so new panes open to the right (when the active pane is wider than tall) or below
//! (when it is taller than wide). As panes get narrower the split axis flips automatically,
//! producing the clockwise-spiral dwindle arrangement. Leaves carry a stable [`PaneId`] so
//! the owning `Vec<Pane>` can be reordered/compacted without invalidating the tree.

use crate::geometry::PaneRect;

/// Stable identifier for a pane, independent of its index in the panes vector.
pub type PaneId = u64;

/// Maximum number of simultaneous panes.
pub const MAX_PANES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDir {
    /// Children sit side by side; the split divides the available width.
    Vertical,
    /// Children are stacked; the split divides the available height.
    Horizontal,
}

enum Node {
    Leaf(PaneId),
    Split {
        dir: SplitDir,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

pub struct LayoutState {
    root: Node,
    count: usize,
}

impl LayoutState {
    pub fn new(first: PaneId) -> Self {
        Self {
            root: Node::Leaf(first),
            count: 1,
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// Always false: a layout always contains at least one pane. Present to satisfy the
    /// `len_without_is_empty` lint and document the invariant.
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn is_full(&self) -> bool {
        self.count >= MAX_PANES
    }

    /// Pane ids in a stable in-order traversal (used for focus cycling).
    pub fn ordered_ids(&self) -> Vec<PaneId> {
        let mut out = Vec::with_capacity(self.count);
        collect_ids(&self.root, &mut out);
        out
    }

    /// Compute the pixel rectangle for every pane within `area`, leaving `gap` pixels
    /// between siblings.
    pub fn compute_rects(&self, area: PaneRect, gap: u32) -> Vec<(PaneId, PaneRect)> {
        let mut out = Vec::with_capacity(self.count);
        rects_of(&self.root, area, gap, &mut out);
        out
    }

    /// Split the `target` leaf, inserting `new_id` as the clockwise (right/bottom) child.
    /// The split axis is chosen from the target pane's current aspect ratio so wide panes
    /// split horizontally (left|right) and tall panes split vertically (top/bottom).
    /// Returns `false` if the target was not found or the layout is already full.
    pub fn split(
        &mut self,
        target: PaneId,
        new_id: PaneId,
        area: PaneRect,
        gap: u32,
    ) -> bool {
        if self.is_full() {
            return false;
        }
        let dir = match self
            .compute_rects(area, gap)
            .into_iter()
            .find(|(id, _)| *id == target)
        {
            Some((_, rect)) if rect.height > rect.width => SplitDir::Horizontal,
            Some(_) => SplitDir::Vertical,
            None => return false,
        };
        if split_node(&mut self.root, target, new_id, dir) {
            self.count += 1;
            true
        } else {
            false
        }
    }

    /// Remove a pane's leaf, collapsing its parent split into the sibling subtree.
    /// Returns `false` if the pane was the root (last) leaf or was not found — callers
    /// should treat the last-pane case as "quit the application".
    pub fn remove(&mut self, target: PaneId) -> bool {
        if matches!(&self.root, Node::Leaf(id) if *id == target) {
            return false;
        }
        if remove_node(&mut self.root, target) {
            self.count -= 1;
            true
        } else {
            false
        }
    }
}

fn collect_ids(node: &Node, out: &mut Vec<PaneId>) {
    match node {
        Node::Leaf(id) => out.push(*id),
        Node::Split { a, b, .. } => {
            collect_ids(a, out);
            collect_ids(b, out);
        }
    }
}

fn rects_of(node: &Node, area: PaneRect, gap: u32, out: &mut Vec<(PaneId, PaneRect)>) {
    match node {
        Node::Leaf(id) => out.push((*id, area)),
        Node::Split { dir, ratio, a, b } => match dir {
            SplitDir::Vertical => {
                let avail = area.width.saturating_sub(gap);
                let left = (avail as f32 * ratio).round() as u32;
                let right = avail - left.min(avail);
                let a_rect = PaneRect {
                    x: area.x,
                    y: area.y,
                    width: left,
                    height: area.height,
                };
                let b_rect = PaneRect {
                    x: area.x + left + gap,
                    y: area.y,
                    width: right,
                    height: area.height,
                };
                rects_of(a, a_rect, gap, out);
                rects_of(b, b_rect, gap, out);
            }
            SplitDir::Horizontal => {
                let avail = area.height.saturating_sub(gap);
                let top = (avail as f32 * ratio).round() as u32;
                let bottom = avail - top.min(avail);
                let a_rect = PaneRect {
                    x: area.x,
                    y: area.y,
                    width: area.width,
                    height: top,
                };
                let b_rect = PaneRect {
                    x: area.x,
                    y: area.y + top + gap,
                    width: area.width,
                    height: bottom,
                };
                rects_of(a, a_rect, gap, out);
                rects_of(b, b_rect, gap, out);
            }
        },
    }
}

fn split_node(node: &mut Node, target: PaneId, new_id: PaneId, dir: SplitDir) -> bool {
    match node {
        Node::Leaf(id) if *id == target => {
            *node = Node::Split {
                dir,
                ratio: 0.5,
                a: Box::new(Node::Leaf(target)),
                b: Box::new(Node::Leaf(new_id)),
            };
            true
        }
        Node::Leaf(_) => false,
        Node::Split { a, b, .. } => {
            split_node(a, target, new_id, dir) || split_node(b, target, new_id, dir)
        }
    }
}

fn remove_node(node: &mut Node, target: PaneId) -> bool {
    let Node::Split { a, b, .. } = node else {
        return false;
    };

    if matches!(a.as_ref(), Node::Leaf(id) if *id == target) {
        let sibling = std::mem::replace(b.as_mut(), Node::Leaf(0));
        *node = sibling;
        return true;
    }
    if matches!(b.as_ref(), Node::Leaf(id) if *id == target) {
        let sibling = std::mem::replace(a.as_mut(), Node::Leaf(0));
        *node = sibling;
        return true;
    }
    remove_node(a, target) || remove_node(b, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: PaneRect = PaneRect {
        x: 0,
        y: 0,
        width: 800,
        height: 600,
    };

    #[test]
    fn single_pane_fills_area() {
        let layout = LayoutState::new(1);
        let rects = layout.compute_rects(AREA, 4);
        assert_eq!(rects, vec![(1, AREA)]);
        assert_eq!(layout.len(), 1);
    }

    #[test]
    fn first_split_is_side_by_side_for_wide_area() {
        let mut layout = LayoutState::new(1);
        assert!(layout.split(1, 2, AREA, 4));
        let rects = layout.compute_rects(AREA, 4);
        assert_eq!(rects.len(), 2);
        // New pane (2) takes the right half.
        let r1 = rects.iter().find(|(id, _)| *id == 1).unwrap().1;
        let r2 = rects.iter().find(|(id, _)| *id == 2).unwrap().1;
        assert!(r2.x > r1.x);
        assert_eq!(r1.y, r2.y);
    }

    #[test]
    fn second_split_flips_axis() {
        let mut layout = LayoutState::new(1);
        layout.split(1, 2, AREA, 4); // 1|2, pane 2 now tall (right half is taller than wide)
        layout.split(2, 3, AREA, 4); // splitting the tall pane 2 stacks 2 over 3
        let rects = layout.compute_rects(AREA, 4);
        let r2 = rects.iter().find(|(id, _)| *id == 2).unwrap().1;
        let r3 = rects.iter().find(|(id, _)| *id == 3).unwrap().1;
        assert_eq!(r2.x, r3.x);
        assert!(r3.y > r2.y);
    }

    #[test]
    fn max_eight_panes() {
        let mut layout = LayoutState::new(1);
        let mut next = 2;
        while !layout.is_full() {
            assert!(layout.split(1, next, AREA, 4));
            next += 1;
        }
        assert_eq!(layout.len(), MAX_PANES);
        assert!(!layout.split(1, 99, AREA, 4));
    }

    #[test]
    fn remove_collapses_into_sibling() {
        let mut layout = LayoutState::new(1);
        layout.split(1, 2, AREA, 4);
        assert!(layout.remove(2));
        assert_eq!(layout.len(), 1);
        assert_eq!(layout.compute_rects(AREA, 4), vec![(1, AREA)]);
        // Removing the last pane is rejected (caller quits instead).
        assert!(!layout.remove(1));
    }
}
