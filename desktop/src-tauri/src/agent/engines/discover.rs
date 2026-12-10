//! Finding Claude Code, asking its version and its sign-in. Ported from the
//! web's `discovery.probe_engine` and `status.check_sign_in`.
//!
//! The copy in use is the first whose `--version` answers as Claude Code and
//! meets the floor; when every copy that answers is older, the first of
//! those, marked outdated. A program that answers as something else is
//! passed over, and a copy that times out ends the search. The sign-in is
//! asked only of a copy that answered, and anything that is not a clear
//! answer is unknown, never "signed out".

use super::probe::{env_get, run_probe, EnvMap, Platform, ProbeOutput};
use super::read::{
    at_least, parse_auth_status, read_version, unknown_sign_in, SignIn, VersionCheck,
};
use super::search::find_candidates;
use super::shim::{resolve_command, Refused};
use super::spec;
use async_trait::async_trait;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Runs one command and reports what it did. The real one starts a child; a
/// test's scripts the answers.
#[async_trait]
pub(crate) trait Probe: Send + Sync {
    async fn run(&self, argv: &[OsString], limit: Duration) -> ProbeOutput;

    /// The `PATHEXT` a Windows lookup follows, from the environment the
    /// search was given; `None` is the default order.
    fn pathext(&self) -> Option<String> {
        None
    }
}

/// The real probe: the child's own environment and folder.
pub(crate) struct ChildProbe {
    pub(crate) env: EnvMap,
    pub(crate) cwd: PathBuf,
}

#[async_trait]
impl Probe for ChildProbe {
    async fn run(&self, argv: &[OsString], limit: Duration) -> ProbeOutput {
        run_probe(argv, &self.env, &self.cwd, limit, spec::OUTPUT_CAP, true).await
    }

    fn pathext(&self) -> Option<String> {
        env_get(&self.env, "PATHEXT", Platform::Windows).map(str::to_string)
    }
}

/// Claude Code as the last check found it.
///
/// `installed` is true when a copy was found, even one that could not be
/// asked (a timeout, a permission): the panel then asks for attention instead
/// of offering an install. It is false when nothing was found or the program
/// found is another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EngineState {
    pub(crate) installed: bool,
    pub(crate) path: Option<PathBuf>,
    pub(crate) candidates: Vec<PathBuf>,
    pub(crate) version: Option<String>,
    pub(crate) outdated: bool,
    pub(crate) sign_in: Option<SignIn>,
    pub(crate) reason: Option<String>,
    pub(crate) checked_at: SystemTime,
}

impl EngineState {
    fn empty(installed: bool, candidates: Vec<PathBuf>) -> EngineState {
        EngineState {
            installed,
            path: None,
            candidates,
            version: None,
            outdated: false,
            sign_in: None,
            reason: None,
            checked_at: SystemTime::now(),
        }
    }

    /// No copy on the search path.
    pub(crate) fn not_installed() -> EngineState {
        EngineState::empty(false, Vec::new())
    }

    /// A check that could not run, with the sentence for why.
    pub(crate) fn unchecked(reason: String) -> EngineState {
        EngineState {
            reason: Some(reason),
            ..EngineState::empty(true, Vec::new())
        }
    }

    fn failure(installed: bool, path: &Path, reason: String) -> EngineState {
        EngineState {
            path: Some(path.to_path_buf()),
            reason: Some(reason),
            ..EngineState::empty(installed, Vec::new())
        }
    }
}

/// A copy that answered `--version` as Claude Code.
struct Answered {
    path: PathBuf,
    argv: Vec<OsString>,
    version: String,
    outdated: bool,
}

type Resolved = Vec<(PathBuf, Result<Vec<OsString>, Refused>)>;

