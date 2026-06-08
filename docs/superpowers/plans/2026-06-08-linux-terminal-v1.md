# Linux Terminal V1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a native Linux terminal in Rust that launches one shell in a PTY, interprets common VT output, accepts keyboard input, resizes correctly, and renders a monospaced cell grid through `wgpu`.

**Architecture:** A Cargo workspace separates terminal semantics, PTY ownership, font rasterization, frame preparation, GPU resources, runtime workers, and the `winit` application. Exactly one owner mutates terminal state; bounded channels carry batched PTY output and serialized input; the renderer consumes immutable snapshots.

**Tech Stack:** Rust 2024, Cargo workspace, `vte`, `nix`, `crossbeam-channel`, `winit`, `wgpu`, `fontdb`, `swash`, `bytemuck`, `pollster`, `thiserror`, `tracing`, `criterion`, and `proptest`.

---

## File Map

```text
Cargo.toml                         Workspace members, profiles, shared metadata.
Cargo.lock                         Exact dependency resolution.
README.md                          Linux prerequisites and developer commands.
crates/terminal-core/
  Cargo.toml
  src/lib.rs                       Public terminal-core API.
  src/cell.rs                      Cell colors and attributes.
  src/grid.rs                      Visible grid, resize, dirty rows.
  src/terminal.rs                  VT performer and terminal state transitions.
  tests/terminal_sequences.rs      Black-box VT fixtures.
  benches/parser.rs                Parser/grid throughput.
crates/terminal-pty/
  Cargo.toml
  src/lib.rs                       PTY public types and errors.
  src/linux.rs                     openpty, fork/exec, resize, child lifecycle.
  tests/pty_session.rs             Real deterministic child integration.
crates/terminal-font/
  Cargo.toml
  src/lib.rs                       Font metrics and glyph raster API.
  src/atlas.rs                     CPU atlas placement metadata.
  tests/font_system.rs             Metrics, raster, and atlas tests.
crates/terminal-renderer/
  Cargo.toml
  src/lib.rs                       Renderer public API.
  src/frame.rs                     Pure cell-to-instance preparation.
  src/gpu.rs                       Surface, pipelines, buffers, textures.
  src/shader.wgsl                  Background and glyph shaders.
  tests/frame.rs                   GPU-independent frame tests.
  benches/frame.rs                 Dirty/full frame preparation.
crates/terminal-runtime/
  Cargo.toml
  src/lib.rs                       Runtime handle, events, bounded channels.
  src/worker.rs                    PTY reader/writer workers and shutdown.
  tests/runtime.rs                 Batching, backpressure, and shutdown tests.
crates/terminal-app/
  Cargo.toml
  src/main.rs                      `winit` lifecycle and orchestration.
  src/input.rs                     Key event to terminal byte encoding.
  src/geometry.rs                  Pixel size to rows/columns.
  tests/input.rs                   Key encoding tests.
```

The old `src/` and `src-tauri/` Tauri scaffold is removed only after the new
workspace builds, so each transition is recoverable.

### Task 1: Establish the Rust workspace and repository

**Files:**
- Create: `Cargo.toml`
- Modify: `.gitignore`
- Modify: `README.md`
- Preserve: `docs/superpowers/specs/2026-06-07-linux-terminal-architecture-design.md`

- [ ] **Step 1: Initialize Git and capture the existing design**

Run:

```bash
git init
git add .gitignore README.md docs/superpowers/specs docs/superpowers/plans
git commit -m "docs: define native terminal architecture"
```

Expected: a root commit is created and `git status --short` is empty.

- [ ] **Step 2: Write the root workspace manifest**

Create `Cargo.toml`:

```toml
[workspace]
resolver = "3"
members = [
  "crates/terminal-app",
  "crates/terminal-core",
  "crates/terminal-font",
  "crates/terminal-pty",
  "crates/terminal-renderer",
  "crates/terminal-runtime",
]

[workspace.package]
version = "0.1.0"
edition = "2024"
license = "MIT"
rust-version = "1.95"

[profile.release]
lto = "thin"
codegen-units = 1

[profile.bench]
debug = true
```

- [ ] **Step 3: Create empty crates**

