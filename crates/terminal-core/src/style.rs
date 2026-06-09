use crate::cell::{Attributes, Color};
use std::hash::{Hash, Hasher};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Style {
    pub foreground: Color,
    pub background: Color,
    pub attributes: Attributes,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            foreground: Color::Default,
            background: Color::Default,
            attributes: Attributes::empty(),
        }
    }
}

impl Hash for Style {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_color(&self.foreground, state);
        hash_color(&self.background, state);
        self.attributes.bits().hash(state);
    }
}

fn hash_color<H: Hasher>(color: &Color, state: &mut H) {
    match color {
        Color::Default => 0u8.hash(state),
        Color::Indexed(i) => {
            1u8.hash(state);
            i.hash(state);
        }
        Color::Rgb(r, g, b) => {
            2u8.hash(state);
            r.hash(state);
            g.hash(state);
            b.hash(state);
        }
    }
}

struct StyleEntry {
    style: Style,
    ref_count: u16,
    bucket: usize,
    psl: u8,
}

pub struct StyleTable {
    entries: Vec<StyleEntry>,
    table: Vec<u16>,
    mask: usize,
    free_ids: Vec<u16>,
    dead_count: usize,
}

const TOMBSTONE: u16 = u16::MAX;

const DEFAULT_STYLE: Style = Style {
    foreground: Color::Default,
    background: Color::Default,
    attributes: Attributes::empty(),
};

