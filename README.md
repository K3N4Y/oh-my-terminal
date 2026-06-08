# Oh My Terminal

A native, GPU-rendered Linux terminal emulator written in Rust.

## Development

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p terminal-app
```

The v1 architecture and implementation plan live under `docs/superpowers/`.