Run:

```bash
mkdir -p crates
cargo new --lib crates/terminal-core
cargo new --lib crates/terminal-pty
cargo new --lib crates/terminal-font
cargo new --lib crates/terminal-renderer
cargo new --lib crates/terminal-runtime
cargo new --bin crates/terminal-app
```

Expected: all six crates are listed by `cargo metadata --no-deps`.

- [ ] **Step 4: Add workspace hygiene**

Append to `.gitignore`:

```gitignore
/target/
*.profraw
```

Replace `README.md` with:

```markdown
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
```

- [ ] **Step 5: Verify and commit**

Run:

```bash
cargo check --workspace
git add Cargo.toml Cargo.lock .gitignore README.md crates
git commit -m "build: create native terminal workspace"
```

Expected: `cargo check` succeeds and the commit contains six crates.

### Task 2: Define cells, colors, and visible-grid invariants

**Files:**
- Modify: `crates/terminal-core/Cargo.toml`
- Create: `crates/terminal-core/src/cell.rs`
- Create: `crates/terminal-core/src/grid.rs`
- Modify: `crates/terminal-core/src/lib.rs`

- [ ] **Step 1: Add test dependencies**

Run:

```bash
cargo add -p terminal-core bitflags
cargo add -p terminal-core --dev proptest
```

- [ ] **Step 2: Write failing grid tests**

In `grid.rs`, add tests requiring:

```rust
#[test]
fn resize_preserves_top_left_cells() {
    let mut grid = Grid::new(2, 3);
    grid.cell_mut(0, 0).unwrap().character = 'A';
    grid.resize(3, 4);
    assert_eq!(grid.cell(0, 0).unwrap().character, 'A');
    assert_eq!((grid.rows(), grid.cols()), (3, 4));
}

#[test]
fn mutations_mark_only_the_changed_row_dirty() {
    let mut grid = Grid::new(3, 4);
    grid.clear_dirty();
    grid.cell_mut(1, 2).unwrap().character = 'X';
    assert_eq!(grid.dirty_rows().collect::<Vec<_>>(), vec![1]);
}

proptest::proptest! {
    #[test]
    fn all_valid_coordinates_remain_addressable(rows in 1usize..100, cols in 1usize..200) {
        let grid = Grid::new(rows, cols);
        prop_assert!(grid.cell(rows - 1, cols - 1).is_some());
        prop_assert!(grid.cell(rows, cols).is_none());
    }
}
```

- [ ] **Step 3: Verify failure**

Run:

```bash
cargo test -p terminal-core grid
```

Expected: compilation fails because `Grid`, `Cell`, and their methods do not
exist.

- [ ] **Step 4: Implement the minimal model**

Define:

```rust
pub enum Color {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub struct Attributes: u8 {
        const BOLD = 1 << 0;
        const ITALIC = 1 << 1;
        const UNDERLINE = 1 << 2;
        const INVERSE = 1 << 3;
    }
}

pub struct Cell {
    pub character: char,
    pub foreground: Color,
    pub background: Color,
    pub attributes: Attributes,
}
```

Implement `Grid` with contiguous row-major `Vec<Cell>`, `rows`, `cols`, and a
`Vec<bool>` dirty-row map. `cell_mut` marks its row dirty before returning.
`resize` allocates the new visible grid, copies the intersection, and marks all
rows dirty.

- [ ] **Step 5: Verify and commit**

Run:

```bash
cargo test -p terminal-core
cargo clippy -p terminal-core --all-targets -- -D warnings
git add crates/terminal-core Cargo.lock
git commit -m "feat(core): add visible cell grid"
```

Expected: tests and Clippy pass.

### Task 3: Implement VT parsing and terminal state

**Files:**
- Modify: `crates/terminal-core/Cargo.toml`
- Create: `crates/terminal-core/src/terminal.rs`
- Modify: `crates/terminal-core/src/lib.rs`
- Create: `crates/terminal-core/tests/terminal_sequences.rs`
- Create: `crates/terminal-core/benches/parser.rs`

- [ ] **Step 1: Add parser and benchmark dependencies**

Run:

