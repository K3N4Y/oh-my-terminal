use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use terminal_app::config::Config;
use terminal_app::geometry::terminal_size;
use terminal_app::input::{
    encode_bracketed_paste, encode_mouse_report, encode_named, encode_text_with_modifiers,
    motion_report_button, mouse_button_with_mods, mouse_cell_position, read_clipboard,
    should_report_mouse_input, write_clipboard,
};
use terminal_core::{MouseMode, Terminal, TerminalEvent};
use terminal_font::FontSystem;
use terminal_pty::{CommandSpec, PtySession, PtySize};
use terminal_renderer::{FrameBuilder, RenderError, Renderer};
use terminal_runtime::{Runtime, RuntimeError, RuntimeEvent};

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

struct App {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    frame_builder: Option<FrameBuilder>,
    terminal: Arc<Mutex<Terminal>>,
    runtime: Option<Runtime>,
    modifiers: ModifiersState,
    redraw_pending: bool,
    full_redraw_pending: bool,
    resize_fd: Option<std::fs::File>,
    font_metrics: Option<terminal_font::FontMetrics>,
    last_cursor_position: Option<PhysicalPosition<f64>>,
    pressed_mouse_button: Option<u8>,
    config: Option<Config>,
}

impl App {
    fn new() -> Self {
        Self {
            window: None,
            renderer: None,
            frame_builder: None,
            terminal: Arc::new(Mutex::new(Terminal::new(24, 80))),
            runtime: None,
            modifiers: ModifiersState::empty(),
            redraw_pending: true,
            full_redraw_pending: true,
            resize_fd: None,
            font_metrics: None,
            last_cursor_position: None,
            pressed_mouse_button: None,
            config: None,
        }
    }

    /// Rebuild the font system (and therefore the frame builder) for the given DPI scale
    /// factor. The font is rasterized in physical pixels (`font_size * scale`) so the
    /// resulting `FontMetrics` are consistent with the physical-pixel surface and shader.
    /// Returns the new metrics on success.
    fn rebuild_fonts(&mut self, scale: f64) -> Option<terminal_font::FontMetrics> {
        let config = self.config.as_ref()?;
        let physical_size = config.font_size * scale as f32;
        let fonts = match FontSystem::load_default(&config.font_family, physical_size) {
            Ok(f) => f,
            Err(e) => {
                tracing::error!("failed to reload fonts at scale {}: {}", scale, e);
                return None;
            }
        };
        let metrics = *fonts.metrics();
        self.font_metrics = Some(metrics);
        self.frame_builder = Some(FrameBuilder::new(fonts, config.palette.clone()));
        self.full_redraw_pending = true;
        Some(metrics)
    }

    /// Resize the GPU surface, terminal grid and PTY to match the given physical window
    /// size and the current font metrics. Idempotent — safe to call from both the
    /// `Resized` and `ScaleFactorChanged` handlers.
    fn apply_resize(&mut self, size: winit::dpi::PhysicalSize<u32>) {
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(size);
        }
        if let Some(metrics) = self.font_metrics {
            let pty_size = terminal_size(size, metrics);
            self.terminal
                .lock()
                .unwrap()
                .resize(pty_size.rows as usize, pty_size.cols as usize);
            self.resize_pty(pty_size.rows, pty_size.cols);
        }
        self.redraw_pending = true;
        self.full_redraw_pending = true;
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn default_shell() -> CommandSpec {
        match std::env::var("SHELL") {
            Ok(shell) if !shell.is_empty() => CommandSpec::new(shell),
            _ => CommandSpec::new("/bin/sh"),
        }
    }

