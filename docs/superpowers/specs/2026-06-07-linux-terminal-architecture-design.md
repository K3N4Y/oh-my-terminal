# Linux Terminal Architecture Design

## Objective

Build a native Linux terminal emulator in Rust with an architecture capable of
growing toward Ghostty-class performance and features. The first release will
prove the core path from keyboard input to a real shell and from PTY output to
GPU-rendered cells.

The first release is intentionally not a Ghostty feature-complete competitor.
Its goal is to establish correct ownership boundaries, measurable performance,
and a usable minimal terminal without creating architectural dead ends.

## Scope

### Version 1

- Linux only.
- Wayland and X11 through `winit`.
- One window and one terminal session.
- Spawn the user's default shell in a PTY.
- Send keyboard input to the PTY.
- Parse common VT/ANSI output with the `vte` crate.
- Maintain the visible cell grid, cursor, attributes, and terminal modes.
- Resize the grid and PTY when the window changes size.
- Render monospaced text, cursor, foreground colors, background colors, and
  basic text attributes with `wgpu`.
- Use a glyph atlas and batched GPU drawing.
- Shut down the shell and worker threads cleanly.
- Include correctness tests for terminal state and focused performance
  benchmarks for parsing, grid mutation, and frame preparation.

### Explicitly Deferred

- Scrollback and text reflow.
- Selection, copy, and paste.
- Tabs, splits, and multiple windows.
- Configuration files and themes.
- Font ligatures and complex emoji sequences.
- Hyperlinks and shell integration.
- Kitty keyboard and graphics protocols.
- Synchronized output.
- Images and sixel support.
- Accessibility APIs.
- macOS and Windows.
- A custom SIMD parser.

The interfaces described below must permit these features to be added without
moving terminal behavior into the application or renderer.

## Relationship to Ghostty

This design follows the same high-level principles that make Ghostty scalable:

- A reusable terminal core isolated from platform UI.
- Native windowing rather than a web view.
- GPU rendering.
- Separate responsibility for PTY I/O, terminal state, fonts, rendering, and
  application coordination.
- Concurrent I/O and rendering so a slow shell, parser, or frame does not block
  unrelated work.
- Explicit performance measurement and bounded memory behavior.

It does not claim performance parity. Ghostty has a mature and extensively
tested terminal core, optimized memory layouts, a SIMD parser, broad Unicode
support, native platform integration, protocol coverage, fuzzing, and years of
profiling. Matching its power is a roadmap, not a consequence of choosing Rust
or `wgpu`.

## Workspace Architecture

The existing Tauri scaffold will be replaced by a Cargo workspace:

```text
crates/
  terminal-app/
  terminal-runtime/
  terminal-pty/
  terminal-core/
  terminal-font/
  terminal-renderer/
```

### `terminal-core`

Owns terminal semantics and no operating-system or GPU resources.

Responsibilities:

- Feed PTY bytes into `vte`.
- Apply parser actions to terminal state.
- Own the visible grid, cells, cursor, rendition attributes, and terminal modes.
- Track changed rows or cells for incremental rendering.
- Expose read-only snapshots or views to frame preparation.
- Produce terminal responses that must be written back to the PTY.

The initial grid stores only visible rows. Its public API will use logical rows
and viewport concepts so scrollback can later be added behind the same
boundary.

### `terminal-pty`

Owns Linux PTY and child-process lifecycle.

Responsibilities:

- Create a PTY pair and spawn the user's shell.
- Read output in reusable byte buffers.
- Accept input and terminal responses for writing.
- Apply row and column resize operations.
- Report child exit and I/O errors.
- Close descriptors and reap the child cleanly.

The core must not access file descriptors directly.

### `terminal-font`

Owns font discovery, glyph rasterization, metrics, and cache policy.

Responsibilities:

- Resolve one configured monospaced font with a sensible fallback.
- Provide cell width, cell height, baseline, and glyph placement.
- Rasterize requested glyphs.
- Maintain atlas metadata independently of renderer command generation.

Version 1 optimizes for ordinary monospaced text. The API will accept text runs
so shaping and fallback can replace the simple glyph path later.

### `terminal-renderer`

Owns `wgpu` resources and frame production.

Responsibilities:

- Manage device, queue, surface, pipelines, buffers, and texture atlases.
- Convert visible terminal cells into batched background and glyph instances.
- Update only dirty frame data where practical.
- Draw cursor, backgrounds, glyphs, and basic decorations.
- Recover from surface resize and temporary surface loss.

The renderer consumes immutable render data. It cannot mutate terminal state or
perform PTY I/O.

### `terminal-runtime`

Owns worker lifetime and bounded communication.

Responsibilities:

- Start and stop PTY reader and writer workers.
- Batch PTY output before sending it to the core.
- Route keyboard bytes and core-generated responses to the writer.
- Coalesce resize and redraw notifications.
- Apply backpressure with bounded channels.
- Surface fatal worker failures to the application.

Version 1 uses a dedicated PTY reader and writer. Rendering remains associated
with the window/event thread initially because `winit` and graphics surfaces
have platform thread constraints. Frame preparation may move to a dedicated
worker after profiling. This preserves Ghostty's concurrency goal without
assuming thread ownership that is unsafe for the chosen libraries.

### `terminal-app`

Owns `winit`, user events, and top-level orchestration.

Responsibilities:

- Create the window and initialize runtime and renderer.
- Translate supported keyboard events into PTY input bytes.
- Convert pixel dimensions to terminal rows and columns.
- Schedule redraws when terminal state changes.
- Present errors and coordinate orderly shutdown.

