use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};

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

    fn is_readable(&self) -> std::io::Result<bool> {
        self.0.lock().unwrap().is_readable()
    }

    fn mark_shutdown(&self) {
        self.0.lock().unwrap().mark_shutdown()
    }
}

pub(crate) fn spawn_reader<T: PtyTransport + 'static>(
    transport: T,
    event_tx: Sender<RuntimeEvent>,
    shutdown_rx: Receiver<()>,
    config: &RuntimeConfig,
) -> JoinHandle<()> {
    let read_buffer_size = config.read_buffer_size;
    let output_capacity = config.output_capacity;
    std::thread::spawn(move || {
        reader_loop(
            transport,
            event_tx,
            shutdown_rx,
            read_buffer_size,
            output_capacity,
        );
    })
}

fn reader_loop<T: PtyTransport>(
    mut transport: T,
    event_tx: Sender<RuntimeEvent>,
    shutdown_rx: Receiver<()>,
    read_buffer_size: usize,
    _output_capacity: usize,
) {
    let mut buf = vec![0u8; read_buffer_size];
    loop {
        if shutdown_rx.try_recv().is_ok() {
            break;
        }

        let readable = match transport.is_readable() {
            Ok(v) => v,
            Err(_) => break,
        };
        if !readable {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }

        match transport.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let mut total = n;
                loop {
                    if total >= 65536 || total >= read_buffer_size {
                        break;
                    }
                    match transport.try_read(&mut buf[total..]) {
                        Ok(0) => break,
                        Ok(m) => total += m,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => break,
                    }
                }
                if event_tx
                    .send(RuntimeEvent::Output(buf[..total].to_vec()))
                    .is_err()
                {
                    break;
                }
            }
            Err(_) => break,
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
