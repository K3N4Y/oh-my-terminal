# Blocking Poll Reader Thread

**Date:** 2025-06-08
**Optimization:** #7 — io_uring en reader thread (re-evaluada)
**Reference:** Ghostty `src/termio/Exec.zig` — `ReadThread.threadMainPosix()`

## Motivation

Research revela que Ghostty **no usa io_uring para reads de PTY** — lo documenta como *"empirically slower than poll+read for small PTY reads"*. La mejora real es cambiar el busy-poll actual (`poll(timeout=0)` + `sleep(1ms)`) por un poll bloqueante con fd de shutdown (como Ghostty).

## Current State

Reader loop en `crates/terminal-runtime/src/worker.rs:64-113`:

```
loop {
    shutdown_rx.try_recv()?         // check channel each iteration
    try_read() → poll(0ms) + read   // non-blocking poll
    if WouldBlock → sleep(1ms)      // busy-wait in idle
    if data → greedy drain + process
}
```

Problema: en idle, el reader se despierta cada 1ms para un poll que falla. CPU desperdiciada.

## Target State

Reader loop estilo Ghostty (Linux):

```
loop {
    poll([pty_fd, eventfd], -1)     // blocking hasta datos o shutdown
    if eventfd ready → break
    if pty ready → greedy read + process (igual que ahora)
}
```

Cero CPU en idle. El eventfd reemplaza el shutdown channel para este path.

## Changes

### 1. Trait `PtyTransport` — nuevo metodo

```rust
fn as_raw_fd(&self) -> RawFd;
```

Implementado en: `File`, `ShutdownFile`, `SharedTransport<T>`, `TestAdapter<T>`.

**Archivo:** `crates/terminal-runtime/src/lib.rs`

### 2. `Runtime` — eventfd lifecycle

**`start()` (Linux):**
- Crear eventfd: `libc::eventfd(0, libc::EFD_NONBLOCK)`
- Pasarlo a `spawn_reader()` como `shutdown_fd: RawFd`
- Guardarlo en `Runtime.shutdown_fd: Option<RawFd>`
- La closure `transport_shutdown` escribe `1u64` al eventfd

**`signal_shutdown()` y `shutdown()`:**
- Escribir `1u64` al eventfd (despierta el poll)
- Cerrar el fd: `unsafe { libc::close(fd) }`

**`start_for_test()`:** Sin cambios (no usa eventfd).

### 3. `worker.rs` — reader loop bifurcado

**`spawn_reader()`:** Recibe `shutdown_fd: RawFd` en Linux (cfg-guarded).

**`reader_loop()`:**
- **Linux path:** poll bloqueante con dos fds. `poll([pty_fd, eventfd], 2, -1)`. Reemplaza `shutdown_rx.try_recv()` + `sleep(1ms)`.
- **Non-Linux path:** Sin cambios, mantiene el busy-poll actual.

### 4. Greedy inner loop

Sin cambios. El greedy drain post-poll sigue usando `try_read()` (non-blocking). `ShutdownFile::AtomicBool` se mantiene para interrumpir reads stuck en el inner loop durante shutdown.

## Race Conditions

- **Shutdown durante greedy read:** `ShutdownFile` intercepta el `read()` con `AtomicBool` → `Ok(0)` → inner loop breaks → next `poll([pty_fd, eventfd], -1)` devuelve inmediatamente por eventfd ya escrito → outer loop breaks.
- **Shutdown antes del primer poll:** El eventfd ya tiene `1u64` escrito → primer poll devuelve inmediatamente → break.
- **Ambos fds listos simultaneamente:** Se revisa eventfd primero (prioridad shutdown).

## Files Modified

| File | Change |
|------|--------|
| `crates/terminal-runtime/src/lib.rs` | `as_raw_fd()` en trait + impls. eventfd en `start()`, `signal_shutdown()`, `shutdown()`. Campo `shutdown_fd`. |
| `crates/terminal-runtime/src/worker.rs` | `spawn_reader()` recibe `shutdown_fd`. `reader_loop()` bifurcado Linux/other. |
| `crates/terminal-runtime/Cargo.toml` | `libc` ya es dependency existente. |

## What Does NOT Change

- Writer thread
- Monitor thread
- `crossbeam_channel` usage (se mantiene para non-Linux y para `input_tx`/`event_tx`)
- `ShutdownFile` wrapper (util para inner loop durante shutdown)
- Tests (`start_for_test` sin cambios)
- Procesamiento de bytes, parseo, frame building — idéntico

## Verification

- `cargo test` pasa completo
- `cargo clippy` sin warnings nuevos
- Comportamiento de shutdown: el terminal cierra limpiamente, sin threads colgados
