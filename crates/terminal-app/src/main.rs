use std::error::Error;
use std::time::{Duration, Instant};

use terminal_app::config::Config;
use terminal_app::geometry::{PaneRect, pane_content_rect, pane_terminal_size};
use terminal_app::input::{
    encode_bracketed_paste, encode_mouse_report, encode_named_with_mode,
    encode_text_with_modifiers, motion_report_button, mouse_button_with_mods, mouse_cell_position,
    open_url, read_clipboard, should_report_mouse_input, write_clipboard,
};
use terminal_app::keybinds::Action;
use terminal_app::layout::{LayoutState, PaneId};
use terminal_app::pane::Pane;
use terminal_app::shell_integration::ShellIntegration;
use terminal_app::tab::Tab;
use terminal_app::window_chrome::apply_window_chrome;
use terminal_core::{MouseMode, SearchMatch, Selection, SelectionPoint, TerminalEvent};
use terminal_font::FontSystem;
use terminal_pty::{CommandSpec, PtySize};
use terminal_renderer::{HoverSpan, PanelChromeInstance, PreparedFrame, RenderError, Renderer};
use terminal_runtime::{RuntimeError, RuntimeEvent};

use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

use std::sync::Arc;

/// Half-period of the cursor blink (on duration == off duration).
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// A hyperlink the pointer is currently over: which pane it lives in, its destination, and
/// the cells to underline (in absolute logical coordinates so the highlight tracks scroll).
struct HoveredLink {
    pane: PaneId,
    url: String,
    spans: Vec<HoverSpan>,
}

/// An open scrollback search: the pane it targets, the query as typed so far, and the
/// current result set. Matches live in absolute logical coordinates (the selection's
/// space), so they stay anchored while the viewport scrolls; `dirty` marks them stale
/// after new PTY output or a relayout, and they are recomputed before the next frame.
struct SearchState {
    pane: PaneId,
    query: String,
    matches: Vec<SearchMatch>,
    /// Index into `matches` of the focused result.
    current: usize,
    dirty: bool,
}

struct App {
    window: Option<Arc<Window>>,
    renderer: Option<Renderer>,
    /// Shared glyph atlas / rasterizer. One per app so all panes share a single GPU atlas.
    fonts: Option<FontSystem>,
    /// All open tabs; each owns its own layout, panes, and focused pane.
    tabs: Vec<Tab>,
    /// Index of the currently visible tab in `tabs`.
    active_tab: usize,
    next_pane_id: PaneId,
    modifiers: ModifiersState,
    font_metrics: Option<terminal_font::FontMetrics>,
    last_cursor_position: Option<PhysicalPosition<f64>>,
    pressed_mouse_button: Option<u8>,
    /// The pane currently capturing a left-drag text selection, if any. While set, mouse
    /// motion updates that pane's selection instead of being reported to its program.
    selecting_pane: Option<PaneId>,
    /// Current phase of the cursor blink: true = the cursor is shown this phase.
    cursor_blink_on: bool,
    /// When the blink phase last flipped. `None` when no blinking cursor is active.
    last_blink_toggle: Option<Instant>,
    config: Option<Config>,
    /// Latest window size from a `Resized`/`ScaleFactorChanged` event, applied once
    /// per frame in `RedrawRequested`. Coalesces the flood of resize events winit
    /// emits during a drag into a single relayout per drawn frame.
    pending_resize: Option<winit::dpi::PhysicalSize<u32>>,
    /// The hyperlink under the pointer (OSC 8 or auto-detected URL), underlined while
    /// hovered and opened on Ctrl+click. `None` when the pointer is not over a link.
    hovered_link: Option<HoveredLink>,
    /// Whether the window cursor is currently the pointer (hand) icon, to avoid issuing a
    /// redundant `set_cursor` on every mouse move.
    cursor_is_pointer: bool,
    /// The scrollback search in progress, if any. Keyboard input is captured by the
    /// search bar while this is set and the searched pane keeps focus.
    search: Option<SearchState>,
    /// Prepared shell integration (OSC 133 injection). `None` until `resumed` builds it from
    /// config; decorates every spawned shell command via `apply_shell_integration`.
    shell_integration: Option<ShellIntegration>,
    /// Handle to wake the (idle, `Wait`-blocked) event loop. Cloned into a `Send + Sync`
    /// closure for each spawned pane's reader thread so async PTY output gets drained and
    /// rendered promptly instead of waiting for the next unrelated window event.
    proxy: winit::event_loop::EventLoopProxy<()>,
}

impl App {
    fn new(proxy: winit::event_loop::EventLoopProxy<()>) -> Self {
        Self {
            window: None,
            renderer: None,
            fonts: None,
            tabs: Vec::new(),
            active_tab: 0,
            next_pane_id: 1,
            modifiers: ModifiersState::empty(),
            font_metrics: None,
            last_cursor_position: None,
            pressed_mouse_button: None,
            selecting_pane: None,
            cursor_blink_on: true,
            last_blink_toggle: None,
            config: None,
            pending_resize: None,
            hovered_link: None,
            cursor_is_pointer: false,
            search: None,
            shell_integration: None,
            proxy,
        }
    }

    /// Build a `Send + Sync` wakeup closure from a proxy clone. Handed to each spawned pane
    /// so its reader/monitor threads can break the event loop out of its idle `Wait` sleep.
    fn make_wakeup(&self) -> Arc<dyn Fn() + Send + Sync> {
        let proxy = self.proxy.clone();
        Arc::new(move || {
            let _ = proxy.send_event(());
        })
    }

    fn alloc_id(&mut self) -> PaneId {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        id
    }

