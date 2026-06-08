mod atlas;

pub use atlas::{AtlasAllocator, AtlasEntry};

use std::collections::HashMap;
use swash::FontRef;
use swash::scale::{Render, ScaleContext, Source};
use swash::zeno::Format;

#[derive(Debug, thiserror::Error)]
pub enum FontError {
    #[error("no monospace font found on the system")]
    NoMonospaceFont,
    #[error("failed to read font data")]
    FontReadError,
    #[error("failed to rasterize glyph")]
    RasterizationFailed,
    #[error("atlas is full")]
    AtlasFull,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontMetrics {
    pub cell_width: f32,
    pub cell_height: f32,
    pub baseline: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    ch: char,
    cache_key: u64,
}

#[derive(Debug, Clone)]
pub struct RasterizedGlyph {
    pub key: GlyphKey,
    pub atlas: AtlasEntry,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub alpha: Vec<u8>,
}

struct CachedGlyph {
    key: GlyphKey,
    atlas: AtlasEntry,
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    alpha: Vec<u8>,
}

pub struct FontSystem {
    font_data: Vec<u8>,
    font_index: usize,
    scale_context: ScaleContext,
    metrics: FontMetrics,
    glyph_cache: HashMap<char, CachedGlyph>,
    atlas: AtlasAllocator,
    next_cache_key: u64,
    atlas_dirty: bool,
}

impl FontSystem {
    pub fn load_default(pixel_size: f32) -> Result<Self, FontError> {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();

        let query = fontdb::Query {
            families: &[fontdb::Family::Monospace],
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        };

        let face_id = db
            .query(&query)
            .or_else(|| db.faces().next().map(|face| face.id))
            .ok_or(FontError::NoMonospaceFont)?;

        let (font_data, font_index) = db
            .with_face_data(face_id, |data, index| (data.to_vec(), index as usize))
            .ok_or(FontError::FontReadError)?;

        let font_ref =
            FontRef::from_index(&font_data, font_index).ok_or(FontError::FontReadError)?;

        let scale_context = ScaleContext::new();

        let swash_metrics = font_ref.metrics(&[]).scale(pixel_size);
        let cell_width = swash_metrics.average_width;
        let cell_height = swash_metrics.ascent - swash_metrics.descent + swash_metrics.leading;
        let baseline = swash_metrics.ascent;

        let metrics = FontMetrics {
            cell_width,
            cell_height,
            baseline,
        };

        Ok(Self {
            font_data,
            font_index,
            scale_context,
            metrics,
            glyph_cache: HashMap::new(),
            atlas: AtlasAllocator::new(1024, 1024),
            next_cache_key: 0,
            atlas_dirty: false,
        })
    }

    pub fn metrics(&self) -> &FontMetrics {
        &self.metrics
    }

    pub fn atlas_size(&self) -> (u32, u32) {
        (1024, 1024)
    }

    pub fn take_atlas_dirty(&mut self) -> bool {
        let dirty = self.atlas_dirty;
        self.atlas_dirty = false;
        dirty
    }

    pub fn atlas_pixels(&self) -> Vec<u8> {
        let (w, h) = self.atlas_size();
        let mut pixels = vec![0u8; (w * h) as usize];
        for glyph in self.glyph_cache.values() {
            let atlas = glyph.atlas;
            for row in 0..atlas.height {
                let src_offset = (row * atlas.width) as usize;
                let dst_offset = ((atlas.y + row) * w + atlas.x) as usize;
                let src_end = src_offset + atlas.width as usize;
                if src_end <= glyph.alpha.len() {
                    pixels[dst_offset..dst_offset + atlas.width as usize]
                        .copy_from_slice(&glyph.alpha[src_offset..src_end]);
                }
            }
        }
        pixels
    }

    pub fn rasterize(&mut self, ch: char) -> Result<RasterizedGlyph, FontError> {
        if let Some(cached) = self.glyph_cache.get(&ch) {
            return Ok(RasterizedGlyph {
                key: cached.key,
                atlas: cached.atlas,
                width: cached.width,
                height: cached.height,
                left: cached.left,
                top: cached.top,
                alpha: cached.alpha.clone(),
            });
        }

        let font_ref = FontRef::from_index(&self.font_data, self.font_index)
            .ok_or(FontError::FontReadError)?;

        let mut scaler = self
            .scale_context
            .builder(font_ref)
            .size(self.metrics.cell_height)
            .build();

        let glyph_id = font_ref.charmap().map(ch);
        if glyph_id == 0 {
            return Err(FontError::RasterizationFailed);
        }

        let image = Render::new(&[Source::Outline])
            .format(Format::Alpha)
            .render(&mut scaler, glyph_id)
            .ok_or(FontError::RasterizationFailed)?;

        let width = image.placement.width;
        let height = image.placement.height;
        let left = image.placement.left;
        let top = image.placement.top;

        let atlas = self
            .atlas
            .allocate(width, height)
            .ok_or(FontError::AtlasFull)?;

        let cache_key = self.next_cache_key;
        self.next_cache_key += 1;

        let key = GlyphKey { ch, cache_key };

        let alpha = image.data;

        let cached = CachedGlyph {
            key,
            atlas,
            width,
            height,
            left,
            top,
            alpha: alpha.clone(),
        };

        self.glyph_cache.insert(ch, cached);
        self.atlas_dirty = true;

        Ok(RasterizedGlyph {
            key,
            atlas,
            width,
            height,
            left,
            top,
            alpha,
        })
    }
}
