use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

use nix::pty::{Winsize, openpty};
use nix::sys::signal::{Signal, kill};
use nix::sys::wait::{WaitStatus, waitpid};
use nix::unistd::{
    ForkResult, Pid, dup, dup2_stderr, dup2_stdin, dup2_stdout, execvp, fork, setsid,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
}

pub struct CommandSpec {
    program: OsString,
    args: Vec<OsString>,
}

impl CommandSpec {
    pub fn new(program: impl Into<OsString>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
        }
    }

    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        self.args = args.into_iter().map(Into::into).collect();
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

#[derive(Clone, Copy, Debug)]
pub struct PtyChild(Pid);

impl PtyChild {
    pub fn terminate(&self) -> Result<(), PtyError> {
        kill(self.0, Signal::SIGTERM)?;
        Ok(())
    }
}

pub struct PtySession {
    master: OwnedFd,
    child: Pid,
    child_reaped: bool,
}

fn os_to_cstr(s: &OsStr) -> Result<CString, PtyError> {
    CString::new(s.as_bytes()).map_err(|e| PtyError::Spawn(e.to_string()))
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

        unsafe { std::env::set_var("TERM", "xterm-256color") };

        match unsafe { fork()? } {
            ForkResult::Parent { child } => {
                drop(slave);
                Ok(PtySession {
                    master,
                    child,
                    child_reaped: false,
                })
            }
            ForkResult::Child => {
                drop(master);

                let _ = setsid();

                if unsafe { libc::ioctl(slave.as_fd().as_raw_fd(), libc::TIOCSCTTY, 0) } < 0 {
                    unsafe { libc::_exit(126) };
                }

                let _ = dup2_stdin(&slave);
                let _ = dup2_stdout(&slave);
                let _ = dup2_stderr(&slave);
                drop(slave);

                let args_ref: Vec<&CStr> = args_cstr.iter().map(|s| s.as_c_str()).collect();
                let _ = execvp(&program_cstr, &args_ref);

                unsafe { libc::_exit(127) };
            }
        }
    }

    pub fn child(&self) -> PtyChild {
        PtyChild(self.child)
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
        kill(self.child, Signal::SIGTERM)?;
        Ok(())
    }

    pub fn wait(&mut self) -> Result<ExitStatus, PtyError> {
        let status = match waitpid(self.child, None)? {
            WaitStatus::Exited(_, code) => ExitStatus::from_raw(code << 8),
            WaitStatus::Signaled(_, sig, _) => ExitStatus::from_raw(sig as i32),
            _ => return Err(PtyError::Spawn("unexpected wait status".into())),
        };
        self.child_reaped = true;
        Ok(status)
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if self.child_reaped {
            return;
        }
        let _ = self.terminate();
        let _ = self.wait();
    }
}

impl Read for PtySession {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        nix::unistd::read(&self.master, buf).map_err(io::Error::from)
    }
}

impl Write for PtySession {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        nix::unistd::write(&self.master, buf).map_err(io::Error::from)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