    fn current_tab(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    fn current_tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    fn active_index(&self) -> Option<usize> {
        self.current_tab().active_index()
    }

    fn pane_index_at(&self, x: f64, y: f64) -> Option<usize> {
        self.current_tab().pane_index_at(x, y)
    }

    /// The pixel area available for the active tab's panes. When more than one tab is open the
    /// top strip is reserved for the tab bar, so the area is shrunk from the top by its height;
    /// with a single tab (or before metrics are known) the whole window is returned verbatim.
    fn pane_area(&self) -> Option<PaneRect> {
        let mut area = self.window_rect()?;
        if self.tabs.len() > 1
            && let Some(metrics) = self.font_metrics
        {
            let h = terminal_app::tabbar::tab_bar_height(&metrics);
            area.y += h;
            area.height = area.height.saturating_sub(h);
        }
        Some(area)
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

    fn send_input_to_pane(&self, pane_index: usize, bytes: Vec<u8>) {
        let Some(pane) = self.current_tab().panes.get(pane_index) else {
            return;
        };
        if let Err(error) = pane.runtime.send_input(bytes) {
            tracing::warn!(pane_id = pane.id, %error, "failed to send input to pane");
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
        // Invalidate every tab's panes so a DPI change while background tabs exist stays
        // correct (their frame builders rebuild against the new atlas on next display).
        for pane in self.tabs.iter_mut().flat_map(|t| t.panes.iter_mut()) {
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
        let Some(area) = self.pane_area() else {
            return;
        };
        let Some(metrics) = self.font_metrics else {
            return;
        };
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let gap = config.panes.gap;
        // Clone to release the immutable `config` borrow before taking `&mut self.tabs[..]`.
        let chrome = config.panes.clone();
        let tab = &mut self.tabs[self.active_tab];
        for (id, outer_rect) in tab.layout.compute_rects(area, gap) {
            if let Some(pane) = tab.panes.iter_mut().find(|p| p.id == id) {
                let content_rect = pane_content_rect(outer_rect, &chrome);
                pane.set_rects(outer_rect, content_rect);
                pane.apply_size(pane_terminal_size(content_rect, metrics));
                // The grid is reshaped on resize, invalidating absolute-row selection coords.
                pane.selection = None;
                pane.redraw_pending = true;
                pane.full_redraw_pending = true;
            }
        }
        // Reflow moves content across rows, so search match coordinates are stale too;
        // unlike the selection the query survives — results recompute before the next frame.
        if let Some(s) = self.search.as_mut() {
            s.dirty = true;
        }
        self.request_redraw();
    }

    fn default_shell() -> CommandSpec {
        match std::env::var("SHELL") {
            Ok(shell) if !shell.is_empty() => CommandSpec::new(shell),
            _ => CommandSpec::new("/bin/sh"),
        }
    }

    /// Build the default shell command, inheriting the focused pane's working directory and
    /// applying shell integration.
    fn inherited_shell_command(&self) -> CommandSpec {
        let cwd = self
            .active_index()
            .and_then(|i| self.current_tab().panes[i].working_directory());
        let mut command = Self::default_shell();
        if let Some(dir) = cwd {
            command = command.cwd(dir);
        }
        self.apply_shell_integration(command)
    }

    /// Decorate a shell command with OSC 133 integration, if it was prepared and enabled.
    /// A no-op (returns the command unchanged) when integration is off or the shell is
    /// unrecognized.
    fn apply_shell_integration(&self, command: CommandSpec) -> CommandSpec {
        match &self.shell_integration {
            Some(integration) => integration.apply(command),
            None => command,
        }
    }

    /// Sync the OS window title to the active tab's title, if a window exists.
    fn sync_window_title(&self) {
        let title = self.current_tab().title.clone();
        if let Some(window) = &self.window {
            window.set_title(&title);
        }
    }

    /// Split the focused pane, opening a new pane in the clockwise (right/bottom) half.
    /// Ignored once the maximum pane count is reached. The new pane inherits the focused
    /// pane's working directory.
    fn split_active(&mut self) {
        if self.current_tab().layout.is_full() {
            tracing::debug!("split ignored: maximum panes reached");
            return;
        }
        let Some(area) = self.pane_area() else {
            return;
        };
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let palette = config.palette.clone();
        let pane_gap = config.panes.gap;

        let command = self.inherited_shell_command();

        let new_id = self.alloc_id();
        let active = self.current_tab().active;
        if !self
            .current_tab_mut()
            .layout
            .split(active, new_id, area, pane_gap)
        {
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
        let wakeup = self.make_wakeup();
        match Pane::spawn(
            new_id,
            palette,
            command,
            placeholder,
            placeholder_rect,
            wakeup,
        ) {
            Ok(pane) => {
                let tab = self.current_tab_mut();
                tab.panes.push(pane);
                tab.active = new_id;
                self.recompute_layout();
            }
            Err(e) => {
                tracing::error!("failed to spawn split pane: {}", e);
                self.current_tab_mut().layout.remove(new_id);
            }
        }
    }

    /// Move focus to the next pane in stable traversal order.
    fn cycle_focus(&mut self) {
        let ids = self.current_tab().layout.ordered_ids();
        if ids.len() < 2 {
            return;
        }
        if let Some(pos) = ids.iter().position(|id| *id == self.current_tab().active) {
            self.current_tab_mut().active = ids[(pos + 1) % ids.len()];
            self.request_redraw();
        }
    }

    /// Make `index` the active tab, resizing its panes (which may carry stale placeholder
    /// rects) and repainting. The single choke-point every tab switch routes through.
    fn switch_to_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || index == self.active_tab {
            return;
        }
        self.active_tab = index;
        // Resizes the now-visible tab's panes and flags them for a full redraw.
        self.recompute_layout();
        self.sync_window_title();
        self.request_redraw();
    }

    /// Open a fresh tab with a single shell pane and switch to it. The new shell inherits the
    /// current focused pane's working directory, mirroring `split_active`'s spawn setup.
    fn new_tab(&mut self) {
        let Some(area) = self.pane_area() else {
            return;
        };
        let Some(metrics) = self.font_metrics else {
            return;
        };
        let Some(config) = self.config.as_ref() else {
            return;
        };
        let palette = config.palette.clone();
        // Clone to release the immutable `config` borrow before taking `&mut self`.
        let chrome = config.panes.clone();

        let command = self.inherited_shell_command();

        // Size the PTY from the full area up front so the shell starts at a sane size; the
        // relayout that follows assigns the pane's true rect.
        let content = pane_content_rect(area, &chrome);
        let pty_size = pane_terminal_size(content, metrics);
        let id = self.alloc_id();
        let wakeup = self.make_wakeup();
        match Pane::spawn(id, palette, command, pty_size, area, wakeup) {
            Ok(pane) => {
                let tab = Tab::new(LayoutState::new(id), pane, id, "Terminal".to_string());
                self.tabs.push(tab);
                self.active_tab = self.tabs.len() - 1;
                self.recompute_layout();
                self.sync_window_title();
                self.request_redraw();
            }
            Err(e) => {
                tracing::error!("failed to spawn tab pane: {}", e);
            }
        }
    }

    /// Switch to the next tab, wrapping around. No-op with a single tab.
    fn next_tab(&mut self) {
        if self.tabs.len() <= 1 {
            return;
        }
        self.switch_to_tab(wrapping_next(self.active_tab, self.tabs.len()));
    }

    /// Switch to the previous tab, wrapping around. No-op with a single tab.
    fn prev_tab(&mut self) {
        if self.tabs.len() <= 1 {
            return;
        }
        self.switch_to_tab(wrapping_prev(self.active_tab, self.tabs.len()));
    }

    /// Jump to the `n`-th tab (1-based). Out-of-range `n` is ignored.
    fn go_to_tab(&mut self, n: usize) {
        if n >= 1 && n <= self.tabs.len() {
            self.switch_to_tab(n - 1);
        }
    }

    /// Close the current tab, shutting down all its panes. Closing the only tab quits.
    fn close_tab(&mut self, event_loop: &ActiveEventLoop) {
        // Closing the active tab always changes which tab is shown, so `close_tab_at` takes its
        // relayout+title path here; this is the active-tab special case of the same routine.
        self.close_tab_at(self.active_tab, event_loop);
    }

    /// Remove the tab at `index` and fix up `active_tab` so it keeps pointing at the same
    /// logical tab where possible. Returns whether the active tab effectively changed (the
    /// removed tab was the active one, or the active tab shifted) so the caller can relayout.
    /// The caller is responsible for shutting down the removed tab's panes first.
    fn remove_tab_fixup_active(&mut self, index: usize) -> bool {
        self.tabs.remove(index);
        if index < self.active_tab {
            // A tab before the active one went away; shift the index to follow it.
            self.active_tab -= 1;
            false
        } else if index == self.active_tab {
            // The active tab itself closed; clamp to stay in range and relayout the new one.
            self.active_tab = self.active_tab.min(self.tabs.len() - 1);
            true
        } else {
            // A later tab closed; the active tab is unaffected.
            false
        }
    }

    /// Close the tab at an arbitrary `index`, shutting down all its panes (used by middle-click
    /// on the tab bar). Out-of-range `index` is ignored. Closing the only tab quits. Otherwise the
    /// tab is removed with `active_tab` fixed up, relaying out and resyncing the title only when
    /// the active tab effectively changed, mirroring `close_pane`'s background-tab path.
    fn close_tab_at(&mut self, index: usize, event_loop: &ActiveEventLoop) {
        if index >= self.tabs.len() {
            return;
        }
        for pane in &mut self.tabs[index].panes {
            pane.runtime.signal_shutdown();
        }
        if self.tabs.len() == 1 {
            event_loop.exit();
            return;
        }
        let changed = self.remove_tab_fixup_active(index);
        if changed {
            self.recompute_layout();
            self.sync_window_title();
        }
        self.request_redraw();
    }

    /// Close a pane: shut down its runtime and collapse its slot in its tab's layout tree.
    /// Closing the last pane of a tab closes that whole tab; closing the last pane of the
    /// last tab quits the application.
    fn close_pane(&mut self, id: PaneId, event_loop: &ActiveEventLoop) {
        // A search targeting the closing pane dies with it.
        if self.search.as_ref().map(|s| s.pane) == Some(id) {
            self.search = None;
        }
        // Locate the tab owning this pane (may be a background tab, e.g. its shell ran `exit`).
        let Some(ti) = self
            .tabs
            .iter()
            .position(|t| t.panes.iter().any(|p| p.id == id))
        else {
            return;
        };

        if self.tabs[ti].layout.len() <= 1 {
            // Last pane of this tab: shut it down, then either quit (only tab) or drop the tab.
            if let Some(pane) = self.tabs[ti].panes.iter_mut().find(|p| p.id == id) {
                pane.runtime.signal_shutdown();
            }
            if self.tabs.len() == 1 {
                event_loop.exit();
                return;
            }
            if self.remove_tab_fixup_active(ti) {
                self.recompute_layout();
                self.sync_window_title();
            }
            self.request_redraw();
            return;
        }

        let tab = &mut self.tabs[ti];
        let was_active = tab.active == id;
        if !tab.layout.remove(id) {
            return;
        }
        if let Some(pos) = tab.panes.iter().position(|p| p.id == id) {
            let mut pane = tab.panes.remove(pos);
            pane.runtime.signal_shutdown();
        }
        if was_active && let Some(first) = tab.layout.ordered_ids().first() {
            tab.active = *first;
        }
        if ti == self.active_tab {
            self.recompute_layout();
        }
    }

    fn drain_runtime_events(&mut self, event_loop: &ActiveEventLoop) {
        let mut closed: Vec<PaneId> = Vec::new();
        let mut need_redraw = false;

        // Drain every pane of every tab so background tabs keep ingesting PTY output.
        for t in 0..self.tabs.len() {
            for i in 0..self.tabs[t].panes.len() {
                loop {
                    match self.tabs[t].panes[i].runtime.recv_timeout(Duration::ZERO) {
                        Ok(RuntimeEvent::OutputProcessed) => {
                            self.tabs[t].panes[i].redraw_pending = true;
                            need_redraw = true;
                            // New output shifts absolute rows once scrollback prunes and
                            // can add matches: recompute the search before the next frame.
                            let pane_id = self.tabs[t].panes[i].id;
                            if let Some(s) = self.search.as_mut()
                                && s.pane == pane_id
                            {
                                s.dirty = true;
                            }
                        }
                        Ok(RuntimeEvent::ChildExited(status)) => {
                            tracing::info!(
                                "pane {} child exited: {}",
                                self.tabs[t].panes[i].id,
                                status
                            );
                            closed.push(self.tabs[t].panes[i].id);
                            break;
                        }
                        Ok(RuntimeEvent::Fatal(error)) => {
                            tracing::error!(
                                "pane {} fatal runtime error: {}",
                                self.tabs[t].panes[i].id,
                                error
                            );
                            closed.push(self.tabs[t].panes[i].id);
                            break;
                        }
                        Ok(RuntimeEvent::Terminal(event)) => {
                            let id = self.tabs[t].panes[i].id;
                            self.handle_terminal_event(id, event);
                        }
                        Err(RuntimeError::Timeout) => break,
                        Err(RuntimeError::ChannelClosed) => {
                            closed.push(self.tabs[t].panes[i].id);
                            break;
                        }
                        Err(e) => {
                            tracing::warn!("runtime recv error: {}", e);
                            break;
                        }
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
                // The label tracks each tab's focused pane: find the tab whose active pane is
                // the reporter and update its title. Titles from non-focused panes are ignored.
                if let Some(ti) = self.tabs.iter().position(|t| t.active == pane_id) {
                    self.tabs[ti].title = title.clone();
                    if ti == self.active_tab
                        && let Some(window) = &self.window
                    {
                        window.set_title(&title);
                    }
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

    /// Convert a physical cursor position to an absolute logical cell in pane `pi`, clamped
    /// to that pane's grid. The logical row matches the renderer's mapping
    /// (`scrollback_len - viewport_offset + visible_row`) so a selection stays anchored to
    /// its content while the viewport is scrolled.
    fn logical_cell_at(&self, pi: usize, pos: PhysicalPosition<f64>) -> Option<SelectionPoint> {
        let metrics = self.font_metrics?;
        let cell_w = metrics.cell_width as f64;
        let cell_h = metrics.cell_height as f64;
        if cell_w <= 0.0 || cell_h <= 0.0 {
            return None;
        }
        let rect = self.current_tab().panes[pi].content_rect;
        let (cols, rows, sb_len, viewport_offset) = {
            let term = self.current_tab().panes[pi].terminal.lock().unwrap();
            (
                term.grid().cols(),
                term.grid().rows(),
                term.scrollback().total_rows(),
                term.grid().viewport_offset(),
            )
        };
        if cols == 0 || rows == 0 {
            return None;
        }
        let lx = (pos.x - rect.x as f64).max(0.0);
        let ly = (pos.y - rect.y as f64).max(0.0);
        let col = ((lx / cell_w) as usize).min(cols - 1);
        let visible_row = ((ly / cell_h) as usize).min(rows - 1);
        let logical_row = sb_len.saturating_sub(viewport_offset) + visible_row;
        Some(SelectionPoint::new(logical_row, col))
    }

    /// Resolve the link under physical position `pos` in pane `pi`, preferring an explicit
    /// OSC 8 hyperlink and falling back to an auto-detected URL in the visible text. Returns
    /// the destination URL and the cells to underline, in absolute logical coordinates.
    fn link_under(
        &self,
        pi: usize,
        pos: PhysicalPosition<f64>,
    ) -> Option<(String, Vec<HoverSpan>)> {
        let metrics = self.font_metrics?;
        let rect = self.current_tab().panes[pi].content_rect;
        let term = self.current_tab().panes[pi].terminal.lock().unwrap();
        let cols = term.grid().cols();
        let rows = term.grid().rows();
        let (col, row) = mouse_cell_position(
            pos.x - rect.x as f64,
            pos.y - rect.y as f64,
            metrics.cell_width,
            metrics.cell_height,
            cols,
            rows,
        )?;
        let (col, row) = (col as usize, row as usize);
        let link = term
            .hyperlink_at(row, col)
            .or_else(|| term.link_at(row, col))?;
        // Map visible-row spans to absolute logical rows so the overlay stays anchored
        // while the viewport scrolls (the renderer maps them back per frame).
        let base = term
            .scrollback()
            .total_rows()
            .saturating_sub(term.grid().viewport_offset());
        let spans = link
            .spans
            .iter()
            .map(|s| HoverSpan {
                logical_row: base + s.row,
                start_col: s.start_col,
                end_col: s.end_col,
            })
            .collect();
        Some((link.url, spans))
    }

    /// Recompute the hovered link in pane `pi` at `pos` and, if it changed, refresh the
    /// affected panes and the pointer cursor.
    fn update_hover(&mut self, pi: usize, pos: PhysicalPosition<f64>) {
        let pane_id = self.current_tab().panes[pi].id;
        let new_link = self.link_under(pi, pos);

        let unchanged = match (&self.hovered_link, &new_link) {
            (None, None) => true,
            (Some(h), Some((url, spans))) => {
                h.pane == pane_id && &h.url == url && &h.spans == spans
            }
            _ => false,
        };
        if unchanged {
            return;
        }

        // Repaint the pane losing the highlight (if different) and the one gaining it.
        if let Some(prev) = &self.hovered_link
            && let Some(prev_idx) = self
                .current_tab()
                .panes
                .iter()
                .position(|p| p.id == prev.pane)
        {
            self.current_tab_mut().panes[prev_idx].redraw_pending = true;
        }
        self.current_tab_mut().panes[pi].redraw_pending = true;

        match new_link {
            Some((url, spans)) => {
                self.hovered_link = Some(HoveredLink {
                    pane: pane_id,
                    url,
                    spans,
                });
                self.set_cursor_pointer(true);
            }
            None => {
                self.hovered_link = None;
                self.set_cursor_pointer(false);
            }
        }
        self.request_redraw();
    }

    /// Drop any hovered link and repaint its pane (e.g. when the pointer leaves content or
    /// the viewport scrolls, invalidating the cached cell coordinates).
    fn clear_hover(&mut self) {
        let Some(prev) = self.hovered_link.take() else {
            return;
        };
        if let Some(idx) = self
            .current_tab()
            .panes
            .iter()
            .position(|p| p.id == prev.pane)
        {
            self.current_tab_mut().panes[idx].redraw_pending = true;
        }
        self.set_cursor_pointer(false);
        self.request_redraw();
    }

    /// Switch the window cursor between the pointer (hand) and the default, skipping the call
    /// when already in the requested state.
    fn set_cursor_pointer(&mut self, pointer: bool) {
        if self.cursor_is_pointer == pointer {
            return;
        }
        self.cursor_is_pointer = pointer;
        if let Some(window) = &self.window {
            let icon = if pointer {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            };
            window.set_cursor(icon);
        }
    }

    /// Open the link under `pos` in pane `pi` (Ctrl+click). Returns true if a link was found
    /// and handed to the OS opener.
    fn open_link_at(&mut self, pi: usize, pos: PhysicalPosition<f64>) -> bool {
        if let Some((url, _)) = self.link_under(pi, pos) {
            open_url(&url);
            true
        } else {
            false
        }
    }

    /// Begin a left-drag selection in pane `pi`, replacing any prior selection.
    fn begin_selection(&mut self, pi: usize, pos: PhysicalPosition<f64>) {
        if let Some(point) = self.logical_cell_at(pi, pos) {
            let tab = self.current_tab_mut();
            tab.panes[pi].selection = Some(Selection::new(point));
            self.selecting_pane = Some(self.current_tab().panes[pi].id);
            self.current_tab_mut().panes[pi].redraw_pending = true;
            self.request_redraw();
        }
    }

    /// Extend the in-progress selection to the cursor position.
    fn update_selection(&mut self, pos: PhysicalPosition<f64>) {
        let Some(pane_id) = self.selecting_pane else {
            return;
        };
        let Some(pi) = self
            .current_tab()
            .panes
            .iter()
            .position(|p| p.id == pane_id)
        else {
            return;
        };
        if let Some(point) = self.logical_cell_at(pi, pos)
            && let Some(sel) = self.current_tab_mut().panes[pi].selection.as_mut()
            && sel.head != point
        {
            sel.head = point;
            self.current_tab_mut().panes[pi].redraw_pending = true;
            self.request_redraw();
        }
    }

    /// Finish an in-progress drag, copying the selection to the primary selection
    /// (copy-on-select), matching the X11/Wayland middle-click paste convention.
    fn finish_selection(&mut self) {
        let Some(pane_id) = self.selecting_pane.take() else {
            return;
        };
        let Some(pi) = self
            .current_tab()
            .panes
            .iter()
            .position(|p| p.id == pane_id)
        else {
            return;
        };
        if let Some(sel) = self.current_tab().panes[pi].selection {
            let text = self.current_tab().panes[pi]
                .terminal
                .lock()
                .unwrap()
                .selection_text(&sel);
            if !text.is_empty() {
                write_clipboard(&text, true);
            }
        }
    }

    fn finish_mouse_release(&mut self, btn_num: u8) {
        if self.pressed_mouse_button == Some(btn_num) {
            self.pressed_mouse_button = None;
        }
        if btn_num == 0 {
            self.finish_selection();
        }
    }

    /// Copy the active pane's selection to the system clipboard (Ctrl+Shift+C).
    fn copy_active_selection(&mut self) {
        let Some(ai) = self.active_index() else {
            return;
        };
        if let Some(sel) = self.current_tab().panes[ai].selection {
            let text = self.current_tab().panes[ai]
                .terminal
                .lock()
                .unwrap()
                .selection_text(&sel);
            if !text.is_empty() {
                write_clipboard(&text, false);
            }
        }
    }

    /// Whether the focused pane's cursor is currently both visible and set to blink.
    fn active_cursor_blinks(&self) -> bool {
        self.active_index()
            .map(|i| {
                let term = self.current_tab().panes[i].terminal.lock().unwrap();
                let cursor = term.cursor();
                cursor.visible && cursor.blink
            })
            .unwrap_or(false)
    }

    /// Drive the cursor blink clock. Toggles the blink phase every
    /// [`CURSOR_BLINK_INTERVAL`] while the focused pane wants a blinking cursor, and snaps
    /// the cursor back to visible when blinking stops. Called once per event-loop wake.
    fn advance_cursor_blink(&mut self) {
        if self.active_cursor_blinks() {
            let now = Instant::now();
            let last = *self.last_blink_toggle.get_or_insert(now);
            if now.duration_since(last) >= CURSOR_BLINK_INTERVAL {
                self.cursor_blink_on = !self.cursor_blink_on;
                self.last_blink_toggle = Some(now);
                self.request_redraw();
            }
        } else if self.last_blink_toggle.is_some() || !self.cursor_blink_on {
            self.cursor_blink_on = true;
            self.last_blink_toggle = None;
            self.request_redraw();
        }
    }

    /// Send `text` to pane `pi`, wrapping it for bracketed paste when the program enabled it.
    fn paste_into_pane(&mut self, pi: usize, text: String) {
        let bracketed = self.current_tab().panes[pi]
            .terminal
            .lock()
            .unwrap()
            .bracketed_paste();
        let bytes = if bracketed {
            encode_bracketed_paste(&text)
        } else {
            text.into_bytes()
        };
        self.send_input_to_pane(pi, bytes);
    }

    /// Open the search bar on the focused pane, or close it if already open.
    fn toggle_search(&mut self) {
        if self.search.is_some() {
            self.close_search();
            return;
        }
        self.search = Some(SearchState {
            pane: self.current_tab().active,
            query: String::new(),
            matches: Vec::new(),
            current: 0,
            dirty: false,
        });
        self.request_redraw();
    }

    /// Dismiss the search bar. The per-frame `set_search` in the render loop clears the
    /// match tint on the next redraw.
    fn close_search(&mut self) {
        if self.search.take().is_some() {
            self.request_redraw();
        }
    }

    /// Re-run the open search against its pane's current buffer. With `query_changed`
    /// the focus jumps to the bottom-most (most recent) match and is revealed; otherwise
    /// (stale results after new output) the focused index is just clamped into range.
    fn refresh_search(&mut self, query_changed: bool) {
        let Some((pane_id, query)) = self.search.as_ref().map(|s| (s.pane, s.query.clone())) else {
            return;
        };
        let Some(pi) = self
            .current_tab()
            .panes
            .iter()
            .position(|p| p.id == pane_id)
        else {
            self.close_search();
            return;
        };
        let matches = self.current_tab().panes[pi]
            .terminal
            .lock()
            .unwrap()
            .search(&query);
        let state = self.search.as_mut().expect("checked above");
        state.dirty = false;
        state.current = if query_changed {
            matches.len().saturating_sub(1)
        } else {
            state.current.min(matches.len().saturating_sub(1))
        };
        state.matches = matches;
        if query_changed {
            self.reveal_current_match();
        }
        self.request_redraw();
    }

    /// Move the focused match by `delta` (wrapping) and scroll it into view. Negative
    /// delta walks toward older output, positive toward newer.
    fn search_step(&mut self, delta: isize) {
        let Some(state) = self.search.as_mut() else {
            return;
        };
        let len = state.matches.len() as isize;
        if len == 0 {
            return;
        }
        state.current = ((state.current as isize + delta).rem_euclid(len)) as usize;
        self.reveal_current_match();
    }

    /// Scroll the searched pane so the focused match is visible, centering it when it is
    /// currently off-screen (an already-visible match leaves the viewport alone).
    fn reveal_current_match(&mut self) {
        let Some(state) = self.search.as_ref() else {
            return;
        };
        let pane_id = state.pane;
        let Some(row) = state
            .matches
            .get(state.current)
            .and_then(|m| m.spans.first())
            .map(|s| s.row)
        else {
            return;
        };
        let Some(pi) = self
            .current_tab()
            .panes
            .iter()
            .position(|p| p.id == pane_id)
        else {
            return;
        };
        {
            let mut term = self.current_tab().panes[pi].terminal.lock().unwrap();
            let sb_len = term.scrollback().total_rows();
            let rows = term.grid().rows();
            let offset = term.grid().viewport_offset();
            let top = sb_len.saturating_sub(offset);
            if row < top || row >= top + rows {
                let target_top = row.saturating_sub(rows / 2);
                let target_offset = sb_len.saturating_sub(target_top);
                // scroll_viewport clamps to the valid range on both ends.
                term.grid_mut()
                    .scroll_viewport(target_offset as isize - offset as isize);
            }
        }
        let tab = self.current_tab_mut();
        tab.panes[pi].redraw_pending = true;
        tab.panes[pi].full_redraw_pending = true;
        self.request_redraw();
    }

    /// Handle a key press while the search bar is open. Returns true when the key was
    /// consumed by the search (which is every key: the mode is modal — keymap chords were
    /// already dispatched by the caller). Returns false when search is closed or its pane
    /// lost focus, in which case the bar is dismissed and the key processes normally.
    fn handle_search_key(&mut self, event: &winit::event::KeyEvent) -> bool {
        let Some(state) = self.search.as_ref() else {
            return false;
        };
        if state.pane != self.current_tab().active {
            self.close_search();
            return false;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.close_search();
                true
            }
            // Enter walks toward older output (the natural direction when searching
            // history from the prompt); Shift+Enter and the arrows go the other way.
            Key::Named(NamedKey::Enter) => {
                let delta = if self.modifiers.contains(ModifiersState::SHIFT) {
                    1
                } else {
                    -1
                };
                self.search_step(delta);
                true
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.search_step(-1);
                true
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.search_step(1);
                true
            }
            Key::Named(NamedKey::Backspace) => {
                let state = self.search.as_mut().expect("checked above");
                if state.query.pop().is_some() {
                    self.refresh_search(true);
                } else {
                    self.request_redraw();
                }
                true
            }
            Key::Character(text)
                if !self.modifiers.intersects(
                    ModifiersState::CONTROL | ModifiersState::ALT | ModifiersState::SUPER,
                ) =>
            {
                let state = self.search.as_mut().expect("checked above");
                state.query.push_str(text);
                self.refresh_search(true);
                true
            }
            _ => true,
        }
    }

    /// Perform a keymap-bound action. Returns true if the key was consumed and must not be
    /// forwarded to the PTY; false means the key should fall through to PTY encoding (only
    /// scroll actions while the program has mouse mode enabled return false).
    fn dispatch_action(&mut self, action: Action, event_loop: &ActiveEventLoop) -> bool {
        match action {
            Action::Split => {
                self.split_active();
                true
            }
            Action::CycleFocus => {
                self.cycle_focus();
                true
            }
            Action::ClosePane => {
                self.close_pane(self.current_tab().active, event_loop);
                true
            }
            Action::NewTab => {
                self.new_tab();
                true
            }
            Action::NextTab => {
                self.next_tab();
                true
            }
            Action::PrevTab => {
                self.prev_tab();
                true
            }
            Action::CloseTab => {
                self.close_tab(event_loop);
                true
            }
            Action::GoToTab(n) => {
                self.go_to_tab(n as usize);
                true
            }
            Action::Search => {
                self.toggle_search();
                true
            }
            Action::Copy => {
                // Copy the current selection. Always consumed so it never reaches the PTY
                // as Ctrl+C (SIGINT); a no-op when there is no selection.
                self.copy_active_selection();
                true
            }
            Action::Paste => {
                // Consumed even when there is no pane or the clipboard is empty, matching the
                // old Shift+Insert path which returned after attempting the read.
                if let Some(ai) = self.active_index()
                    && let Some(text) = read_clipboard(false)
                {
                    self.paste_into_pane(ai, text);
                }
                true
            }
            Action::ScrollPageUp | Action::ScrollPageDown => {
                let Some(ai) = self.active_index() else {
                    return true;
                };
                // In mouse mode, PageUp/PageDown are sent to the program: fall through to
                // PTY encoding rather than scrolling the viewport.
                let mouse_mode = self.current_tab().panes[ai]
                    .terminal
                    .lock()
                    .unwrap()
                    .mouse_mode();
                if mouse_mode != MouseMode::None {
                    return false;
                }
                let mut term = self.current_tab().panes[ai].terminal.lock().unwrap();
                let half_page = (term.grid().rows() / 2).max(1) as isize;
                let delta = if action == Action::ScrollPageUp {
                    half_page
                } else {
                    -half_page
                };
                term.grid_mut().scroll_viewport(delta);
                drop(term);
                let tab = self.current_tab_mut();
                tab.panes[ai].redraw_pending = true;
                tab.panes[ai].full_redraw_pending = true;
                self.request_redraw();
                true
            }
            Action::PrevPrompt | Action::NextPrompt => {
                // Jump the viewport between OSC 133 shell-prompt marks. A no-op (no marks, or
                // already at the end) leaves the viewport untouched. Always consumed: this is a
                // deliberate navigation chord, not something the program should receive.
                let Some(ai) = self.active_index() else {
                    return true;
                };
                let moved = {
                    let mut term = self.current_tab().panes[ai].terminal.lock().unwrap();
                    if action == Action::PrevPrompt {
                        term.scroll_to_prev_prompt()
                    } else {
                        term.scroll_to_next_prompt()
                    }
                };
                if moved {
                    let tab = self.current_tab_mut();
                    tab.panes[ai].redraw_pending = true;
                    tab.panes[ai].full_redraw_pending = true;
                    self.request_redraw();
                }
                true
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let config = Config::load();

        let window_attrs = Window::default_attributes()
            .with_title("Terminal")
            .with_inner_size(winit::dpi::PhysicalSize::new(800u32, 600u32))
            .with_transparent(config.window.blur || config.window.opacity < 1.0);

        let window = match event_loop.create_window(window_attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                print_error_chain(&e);
                event_loop.exit();
                return;
            }
        };
        apply_window_chrome(&window, &config.window);

        let scale = window.scale_factor();
        let mut background = config.palette.background;
        background[3] = config.window.opacity;
        let palette = config.palette.clone();
        let pane_chrome = config.panes.clone();
        // Materialize the shell-integration scripts (if enabled) before the first shell spawns.
        self.shell_integration = Some(ShellIntegration::prepare(config.shell_integration));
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
        let content_area = pane_content_rect(area, &pane_chrome);
        let pty_size = pane_terminal_size(content_area, metrics);
        let id = self.alloc_id();
        let wakeup = self.make_wakeup();
        let command = self.apply_shell_integration(Self::default_shell());
        let mut pane = match Pane::spawn(id, palette, command, pty_size, area, wakeup) {
            Ok(p) => p,
            Err(e) => {
                print_error_chain(e.as_ref());
                event_loop.exit();
                return;
            }
        };
        pane.set_rects(area, content_area);

        self.window = Some(window);
        self.renderer = Some(renderer);
        let tab = Tab::new(LayoutState::new(id), pane, id, "Terminal".to_string());
        self.tabs.push(tab);
        self.active_tab = 0;
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.drain_runtime_events(event_loop);
        self.advance_cursor_blink();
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

                // Keymap-bound chords take priority over PTY input. A consumed action
                // returns; a non-consumed one (scroll while the program owns mouse mode)
                // falls through to PTY encoding below with the same key.
                if let Some(action) = self
                    .config
                    .as_ref()
                    .and_then(|c| c.keymap.lookup(self.modifiers, &event.logical_key))
                    && self.dispatch_action(action, event_loop)
                {
                    return;
                }

                // An open search bar captures whatever the keymap didn't: characters
                // edit the query instead of reaching the PTY.
                if self.handle_search_key(&event) {
                    return;
                }

                let Some(ai) = self.active_index() else {
                    return;
                };

                match &event.logical_key {
                    Key::Named(named) => {
                        let (application_cursor, keyboard_mode) = {
                            let terminal = self.current_tab().panes[ai].terminal.lock().unwrap();
                            (
                                terminal.application_cursor_mode(),
                                terminal.keyboard_encoding_mode(),
                            )
                        };
                        if let Some(bytes) = encode_named_with_mode(
                            *named,
                            self.modifiers,
                            application_cursor,
                            keyboard_mode,
                        ) {
                            self.send_input_to_pane(ai, bytes);
                        }
                    }
                    Key::Character(text) => {
                        let bytes = encode_text_with_modifiers(text, self.modifiers);
                        self.send_input_to_pane(ai, bytes);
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
                // Recompute stale search results (new output / relayout) before building
                // the frame so highlights and the counter reflect the current buffer.
                if self.search.as_ref().is_some_and(|s| s.dirty) {
                    self.refresh_search(false);
                }
                let (Some(renderer), Some(fonts)) = (self.renderer.as_mut(), self.fonts.as_mut())
                else {
                    return;
                };

                // Only the active tab's panes are rendered. Capture its focused pane id up
                // front so the borrow-checker is happy inside the `iter_mut()` loops below.
                let active_tab = self.active_tab;
                let active = self.tabs[active_tab].active;

                let mut combined = PreparedFrame::default();
                if let Some(config) = self.config.as_ref() {
                    let mut fill = config.palette.background;
                    fill[3] = config.window.opacity;
                    for pane in &self.tabs[active_tab].panes {
                        let border_color = if pane.id == active {
                            config.panes.focused_border
                        } else {
                            config.panes.inactive_border
                        };
                        combined.panel_chrome.push(PanelChromeInstance {
                            position: [pane.outer_rect.x as f32, pane.outer_rect.y as f32],
                            size: [pane.outer_rect.width as f32, pane.outer_rect.height as f32],
                            radius: config.panes.radius,
                            border_width: config.panes.border_width,
                            fill_color: fill,
                            border_color,
                        });
                    }
                }

                // The hovered link belongs to a single pane; capture its id + cells so the
                // per-pane loop below can feed the overlay without re-borrowing `self`.
                let hovered_pane = self.hovered_link.as_ref().map(|h| h.pane);
                let hovered_spans = self.hovered_link.as_ref().map(|h| h.spans.as_slice());

                // Likewise for the search: flatten the matches into highlight spans once,
                // splitting out the focused match so it can be tinted more strongly.
                let search_overlay = self.search.as_ref().map(|s| {
                    let mut all = Vec::new();
                    let mut focus = Vec::new();
                    for (i, m) in s.matches.iter().enumerate() {
                        let dst = if i == s.current { &mut focus } else { &mut all };
                        dst.extend(m.spans.iter().map(|sp| HoverSpan {
                            logical_row: sp.row,
                            start_col: sp.start_col,
                            end_col: sp.end_col,
                        }));
                    }
                    (s.pane, all, focus)
                });

                for pane in self.tabs[active_tab].panes.iter_mut() {
                    {
                        let mut term = pane.terminal.lock().unwrap();
                        if term.needs_auto_scroll() {
                            term.clear_auto_scroll();
                            pane.redraw_pending = true;
                            pane.full_redraw_pending = true;
                        }
                    }

                    let hover = if hovered_pane == Some(pane.id) {
                        hovered_spans.unwrap_or(&[]).to_vec()
                    } else {
                        Vec::new()
                    };
                    pane.frame_builder.set_hover(hover);

                    // Feed (or clear) the search tint; clearing keeps panes from holding a
                    // stale highlight after the bar closes or moves to another pane.
                    match &search_overlay {
                        Some((pid, all, focus)) if *pid == pane.id => {
                            pane.frame_builder.set_search(all.clone(), focus.clone());
                        }
                        _ => pane.frame_builder.set_search(Vec::new(), Vec::new()),
                    }

                    let mut pf = {
                        let term = pane.terminal.lock().unwrap();
                        // The active pane shows its cursor; suppress it during the "off"
                        // phase of a blink so a blinking cursor visibly flashes.
                        let blink_hidden = {
                            let cursor = term.cursor();
                            cursor.blink && !self.cursor_blink_on
                        };
                        let cursor_visual = pane.id == active && !blink_hidden;
                        let selection = pane.selection.as_ref();
                        if pane.full_redraw_pending {
                            pane.frame_builder.prepare_full_with_cursor(
                                &term,
                                fonts,
                                cursor_visual,
                                selection,
                            )
                        } else {
                            pane.frame_builder.prepare_dirty_with_cursor(
                                &term,
                                fonts,
                                cursor_visual,
                                selection,
                            )
                        }
                    };

                    let ox = pane.content_rect.x as f32;
                    let oy = pane.content_rect.y as f32;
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

                // Tab bar: a top strip with one labeled segment per tab, shown only with more
                // than one tab open. Built before the atlas upload so any freshly rasterized
                // label glyphs are uploaded this frame. `pane_area` reserves the same strip, so
                // the bar and panes don't overlap and no translation is needed here.
                if self.tabs.len() > 1
                    && let Some(metrics) = self.font_metrics
                    && let Some(config) = self.config.as_ref()
                {
                    let width = self
                        .window
                        .as_ref()
                        .map(|w| w.inner_size().width)
                        .unwrap_or(0);
                    let bar = PaneRect {
                        x: 0,
                        y: 0,
                        width,
                        height: terminal_app::tabbar::tab_bar_height(&metrics),
                    };
                    let infos: Vec<(&str, bool)> = self
                        .tabs
                        .iter()
                        .enumerate()
                        .map(|(i, t)| (t.title.as_str(), i == active_tab))
                        .collect();
                    let (bg, glyphs) = terminal_app::tabbar::build_tab_bar(
                        bar,
                        &infos,
                        &metrics,
                        fonts,
                        &config.palette,
                    );
                    combined.backgrounds.extend(bg);
                    combined.glyphs.extend(glyphs);
                }

                // Search bar: floating chrome in the searched pane's top-right corner.
                // Emitted as overlay instances so it draws above the pane's glyphs, and
                // only when its pane is in the visible tab.
                if let Some(s) = self.search.as_ref()
                    && let Some(metrics) = self.font_metrics
                    && let Some(config) = self.config.as_ref()
                    && let Some(pane) = self.tabs[active_tab].panes.iter().find(|p| p.id == s.pane)
                {
                    let (bg, glyphs) = terminal_app::searchbar::build_search_bar(
                        pane.content_rect,
                        &s.query,
                        s.current,
                        s.matches.len(),
                        &metrics,
                        fonts,
                        &config.palette,
                    );
                    combined.overlay_backgrounds.extend(bg);
                    combined.overlay_glyphs.extend(glyphs);
                }

                // A grow recreates the GPU texture, so the incremental dirty
                // regions are not enough (the new texture starts empty): take the
                // resize flag first and, when set, re-upload the whole atlas at the
                // new size. Glyph pixel coordinates are unchanged across a grow, so
                // only the texture + atlas_size uniform need updating.
                if fonts.take_atlas_resized() {
                    let (atlas_w, _atlas_h) = fonts.atlas_size();
                    let pixels = fonts.atlas_pixels();
                    renderer.resize_atlas(atlas_w, &pixels);
                    // The full upload supersedes any pending regions; clear them so
                    // they are not re-applied (harmlessly) on top.
                    let _ = fonts.take_atlas_dirty_regions();
                } else {
                    let atlas_regions = fonts.take_atlas_dirty_regions();
                    if !atlas_regions.is_empty() {
                        renderer.upload_atlas_regions(&atlas_regions);
                    }
                }

                match renderer.render(&combined) {
                    Ok(()) => {
                        // Clear flags only on the active tab's panes — background tabs keep
                        // their dirty/redraw flags so they full-redraw when next switched to.
                        for pane in self.tabs[active_tab].panes.iter_mut() {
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
                            for pane in self.tabs[active_tab].panes.iter_mut() {
                                pane.full_redraw_pending = true;
                            }
                            window.request_redraw();
                        }
                    }
                    Err(RenderError::OutOfMemory) => {
                        tracing::error!("out of memory, shutting down PTYs");
                        for pane in self.tabs.iter_mut().flat_map(|t| t.panes.iter_mut()) {
                            pane.runtime.signal_shutdown();
                        }
                        event_loop.exit();
                    }
                }
            }
            WindowEvent::CloseRequested => {
                tracing::info!("window close requested, shutting down");
                for pane in self.tabs.iter_mut().flat_map(|t| t.panes.iter_mut()) {
                    pane.runtime.signal_shutdown();
                }
                event_loop.exit();
            }
            WindowEvent::Focused(focused) => {
                if let Some(ai) = self.active_index() {
                    let focus_active = self.current_tab().panes[ai]
                        .terminal
                        .lock()
                        .unwrap()
                        .focus_reporting();
                    if focus_active {
                        let seq: &[u8] = if focused { b"\x1b[I" } else { b"\x1b[O" };
                        self.send_input_to_pane(ai, seq.to_vec());
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_cursor_position = Some(position);
                // A left-drag in progress extends the selection while the cursor stays in
                // terminal content. Chrome padding/borders focus panes but do not map to cells.
                if let Some(pane_id) = self.selecting_pane {
                    if let Some(pi) = self
                        .current_tab()
                        .panes
                        .iter()
                        .position(|p| p.id == pane_id)
                        && self.current_tab().panes[pi]
                            .content_rect
                            .contains(position.x, position.y)
                    {
                        self.update_selection(position);
                    }
                    return;
                }
                let Some(pi) = self.pane_index_at(position.x, position.y) else {
                    self.clear_hover();
                    return;
                };
                if !self.current_tab().panes[pi]
                    .content_rect
                    .contains(position.x, position.y)
                {
                    self.clear_hover();
                    return;
                }
                let (mouse_mode, sgr_mouse, urxvt_mouse, cols, rows) = {
                    let term = self.current_tab().panes[pi].terminal.lock().unwrap();
                    (
                        term.mouse_mode(),
                        term.sgr_mouse(),
                        term.urxvt_mouse(),
                        term.grid().cols(),
                        term.grid().rows(),
                    )
                };
                // Hyperlink hover feedback only in local mode; when the program has grabbed
                // the mouse, motion is its to interpret and we suppress link highlighting.
                if mouse_mode == MouseMode::None {
                    self.update_hover(pi, position);
                } else {
                    self.clear_hover();
                }
                let Some(button) = motion_report_button(mouse_mode, self.pressed_mouse_button)
                else {
                    return;
                };
                if let Some(metrics) = self.font_metrics {
                    let rect = self.current_tab().panes[pi].content_rect;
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
                    let seq = encode_mouse_report(sgr_mouse, urxvt_mouse, encoded, col, row, false);
                    self.send_input_to_pane(pi, seq);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let btn_num = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                let pressed = state == ElementState::Pressed;

                let Some(pos) = self.last_cursor_position else {
                    if !pressed {
                        self.finish_mouse_release(btn_num);
                    }
                    return;
                };

                // Intercept clicks on the tab bar before pane hit-testing. The bar only exists with
                // more than one tab and known metrics, and occupies the top `bar_h` pixels across
                // the full window width. Only the press path switches/closes a tab; a bar press
                // never starts a pane selection/drag. A release over the bar may, however, be the
                // end of a drag that began inside a pane, so we still finish it (matching the
                // no-pane fall-through below) to finish any selection and clear
                // `pressed_mouse_button`. A pure bar release leaves that state `None`, so the call
                // is then a harmless no-op.
                if self.tabs.len() > 1
                    && let Some(metrics) = self.font_metrics
                {
                    let bar_h = terminal_app::tabbar::tab_bar_height(&metrics);
                    if pos.y < bar_h as f64 {
                        if pressed {
                            if let Some(width) = self.window_rect().map(|r| r.width)
                                && let Some(i) = terminal_app::tabbar::segment_at(
                                    width,
                                    self.tabs.len(),
                                    pos.x as u32,
                                )
                            {
                                match button {
                                    MouseButton::Left => self.switch_to_tab(i),
                                    MouseButton::Middle => self.close_tab_at(i, event_loop),
                                    _ => {}
                                }
                            }
                        } else {
                            self.finish_mouse_release(btn_num);
                        }
                        return;
                    }
                }

                let Some(pi) = self.pane_index_at(pos.x, pos.y) else {
                    if !pressed {
                        self.finish_mouse_release(btn_num);
                    }
                    return;
                };
                let in_content = self.current_tab().panes[pi]
                    .content_rect
                    .contains(pos.x, pos.y);

                if pressed {
                    // Clicking a pane focuses it, including clicks on chrome padding/borders.
                    let clicked = self.current_tab().panes[pi].id;
                    if self.current_tab().active != clicked {
                        self.current_tab_mut().active = clicked;
                        self.request_redraw();
                    }
                }

                if !in_content {
                    if !pressed {
                        self.finish_mouse_release(btn_num);
                    }
                    return;
                }

                // Ctrl+left-click opens the hyperlink under the pointer (OSC 8 or
                // auto-detected URL), overriding selection and mouse reporting. Using a
                // modifier keeps a plain click free for selection and the program.
                if pressed
                    && button == MouseButton::Left
                    && self.modifiers.contains(ModifiersState::CONTROL)
                    && self.open_link_at(pi, pos)
                {
                    return;
                }

                if pressed {
                    self.pressed_mouse_button = Some(btn_num);
                }

                let mouse_mode = self.current_tab().panes[pi]
                    .terminal
                    .lock()
                    .unwrap()
                    .mouse_mode();
                // The program receives the event only when it enabled mouse reporting and
                // the user is not holding Shift (the override for local selection/paste).
                let report_to_program = should_report_mouse_input(mouse_mode)
                    && !self.modifiers.contains(ModifiersState::SHIFT);

                if !report_to_program {
                    match button {
                        MouseButton::Left if pressed => self.begin_selection(pi, pos),
                        MouseButton::Left => self.finish_selection(),
                        MouseButton::Middle if pressed => {
                            // Paste the primary selection (X11/Wayland convention).
                            if let Some(text) = read_clipboard(true) {
                                self.paste_into_pane(pi, text);
                            }
                        }
                        _ => {}
                    }
                    if !pressed {
                        self.finish_mouse_release(btn_num);
                    }
                    return;
                }

                if let Some(metrics) = self.font_metrics {
                    let (sgr_mouse, urxvt_mouse, cols, rows) = {
                        let term = self.current_tab().panes[pi].terminal.lock().unwrap();
                        (
                            term.sgr_mouse(),
                            term.urxvt_mouse(),
                            term.grid().cols(),
                            term.grid().rows(),
                        )
                    };
                    let rect = self.current_tab().panes[pi].content_rect;
                    if let Some((col, row)) = mouse_cell_position(
                        pos.x - rect.x as f64,
                        pos.y - rect.y as f64,
                        metrics.cell_width,
                        metrics.cell_height,
                        cols,
                        rows,
                    ) {
                        let release = !pressed;
                        let encoded = mouse_button_with_mods(btn_num, self.modifiers, false);
                        let seq =
                            encode_mouse_report(sgr_mouse, urxvt_mouse, encoded, col, row, release);
                        self.send_input_to_pane(pi, seq);
                    }
                }
                if !pressed {
                    self.finish_mouse_release(btn_num);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let Some(pos) = self.last_cursor_position else {
                    return;
                };
                let Some(pi) = self.pane_index_at(pos.x, pos.y) else {
                    return;
                };
                if !self.current_tab().panes[pi]
                    .content_rect
                    .contains(pos.x, pos.y)
                {
                    return;
                }
                let mouse_mode = self.current_tab().panes[pi]
                    .terminal
                    .lock()
                    .unwrap()
                    .mouse_mode();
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
                        self.current_tab().panes[pi]
                            .terminal
                            .lock()
                            .unwrap()
                            .grid_mut()
                            .scroll_viewport(lines);
                        self.current_tab_mut().panes[pi].redraw_pending = true;
                        self.current_tab_mut().panes[pi].full_redraw_pending = true;
                        // The cell under the pointer changed; re-evaluate the hovered link
                        // against the new viewport so the highlight does not go stale.
                        self.update_hover(pi, pos);
                        self.request_redraw();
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
                if let Some(metrics) = self.font_metrics {
                    let (sgr_mouse, urxvt_mouse, cols, rows) = {
                        let term = self.current_tab().panes[pi].terminal.lock().unwrap();
                        (
                            term.sgr_mouse(),
                            term.urxvt_mouse(),
                            term.grid().cols(),
                            term.grid().rows(),
                        )
                    };
                    let rect = self.current_tab().panes[pi].content_rect;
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
                    let seq = encode_mouse_report(sgr_mouse, urxvt_mouse, button, col, row, false);
                    self.send_input_to_pane(pi, seq);
                }
            }
            _ => {}
        }
    }
}

/// Index of the next tab, wrapping past the end back to 0. `len` is assumed non-zero.
fn wrapping_next(i: usize, len: usize) -> usize {
    (i + 1) % len
}

/// Index of the previous tab, wrapping past 0 back to the last. `len` is assumed non-zero.
fn wrapping_prev(i: usize, len: usize) -> usize {
    (i + len - 1) % len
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

    // Build with a (unit) user-event type so a background-thread `EventLoopProxy` can wake
    // the loop out of its idle `Wait` sleep when async PTY output arrives.
    let event_loop = match EventLoop::with_user_event().build() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("failed to create event loop");
            print_error_chain(&e);
            std::process::exit(1);
        }
    };
    let proxy = event_loop.create_proxy();

    let mut app = App::new(proxy);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("event loop error");
        print_error_chain(&e);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::{wrapping_next, wrapping_prev};

    #[test]
    fn wrapping_next_advances_and_wraps() {
        assert_eq!(wrapping_next(0, 3), 1);
        assert_eq!(wrapping_next(1, 3), 2);
        assert_eq!(wrapping_next(2, 3), 0);
        // Single tab: next stays put.
        assert_eq!(wrapping_next(0, 1), 0);
    }

    #[test]
    fn wrapping_prev_retreats_and_wraps() {
        assert_eq!(wrapping_prev(2, 3), 1);
        assert_eq!(wrapping_prev(1, 3), 0);
        assert_eq!(wrapping_prev(0, 3), 2);
        // Single tab: prev stays put.
        assert_eq!(wrapping_prev(0, 1), 0);
    }
}
