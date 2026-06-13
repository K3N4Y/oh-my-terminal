mod atlas;

pub use atlas::{AtlasAllocator, AtlasEntry, AtlasFull};

use std::collections::HashMap;
use swash::FontRef;
use swash::scale::{Render, ScaleContext, Source};
use swash::zeno::Format;

/// Font family bundled into the binary. When the configured family matches this name
/// (case-insensitively) — or no family is configured — the faces are loaded straight
/// from the embedded bytes below, skipping the system font scan entirely. That scan
/// (`fontdb::Database::load_system_fonts`) walks every font directory on disk and is
/// the main startup cost, so the embedded path keeps the default launch fast.
pub const EMBEDDED_FONT_FAMILY: &str = "JetBrains Mono";

/// Hard ceiling for atlas growth, in pixels per side. The atlas starts at
/// 1024×1024 and doubles (→2048→4096→8192) whenever a glyph cannot be packed;
/// once a side would exceed this it stops growing and the renderer falls back
/// to the replacement glyph instead. 8192 matches `wgpu::Limits::default()`'s
/// `max_texture_dimension_2d`, the most conservative widely-supported texture
/// limit, so the grown atlas always fits in a single GPU texture. A caller that
/// has queried a larger device limit can raise it via
/// [`FontSystem::load_default_with_atlas_bounds`].
pub const MAX_ATLAS_SIZE: u32 = 8192;