/// Every copy on `dirs` and how each would be started. Reads files, so it
/// runs on the blocking pool.
async fn candidates_of(
    dirs: &[PathBuf],
    platform: Platform,
    pathext: String,
) -> (Vec<PathBuf>, Resolved) {
    let dirs = dirs.to_vec();
    let work = tokio::task::spawn_blocking(move || {
        let ext = if pathext.trim().is_empty() {
            spec::DEFAULT_PATHEXT.to_string()
        } else {
            pathext
        };
        let found = find_candidates(&dirs, platform, &ext);
        let resolved = found
            .iter()
            .map(|c| (c.clone(), resolve_command(c, &dirs, platform)))
            .collect();
        (found, resolved)
    })
    .await;
    work.unwrap_or_else(|e| {
        tracing::error!("Looking for Claude Code failed: {}", e);
        Default::default()
    })
}

fn with_arg(argv: &[OsString], args: &[&str]) -> Vec<OsString> {
    argv.iter()
        .cloned()
        .chain(args.iter().map(OsString::from))
        .collect()
}

/// The first copy at or above the floor, else the first older one that
/// answered, else the first failure.
async fn choose_copy(resolved: Resolved, p: &dyn Probe) -> Result<Answered, Box<EngineState>> {
    let mut older: Option<Answered> = None;
    let mut failure: Option<EngineState> = None;
    for (path, argv) in resolved {
        let argv = match argv {
            Ok(argv) => argv,
            Err(refused) => {
                failure.get_or_insert_with(|| EngineState::failure(true, &path, refused.sentence));
                continue;
            }
        };
        let out = p
            .run(
                &with_arg(&argv, &[spec::VERSION_ARG]),
                spec::VERSION_TIMEOUT,
            )
            .await;
        let (installed, reason, stop) = match read_version(&out, &path) {
            VersionCheck::Ok(version) => {
                let outdated = at_least(Some(&version), spec::MIN_VERSION) == Some(false);
                let answered = Answered {
                    path,
                    argv,
                    version,
                    outdated,
                };
                if !outdated {
                    return Ok(answered);
                }
                older.get_or_insert(answered);
                continue;
            }
            VersionCheck::NotFound(r) | VersionCheck::WrongProgram(r) => (false, r, false),
            VersionCheck::Timeout(r) => (true, r, true),
            VersionCheck::Permission(r) | VersionCheck::Failed(r) => (true, r, false),
        };
        failure.get_or_insert_with(|| EngineState::failure(installed, &path, reason));
        if stop {
            break;
        }
    }
    older.ok_or_else(|| Box::new(failure.unwrap_or_else(EngineState::not_installed)))
}

/// Asks the copy that answered whether it is signed in.
async fn check_sign_in(argv: &[OsString], p: &dyn Probe) -> SignIn {
    let out = p
        .run(&with_arg(argv, &spec::STATUS_ARGS), spec::STATUS_TIMEOUT)
        .await;
    if out.timed_out || out.error.is_some() || out.truncated {
        return unknown_sign_in(&out);
    }
    let answer = parse_auth_status(&out.stdout);
    if answer.signed_in.is_none() {
        return unknown_sign_in(&out);
    }
    answer
}

fn outdated_reason(version: &str) -> String {
    format!(
        "{} {version} is older than {}, the version HyperTrade needs. Update {} on the machine \
         running HyperTrade.",
        spec::TITLE,
        spec::MIN_VERSION,
        spec::TITLE
    )
}

/// Finds Claude Code on `dirs`, asks its version, and asks its sign-in.
/// Never fails for the program's own faults: each becomes a state with the
/// sentence a trader reads.
pub(crate) async fn probe_claude(
    dirs: &[PathBuf],
    platform: Platform,
    p: &dyn Probe,
) -> EngineState {
    let (found, resolved) = candidates_of(dirs, platform, p.pathext().unwrap_or_default()).await;
    if resolved.is_empty() {
        return EngineState::not_installed();
    }
    let chosen = match choose_copy(resolved, p).await {
        Ok(chosen) => chosen,
        Err(failure) => {
            return EngineState {
                candidates: found,
                ..*failure
            }
        }
    };
    let sign_in = check_sign_in(&chosen.argv, p).await;
    EngineState {
        installed: true,
        reason: chosen.outdated.then(|| outdated_reason(&chosen.version)),
        path: Some(chosen.path),
        candidates: found,
        version: Some(chosen.version),
        outdated: chosen.outdated,
        sign_in: Some(sign_in),
        checked_at: SystemTime::now(),
    }
}
