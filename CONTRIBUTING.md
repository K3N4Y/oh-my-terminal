# Contributing

## Getting Started

### Prerequisites

- **Rust 1.95** or newer (edition 2024)
- **Wayland or X11** desktop session
- **Vulkan-capable GPU driver**
- **Fontconfig** with at least one monospace font

### Setup

```bash
git clone <repo-url>
cd oh-my-terminal
cargo build
cargo run -p terminal-app
```

### Development Loop

```bash
# Format check
cargo fmt --all --check

# Lint (warnings are errors)
cargo clippy --workspace --all-targets -- -D warnings

# Run all tests
cargo test --workspace

# Run benchmarks (no execution, just compilation check)
cargo bench --workspace --no-run

# Build release
cargo build --release -p terminal-app
```

Run these before every commit. The CI pipeline enforces all of them.

## Project Structure

```
crates/
  terminal-core/         VT parser, grid, screen, scrollback, styles, selection
  terminal-pty/          PTY lifecycle (Linux-only)
  terminal-font/         Font discovery, rasterization, glyph atlas
  terminal-renderer/     wgpu GPU rendering, shaders, frame preparation
  terminal-runtime/      Multi-threaded PTY I/O workers
  terminal-app/          winit event loop, pane layout, config, input handling
```

See `ARCHITECTURE.md` for the full design document.

## Code Style

- Follow `cargo fmt` defaults (no custom `rustfmt.toml` yet).
- Follow `cargo clippy` with `-D warnings` (all warnings treated as errors).
- Use `tracing` for logging (not `eprintln!`, not `println!`).
- Avoid `.unwrap()` and `.expect()` in production code paths. Use proper error
  handling or graceful degradation.
- No TODOs in code. Instead, open an issue or add a `#[ignore]` test.
- Keep the crate dependency graph clean: lower crates never depend on higher
  ones.

## Testing

### Running Tests

```bash
# All tests
cargo test --workspace

# Specific crate
cargo test -p terminal-core

# With output
cargo test -p terminal-core -- --nocapture
```

### Writing Tests

- VT parser tests go in `crates/terminal-core/tests/terminal_sequences.rs`.
- Input encoding tests go in `crates/terminal-app/tests/input.rs`.
- For features not yet implemented, add an `#[ignore]` test with a comment
  referencing the relevant plan/spec document.
- Use `proptest` for property-based tests on grid operations.
- Benchmark parser changes with `cargo bench -p terminal-core`.
- Benchmark frame preparation with `cargo bench -p terminal-renderer`.

### Test Conventions

```rust
#[test]
fn cursor_moves_right_after_printable_char() {
    let mut term = TestTerm::new(80, 24);
    term.process(b"A");
    assert_eq!(term.cursor_col(), 1);
}

#[test]
#[ignore = "See docs/superpowers/plans/2026-06-08-unicode-width-graphemes.md"]
fn grapheme_cluster_treated_as_single_unit() {
    // ...
}
```

## Commit Style

- Use conventional commit prefixes: `feat:`, `fix:`, `perf:`, `docs:`, `test:`,
  `refactor:`, `style:`, `chore:`.
- Keep commits focused. One logical change per commit.
- Reference issues or design docs when relevant.

Example:
```
feat: add OSC 8 hyperlink parsing and click-to-open
fix: prevent resize from corrupting full-screen TUIs
perf: optimize dirty frames with per-row caching
```

## Adding Features

1. Check `ROADMAP.md` and open issues to see if it's already planned.
2. For significant features, write a design spec in `docs/superpowers/specs/`
   following the date-prefixed naming convention.
3. Write an implementation plan in `docs/superpowers/plans/`.
4. Implement with tests.
5. Run the full quality suite before opening a PR:
   ```bash
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

## Architecture Rules

When adding features, respect these boundaries:

1. **Core independence:** `terminal-core` never imports from other workspace
   crates. No OS or GPU code in the core.
2. **Renderer purity:** The renderer consumes immutable terminal views. It never
   mutates terminal state or performs I/O.
3. **App orchestration:** The app orchestrates but never contains VT parsing
   logic, glyph rasterization, or direct file descriptor handling.
4. **Bounded resources:** All queues are bounded. All buffers have size limits.
   No unbounded growth.
5. **Pinned deps:** Use exact dependency versions in `Cargo.toml` (e.g.,
   `"0.15.0"`, not `"0.15"`).

## Performance

Before merging performance-sensitive changes:

1. Run `cargo bench --workspace` and compare against baselines in
   `docs/performance/v1-baseline.md`.
2. Document the benchmark results in the PR description.
3. For optimizations, include the before/after numbers and the methodology.

Performance decisions must be driven by profiles, not intuition.

## Documentation

- Architecture decisions go in `docs/superpowers/specs/`.
- Implementation plans go in `docs/superpowers/plans/`.
- Performance baselines and roadmaps go in `docs/performance/`.
- Update `ARCHITECTURE.md` when adding new crates or changing data flow.
- Update `ROADMAP.md` when completing or adding planned features.

## Questions?

Open an issue or check existing design docs in `docs/superpowers/`.
