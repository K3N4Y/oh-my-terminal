mod worker;

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, bounded};

#[cfg(target_os = "linux")]
use terminal_pty::{PtyChild, PtySession};

pub trait PtyTransport: Read + Write + Send {
    fn try_read(&mut self, buf: &mut [u8]) -> std::io::Result<usize>;
    fn is_readable(&self) -> std::io::Result<bool>;
    fn mark_shutdown(&self);
    #[cfg(target_os = "linux")]
    fn as_raw_fd(&self) -> RawFd;
}

impl PtyTransport for std::fs::File {
    fn try_read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut pollfd = libc::pollfd {
            fd: AsRawFd::as_raw_fd(self),
            events: libc::POLLIN,
            revents: 0,
        };
        let ret = unsafe { libc::poll(&mut pollfd, 1, 0) };
        if ret == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "no data",
            ));
        }
        if ret < 0 {
            return Err(std::io::Error::last_os_error());
        }
        self.read(buf)
    }

    fn is_readable(&self) -> std::io::Result<bool> {
        let mut pollfd = libc::pollfd {
            fd: AsRawFd::as_raw_fd(self),
            events: libc::POLLIN,
            revents: 0,
        };
        let ret = unsafe { libc::poll(&mut pollfd, 1, 0) };
        if ret == 0 {
            Ok(false)
        } else if ret > 0 {
            Ok(true)
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    fn mark_shutdown(&self) {}

    #[cfg(target_os = "linux")]
    fn as_raw_fd(&self) -> RawFd {
        AsRawFd::as_raw_fd(self)
    }
}

#[derive(Debug)]
pub enum RuntimeEvent {
    OutputProcessed,
    ChildExited(ExitStatus),
    Fatal(RuntimeError),
}

impl PartialEq for RuntimeEvent {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (RuntimeEvent::OutputProcessed, RuntimeEvent::OutputProcessed) => true,
            (RuntimeEvent::ChildExited(a), RuntimeEvent::ChildExited(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for RuntimeEvent {}

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub output_capacity: usize,
    pub input_capacity: usize,
    pub read_buffer_size: usize,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            output_capacity: 256,
            input_capacity: 256,
            read_buffer_size: 65536,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("queue is full")]
    QueueFull,
    #[error("channel closed")]
    ChannelClosed,
    #[error("receive timed out")]
    Timeout,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("thread panicked")]
    ThreadPanic,
    #[error("PTY error: {0}")]
    Pty(#[from] terminal_pty::PtyError),
}

pub(crate) struct ShutdownFile {
    file: std::fs::File,
    shutdown: Arc<AtomicBool>,
}

impl ShutdownFile {
    fn new(file: std::fs::File) -> (Self, Arc<AtomicBool>) {
        let shutdown = Arc::new(AtomicBool::new(false));
        (
            Self {
                file,
                shutdown: shutdown.clone(),
            },
            shutdown,
        )
    }
}

impl Read for ShutdownFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Ok(0);
        }
        self.file.read(buf)
    }
}

impl Write for ShutdownFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl PtyTransport for ShutdownFile {
    fn try_read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Ok(0);
        }
        let mut pollfd = libc::pollfd {
            fd: AsRawFd::as_raw_fd(&self.file),
            events: libc::POLLIN,
            revents: 0,
        };
        let ret = unsafe { libc::poll(&mut pollfd, 1, 0) };
        if ret == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "no data",
            ));
        }
        if ret < 0 {
            return Err(std::io::Error::last_os_error());
        }
        self.file.read(buf)
    }

    fn is_readable(&self) -> std::io::Result<bool> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let mut pollfd = libc::pollfd {
            fd: AsRawFd::as_raw_fd(&self.file),
            events: libc::POLLIN,
            revents: 0,
        };
        let ret = unsafe { libc::poll(&mut pollfd, 1, 0) };
        if ret == 0 {
            Ok(false)
        } else if ret > 0 {
            Ok(true)
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    fn mark_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    #[cfg(target_os = "linux")]
    fn as_raw_fd(&self) -> RawFd {
        AsRawFd::as_raw_fd(&self.file)
    }
}

struct TestAdapter<T> {
    inner: T,
    shutdown: Arc<AtomicBool>,
}

impl<T: Read> Read for TestAdapter<T> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Ok(0);
        }
        self.inner.read(buf)
    }
}

impl<T: Write> Write for TestAdapter<T> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl<T: Read + Write + Send> PtyTransport for TestAdapter<T> {
    fn try_read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Ok(0);
        }
        self.inner.read(buf)
    }

    fn is_readable(&self) -> std::io::Result<bool> {
        Ok(!self.shutdown.load(Ordering::SeqCst))
    }

    fn mark_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    #[cfg(target_os = "linux")]
    fn as_raw_fd(&self) -> RawFd {
        -1
    }
}

pub struct Runtime {
    input_tx: Option<Sender<Vec<u8>>>,
    event_rx: Receiver<RuntimeEvent>,
    shutdown_tx: Sender<()>,
    joins: Vec<JoinHandle<()>>,
    transport_shutdown: Option<Box<dyn Fn() + Send>>,
    #[cfg(target_os = "linux")]
    pty_child: Option<PtyChild>,
    #[cfg(target_os = "linux")]
    shutdown_fd: Option<std::os::fd::RawFd>,
}

