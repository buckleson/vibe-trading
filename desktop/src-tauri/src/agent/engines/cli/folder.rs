//! The private folder one Claude Code turn runs in, and the scratch root
//! above it (the web's `procs.scratch_root`, `marker_above` and
//! `_ensure_private_dir`).
//!
//! A turn gets `<root>/<run id>/{work, conf, tmp}`: `work` is the empty
//! working folder, `conf` holds the files the CLI is started with (one of
//! them a token), `tmp` is its temporary folder. [`RunFolder`] removes it
//! on every way a turn ends. The root is private to this user and no
//! `CLAUDE.md`, `.claude` or `.mcp.json` may sit in it or above it, because
//! the CLI reads those from its working folder upwards.

use crate::agent::engines::shim::Refused;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// What a CLI looks for in its working folder and the folders above it.
const PROJECT_MARKERS: [&str; 4] = [".claude", ".mcp.json", "CLAUDE.local.md", "CLAUDE.md"];

/// Left-behind run folders (a crash, a power cut) older than this are swept.
pub(crate) const LEFT_BEHIND_AGE: Duration = Duration::from_secs(3600);

const PRIVATE_FOLDER_REFUSED: &str = "HyperTrade cannot prepare a private folder for Claude Code. \
     Check the disk and the folder permissions on this computer, then try again.";

fn refused(sentence: impl Into<String>) -> Refused {
    Refused {
        sentence: sentence.into(),
    }
}

/// Where turns run: `<temp>/hypertrade-engines-<uid>` on macOS and Linux
/// (so the home folder and its own markers stay out of the folders above),
/// `<data folder>/engines/runs` on Windows, whose profile already admits
/// only this user.
pub(crate) fn default_root(data_dir: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        let _ = data_dir;
        // SAFETY: geteuid takes no arguments and cannot fail.
        let uid = unsafe { libc::geteuid() };
        std::env::temp_dir().join(format!("hypertrade-engines-{uid}"))
    }
    #[cfg(not(unix))]
    {
        data_dir.join("engines").join("runs")
    }
}

/// The scratch root for this computer, created if needed and checked.
pub(crate) fn scratch_root(data_dir: &Path, home: Option<&Path>) -> Result<PathBuf, Refused> {
    let root = default_root(data_dir);
    scratch_root_at(&root, home)?;
    Ok(root)
}

/// Creates `root` if needed, accepts it only when it is a real folder that
/// is ours and closed to others, and refuses it when a project marker sits
/// in it or above it.
pub(crate) fn scratch_root_at(root: &Path, home: Option<&Path>) -> Result<(), Refused> {
    ensure_private(root).map_err(|e| {
        tracing::warn!(
            "Claude Code scratch folder {} refused: {}",
            root.display(),
            e
        );
        refused(PRIVATE_FOLDER_REFUSED)
    })?;
    match marker_above(root, home) {
        None => Ok(()),
        Some(found) => Err(refused(format!(
            "HyperTrade cannot run Claude Code in {}, because {} sits in a folder above it and \
             Claude Code would read it. Move that file or folder, then try again.",
            root.display(),
            found.display()
        ))),
    }
}

/// The first project marker in `root` or a folder above it. The user's own
/// `~/.claude` is configuration the CLI loads wherever it runs, so it is
/// exempt.
pub(crate) fn marker_above(root: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let exempt = home.map(|h| h.join(".claude"));
    root.ancestors().find_map(|folder| {
        PROJECT_MARKERS.iter().find_map(|name| {
            let candidate = folder.join(name);
            if exempt.as_deref().is_some_and(|e| same_path(e, &candidate)) {
                return None;
            }
            candidate.symlink_metadata().is_ok().then_some(candidate)
        })
    })
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

#[cfg(unix)]
fn ensure_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    // Only the root itself is created non-recursively, so an existing root
    // (perhaps a link) is checked below and never has its mode changed.
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => fs::set_permissions(path, fs::Permissions::from_mode(0o700))?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let info = fs::symlink_metadata(path)?;
    if !info.file_type().is_dir() {
        return Err(io::Error::other("a link or not a folder"));
    }
    // SAFETY: geteuid takes no arguments and cannot fail.
    if info.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::other("belongs to another user"));
    }
    if info.mode() & 0o777 != 0o700 {
        return Err(io::Error::other("open to other users"));
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_private(path: &Path) -> io::Result<()> {
    crate::security::fsperm::ensure_private_dir(path)?;
    let info = fs::symlink_metadata(path)?;
    if info.file_type().is_symlink() || !info.is_dir() || is_reparse_point(&info) {
        return Err(io::Error::other("a link or not a folder"));
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(info: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(all(not(unix), not(windows)))]
fn is_reparse_point(_info: &fs::Metadata) -> bool {
    false
}

fn make_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

/// Creates `path` for the owner only, and refuses an existing file or link.
pub(crate) fn write_private(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW: a link planted at the name is refused, not written through.
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())
}

/// One turn's folder. Dropping it removes the folder and everything in it.
#[derive(Debug)]
pub(crate) struct RunFolder {
    dir: PathBuf,
}

impl RunFolder {
    /// `<root>/<run_id>` with its `work`, `conf` and `tmp`, all 0700. The
    /// run id is a name, never a path.
    pub(crate) fn create(root: &Path, run_id: &str) -> io::Result<RunFolder> {
        let plain = !run_id.is_empty()
            && run_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        if !plain {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a run id is letters, digits, - and _",
            ));
        }
        let dir = root.join(run_id);
        make_private_dir(&dir)?;
        let folder = RunFolder { dir };
        for name in ["work", "conf", "tmp"] {
            make_private_dir(&folder.dir.join(name))?;
        }
        Ok(folder)
    }

    /// The empty working folder the CLI starts in.
    pub(crate) fn work(&self) -> PathBuf {
        self.dir.join("work")
    }

    /// Where `mcp.json`, `settings.json` and `system.md` are written.
    pub(crate) fn conf(&self) -> PathBuf {
        self.dir.join("conf")
    }

    /// The CLI's temporary folder.
    pub(crate) fn tmp(&self) -> PathBuf {
        self.dir.join("tmp")
    }
}

impl Drop for RunFolder {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.dir) {
            if e.kind() != io::ErrorKind::NotFound {
                tracing::warn!("Could not remove {}: {}", self.dir.display(), e);
            }
        }
    }
}

/// Removes folders under `root` last changed longer than `older_than` ago,
/// left by a turn that never reached its drop. Reads the disk: run it on
/// the blocking pool. Returns how many were removed.
pub(crate) fn sweep_left_behind(root: &Path, older_than: Duration) -> usize {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(info) = fs::symlink_metadata(&path) else {
            continue;
        };
        let old = info
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > older_than);
        if info.file_type().is_dir() && old && fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}
