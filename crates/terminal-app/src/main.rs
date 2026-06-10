use std::error::Error;
use std::time::Duration;

use terminal_app::config::Config;
use terminal_app::geometry::{PaneRect, pane_terminal_size, terminal_size};
use terminal_app::input::{
    encode_bracketed_paste, encode_mouse_report, encode_named, encode_text_with_modifiers,
    motion_report_button, mouse_button_with_mods, mouse_cell_position, read_clipboard,
    should_report_mouse_input, write_clipboard,
};
use terminal_app::layout::{LayoutState, PaneId};
use terminal_app::pane::Pane;
use terminal_core::{MouseMode, TerminalEvent};
use terminal_font::FontSystem;
use terminal_pty::{CommandSpec, PtySize};
use terminal_renderer::{BackgroundInstance, PreparedFrame, RenderError, Renderer};
use terminal_runtime::{RuntimeError, RuntimeEvent};

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use std::sync::Arc;

/// Gap in physical pixels between adjacent panes. The window clear color shows through it.
const PANE_GAP: u32 = 6;
/// Thickness in physical pixels of the focused pane's highlight border.
const BORDER_THICKNESS: f32 = 2.0;

struct App {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    /// Shared glyph atlas / rasterizer. One per app so all panes share a single GPU atlas.
    fonts: Option<FontSystem>,
    panes: Vec<Pane>,
    /// Id of the focused pane (keyboard input goes here; it gets the highlight border).
    active: PaneId,
    layout: LayoutState,
    next_pane_id: PaneId,
    modifiers: ModifiersState,
    font_metrics: Option<terminal_font::FontMetrics>,
    last_cursor_position: Option<PhysicalPosition<f64>>,
    pressed_mouse_button: Option<u8>,
    config: Option<Config>,
    /// Latest window size from a `Resized`/`ScaleFactorChanged` event, applied once
    /// per frame in `RedrawRequested`. Coalesces the flood of resize events winit
    /// emits during a drag into a single relayout per drawn frame.
    pending_resize: Option<winit::dpi::PhysicalSize<u32>>,
}

impl App {
    fn new() -> Self {
        Self {
            window: None,
            renderer: None,
            fonts: None,
            panes: Vec::new(),
            active: 0,
            layout: LayoutState::new(0),
            next_pane_id: 1,
            modifiers: ModifiersState::empty(),
            font_metrics: None,
            last_cursor_position: None,
            pressed_mouse_button: None,
            config: None,
            pending_resize: None,
        }
    }

    fn alloc_id(&mut self) -> PaneId {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        id
    }

    fn active_index(&self) -> Option<usize> {
        self.panes.iter().position(|p| p.id == self.active)
    }

    fn pane_index_at(&self, x: f64, y: f64) -> Option<usize> {
        self.panes.iter().position(|p| p.rect.contains(x, y))
    }

