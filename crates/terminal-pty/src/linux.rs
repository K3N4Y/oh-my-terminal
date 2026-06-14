use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nix::pty::{Winsize, openpty};
use nix::sys::signal::{Signal, kill};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::{ForkResult, Pid, dup, dup2_stderr, dup2_stdin, dup2_stdout, fork, setsid};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
}

pub struct CommandSpec {
    program: OsString,
    args: Vec<OsString>,
    cwd: Option<OsString>,
    /// Environment variables to set or override in the child, on top of the inherited
    /// environment. Applied by [`build_child_env`]; a key already present in the inherited
    /// environment is replaced, a new key is appended. Order is preserved so later entries win
    /// over earlier ones for the same key. `TERM`/`COLORTERM` are the exception: the terminal
    /// forces them to its own values *after* these overrides, so they cannot be overridden here.
    env: Vec<(OsString, OsString)>,
}

impl CommandSpec {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        }
    }

    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Append a single argument after any already set.
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Set (or override) one environment variable in the child.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// The program that will be exec'd. Used by callers (e.g. shell-integration detection)
    /// that need to inspect the shell before spawning.
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// The arguments that will be passed to the program (excluding `argv[0]`).
    pub fn arguments(&self) -> &[OsString] {
        &self.args
    }

    /// The value of an environment override previously set with [`Self::env`], if any. Returns
    /// the last value set for the key (later `env` calls win, matching the child's environment).
    pub fn env_value(&self, key: impl AsRef<OsStr>) -> Option<&OsStr> {
        let key = key.as_ref();
        self.env
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_os_str())
    }

    /// Working directory for the spawned child. The child `chdir`s here before exec;
    /// a missing or inaccessible directory is ignored (the child keeps the inherited cwd).
    pub fn cwd(mut self, dir: impl Into<OsString>) -> Self {
        self.cwd = Some(dir.into());
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("nix error: {0}")]
    Nix(#[from] nix::errno::Errno),
    #[error("spawn failed: {0}")]
    Spawn(String),
}

#[derive(Debug)]
struct ChildState {
    pid: Pid,
    alive: AtomicBool,
}

#[derive(Clone, Debug)]
pub struct PtyChild {
    state: Arc<ChildState>,
}

impl PtyChild {
    pub fn terminate(&self) -> Result<(), PtyError> {
        if self.state.alive.load(Ordering::SeqCst) {
            kill(self.state.pid, Signal::SIGTERM)?;
        }
        Ok(())
    }
}

pub struct PtySession {
    master: OwnedFd,
    child: Arc<ChildState>,
}

fn os_to_cstr(s: &OsStr) -> Result<CString, PtyError> {
    CString::new(s.as_bytes()).map_err(|e| PtyError::Spawn(e.to_string()))
}

fn build_child_env(overrides: &[(OsString, OsString)]) -> Result<Vec<CString>, PtyError> {
    // Start from the inherited environment (minus any `TERM`/`COLORTERM`) and layer the caller's
    // overrides on top (replace-by-key, else append). `TERM`/`COLORTERM` are then forced to our
    // own values *after* the overrides, so they always describe the renderer's guaranteed identity
    // and 24-bit color support — neither the inherited environment nor a caller override may
    // redefine what the child believes it is talking to. Building a key/value list first — rather
    // than emitting `CString`s inline — lets overrides replace an inherited entry in place instead
    // of producing a duplicate `KEY=` the child would see twice.
    let mut pairs: Vec<(OsString, OsString)> = Vec::new();

    for (key, value) in std::env::vars_os() {
        if key.as_os_str().as_bytes().contains(&b'=') {
            continue;
        }
        // Drop inherited `TERM`/`COLORTERM`; both are forced below, after the overrides.
        if key == "TERM" || key == "COLORTERM" {
            continue;
        }
        pairs.push((key, value));
    }

    for (key, value) in overrides {
        // `TERM`/`COLORTERM` are reserved by the terminal and forced below; a caller may not
        // override them, or a child could emit escapes the renderer does not actually implement.
        if key == "TERM" || key == "COLORTERM" {
            continue;
        }
        match pairs.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = value.clone(),
            None => pairs.push((key.clone(), value.clone())),
        }
    }

    // Forced last (after the overrides) so they always win: we emulate xterm-256color and
    // advertise truecolor, matching the renderer's fixed capabilities. `pairs` is guaranteed to
    // hold no `TERM`/`COLORTERM` entry here, so a plain push yields exactly one of each.
    pairs.push((OsString::from("TERM"), OsString::from("xterm-256color")));
    pairs.push((OsString::from("COLORTERM"), OsString::from("truecolor")));

    let mut env = Vec::with_capacity(pairs.len());
    for (key, value) in pairs {
        let mut item = Vec::new();
        item.extend_from_slice(key.as_os_str().as_bytes());
        item.push(b'=');
        item.extend_from_slice(value.as_os_str().as_bytes());
        env.push(CString::new(item).map_err(|e| PtyError::Spawn(e.to_string()))?);
    }

    Ok(env)
}

