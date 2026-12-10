//! Tests of a chat turn answered by Claude Code: readiness and its
//! sentences, the conversation as text, the frames' wire order (pure, on
//! every OS), and the supervisor (`supervise`, `#[cfg(unix)]`): a fake
//! `claude` shell script that reads its own `mcp.json` and drives the real
//! bridge the way Claude Code does, so a Claude Code installed on the test
//! machine is never found or run.

#[cfg(unix)]
mod supervise;

use super::history::{stdin_text, transcript, HEADING};
use super::ready::{CHECKING, NOT_INSTALLED};
use crate::agent::contract::frames::{sse, Frame};
use crate::agent::engines::cli::stream::words::KEPT_OFF;
use crate::agent::engines::discover::Probe;
use crate::agent::engines::probe::{EnvMap, Platform, ProbeOutput};
use crate::agent::engines::search::SearchInputs;
use crate::agent::engines::{scratch_dir, Engines};
use genai::chat::{ChatMessage, MessageContent};
use serde_json::{json, Map};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const BOUND: Duration = Duration::from_secs(30);

/// Answers `--version` and `auth status` as a test says; nothing is run.
pub(crate) struct Scripted {
    version: &'static str,
    auth: &'static str,
}

impl Scripted {
    pub(crate) const SIGNED_IN: Scripted = Scripted {
        version: "2.1.300 (Claude Code)\n",
        auth: r#"{"loggedIn":true,"authMethod":"claude.ai"}"#,
    };
}

#[async_trait::async_trait]
impl Probe for Scripted {
    async fn run(&self, argv: &[OsString], _limit: Duration) -> ProbeOutput {
        let stdout = if argv.last().is_some_and(|a| a == "--version") {
            self.version
        } else {
            self.auth
        };
        ProbeOutput {
            code: Some(0),
            stdout: stdout.into(),
            ..ProbeOutput::default()
        }
    }
}

/// A script, executable, written and closed before it is run.
#[cfg(unix)]
pub(super) fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A search over one folder, with or without a `claude` in it, and nothing
/// else. On macOS and Linux its `PATH` also holds the system folders, so a
/// script may use `sed` and `curl`; no `claude` lives there.
pub(crate) fn world(root: &Path, with_claude: bool) -> SearchInputs {
    let bin = root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    if with_claude {
        #[cfg(unix)]
        script(&bin, "claude", "");
        #[cfg(not(unix))]
        fs::write(bin.join("claude.exe"), b"").unwrap();
    }
    let path =
        std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
    let env: EnvMap = [("PATH".to_string(), path.to_string_lossy().into_owned())]
        .into_iter()
        .collect();
    SearchInputs {
        env,
        home: PathBuf::new(),
        platform: Platform::current(),
        system_folders: Vec::new(),
    }
}

