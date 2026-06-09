# Blocking Poll Reader Thread — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace busy-poll (`poll(timeout=0)` + `sleep(1ms)`) with blocking `poll([pty_fd, eventfd], -1)` on Linux, eliminating idle CPU usage.

**Architecture:** Add `as_raw_fd()` to `PtyTransport` trait. On Linux, create an eventfd at `Runtime::start()` for shutdown signaling. Reader loop blocks on `poll([pty_fd, eventfd], -1)` — wakes only on data or shutdown. Non-Linux path unchanged.

**Tech Stack:** Rust, libc (eventfd, poll), crossbeam_channel

---

### Task 1: Add `as_raw_fd()` to `PtyTransport` trait and implement for all types

**Files:**
- Modify: `crates/terminal-runtime/src/lib.rs` — trait definition + implementations

- [ ] **Step 1: Add `as_raw_fd()` to the trait definition**

In `crates/terminal-runtime/src/lib.rs`, find the `PtyTransport` trait (line ~16) and add the method:

```rust
use std::os::fd::RawFd;
```

If `RawFd` isn't already imported, add it to the imports. Then add to the trait:

```rust
pub trait PtyTransport: Read + Write + Send {
    fn try_read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn is_readable(&self) -> std::io::Result<bool>;
    fn mark_shutdown(&self);
    #[cfg(target_os = "linux")]
    fn as_raw_fd(&self) -> std::os::fd::RawFd;
}
```

- [ ] **Step 2: Implement `as_raw_fd()` for `File`**

In the `impl PtyTransport for std::fs::File` block (~line 22), add:

```rust
#[cfg(target_os = "linux")]
fn as_raw_fd(&self) -> std::os::fd::RawFd {
    self.as_raw_fd()
}
```

- [ ] **Step 3: Implement `as_raw_fd()` for `ShutdownFile`**

In the `impl PtyTransport for ShutdownFile` block (~line 150), add:

```rust
#[cfg(target_os = "linux")]
fn as_raw_fd(&self) -> std::os::fd::RawFd {
    self.file.as_raw_fd()
}
```

- [ ] **Step 4: Implement `as_raw_fd()` for `SharedTransport<T>`**

In `crates/terminal-runtime/src/worker.rs`, in the `impl<T: PtyTransport> PtyTransport for SharedTransport<T>` block (~line 29), add:

```rust
#[cfg(target_os = "linux")]
fn as_raw_fd(&self) -> std::os::fd::RawFd {
    self.0.lock().unwrap().as_raw_fd()
}
```

- [ ] **Step 5: Implement `as_raw_fd()` for `TestAdapter<T>`**

In `crates/terminal-runtime/src/lib.rs`, in the `impl<T: Read + Write + Send> PtyTransport for TestAdapter<T>` block (~line 221), add:

```rust
#[cfg(target_os = "linux")]
fn as_raw_fd(&self) -> std::os::fd::RawFd {
    -1
}
```

(TestAdapter never runs the blocking poll path since tests use `shutdown_fd: None`.)

- [ ] **Step 6: Verify compilation**

```bash
cargo build -p terminal-runtime 2>&1
```

Expected: compiles without errors.

- [ ] **Step 7: Commit**

```bash
git add crates/terminal-runtime/src/lib.rs crates/terminal-runtime/src/worker.rs
git commit -m "feat: add as_raw_fd() to PtyTransport trait"
```

---

### Task 2: Add `shutdown_fd` param to `spawn_reader()` and bifurcate `reader_loop()`

**Files:**
- Modify: `crates/terminal-runtime/src/worker.rs`

- [ ] **Step 1: Add `shutdown_fd` parameter to `spawn_reader()`**

Change the function signature (~line 43) to:

```rust
use std::os::fd::RawFd;

pub(crate) fn spawn_reader<T: PtyTransport + 'static>(
    transport: T,
    terminal: Arc<Mutex<Terminal>>,
    event_tx: Sender<RuntimeEvent>,
    input_tx: Sender<Vec<u8>>,
    shutdown_rx: Receiver<()>,
    config: &RuntimeConfig,
    #[cfg(target_os = "linux")] shutdown_fd: Option<RawFd>,
) -> JoinHandle<()> {
    let read_buffer_size = config.read_buffer_size;
    std::thread::spawn(move || {
        reader_loop(
            transport,
            terminal,
            event_tx,
            input_tx,
            shutdown_rx,
            read_buffer_size,
            #[cfg(target_os = "linux")]
            shutdown_fd,
        );
    })
}
```

