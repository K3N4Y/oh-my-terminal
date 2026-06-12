//! A tab: one independent layout context (its own pane tree, panes, and focus).
//!
//! `App` holds a `Vec<Tab>` and an `active_tab` index. Each tab owns what used to be the
//! single app-wide layout state — the dwindle [`LayoutState`], the backing `Vec<Pane>`, and
//! the id of the focused pane within the tab — plus a `title` used as the tab-bar label.
//! Pane spawning and orchestration stay in `App`; this type is a thin data holder.

use crate::layout::{LayoutState, PaneId};
use crate::pane::Pane;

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
        self.panes.iter().position(|p| p.id == self.active)
    }

    /// Index of the pane whose outer rectangle contains the physical position, if any.
    pub fn pane_index_at(&self, x: f64, y: f64) -> Option<usize> {
        self.panes.iter().position(|p| p.outer_rect.contains(x, y))
    }

    /// Look up a pane in this tab by its stable id.
    pub fn pane_by_id(&self, id: PaneId) -> Option<&Pane> {
        self.panes.iter().find(|p| p.id == id)
    }
}

#[cfg(test)]
mod tests {
    use crate::geometry::PaneRect;

    // `Pane::spawn` forks a PTY and starts an I/O runtime, so a real `Pane` cannot be
    // constructed without side effects in a unit test. `active_index` and `pane_index_at`
    // are pure positional/geometry lookups over `panes`, so we verify the same logic here
    // against a minimal stand-in (id + outer_rect), mirroring `Tab`'s implementation. The
    // production methods are exercised end-to-end by the app.
    struct FakePane {
        id: u64,
        outer_rect: PaneRect,
    }

    fn active_index(panes: &[FakePane], active: u64) -> Option<usize> {
        panes.iter().position(|p| p.id == active)
    }

    fn pane_index_at(panes: &[FakePane], x: f64, y: f64) -> Option<usize> {
        panes.iter().position(|p| p.outer_rect.contains(x, y))
    }

    fn pane(id: u64, x: u32, y: u32, width: u32, height: u32) -> FakePane {
        FakePane {
            id,
            outer_rect: PaneRect {
                x,
                y,
                width,
                height,
            },
        }
    }

    #[test]
    fn active_index_finds_focused_pane() {
        let panes = vec![pane(7, 0, 0, 100, 100), pane(3, 100, 0, 100, 100)];
        assert_eq!(active_index(&panes, 3), Some(1));
        assert_eq!(active_index(&panes, 7), Some(0));
        assert_eq!(active_index(&panes, 99), None);
    }

    #[test]
    fn pane_index_at_hit_tests_outer_rect() {
        // Two side-by-side panes; the boundary belongs to the right pane (half-open rects).
        let panes = vec![pane(1, 0, 0, 100, 100), pane(2, 100, 0, 100, 100)];
        assert_eq!(pane_index_at(&panes, 50.0, 50.0), Some(0));
        assert_eq!(pane_index_at(&panes, 100.0, 50.0), Some(1));
        assert_eq!(pane_index_at(&panes, 150.0, 99.0), Some(1));
        assert_eq!(pane_index_at(&panes, 300.0, 50.0), None);
    }
}
