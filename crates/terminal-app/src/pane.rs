//! A single terminal pane: its own VT state, PTY-backed runtime, and frame builder.
//!
//! Each pane owns everything needed to render and drive one shell, except the shared
//! glyph atlas (`FontSystem`) which lives in `App` and is passed into the frame builder
//! per frame so all panes share one GPU atlas texture.

use std::error::Error;
use std::sync::{Arc, Mutex};

use terminal_core::{Selection, Terminal};
use terminal_pty::{CommandSpec, PtySession, PtySize};
use terminal_renderer::FrameBuilder;
use terminal_renderer::palette::TerminalPalette;
use terminal_runtime::Runtime;

use crate::geometry::PaneRect;
use crate::layout::PaneId;

pub struct Pane {
    pub id: PaneId,
    pub terminal: Arc<Mutex<Terminal>>,
    pub runtime: Runtime,
    /// A dup'd PTY master fd kept solely for `TIOCSWINSZ` resize calls.
    pub resize_fd: Option<std::fs::File>,
    pub frame_builder: FrameBuilder,
    pub outer_rect: PaneRect,
    pub content_rect: PaneRect,
    pub rect: PaneRect,
    pub redraw_pending: bool,
    pub full_redraw_pending: bool,
    /// Active text selection in absolute logical coordinates, if any.
    pub selection: Option<Selection>,
    /// Last size applied to the grid + PTY. Used to skip redundant resizes (and the
    /// `SIGWINCH` they trigger) when a window drag doesn't cross a cell boundary.
    last_size: PtySize,
}

impl Pane {
    /// Spawn a new pane: create the VT terminal, fork the PTY, start the I/O runtime, and
    /// build a fresh per-pane frame builder. The grid is sized from `size`.
    pub fn spawn(
        id: PaneId,
        palette: TerminalPalette,
        command: CommandSpec,
        size: PtySize,
        rect: PaneRect,
    ) -> Result<Self, Box<dyn Error>> {
        let terminal = Arc::new(Mutex::new(Terminal::new(
            size.rows as usize,
            size.cols as usize,
        )));

        let pty = PtySession::spawn(command, size)?;
        let resize_fd = match pty.try_clone_reader() {
            Ok(f) => Some(f),
            Err(e) => {
                tracing::warn!("failed to dup PTY fd for resize: {}", e);
                None
            }
        };

        let runtime = Runtime::start(pty, Arc::clone(&terminal))?;

        Ok(Self {
            id,
            terminal,
            runtime,
            resize_fd,
            frame_builder: FrameBuilder::new(palette),
            outer_rect: rect,
            content_rect: rect,
            rect,
            redraw_pending: true,
            full_redraw_pending: true,
            selection: None,
            last_size: size,
        })
    }

    pub fn set_rects(&mut self, outer_rect: PaneRect, content_rect: PaneRect) {
        self.outer_rect = outer_rect;
        self.content_rect = content_rect;
        self.rect = outer_rect;
    }

    /// Resize this pane's grid and PTY to `size` (derived from its current rect).
    pub fn apply_size(&mut self, size: PtySize) {
        if size == self.last_size {
            return;
        }
        self.last_size = size;
        self.terminal
            .lock()
            .unwrap()
            .resize(size.rows as usize, size.cols as usize);
        if let Some(fd) = &self.resize_fd {
            use std::os::fd::AsRawFd;
            let winsize = libc::winsize {
                ws_row: size.rows,
                ws_col: size.cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            unsafe {
                libc::ioctl(fd.as_raw_fd(), libc::TIOCSWINSZ, &winsize);
            }
        }
    }

    /// The working directory the pane's program last reported (OSC 7), if any.
    pub fn working_directory(&self) -> Option<String> {
        self.terminal
            .lock()
            .unwrap()
            .working_directory()
            .map(|s| s.to_string())
    }
}
