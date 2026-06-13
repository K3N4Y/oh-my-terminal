# Architecture

Oh My Terminal is a native, GPU-rendered Linux terminal emulator built as a
Rust workspace. This document describes the crate boundaries, data flow,
concurrency model, and rendering pipeline as of v0.1.0.

## Workspace Crates

```
crates/
  terminal-app/         Application shell, winit event loop, pane management
  terminal-runtime/     Multi-threaded PTY I/O (reader/writer/monitor workers)
  terminal-pty/         PTY lifecycle: openpty, fork/exec, resize, reap
  terminal-core/        VT parser, grid, screen, scrollback, styles, selection
  terminal-font/        Font discovery, glyph rasterization, atlas allocation
  terminal-renderer/    wgpu GPU rendering, shaders, frame preparation
```

### Dependency Graph

```
terminal-core (zero internal deps)
    ↑
terminal-font     terminal-pty
    ↑                ↑
terminal-renderer  terminal-runtime (depends on core + pty)
    ↑                   ↑
        terminal-app (depends on everything)
```

**Invariant:** Application features depend on the core; the core never depends on
the application. The renderer consumes immutable terminal views; it never owns
terminal semantics.

## Crate Responsibilities

### `terminal-core` — Terminal Semantics

Owns all terminal state and VT/xterm emulation. No OS or GPU resources.

- State machine: `Terminal` struct wrapping `Screen` (grid + styles) and parser.
- **Dual-path parser:** SIMD fast-path for plain ASCII text (via `memchr`) plus a
  CSI fast-path that intercepts simple control sequences (`ESC [ params letter`)
  before the `vte` parser. Full `vte::Perform` implementation handles complex
  sequences (OSC, DCS, intermediates, private modes).
- **Grid:** `Vec<Row>` where each `Row` is `Vec<Cell>`. Dirty tracking at row
  granularity (`Vec<bool>`).
- **Cell:** Compact 8-byte representation using a deduplicated `StyleTable`
  (open-addressing + Robin Hood hashing, ref-counted `u16` handles).
  ```
  struct Cell { character: char, style_id: u16, flags: CellFlags }
  // 8 bytes (down from 16 bytes with inlined Style)
  ```
- **Scrollback:** Doubly-linked list of 256-row `Page` allocations, 10K rows
  default. O(1) append via paged allocation.
- **Selection:** Linear selection with anchor + head in absolute logical
  coordinates; copy-on-select to primary clipboard.
- **URL detection:** Scans visible text for `http://`, `https://`, `ftp://`,
  `file://`, `www.` prefixes; produces clickable spans.

Key types: `Terminal`, `Screen`, `Grid`, `Cell`, `Style`, `StyleTable`,
`ScrollbackBuffer`, `Selection`, `Links`.

### `terminal-pty` — PTY Lifecycle

Owns Linux PTY and child-process lifecycle. Linux-only via `nix` + `libc`.

- `openpty()` → `fork()`/`exec()` with `setsid` for controlling terminal.
- Sets `TERM=xterm-256color`, `COLORTERM=truecolor`.
- Configurable working directory via OSC 7 tracking.
- `SIGWINCH` resize notification via `TIOCSWINSZ`.
- Graceful shutdown: `SIGTERM` → 250ms wait → `SIGKILL`.
- Exit code captured and reported to runtime.

### `terminal-font` — Font System

Owns font discovery, glyph rasterization, and atlas management.

- System font discovery via `fontdb` with monospace fallback chain.
- Glyph rasterization via `swash` with alpha rendering.
- 4-face family: normal, bold, italic, bold+italic.
- Shelf-based atlas allocator (1024x1024 default) with LRU glyph cache.
- Incremental dirty region tracking for GPU atlas uploads.
- Replacement glyph fallback when atlas is full.

### `terminal-renderer` — GPU Rendering

Owns all `wgpu` resources: device, queue, surface, pipelines, buffers, textures.

**Three render passes per frame:**
1. **Panel chrome** — Rounded rectangle SDF for pane borders.
2. **Backgrounds** — Cell background colors and cursor overlay.
3. **Glyphs** — Textured quads referencing the glyph atlas.

**Instance-based rendering:** One draw call per pass using instanced quads.
Frame builder caches per-row data; only dirty rows are rebuilt each frame.

**WGSL shaders** with sRGB-to-linear correction for correct alpha blending.
Dynamic GPU buffer resizing (powers of two). Background color culling skips
default-bg cells.

Key types: `Renderer`, `FrameBuilder`, `Gpu`, `Palette`.

### `terminal-runtime` — I/O Workers

