# V1 Performance Baseline

Recorded on the first passing build of the native terminal (Tasks 1-12 complete).
These numbers are the regression guard-rail; future changes should not degrade
below them without an explicit re-baseline.

## Machine

| Component        | Value                                                        |
| ---------------- | ------------------------------------------------------------ |
| CPU              | AMD Ryzen 7 7435HS (8 cores / 16 threads, up to 4554 MHz)   |
| GPU              | NVIDIA GeForce RTX 4050 Max-Q / Mobile (AD107M)             |
| Display backend  | wgpu (Vulkan)                                                |
| Compiler         | rustc 1.95.0 (59807616e 2026-04-14)                         |
| Build profile    | `bench` (optimized + debuginfo)                              |

## Benchmarks

### Parser throughput (`terminal-core`)

```
cargo bench -p terminal-core --bench parser
```

| Benchmark    | Time (median) | Throughput (967 B fixture) |
| ------------ | ------------- | -------------------------- |
| mixed_output | 16.788 us     | ~54.9 MiB/s                |

### Frame preparation (`terminal-renderer`)

```
cargo bench -p terminal-renderer --bench frame
```

| Benchmark            | Scenario                        | Time (median) |
| -------------------- | ------------------------------- | ------------- |
| full_frame_120x40    | 120 cols x 40 rows, all dirty   | 18.102 us     |
| dirty_frame_one_row  | 120 cols x 40 rows, 1 dirty row | 647.54 ns     |

## Compatibility smoke tests (manual)

These require a running GUI session and were **not executed** in this baseline
capture. They are documented here so that the next interactive session can
verify them against the baseline.

| Command                                                    | What it validates                         | Status    |
| ---------------------------------------------------------- | ----------------------------------------- | --------- |
| `printf '\033[38;2;10;200;120mtruecolor\033[0m\n'`        | SGR true-color (24-bit) rendering         | Untested  |
| `top`                                                      | Alternate-screen, cursor movement, scroll | Untested  |
| `vim -Nu NONE`                                             | Alternate-screen restore, full TTY input  | Untested  |

> Note: Alternate-screen save/restore (`\x1b[?1049h` / `\x1b[?1049l`) was
> added as part of this task with a core integration test
> (`alternate_screen_save_and_restore`). The automated test passes; the
> interactive scenarios above still need a display to confirm end-to-end.

## Display-backend validation

| Backend  | Command                                                      | Status   |
| -------- | ------------------------------------------------------------ | -------- |
| Wayland  | `WINIT_UNIX_BACKEND=wayland cargo run --release -p terminal-app`  | Untested |
| X11      | `WINIT_UNIX_BACKEND=x11 cargo run --release -p terminal-app`      | Untested |

Both backends require a GUI session. The build compiles successfully for both
targets (winit supports both at compile time).
