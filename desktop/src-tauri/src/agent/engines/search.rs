//! Where Claude Code is looked for: the search path (the app's `PATH`, then
//! the login shell's, then the folders it is known to install to) and the
//! copies found on it. Ported from the web's `discovery.py`.
//!
//! An app started from Finder gets `PATH=/usr/bin:/bin:/usr/sbin:/sbin`, so
//! without the login shell's `PATH` and the known folders Claude Code is
//! almost never found there.

use super::probe::{child_env, env_get, run_probe, EnvMap, Platform};
use super::spec;
use regex::Regex;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// What a search reads, so a test can give it a world of its own.
#[derive(Clone, Debug)]
pub(crate) struct SearchInputs {
    pub(crate) env: EnvMap,
    pub(crate) home: PathBuf,
    pub(crate) platform: Platform,
    /// Absolute folders searched after the per-user ones. A test passes none,
    /// so a Claude Code installed on the test machine is never found.
    pub(crate) system_folders: Vec<PathBuf>,
}

impl SearchInputs {
    /// This process's own environment and home folder.
    pub(crate) fn from_process() -> SearchInputs {
        let platform = Platform::current();
        let env: EnvMap = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        let (first, second) = match platform {
            Platform::Windows => ("USERPROFILE", "HOME"),
            Platform::Posix => ("HOME", "USERPROFILE"),
        };
        let home = env_get(&env, first, platform)
            .or_else(|| env_get(&env, second, platform))
            .map(PathBuf::from)
            .unwrap_or_default();
        SearchInputs {
            env,
            home,
            platform,
            system_folders: spec::SYSTEM_FOLDERS.iter().map(PathBuf::from).collect(),
        }
    }
}

/// `nvm`'s per-version `bin` folders, newest version first.
fn nvm_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let base = home.join(spec::NVM_VERSIONS);
    let Ok(entries) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut versions: Vec<(Vec<i64>, String)> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with('v'))
        .map(|name| {
            let key = name[1..]
                .split('.')
                .map(|part| part.parse::<i64>().unwrap_or(-1))
                .collect();
            (key, name)
        })
        .collect();
    versions.sort_by(|a, b| b.cmp(a));
    versions
        .into_iter()
        .map(|(_, name)| base.join(name).join("bin"))
        .collect()
}

/// Every known install folder for this platform, existing or not, in search
/// order.
pub(crate) fn known_folders(i: &SearchInputs) -> Vec<PathBuf> {
    let has_home = !i.home.as_os_str().is_empty();
    let under_home = |rel: &&str| has_home.then(|| i.home.join(rel));
    match i.platform {
        Platform::Windows => {
            let appdata = env_get(&i.env, "APPDATA", i.platform)
                .map(PathBuf::from)
                .or_else(|| has_home.then(|| i.home.join("AppData").join("Roaming")));
            appdata
                .map(|a| a.join("npm"))
                .into_iter()
                .chain(spec::WINDOWS_HOME_FOLDERS.iter().filter_map(under_home))
                .collect()
        }
        Platform::Posix => {
            let mut out: Vec<PathBuf> = spec::POSIX_HOME_FOLDERS
                .iter()
                .filter_map(under_home)
                .collect();
            if has_home {
                out.extend(nvm_bin_dirs(&i.home));
            }
            out.extend(i.system_folders.iter().cloned());
            out
        }
    }
}

/// An absolute path as `platform` writes it, whatever the host is.
fn is_absolute(entry: &str, platform: Platform) -> bool {
    match platform {
        Platform::Posix => entry.starts_with('/'),
        Platform::Windows => {
            let b = entry.as_bytes();
            entry.starts_with("\\\\")
                || (b.len() >= 3
                    && b[0].is_ascii_alphabetic()
                    && b[1] == b':'
                    && matches!(b[2], b'\\' | b'/'))
        }
    }
}

fn split_path(value: &str, platform: Platform) -> Vec<String> {
    value
        .split(platform.path_separator())
        .map(|raw| raw.trim().trim_matches('"'))
        .filter(|entry| !entry.is_empty() && is_absolute(entry, platform))
        .map(str::to_string)
        .collect()
}

/// `PATH`, then the login shell's `PATH`, then the known folders that exist.
/// Absolute entries only, and a folder is kept at its first place.
pub(crate) fn build_search_path(i: &SearchInputs, login_shell: &[PathBuf]) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = env_get(&i.env, "PATH", i.platform)
        .map(|p| split_path(p, i.platform))
        .unwrap_or_default()
        .into_iter()
        .map(PathBuf::from)
        .collect();
    entries.extend(login_shell.iter().cloned());
    entries.extend(known_folders(i).into_iter().filter(|f| f.is_dir()));
    let mut seen = HashSet::new();
    entries
        .into_iter()
        .filter(|e| seen.insert(norm_key(e, i.platform)))
        .collect()
}