Owns thread lifetime, channel topology, and backpressure.

**Three worker threads:**
- **Reader:** Blocking `poll()` on PTY fd + eventfd for shutdown. Processes
  bytes through `terminal.process()` directly (parser lives in reader thread).
  Sends `OutputProcessed` signal to main thread.
- **Writer:** Drains bounded write queue, writes stdin bytes to PTY.
- **Monitor:** `waitpid()` for child exit, signals main thread on exit.

**Channels:** Bounded `crossbeam_channel` for input and output. `eventfd`-based
shutdown signaling enables zero-CPU idle (blocking poll).

### `terminal-app` — Application Shell

Owns `winit` event loop, window, pane layout, input handling, and config.

- **Tabs:** Each tab owns an independent "dwindle" layout tree and its own panes;
  only the active tab renders. A tab bar (a strip across the top) is shown when
  more than one tab exists. Background tabs keep their PTYs drained so their
  programs never block on a full pipe; only rendering is gated to the active tab.
- **Layout:** Hyprland-style "dwindle" binary tree split, per tab. Max 8 panes per
  tab. Auto-flips split axis based on aspect ratio.
- **Per-pane state:** Independent `Terminal`, PTY, frame builder, selection.
- **Keyboard:** Ctrl+Shift+Enter (split), Ctrl+Shift+J (cycle pane focus),
  Ctrl+Shift+W (close pane), Ctrl+Shift+C (copy selection); Ctrl+Shift+T (new tab),
  Ctrl+Tab / Ctrl+Shift+Tab (next / previous tab), Ctrl+Shift+1–9 (go to tab),
  Ctrl+Shift+F (scrollback search).
  Rebindable via the `[keybindings]` config table (see Configuration).
- **Search:** Ctrl+Shift+F opens a floating bar on the focused pane and searches
  the whole buffer (scrollback + screen, case-insensitive, finds matches across
  soft-wrapped lines). All matches are tinted, the focused one highlighted;
  Enter walks toward older output, Shift+Enter / the arrow keys the other way,
  scrolling the match into view. Escape closes; results refresh live as output
  arrives. While the bar is open, unbound keys edit the query instead of
  reaching the PTY.
- **Mouse:** Click-to-focus, left-drag selection, middle-click paste (primary),
  scroll wheel and PageUp/PageDown for scrollback. On the tab bar: left-click to
  switch tabs, middle-click to close a tab.
- **Clipboard:** `wl-copy`/`wl-paste` (Wayland) with `xclip` fallback (X11).
- **Config:** TOML at `~/.config/oh-my-terminal/config.toml`. Font family/size,
  16 ANSI colors, fg/bg/cursor/selection colors, window blur/opacity,
  pane chrome (gap, radius, border).

Key types: `Pane`, `Layout`, `Config`, `WindowChrome`, `Geometry`.

## Data Flow

### Output (PTY → Screen)

```
shell → PTY reader thread (blocking poll)
      → terminal.process() (parser runs here)
      → OutputProcessed signal → main thread
      → FrameBuilder reads immutable Terminal view
      → GPU render pass
```

### Input (Keyboard → Shell)

```
winit keyboard event → input encoder
                     → bounded write queue
                     → PTY writer thread → shell
```

### Resize

```
window pixels → font cell metrics → rows/columns
              → terminal.resize() + PTY TIOCSWINSZ
              → full frame rebuild
```

## Concurrency Model

- PTY reader owns its fd and reusable read buffer.
- PTY writer owns serialized writes.
- Exactly one owner mutates `Terminal` (via `Arc<Mutex<Terminal>>`).
- Rendering receives a stable immutable view for each frame.
- GPU resources remain on the main thread (`winit` constraint).
- Shutdown uses cancellation + channel closure; all workers joined.

## Rendering Pipeline

```
FrameBuilder::prepare()
  ├── For each visible row:
  │     ├── If row is clean and cached → reuse cache
  │     └── If row is dirty → rebuild:
  │           ├── Emit background instances (skip default bg)
  │           ├── Emit glyph instances (rasterize if not in atlas)
  │           └── Apply selection highlight overlay
  ├── Cursor: block (recolor underlying glyph), underline, or beam
  └── Panel chrome: rounded rect SDF quads per pane

GPU passes (in order):
  1. Chrome pass  → WGSL SDF rounded rectangles
  2. Background pass → colored quads per cell
  3. Glyph pass  → textured quads with atlas UV coordinates
```

### Dirty Tracking

Rows are marked dirty on any mutation (character write, erase, scroll, style
change, selection change). Frame builder caches per-row instance ranges.
On resize or viewport scroll, all rows are marked dirty and cache is
invalidated.

