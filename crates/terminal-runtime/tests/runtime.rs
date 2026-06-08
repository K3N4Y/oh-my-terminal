use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use terminal_core::Terminal;
use terminal_runtime::{Runtime, RuntimeConfig, RuntimeError, RuntimeEvent};

#[cfg(target_os = "linux")]
use terminal_pty::{CommandSpec, PtySession, PtySize};

struct ScriptedTransport {
    chunks: Mutex<VecDeque<Vec<u8>>>,
    written: Mutex<Vec<Vec<u8>>>,
    is_blocking: bool,
}

impl ScriptedTransport {
    fn new(chunks: Vec<Vec<u8>>) -> Self {
        Self {
            chunks: Mutex::new(chunks.into()),
            written: Mutex::new(Vec::new()),
            is_blocking: false,
        }
    }

    fn blocking() -> Self {
        Self {
            chunks: Mutex::new(VecDeque::new()),
            written: Mutex::new(Vec::new()),
            is_blocking: true,
        }
    }
}

impl Read for ScriptedTransport {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(chunk) = self.chunks.lock().unwrap().pop_front() {
            let len = chunk.len().min(buf.len());
            buf[..len].copy_from_slice(&chunk[..len]);
            if len < chunk.len() {
                self.chunks
                    .lock()
                    .unwrap()
                    .push_front(chunk[len..].to_vec());
            }
            return Ok(len);
        }
        if self.is_blocking {
            std::thread::sleep(Duration::from_millis(10));
            return Ok(0);
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "no data",
        ))
    }
}

impl Write for ScriptedTransport {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.is_blocking {
            std::thread::sleep(Duration::from_millis(100));
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "blocked",
            ));
        }
        self.written.lock().unwrap().push(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn output_is_batched_into_runtime_events() {
    let transport = ScriptedTransport::new(vec![b"abc".to_vec(), b"def".to_vec()]);
    let terminal = Arc::new(Mutex::new(Terminal::new(24, 80)));
    let runtime = Runtime::start_for_test(
        transport,
        Arc::clone(&terminal),
        RuntimeConfig {
            output_capacity: 2,
            input_capacity: 2,
            read_buffer_size: 4096,
        },
    );
    let event = runtime.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(event, RuntimeEvent::OutputProcessed);
    let text = terminal.lock().unwrap().text();
    assert_eq!(text[0].chars().take(6).collect::<String>(), "abcdef");
}

#[test]
fn shutdown_is_idempotent_and_joins_workers() {
    let transport = ScriptedTransport::blocking();
    let terminal = Arc::new(Mutex::new(Terminal::new(24, 80)));
    let mut runtime = Runtime::start_for_test(transport, terminal, RuntimeConfig::default());
    runtime.shutdown().unwrap();
    runtime.shutdown().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn shutdown_terminates_long_running_child_without_hanging() {
    let pty = PtySession::spawn(
        CommandSpec::new("sleep").args(["3600"]),
        PtySize { rows: 24, cols: 80 },
    )
    .unwrap();
    let terminal = Arc::new(Mutex::new(Terminal::new(24, 80)));
    let mut runtime = Runtime::start(pty, terminal).unwrap();

    let start = Instant::now();
    runtime.shutdown().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "shutdown should not block waiting for a long-running child"
    );
}

#[test]
fn input_queue_returns_queue_full_when_capacity_exceeded() {
    let transport = ScriptedTransport::blocking();
    let terminal = Arc::new(Mutex::new(Terminal::new(24, 80)));
    let runtime = Runtime::start_for_test(
        transport,
        terminal,
        RuntimeConfig {
            output_capacity: 2,
            input_capacity: 1,
            read_buffer_size: 4096,
        },
    );
    std::thread::sleep(Duration::from_millis(50));
    let mut got_queue_full = false;
    for _ in 0..200 {
        let result = runtime.send_input(b"overflow".to_vec());
        if let Err(RuntimeError::QueueFull) = result {
            got_queue_full = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        got_queue_full,
        "expected QueueFull error when input capacity exceeded"
    );
}
