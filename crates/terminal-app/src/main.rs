use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use terminal_app::geometry::terminal_size;
use terminal_app::input::{encode_named, encode_text_with_modifiers};
use terminal_core::Terminal;
use terminal_font::FontSystem;
use terminal_pty::{CommandSpec, PtySession, PtySize};
use terminal_renderer::{FrameBuilder, RenderError, Renderer};
use terminal_runtime::{Runtime, RuntimeError, RuntimeEvent};

use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, ModifiersState};
use winit::window::{Window, WindowId};

const BYTE_BUDGET_PER_TICK: usize = 1024 * 1024;

struct App {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    frame_builder: Option<FrameBuilder>,
    terminal: Terminal,
    runtime: Option<Runtime>,
    modifiers: ModifiersState,
    redraw_pending: bool,
    resize_fd: Option<std::fs::File>,
    font_metrics: Option<terminal_font::FontMetrics>,
}

impl App {
    fn new() -> Self {
        Self {
            window: None,
            renderer: None,
            frame_builder: None,
            terminal: Terminal::new(24, 80),
            runtime: None,
            modifiers: ModifiersState::empty(),
            redraw_pending: true,
            resize_fd: None,
            font_metrics: None,
        }
    }

    fn default_shell() -> CommandSpec {
        match std::env::var("SHELL") {
            Ok(shell) if !shell.is_empty() => CommandSpec::new(shell),
            _ => CommandSpec::new("/bin/sh"),
        }
    }

    fn drain_runtime_events(&mut self, event_loop: &ActiveEventLoop) {
        let mut bytes_consumed = 0usize;
        loop {
            if bytes_consumed >= BYTE_BUDGET_PER_TICK {
                break;
            }

            let runtime = match &self.runtime {
                Some(r) => r,
                None => break,
            };

            match runtime.recv_timeout(Duration::ZERO) {
                Ok(RuntimeEvent::Output(data)) => {
                    bytes_consumed += data.len();
                    self.terminal.process(&data);

                    let responses = self.terminal.take_responses();
                    if !responses.is_empty() {
                        let _ = runtime.send_input(responses);
                    }

                    self.redraw_pending = true;
                }
                Ok(RuntimeEvent::ChildExited(status)) => {
                    tracing::info!("child process exited: {}", status);
                    event_loop.exit();
                    return;
                }
                Ok(RuntimeEvent::Fatal(error)) => {
                    tracing::error!("fatal runtime error: {}", error);
                    event_loop.exit();
                    return;
                }
                Err(RuntimeError::Timeout) => break,
                Err(RuntimeError::ChannelClosed) => {
                    tracing::info!("runtime channel closed");
                    event_loop.exit();
                    return;
                }
                Err(e) => {
                    tracing::warn!("runtime recv error: {}", e);
                    break;
                }
            }
        }

        if self.redraw_pending
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }

    fn resize_pty(&self, rows: u16, cols: u16) {
        if let Some(fd) = &self.resize_fd {
            use std::os::fd::AsRawFd;
            let winsize = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            unsafe {
                libc::ioctl(fd.as_raw_fd(), libc::TIOCSWINSZ, &winsize);
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let window_attrs = Window::default_attributes()
            .with_title("Terminal")
            .with_inner_size(winit::dpi::PhysicalSize::new(800u32, 600u32));

        let window = match event_loop.create_window(window_attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                print_error_chain(&e);
                event_loop.exit();
                return;
            }
        };

        let fonts = match FontSystem::load_default(16.0) {
            Ok(f) => f,
            Err(e) => {
                print_error_chain(&e);
                event_loop.exit();
                return;
            }
        };

        let metrics = *fonts.metrics();
        self.font_metrics = Some(metrics);

        let size = window.inner_size();
        let renderer = match pollster::block_on(Renderer::new(Arc::clone(&window), size)) {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("failed to create renderer: {}", e);
                event_loop.exit();
                return;
            }
        };

        let frame_builder = FrameBuilder::new(fonts);

        let initial_size = PtySize { rows: 24, cols: 80 };
        let command = Self::default_shell();
        let pty = match PtySession::spawn(command, initial_size) {
            Ok(p) => p,
            Err(e) => {
                print_error_chain(&e);
                event_loop.exit();
                return;
            }
        };

        let resize_fd = match pty.try_clone_reader() {
            Ok(f) => Some(f),
            Err(e) => {
                tracing::warn!("failed to dup PTY fd for resize: {}", e);
                None
            }
        };

        let runtime = match Runtime::start(pty) {
            Ok(r) => r,
            Err(e) => {
                print_error_chain(&e);
                event_loop.exit();
                return;
            }
        };

        self.window = Some(window);
        self.renderer = Some(renderer);
        self.frame_builder = Some(frame_builder);
        self.runtime = Some(runtime);
        self.resize_fd = resize_fd;

        let actual_size = terminal_size(size, metrics);
        self.terminal
            .resize(actual_size.rows as usize, actual_size.cols as usize);
        self.resize_pty(actual_size.rows, actual_size.cols);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.drain_runtime_events(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                let runtime = match &self.runtime {
                    Some(r) => r,
                    None => return,
                };
                match &event.logical_key {
                    Key::Named(named) => {
                        if let Some(bytes) = encode_named(*named, self.modifiers) {
                            let _ = runtime.send_input(bytes);
                        }
                    }
                    Key::Character(text) => {
                        let bytes = encode_text_with_modifiers(text, self.modifiers);
                        let _ = runtime.send_input(bytes);
                    }
                    _ => {}
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size);
                }
                if let Some(metrics) = &self.font_metrics {
                    let pty_size = terminal_size(size, *metrics);
                    self.terminal
                        .resize(pty_size.rows as usize, pty_size.cols as usize);
                    self.resize_pty(pty_size.rows, pty_size.cols);
                }
                self.redraw_pending = true;
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                let renderer = match &mut self.renderer {
                    Some(r) => r,
                    None => return,
                };
                let frame_builder = match &mut self.frame_builder {
                    Some(fb) => fb,
                    None => return,
                };

                let frame = frame_builder.prepare_full(&self.terminal);

                if frame_builder.take_atlas_dirty() {
                    renderer.upload_atlas(&frame_builder.atlas_pixels());
                }

                match renderer.render(&frame) {
                    Ok(()) => {
                        self.terminal.grid_mut().clear_dirty();
                        self.redraw_pending = false;
                    }
                    Err(RenderError::Timeout) => {
                        tracing::warn!("render timeout, skipping frame");
                    }
                    Err(RenderError::SurfaceLost) | Err(RenderError::Outdated) => {
                        tracing::warn!("surface lost/outdated, reconfiguring");
                        if let Some(window) = &self.window {
                            let size = window.inner_size();
                            renderer.resize(size);
                        }
                    }
                    Err(RenderError::OutOfMemory) => {
                        tracing::error!("out of memory, shutting down PTY");
                        if let Some(runtime) = &mut self.runtime {
                            let _ = runtime.shutdown();
                        }
                        event_loop.exit();
                    }
                }
            }
            WindowEvent::CloseRequested => {
                tracing::info!("window close requested, shutting down");
                if let Some(runtime) = &mut self.runtime {
                    let _ = runtime.shutdown();
                }
                event_loop.exit();
            }
            _ => {}
        }
    }
}

fn print_error_chain(err: &(dyn Error + 'static)) {
    eprintln!("error: {}", err);
    let mut source = err.source();
    while let Some(cause) = source {
        eprintln!("  caused by: {}", cause);
        source = cause.source();
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let event_loop = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("failed to create event loop");
            print_error_chain(&e);
            std::process::exit(1);
        }
    };

    let mut app = App::new();
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("event loop error");
        print_error_chain(&e);
        std::process::exit(1);
    }
}