## Configuration

Path: `~/.config/oh-my-terminal/config.toml`
Format: TOML with graceful degradation (every field falls back to Nord defaults).

```toml
font-family = "Fira Code"
font-size = 14

[palette]
foreground = "#D8DEE9"
background = "#2E3440"
# ... 16 ANSI colors ...

[window]
opacity = 0.95
blur = true

[pane]
gap = 4
radius = 8
border-width = 2
border-color = "#81A1C1"

[keybindings]
"ctrl+shift+v" = "paste"    # add a familiar paste shortcut
"ctrl+shift+c" = "unbind"   # free Ctrl+Shift+C for the shell

[shell-integration]
mode = "detect"   # detect (default) | off | bash | zsh | fish | nushell
cursor = true     # bar cursor at the prompt, block while a command runs
title = true      # set the title to the working directory at each prompt
sudo = false      # wrap `sudo` to preserve TERM/COLORTERM across its env scrub
ssh-env = false   # wrap `ssh` to forward COLORTERM + terminal identification
```

### Keybindings

The optional `[keybindings]` table rebinds keyboard shortcuts. Each entry maps a
chord string to an action name; entries are merged onto the defaults, so you only
declare what you want to change.

**Chord syntax** — `+`-separated, case-insensitive, with modifiers first and
exactly one key last (e.g. `"ctrl+shift+c"`, `"pageup"`). Whitespace is not
trimmed, so do not pad the `+` separators.

- Modifiers: `ctrl`/`control`, `shift`, `alt`/`opt`/`option`,
  `super`/`cmd`/`logo`.
- Key: a single character (`c`, `v`, ...) or a named key — `enter`/`return`,
  `tab`, `space`, `insert`, `delete`, `backspace`, `escape`/`esc`, `home`, `end`,
  `pageup`, `pagedown`, `up`/`down`/`left`/`right`, `f1`–`f12`.

Modifier matching is **exact**: `"ctrl+shift+c"` does not fire if Alt is also
held.

**Actions** — `split`, `cycle_focus`, `close_pane`, `copy`, `paste`, `search`,
`scroll_page_up`, `scroll_page_down`, `prev_prompt`, `next_prompt`, `new_tab`,
`next_tab`, `prev_tab`, `close_tab`, and `go_to_tab_1`–`go_to_tab_9`. The special
value `unbind` (or `none`) removes a binding.

`prev_prompt` / `next_prompt` scroll the viewport between shell-prompt marks
emitted by shell integration (OSC 133, see below); they are no-ops until a prompt
has been marked.

`close_tab` (close the whole focused tab) has no default chord — bind it yourself
if you want one. Closing a pane with `close_pane` collapses its tab when it was the
tab's last pane; closing the last pane of the last tab quits.

**Default bindings:**

| Chord              | Action             |
| ------------------ | ------------------ |
| `ctrl+shift+enter` | `split`            |
| `ctrl+tab`         | `next_tab`         |
| `ctrl+shift+tab`   | `prev_tab`         |
| `ctrl+shift+j`     | `cycle_focus`      |
| `ctrl+shift+t`     | `new_tab`          |
| `ctrl+shift+w`     | `close_pane`       |
| `ctrl+shift+c`     | `copy`             |
| `ctrl+shift+f`     | `search`           |
| `ctrl+shift+up`    | `prev_prompt`      |
| `ctrl+shift+down`  | `next_prompt`      |
| `shift+insert`     | `paste`            |
| `pageup`           | `scroll_page_up`   |
| `pagedown`         | `scroll_page_down` |
| `ctrl+shift+1`–`9` | `go_to_tab_1`–`9`  |

Invalid chords and unknown actions are ignored with a warning; the remaining
entries and the untouched defaults still apply.

## Shell Integration (OSC 133)