- [ ] **Step 2: Add `shutdown_fd` to `reader_loop()` signature**

Add the parameter to the function signature (~line 64):

```rust
fn reader_loop<T: PtyTransport>(
    mut transport: T,
    terminal: Arc<Mutex<Terminal>>,
    event_tx: Sender<RuntimeEvent>,
    input_tx: Sender<Vec<u8>>,
    shutdown_rx: Receiver<()>,
    read_buffer_size: usize,
    #[cfg(target_os = "linux")] shutdown_fd: Option<std::os::fd::RawFd>,
) {
```

- [ ] **Step 3: Replace the loop body with bifurcated logic**

Replace the entire function body (lines 72-113) with:

```rust
    let mut buf = vec![0u8; read_buffer_size];

    #[cfg(target_os = "linux")]
    if let Some(shutdown_fd) = shutdown_fd {
        let pty_fd = transport.as_raw_fd();
        loop {
            let mut pollfds = [
                libc::pollfd { fd: pty_fd, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: shutdown_fd, events: libc::POLLIN, revents: 0 },
            ];
            match unsafe { libc::poll(pollfds.as_mut_ptr(), 2, -1) } {
                n if n > 0 => {
                    if pollfds[1].revents & libc::POLLIN != 0 {
                        break;
                    }
                    if pollfds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
                        break;
                    }
                    if pollfds[0].revents & libc::POLLIN == 0 {
                        continue;
                    }
                }
                _ => break,
            }

            match transport.try_read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let mut total = n;
                    loop {
                        if total >= read_buffer_size {
                            break;
                        }
                        match transport.try_read(&mut buf[total..]) {
                            Ok(0) => break,
                            Ok(m) => total += m,
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                            Err(_) => break,
                        }
                    }
                    let mut term = terminal.lock().unwrap();
                    term.process(&buf[..total]);
                    let responses = term.take_responses();
                    drop(term);
                    if !responses.is_empty() {
                        let _ = input_tx.try_send(responses);
                    }
                    if event_tx.try_send(RuntimeEvent::OutputProcessed).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    continue;
                }
                Err(_) => break,
            }
        }
        return;
    }

    // Non-Linux path (unchanged busy-poll)
    loop {
        if shutdown_rx.try_recv().is_ok() {
            break;
        }
        match transport.try_read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let mut total = n;
                loop {
                    if total >= read_buffer_size {
                        break;
                    }
                    match transport.try_read(&mut buf[total..]) {
                        Ok(0) => break,
                        Ok(m) => total += m,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => break,
                    }
                }
                let mut term = terminal.lock().unwrap();
                term.process(&buf[..total]);
                let responses = term.take_responses();
                drop(term);
                if !responses.is_empty() {
                    let _ = input_tx.try_send(responses);
                }
                if event_tx.try_send(RuntimeEvent::OutputProcessed).is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => break,
        }
    }
```

- [ ] **Step 4: Verify compilation**

```bash
cargo build -p terminal-runtime 2>&1
```

Expected: compiles without errors.

- [ ] **Step 5: Commit**

```bash
git add crates/terminal-runtime/src/worker.rs
git commit -m "feat: add blocking poll reader loop with eventfd on Linux"
```

---

### Task 3: Create eventfd in `Runtime::start()` and wire up shutdown

**Files:**
- Modify: `crates/terminal-runtime/src/lib.rs`

- [ ] **Step 1: Add `shutdown_fd` field to `Runtime` struct**

In the `Runtime` struct (~line 238), add:

```rust
#[cfg(target_os = "linux")]
shutdown_fd: Option<std::os::fd::RawFd>,
```

- [ ] **Step 2: Create eventfd in `Runtime::start()`**

In `Runtime::start()` (~line 250), after creating channels and before spawning threads, add:

```rust
#[cfg(target_os = "linux")]
let eventfd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK) };
```

Then update the `spawn_reader` call to pass `Some(eventfd)`:

```rust
#[cfg(target_os = "linux")]
let reader_handle = worker::spawn_reader(
    reader_transport,
    terminal,
    event_tx.clone(),
    input_tx.clone(),
    shutdown_rx.clone(),
    &config,
    Some(eventfd),
);
#[cfg(not(target_os = "linux"))]
let reader_handle = worker::spawn_reader(
    reader_transport,
    terminal,
    event_tx.clone(),
    input_tx.clone(),
    shutdown_rx.clone(),
    &config,
);
```

