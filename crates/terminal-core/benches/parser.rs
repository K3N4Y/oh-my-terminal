use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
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

/// ~512 KiB of plain ASCII text, 80-column lines. Represents the plain-text streaming case
/// (`cat largefile`, build logs) where the per-character write path dominates.
fn plain_text_fixture() -> Vec<u8> {
    const LINE: &[u8] =
        b"The quick brown fox jumps over the lazy dog 0123456789 and then some more text!\n";
    let mut out = Vec::with_capacity(512 * 1024 + LINE.len());
    while out.len() < 512 * 1024 {
        out.extend_from_slice(LINE);
    }
    out
}

/// Plain text with an SGR color change at the start of each line, the common "colored log
/// output" case: mostly plain runs broken up by short escape sequences.
fn colored_text_fixture() -> Vec<u8> {
    let colors: [&[u8]; 4] = [b"\x1b[31m", b"\x1b[32m", b"\x1b[1;34m", b"\x1b[0m"];
    let body = b"some moderately long line of colored log output describing an event here\n";
    let mut out = Vec::with_capacity(512 * 1024 + 128);
    let mut i = 0usize;
    while out.len() < 512 * 1024 {
        out.extend_from_slice(colors[i % colors.len()]);
        out.extend_from_slice(body);
        i += 1;
    }
    out
}

fn throughput(c: &mut Criterion) {
    let mut group = c.benchmark_group("throughput");

    let plain = plain_text_fixture();
    group.throughput(Throughput::Bytes(plain.len() as u64));
    group.bench_function("plain_text", |b| {
        b.iter_batched_ref(
            || Terminal::new(40, 120),
            |terminal| terminal.process(std::hint::black_box(&plain)),
            BatchSize::SmallInput,
        );
    });

    let colored = colored_text_fixture();
    group.throughput(Throughput::Bytes(colored.len() as u64));
    group.bench_function("colored_text", |b| {
        b.iter_batched_ref(
            || Terminal::new(40, 120),
            |terminal| terminal.process(std::hint::black_box(&colored)),
            BatchSize::SmallInput,
        );
    });

    group.finish();
}

criterion_group!(benches, parser_throughput, throughput);
criterion_main!(benches);
