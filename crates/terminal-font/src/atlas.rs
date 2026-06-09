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