/// A folder as the web compares it (`os.path.normcase(normpath(..))`):
/// repeated and trailing separators and `.` segments gone, `..` resolved
/// lexically, and on Windows lower case with one slash direction.
fn norm_key(path: &Path, platform: Platform) -> String {
    let text = path.to_string_lossy();
    let (text, seps): (String, &[char]) = match platform {
        Platform::Windows => (text.to_lowercase(), &['\\', '/']),
        Platform::Posix => (text.into_owned(), &['/']),
    };
    let unc = platform == Platform::Windows && text.starts_with("\\\\");
    let rooted = text.starts_with(seps);
    let mut parts: Vec<&str> = Vec::new();
    for part in text.split(seps).filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." && parts.last().is_some_and(|l| *l != "..") {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    let sep = if platform == Platform::Windows {
        "\\"
    } else {
        "/"
    };
    let root = match (unc, rooted) {
        (true, _) => "\\\\",
        (false, true) => sep,
        _ => "",
    };
    format!("{root}{}", parts.join(sep))
}

/// The `PATH` in an `__OA_PATH__<path>__OA_END__` marker, whatever noise a
/// shell's startup files printed around it. Absolute entries only.
pub(crate) fn parse_login_shell_marker(stdout: &str) -> Vec<PathBuf> {
    static MARKER: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"__OA_PATH__([^\n]*?)__OA_END__").ok());
    let Some(caps) = MARKER.as_ref().and_then(|re| re.captures(stdout)) else {
        return Vec::new();
    };
    caps[1]
        .split(':')
        .filter(|e| e.starts_with('/'))
        .map(PathBuf::from)
        .collect()
}

/// Whether a login shell can be asked for its `PATH`: not on Windows, and
/// not with `SHELL` unset, relative, `nologin` or `false` (a service user).
fn login_shell_of(i: &SearchInputs) -> Option<PathBuf> {
    if i.platform == Platform::Windows {
        return None;
    }
    let shell = Path::new(env_get(&i.env, "SHELL", i.platform)?);
    let name = shell.file_name()?.to_str()?;
    (shell.is_absolute() && !matches!(name, "nologin" | "false")).then(|| shell.to_path_buf())
}

/// The `PATH` an interactive login shell builds, or nothing when skipped or
/// failed. The shell starts in a session of its own: an interactive shell
/// otherwise takes the terminal's foreground, and an app started from that
/// terminal then stops.
pub(crate) async fn login_shell_path(i: &SearchInputs, scratch: &Path) -> Vec<PathBuf> {
    let Some(shell) = login_shell_of(i) else {
        return Vec::new();
    };
    let tmp = scratch.join("tmp");
    let own_path = env_get(&i.env, "PATH", i.platform).unwrap_or_default();
    let env = child_env(&i.env, OsStr::new(own_path), &tmp, i.platform);
    let argv: Vec<OsString> = vec![
        shell.into_os_string(),
        "-l".into(),
        "-i".into(),
        "-c".into(),
        r#"printf "__OA_PATH__%s__OA_END__" "$PATH""#.into(),
    ];
    let out = run_probe(
        &argv,
        &env,
        scratch,
        spec::LOGIN_SHELL_TIMEOUT,
        spec::LOGIN_SHELL_CAP,
        false,
    )
    .await;
    if out.code != Some(0) {
        return Vec::new();
    }
    parse_login_shell_marker(&out.stdout)
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The copy of `claude` in one folder, if any.
fn lookup(folder: &Path, platform: Platform, pathext: &str) -> Option<PathBuf> {
    match platform {
        Platform::Posix => Some(folder.join(spec::CLI_NAME)).filter(|p| is_executable(p)),
        Platform::Windows => pathext
            .split(';')
            .filter(|e| !e.is_empty())
            .map(|e| folder.join(format!("{}{}", spec::CLI_NAME, e.to_lowercase())))
            .chain(std::iter::once(folder.join(spec::CLI_NAME)))
            .find(|p| p.is_file()),
    }
}

/// Every copy of `claude` on `dirs`, in lookup order, one per real file. On
/// Windows an extension in `pathext` order is tried before the bare name.
pub(crate) fn find_candidates(dirs: &[PathBuf], platform: Platform, pathext: &str) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    dirs.iter()
        .filter_map(|folder| lookup(folder, platform, pathext))
        .filter(|hit| {
            let real = std::fs::canonicalize(hit).unwrap_or_else(|_| hit.clone());
            seen.insert(norm_key(&real, platform))
        })
        .collect()
}