    fn drain_runtime_events(&mut self, event_loop: &ActiveEventLoop) {
        loop {
            let runtime = match &self.runtime {
                Some(r) => r,
                None => break,
            };

            match runtime.recv_timeout(Duration::ZERO) {
                Ok(RuntimeEvent::OutputProcessed) => {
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
                Ok(RuntimeEvent::Terminal(event)) => {
                    self.handle_terminal_event(event);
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

    /// Apply a host-side side-effect surfaced from the terminal (OSC sequences).
    fn handle_terminal_event(&mut self, event: TerminalEvent) {
        match event {
            TerminalEvent::SetTitle(title) => {
                if let Some(window) = &self.window {
                    window.set_title(&title);
                }
            }
            TerminalEvent::ClipboardWrite { primary, text } => {
                write_clipboard(&text, primary);
            }
            TerminalEvent::SetWorkingDirectory(path) => {
                // Already tracked on the Terminal (queryable via `working_directory()`);
                // will seed the cwd of new tabs/splits in a later phase.
                tracing::debug!("working directory: {}", path);
            }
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

        let config = Config::load();

        // Rasterize the font in physical pixels so glyph size, spacing and cursor placement
        // stay consistent with the physical-pixel wgpu surface on HiDPI / scaled displays.
        // `rebuild_fonts` reads `self.config`, so stash it (and the clear color) first.
        let scale = window.scale_factor();
        let background = config.palette.background;
        self.config = Some(config);

        // Sets `self.font_metrics` and `self.frame_builder` for the initial scale factor.
        let metrics = match self.rebuild_fonts(scale) {
            Some(m) => m,
            None => {
                event_loop.exit();
                return;
            }
        };

        let size = window.inner_size();
        let renderer =
            match pollster::block_on(Renderer::new(Arc::clone(&window), size, background)) {
                Ok(r) => r,
                Err(e) => {
                    tracing::error!("failed to create renderer: {}", e);
                    event_loop.exit();
                    return;
                }
            };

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

        let runtime = match Runtime::start(pty, Arc::clone(&self.terminal)) {
            Ok(r) => r,
            Err(e) => {
                print_error_chain(&e);
                event_loop.exit();
                return;
            }
        };

        self.window = Some(window);
        self.renderer = Some(renderer);
        self.runtime = Some(runtime);
        self.resize_fd = resize_fd;

        let actual_size = terminal_size(size, metrics);
        self.terminal
            .lock()
            .unwrap()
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

                // Intercept PageUp/PageDown for scrollback when not in mouse mode
                let mouse_mode = self.terminal.lock().unwrap().mouse_mode();
                if mouse_mode == MouseMode::None {
                    let viewport_rows = {
                        let term = self.terminal.lock().unwrap();
                        term.grid().rows()
                    };
                    let half_page = (viewport_rows / 2).max(1) as isize;
                    match &event.logical_key {
                        Key::Named(NamedKey::PageUp) => {
                            self.terminal
                                .lock()
                                .unwrap()
                                .grid_mut()
                                .scroll_viewport(half_page);
                            self.redraw_pending = true;
                            self.full_redraw_pending = true;
                            return;
                        }
                        Key::Named(NamedKey::PageDown) => {
                            self.terminal
                                .lock()
                                .unwrap()
                                .grid_mut()
                                .scroll_viewport(-half_page);
                            self.redraw_pending = true;
                            self.full_redraw_pending = true;
                            return;
                        }
                        _ => {}
                    }
                }

                let runtime = match &self.runtime {
                    Some(r) => r,
                    None => return,
                };
                if let Key::Named(NamedKey::Insert) = &event.logical_key {
                    if self.modifiers.contains(ModifiersState::SHIFT) {
                        if let Some(text) = read_clipboard() {
                            let bytes = if self.terminal.lock().unwrap().bracketed_paste() {
                                encode_bracketed_paste(&text)
                            } else {
                                text.into_bytes()
                            };
                            let _ = runtime.send_input(bytes);
                        }
                        return;
                    }
                }
                match &event.logical_key {
                    Key::Named(named) => {
                        let application_cursor =
                            self.terminal.lock().unwrap().application_cursor_mode();
                        if let Some(bytes) =
                            encode_named(*named, self.modifiers, application_cursor)
                        {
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
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // Re-rasterize the font at the new physical size (the frame builder is
                // replaced; its atlas is repopulated on the next redraw), then resize the
                // surface, grid and PTY. winit normally follows up with a `Resized` carrying
                // the authoritative size, which re-runs `apply_resize` idempotently; we also
                // do it here for platforms/compositors that may not emit that follow-up.
                if self.rebuild_fonts(scale_factor).is_some() {
                    if let Some(size) = self.window.as_ref().map(|w| w.inner_size()) {
                        self.apply_resize(size);
                    }
                }
            }
            WindowEvent::Resized(size) => {
                self.apply_resize(size);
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

                // Check and reset auto-scroll flag
                {
                    let mut term = self.terminal.lock().unwrap();
                    if term.needs_auto_scroll() {
                        term.clear_auto_scroll();
                        self.redraw_pending = true;
                        self.full_redraw_pending = true;
                    }
                }

                let frame = {
                    let term = self.terminal.lock().unwrap();
                    if self.full_redraw_pending {
                        frame_builder.prepare_full(&term)
                    } else {
                        frame_builder.prepare_dirty(&term)
                    }
                };

                let atlas_regions = frame_builder.take_atlas_dirty_regions();
                if !atlas_regions.is_empty() {
                    renderer.upload_atlas_regions(&atlas_regions);
                }

                match renderer.render(&frame) {
                    Ok(()) => {
                        self.terminal.lock().unwrap().grid_mut().clear_dirty();
                        self.redraw_pending = false;
                        self.full_redraw_pending = false;
                    }
                    Err(RenderError::Timeout) => {
                        tracing::warn!("render timeout, skipping frame");
                    }
                    Err(RenderError::SurfaceLost) | Err(RenderError::Outdated) => {
                        tracing::warn!("surface lost/outdated, reconfiguring");
                        if let Some(window) = &self.window {
                            let size = window.inner_size();
                            renderer.resize(size);
                            self.redraw_pending = true;
                            self.full_redraw_pending = true;
                            window.request_redraw();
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
                    runtime.signal_shutdown();
                }
                event_loop.exit();
            }
            WindowEvent::Focused(focused) => {
                if let Some(runtime) = &self.runtime {
                    let focus_active = self.terminal.lock().unwrap().focus_reporting();
                    if focus_active {
                        if focused {
                            let _ = runtime.send_input(b"\x1b[I".to_vec());
                        } else {
                            let _ = runtime.send_input(b"\x1b[O".to_vec());
                        }
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_cursor_position = Some(position);
                let (mouse_mode, sgr_mouse, cols, rows) = {
                    let term = self.terminal.lock().unwrap();
                    (
                        term.mouse_mode(),
                        term.sgr_mouse(),
                        term.grid().cols(),
                        term.grid().rows(),
                    )
                };
                let Some(button) = motion_report_button(mouse_mode, self.pressed_mouse_button)
                else {
                    return;
                };
                if let Some(metrics) = self.font_metrics {
                    let Some((col, row)) = mouse_cell_position(
                        position.x,
                        position.y,
                        metrics.cell_width,
                        metrics.cell_height,
                        cols,
                        rows,
                    ) else {
                        return;
                    };
                    let encoded = mouse_button_with_mods(button, self.modifiers, true);
                    let seq = encode_mouse_report(sgr_mouse, encoded, col, row, false);
                    if let Some(runtime) = &self.runtime {
                        let _ = runtime.send_input(seq);
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let btn_num = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                if state == ElementState::Pressed {
                    self.pressed_mouse_button = Some(btn_num);
                }

                let (mouse_mode, sgr_mouse, cols, rows) = {
                    let term = self.terminal.lock().unwrap();
                    (
                        term.mouse_mode(),
                        term.sgr_mouse(),
                        term.grid().cols(),
                        term.grid().rows(),
                    )
                };
                if !should_report_mouse_input(mouse_mode) {
                    if state == ElementState::Released && self.pressed_mouse_button == Some(btn_num)
                    {
                        self.pressed_mouse_button = None;
                    }
                    return;
                }
                if let Some(position) = self.last_cursor_position {
                    if let Some(metrics) = self.font_metrics {
                        if let Some((col, row)) = mouse_cell_position(
                            position.x,
                            position.y,
                            metrics.cell_width,
                            metrics.cell_height,
                            cols,
                            rows,
                        ) {
                            let release = state == ElementState::Released;
                            let encoded = mouse_button_with_mods(btn_num, self.modifiers, false);
                            let seq = encode_mouse_report(sgr_mouse, encoded, col, row, release);
                            if let Some(runtime) = &self.runtime {
                                let _ = runtime.send_input(seq);
                            }
                        }
                    }
                }
                if state == ElementState::Released && self.pressed_mouse_button == Some(btn_num) {
                    self.pressed_mouse_button = None;
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let mouse_mode = self.terminal.lock().unwrap().mouse_mode();
                if mouse_mode == MouseMode::None {
                    let lines: isize = match delta {
                        winit::event::MouseScrollDelta::LineDelta(_x, y) => (y * 3.0) as isize,
                        winit::event::MouseScrollDelta::PixelDelta(px) => {
                            if let Some(metrics) = self.font_metrics {
                                (px.y / metrics.cell_height as f64) as isize
                            } else {
                                (px.y / 16.0) as isize
                            }
                        }
                    };
                    if lines != 0 {
                        self.terminal
                            .lock()
                            .unwrap()
                            .grid_mut()
                            .scroll_viewport(lines);
                        self.redraw_pending = true;
                        self.full_redraw_pending = true;
                    }
                    return;
                }
                let button = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_x, y) => {
                        if y > 0.0 {
                            64
                        } else {
                            65
                        }
                    }
                    winit::event::MouseScrollDelta::PixelDelta(px) => {
                        if px.y > 0.0 {
                            64
                        } else {
                            65
                        }
                    }
                };
                if let Some(position) = self.last_cursor_position {
                    if let Some(metrics) = self.font_metrics {
                        let (sgr_mouse, cols, rows) = {
                            let term = self.terminal.lock().unwrap();
                            (term.sgr_mouse(), term.grid().cols(), term.grid().rows())
                        };
                        let Some((col, row)) = mouse_cell_position(
                            position.x,
                            position.y,
                            metrics.cell_width,
                            metrics.cell_height,
                            cols,
                            rows,
                        ) else {
                            return;
                        };
                        let seq = encode_mouse_report(sgr_mouse, button, col, row, false);
                        if let Some(runtime) = &self.runtime {
                            let _ = runtime.send_input(seq);
                        }
                    }
                }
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
