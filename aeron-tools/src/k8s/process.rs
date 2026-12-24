use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::process::{Pid, Signal, kill_process_group};

const ERR_LIMIT: usize = 16 << 10;

pub(super) trait Kubectl {
    /// In prefix mode, stop kubectl once the byte limit has been collected.
    fn run(
        &self,
        args: &[String],
        limit: usize,
        prefix: bool,
        timeout: Duration,
    ) -> io::Result<Vec<u8>>;
}

pub(super) struct System<'a>(pub &'a AtomicBool);

impl Default for System<'_> {
    fn default() -> Self {
        static RUNNING: AtomicBool = AtomicBool::new(false);
        Self(&RUNNING)
    }
}

impl Kubectl for System<'_> {
    fn run(
        &self,
        args: &[String],
        limit: usize,
        prefix: bool,
        timeout: Duration,
    ) -> io::Result<Vec<u8>> {
        let mut command = Command::new("kubectl");
        command.args(args);
        if crate::embedded::interrupted() || self.0.load(Ordering::Relaxed) {
            return Err(io::Error::other("interrupted"));
        }
        collect(&mut command, limit, prefix, timeout, self.0)
    }
}

struct Running {
    child: Child,
    reaped: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub(super) fn collect(
    command: &mut Command,
    limit: usize,
    prefix: bool,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let mut running = Running {
        child: command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?,
        reaped: false,
    };
    let mut stdout = Pipe::new(running.child.stdout.take(), limit)?;
    let mut stderr = Pipe::new(running.child.stderr.take(), ERR_LIMIT)?;
    loop {
        if crate::embedded::interrupted() || cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::other("interrupted"));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "subprocess timed out",
            ));
        }
        let read = stdout.drain(prefix)?
            | stderr
                .drain(false)
                .map_err(|e| io::Error::other(format!("stderr: {e}")))?;
        if prefix && stdout.bytes.len() == limit {
            return Ok(stdout.bytes);
        }
        if stdout.input.is_none()
            && stderr.input.is_none()
            && let Some(status) = running.child.try_wait()?
        {
            running.reaped = true;
            return if status.success() {
                Ok(stdout.bytes)
            } else {
                let reason = crate::line(&String::from_utf8_lossy(&stderr.bytes));
                Err(io::Error::other(format!("{status}: {reason}")))
            };
        }
        if !read {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

struct Pipe<T> {
    input: Option<T>,
    bytes: Vec<u8>,
    limit: usize,
}

impl<T: Read + AsFd> Pipe<T> {
    fn new(input: Option<T>, limit: usize) -> io::Result<Self> {
        let stream = input
            .as_ref()
            .ok_or_else(|| io::Error::other("missing child pipe"))?;
        fcntl_setfl(stream, fcntl_getfl(stream)? | OFlags::NONBLOCK)?;
        Ok(Self {
            input,
            bytes: Vec::new(),
            limit,
        })
    }

    fn drain(&mut self, prefix: bool) -> io::Result<bool> {
        let Some(input) = self.input.as_mut() else {
            return Ok(false);
        };
        let room = self.limit - self.bytes.len();
        let mut page = [0; 16 << 10];
        let read_len = page
            .len()
            .min(if prefix { room } else { room.saturating_add(1) });
        match input.read(&mut page[..read_len]) {
            Ok(0) => {
                self.input = None;
                Ok(true)
            }
            Ok(n) if n <= room => {
                let used = self.bytes.len();
                let capacity = self.bytes.capacity();
                if used + n > capacity {
                    let want = capacity.saturating_mul(2).max(used + n).min(self.limit);
                    self.bytes
                        .try_reserve_exact(want - used)
                        .map_err(io::Error::other)?;
                }
                self.bytes.extend_from_slice(&page[..n]);
                Ok(true)
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!("subprocess exceeded the {} byte output limit", self.limit),
            )),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}
