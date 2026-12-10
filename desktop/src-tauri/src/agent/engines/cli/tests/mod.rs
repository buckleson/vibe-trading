//! Tests of one Claude Code chat turn as a child process: the run folder,
//! the launch (arguments, environment, the three `conf` files), the
//! stream-json mapper with its launch check and tripwire, and the process
//! with its bounded reader and tree kill.
//!
//! The mapper tests are pure and run on every OS. Their lines are modelled
//! on what Claude Code 2.1.x writes with `--output-format stream-json
//! --verbose --include-partial-messages` (the web's
//! `test/fixtures/engines/fake_claude.py` writes the same shapes), including
//! the fields a real line carries that the mapper must ignore
//! (`parent_tool_use_id: null`, `uuid`, `session_id`).
//!
//! The process tests are `#[cfg(unix)]` and start `#!/bin/sh` fakes written
//! into a temporary folder, so a Claude Code installed on the test machine
//! is never found or run.

mod folder;
mod launch;
mod mapper;
#[cfg(unix)]
mod process;

use crate::agent::contract::frames::Frame;
use crate::agent::engines::bridge::Mount;
use crate::agent::engines::cli::stream::BridgeNames;
use crate::agent::engines::probe::EnvMap;
use crate::security::Secret;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const SERVER: &str = "hypertrade";

/// A bridge tool as Claude Code names it.
pub(super) fn qualified(bare: &str) -> String {
    format!("mcp__{SERVER}__{bare}")
}

/// The names of a bridge offering `bare`.
pub(super) fn bridge_names(bare: &[&str]) -> BridgeNames {
    BridgeNames {
        server: SERVER.to_string(),
        tools: bare
            .iter()
            .map(|b| (qualified(b), (*b).to_string()))
            .collect::<HashMap<_, _>>(),
    }
}

/// A mount as the bridge would hand it over, on a port nothing listens on.
pub(super) fn mount(bare: &[&str]) -> Mount {
    Mount {
        server: SERVER,
        url: "http://127.0.0.1:47123/mcp".into(),
        token: Secret::new("f".repeat(64)),
        allowed: bare.iter().map(|b| qualified(b)).collect(),
    }
}

pub(super) fn env(pairs: &[(&str, &str)]) -> EnvMap {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

/// The `type` of each frame, for a readable assertion.
pub(super) fn kinds(frames: &[Frame]) -> Vec<&'static str> {
    frames.iter().map(Frame::wire_type).collect()
}

/// A `#!/bin/sh` script, executable, written and closed before it is run.
#[cfg(unix)]
pub(super) fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The permission bits of a file or folder.
#[cfg(unix)]
pub(super) fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

/// Whether a process has ended (a zombie counts: nothing of it runs).
#[cfg(unix)]
pub(super) fn gone(pid: i32) -> bool {
    #[cfg(target_os = "linux")]
    {
        match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => true,
            Ok(stat) => stat
                .rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('Z')),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: kill with signal 0 sends nothing; it only asks whether the
        // pid exists. It takes two integers and no pointers.
        unsafe { libc::kill(pid, 0) != 0 }
    }
}

/// A pid a script wrote, once the file holds a complete line (a killed
/// script can leave the file empty or cut off).
#[cfg(unix)]
pub(super) fn read_pid(path: &Path) -> Option<i32> {
    let text = fs::read_to_string(path).ok()?;
    if !text.ends_with('\n') {
        return None;
    }
    text.trim().parse().ok()
}

/// Polls `check` every 20 ms for up to `bound`.
pub(super) async fn eventually(
    bound: std::time::Duration,
    mut check: impl FnMut() -> bool,
) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < bound {
        if check() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    check()
}