    fn window_rect(&self) -> Option<PaneRect> {
        let size = self.window.as_ref()?.inner_size();
        Some(PaneRect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        })
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    /// Rebuild the shared font system for the given DPI scale factor. The font is rasterized
    /// in physical pixels (`font_size * scale`). Per-pane frame builders keep their caches
    /// but are invalidated so they rebuild against the new atlas. Returns the new metrics.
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
        self.fonts = Some(fonts);
        for pane in &mut self.panes {
            pane.frame_builder.invalidate_cache();
            pane.full_redraw_pending = true;
        }
        Some(metrics)
    }

    /// Resize the GPU surface and recompute every pane's rectangle, grid and PTY size.
    fn apply_resize(&mut self, size: winit::dpi::PhysicalSize<u32>) {
        if let Some(renderer) = &mut self.renderer {
            renderer.resize(size);
        }
        self.recompute_layout();
    }

    /// Recompute pane rectangles from the layout tree and resize each pane's grid + PTY.
    fn recompute_layout(&mut self) {
        let Some(area) = self.window_rect() else {
            return;
        };
        let Some(metrics) = self.font_metrics else {
            return;
        };
        for (id, rect) in self.layout.compute_rects(area, PANE_GAP) {
            if let Some(pane) = self.panes.iter_mut().find(|p| p.id == id) {
                pane.rect = rect;
                pane.apply_size(pane_terminal_size(rect, metrics));
                pane.redraw_pending = true;
                pane.full_redraw_pending = true;
            }
        }
        self.request_redraw();
    }

    fn default_shell() -> CommandSpec {
        match std::env::var("SHELL") {
            Ok(shell) if !shell.is_empty() => CommandSpec::new(shell),
            _ => CommandSpec::new("/bin/sh"),
        }
    }

    /// Split the focused pane, opening a new pane in the clockwise (right/bottom) half.
    /// Ignored once the maximum pane count is reached. The new pane inherits the focused
    /// pane's working directory.
    fn split_active(&mut self) {
        if self.layout.is_full() {
            tracing::debug!("split ignored: maximum panes reached");
            return;
        }
        let Some(area) = self.window_rect() else {
            return;
        };
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let palette = config.palette.clone();

        let cwd = self
            .active_index()
            .and_then(|i| self.panes[i].working_directory());
        let mut command = Self::default_shell();
        if let Some(dir) = cwd {
            command = command.cwd(dir);
        }

        let new_id = self.alloc_id();
        if !self.layout.split(self.active, new_id, area, PANE_GAP) {
            return;
        }

        // The new pane's true rect is assigned by `recompute_layout`; spawn with a
        // placeholder size and rect, then let the relayout resize its grid + PTY.
        let placeholder = PtySize { rows: 24, cols: 80 };
        let placeholder_rect = PaneRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        match Pane::spawn(new_id, palette, command, placeholder, placeholder_rect) {
            Ok(pane) => {
                self.panes.push(pane);
                self.active = new_id;
                self.recompute_layout();
            }
            Err(e) => {
                tracing::error!("failed to spawn split pane: {}", e);
                self.layout.remove(new_id);
            }
        }
    }

    /// Move focus to the next pane in stable traversal order.
    fn cycle_focus(&mut self) {
        let ids = self.layout.ordered_ids();
        if ids.len() < 2 {
            return;
        }
        if let Some(pos) = ids.iter().position(|id| *id == self.active) {
            self.active = ids[(pos + 1) % ids.len()];
            self.request_redraw();
        }
    }

    /// Close a pane: shut down its runtime and collapse its slot in the layout tree.
    /// Closing the last remaining pane quits the application.
    fn close_pane(&mut self, id: PaneId, event_loop: &ActiveEventLoop) {
        if self.layout.len() <= 1 {
            if let Some(pane) = self.panes.iter_mut().find(|p| p.id == id) {
                pane.runtime.signal_shutdown();
            }
            event_loop.exit();
            return;
        }

        let was_active = self.active == id;
        if !self.layout.remove(id) {
            return;
        }
        if let Some(pos) = self.panes.iter().position(|p| p.id == id) {
            let mut pane = self.panes.remove(pos);
            pane.runtime.signal_shutdown();
        }
        if was_active && let Some(first) = self.layout.ordered_ids().first() {
            self.active = *first;
        }
        self.recompute_layout();
    }

    fn drain_runtime_events(&mut self, event_loop: &ActiveEventLoop) {
        let mut closed: Vec<PaneId> = Vec::new();
        let mut need_redraw = false;

        for i in 0..self.panes.len() {
            loop {
                match self.panes[i].runtime.recv_timeout(Duration::ZERO) {
                    Ok(RuntimeEvent::OutputProcessed) => {
                        self.panes[i].redraw_pending = true;
                        need_redraw = true;
                    }
                    Ok(RuntimeEvent::ChildExited(status)) => {
                        tracing::info!("pane {} child exited: {}", self.panes[i].id, status);
                        closed.push(self.panes[i].id);
                        break;
                    }
                    Ok(RuntimeEvent::Fatal(error)) => {
                        tracing::error!("pane {} fatal runtime error: {}", self.panes[i].id, error);
                        closed.push(self.panes[i].id);
                        break;
                    }
                    Ok(RuntimeEvent::Terminal(event)) => {
                        let id = self.panes[i].id;
                        self.handle_terminal_event(id, event);
                    }
                    Err(RuntimeError::Timeout) => break,
                    Err(RuntimeError::ChannelClosed) => {
                        closed.push(self.panes[i].id);
                        break;
                    }
                    Err(e) => {
                        tracing::warn!("runtime recv error: {}", e);
                        break;
                    }
                }
            }
        }

        for id in closed {
            need_redraw = true;
            self.close_pane(id, event_loop);
        }

        if need_redraw {
            self.request_redraw();
        }
    }

    /// Apply a host-side side-effect surfaced from a pane's terminal (OSC sequences).
    fn handle_terminal_event(&mut self, pane_id: PaneId, event: TerminalEvent) {
        match event {
            TerminalEvent::SetTitle(title) => {
                if pane_id == self.active && let Some(window) = &self.window {
                    window.set_title(&title);
                }
            }
            TerminalEvent::ClipboardWrite { primary, text } => {
                write_clipboard(&text, primary);
            }
            TerminalEvent::SetWorkingDirectory(path) => {
                // Tracked on the Terminal (queryable via `working_directory()`); used to
                // seed the cwd of new splits.
                tracing::debug!("pane {} working directory: {}", pane_id, path);
            }
        }
    }

    /// Handle pane-management keyboard shortcuts (Ctrl+Shift+...). Returns true if the key
    /// was consumed and must not be forwarded to the PTY.
    fn handle_keybind(&mut self, event_loop: &ActiveEventLoop, key: &Key) -> bool {
        let want = ModifiersState::CONTROL | ModifiersState::SHIFT;
        if !self.modifiers.contains(want) {
            return false;
        }
        match key {
            Key::Named(NamedKey::Enter) => {
                self.split_active();
                true
            }
            Key::Named(NamedKey::Tab) => {
                self.cycle_focus();
                true
            }
            Key::Character(c) if c.eq_ignore_ascii_case("w") => {
                self.close_pane(self.active, event_loop);
                true
            }
            _ => false,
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

        let scale = window.scale_factor();
        let background = config.palette.background;
        let palette = config.palette.clone();
        self.config = Some(config);

        // Sets `self.font_metrics` and `self.fonts` for the initial scale factor.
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

        let area = PaneRect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let pty_size = terminal_size(size, metrics);
        let id = self.alloc_id();
        let pane = match Pane::spawn(id, palette, Self::default_shell(), pty_size, area) {
            Ok(p) => p,
            Err(e) => {
                print_error_chain(e.as_ref());
                event_loop.exit();
                return;
            }
        };

        self.window = Some(window);
        self.renderer = Some(renderer);
        self.layout = LayoutState::new(id);
        self.active = id;
        self.panes.push(pane);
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

                // Pane-management shortcuts take priority over PTY input.
                if self.handle_keybind(event_loop, &event.logical_key) {
                    return;
                }

                let Some(ai) = self.active_index() else {
                    return;
                };

                // Intercept PageUp/PageDown for scrollback when not in mouse mode.
                let mouse_mode = self.panes[ai].terminal.lock().unwrap().mouse_mode();
                if mouse_mode == MouseMode::None {
                    let viewport_rows = self.panes[ai].terminal.lock().unwrap().grid().rows();
                    let half_page = (viewport_rows / 2).max(1) as isize;
                    match &event.logical_key {
                        Key::Named(NamedKey::PageUp) => {
                            self.panes[ai]
                                .terminal
                                .lock()
                                .unwrap()
                                .grid_mut()
                                .scroll_viewport(half_page);
                            self.panes[ai].redraw_pending = true;
                            self.panes[ai].full_redraw_pending = true;
                            self.request_redraw();
                            return;
                        }
                        Key::Named(NamedKey::PageDown) => {
                            self.panes[ai]
                                .terminal
                                .lock()
                                .unwrap()
                                .grid_mut()
                                .scroll_viewport(-half_page);
                            self.panes[ai].redraw_pending = true;
                            self.panes[ai].full_redraw_pending = true;
                            self.request_redraw();
                            return;
                        }
                        _ => {}
                    }
                }

                if let Key::Named(NamedKey::Insert) = &event.logical_key
                    && self.modifiers.contains(ModifiersState::SHIFT)
                {
                    if let Some(text) = read_clipboard() {
                        let bracketed = self.panes[ai].terminal.lock().unwrap().bracketed_paste();
                        let bytes = if bracketed {
                            encode_bracketed_paste(&text)
                        } else {
                            text.into_bytes()
                        };
                        let _ = self.panes[ai].runtime.send_input(bytes);
                    }
                    return;
                }

                match &event.logical_key {
                    Key::Named(named) => {
                        let application_cursor = self.panes[ai]
                            .terminal
                            .lock()
                            .unwrap()
                            .application_cursor_mode();
                        if let Some(bytes) =
                            encode_named(*named, self.modifiers, application_cursor)
                        {
                            let _ = self.panes[ai].runtime.send_input(bytes);
                        }
                    }
                    Key::Character(text) => {
                        let bytes = encode_text_with_modifiers(text, self.modifiers);
                        let _ = self.panes[ai].runtime.send_input(bytes);
                    }
                    _ => {}
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if self.rebuild_fonts(scale_factor).is_some()
                    && let Some(size) = self.window.as_ref().map(|w| w.inner_size())
                {
                    self.pending_resize = Some(size);
                    self.request_redraw();
                }
            }
            WindowEvent::Resized(size) => {
                self.pending_resize = Some(size);
                self.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                if let Some(size) = self.pending_resize.take() {
                    self.apply_resize(size);
                }
                let (Some(renderer), Some(fonts)) =
                    (self.renderer.as_mut(), self.fonts.as_mut())
                else {
                    return;
                };

                let mut combined = PreparedFrame::default();

                for pane in self.panes.iter_mut() {
                    {
                        let mut term = pane.terminal.lock().unwrap();
                        if term.needs_auto_scroll() {
                            term.clear_auto_scroll();
                            pane.redraw_pending = true;
                            pane.full_redraw_pending = true;
                        }
                    }

                    let mut pf = {
                        let term = pane.terminal.lock().unwrap();
                        let cursor_visual = pane.id == self.active;
                        if pane.full_redraw_pending {
                            pane.frame_builder
                                .prepare_full_with_cursor(&term, fonts, cursor_visual)
                        } else {
                            pane.frame_builder.prepare_dirty_with_cursor(
                                &term,
                                fonts,
                                cursor_visual,
                            )
                        }
                    };

                    let ox = pane.rect.x as f32;
                    let oy = pane.rect.y as f32;
                    for b in &mut pf.backgrounds {
                        b.position[0] += ox;
                        b.position[1] += oy;
                    }
                    for g in &mut pf.glyphs {
                        g.position[0] += ox;
                        g.position[1] += oy;
                    }
                    combined.backgrounds.append(&mut pf.backgrounds);
                    // The renderer supports a single dedicated cursor instance; the active
                    // pane cursor is emitted as an ordinary background quad (drawn after its
                    // cell backgrounds so it stays visible beneath the glyph).
                    if let Some(mut cursor) = pf.cursor.take() {
                        cursor.position[0] += ox;
                        cursor.position[1] += oy;
                        combined.backgrounds.push(cursor);
                    }
                    combined.glyphs.append(&mut pf.glyphs);
                }

                // Highlight border around the focused pane (only when more than one pane).
                if self.panes.len() > 1
                    && let (Some(pane), Some(config)) = (
                        self.panes.iter().find(|p| p.id == self.active),
                        self.config.as_ref(),
                    )
                {
                    push_border(&mut combined.backgrounds, pane.rect, config.palette.cursor);
                }

                let atlas_regions = fonts.take_atlas_dirty_regions();
                if !atlas_regions.is_empty() {
                    renderer.upload_atlas_regions(&atlas_regions);
                }

                match renderer.render(&combined) {
                    Ok(()) => {
                        for pane in self.panes.iter_mut() {
                            pane.terminal.lock().unwrap().grid_mut().clear_dirty();
                            pane.redraw_pending = false;
                            pane.full_redraw_pending = false;
                        }
                    }
                    Err(RenderError::Timeout) => {
                        tracing::warn!("render timeout, skipping frame");
                    }
                    Err(RenderError::SurfaceLost) | Err(RenderError::Outdated) => {
                        tracing::warn!("surface lost/outdated, reconfiguring");
                        if let Some(window) = &self.window {
                            let size = window.inner_size();
                            renderer.resize(size);
                            for pane in self.panes.iter_mut() {
                                pane.full_redraw_pending = true;
                            }
                            window.request_redraw();
                        }
                    }
                    Err(RenderError::OutOfMemory) => {
                        tracing::error!("out of memory, shutting down PTYs");
                        for pane in self.panes.iter_mut() {
                            pane.runtime.signal_shutdown();
                        }
                        event_loop.exit();
                    }
                }
            }
            WindowEvent::CloseRequested => {
                tracing::info!("window close requested, shutting down");
                for pane in self.panes.iter_mut() {
                    pane.runtime.signal_shutdown();
                }
                event_loop.exit();
            }
            WindowEvent::Focused(focused) => {
                if let Some(ai) = self.active_index() {
                    let focus_active = self.panes[ai].terminal.lock().unwrap().focus_reporting();
                    if focus_active {
                        let seq: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
                        let _ = self.panes[ai].runtime.send_input(seq.to_vec());
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_cursor_position = Some(position);
                let Some(pi) = self.pane_index_at(position.x, position.y) else {
                    return;
                };
                let (mouse_mode, sgr_mouse, cols, rows) = {
                    let term = self.panes[pi].terminal.lock().unwrap();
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
                    let rect = self.panes[pi].rect;
                    let Some((col, row)) = mouse_cell_position(
                        position.x - rect.x as f64,
                        position.y - rect.y as f64,
                        metrics.cell_width,
                        metrics.cell_height,
                        cols,
                        rows,
                    ) else {
                        return;
                    };
                    let encoded = mouse_button_with_mods(button, self.modifiers, true);
                    let seq = encode_mouse_report(sgr_mouse, encoded, col, row, false);
                    let _ = self.panes[pi].runtime.send_input(seq);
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

                let Some(pos) = self.last_cursor_position else {
                    if state == ElementState::Released && self.pressed_mouse_button == Some(btn_num)
                    {
                        self.pressed_mouse_button = None;
                    }
                    return;
                };
                let Some(pi) = self.pane_index_at(pos.x, pos.y) else {
                    return;
                };

                // Clicking a pane focuses it.
                if state == ElementState::Pressed {
                    let clicked = self.panes[pi].id;
                    if self.active != clicked {
                        self.active = clicked;
                        self.request_redraw();
                    }
                }

                let (mouse_mode, sgr_mouse, cols, rows) = {
                    let term = self.panes[pi].terminal.lock().unwrap();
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
                if let Some(metrics) = self.font_metrics {
                    let rect = self.panes[pi].rect;
                    if let Some((col, row)) = mouse_cell_position(
                        pos.x - rect.x as f64,
                        pos.y - rect.y as f64,
                        metrics.cell_width,
                        metrics.cell_height,
                        cols,
                        rows,
                    ) {
                        let release = state == ElementState::Released;
                        let encoded = mouse_button_with_mods(btn_num, self.modifiers, false);
                        let seq = encode_mouse_report(sgr_mouse, encoded, col, row, release);
                        let _ = self.panes[pi].runtime.send_input(seq);
                    }
                }
                if state == ElementState::Released && self.pressed_mouse_button == Some(btn_num) {
                    self.pressed_mouse_button = None;
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let Some(pos) = self.last_cursor_position else {
                    return;
                };
                let Some(pi) = self.pane_index_at(pos.x, pos.y) else {
                    return;
                };
                let mouse_mode = self.panes[pi].terminal.lock().unwrap().mouse_mode();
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
                        self.panes[pi]
                            .terminal
                            .lock()
                            .unwrap()
                            .grid_mut()
                            .scroll_viewport(lines);
                        self.panes[pi].redraw_pending = true;
                        self.panes[pi].full_redraw_pending = true;
                        self.request_redraw();
                    }
                    return;
                }
                let button = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_x, y) => {
                        if y > 0.0 { 64 } else { 65 }
                    }
                    winit::event::MouseScrollDelta::PixelDelta(px) => {
                        if px.y > 0.0 { 64 } else { 65 }
                    }
                };
                if let Some(metrics) = self.font_metrics {
                    let (sgr_mouse, cols, rows) = {
                        let term = self.panes[pi].terminal.lock().unwrap();
                        (term.sgr_mouse(), term.grid().cols(), term.grid().rows())
                    };
                    let rect = self.panes[pi].rect;
                    let Some((col, row)) = mouse_cell_position(
                        pos.x - rect.x as f64,
                        pos.y - rect.y as f64,
                        metrics.cell_width,
                        metrics.cell_height,
                        cols,
                        rows,
                    ) else {
                        return;
                    };
                    let seq = encode_mouse_report(sgr_mouse, button, col, row, false);
                    let _ = self.panes[pi].runtime.send_input(seq);
                }
            }
            _ => {}
        }
    }
}

/// Append four thin background quads forming a border just inside `rect`.
fn push_border(out: &mut Vec<BackgroundInstance>, rect: PaneRect, color: [f32; 4]) {
    let t = BORDER_THICKNESS;
    let x = rect.x as f32;
    let y = rect.y as f32;
    let w = rect.width as f32;
    let h = rect.height as f32;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    // top, bottom, left, right
    out.push(BackgroundInstance {
        position: [x, y],
        size: [w, t],
        color,
    });
    out.push(BackgroundInstance {
        position: [x, y + h - t],
        size: [w, t],
        color,
    });
    out.push(BackgroundInstance {
        position: [x, y],
        size: [t, h],
        color,
    });
    out.push(BackgroundInstance {
        position: [x + w - t, y],
        size: [t, h],
        color,
    });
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
