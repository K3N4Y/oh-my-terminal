#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasEntry {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl AtlasEntry {
    pub fn intersects(&self, other: &Self) -> bool {
        self.x < other.x + other.width
            && self.x + self.width > other.x
            && self.y < other.y + other.height
            && self.y + self.height > other.y
    }
}

struct Shelf {
    y: u32,
    height: u32,
    cursor_x: u32,
}

/// Returned by [`AtlasAllocator::grow`] when the atlas has already reached its
/// maximum dimensions and cannot be enlarged further. Callers fall back to the
/// replacement glyph rather than dropping content silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtlasFull;

pub struct AtlasAllocator {
    width: u32,
    height: u32,
    shelves: Vec<Shelf>,
}

impl AtlasAllocator {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            shelves: Vec::new(),
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Double both dimensions of the atlas in place.
    ///
    /// This is the heart of the *growable* atlas. The shelf cursors and every
    /// previously returned [`AtlasEntry`] keep their exact `(x, y)` pixel
    /// coordinates: doubling the bounds never moves an existing allocation, it
    /// only opens space below and to the right. That stability is what lets the
    /// glyph cache stay valid across a grow without re-rasterizing — the
    /// renderer stores absolute pixel coordinates and divides by the (now
    /// larger) atlas size in the shader, so only that uniform changes.
    ///
    /// The expanded region is exposed to the best-fit search as a single new
    /// full-width shelf spanning the freshly added bottom band (old_height ..
    /// new_height). The columns to the *right* of existing shelves are picked up
    /// for free because [`Self::allocate`]'s best-fit check is bounded by the
    /// live `self.width`, which now reflects the larger size.
    ///
    /// Returns [`AtlasFull`] without mutating anything once `max_size` is
    /// reached, so the caller can fall back to the replacement glyph instead of
    /// growing without bound (and exhausting GPU texture limits).
    pub fn grow(&mut self, max_size: u32) -> Result<(u32, u32), AtlasFull> {
        let new_width = self.width.saturating_mul(2);
        let new_height = self.height.saturating_mul(2);
        if new_width > max_size || new_height > max_size {
            return Err(AtlasFull);
        }

        let old_height = self.height;
        self.width = new_width;
        self.height = new_height;

        // A full-width shelf covering the newly added bottom band. Existing
        // shelves already sit at `y < old_height`; this one makes the new rows
        // immediately allocatable. (Re-growing later simply stacks another such
        // shelf below it, matching Ghostty's `{x: old_size, y: ...}` node.)
        self.shelves.push(Shelf {
            y: old_height,
            height: new_height - old_height,
            cursor_x: 0,
        });

        Ok((new_width, new_height))
    }

    pub fn allocate(&mut self, width: u32, height: u32) -> Option<AtlasEntry> {
        if width == 0 || height == 0 || width > self.width || height > self.height {
            return None;
        }

        if let Some(index) = self.best_fit_shelf(width, height) {
            let shelf = &mut self.shelves[index];
            let entry = AtlasEntry {
                x: shelf.cursor_x,
                y: shelf.y,
                width,
                height,
            };
            shelf.cursor_x += width;
            return Some(entry);
        }

        let new_shelf_y = self.shelves.last().map(|s| s.y + s.height).unwrap_or(0);

        if new_shelf_y + height > self.height {
            return None;
        }

        let new_shelf = Shelf {
            y: new_shelf_y,
            height,
            cursor_x: width,
        };

        let entry = AtlasEntry {
            x: 0,
            y: new_shelf_y,
            width,
            height,
        };

        self.shelves.push(new_shelf);
        Some(entry)
    }

    fn best_fit_shelf(&self, width: u32, height: u32) -> Option<usize> {
        self.shelves
            .iter()
            .enumerate()
            .filter(|(_, shelf)| {
                shelf.height >= height && shelf.cursor_x <= self.width.saturating_sub(width)
            })
            .min_by_key(|(_, shelf)| (shelf.height - height, self.width - shelf.cursor_x - width))
            .map(|(index, _)| index)
    }
}