fn exit_if_err<T>(result: Result<T, nix::errno::Errno>, code: i32) -> T {
    match result {
        Ok(value) => value,
        Err(_) => unsafe { libc::_exit(code) },
    }
}

impl PtySession {
    pub fn spawn(command: CommandSpec, size: PtySize) -> Result<Self, PtyError> {
        let winsize = Winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        let openpty_result = openpty(&winsize, None)?;
        let master = openpty_result.master;
        let slave = openpty_result.slave;

        let program_cstr = os_to_cstr(&command.program)?;
        let mut args_cstr: Vec<CString> = Vec::with_capacity(command.args.len() + 1);
        args_cstr.push(program_cstr.clone());
        for arg in &command.args {
            args_cstr.push(os_to_cstr(arg)?);
        }

        let args_ref: Vec<&CStr> = args_cstr.iter().map(|s| s.as_c_str()).collect();
        let cwd_cstr = command.cwd.as_deref().map(os_to_cstr).transpose()?;
        let child_env = build_child_env(&command.env)?;
        let env_ref: Vec<&CStr> = child_env.iter().map(|s| s.as_c_str()).collect();

        match unsafe { fork()? } {
            ForkResult::Parent { child } => {
                drop(slave);
                Ok(PtySession {
                    master,
                    child: Arc::new(ChildState {
                        pid: child,
                        alive: AtomicBool::new(true),
                    }),
                })
            }
            ForkResult::Child => {
                drop(master);

                exit_if_err(setsid(), 126);

                if unsafe { libc::ioctl(slave.as_fd().as_raw_fd(), libc::TIOCSCTTY, 0) } < 0 {
                    unsafe { libc::_exit(126) };
                }

                exit_if_err(dup2_stdin(&slave), 125);
                exit_if_err(dup2_stdout(&slave), 125);
                exit_if_err(dup2_stderr(&slave), 125);
                drop(slave);

                // Best-effort: if the requested cwd is gone, keep the inherited one.
                if let Some(ref dir) = cwd_cstr {
                    let _ = nix::unistd::chdir(dir.as_c_str());
                }

                let _ = nix::unistd::execvpe(&program_cstr, &args_ref, &env_ref);

                unsafe { libc::_exit(127) };
            }
        }
    }

    pub fn child(&self) -> PtyChild {
        PtyChild {
            state: Arc::clone(&self.child),
        }
    }

    pub fn try_clone_reader(&self) -> Result<File, PtyError> {
        let fd = dup(&self.master)?;
        Ok(unsafe { File::from_raw_fd(fd.into_raw_fd()) })
    }

    pub fn try_clone_writer(&self) -> Result<File, PtyError> {
        let fd = dup(&self.master)?;
        Ok(unsafe { File::from_raw_fd(fd.into_raw_fd()) })
    }

    pub fn resize(&self, size: PtySize) -> Result<(), PtyError> {
        let winsize = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let ret = unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &winsize) };
        if ret < 0 {
            Err(PtyError::Io(io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }

    pub fn terminate(&mut self) -> Result<(), PtyError> {
        if self.child.alive.load(Ordering::SeqCst) {
            kill(self.child.pid, Signal::SIGTERM)?;
        }
        Ok(())
    }

    pub fn wait(&mut self) -> Result<ExitStatus, PtyError> {
        let status = wait_for_child(self.child.pid, None)?;
        self.child.alive.store(false, Ordering::SeqCst);
        Ok(status)
    }
}

fn wait_for_child(pid: Pid, flags: Option<WaitPidFlag>) -> Result<ExitStatus, PtyError> {
    match waitpid(pid, flags)? {
        WaitStatus::Exited(_, code) => Ok(ExitStatus::from_raw(code << 8)),
        WaitStatus::Signaled(_, sig, _) => Ok(ExitStatus::from_raw(sig as i32)),
        WaitStatus::StillAlive => Err(PtyError::Spawn("child still alive".into())),
        _ => Err(PtyError::Spawn("unexpected wait status".into())),
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if !self.child.alive.load(Ordering::SeqCst) {
            return;
        }

        let _ = kill(self.child.pid, Signal::SIGTERM);
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            match wait_for_child(self.child.pid, Some(WaitPidFlag::WNOHANG)) {
                Ok(_) => {
                    self.child.alive.store(false, Ordering::SeqCst);
                    return;
                }
                Err(PtyError::Spawn(message)) if message == "child still alive" => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    self.child.alive.store(false, Ordering::SeqCst);
                    return;
                }
            }
        }

        let _ = kill(self.child.pid, Signal::SIGKILL);
        let _ = wait_for_child(self.child.pid, None);
        self.child.alive.store(false, Ordering::SeqCst);
    }
}

impl Read for PtySession {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match nix::unistd::read(&self.master, buf) {
                Ok(n) => return Ok(n),
                Err(nix::errno::Errno::EINTR) => continue,
                Err(err) => return Err(io::Error::from(err)),
            }
        }
    }
}

impl Write for PtySession {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            match nix::unistd::write(&self.master, buf) {
                Ok(n) => return Ok(n),
                Err(nix::errno::Errno::EINTR) => continue,
                Err(err) => return Err(io::Error::from(err)),
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
