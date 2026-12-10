//! The Claude Code child of one turn (the web's `procs.spawn`, `LineReader`
//! and `PipeReader`).
//!
//! The child is started in a session of its own so its whole tree can be
//! killed (a process group on macOS and Linux, `taskkill /T` on Windows).
//! Its stdin is written by a task and closed, so a message larger than the
//! pipe never blocks the turn. Its stdout is read one bounded line at a
//! time with a cap on the whole turn. Its stderr is drained by a task that
//! keeps the first bytes, so the pipe can never fill and stall the child.
//! Dropping a [`TurnProcess`] ends the tree and its tasks.

use super::launch::Launch;
use crate::agent::engines::probe::{command_for, kill_tree, start_error, GroupKill, StartError};
use crate::agent::engines::spec;
use crate::agent::redact::redact_text;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdout};
use tokio::task::JoinHandle;

/// What one read of the child's stdout produced.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LineRead {
    /// One line, without its line ending. Empty lines are skipped.
    Line(Vec<u8>),
    /// The child closed its stdout.
    Eof,
    /// A line passed [`spec::TURN_LINE_MAX`] with no end in sight.
    TooLong,
    /// The turn's output passed [`spec::TURN_OUTPUT_MAX`].
    OverCap,
}

/// How much of stderr a failure log shows.
const STDERR_SHOWN_CHARS: usize = 400;
const READ_CHUNK: usize = 16 * 1024;

pub(crate) struct TurnProcess {
    child: Child,
    stdout: ChildStdout,
    /// Bytes read and not yet returned as a line, and how far they were scanned.
    pending: Vec<u8>,
    scanned: usize,
    total: usize,
    eof: bool,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_task: JoinHandle<()>,
    stdin_task: JoinHandle<()>,
    /// Kept because the child no longer reports its id once it is reaped.
    pid: Option<u32>,
    guard: GroupKill,
}

impl TurnProcess {
    /// Starts the child and hands it `stdin` as its whole input. Needs a
    /// running Tokio runtime.
    pub(crate) fn spawn(launch: &Launch, stdin: &str) -> Result<TurnProcess, StartError> {
        let mut cmd = command_for(&launch.argv, &launch.env, &launch.cwd, true, true)
            .ok_or(StartError::Failed)?;
        let mut child = cmd.spawn().map_err(|e| start_error(&e))?;
        let pid = child.id();
        let mut guard = GroupKill::new(&child);
        let (Some(stdout), Some(stderr), Some(input)) =
            (child.stdout.take(), child.stderr.take(), child.stdin.take())
        else {
            // Dropping the guard and the child ends the tree.
            guard.disarm();
            return Err(StartError::Failed);
        };
        let text = stdin.as_bytes().to_vec();
        let stdin_task = tokio::spawn(async move {
            let mut input = input;
            // A child that exits before reading closes the pipe: not an error here,
            // the turn sees its exit.
            let _ = input.write_all(&text).await;
            let _ = input.shutdown().await;
        });
        let kept = Arc::new(Mutex::new(Vec::new()));
        let stderr_task = tokio::spawn(drain_stderr(stderr, Arc::clone(&kept)));
        Ok(TurnProcess {
            child,
            stdout,
            pending: Vec::new(),
            scanned: 0,
            total: 0,
            eof: false,
            stderr: kept,
            stderr_task,
            stdin_task,
            pid,
            guard,
        })
    }

    /// The next line of stdout. Cancel-safe: what was read stays in `self`.
    pub(crate) async fn next_line(&mut self) -> LineRead {
        let mut chunk = vec![0u8; READ_CHUNK];
        loop {
            if let Some(read) = self.take_line() {
                return read;
            }
            if self.eof {
                return LineRead::Eof;
            }
            match self.stdout.read(&mut chunk).await {
                Ok(n) if n > 0 => {
                    self.total += n;
                    if self.total > spec::TURN_OUTPUT_MAX {
                        return LineRead::OverCap;
                    }
                    self.pending.extend_from_slice(&chunk[..n]);
                }
                _ => self.eof = true,
            }
        }
    }

    /// A complete line already read, or the verdict that none can come.
    fn take_line(&mut self) -> Option<LineRead> {
        loop {
            let found = self.pending[self.scanned..]
                .iter()
                .position(|b| *b == b'\n')
                .map(|at| self.scanned + at);
            let end = match found {
                Some(end) => end,
                None if self.pending.len() > spec::TURN_LINE_MAX => return Some(LineRead::TooLong),
                None if self.eof && !self.pending.is_empty() => self.pending.len(),
                None => {
                    self.scanned = self.pending.len();
                    return None;
                }
            };
            if end > spec::TURN_LINE_MAX {
                return Some(LineRead::TooLong);
            }
            let mut line: Vec<u8> = self
                .pending
                .drain(..(end + 1).min(self.pending.len()))
                .collect();
            self.scanned = 0;
            line.truncate(end);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if !line.is_empty() {
                return Some(LineRead::Line(line));
            }
        }
    }

    /// Waits up to `grace` for the child to exit on its own and returns its
    /// exit code (`None` when it had none or had to be killed). Stragglers
    /// in its group are ended either way.
    pub(crate) async fn finish(&mut self, grace: Duration) -> Option<i32> {
        match tokio::time::timeout(grace, self.child.wait()).await {
            Ok(status) => {
                // The leader is reaped. Its group can only hold stragglers now, and its
                // id cannot be reused while one lives.
                #[cfg(unix)]
                if let Some(pid) = self.pid {
                    crate::agent::engines::probe::kill_group_of(pid);
                }
                self.guard.disarm();
                self.stdin_task.abort();
                status.ok().and_then(|s| s.code())
            }
            Err(_) => {
                self.kill().await;
                None
            }
        }
    }

    /// Kills the child and its whole tree and reaps it. Safe to call again.
    pub(crate) async fn kill(&mut self) {
        kill_tree(&mut self.child).await;
        self.guard.disarm();
        self.stdin_task.abort();
    }

    /// The start of what the child wrote to stderr, redacted and on one
    /// line, for the log of an abnormal exit.
    pub(crate) fn stderr_tail(&self) -> String {
        let text = String::from_utf8_lossy(&self.stderr.lock()).into_owned();
        let flat: String = redact_text(&text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        flat.chars().take(STDERR_SHOWN_CHARS).collect()
    }
}

impl Drop for TurnProcess {
    fn drop(&mut self) {
        self.stderr_task.abort();
        self.stdin_task.abort();
    }
}

/// Reads stderr to its end, keeping the first [`spec::STDERR_KEEP`] bytes.
async fn drain_stderr(mut stderr: tokio::process::ChildStderr, kept: Arc<Mutex<Vec<u8>>>) {
    let mut chunk = vec![0u8; 4096];
    while let Ok(n) = stderr.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        let mut buf = kept.lock();
        let room = spec::STDERR_KEEP.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..n.min(room)]);
    }
}