impl StyleTable {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(16).next_power_of_two();
        StyleTable {
            entries: vec![StyleEntry {
                style: DEFAULT_STYLE.clone(),
                ref_count: 0,
                bucket: 0,
                psl: 0,
            }],
            table: vec![0; cap],
            mask: cap - 1,
            free_ids: Vec::new(),
            dead_count: 0,
        }
    }

    pub fn default_id(&self) -> u16 {
        0
    }

    pub fn lookup_or_insert(&mut self, style: Style) -> u16 {
        let hash = self.hash_style(&style);
        if let Some(id) = self.find(hash, &style) {
            self.entries[id as usize].ref_count += 1;
            return id;
        }
        self.insert(hash, style)
    }

    pub fn use_(&mut self, id: u16) {
        if id == 0 {
            return;
        }
        self.entries[id as usize].ref_count += 1;
    }

    pub fn release(&mut self, id: u16) {
        if id == 0 {
            return;
        }
        let entry = &mut self.entries[id as usize];
        entry.ref_count = entry.ref_count.saturating_sub(1);
        if entry.ref_count == 0 {
            self.table[entry.bucket] = TOMBSTONE;
            self.dead_count += 1;
            self.free_ids.push(id);
        }
    }

    pub fn get(&self, id: u16) -> &Style {
        if id == 0 || id as usize >= self.entries.len() {
            return &DEFAULT_STYLE;
        }
        &self.entries[id as usize].style
    }

    fn hash_style(&self, style: &Style) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        style.hash(&mut hasher);
        hasher.finish()
    }

    fn find(&self, hash: u64, style: &Style) -> Option<u16> {
        let mut bucket = hash as usize & self.mask;
        let mut psl: u8 = 0;
        loop {
            let id = self.table[bucket];
            if id == 0 {
                return None;
            }
            if id == TOMBSTONE {
                bucket = (bucket + 1) & self.mask;
                psl += 1;
                continue;
            }
            let entry = &self.entries[id as usize];
            if entry.style == *style {
                return Some(id);
            }
            if psl > entry.psl {
                return None;
            }
            bucket = (bucket + 1) & self.mask;
            psl += 1;
            if psl as usize > self.mask {
                return None;
            }
        }
    }

    fn insert(&mut self, hash: u64, style: Style) -> u16 {
        let id = self.allocate_id();
        if id as usize >= self.entries.len() {
            self.entries.push(StyleEntry {
                style: style.clone(),
                ref_count: 1,
                bucket: 0,
                psl: 0,
            });
        } else {
            self.entries[id as usize] = StyleEntry {
                style: style.clone(),
                ref_count: 1,
                bucket: 0,
                psl: 0,
            };
            self.dead_count -= 1;
        }

        let mut bucket = hash as usize & self.mask;
        let mut current_id = id;
        let mut current_psl: u8 = 0;

        loop {
            let occupant = self.table[bucket];
            if occupant == 0 || occupant == TOMBSTONE {
                self.table[bucket] = current_id;
                self.entries[current_id as usize].bucket = bucket;
                self.entries[current_id as usize].psl = current_psl;
                break;
            }

            let occ_psl = self.entries[occupant as usize].psl;
            if current_psl > occ_psl {
                self.table[bucket] = current_id;
                self.entries[current_id as usize].bucket = bucket;
                self.entries[current_id as usize].psl = current_psl;

                current_id = occupant;
                current_psl = occ_psl;
            }

            bucket = (bucket + 1) & self.mask;
            current_psl += 1;

            if current_psl as usize > self.mask {
                let original_style = style.clone();
                self.grow();
                let new_hash = self.hash_style(&original_style);
                if let Some(found_id) = self.find(new_hash, &original_style) {
                    return found_id;
                }
                return self.insert(new_hash, original_style);
            }
        }

        id
    }

    fn allocate_id(&mut self) -> u16 {
        if let Some(id) = self.free_ids.pop() {
            return id;
        }
        self.entries.len() as u16
    }

    fn grow(&mut self) {
        let new_cap = (self.table.len() * 2).max(16);
        self.mask = new_cap - 1;
        self.table = vec![0; new_cap];
        self.free_ids.clear();

        for id in 1..self.entries.len() {
            if self.entries[id].ref_count == 0 {
                self.free_ids.push(id as u16);
            }
        }
        self.dead_count = self.free_ids.len();

        for id in 1..self.entries.len() {
            if self.entries[id].ref_count == 0 {
                continue;
            }
            let hash = self.hash_style(&self.entries[id].style);
            let mut bucket = hash as usize & self.mask;
            let mut psl: u8 = 0;
            loop {
                if self.table[bucket] == 0 {
                    self.table[bucket] = id as u16;
                    self.entries[id].bucket = bucket;
                    self.entries[id].psl = psl;
                    break;
                }
                bucket = (bucket + 1) & self.mask;
                psl += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_id_is_zero() {
        let table = StyleTable::new(16);
        assert_eq!(table.default_id(), 0);
    }

    #[test]
    fn get_default_returns_empty_style() {
        let table = StyleTable::new(16);
        let s = table.get(0);
        assert_eq!(s.foreground, Color::Default);
        assert_eq!(s.background, Color::Default);
        assert_eq!(s.attributes, Attributes::empty());
    }

    #[test]
    fn lookup_or_insert_returns_same_id_for_same_style() {
        let mut table = StyleTable::new(16);
        let s1 = Style {
            foreground: Color::Indexed(1),
            background: Color::Default,
            attributes: Attributes::BOLD,
        };
        let id1 = table.lookup_or_insert(s1.clone());
        let id2 = table.lookup_or_insert(s1.clone());
        assert_eq!(id1, id2);
        assert!(id1 != 0);
    }

    #[test]
    fn different_styles_get_different_ids() {
        let mut table = StyleTable::new(16);
        let sa = Style {
            foreground: Color::Indexed(1),
            background: Color::Default,
            attributes: Attributes::empty(),
        };
        let sb = Style {
            foreground: Color::Indexed(2),
            background: Color::Default,
            attributes: Attributes::empty(),
        };
        let id_a = table.lookup_or_insert(sa);
        let id_b = table.lookup_or_insert(sb);
        assert_ne!(id_a, id_b);
    }

    #[test]
    fn release_to_zero_frees_and_reuses_id() {
        let mut table = StyleTable::new(16);
        let style = Style {
            foreground: Color::Indexed(10),
            background: Color::Rgb(1, 2, 3),
            attributes: Attributes::ITALIC,
        };
        let id = table.lookup_or_insert(style.clone());
        table.release(id);

        let id2 = table.lookup_or_insert(style.clone());
        assert_eq!(id, id2);
    }

    #[test]
    fn use_and_release_modify_ref_count() {
        let mut table = StyleTable::new(16);
        let style = Style::default();
        let id = table.lookup_or_insert(style);
        table.use_(id);
        table.release(id);
        table.release(id);
        let id2 = table.lookup_or_insert(Style::default());
        assert_eq!(id, id2);
    }

    #[test]
    fn grow_rehashes_correctly() {
        let mut table = StyleTable::new(2);
        let mut ids = Vec::new();
        for i in 0..50 {
            let style = Style {
                foreground: Color::Indexed(i as u8),
                background: Color::Default,
                attributes: Attributes::empty(),
            };
            let id = table.lookup_or_insert(style);
            ids.push(id);
            assert!(id != 0);
        }
        for i in 0..50 {
            let s = table.get(ids[i]);
            assert_eq!(s.foreground, Color::Indexed(i as u8));
        }
    }

    #[test]
    fn use_and_release_on_zero_are_noops() {
        let mut table = StyleTable::new(16);
        table.use_(0);
        table.release(0);
    }
}
