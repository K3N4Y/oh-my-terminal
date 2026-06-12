//! A tab: one independent layout context (its own pane tree, panes, and focus).
//!
//! `App` holds a `Vec<Tab>` and an `active_tab` index. Each tab owns what used to be the
//! single app-wide layout state — the dwindle [`LayoutState`], the backing `Vec<Pane>`, and
//! the id of the focused pane within the tab — plus a `title` used as the tab-bar label.
//! Pane spawning and orchestration stay in `App`; this type is a thin data holder.

use crate::geometry::PaneRect;
use crate::layout::{LayoutState, PaneId};
use crate::pane::Pane;

/// Position of the first id equal to `target`. Pure helper behind [`Tab::active_index`] and
/// [`Tab::pane_by_id`]; takes just the ids so it can be unit-tested without a real `Pane`.
fn index_by_id(ids: impl IntoIterator<Item = PaneId>, target: PaneId) -> Option<usize> {
    ids.into_iter().position(|id| id == target)
}

/// Position of the first rect that contains the point. Pure helper behind
/// [`Tab::pane_index_at`]; takes just the rects so it can be unit-tested without a real `Pane`.
fn index_at(rects: impl IntoIterator<Item = PaneRect>, x: f64, y: f64) -> Option<usize> {
    rects.into_iter().position(|r| r.contains(x, y))
}

pub struct Tab {
    pub layout: LayoutState,
    pub panes: Vec<Pane>,
    /// Id of the focused pane within this tab (keyboard input goes here; it gets the
    /// highlight border).
    pub active: PaneId,
    /// Tab-bar label. Updated from `SetTitle` by later tasks.
    pub title: String,
}

impl Tab {
    /// Build a tab from its initial single pane, seeding the one-element panes vector.
    pub fn new(layout: LayoutState, pane: Pane, active: PaneId, title: String) -> Self {
        Self {
            layout,
            panes: vec![pane],
            active,
            title,
        }
    }

    /// Position of the focused pane in `panes`, if present.
    pub fn active_index(&self) -> Option<usize> {
        index_by_id(self.panes.iter().map(|p| p.id), self.active)
    }

    /// Index of the pane whose outer rectangle contains the physical position, if any.
    pub fn pane_index_at(&self, x: f64, y: f64) -> Option<usize> {
        index_at(self.panes.iter().map(|p| p.outer_rect), x, y)
    }

    /// Look up a pane in this tab by its stable id.
    pub fn pane_by_id(&self, id: PaneId) -> Option<&Pane> {
        index_by_id(self.panes.iter().map(|p| p.id), id).map(|i| &self.panes[i])
    }
}

#[cfg(test)]
mod tests {
    // `Pane::spawn` forks a PTY and starts an I/O runtime, so a real `Pane` cannot be
    // constructed without side effects in a unit test. The index logic lives in the pure
    // `index_by_id`/`index_at` helpers — the very functions `Tab::active_index`,
    // `Tab::pane_index_at`, and `Tab::pane_by_id` delegate to — so testing them here covers
    // the same production code without building a `Pane`.
    use super::{index_at, index_by_id};
    use crate::geometry::PaneRect;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> PaneRect {
        PaneRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn index_by_id_finds_first_match() {
        let ids = [7, 3, 7];
        assert_eq!(index_by_id(ids, 3), Some(1));
        assert_eq!(index_by_id(ids, 7), Some(0));
        assert_eq!(index_by_id(ids, 99), None);
    }

    #[test]
    fn index_at_hit_tests_rects() {
        // Two side-by-side rects; the boundary belongs to the right one (half-open rects).
        let rects = [rect(0, 0, 100, 100), rect(100, 0, 100, 100)];
        assert_eq!(index_at(rects, 50.0, 50.0), Some(0));
        assert_eq!(index_at(rects, 100.0, 50.0), Some(1));
        assert_eq!(index_at(rects, 150.0, 99.0), Some(1));
        assert_eq!(index_at(rects, 300.0, 50.0), None);
    }
}
