use criterion::{criterion_group, criterion_main, Criterion};
use terminal_core::Terminal;

fn parser_throughput(c: &mut Criterion) {
    let fixture = include_bytes!("../tests/fixtures/mixed-output.ansi");
    c.bench_function("mixed_output", |b| {
        b.iter(|| {
            let mut terminal = Terminal::new(40, 120);
            terminal.process(std::hint::black_box(fixture));
        });
    });
}

criterion_group!(benches, parser_throughput);
criterion_main!(benches);
