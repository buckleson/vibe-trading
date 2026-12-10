//! Claude Code, found on this computer: where it is, which version, and
//! whether it is signed in (the discovery half of the web's
//! `services/agent/engines`, for Claude Code alone). Nothing here chats
//! through it; Agent settings show what was found and the command to sign in.
//!
//! - `spec`: Claude Code's data (name, version floor, folders, environment).
//! - `read`: pure parsers of its version and sign-in answers.
//! - `search`: the search path (the app's `PATH`, the login shell's, the known
//!   folders) and the copies found on it.
//! - `shim`: how a copy is started on Windows without `cmd.exe`.
//! - `probe`: the one bounded child runner and the environment a child gets.
//! - `discover`: choosing a copy, then asking its sign-in.
//! - `listing`: the wire shape the routes send.
//!
//! [`Engines`] keeps the last answer and starts a check when it is missing or
//! older than a minute. Reading it never waits on a check: the routes answer
//! at once with what is known and whether a check is running. Nothing starts
//! at boot; the first read after sign-in starts the first check, and
//! [`Engines::stop`] ends a running one (sign-out, lock, quit), killing its
//! child.
//!
//! The task a check runs in holds only the cache, never the app.

// Test surface (the functions and types `tests.rs` calls, all `pub(crate)`):
//   read:     version_from, at_least, read_version, parse_auth_status,
//             bounded_text, unknown_sign_in; Method, SignIn, VersionCheck
//   search:   known_folders, build_search_path, parse_login_shell_marker,
//             login_shell_path, find_candidates; SearchInputs
//   shim:     resolve_command, parse_cmd_shim, parse_node_shebang; Refused
//   probe:    run_probe, child_env, env_get; EnvMap, Platform, ProbeOutput,
//             StartError
//   discover: probe_claude, Probe, ChildProbe, EngineState
//   listing:  listing_json, sign_in_command
//   here:     Engines::{listing, request_refresh, stop}, scratch_dir

pub(crate) mod discover;
pub(crate) mod listing;
pub(crate) mod probe;
pub(crate) mod read;
pub(crate) mod search;
pub(crate) mod shim;
pub(crate) mod spec;

#[cfg(test)]
mod tests;

use discover::{probe_claude, ChildProbe, EngineState};
use listing::listing_json;
use parking_lot::{Mutex, RwLock};
use probe::{child_env, Platform};
use search::{build_search_path, login_shell_path, SearchInputs};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::task::JoinHandle;

const SCRATCH_REFUSED: &str = "HyperTrade cannot prepare a private folder for Claude Code checks.";

/// Where the checks run, under the data folder: the probes' working folder,
/// with its own `tmp` beside the programs' temporary files.
pub(crate) fn scratch_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("engines").join("probe")
}

struct Snapshot {
    state: EngineState,
    taken: Instant,
}

/// What a check task needs, and all it holds.
#[derive(Default)]
struct Inner {
    snapshot: RwLock<Option<Arc<Snapshot>>>,
    /// The search path of the last check; rebuilt on a re-check.
    search_path: Mutex<Option<Arc<Vec<PathBuf>>>>,
    /// A test's own world: what is searched and what answers.
    #[cfg(test)]
    seam: Option<Seam>,
}

#[cfg(test)]
struct Seam {
    inputs: SearchInputs,
    probe: Arc<dyn discover::Probe>,
}

/// The cache of the last check and the one task that refreshes it.
#[derive(Default)]
pub(crate) struct Engines {
    inner: Arc<Inner>,
    /// Kept so [`Engines::stop`] can abort it and a second request can see
    /// one is running.
    refresh: Mutex<Option<JoinHandle<()>>>,
}

impl Engines {
    /// The listing the routes send. Never waits: with no answer yet, or one
    /// older than a minute, it starts a check and returns what it has.
    pub(crate) fn listing(&self, scratch: &Path) -> Value {
        let snapshot = self.inner.snapshot.read().clone();
        let stale = snapshot
            .as_ref()
            .is_none_or(|s| s.taken.elapsed() > spec::SNAPSHOT_TTL);
        if stale {
            self.request_refresh(scratch, false);
        }
        listing_json(
            snapshot.as_ref().map(|s| &s.state),
            self.refreshing(),
            Platform::current(),
        )
    }

