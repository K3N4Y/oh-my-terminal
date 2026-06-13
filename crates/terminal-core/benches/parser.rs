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

/// ~512 KiB dominated by CSI escape sequences: cursor-positioning (`\x1b[row;colH`) and
/// 256-color SGR (`\x1b[38;5;Nm` / `\x1b[0m`) interleaved with short ASCII text runs.
/// Represents TUI apps (vim, htop, ncurses) whose output is mostly control sequences.
fn csi_heavy_fixture() -> Vec<u8> {
    fn push_decimal(out: &mut Vec<u8>, n: u8) {
        if n >= 100 {
            out.push(b'0' + n / 100);
        }
        if n >= 10 {
            out.push(b'0' + (n / 10) % 10);
        }
        out.push(b'0' + n % 10);
    }

    let mut out = Vec::with_capacity(512 * 1024 + 128);
    let mut n = 0u8;
    let mut row = 1u8;
    let mut col = 1u8;
    while out.len() < 512 * 1024 {
        // cursor position
        out.extend_from_slice(b"\x1b[");
        push_decimal(&mut out, row);
        out.push(b';');
        push_decimal(&mut out, col);
        out.push(b'H');
        // 256-color foreground SGR
        out.extend_from_slice(b"\x1b[38;5;");
        push_decimal(&mut out, n);
        out.push(b'm');
        // short text payload
        out.extend_from_slice(b"hi");
        // SGR reset
        out.extend_from_slice(b"\x1b[0m");
        n = n.wrapping_add(1);
        col = (col % 120) + 1;
        if col == 1 {
            // advance row each time col wraps
            row = (row % 40) + 1;
        }
    }
    out
}

/// ~512 KiB of multibyte UTF-8 text (CJK characters and emoji) with newlines.
/// Represents the multibyte decode path seen when streaming CJK or emoji-heavy output.
fn utf8_heavy_fixture() -> Vec<u8> {
    // byte literal can't represent multibyte chars, so &str then .as_bytes()
    const LINE: &str = "日本語中文한국어 🚀🎉✨🔥💡 العربية 日本語中文한국어 🌍🦀🎯\n";
    let line_bytes = LINE.as_bytes();
    let mut out = Vec::with_capacity(512 * 1024 + line_bytes.len());
    while out.len() < 512 * 1024 {
        out.extend_from_slice(line_bytes);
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

    let csi = csi_heavy_fixture();
    group.throughput(Throughput::Bytes(csi.len() as u64));
    group.bench_function("csi_heavy", |b| {
        b.iter_batched_ref(
            || Terminal::new(40, 120),
            |terminal| terminal.process(std::hint::black_box(&csi)),
            BatchSize::SmallInput,
        );
    });

    let utf8 = utf8_heavy_fixture();
    group.throughput(Throughput::Bytes(utf8.len() as u64));
    group.bench_function("utf8_heavy", |b| {
        b.iter_batched_ref(
            || Terminal::new(40, 120),
            |terminal| terminal.process(std::hint::black_box(&utf8)),
            BatchSize::SmallInput,
        );
    });

    group.finish();
}

criterion_group!(benches, parser_throughput, throughput);
criterion_main!(benches);
