# Oh My Terminal

<!-- Replace OWNER below with your GitHub username/org once the repo is pushed. -->
[![CI](https://github.com/OWNER/oh-my-terminal/actions/workflows/ci.yml/badge.svg)](https://github.com/OWNER/oh-my-terminal/actions/workflows/ci.yml)

A native, GPU-rendered Linux terminal emulator written in Rust.

## Prerequisites

- **Rust 1.95** or newer (edition 2024).
- A **Wayland or X11** desktop session.
- A **Vulkan-capable GPU driver**. Set `RUST_LOG=wgpu_hal=debug` to diagnose
  backend selection when the window fails to appear.
- **Fontconfig**-compatible system fonts (any monospace font installed via the
  distro package manager is sufficient).

## Behaviour

v1 terminates and reaps the shell when its window closes.

## Performance

Baseline numbers for parser throughput and frame preparation are recorded in
[`docs/performance/v1-baseline.md`](docs/performance/v1-baseline.md). Re-run
`cargo bench --workspace` after any change and compare against those figures
before merging.

## Development

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench --workspace --no-run
cargo run -p terminal-app
cargo build --release -p terminal-app
```

The v1 architecture and implementation plan live under `docs/superpowers/`.
