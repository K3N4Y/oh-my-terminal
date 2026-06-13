use terminal_font::{AtlasAllocator, AtlasEntry, FontSystem};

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
fn grow_doubles_size_and_keeps_existing_coords_then_allocates() {
    // Start small enough that the next allocation cannot fit, forcing a grow.
    let mut atlas = AtlasAllocator::new(64, 64);

    // Fill the atlas: one full-width shelf (cursor at the right edge) plus a
    // second tall block that consumes the remaining height. After this, neither
    // a new row (would overflow height) nor the existing shelves (no width left)
    // can take another 40-wide glyph.
    let a = atlas.allocate(40, 32).unwrap();
    let b = atlas.allocate(64, 32).unwrap();
    assert_eq!(
        a,
        AtlasEntry {
            x: 0,
            y: 0,
            width: 40,
            height: 32
        }
    );
    assert_eq!(
        b,
        AtlasEntry {
            x: 0,
            y: 32,
            width: 64,
            height: 32
        }
    );
    assert!(
        atlas.allocate(40, 32).is_none(),
        "atlas should be full before growing"
    );

    // Growth doubles both dimensions...
    let (w, h) = atlas.grow(4096).expect("grow under the cap succeeds");
    assert_eq!((w, h), (128, 128));
    assert_eq!((atlas.width(), atlas.height()), (128, 128));

    // ...and the previously returned coordinates are byte-for-byte identical:
    // the renderer's cached pixel coords must survive a grow untouched.
    assert_eq!(
        a,
        AtlasEntry {
            x: 0,
            y: 0,
            width: 40,
            height: 32
        }
    );
    assert_eq!(
        b,
        AtlasEntry {
            x: 0,
            y: 32,
            width: 64,
            height: 32
        }
    );

    // A fresh allocation that did not fit before now succeeds in the new space.
    let c = atlas.allocate(40, 32).unwrap();
    assert!(!c.intersects(&a));
    assert!(!c.intersects(&b));
}

#[test]
fn grow_is_capped_at_max_size() {
    let mut atlas = AtlasAllocator::new(2048, 2048);
    // 2048 -> 4096 is allowed (== cap), 4096 -> 8192 exceeds it.
    assert_eq!(atlas.grow(4096), Ok((4096, 4096)));
    assert_eq!(atlas.grow(4096), Err(terminal_font::AtlasFull));
    // A rejected grow must not mutate the dimensions.
    assert_eq!((atlas.width(), atlas.height()), (4096, 4096));
}

#[test]
fn uses_replacement_glyph_when_atlas_is_full() {
    // Pin the max size to the initial size so the atlas cannot grow: this test
    // exercises the terminal "truly full" fallback, which now only triggers once
    // growth has hit its ceiling. (The growable path is covered separately by
    // `rasterizing_many_glyphs_grows_the_atlas_keeping_coords`.)
    let mut fonts =
        FontSystem::load_default_with_atlas_bounds("monospace", 14.0, 32, 32, 32).unwrap();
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
fn rasterizing_many_glyphs_grows_the_atlas_keeping_coords() {
    // Tiny initial atlas, generous ceiling: rasterizing a spread of glyphs must
    // grow the atlas instead of falling back to the replacement glyph.
    let mut fonts =
        FontSystem::load_default_with_atlas_bounds("monospace", 14.0, 64, 64, 4096).unwrap();
    let (w0, h0) = fonts.atlas_size();
    // Constructing the system rasterizes the replacement glyph, which may itself
    // have grown the atlas; clear the flag so we measure growth from here on.
    let _ = fonts.take_atlas_resized();

    // Cache a few glyphs and remember their pixel coordinates.
    let mut coords = Vec::new();
    for ch in ['A', 'B', 'C', 'g', 'W', '@'] {
        let g = fonts.rasterize(ch).unwrap();
        coords.push((ch, g.atlas));
    }

    // Force growth: keep rasterizing distinct glyphs until the atlas reports a
    // resize. A 64×64 atlas holds only a handful of ~8×14 glyphs, so this is quick.
    let mut grew = false;
    for ch in '\u{20}'..='\u{4ff}' {
        if ch.is_control() {
            continue;
        }
        // None of these must fall back to the replacement: growth keeps them real.
        let _ = fonts.rasterize(ch).unwrap();
        if fonts.take_atlas_resized() {
            grew = true;
            break;
        }
    }
    assert!(grew, "rasterizing many glyphs should have grown the atlas");

    // The atlas doubled at least once.
    let (w1, h1) = fonts.atlas_size();
    assert!(
        w1 >= w0 * 2 && h1 >= h0 * 2,
        "atlas should have at least doubled: {w0}x{h0} -> {w1}x{h1}"
    );
    assert_eq!(w1, h1, "atlas stays square");

    // The earlier glyphs keep byte-for-byte identical coordinates after growth —
    // this is the property that lets the renderer avoid any cache invalidation.
    for (ch, before) in coords {
        let after = fonts.rasterize(ch).unwrap();
        assert_eq!(
            after.atlas, before,
            "glyph {ch:?} moved across a grow (before={before:?}, after={:?})",
            after.atlas
        );
    }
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
