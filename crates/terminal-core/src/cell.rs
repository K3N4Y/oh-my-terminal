#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Color {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct Attributes: u8 {
        const BOLD = 1 << 0;
        const ITALIC = 1 << 1;
        const UNDERLINE = 1 << 2;
        const INVERSE = 1 << 3;
        const DIM = 1 << 4;
        const STRIKETHROUGH = 1 << 5;
        const OVERLINE = 1 << 6;
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct CellFlags: u8 {
        const WIDE = 1 << 0;
        const WIDE_SPACER_HEAD = 1 << 1;
        const WIDE_SPACER_TAIL = 1 << 2;
        /// The cell holds a multi-codepoint grapheme cluster. The base (or NFC-composed)
        /// codepoint stays in [`Cell::character`]; the continuation codepoints live in the
        /// owning row's grapheme sidecar (`Row::graphemes`), keyed by this cell's column.
        const HAS_GRAPHEME = 1 << 3;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub character: char,
    pub style_id: u16,
    pub flags: CellFlags,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            character: ' ',
            style_id: 0,
            flags: CellFlags::empty(),
        }
    }
}