```bash
cargo add -p terminal-core vte thiserror
cargo add -p terminal-core --dev criterion
```

Add to the crate manifest:

```toml
[[bench]]
name = "parser"
harness = false
```

- [ ] **Step 2: Write black-box sequence tests**

Create tests for these exact behaviors:

```rust
#[test]
fn prints_wraps_and_moves_to_next_row() {
    let mut terminal = Terminal::new(2, 3);
    terminal.process(b"abcd");
    assert_eq!(terminal.text(), ["abc", "d  "]);
}

#[test]
fn applies_sgr_foreground_and_reset() {
    let mut terminal = Terminal::new(1, 2);
    terminal.process(b"\x1b[31mR\x1b[0mN");
    assert_eq!(terminal.grid().cell(0, 0).unwrap().foreground, Color::Indexed(1));
    assert_eq!(terminal.grid().cell(0, 1).unwrap().foreground, Color::Default);
}

#[test]
fn cursor_position_and_erase_display_are_bounded() {
    let mut terminal = Terminal::new(2, 4);
    terminal.process(b"abcdefgh\x1b[1;2H\x1b[J");
    assert_eq!(terminal.text(), ["a   ", "    "]);
}
```

Also cover carriage return, line feed, backspace, tab, CSI cursor movement,
erase line, 256-color SGR, RGB SGR, save/restore cursor, and resize clamping.

- [ ] **Step 3: Verify failure**

Run:

```bash
cargo test -p terminal-core --test terminal_sequences
```

Expected: compilation fails because `Terminal` is not exported.

- [ ] **Step 4: Implement terminal actions**

Create:

```rust
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub visible: bool,
}

pub struct Terminal {
    parser: vte::Parser,
    grid: Grid,
    cursor: Cursor,
    saved_cursor: Cursor,
    current_cell: Cell,
    pending_responses: Vec<u8>,
}

impl Terminal {
    pub fn new(rows: usize, cols: usize) -> Self;
    pub fn process(&mut self, bytes: &[u8]);
    pub fn resize(&mut self, rows: usize, cols: usize);
    pub fn grid(&self) -> &Grid;
    pub fn cursor(&self) -> &Cursor;
    pub fn take_responses(&mut self) -> Vec<u8>;
}
```

Implement `vte::Perform` through an internal performer borrowing the state
fields separately. Support the sequence set asserted by the tests. Scrolling at
the bottom moves visible rows upward and clears the final row; it does not
retain history.

- [ ] **Step 5: Add parser throughput benchmark**

Benchmark repeated processing of a fixed fixture containing plain text, colors,
cursor movement, and erases:

```rust
fn parser_throughput(c: &mut Criterion) {
    let fixture = include_bytes!("../tests/fixtures/mixed-output.ansi");
    c.bench_function("mixed_output", |b| {
        b.iter(|| {
            let mut terminal = Terminal::new(40, 120);
            terminal.process(criterion::black_box(fixture));
        });
    });
}
```

Create the fixture as a short deterministic ANSI byte file.

- [ ] **Step 6: Verify and commit**

Run:

```bash
cargo test -p terminal-core
cargo bench -p terminal-core --bench parser --no-run
cargo clippy -p terminal-core --all-targets -- -D warnings
git add crates/terminal-core Cargo.lock
git commit -m "feat(core): interpret foundational VT sequences"
```

Expected: all tests pass and the benchmark executable builds.

### Task 4: Spawn and control a Linux PTY

**Files:**
- Modify: `crates/terminal-pty/Cargo.toml`
- Modify: `crates/terminal-pty/src/lib.rs`
- Create: `crates/terminal-pty/src/linux.rs`
- Create: `crates/terminal-pty/tests/pty_session.rs`

- [ ] **Step 1: Add Linux dependencies**

Run:

```bash
cargo add -p terminal-pty nix --features fs,process,signal,term
cargo add -p terminal-pty thiserror
```

- [ ] **Step 2: Write the PTY integration test**

Test a deterministic shell rather than the user's interactive configuration:

```rust
#[test]
fn child_receives_input_and_reports_output() {
    let mut session = PtySession::spawn(
        CommandSpec::new("/bin/sh").args(["-c", "read line; printf 'got:%s\\n' \"$line\""]),
        PtySize { rows: 24, cols: 80 },
    ).unwrap();

    session.write_all(b"hello\n").unwrap();
    let output = read_until(&mut session, b"got:hello", Duration::from_secs(2));
    assert!(output.windows(9).any(|part| part == b"got:hello"));
    assert!(session.wait().unwrap().success());
}
```

Add a second test that resizes to `40x120` and verifies the child sees those
values through `stty size`.

- [ ] **Step 3: Verify failure**

Run:

```bash
cargo test -p terminal-pty --test pty_session
```

Expected: compilation fails because the PTY API is missing.

- [ ] **Step 4: Implement the PTY API**

Expose:

```rust
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
}

pub struct CommandSpec {
    program: OsString,
    args: Vec<OsString>,
}

pub struct PtySession {
    master: OwnedFd,
    child: Pid,
}

impl PtySession {
    pub fn spawn(command: CommandSpec, size: PtySize) -> Result<Self, PtyError>;
    pub fn try_clone_reader(&self) -> Result<File, PtyError>;
    pub fn try_clone_writer(&self) -> Result<File, PtyError>;
    pub fn resize(&self, size: PtySize) -> Result<(), PtyError>;
    pub fn terminate(&mut self) -> Result<(), PtyError>;
    pub fn wait(&mut self) -> Result<ExitStatus, PtyError>;
}
```

Use `openpty`, `fork`, `setsid`, `dup2`, environment setup, and `execvp`.
Immediately close unused ends in each process. Make the child use the slave as
stdin/stdout/stderr. Apply `TIOCSWINSZ` for resize and reap with `waitpid`.

- [ ] **Step 5: Verify and commit**

Run:

```bash
cargo test -p terminal-pty -- --test-threads=1
cargo clippy -p terminal-pty --all-targets -- -D warnings
git add crates/terminal-pty Cargo.lock
git commit -m "feat(pty): manage Linux shell sessions"
```

Expected: deterministic I/O and resize tests pass.

### Task 5: Build bounded PTY runtime workers

**Files:**
- Modify: `crates/terminal-runtime/Cargo.toml`
- Modify: `crates/terminal-runtime/src/lib.rs`
- Create: `crates/terminal-runtime/src/worker.rs`
- Create: `crates/terminal-runtime/tests/runtime.rs`

- [ ] **Step 1: Add dependencies**

Run:

```bash
cargo add -p terminal-runtime crossbeam-channel thiserror tracing
cargo add -p terminal-runtime terminal-pty --path crates/terminal-pty
```

- [ ] **Step 2: Write worker tests around an injectable transport**

Define a private `PtyTransport: Read + Write + Send` test seam and verify:

```rust
#[test]
fn output_is_batched_into_runtime_events() {
    let transport = ScriptedTransport::new(vec![b"abc".to_vec(), b"def".to_vec()]);
    let runtime = Runtime::start_for_test(transport, RuntimeConfig {
        output_capacity: 2,
        input_capacity: 2,
        read_buffer_size: 4096,
    });
    assert_eq!(runtime.recv_timeout(Duration::from_secs(1)).unwrap(),
               RuntimeEvent::Output(b"abcdef".to_vec()));
}

#[test]
fn shutdown_is_idempotent_and_joins_workers() {
    let mut runtime = Runtime::start_for_test(ScriptedTransport::blocking(), RuntimeConfig::default());
    runtime.shutdown().unwrap();
    runtime.shutdown().unwrap();
}
```

Also test that a capacity-one input queue returns a typed `QueueFull` error
instead of growing.

- [ ] **Step 3: Verify failure**

Run:

```bash
cargo test -p terminal-runtime
```

Expected: compilation fails because runtime types are missing.

- [ ] **Step 4: Implement runtime ownership**

Expose:

```rust
pub enum RuntimeEvent {
    Output(Vec<u8>),
    ChildExited(ExitStatus),
    Fatal(RuntimeError),
}

pub struct RuntimeConfig {
    pub output_capacity: usize,
    pub input_capacity: usize,
    pub read_buffer_size: usize,
}

pub struct Runtime {
    input_tx: Sender<Vec<u8>>,
    event_rx: Receiver<RuntimeEvent>,
    shutdown_tx: Sender<()>,
    joins: Vec<JoinHandle<()>>,
}
```