The optional `[shell-integration]` table auto-wires the launched shell to emit
OSC 133 semantic-prompt marks (plus OSC 7 cwd, bar-cursor, title, and `sudo`/`ssh`
wrappers), with no edit to the user's dotfiles. It is **on by default** (`mode =
"detect"`) and **fails open**: an unrecognized shell, a write failure, or
`mode = "off"` leaves the shell command untouched.

**Injection** (`terminal_app::shell_integration`, mirroring Ghostty/Kitty). At
startup the embedded scripts are materialized to
`~/.local/share/oh-my-terminal/shell-integration/`; each spawned shell is then
pointed at them via environment (and, for bash, one argument):

| Shell | Mechanism |
| ----- | --------- |
| bash | `--posix` + `ENV=…/bash/omt.bash`. POSIX mode skips the normal startup files, so the script runs first and then *replays* bash's real startup (sourcing `~/.bashrc` / profiles in order) — nothing the user configured is clobbered. |
| zsh | `ZDOTDIR` is pointed at `…/zsh`; the injected `.zshenv` restores the real `ZDOTDIR`, sources the user's `.zshenv`, and defers hook install until after their `.zshrc`. |
| fish | `…/shell-integration` is prepended to `XDG_DATA_DIRS`; fish auto-loads `fish/vendor_conf.d/*.fish`. |
| nushell | Same `XDG_DATA_DIRS` prepend; nu auto-loads `nushell/vendor/autoload/*.nu`. Best-effort: a config that replaces `$env.config` wholesale drops the hooks. |

**Marks.** `OSC 133;A` (prompt start) and `;C` (output start) tag the cursor's
row via a `Row::prompt` field that rides into scrollback like `wrapped`.
`Terminal::scroll_to_{prev,next}_prompt` move the viewport between `A` rows
(`prev_prompt` / `next_prompt` actions). `;B` and `;D` are recognized no-ops.

**Features** (`OMT_SHELL_FEATURES`, comma list): `cursor` (bar at prompt, default
on), `title` (cwd in title, on), `sudo` (wrap `sudo` with
`--preserve-env=TERM,COLORTERM,…`, off), `ssh-env` (wrap `ssh` with `SendEnv` for
COLORTERM / `TERM_PROGRAM*`, off). Since `TERM=xterm-256color` is installed
everywhere, no remote terminfo install is needed for sudo/ssh.

## Protocol Support

### Implemented
- SGR attributes: bold, italic, underline, inverse, 24-bit true color, 256-color
- Cursor styles: block, underline, beam (DECSCUSR) with blink
- Mouse modes: X10, button-event, any-event tracking (SGR encoding)
- Keyboard: legacy, CSI u (kitty), ModifyOtherKeys
- Bracketed paste, focus reporting, synchronized output (DEC 2026)
- OSC 0/2 (title), OSC 7 (working directory), OSC 52 (clipboard)
- OSC 133 (semantic prompts): `A`/`C` mark prompt/output rows for jump-to-prompt
- Alternate screen, scroll regions, insert/delete chars/lines
- Reflow on resize for soft-wrapped lines

### Not Yet Implemented
- OSC 8 (explicit hyperlinks)
- Sixel / kitty image protocol
- DEC Special Graphics (line-drawing characters)
- CSI subparameters
- OSC 9/777 (notifications)

## Testing

| Crate | Test file | Focus |
|-------|-----------|-------|
| `terminal-core` | `tests/terminal_sequences.rs` | ~150 VT/ANSI parsing tests |
| `terminal-app` | `tests/input.rs` | ~90 keyboard/mouse encoding tests |
| `terminal-runtime` | `tests/runtime.rs` | ~15 async worker tests |
| `terminal-renderer` | `tests/frame.rs` | ~12 frame preparation tests |
| `terminal-font` | `tests/font_system.rs` | ~8 atlas/glyph tests |
| `terminal-pty` | `tests/pty_session.rs` | ~3 PTY lifecycle tests |

**Benchmarks:** Parser throughput (`terminal-core`) and frame preparation
(`terminal-renderer`) via Criterion.

## Performance Baseline

Measured on AMD Ryzen 7 7435HS with RTX 4050:

| Metric | Value |
|--------|-------|
| Parser throughput | ~54.9 MiB/s (mixed output) |
| Full frame preparation | ~18 µs |
| Dirty row preparation | ~648 ns |

See `docs/performance/v1-baseline.md` for details and
`docs/performance/optimization-roadmap.md` for pending optimizations.

## Development Commands

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench --workspace --no-run
cargo run -p terminal-app
cargo build --release -p terminal-app
```

## Design Principles

1. **Separation of concerns:** Core knows nothing about rendering; renderer knows
   nothing about VT parsing; app orchestrates but never mutates terminal state
   directly.
2. **Bounded memory:** All queues are bounded. Scrollback is capped. Atlas is
   fixed-size with fallback.
3. **Dirty-first rendering:** Only changed rows generate GPU work. Full rebuilds
   only on resize or recovery.
4. **Zero-CPU idle:** Blocking poll with eventfd wakeup — no busy-waiting.
5. **Pinned dependencies:** All deps use exact versions to avoid surprise
   breakage.
6. **Graceful degradation:** Config parse failures fall back to Nord defaults.
   Font fallback chain reaches any monospace available. Atlas full → replacement
   glyph.