It contains no VT rules, grid mutation logic, glyph rasterization, or direct
file-descriptor handling.

## Data Flow

Output:

```text
shell -> PTY reader -> bounded byte batches -> terminal-core
      -> dirty-state notification -> render view -> terminal-renderer -> GPU
```

Input:

```text
winit keyboard event -> terminal-app -> input encoder
                     -> bounded write queue -> PTY writer -> shell
```

Resize:

```text
window pixels -> font cell metrics -> rows/columns
              -> terminal-core resize + PTY resize -> redraw
```

The runtime coalesces repeated redraw and resize requests. PTY bytes are
processed in batches rather than one event per byte. No unbounded queue is
allowed on a hot path.

## Concurrency and State Ownership

- The PTY reader owns its read descriptor and reusable read buffer.
- The PTY writer owns serialized writes to the PTY.
- Exactly one owner mutates `TerminalCore`.
- Rendering receives a stable immutable view for each prepared frame.
- GPU resources remain on the thread required by the windowing backend.
- Shutdown uses cancellation plus channel closure and joins all workers.

The implementation must start with a simple ownership model. Lock-free queues,
custom allocators, and a dedicated render thread are future optimizations that
require benchmark evidence.

## Rendering Strategy

Version 1 renders three batched layers:

1. Cell backgrounds.
2. Glyph instances referencing a texture atlas.
3. Cursor and basic decorations.

Repeated glyphs are rasterized once per font configuration and cached in the
atlas. Instance buffers are reused between frames. Dirty tracking prevents VT
updates from forcing unnecessary reconstruction of unchanged rows, while a full
rebuild remains available for resize, font changes, or recovery.

`wgpu` is selected for safe Rust integration and Wayland/X11 portability.
Ghostty currently uses OpenGL on Linux, so using `wgpu` copies the architectural
principle of GPU rendering, not its exact graphics backend.

## Error Handling

- Startup failures return a clear fatal error before entering the event loop.
- PTY reader, writer, and child-exit events use typed runtime events.
- Malformed or unsupported escape sequences must not panic.
- Temporary surface errors trigger resize or retry as appropriate.
- Out-of-memory and unrecoverable device errors terminate cleanly.
- Worker shutdown is idempotent.

Unknown terminal sequences are ignored or handled according to the behavior of
`vte`; they are optionally counted in debug builds for compatibility work.

## Testing and Performance

### Correctness

- Parser-to-grid tests using byte fixtures.
- Cursor movement, erase, color, wrapping, newline, and resize tests.
- PTY integration test using a deterministic child command.
- Input encoding tests for the supported key set.
- Renderer data-generation tests that do not require a physical GPU.

### Robustness

- Property tests for grid bounds and resize invariants.
- Fuzz targets for arbitrary PTY byte streams once the v1 path is stable.
- Tests ensuring malformed input never indexes outside the grid.
- Shutdown and child-exit tests.

### Benchmarks

- Parser throughput in MiB/s.
- Grid updates per second for representative workloads.
- Allocations per PTY output batch.
- Dirty-frame preparation time.
- Glyph cache hit rate and atlas upload volume.
- End-to-end latency from PTY read to redraw request.

Performance decisions must be driven by profiles. A custom SIMD parser is only
considered if parsing is a demonstrated bottleneck after batching and allocation
issues are addressed.

## Delivery Milestones

### V1: Minimal Native Terminal

Open one shell, accept keyboard input, display common ANSI output through a
native GPU renderer, resize correctly, and exit cleanly.

### V1.1: Daily Usability

Add scrollback, text reflow, selection, clipboard integration, configuration,
font fallback, and broader keyboard/mouse handling.

### V1.2: Terminal Compatibility

Expand VT conformance, Unicode grapheme handling, alternate screen behavior,
mouse reporting, hyperlinks, synchronized output, and systematic compatibility
fixtures against xterm and other established terminals.

### V2: Rich Terminal Features

Add tabs, splits, multiple windows, ligatures, complex emoji, Kitty keyboard
support, Kitty graphics, shell integration, themes, and accessibility.

### Performance Track

This track runs across all releases:

- Profile CPU, allocations, frame times, and latency.
- Improve grid memory layout and incremental updates.
- Move frame preparation or rendering to a dedicated worker where supported and
  justified.
- Introduce specialized parsers or SIMD only when benchmarks identify them as
  limiting factors.
- Add sustained-output, large-grid, resize, and interactive-latency benchmarks.

## Acceptance Criteria for V1

- Launching the application starts the user's shell in a PTY.
- Printable keys, Enter, Backspace, Tab, arrows, and common control shortcuts
  reach the shell correctly.
- Ordinary shell prompts, command output, colors, cursor movement, clearing, and
  full-screen alternate-buffer applications render without crashes.
- Window resize updates both the visible grid and PTY dimensions.
- Continuous high-volume output keeps the UI responsive and memory bounded.
- Closing the window terminates or cleanly detaches from the child according to
  the documented policy; v1 will terminate and reap the child.
- Core tests and performance benchmarks run independently of the graphical app.

## Future Compatibility Rules

- Application features may depend on the core; the core never depends on the
  application.
- The renderer may consume terminal views; it never owns terminal semantics.
- Scrollback extends grid storage rather than changing parser contracts.
- Tabs and splits compose independent terminal sessions rather than introducing
  global terminal state.
- New protocols enter through parser/core actions and typed renderer data, not
  direct coupling between PTY bytes and GPU commands.
- Optimizations must preserve a reference path or tests that verify behavior.

