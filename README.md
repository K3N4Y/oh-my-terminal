# Oh My Terminal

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
