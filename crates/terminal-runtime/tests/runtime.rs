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
    let wakeup: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
    let mut runtime = Runtime::start(pty, terminal, wakeup).unwrap();

    let start = Instant::now();
    runtime.shutdown().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "shutdown should not block waiting for a long-running child"
    );
}

#[test]
fn try_send_input_returns_queue_full_when_capacity_exceeded() {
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
        let result = runtime.try_send_input(b"overflow".to_vec());
        if let Err(RuntimeError::QueueFull) = result {
            got_queue_full = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        got_queue_full,
        "expected QueueFull error from non-blocking input send when input capacity exceeded"
    );
}

#[test]
fn send_input_waits_for_temporarily_backpressured_queue() {
    struct TemporarilyBackpressuredTransport {
        written: Arc<Mutex<Vec<Vec<u8>>>>,
        first_write_delay: Duration,
    }

    impl Read for TemporarilyBackpressuredTransport {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "no data",
            ))
        }
    }

    impl Write for TemporarilyBackpressuredTransport {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let is_first_write = self.written.lock().unwrap().is_empty();
            if is_first_write {
                std::thread::sleep(self.first_write_delay);
            }
            self.written.lock().unwrap().push(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let written = Arc::new(Mutex::new(Vec::new()));
    let transport = TemporarilyBackpressuredTransport {
        written: Arc::clone(&written),
        first_write_delay: Duration::from_millis(100),
    };
    let terminal = Arc::new(Mutex::new(Terminal::new(24, 80)));
    let mut runtime = Runtime::start_for_test(
        transport,
        terminal,
        RuntimeConfig {
            output_capacity: 2,
            input_capacity: 1,
            read_buffer_size: 4096,
        },
    );

    runtime.send_input(b"first".to_vec()).unwrap();
    std::thread::sleep(Duration::from_millis(10));
    runtime.send_input(b"second".to_vec()).unwrap();

    let start = Instant::now();
    runtime.send_input(b"third".to_vec()).unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "send_input should wait for temporary capacity, not block indefinitely"
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if written.lock().unwrap().len() >= 3 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for input writes"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    assert_eq!(
        *written.lock().unwrap(),
        vec![b"first".to_vec(), b"second".to_vec(), b"third".to_vec()]
    );
    runtime.shutdown().unwrap();
}

#[test]
fn terminal_side_effect_event_waits_for_event_queue_capacity() {
    // Split the printable byte from the OSC sequence so the first read produces
    // OutputProcessed and fills the bounded event queue before the side-effect event.
    let transport = ScriptedTransport::new(vec![b"x".to_vec(), b"\x1b]2;hello\x07".to_vec()]);
    let terminal = Arc::new(Mutex::new(Terminal::new(24, 80)));
    let runtime = Runtime::start_for_test(
        transport,
        Arc::clone(&terminal),
        RuntimeConfig {
            output_capacity: 1,
            input_capacity: 1,
            read_buffer_size: 4096,
        },
    );

    assert_eq!(
        runtime.recv_timeout(Duration::from_secs(2)).unwrap(),
        RuntimeEvent::OutputProcessed
    );
    for _ in 0..200 {
        if terminal.lock().unwrap().title() == Some("hello") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(terminal.lock().unwrap().title(), Some("hello"));
    assert_eq!(
        runtime.recv_timeout(Duration::from_secs(2)).unwrap(),
        RuntimeEvent::Terminal(terminal_core::TerminalEvent::SetTitle("hello".to_string()))
    );
}

#[test]
fn reader_survives_event_queue_backpressure() {
    // When the event channel is full, the reader must NOT exit.
    // It should coalesce/discard OutputProcessed events and keep reading.
    let chunk_count = 20;
    let mut chunks: Vec<Vec<u8>> = Vec::with_capacity(chunk_count);
    for i in 0..chunk_count {
        chunks.push(format!("chunk{i}\r\n").into_bytes());
    }
    let total_bytes: usize = chunks.iter().map(|c| c.len()).sum();

    let transport = ScriptedTransport::new(chunks);
    let terminal = Arc::new(Mutex::new(Terminal::new(24, 80)));
    let config = RuntimeConfig {
        output_capacity: 1, // force backpressure
        input_capacity: 1,
        read_buffer_size: 4096,
    };
    let runtime = Runtime::start_for_test(transport, terminal.clone(), config);

    // Drain events until we time out — proving the reader didn't exit early.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut event_count = 0;
    loop {
        match runtime.recv_timeout(Duration::from_millis(50)) {
            Ok(RuntimeEvent::OutputProcessed) => event_count += 1,
            Err(RuntimeError::Timeout) => break,
            other => panic!("unexpected event: {:?}", other),
        }
        if Instant::now() > deadline {
            break;
        }
    }
    assert!(
        event_count >= 1,
        "reader survived backpressure and produced events (got {event_count})"
    );

    let text = terminal.lock().unwrap().text();
    let chars: String = text.iter().flat_map(|row| row.chars()).collect();
    // All chunks except the last newline's trailing whitespace should be present.
    assert!(
        chars.contains("chunk0"),
        "terminal should contain data from all chunks, but got: {chars}"
    );
    assert!(
        chars.contains("chunk19"),
        "terminal should contain data from all chunks, last chunk missing: {chars}"
    );

    // Prove we haven't lost half the data.
    // \r\n bytes are terminal control chars, not visible text.
    // Count significant (non-control) bytes: total minus \r\n pairs.
    let control_bytes = chunk_count * 2; // \r\n per chunk
    let significant_bytes = total_bytes.saturating_sub(control_bytes);
    let non_space: String = chars.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        non_space.len() >= significant_bytes,
        "only {}/{} significant bytes preserved ({non_space})",
        non_space.len(),
        significant_bytes,
    );
}
