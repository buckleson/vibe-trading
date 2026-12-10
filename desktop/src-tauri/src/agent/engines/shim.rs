//! Starting Claude Code on Windows without `cmd.exe`.
//!
//! npm installs `claude.cmd`, a shim that runs a script under Node. Running a
//! `.cmd` through `cmd.exe` re-parses every argument, so the shim is read and
//! what it wraps is run directly: a script under `node.exe`, an `.exe` as
//! itself. macOS and Linux run the file itself. Anything else is refused with
//! a sentence.
//!
//! Left out on purpose: the web's PowerShell `-File` shim. npm's `claude.cmd`
//! comes first in `PATHEXT` and `.ps1` is not in it, so such a copy gets the
//! refusal sentence.

use super::probe::Platform;
use super::spec;
use regex::Regex;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// A copy of Claude Code HyperTrade will not start. `sentence` is for the
/// trader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refused {
    pub(crate) sentence: String,
}

fn unsafe_copy() -> Refused {
    Refused {
        sentence: format!(
            "HyperTrade cannot start this copy of `{}` safely; point it at the program itself.",
            spec::CLI_NAME
        ),
    }
}

fn node_missing() -> Refused {
    Refused {
        sentence: format!(
            "HyperTrade found `{}` but not the Node.js that runs it. Install Node.js on the \
             machine running HyperTrade, then check again.",
            spec::CLI_NAME
        ),
    }
}

/// The most of a shim or a script's head that is read.
const SHIM_READ_LIMIT: u64 = 64 * 1024;
const SHEBANG_READ_LIMIT: u64 = 128;

fn read_head(path: &Path, limit: u64) -> Option<String> {
    use std::io::Read;
    let mut text = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit)
        .read_to_end(&mut text)
        .ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// The argv that starts `candidate`: the file itself on macOS and Linux and
/// for a Windows `.exe` or `.com`; what a `.cmd` or `.bat` shim wraps, or a
/// node script, otherwise. A shim that cannot be read is refused.
pub(crate) fn resolve_command(
    candidate: &Path,
    dirs: &[PathBuf],
    platform: Platform,
) -> Result<Vec<OsString>, Refused> {
    if platform == Platform::Posix {
        return Ok(vec![candidate.as_os_str().to_os_string()]);
    }
    let suffix = candidate
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let resolved = match suffix.as_str() {
        "exe" | "com" => return Ok(vec![candidate.as_os_str().to_os_string()]),
        "cmd" | "bat" => match read_head(candidate, SHIM_READ_LIMIT) {
            Some(text) => parse_cmd_shim(candidate, &text, dirs)?,
            None => None,
        },
        _ => parse_node_shebang(candidate, dirs)?,
    };
    resolved.ok_or_else(unsafe_copy)
}

/// `node.exe` beside `near`, else on the search path.
fn node_exe(near: &Path, dirs: &[PathBuf]) -> Option<PathBuf> {
    std::iter::once(near)
        .chain(dirs.iter().map(PathBuf::as_path))
        .map(|folder| folder.join("node.exe"))
        .find(|p| p.is_file())
}

/// `[node, file]` for a script whose first line is a `#!...node` shebang;
/// `None` for any other file.
pub(crate) fn parse_node_shebang(
    file: &Path,
    dirs: &[PathBuf],
) -> Result<Option<Vec<OsString>>, Refused> {
    static SHEBANG: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^#!.*\bnode(\.exe)?\b").ok());
    let Some(head) = read_head(file, SHEBANG_READ_LIMIT) else {
        return Ok(None);
    };
    let first = head.split('\n').next().unwrap_or("");
    if !SHEBANG.as_ref().is_some_and(|re| re.is_match(first)) {
        return Ok(None);
    }
    let near = file.parent().unwrap_or(Path::new(""));
    let node = node_exe(near, dirs).ok_or_else(node_missing)?;
    Ok(Some(vec![
        node.into_os_string(),
        file.as_os_str().to_os_string(),
    ]))
}

/// `folder` joined with a shim's relative path, which may use either slash
/// and `..`.
fn shim_target(folder: &Path, relative: &str) -> Option<PathBuf> {
    let mut out = folder.to_path_buf();
    let mut any = false;
    for part in relative.split(['\\', '/']).filter(|p| !p.is_empty()) {
        any = true;
        match part {
            "." => {}
            ".." => {
                out.pop();
            }
            name => out.push(name),
        }
    }
    any.then_some(out)
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| wanted.contains(&e.as_str()))
}

/// What an npm `.cmd` shim runs, as argv, or `None` when it is not a form
/// this understands. It reads npm's `SET "NPM_CLI_JS=%~dp0\..."` line and the
/// `"%dp0%\..."` and `"%~dp0\..."` targets: a `.js`, `.cjs` or `.mjs` target
/// runs under `node.exe` beside the shim or on the search path (none is a
/// refusal), an `.exe` target as itself, and a node-shebang target under node.
pub(crate) fn parse_cmd_shim(
    shim: &Path,
    text: &str,
    dirs: &[PathBuf],
) -> Result<Option<Vec<OsString>>, Refused> {
    static NPM_ENTRY: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#"(?mi)^SET "NP[MX]_CLI_JS=%~dp0\\([^"]+)""#).ok());
    static TARGET: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#""%~?dp0%?\\?([^"]+)""#).ok());
    let folder = shim.parent().unwrap_or(Path::new(""));
    let mut raw: Vec<&str> = Vec::new();
    if let Some(entry) = NPM_ENTRY.as_ref().and_then(|re| re.captures(text)) {
        raw.extend(entry.get(1).map(|m| m.as_str()));
    }
    if let Some(re) = TARGET.as_ref() {
        raw.extend(
            re.captures_iter(text)
                .filter_map(|c| c.get(1))
                .map(|m| m.as_str()),
        );
    }
    let targets: Vec<PathBuf> = raw
        .into_iter()
        .filter_map(|relative| shim_target(folder, relative))
        .filter(|t| {
            t.is_file()
                && t.file_name()
                    .is_none_or(|n| !n.to_string_lossy().eq_ignore_ascii_case("node.exe"))
        })
        .collect();
    if let Some(script) = targets
        .iter()
        .find(|t| has_extension(t, &["js", "cjs", "mjs"]))
    {
        let node = node_exe(folder, dirs).ok_or_else(node_missing)?;
        return Ok(Some(vec![
            node.into_os_string(),
            script.as_os_str().to_os_string(),
        ]));
    }
    if let Some(exe) = targets.iter().find(|t| has_extension(t, &["exe"])) {
        return Ok(Some(vec![exe.as_os_str().to_os_string()]));
    }
    for target in &targets {
        if let Some(via_node) = parse_node_shebang(target, dirs)? {
            return Ok(Some(via_node));
        }
    }
    Ok(None)
}