The reader reuses one buffer, combines immediately available reads up to 64 KiB,
and sends one bounded output event. The writer owns its descriptor and uses
`write_all`. `shutdown` signals both workers, closes channels, terminates/reaps
the child, and joins workers once.

- [ ] **Step 5: Verify and commit**

Run:

```bash
cargo test -p terminal-runtime
cargo clippy -p terminal-runtime --all-targets -- -D warnings
git add crates/terminal-runtime Cargo.lock
git commit -m "feat(runtime): add bounded PTY workers"
```

Expected: batching, backpressure, and shutdown tests pass.

### Task 6: Implement font metrics, rasterization, and atlas allocation

**Files:**
- Modify: `crates/terminal-font/Cargo.toml`
- Modify: `crates/terminal-font/src/lib.rs`
- Create: `crates/terminal-font/src/atlas.rs`
- Create: `crates/terminal-font/tests/font_system.rs`

- [ ] **Step 1: Add font dependencies**

Run:

```bash
cargo add -p terminal-font fontdb swash thiserror
```

- [ ] **Step 2: Write font and atlas tests**

Require:

```rust
#[test]
fn resolves_a_monospace_face_and_positive_metrics() {
    let fonts = FontSystem::load_default(14.0).unwrap();
    let metrics = fonts.metrics();
    assert!(metrics.cell_width > 0.0);
    assert!(metrics.cell_height > 0.0);
    assert!(metrics.baseline > 0.0);
}

#[test]
fn repeated_glyph_requests_reuse_the_same_atlas_entry() {
    let mut fonts = FontSystem::load_default(14.0).unwrap();
    let first = fonts.rasterize('A').unwrap();
    let second = fonts.rasterize('A').unwrap();
    assert_eq!(first.key, second.key);
}

#[test]
fn atlas_allocator_never_overlaps_entries() {
    let mut atlas = AtlasAllocator::new(256, 256);
    let a = atlas.allocate(20, 30).unwrap();
    let b = atlas.allocate(20, 30).unwrap();
    assert!(!a.intersects(b));
}
```

- [ ] **Step 3: Verify failure**

Run:

```bash
cargo test -p terminal-font
```

Expected: compilation fails because font types are missing.

- [ ] **Step 4: Implement the simple monospaced path**

Expose:

```rust
pub struct FontMetrics {
    pub cell_width: f32,
    pub cell_height: f32,
    pub baseline: f32,
}

pub struct RasterizedGlyph {
    pub key: GlyphKey,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub alpha: Vec<u8>,
}

pub struct FontSystem {
    // font database, selected face, swash context, metrics, glyph cache
}
```

Select monospace generic family, falling back to the first usable face. Use
`swash` for metrics and alpha-mask rasterization. Implement a deterministic
shelf allocator for the CPU atlas metadata; return `AtlasFull` rather than
silently overwriting entries.

- [ ] **Step 5: Verify and commit**

Run:

```bash
cargo test -p terminal-font
cargo clippy -p terminal-font --all-targets -- -D warnings
git add crates/terminal-font Cargo.lock
git commit -m "feat(font): rasterize cached monospace glyphs"
```

Expected: tests pass on Linux with a normal system font installation.

### Task 7: Prepare batched render frames without a GPU

**Files:**
- Modify: `crates/terminal-renderer/Cargo.toml`
- Create: `crates/terminal-renderer/src/frame.rs`
- Modify: `crates/terminal-renderer/src/lib.rs`
- Create: `crates/terminal-renderer/tests/frame.rs`
- Create: `crates/terminal-renderer/benches/frame.rs`

- [ ] **Step 1: Add pure frame dependencies**

Run:

```bash
cargo add -p terminal-renderer bytemuck --features derive
cargo add -p terminal-renderer terminal-core --path crates/terminal-core
cargo add -p terminal-renderer terminal-font --path crates/terminal-font
cargo add -p terminal-renderer --dev criterion
```

Register `frame` as a `harness = false` benchmark.

