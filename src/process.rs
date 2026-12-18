//! Blocking process runner for use on Grant's background executor.
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use crate::aws::Error;

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn check(&self) -> Result<(), Error> {
        if self.0.load(Ordering::Acquire) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub success: bool,
}

const LIMIT: usize = 16 * 1024 * 1024;

pub fn run(
    mut command: Command,
    input: Option<&str>,
    timeout: Duration,
    cancel: &Cancellation,
    mut line: impl FnMut(&str, &Cancellation) -> Result<(), Error>,
) -> Result<Output, Error> {
    cancel.check()?;
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = Running(command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::CliMissing
        } else {
            Error::Cli
        }
    })?);
    let (send, recv) = mpsc::sync_channel(64);
    for (stderr, stream) in [
        (
            false,
            child
                .0
                .stdout
                .take()
                .map(|pipe| Box::new(pipe) as Box<dyn std::io::Read + Send>),
        ),
        (
            true,
            child
                .0
                .stderr
                .take()
                .map(|pipe| Box::new(pipe) as Box<dyn std::io::Read + Send>),
        ),
    ] {
        let send = send.clone();
        let stream = stream.ok_or(Error::Cli)?;
        thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            loop {
                use std::io::Read;
                let mut bytes = Vec::new();
                let size = reader
                    .by_ref()
                    .take((LIMIT + 1) as u64)
                    .read_until(b'\n', &mut bytes);
                match size {
                    Ok(0) => break,
                    Ok(size) if size <= LIMIT => {
                        if send.send(Ok((stderr, bytes))).is_err() {
                            break;
                        }
                    }
                    _ => {
                        let _ = send.send(Err(Error::Response));
                        break;
                    }
                }
            }
        });
    }
    drop(send);
    if let Some(input) = input
        && let Some(mut pipe) = child.0.stdin.take()
    {
        let mut bytes = input.as_bytes().to_vec();
        thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
            bytes.fill(0);
        });
    }
    let start = Instant::now();
    let mut streams_closed = false;
    let mut output = Output {
        stdout: Vec::new(),
        stderr: Vec::new(),
        success: false,
    };
    loop {
        cancel.check()?;
        if start.elapsed() >= timeout {
            return Err(Error::Timeout);
        }
        if streams_closed {
            if let Some(status) = child.0.try_wait().map_err(|_| Error::Cli)? {
                cancel.check()?;
                output.success = status.success();
                return Ok(output);
            }
            thread::sleep(Duration::from_millis(20));
            continue;
        }
        match recv.recv_timeout(Duration::from_millis(30)) {
            Ok(result) => {
                let (stderr, bytes) = result?;
                let stream = if stderr {
                    &mut output.stderr
                } else {
                    &mut output.stdout
                };
                if stream.len() + bytes.len() > LIMIT {
                    return Err(Error::Response);
                }
                line(&String::from_utf8_lossy(&bytes), cancel)?;
                stream.extend(bytes);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => streams_closed = true,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}
