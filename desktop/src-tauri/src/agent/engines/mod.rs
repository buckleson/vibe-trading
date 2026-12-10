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
//!
//! A chat turn through Claude Code ([`turn`]) starts only when [`Engines::ready`]
//! says so on a check no older than ten minutes; a turn that leaves HyperTrade's
//! own tools turns Claude Code off for chats until Re-check
//! ([`Engines::keep_off`]), and at most two turns run at once.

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

pub(crate) mod bridge;
pub(crate) mod cli;
pub(crate) mod discover;
pub(crate) mod listing;
pub(crate) mod probe;
pub(crate) mod read;
pub(crate) mod search;
pub(crate) mod shim;
pub(crate) mod spec;
pub(crate) mod turn;

#[cfg(test)]
mod tests;

use discover::{probe_claude, ChildProbe, EngineState};
use listing::listing_json;
use parking_lot::{Mutex, RwLock};
use probe::{child_env, Platform};
use search::{build_search_path, login_shell_path, SearchInputs};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinHandle;
use turn::ready::{self, Ready};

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
    seam: RwLock<Option<Arc<Seam>>>,
}

#[cfg(test)]
struct Seam {
    inputs: SearchInputs,
    probe: Arc<dyn discover::Probe>,
}

/// The cache of the last check and the one task that refreshes it.
pub(crate) struct Engines {
    inner: Arc<Inner>,
    /// Kept so [`Engines::stop`] can abort it and a second request can see
    /// one is running.
    refresh: Mutex<Option<JoinHandle<()>>>,
    /// Chat turns running at once.
    turns: Arc<Semaphore>,
    /// Requests waiting for the trader, across turns.
    requests: Arc<bridge::Requests>,
    /// A turn left HyperTrade's tools: no chat starts until Re-check.
    kept_off: AtomicBool,
}

impl Default for Engines {
    fn default() -> Self {
        Engines::with_inner(Arc::new(Inner::default()))
    }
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
            self.kept_off.load(Ordering::SeqCst),
        )
    }

    fn with_inner(inner: Arc<Inner>) -> Engines {
        Engines {
            inner,
            refresh: Mutex::new(None),
            turns: Arc::new(Semaphore::new(spec::MAX_TURNS)),
            requests: Arc::new(bridge::Requests::new()),
            kept_off: AtomicBool::new(false),
        }
    }

    /// What a chat turn is started from, or the sentence for why none may
    /// start. A missing or old check starts one and refuses for now.
    pub(crate) fn ready(&self, scratch: &Path) -> Result<Ready, String> {
        let fresh = self
            .inner
            .snapshot
            .read()
            .clone()
            .filter(|s| s.taken.elapsed() <= spec::READY_TTL);
        let Some(snapshot) = fresh else {
            self.request_refresh(scratch, false);
            return Err(ready::CHECKING.to_string());
        };
        let path = ready::verdict(&snapshot.state, self.kept_off.load(Ordering::SeqCst))?;
        let inputs = self.inputs();
        let search_path = self.inner.search_path.lock().clone().unwrap_or_default();
        let argv = shim::resolve_command(path, &search_path, inputs.platform)
            .map_err(|refused| refused.sentence)?;
        Ok(Ready {
            argv,
            search_path,
            env: inputs.env,
            platform: inputs.platform,
        })
    }

    /// What the checks search and read: this process's own, or a test's.
    fn inputs(&self) -> SearchInputs {
        #[cfg(test)]
        if let Some(seam) = self.inner.seam.read().as_ref() {
            return seam.inputs.clone();
        }
        SearchInputs::from_process()
    }

    /// Makes the last check look `taken` old (a test of the ten-minute limit).
    #[cfg(test)]
    pub(crate) fn age_snapshot_for_tests(&self, taken: Instant) {
        let mut slot = self.inner.snapshot.write();
        if let Some(old) = slot.as_ref() {
            *slot = Some(Arc::new(Snapshot {
                state: old.state.clone(),
                taken,
            }));
        }
    }

    /// A turn took one of Claude Code's own tools: no chat starts until the
    /// trader presses Re-check.
    pub(crate) fn keep_off(&self) {
        self.kept_off.store(true, Ordering::SeqCst);
    }

    /// A place for one more chat turn, or `None` while two are running.
    pub(crate) fn admit_turn(&self) -> Option<OwnedSemaphorePermit> {
        self.turns.clone().try_acquire_owned().ok()
    }

    /// The requests waiting for the trader.
    pub(crate) fn requests(&self) -> Arc<bridge::Requests> {
        self.requests.clone()
    }

    fn refreshing(&self) -> bool {
        self.refresh
            .lock()
            .as_ref()
            .is_some_and(|h| !h.is_finished())
    }

    /// Starts a check unless one is running; returns whether it did.
    /// `rescan` rebuilds the search path, the login shell's included, as
    /// Re-check does, and lets chats start again after a keep-off. Without a
    /// running tokio runtime nothing starts.
    pub(crate) fn request_refresh(&self, scratch: &Path, rescan: bool) -> bool {
        if rescan {
            self.kept_off.store(false, Ordering::SeqCst);
        }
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
        let engines = Engines::default();
        engines.use_seam(inputs, probe);
        engines
    }

    /// Gives these engines a world of a test's own (see [`Engines::for_tests`]).
    #[cfg(test)]
    pub(crate) fn use_seam(&self, inputs: SearchInputs, probe: Arc<dyn discover::Probe>) {
        *self.inner.seam.write() = Some(Arc::new(Seam { inputs, probe }));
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
    let seam = inner.seam.read().clone();
    #[cfg(test)]
    if let Some(seam) = seam {
        let dirs = Arc::new(build_search_path(&seam.inputs, &[]));
        *inner.search_path.lock() = Some(dirs.clone());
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