impl Runtime {
    #[cfg(target_os = "linux")]
    pub fn start(
        pty: PtySession,
        terminal: Arc<Mutex<terminal_core::Terminal>>,
    ) -> Result<Self, RuntimeError> {
        let reader_file = pty.try_clone_reader()?;
        let writer_file = pty.try_clone_writer()?;

        let config = RuntimeConfig::default();
        let (event_tx, event_rx) = bounded(config.output_capacity);
        let (input_tx, input_rx) = bounded(config.input_capacity);
        let (shutdown_tx, shutdown_rx) = bounded(1);

        #[cfg(target_os = "linux")]
        let eventfd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK) };

        let pty_child = pty.child();

        let (reader_transport, reader_shutdown) = ShutdownFile::new(reader_file);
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
        let writer_handle = worker::spawn_writer(writer_file, input_rx);

        let monitor_handle = std::thread::spawn(move || {
            let mut pty = pty;
            match pty.wait() {
                Ok(status) => {
                    let _ = event_tx.send(RuntimeEvent::ChildExited(status));
                }
                Err(e) => {
                    let _ = event_tx.send(RuntimeEvent::Fatal(RuntimeError::Pty(e)));
                }
            }
        });

        let transport_shutdown = Box::new(move || {
            reader_shutdown.store(true, Ordering::SeqCst);
        });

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
    }

    pub fn start_for_test<T: Read + Write + Send + 'static>(
        transport: T,
        terminal: Arc<Mutex<terminal_core::Terminal>>,
        config: RuntimeConfig,
    ) -> Self {
        let shutdown = Arc::new(AtomicBool::new(false));
        let adapter = TestAdapter {
            inner: transport,
            shutdown: shutdown.clone(),
        };
        let transport = Arc::new(Mutex::new(adapter));

        let transport_for_shutdown = Arc::clone(&transport);
        let transport_shutdown = Box::new(move || {
            transport_for_shutdown.lock().unwrap().mark_shutdown();
        });

        let reader_transport = worker::SharedTransport(Arc::clone(&transport));
        let writer_transport = worker::SharedTransport(Arc::clone(&transport));

        let (event_tx, event_rx) = bounded(config.output_capacity);
        let (input_tx, input_rx) = bounded(config.input_capacity);
        let (shutdown_tx, shutdown_rx) = bounded(1);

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
        let writer_handle = worker::spawn_writer(writer_transport, input_rx);

        Runtime {
            input_tx: Some(input_tx),
            event_rx,
            shutdown_tx,
            joins: vec![reader_handle, writer_handle],
            transport_shutdown: Some(transport_shutdown),
            #[cfg(target_os = "linux")]
            pty_child: None,
            #[cfg(target_os = "linux")]
            shutdown_fd: None,
        }
    }

    pub fn send_input(&self, bytes: Vec<u8>) -> Result<(), RuntimeError> {
        let tx = self.input_tx.as_ref().ok_or(RuntimeError::ChannelClosed)?;
        tx.try_send(bytes).map_err(|e| match e {
            crossbeam_channel::TrySendError::Full(_) => RuntimeError::QueueFull,
            crossbeam_channel::TrySendError::Disconnected(_) => RuntimeError::ChannelClosed,
        })
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<RuntimeEvent, RuntimeError> {
        self.event_rx.recv_timeout(timeout).map_err(|e| match e {
            crossbeam_channel::RecvTimeoutError::Timeout => RuntimeError::Timeout,
            crossbeam_channel::RecvTimeoutError::Disconnected => RuntimeError::ChannelClosed,
        })
    }

    pub fn signal_shutdown(&mut self) {
        if let Some(f) = self.transport_shutdown.take() {
            f();
        }

        #[cfg(target_os = "linux")]
        if let Some(child) = self.pty_child.take() {
            let _ = child.terminate();
        }

        #[cfg(target_os = "linux")]
        if let Some(fd) = self.shutdown_fd.take() {
            let val: u64 = 1;
            unsafe { libc::write(fd, &val as *const _ as *const libc::c_void, 8); }
            unsafe { libc::close(fd); }
        }

        let _ = self.shutdown_tx.try_send(());
        self.input_tx.take();
    }

    pub fn shutdown(&mut self) -> Result<(), RuntimeError> {
        if self.joins.is_empty() {
            return Ok(());
        }

        if let Some(f) = self.transport_shutdown.take() {
            f();
        }

        #[cfg(target_os = "linux")]
        if let Some(child) = self.pty_child.take() {
            let _ = child.terminate();
        }

        #[cfg(target_os = "linux")]
        if let Some(fd) = self.shutdown_fd.take() {
            let val: u64 = 1;
            unsafe { libc::write(fd, &val as *const _ as *const libc::c_void, 8); }
            unsafe { libc::close(fd); }
        }

        let _ = self.shutdown_tx.try_send(());
        self.input_tx.take();

        for handle in self.joins.drain(..) {
            let _ = handle.join();
        }

        Ok(())
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
