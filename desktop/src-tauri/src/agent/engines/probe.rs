//! The one bounded child runner, and the environment a child gets.
//!
//! Every program this module starts goes through [`run_probe`]: no shell, no
//! input, an environment built from an allowlist, a deadline, a cap on what it
//! may print, and (on macOS and Linux) a session of its own so that a timeout
//! or an overflow takes the program's children with it. A child still running
//! when its future is dropped (sign-out, lock, quit) is killed the same way.

use super::spec;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};

pub(crate) type EnvMap = BTreeMap<String, String>;

/// Which family of operating system a path or a command is written for.
/// Tests pass either on any host, so the Windows rules run everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Platform {
    Windows,
    Posix,
}

impl Platform {
    pub(crate) fn current() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Posix
        }
    }

    /// The shell a shown command is written for.
    pub(crate) fn command_shell(self) -> &'static str {
        match self {
            Platform::Windows => "powershell",
            Platform::Posix => "sh",
        }
    }

    pub(crate) fn path_separator(self) -> char {
        match self {
            Platform::Windows => ';',
            Platform::Posix => ':',
        }
    }
}

/// Why a program could not be started at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartError {
    NotFound,
    Permission,
    Failed,
}

/// What a child did. `error` is set only when it never started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProbeOutput {
    pub(crate) code: Option<i32>,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) timed_out: bool,
    pub(crate) truncated: bool,
    pub(crate) error: Option<StartError>,
}

impl ProbeOutput {
    fn failed_to_start(error: StartError) -> ProbeOutput {
        ProbeOutput {
            error: Some(error),
            ..ProbeOutput::default()
        }
    }
}

/// The value of `name` in `env`; on Windows the name matches in any case.
pub(crate) fn env_get<'a>(env: &'a EnvMap, name: &str, platform: Platform) -> Option<&'a str> {
    match platform {
        Platform::Posix => env.get(name).map(String::as_str),
        Platform::Windows => env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str()),
    }
}