/// Polls `check` every 20 ms for up to `bound`.
pub(super) async fn eventually(bound: Duration, mut check: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < bound {
        if check() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    check()
}

/// Starts a check and waits until it has answered.
pub(crate) async fn settled(engines: &Engines, scratch: &Path) {
    engines.request_refresh(scratch, true);
    let done = eventually(BOUND, || {
        engines.ready(scratch).err().as_deref() != Some(CHECKING)
    })
    .await;
    assert!(done, "the check answered");
}

mod readiness {
    use super::*;

    /// Engines over a folder of their own (so one scenario's `claude` is
    /// never another's) and the scratch folder their checks use.
    fn scenario(with_claude: bool, probe: Scripted) -> (tempfile::TempDir, Engines, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let engines = Engines::for_tests(world(t.path(), with_claude), Arc::new(probe));
        let scratch = scratch_dir(t.path());
        (t, engines, scratch)
    }

    async fn refusal(with_claude: bool, probe: Scripted) -> String {
        let (_keep, e, scratch) = scenario(with_claude, probe);
        settled(&e, &scratch).await;
        e.ready(&scratch).err().unwrap_or_default()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn readiness_refuses_each_unready_state_with_its_sentence() {
        // No snapshot: a check starts and the trader is asked to try again.
        let (_keep, e, scratch) = scenario(true, Scripted::SIGNED_IN);
        assert_eq!(e.ready(&scratch).err().as_deref(), Some(CHECKING));
        assert!(
            eventually(BOUND, || e.ready(&scratch).is_ok()).await,
            "the check the first refusal started finishes, then Claude Code is ready"
        );

        assert_eq!(refusal(false, Scripted::SIGNED_IN).await, NOT_INSTALLED);

        let old = Scripted {
            version: "2.1.200 (Claude Code)\n",
            ..Scripted::SIGNED_IN
        };
        let sentence = refusal(true, old).await;
        assert!(
            sentence.contains("2.1.200 is older than 2.1.299") && sentence.contains("Update"),
            "{sentence}"
        );

        // Sign-in unknown: never read as signed in or out.
        let unreadable = Scripted {
            auth: "not json",
            ..Scripted::SIGNED_IN
        };
        assert_eq!(
            refusal(true, unreadable).await,
            "HyperTrade could not tell whether Claude Code is signed in. Press Re-check in \
             Agent settings, Engines."
        );

        // Signed out names the command to run.
        let signed_out = Scripted {
            auth: r#"{"loggedIn":false}"#,
            ..Scripted::SIGNED_IN
        };
        let sentence = refusal(true, signed_out).await;
        assert!(
            sentence.starts_with("Claude Code is not signed in. Run `")
                && sentence.contains("auth login")
                && sentence.ends_with("` in a terminal, then press Re-check."),
            "{sentence}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stale_check_is_not_trusted_and_starts_another() {
        let (_keep, e, scratch) = scenario(true, Scripted::SIGNED_IN);
        settled(&e, &scratch).await;
        assert!(e.ready(&scratch).is_ok(), "fresh");
        let Some(old) = Instant::now()
            .checked_sub(crate::agent::engines::spec::READY_TTL + Duration::from_secs(5))
        else {
            return; // a machine up for less than ten minutes cannot age a check
        };
        e.age_snapshot_for_tests(old);
        assert_eq!(e.ready(&scratch).err().as_deref(), Some(CHECKING));
        assert!(
            eventually(BOUND, || e.ready(&scratch).is_ok()).await,
            "the new check makes it ready again"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_kept_off_engine_stays_off_until_recheck_and_the_listing_says_why() {
        let (_keep, e, scratch) = scenario(true, Scripted::SIGNED_IN);
        settled(&e, &scratch).await;
        let row = e.listing(&scratch)["engines"][0].clone();
        assert_eq!(
            (row["enabled"].clone(), row["reason"].clone()),
            (json!(true), json!(null))
        );
        e.keep_off();
        assert_eq!(e.ready(&scratch).err().as_deref(), Some(KEPT_OFF));
        let row = e.listing(&scratch)["engines"][0].clone();
        assert_eq!(row["enabled"], json!(false));
        assert_eq!(row["reason"], json!(KEPT_OFF));
        // A check that is not Re-check does not lift it.
        e.request_refresh(&scratch, false);
        assert!(e.ready(&scratch).is_err());
        settled(&e, &scratch).await;
        assert!(e.ready(&scratch).is_ok(), "Re-check lifts it");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_two_turns_get_a_place_and_a_finished_one_frees_it() {
        let e = Engines::default();
        let (a, b) = (e.admit_turn(), e.admit_turn());
        assert!(a.is_some() && b.is_some());
        assert!(e.admit_turn().is_none(), "a third is refused");
        drop(a);
        assert!(e.admit_turn().is_some(), "a place came free");
    }
}

mod words {
    use super::*;

    fn said(role_user: bool, text: &str) -> ChatMessage {
        if role_user {
            ChatMessage::user(text)
        } else {
            ChatMessage::assistant(text)
        }
    }

    #[test]
    fn the_transcript_holds_words_only_oldest_first() {
        let tool_turn = ChatMessage::tool(MessageContent::from_text("a tool result"));
        let history = [
            said(true, "What is INFY?"),
            said(false, "It trades at 1500."),
            tool_turn,
            said(true, "   "),
            said(true, "And SBIN?"),
        ];
        assert_eq!(
            transcript(&history, 1000),
            "Trader: What is INFY?\n\nAssistant: It trades at 1500.\n\nTrader: And SBIN?"
        );
        assert_eq!(transcript(&[], 1000), "");
    }

    #[test]
    fn the_transcript_keeps_the_newest_within_its_bound() {
        let history = [
            said(true, "first question"),
            said(false, "first answer"),
            said(true, "second question"),
        ];
        let kept = transcript(
            &history,
            "Assistant: first answer".len() + "Trader: second question".len(),
        );
        assert_eq!(kept, "Assistant: first answer\n\nTrader: second question");
        let kept = transcript(&history, "Trader: second question".len());
        assert_eq!(kept, "Trader: second question", "the oldest give way");
        let kept = transcript(&history, 8);
        assert_eq!(
            kept, "question",
            "one message longer than the room keeps its end"
        );
    }

    #[test]
    fn the_message_follows_the_earlier_conversation_under_its_heading() {
        let history = [said(true, "hi"), said(false, "hello")];
        let text = stdin_text(&history, "what now?");
        assert!(text.starts_with(HEADING), "{text}");
        assert!(text.contains("Trader: hi\n\nAssistant: hello"));
        assert!(text.ends_with("what now?"));
        assert_eq!(
            stdin_text(&[], "what now?"),
            "what now?",
            "no heading without history"
        );
    }
}

mod frames {
    use super::*;

    /// The web's `EngineRequest` and `EngineRequestResolved`, field for field
    /// (`services/agent/frames.py`), because the page reads them by name.
    #[test]
    fn engine_request_frames_serialise_in_the_webs_field_order() {
        let mut args = Map::new();
        args.insert("symbol".into(), json!("INFY"));
        let request = Frame::EngineRequest {
            run_id: "r1".into(),
            request_id: "rq_1".into(),
            kind: "order".into(),
            tool: "place_order".into(),
            server: None,
            args,
            summary: String::new(),
            missing: vec!["quantity".into()],
            expires_at: 1790000000.5,
            paper: true,
            answered_by: None,
        };
        assert_eq!(
            sse(&request),
            "data: {\"type\":\"engine_request\",\"run_id\":\"r1\",\"request_id\":\"rq_1\",\
             \"kind\":\"order\",\"tool\":\"place_order\",\"server\":null,\"args\":{\"symbol\":\"INFY\"},\
             \"summary\":\"\",\"missing\":[\"quantity\"],\"expires_at\":1790000000.5,\
             \"paper\":true,\"answered_by\":null}\n\n"
        );
        let resolved = Frame::EngineRequestResolved {
            run_id: "r1".into(),
            request_id: "rq_1".into(),
            decision: "deny".into(),
            source: "turn_end".into(),
        };
        assert_eq!(
            sse(&resolved),
            "data: {\"type\":\"engine_request_resolved\",\"run_id\":\"r1\",\"request_id\":\"rq_1\",\
             \"decision\":\"deny\",\"source\":\"turn_end\"}\n\n"
        );
    }
}