Keep the `transport_shutdown` closure unchanged (only sets AtomicBool). The eventfd write happens in `signal_shutdown()` / `shutdown()` below (Step 4).

Add `eventfd` to the `Runtime` return value:

```rust
Ok(Runtime {
    input_tx: Some(input_tx),
    event_rx,
    shutdown_tx,
    joins: vec![reader_handle, writer_handle, monitor_handle],
    transport_shutdown: Some(transport_shutdown),
    pty_child: Some(pty_child),
    #[cfg(target_os = "linux")]
    shutdown_fd: Some(eventfd),
})
```

- [ ] **Step 3: Update `start_for_test()` to pass `None`**

In `start_for_test()` (~line 301), update the `spawn_reader` call:

```rust
#[cfg(target_os = "linux")]
let reader_handle = worker::spawn_reader(
    reader_transport,
    terminal,
    event_tx,
    input_tx.clone(),
    shutdown_rx.clone(),
    &config,
    None,
);
#[cfg(not(target_os = "linux"))]
let reader_handle = worker::spawn_reader(
    reader_transport,
    terminal,
    event_tx,
    input_tx.clone(),
    shutdown_rx.clone(),
    &config,
);
```

Add `#[cfg(target_os = "linux")] shutdown_fd: None` to the `Runtime` construction.

- [ ] **Step 4: Update `signal_shutdown()` and `shutdown()` to close eventfd**

In `signal_shutdown()` (~line 361), after writing to the shutdown channel, add cleanup for the eventfd:

```rust
#[cfg(target_os = "linux")]
if let Some(fd) = self.shutdown_fd.take() {
    let val: u64 = 1;
    unsafe { libc::write(fd, &val as *const _ as *const libc::c_void, 8); }
    unsafe { libc::close(fd); }
}
```

In `shutdown()` (~line 375), same addition:

```rust
#[cfg(target_os = "linux")]
if let Some(fd) = self.shutdown_fd.take() {
    let val: u64 = 1;
    unsafe { libc::write(fd, &val as *const _ as *const libc::c_void, 8); }
    unsafe { libc::close(fd); }
}
```

- [ ] **Step 5: Verify full compilation**

```bash
cargo build -p terminal-runtime 2>&1
cargo build 2>&1
```

Expected: both compile without errors.

- [ ] **Step 6: Run all tests**

```bash
cargo test 2>&1
```

Expected: all tests pass, no hangs or timeouts.

- [ ] **Step 7: Run clippy**

```bash
cargo clippy --all-targets 2>&1
```

Expected: no new warnings.

- [ ] **Step 8: Commit**

```bash
git add crates/terminal-runtime/src/lib.rs
git commit -m "feat: wire eventfd shutdown into Runtime lifecycle"
```

---

### Task 4: Update optimization roadmap

**Files:**
- Modify: `docs/performance/optimization-roadmap.md`

- [ ] **Step 1: Update item #7 to reflect the new approach**

Change line 95-101 from:

```
### 7. io_uring en reader thread

**Referencia Ghostty:** `libxev` proactor con io_uring en Linux. Zero syscalls por I/O, submission queue polling.

- Reemplazar `poll() + read()` con `io_uring` (crate `io-uring` o `tokio-uring`)
- Soportar `epoll` como fallback
- **Archivo:** `crates/terminal-runtime/src/worker.rs`, `lib.rs`
```

To:

```
### 7. Blocking poll en reader thread ✅ DONE

**Referencia Ghostty:** `ReadThread.threadMainPosix()` — poll bloqueante con fd de shutdown. Ghostty explícitamente NO usa io_uring para reads de PTY ("empirically slower").

- Reemplazar busy-poll `poll(timeout=0) + sleep(1ms)` por `poll([pty_fd, eventfd], -1)` bloqueante
- eventfd como mecanismo de wakeup para shutdown
- Cero CPU en idle (antes: 1000 wakeups/sec)
- **Archivo:** `crates/terminal-runtime/src/worker.rs`, `lib.rs`
```

And update the summary table row:

```
| 7 | io_uring | Medio | Alto | Pending |
```

To:

```
| 7 | Blocking poll reader | Medio | Bajo | ✅ DONE |
```

- [ ] **Step 2: Commit**

```bash
git add docs/performance/optimization-roadmap.md
git commit -m "docs: update roadmap — io_uring re-evaluated as blocking poll"
```