- [ ] **Step 2: Write frame preparation tests**

Test that a 2x3 grid containing two non-default backgrounds and three printable
characters produces two background instances, three glyph instances, and one
cursor instance. Then clear dirty rows, modify only row one, and assert
`prepare_dirty` reports only row one.

- [ ] **Step 3: Verify failure**

Run:

```bash
cargo test -p terminal-renderer --test frame
```

Expected: compilation fails because `FrameBuilder` is missing.

- [ ] **Step 4: Implement GPU-friendly frame types**

Define `#[repr(C)] + Pod + Zeroable` instances:

```rust
pub struct BackgroundInstance {
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub color: [f32; 4],
}

pub struct GlyphInstance {
    pub position: [f32; 2],
    pub size: [f32; 2],
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub color: [f32; 4],
}

pub struct PreparedFrame {
    pub backgrounds: Vec<BackgroundInstance>,
    pub glyphs: Vec<GlyphInstance>,
    pub cursor: Option<BackgroundInstance>,
    pub dirty_rows: Vec<usize>,
}
```

Resolve default/indexed/RGB colors through one fixed v1 palette. Reuse vector
capacity between frames and request rasterized glyphs from `FontSystem`.

- [ ] **Step 5: Add frame benchmark and verify**

Benchmark full preparation of a dense `120x40` terminal and dirty preparation
after changing one row.

Run:

```bash
cargo test -p terminal-renderer
cargo bench -p terminal-renderer --bench frame --no-run
cargo clippy -p terminal-renderer --all-targets -- -D warnings
git add crates/terminal-renderer Cargo.lock
git commit -m "feat(renderer): prepare batched terminal frames"
```

Expected: tests pass and benchmark builds.

### Task 8: Add the `wgpu` renderer

**Files:**
- Modify: `crates/terminal-renderer/Cargo.toml`
- Create: `crates/terminal-renderer/src/gpu.rs`
- Create: `crates/terminal-renderer/src/shader.wgsl`
- Modify: `crates/terminal-renderer/src/lib.rs`

- [ ] **Step 1: Add graphics dependencies**

Run:

```bash
cargo add -p terminal-renderer wgpu
cargo add -p terminal-renderer thiserror tracing
cargo add -p terminal-renderer pollster
```

- [ ] **Step 2: Define the renderer contract before implementation**

Add a compile-time API test in `lib.rs`:

```rust
fn renderer_api_is_stable<W: HasWindowHandle + HasDisplayHandle + 'static>(
    window: Arc<W>,
    size: PhysicalSize<u32>,
) {
    let mut renderer = pollster::block_on(Renderer::new(window, size)).unwrap();
    renderer.resize(size);
    renderer.upload_atlas(&[]);
    renderer.render(&PreparedFrame::default()).unwrap();
}
```

Mark it `#[allow(dead_code)]`; it need not create a real window.

- [ ] **Step 3: Implement surface and pipelines**

`Renderer::new` must:

- Create instance, surface, adapter, device, and queue.
- Select an sRGB surface format when available.
- Configure FIFO present mode.
- Create reusable instance buffers.
- Create one single-channel glyph atlas texture and sampler.
- Build background and glyph pipelines from `shader.wgsl`.

`render` acquires the surface texture, uploads only current instance slices,
issues at most three instanced draw calls, submits, and presents.

- [ ] **Step 4: Handle surface lifecycle explicitly**

Return:

```rust
pub enum RenderError {
    SurfaceLost,
    Outdated,
    Timeout,
    OutOfMemory,
}
```

Treat lost/outdated as reconfigure-and-retry-on-next-redraw, timeout as skipped
frame, and out-of-memory as fatal to the application.

- [ ] **Step 5: Verify and commit**

Run:

```bash
cargo check -p terminal-renderer
cargo test -p terminal-renderer
cargo clippy -p terminal-renderer --all-targets -- -D warnings
git add crates/terminal-renderer Cargo.lock
git commit -m "feat(renderer): draw terminal cells with wgpu"
```

Expected: renderer compiles and all pure frame tests still pass without opening
a window.

### Task 9: Encode keyboard input and terminal geometry