/// The home folder a child gets: `USERPROFILE` on Windows, `HOME` elsewhere,
/// each falling back to the other; an empty value counts as none.
pub(crate) fn user_home(source: &EnvMap, platform: Platform) -> Option<PathBuf> {
    let (first, second) = match platform {
        Platform::Windows => ("USERPROFILE", "HOME"),
        Platform::Posix => ("HOME", "USERPROFILE"),
    };
    [first, second]
        .iter()
        .filter_map(|name| env_get(source, name, platform))
        .find(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The environment for one child, built from the allowlist.
///
/// Holds only the base names, the proxy variables in both spellings, `LC_*`
/// and the Claude Code settings folder, then sets `PATH`, the temporary
/// folders and `DISABLE_AUTOUPDATER`. No provider key can reach it, so an API
/// key can never make a sign-in read as a subscription. On Windows the
/// allowlisted names are matched in any case and written in upper case, as
/// the web does.
pub(crate) fn child_env(
    source: &EnvMap,
    search_path: &OsStr,
    tmp: &Path,
    platform: Platform,
) -> EnvMap {
    let mut env = EnvMap::new();
    for (key, value) in source {
        let is_locale = match platform {
            Platform::Windows => key.to_ascii_uppercase().starts_with("LC_"),
            Platform::Posix => key.starts_with("LC_"),
        };
        if is_locale {
            env.insert(key.clone(), value.clone());
        }
    }
    let names = spec::BASE_ENV_NAMES
        .iter()
        .chain(spec::PROXY_ENV_NAMES.iter())
        .chain(std::iter::once(&spec::HOME_ENV));
    for name in names {
        if let Some(value) = env_get(source, name, platform) {
            let key = match platform {
                Platform::Windows => name.to_ascii_uppercase(),
                Platform::Posix => (*name).to_string(),
            };
            env.insert(key, value.to_string());
        }
    }
    env.insert("PATH".into(), search_path.to_string_lossy().into_owned());
    for name in spec::TMP_ENV_NAMES {
        env.insert(name.into(), tmp.to_string_lossy().into_owned());
    }
    env.insert("DISABLE_AUTOUPDATER".into(), "1".into());
    for name in spec::KEEP_OUT_ENV {
        env.remove(name);
    }
    env
}

/// Kills the child's whole process group when dropped while armed: a probe
/// whose future is dropped (the check was stopped) must not leave a node
/// process behind. On Windows it ends the child's process tree instead.
pub(crate) struct GroupKill {
    #[cfg(unix)]
    pgid: Option<i32>,
    #[cfg(windows)]
    pid: Option<u32>,
}

impl GroupKill {
    pub(crate) fn new(child: &Child) -> GroupKill {
        #[cfg(unix)]
        {
            GroupKill {
                pgid: child.id().and_then(|pid| i32::try_from(pid).ok()),
            }
        }
        #[cfg(windows)]
        {
            GroupKill { pid: child.id() }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = child;
            GroupKill {}
        }
    }

    /// The child was reaped: nothing is left to kill, and the id may be reused.
    pub(crate) fn disarm(&mut self) {
        #[cfg(unix)]
        {
            self.pgid = None;
        }
        #[cfg(windows)]
        {
            self.pid = None;
        }
    }
}

impl Drop for GroupKill {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid.take() {
            kill_group(pgid);
        }
        #[cfg(windows)]
        if let Some(pid) = self.pid.take() {
            // The future is gone, so nothing can wait: start taskkill and let it run.
            let _ = windows_taskkill(pid).spawn();
        }
    }
}

#[cfg(unix)]
fn kill_group(pgid: i32) {
    // SAFETY: killpg takes two integers and no pointers. The group is the
    // one this probe created with setsid, so its id is its leader's pid and
    // nothing else shares it.
    unsafe {
        libc::killpg(pgid, libc::SIGKILL);
    }
}

/// Ends the group of a process that has already been reaped, to take any
/// straggler with it. The group id cannot be reused while a member lives.
#[cfg(unix)]
pub(crate) fn kill_group_of(pid: u32) {
    if let Ok(pgid) = i32::try_from(pid) {
        kill_group(pgid);
    }
}

/// `taskkill /PID <pid> /T /F` from the system folder, never found on the
/// search path, with no window.
#[cfg(windows)]
fn windows_taskkill(pid: u32) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // SystemRoot is set by Windows itself for every process.
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from("C:\\Windows"));
    let mut cmd =
        std::process::Command::new(Path::new(&root).join("System32").join("taskkill.exe"));
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Starts `argv` with exactly `env` in `cwd`. `keep_stderr` pipes stderr
/// (else it goes nowhere); `stdin` pipes stdin (else it is closed).
pub(crate) fn command_for(
    argv: &[OsString],
    env: &EnvMap,
    cwd: &Path,
    keep_stderr: bool,
    stdin: bool,
) -> Option<Command> {
    let (program, args) = argv.split_first()?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .envs(env)
        .current_dir(cwd)
        .stdin(if stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(if keep_stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true);
    #[cfg(unix)]
    // SAFETY: the closure runs between fork and exec and calls only setsid,
    // which is async-signal-safe and touches no memory of ours.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    #[cfg(windows)]
    {
        // No console window flashes up from the GUI app, and the child is
        // its own process group.
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    Some(cmd)
}

pub(crate) fn start_error(e: &std::io::Error) -> StartError {
    match e.kind() {
        std::io::ErrorKind::NotFound => StartError::NotFound,
        std::io::ErrorKind::PermissionDenied => StartError::Permission,
        _ => StartError::Failed,
    }
}

/// What both streams held when reading stopped.
struct Drained {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
}

/// Reads both pipes at once, one chunk at a time, and stops at the first
/// stream that passes `cap` bytes: a child that floods one pipe never waits
/// on a full one.
async fn drain<O, E>(mut out: O, mut err: Option<E>, cap: usize) -> Drained
where
    O: AsyncRead + Unpin,
    E: AsyncRead + Unpin,
{
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut out_open = true;
    let mut err_open = err.is_some();
    let (mut a, mut b) = ([0u8; 4096], [0u8; 4096]);
    while out_open || err_open {
        tokio::select! {
            n = out.read(&mut a), if out_open => match n {
                Ok(n) if n > 0 => stdout.extend_from_slice(&a[..n]),
                _ => out_open = false,
            },
            n = read_opt(&mut err, &mut b), if err_open => match n {
                Ok(n) if n > 0 => stderr.extend_from_slice(&b[..n]),
                _ => err_open = false,
            },
        }
        if stdout.len() > cap || stderr.len() > cap {
            stdout.truncate(cap);
            stderr.truncate(cap);
            return Drained {
                stdout,
                stderr,
                truncated: true,
            };
        }
    }
    Drained {
        stdout,
        stderr,
        truncated: false,
    }
}

async fn read_opt<E: AsyncRead + Unpin>(
    pipe: &mut Option<E>,
    buf: &mut [u8],
) -> std::io::Result<usize> {
    match pipe {
        Some(p) => p.read(buf).await,
        None => Ok(0),
    }
}

/// Starts `argv` with exactly `env` in `cwd` and reads what it prints.
///
/// `limit` bounds the whole run; at the deadline, or when a stream passes
/// `cap` bytes, the child and its children are killed and the output says so
/// (`timed_out`, `truncated`). `keep_stderr` false sends stderr nowhere.
pub(crate) async fn run_probe(
    argv: &[OsString],
    env: &EnvMap,
    cwd: &Path,
    limit: Duration,
    cap: usize,
    keep_stderr: bool,
) -> ProbeOutput {
    let Some(mut cmd) = command_for(argv, env, cwd, keep_stderr, false) else {
        return ProbeOutput::failed_to_start(StartError::Failed);
    };
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ProbeOutput::failed_to_start(start_error(&e)),
    };
    let mut guard = GroupKill::new(&child);
    let Some(stdout) = child.stdout.take() else {
        kill_tree(&mut child).await;
        guard.disarm();
        return ProbeOutput::failed_to_start(StartError::Failed);
    };
    let stderr = child.stderr.take();
    let run = async {
        let drained = drain(stdout, stderr, cap).await;
        if drained.truncated {
            return (drained, None);
        }
        let status = child.wait().await;
        (drained, Some(status))
    };
    let result = tokio::time::timeout(limit, run).await;
    let mut out = ProbeOutput::default();
    match result {
        Ok((drained, status)) => {
            out.truncated = drained.truncated;
            out.stdout = String::from_utf8_lossy(&drained.stdout).into_owned();
            out.stderr = String::from_utf8_lossy(&drained.stderr).into_owned();
            out.code = status.and_then(|s| s.ok()).and_then(|s| s.code());
        }
        Err(_) => out.timed_out = true,
    }
    // Reaped on every path: a child that finished is a no-op, anything
    // else (timeout, overflow) is killed with its group first.
    kill_tree(&mut child).await;
    guard.disarm();
    out
}

/// Kills the child and its group (on Windows its whole tree), then reaps it
/// so no zombie is left. The child must not have been reaped yet: its id
/// is only safe to signal until then.
pub(crate) async fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pgid) = child.id().and_then(|pid| i32::try_from(pid).ok()) {
        kill_group(pgid);
    }
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        if let Ok(mut taskkill) = tokio::process::Command::from(windows_taskkill(pid)).spawn() {
            let _ = tokio::time::timeout(Duration::from_secs(5), taskkill.wait()).await;
        }
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}
