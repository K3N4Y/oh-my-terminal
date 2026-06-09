use terminal_font::{AtlasAllocator, FontSystem};

#[test]
fn resolves_a_monospace_face_and_positive_metrics() {
    let fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let metrics = fonts.metrics();
    assert!(metrics.cell_width > 0.0);
    assert!(metrics.cell_height > 0.0);
    assert!(metrics.baseline > 0.0);
}

#[test]
fn repeated_glyph_requests_reuse_the_same_atlas_entry() {
    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let first = fonts.rasterize('A').unwrap();
    let second = fonts.rasterize('A').unwrap();
    assert_eq!(first.atlas, second.atlas);
}

#[test]
fn atlas_allocator_never_overlaps_entries() {
    let mut atlas = AtlasAllocator::new(256, 256);
    let a = atlas.allocate(20, 30).unwrap();
    let b = atlas.allocate(20, 30).unwrap();
    assert!(!a.intersects(&b));
}

#[test]
fn atlas_allocator_reuses_previous_shelf_before_growing() {
    let mut atlas = AtlasAllocator::new(100, 60);

    let first = atlas.allocate(60, 20).unwrap();
    let second = atlas.allocate(100, 40).unwrap();
    let reused = atlas.allocate(30, 10).unwrap();

    assert_eq!(
        first,
        terminal_font::AtlasEntry {
            x: 0,
            y: 0,
            width: 60,
            height: 20,
        }
    );
    assert_eq!(
        second,
        terminal_font::AtlasEntry {
            x: 0,
            y: 20,
            width: 100,
            height: 40,
        }
    );
    assert_eq!(
        reused,
        terminal_font::AtlasEntry {
            x: 60,
            y: 0,
            width: 30,
            height: 10,
        }
    );
    assert!(!reused.intersects(&first));
    assert!(!reused.intersects(&second));
}

#[test]
fn uses_replacement_glyph_when_atlas_is_full() {
    let mut fonts = FontSystem::load_default_with_atlas_size("monospace", 14.0, 32, 32).unwrap();
    let fallback = fonts.rasterize('�').unwrap();

    // Fill remaining atlas space with unique glyphs. The exact exhaustion point is
    // font-dependent, so keep going until a new glyph maps to the fallback entry.
    let mut saw_fallback = false;
    for ch in '\u{20}'..='\u{2ff}' {
        if ch == '�' || ch.is_control() {
            continue;
        }
        let glyph = fonts.rasterize(ch).unwrap();
        if glyph.atlas == fallback.atlas {
            saw_fallback = true;
            let second = fonts.rasterize(ch).unwrap();
            assert_eq!(second.atlas, fallback.atlas);
            break;
        }
    }

    assert!(
        saw_fallback,
        "expected a glyph to use the replacement atlas entry after exhaustion"
    );
}

#[test]
fn dirty_regions_report_only_new_glyph_rectangles() {
    let mut fonts = FontSystem::load_default_with_atlas_size("monospace", 14.0, 128, 128).unwrap();
    let initial = fonts.take_atlas_dirty_regions();
    assert_eq!(initial.len(), 1, "fallback glyph should be uploaded once");

    let glyph = fonts.rasterize('A').unwrap();
    let dirty = fonts.take_atlas_dirty_regions();

    assert_eq!(dirty.len(), 1);
    assert_eq!(dirty[0].atlas, glyph.atlas);
    assert_eq!(
        dirty[0].pixels.len(),
        (glyph.atlas.width * glyph.atlas.height) as usize
    );
    assert!(fonts.take_atlas_dirty_regions().is_empty());
}
