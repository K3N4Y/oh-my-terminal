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