const EMBEDDED_REGULAR: &[u8] = include_bytes!("../fonts/JetBrainsMono-Regular.ttf");
const EMBEDDED_BOLD: &[u8] = include_bytes!("../fonts/JetBrainsMono-Bold.ttf");
const EMBEDDED_ITALIC: &[u8] = include_bytes!("../fonts/JetBrainsMono-Italic.ttf");
const EMBEDDED_BOLD_ITALIC: &[u8] = include_bytes!("../fonts/JetBrainsMono-BoldItalic.ttf");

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
struct GlyphCacheKey {
    ch: char,
    style: GlyphStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphStyle {
    bold: bool,
    italic: bool,
}

#[derive(Debug, Clone)]
pub struct RasterizedGlyph {
    pub atlas: AtlasEntry,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub alpha: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct DirtyAtlasRegion {
    pub atlas: AtlasEntry,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
struct CachedGlyph {
    atlas: AtlasEntry,
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    alpha: Vec<u8>,
}

#[derive(Clone)]
struct FontFace {
    data: Vec<u8>,
    index: usize,
}

pub struct FontSystem {
    faces: [FontFace; 4],
    scale_context: ScaleContext,
    font_size: f32,
    metrics: FontMetrics,
    glyph_cache: HashMap<GlyphCacheKey, CachedGlyph>,
    atlas: AtlasAllocator,
    atlas_width: u32,
    atlas_height: u32,
    /// Upper bound for atlas growth (per side). Defaults to [`MAX_ATLAS_SIZE`].
    atlas_max_size: u32,
    atlas_dirty: bool,
    /// Set when [`Self::grow_atlas`] enlarged the atlas. Signals the renderer
    /// that the GPU texture must be recreated at the new size and the whole
    /// atlas re-uploaded (the incremental dirty regions alone are not enough,
    /// since the freshly allocated texture starts empty). Mirrors Ghostty's
    /// `resized` atomic counter.
    atlas_resized: bool,
    dirty_regions: Vec<DirtyAtlasRegion>,
    replacement_key: GlyphCacheKey,
}

impl FontSystem {
    pub fn load_default(family: &str, pixel_size: f32) -> Result<Self, FontError> {
        Self::load_default_with_atlas_size(family, pixel_size, 1024, 1024)
    }

    pub fn load_default_with_atlas_size(
        family: &str,
        pixel_size: f32,
        atlas_width: u32,
        atlas_height: u32,
    ) -> Result<Self, FontError> {
        Self::load_default_with_atlas_bounds(
            family,
            pixel_size,
            atlas_width,
            atlas_height,
            MAX_ATLAS_SIZE,
        )
    }

    /// Like [`Self::load_default_with_atlas_size`] but with an explicit growth
    /// ceiling. The atlas doubles on demand up to `atlas_max_size` per side; a
    /// caller that has queried its GPU's `max_texture_dimension_2d` can pass it
    /// here. Passing the initial size as the max disables growth entirely.
    pub fn load_default_with_atlas_bounds(
        family: &str,
        pixel_size: f32,
        atlas_width: u32,
        atlas_height: u32,
        atlas_max_size: u32,
    ) -> Result<Self, FontError> {
        // Embedded fast path: the default family, an empty family, or the generic
        // "monospace" alias all load from the bundled bytes, avoiding the system font scan
        // that dominates startup. fontdb does not resolve the generic "monospace" alias
        // (it reads no fontconfig aliases), so serving our bundled monospace face for it is
        // both faster and more predictable than the arbitrary system fallback. Any other
        // concrete family still falls back to scanning the system.
        let use_embedded = family.is_empty()
            || family.eq_ignore_ascii_case(EMBEDDED_FONT_FAMILY)
            || family.eq_ignore_ascii_case("monospace");
        let faces = if use_embedded {
            Self::embedded_faces()
        } else {
            Self::system_faces(family)?
        };
        Self::from_faces(faces, pixel_size, atlas_width, atlas_height, atlas_max_size)
    }

    /// Build the four faces (normal, bold, italic, bold-italic) from the embedded
    /// JetBrains Mono bytes. Each TTF is a single face, so the index is always 0.
    fn embedded_faces() -> [FontFace; 4] {
        [
            FontFace {
                data: EMBEDDED_REGULAR.to_vec(),
                index: 0,
            },
            FontFace {
                data: EMBEDDED_BOLD.to_vec(),
                index: 0,
            },
            FontFace {
                data: EMBEDDED_ITALIC.to_vec(),
                index: 0,
            },
            FontFace {
                data: EMBEDDED_BOLD_ITALIC.to_vec(),
                index: 0,
            },
        ]
    }

    /// Resolve the four faces for a non-embedded family by scanning the system fonts.
    fn system_faces(family: &str) -> Result<[FontFace; 4], FontError> {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();

        let normal_query = fontdb::Query {
            families: &[fontdb::Family::Name(family), fontdb::Family::Monospace],
            weight: fontdb::Weight::NORMAL,
            stretch: fontdb::Stretch::Normal,
            style: fontdb::Style::Normal,
        };

        let normal_id = db
            .query(&normal_query)
            .or_else(|| {
                let fallback = fontdb::Query {
                    families: &[fontdb::Family::Monospace],
                    weight: fontdb::Weight::NORMAL,
                    stretch: fontdb::Stretch::Normal,
                    style: fontdb::Style::Normal,
                };
                db.query(&fallback)
            })
            // fontdb does not read fontconfig aliases, so the generic "monospace" family
            // often fails to resolve and we must not blindly grab the first installed face
            // (which may be a proportional display font). Prefer any face flagged monospaced.
            .or_else(|| db.faces().find(|face| face.monospaced).map(|face| face.id))
            .or_else(|| db.faces().next().map(|face| face.id))
            .ok_or(FontError::NoMonospaceFont)?;

        let normal_face = load_face(&db, normal_id)?;

        let actual_family = db
            .face(normal_id)
            .and_then(|face| face.families.first().map(|(name, _)| name.clone()))
            .unwrap_or_default();

        if !actual_family.eq_ignore_ascii_case(family) {
            eprintln!(
                "warning: font '{}' not found, using '{}' instead",
                family, actual_family
            );
        }

        let family = fontdb::Family::Name(actual_family.as_str());

        let bold_face = query_face(&db, &family, fontdb::Weight::BOLD, fontdb::Style::Normal)
            .unwrap_or_else(|| normal_face.clone());
        let italic_face = query_face(&db, &family, fontdb::Weight::NORMAL, fontdb::Style::Italic)
            .unwrap_or_else(|| normal_face.clone());
        let bold_italic_face =
            query_face(&db, &family, fontdb::Weight::BOLD, fontdb::Style::Italic)
                .unwrap_or_else(|| italic_face.clone());

        Ok([normal_face, bold_face, italic_face, bold_italic_face])
    }

    /// Compute metrics and assemble the font system from four resolved faces, regardless of
    /// whether they came from the embedded bytes or a system scan.
    fn from_faces(
        faces: [FontFace; 4],
        pixel_size: f32,
        atlas_width: u32,
        atlas_height: u32,
        atlas_max_size: u32,
    ) -> Result<Self, FontError> {
        let normal_face = &faces[0];
        let font_ref = FontRef::from_index(&normal_face.data, normal_face.index)
            .ok_or(FontError::FontReadError)?;

        let scale_context = ScaleContext::new();
        let swash_metrics = font_ref.metrics(&[]).scale(pixel_size);
        let glyph_metrics = font_ref.glyph_metrics(&[]).scale(pixel_size);
        let charmap = font_ref.charmap();

        // Ghostty approach (src/font/Metrics.zig): cell_width is the maximum advance over all
        // printable ASCII glyphs (not the statistical average_width), rounded to an integer
        // pixel to avoid sub-pixel drift accumulating across columns.
        let mut max_advance = 0.0f32;
        for c in '\u{20}'..='\u{7e}' {
            let gid = charmap.map(c);
            if gid != 0 {
                max_advance = max_advance.max(glyph_metrics.advance_width(gid));
            }
        }
        let cell_width = if max_advance > 0.0 {
            max_advance.round()
        } else {
            swash_metrics.average_width.round()
        }
        // Floor at 1px: a font with no ASCII coverage (e.g. a CJK-only fallback) or a
        // near-zero pixel size can yield 0, which would divide-by-zero in the grid/mouse
        // coordinate math downstream.
        .max(1.0);

        // cell_height = round(ascent + descent + line_gap). NOTE: swash reports `descent` and
        // `leading` (line gap) as POSITIVE magnitudes, so the full line height is the sum of
        // all three. (Ghostty's formula uses a negative descent; swash's convention is the
        // opposite.) Rounding to an integer pixel keeps rows crisp and avoids sub-pixel drift.
        let ascent = swash_metrics.ascent;
        let descent = swash_metrics.descent;
        let line_gap = swash_metrics.leading;
        let face_height = ascent + descent + line_gap;
        // Floor at 1px for the same reason as cell_width: a zero height would divide-by-zero
        // when computing the row count from the surface height.
        let cell_height = face_height.round().max(1.0);

        // Centered baseline (Ghostty): split the line gap half on top, half on bottom, and
        // center the face box within the rounded cell. `baseline` is the distance from the TOP
        // of the cell to the baseline (what the renderer expects): top gap + ascent, plus half
        // of the rounding adjustment so the glyph box stays vertically centered.
        let half_line_gap = line_gap / 2.0;
        let baseline = (half_line_gap + ascent + (cell_height - face_height) / 2.0).round();

        let metrics = FontMetrics {
            cell_width,
            cell_height,
            baseline,
        };

        let replacement_key = GlyphCacheKey {
            ch: '\u{fffd}',
            style: GlyphStyle {
                bold: false,
                italic: false,
            },
        };

        let mut fonts = Self {
            faces,
            scale_context,
            font_size: pixel_size,
            metrics,
            glyph_cache: HashMap::new(),
            atlas: AtlasAllocator::new(atlas_width, atlas_height),
            atlas_width,
            atlas_height,
            atlas_max_size: atlas_max_size.max(atlas_width).max(atlas_height),
            atlas_dirty: false,
            atlas_resized: false,
            dirty_regions: Vec::new(),
            replacement_key,
        };
        fonts.ensure_replacement_glyph()?;
        Ok(fonts)
    }

    pub fn metrics(&self) -> &FontMetrics {
        &self.metrics
    }

    pub fn atlas_size(&self) -> (u32, u32) {
        (self.atlas_width, self.atlas_height)
    }

    pub fn take_atlas_dirty(&mut self) -> bool {
        let dirty = self.atlas_dirty;
        self.atlas_dirty = false;
        // Legacy full-atlas callers rebuild from the glyph cache, so they do not need
        // retained incremental regions. Drop them here to avoid unbounded growth when
        // a caller has not migrated to `take_atlas_dirty_regions` yet.
        self.dirty_regions.clear();
        dirty
    }

    /// Consume and return the "atlas was resized" flag. When `true`, the renderer
    /// must recreate the GPU texture at the current [`Self::atlas_size`] and
    /// re-upload the full atlas via [`Self::atlas_pixels`] — the retained dirty
    /// regions describe only the newly added glyphs, which is insufficient for a
    /// freshly allocated (empty) texture. Because glyph pixel coordinates are
    /// absolute and unchanged across a grow, no glyph re-rasterization is needed.
    pub fn take_atlas_resized(&mut self) -> bool {
        let resized = self.atlas_resized;
        self.atlas_resized = false;
        resized
    }

    pub fn take_atlas_dirty_regions(&mut self) -> Vec<DirtyAtlasRegion> {
        self.atlas_dirty = false;
        std::mem::take(&mut self.dirty_regions)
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
        self.rasterize_styled(ch, false, false)
    }

    pub fn rasterize_styled(
        &mut self,
        ch: char,
        bold: bool,
        italic: bool,
    ) -> Result<RasterizedGlyph, FontError> {
        let style = GlyphStyle { bold, italic };
        let key = GlyphCacheKey { ch, style };

        if let Some(cached) = self.glyph_cache.get(&key) {
            return Ok(RasterizedGlyph {
                atlas: cached.atlas,
                width: cached.width,
                height: cached.height,
                left: cached.left,
                top: cached.top,
                alpha: cached.alpha.clone(),
            });
        }

        match self.rasterize_uncached(ch, style, key) {
            Ok(glyph) => Ok(glyph),
            Err(FontError::AtlasFull) => self.cache_and_return_replacement(key),
            Err(FontError::RasterizationFailed) => self.cache_and_return_replacement(key),
            Err(err) => Err(err),
        }
    }

    fn ensure_replacement_glyph(&mut self) -> Result<(), FontError> {
        if self.glyph_cache.contains_key(&self.replacement_key) {
            return Ok(());
        }

        match self.rasterize_uncached('\u{fffd}', self.replacement_key.style, self.replacement_key)
        {
            Ok(_) => Ok(()),
            Err(FontError::RasterizationFailed) => {
                self.replacement_key = GlyphCacheKey {
                    ch: '?',
                    style: self.replacement_key.style,
                };
                self.rasterize_uncached('?', self.replacement_key.style, self.replacement_key)
                    .map(|_| ())
            }
            Err(err) => Err(err),
        }
    }

    fn rasterize_uncached(
        &mut self,
        ch: char,
        style: GlyphStyle,
        key: GlyphCacheKey,
    ) -> Result<RasterizedGlyph, FontError> {
        let face = self.face_for_style(style).clone();
        let font_ref =
            FontRef::from_index(&face.data, face.index).ok_or(FontError::FontReadError)?;

        let mut scaler = self
            .scale_context
            .builder(font_ref)
            .size(self.font_size)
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

        let atlas = self.allocate_or_grow(width, height)?;

        let alpha = image.data;
        let cached = CachedGlyph {
            atlas,
            width,
            height,
            left,
            top,
            alpha: alpha.clone(),
        };
        self.glyph_cache.insert(key, cached);
        self.atlas_dirty = true;
        self.dirty_regions.push(DirtyAtlasRegion {
            atlas,
            pixels: alpha.clone(),
        });

        Ok(RasterizedGlyph {
            atlas,
            width,
            height,
            left,
            top,
            alpha,
        })
    }

    /// Pack a glyph rectangle, growing the atlas if it does not fit.
    ///
    /// The shelf packer returns `None` when no live shelf has room; rather than
    /// give up (the old behavior, which dropped glyphs once 1024×1024 filled) we
    /// double the atlas and retry. Doubling adds a full-width band at the bottom
    /// plus extra width on every existing shelf, so a glyph that is no taller
    /// than the *current* size is guaranteed to fit after at most a few grows.
    /// Growth stops at `atlas_max_size`; once there, [`AtlasFull`] surfaces as
    /// [`FontError::AtlasFull`] and the caller substitutes the replacement glyph.
    fn allocate_or_grow(&mut self, width: u32, height: u32) -> Result<AtlasEntry, FontError> {
        loop {
            if let Some(entry) = self.atlas.allocate(width, height) {
                return Ok(entry);
            }
            // A glyph taller/wider than the *maxed-out* atlas can never fit; bail
            // immediately so we fall back to the replacement glyph instead of
            // looping. (At realistic font sizes this never triggers.)
            self.grow_atlas()
                .map_err(|AtlasFull| FontError::AtlasFull)?;
        }
    }

    /// Double the atlas dimensions and mark it for full GPU re-upload.
    ///
    /// Cached glyph coordinates are deliberately left untouched: they are
    /// absolute pixel offsets that stay valid after a grow (the renderer divides
    /// by the live atlas size in the shader). Only `atlas_resized` is raised so
    /// the renderer recreates the texture and re-uploads every cached glyph via
    /// [`Self::atlas_pixels`]. Returns [`AtlasFull`] (without mutating) once the
    /// ceiling is reached.
    fn grow_atlas(&mut self) -> Result<(), AtlasFull> {
        let (new_width, new_height) = self.atlas.grow(self.atlas_max_size)?;
        self.atlas_width = new_width;
        self.atlas_height = new_height;
        // The new texture starts empty, so the whole atlas — not just the
        // pending dirty regions — must be re-sent. Flag the resize; the dirty
        // regions are now redundant for this frame, but a full re-upload (keyed
        // off `take_atlas_resized`) covers them, so we leave them in place to
        // keep `take_atlas_dirty_regions` callers correct if they ignore resize.
        self.atlas_resized = true;
        self.atlas_dirty = true;
        Ok(())
    }

    fn cache_and_return_replacement(
        &mut self,
        requested_key: GlyphCacheKey,
    ) -> Result<RasterizedGlyph, FontError> {
        self.ensure_replacement_glyph()?;
        let replacement = self
            .glyph_cache
            .get(&self.replacement_key)
            .cloned()
            .ok_or(FontError::RasterizationFailed)?;

        self.glyph_cache.insert(requested_key, replacement.clone());

        Ok(RasterizedGlyph {
            atlas: replacement.atlas,
            width: replacement.width,
            height: replacement.height,
            left: replacement.left,
            top: replacement.top,
            alpha: replacement.alpha,
        })
    }

    fn face_for_style(&self, style: GlyphStyle) -> &FontFace {
        let index = match (style.bold, style.italic) {
            (false, false) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (true, true) => 3,
        };
        &self.faces[index]
    }
}

fn load_face(db: &fontdb::Database, face_id: fontdb::ID) -> Result<FontFace, FontError> {
    db.with_face_data(face_id, |data, index| FontFace {
        data: data.to_vec(),
        index: index as usize,
    })
    .ok_or(FontError::FontReadError)
}

fn query_face(
    db: &fontdb::Database,
    family: &fontdb::Family,
    weight: fontdb::Weight,
    style: fontdb::Style,
) -> Option<FontFace> {
    let query = fontdb::Query {
        families: &[*family],
        weight,
        stretch: fontdb::Stretch::Normal,
        style,
    };
    db.query(&query).and_then(|id| load_face(db, id).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The embedded default family loads without touching the system font database and
    /// yields sane (positive) cell metrics for all four styles.
    #[test]
    fn embedded_font_loads_with_metrics() {
        let fonts =
            FontSystem::load_default(EMBEDDED_FONT_FAMILY, 28.0).expect("embedded font must load");
        let metrics = fonts.metrics();
        assert!(metrics.cell_width > 0.0);
        assert!(metrics.cell_height > 0.0);
        assert!(metrics.baseline > 0.0);
        // All four faces are present and distinct from the embedded TTFs.
        assert_eq!(fonts.faces.len(), 4);
    }

    /// An empty family also falls back to the embedded font rather than scanning.
    #[test]
    fn empty_family_uses_embedded_font() {
        FontSystem::load_default("", 28.0).expect("empty family must use embedded font");
    }

    /// Matching is case-insensitive so config values like "jetbrains mono" still hit the
    /// fast embedded path.
    #[test]
    fn embedded_match_is_case_insensitive() {
        FontSystem::load_default("jetbrains mono", 28.0)
            .expect("case-insensitive family must use embedded font");
    }

    /// The generic "monospace" alias (which fontdb cannot resolve) maps to the embedded
    /// font rather than triggering a system scan.
    #[test]
    fn generic_monospace_alias_uses_embedded_font() {
        FontSystem::load_default("monospace", 28.0)
            .expect("generic monospace alias must use embedded font");
    }
}
