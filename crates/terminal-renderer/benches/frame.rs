use criterion::{Criterion, criterion_group, criterion_main};
use terminal_core::Terminal;
use terminal_font::FontSystem;
use terminal_renderer::{FrameBuilder, palette::TerminalPalette};

fn full_frame(c: &mut Criterion) {
    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let mut builder = FrameBuilder::new(TerminalPalette::nord());
    let mut terminal = Terminal::new(40, 120);
    terminal.process(b"Hello, world!\n".repeat(100).as_slice());

    c.bench_function("full_frame_120x40", |b| {
        b.iter(|| builder.prepare_full(std::hint::black_box(&terminal), &mut fonts));
    });
}

fn dirty_frame(c: &mut Criterion) {
    let mut fonts = FontSystem::load_default("monospace", 14.0).unwrap();
    let mut builder = FrameBuilder::new(TerminalPalette::nord());
    let mut terminal = Terminal::new(40, 120);
    terminal.process(b"Hello, world!\n".repeat(100).as_slice());
    let _ = builder.prepare_full(&terminal, &mut fonts);
    terminal.grid_mut().clear_dirty();
    terminal.process(b"\x1b[2;1HModified row\n");

    c.bench_function("dirty_frame_one_row", |b| {
        b.iter(|| builder.prepare_dirty(std::hint::black_box(&terminal), &mut fonts));
    });
}

criterion_group!(benches, full_frame, dirty_frame);
criterion_main!(benches);