    fn refreshing(&self) -> bool {
        self.refresh
            .lock()
            .as_ref()
            .is_some_and(|h| !h.is_finished())
    }

    /// Starts a check unless one is running; returns whether it did.
    /// `rescan` rebuilds the search path, the login shell's included, as
    /// Re-check does. Without a running tokio runtime nothing starts.
    pub(crate) fn request_refresh(&self, scratch: &Path, rescan: bool) -> bool {
        let mut slot = self.refresh.lock();
        if slot.as_ref().is_some_and(|h| !h.is_finished()) {
            return false;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        let inner = self.inner.clone();
        *slot = Some(runtime.spawn(refresh(inner, scratch.to_path_buf(), rescan)));
        true
    }

    /// An engine cache that searches `inputs` and asks `probe`, so a test
    /// never runs the real login shell or a real `claude`. Everything else
    /// is the production path.
    #[cfg(test)]
    pub(crate) fn for_tests(inputs: SearchInputs, probe: Arc<dyn discover::Probe>) -> Engines {
        Engines {
            inner: Arc::new(Inner {
                seam: Some(Seam { inputs, probe }),
                ..Inner::default()
            }),
            refresh: Mutex::new(None),
        }
    }

    /// Ends a running check now (sign-out, lock, quit). Its child is killed
    /// with it, so nothing is left running.
    pub(crate) fn stop(&self) {
        if let Some(handle) = self.refresh.lock().take() {
            handle.abort();
        }
    }
}

/// One check, start to finish, stored as the newest answer. Whatever goes
/// wrong is a state with a sentence, never a missing answer.
async fn refresh(inner: Arc<Inner>, scratch: PathBuf, rescan: bool) {
    let state = check(&inner, &scratch, rescan).await;
    *inner.snapshot.write() = Some(Arc::new(Snapshot {
        state,
        taken: Instant::now(),
    }));
}

async fn check(inner: &Inner, scratch: &Path, rescan: bool) -> EngineState {
    if let Err(e) = prepare_dirs(scratch).await {
        tracing::warn!("The Claude Code check folder could not be prepared: {}", e);
        return EngineState::unchecked(SCRATCH_REFUSED.to_string());
    }
    #[cfg(test)]
    if let Some(seam) = &inner.seam {
        let dirs = build_search_path(&seam.inputs, &[]);
        return probe_claude(&dirs, seam.inputs.platform, seam.probe.as_ref()).await;
    }
    let inputs = SearchInputs::from_process();
    let dirs = search_path(inner, &inputs, scratch, rescan).await;
    let joined = std::env::join_paths(dirs.iter()).unwrap_or_default();
    let probe = ChildProbe {
        env: child_env(&inputs.env, &joined, &scratch.join("tmp"), inputs.platform),
        cwd: scratch.to_path_buf(),
    };
    probe_claude(&dirs, inputs.platform, &probe).await
}

async fn prepare_dirs(scratch: &Path) -> std::io::Result<()> {
    let scratch = scratch.to_path_buf();
    tokio::task::spawn_blocking(move || {
        crate::security::fsperm::ensure_private_dir(&scratch)?;
        crate::security::fsperm::ensure_private_dir(&scratch.join("tmp"))
    })
    .await
    .map_err(std::io::Error::other)?
}

/// The search path of the last check, or a fresh one on a re-check and on
/// the first check.
async fn search_path(
    inner: &Inner,
    inputs: &SearchInputs,
    scratch: &Path,
    rescan: bool,
) -> Arc<Vec<PathBuf>> {
    if !rescan {
        if let Some(kept) = inner.search_path.lock().clone() {
            return kept;
        }
    }
    let login = login_shell_path(inputs, scratch).await;
    let inputs = inputs.clone();
    let built = tokio::task::spawn_blocking(move || build_search_path(&inputs, &login))
        .await
        .unwrap_or_else(|e| {
            tracing::error!("Building the Claude Code search path failed: {}", e);
            Vec::new()
        });
    let built = Arc::new(built);
    *inner.search_path.lock() = Some(built.clone());
    built
}