**Files:**
- Modify: `crates/terminal-app/Cargo.toml`
- Create: `crates/terminal-app/src/input.rs`
- Create: `crates/terminal-app/src/geometry.rs`
- Create: `crates/terminal-app/tests/input.rs`

- [ ] **Step 1: Add application dependencies**

Run:

```bash
cargo add -p terminal-app winit pollster tracing tracing-subscriber
cargo add -p terminal-app terminal-core --path crates/terminal-core
cargo add -p terminal-app terminal-font --path crates/terminal-font
cargo add -p terminal-app terminal-renderer --path crates/terminal-renderer
cargo add -p terminal-app terminal-runtime --path crates/terminal-runtime
cargo add -p terminal-app terminal-pty --path crates/terminal-pty
```

- [ ] **Step 2: Write input tests**

Require exact encodings:

```rust
assert_eq!(encode_text("a"), b"a");
assert_eq!(encode_named(NamedKey::Enter, ModifiersState::empty()), b"\r");
assert_eq!(encode_named(NamedKey::Backspace, ModifiersState::empty()), b"\x7f");
assert_eq!(encode_named(NamedKey::ArrowUp, ModifiersState::empty()), b"\x1b[A");
assert_eq!(encode_text_with_modifiers("c", ModifiersState::CONTROL), b"\x03");
```

Cover Tab, Escape, all arrows, Home, End, PageUp, PageDown, Delete, Ctrl+A-Z,
and Alt-prefixed printable text.

- [ ] **Step 3: Write geometry tests**

```rust
assert_eq!(
    terminal_size(PhysicalSize::new(803, 609), FontMetrics {
        cell_width: 8.0, cell_height: 16.0, baseline: 12.0
    }),
    PtySize { rows: 38, cols: 100 }
);
```

Clamp both dimensions to at least one and at most `u16::MAX`.

- [ ] **Step 4: Verify failure, implement, and verify**

Run before implementation:

```bash
cargo test -p terminal-app
```

Expected: modules/functions are missing.

Implement pure functions that ignore key releases and return `Option<Vec<u8>>`
for unsupported keys.

Run:

```bash
cargo test -p terminal-app
cargo clippy -p terminal-app --all-targets -- -D warnings
git add crates/terminal-app Cargo.lock
git commit -m "feat(app): encode terminal input and geometry"
```

Expected: input and geometry tests pass.

### Task 10: Connect the complete terminal application

**Files:**
- Modify: `crates/terminal-app/src/main.rs`
- Modify: `crates/terminal-app/Cargo.toml`

- [ ] **Step 1: Create application state**

Implement a `winit::application::ApplicationHandler` with:

```rust
struct App {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    fonts: Option<FontSystem>,
    frame_builder: FrameBuilder,
    terminal: Terminal,
    runtime: Option<Runtime>,
    modifiers: ModifiersState,
    redraw_pending: bool,
}
```

Create the window, font system, renderer, default shell command, PTY, and
runtime in `resumed`.

- [ ] **Step 2: Drain runtime events without blocking the event loop**

On `about_to_wait`, repeatedly call `try_recv` with a fixed per-tick byte budget
of 1 MiB:

- Feed `Output` batches into `Terminal::process`.
- Send `Terminal::take_responses()` back through the runtime.
- Request exactly one redraw when state becomes dirty.
- Exit on child completion.
- Log and exit on fatal runtime errors.

- [ ] **Step 3: Route window events**

Handle:

- `KeyboardInput`: encode supported pressed keys and enqueue bytes.
- `ModifiersChanged`: update modifier state.
- `Resized`: reconfigure renderer, resize terminal, resize PTY.
- `RedrawRequested`: build frame, upload new atlas regions, render, clear dirty
  state only after successful frame preparation.
- `CloseRequested`: call idempotent runtime shutdown and exit.

Use `$SHELL` when non-empty, otherwise `/bin/sh`. Start at `80x24`, then resize
to actual window dimensions after font metrics are available.

- [ ] **Step 4: Add observable error behavior**

Initialize `tracing_subscriber` from `RUST_LOG`. Startup errors print their
source chain and exit nonzero. Surface timeout skips one frame; lost/outdated
reconfigures; out-of-memory shuts down the PTY and exits.

