use std::io::{Read, Write};
use std::os::fd::RawFd;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use terminal_core::Terminal;

use crate::{PtyTransport, RuntimeConfig, RuntimeEvent};

pub(crate) struct SharedTransport<T>(pub(crate) Arc<Mutex<T>>);

impl<T: Read> Read for SharedTransport<T> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().read(buf)
    }
}

impl<T: Write> Write for SharedTransport<T> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

impl<T: PtyTransport> PtyTransport for SharedTransport<T> {
    fn try_read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().try_read(buf)
    }

    fn mark_shutdown(&self) {
        self.0.lock().unwrap().mark_shutdown()
    }

    #[cfg(target_os = "linux")]
    fn as_raw_fd(&self) -> RawFd {
        self.0.lock().unwrap().as_raw_fd()
    }
}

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

fn reader_loop<T: PtyTransport>(
    mut transport: T,
    terminal: Arc<Mutex<Terminal>>,
    event_tx: Sender<RuntimeEvent>,
    input_tx: Sender<Vec<u8>>,
    shutdown_rx: Receiver<()>,
    read_buffer_size: usize,
    #[cfg(target_os = "linux")] shutdown_fd: Option<std::os::fd::RawFd>,
) {
    let mut buf = vec![0u8; read_buffer_size];

    #[cfg(target_os = "linux")]
    if let Some(shutdown_fd) = shutdown_fd {
        let pty_fd = transport.as_raw_fd();
        loop {
            let mut pollfds = [
                libc::pollfd {
                    fd: pty_fd,
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: shutdown_fd,
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            match unsafe { libc::poll(pollfds.as_mut_ptr(), 2, -1) } {
                n if n > 0 => {
                    if pollfds[1].revents & libc::POLLIN != 0 {
                        break;
                    }
                    if pollfds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLRDHUP) != 0 {
                        break;
                    }
                    if pollfds[0].revents & libc::POLLIN == 0 {
                        continue;
                    }
                }
                0 => continue,
                _ => {
                    let err = std::io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    break;
                }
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
                    let events = term.take_events();
                    let should_redraw = term.take_redraw_request();
                    drop(term);
                    if !responses.is_empty() {
                        let _ = input_tx.try_send(responses);
                    }
                    // Enqueue the redraw signal before the host events so a burst of OSC
                    // events can't starve it out of the bounded channel and freeze the view.
                    if !send_runtime_events(&event_tx, &shutdown_rx, should_redraw, events) {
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

    // Non-Linux path (unchanged busy-poll — falls through when shutdown_fd is None)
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
                let events = term.take_events();
                let should_redraw = term.take_redraw_request();
                drop(term);
                if !responses.is_empty() {
                    let _ = input_tx.try_send(responses);
                }
                // Enqueue the redraw signal before the host events so a burst of OSC
                // events can't starve it out of the bounded channel and freeze the view.
                if !send_runtime_events(&event_tx, &shutdown_rx, should_redraw, events) {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => break,
        }
    }
}

fn send_runtime_events(
    event_tx: &Sender<RuntimeEvent>,
    shutdown_rx: &Receiver<()>,
    should_redraw: bool,
    events: Vec<terminal_core::TerminalEvent>,
) -> bool {
    if should_redraw {
        match event_tx.try_send(RuntimeEvent::OutputProcessed) {
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => return false,
            _ => {}
        }
    }

    for event in events {
        if !send_runtime_event(event_tx, shutdown_rx, RuntimeEvent::Terminal(event)) {
            return false;
        }
    }

    true
}

fn send_runtime_event(
    event_tx: &Sender<RuntimeEvent>,
    shutdown_rx: &Receiver<()>,
    mut event: RuntimeEvent,
) -> bool {
    loop {
        match event_tx.send_timeout(event, Duration::from_millis(50)) {
            Ok(()) => return true,
            Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => return false,
            Err(crossbeam_channel::SendTimeoutError::Timeout(returned_event)) => {
                if shutdown_rx.try_recv().is_ok() {
                    return false;
                }
                event = returned_event;
            }
        }
    }
}

pub(crate) fn spawn_writer<T: Write + Send + 'static>(
    transport: T,
    input_rx: Receiver<Vec<u8>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        writer_loop(transport, input_rx);
    })
}

fn writer_loop<T: Write>(mut transport: T, input_rx: Receiver<Vec<u8>>) {
    for bytes in input_rx {
        if transport.write_all(&bytes).is_err() {
            break;
        }
    }
}