- [ ] **Step 5: Build and perform a manual smoke test**

Run:

```bash
cargo run -p terminal-app
```

Verify manually:

1. A shell prompt appears.
2. `printf '\033[31mred\033[0m\n'` draws red text.
3. `printf 'one\rtwo\n'` handles carriage return.
4. Arrow keys edit shell history.
5. `printf '\033[2J\033[Hclear\n'` clears and homes.
6. Resizing the window updates `stty size`.
7. Closing the window leaves no child shell process.

- [ ] **Step 6: Commit**

Run:

```bash
cargo fmt --all
cargo check --workspace
git add crates/terminal-app Cargo.lock
git commit -m "feat(app): run an interactive native terminal"
```

Expected: the application builds and all seven smoke checks pass.

### Task 11: Remove Tauri and tighten project-wide quality gates

**Files:**
- Delete: `src/`
- Delete: `src-tauri/`
- Modify: `README.md`
- Modify: `.gitignore`

- [ ] **Step 1: Remove the obsolete scaffold**

Run:

```bash
git rm -r src src-tauri
```

Expected: only the Cargo workspace remains as application source.

- [ ] **Step 2: Document Linux runtime/build prerequisites**

Add distro-neutral requirements to `README.md`:

- Rust 1.95 or newer.
- A Wayland or X11 desktop session.
- Vulkan-capable driver, with `wgpu` backend diagnostics via `RUST_LOG`.
- Fontconfig-compatible system fonts.
- Commands for test, benchmark build, run, and release build.

Document that v1 terminates and reaps the shell when its window closes.

- [ ] **Step 3: Run all automated gates**

Run:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench --workspace --no-run
cargo build --release -p terminal-app
```

Expected: every command exits zero.

- [ ] **Step 4: Check bounded-memory behavior**

Run the release binary, then inside it:

```bash
yes "0123456789abcdef" | head -n 500000
```

Observe with:

```bash
ps -o pid,rss,cmd -C terminal-app
```

Expected: the UI remains responsive, output completes, and RSS stabilizes after
the bounded queues drain rather than increasing indefinitely.

- [ ] **Step 5: Final commit**

Run:

```bash
git add README.md .gitignore Cargo.lock
git commit -m "chore: finalize native terminal v1 scaffold"
git status --short
```

Expected: the worktree is clean.

### Task 12: Validate V1 acceptance criteria and record baseline performance

**Files:**
- Create: `docs/performance/v1-baseline.md`
- Modify: `README.md`

- [ ] **Step 1: Run and record benchmarks**

Run:

```bash
cargo bench -p terminal-core --bench parser
cargo bench -p terminal-renderer --bench frame
```

Record machine CPU, GPU, display backend, compiler version, parser throughput,
full-frame preparation, and one-dirty-row preparation in
`docs/performance/v1-baseline.md`. Do not set aspirational thresholds yet; this
is the regression baseline.

- [ ] **Step 2: Run compatibility smoke applications**

Inside the terminal run:

```bash
printf '\033[38;2;10;200;120mtruecolor\033[0m\n'
top
vim -Nu NONE
```

Expected: prompt/colors are correct, alternate-screen applications open and
exit without crashing, and the normal screen is restored. If alternate-screen
restore is not yet implemented by Task 3, add a failing core test and its
minimal implementation before accepting this step.

- [ ] **Step 3: Validate Wayland and X11**

Run under Wayland:

```bash
WINIT_UNIX_BACKEND=wayland cargo run --release -p terminal-app
```

Run under X11:

```bash
WINIT_UNIX_BACKEND=x11 cargo run --release -p terminal-app
```

Expected: both create a functional shell window. If only one session type is
available locally, record the untested backend clearly in the baseline document
rather than claiming verification.

- [ ] **Step 4: Link the baseline and commit**

Add a Performance section to `README.md` linking the baseline document.

Run:

```bash
git add README.md docs/performance/v1-baseline.md
git commit -m "docs: record terminal v1 performance baseline"
git status --short
```

Expected: acceptance observations and actual benchmark numbers are committed,
and the worktree is clean.
