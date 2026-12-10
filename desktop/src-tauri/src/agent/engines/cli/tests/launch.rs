//! The arguments, environment and `conf` files one turn starts with.

use super::{env, mount};
use crate::agent::engines::cli::folder::RunFolder;
use crate::agent::engines::cli::launch::{mcp_json, prepare, settings_json, Launch, LaunchSpec};
use crate::agent::engines::probe::{EnvMap, Platform};
use crate::agent::engines::spec;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

const PROMPT: &str = "You are HyperTrade's assistant.\nUse only its tools.";

struct Prepared {
    launch: Launch,
    folder: RunFolder,
    dir: tempfile::TempDir,
}

fn source_env(home: &Path) -> EnvMap {
    let mut e = env(&[
        ("PATH", "/usr/bin:/bin"),
        ("LANG", "en_IN.UTF-8"),
        ("ANTHROPIC_API_KEY", "sk-ant-not-a-real-key"),
        ("CLAUDE_CODE_OAUTH_TOKEN", "not-a-real-token"),
        ("CLAUDECODE", "1"),
        ("AWS_SECRET_ACCESS_KEY", "not-a-real-secret"),
        ("OPENALGO_API_KEY", "not-a-real-key"),
        ("HTTPS_PROXY", "http://proxy.local:3128"),
        ("RANDOM_VAR", "x"),
    ]);
    e.insert("HOME".into(), home.to_string_lossy().into_owned());
    e
}

fn prepared(bare: &[&str], effort: Option<&str>, extra: &[(&str, &str)]) -> Prepared {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let folder = RunFolder::create(dir.path(), "run_launch").unwrap();
    let mut source = source_env(&home);
    for (k, v) in extra {
        source.insert((*k).into(), (*v).into());
    }
    let argv0 = vec![OsString::from("/opt/claude/bin/claude")];
    let search_path = OsString::from("/opt/claude/bin:/usr/bin");
    let m = mount(bare);
    let s = LaunchSpec {
        argv0: &argv0,
        search_path: &search_path,
        source_env: &source,
        mount: &m,
        system_prompt: PROMPT,
        effort,
        platform: Platform::Posix,
    };
    let launch = prepare(&s, &folder).unwrap();
    Prepared {
        launch,
        folder,
        dir,
    }
}

fn args(p: &Prepared) -> Vec<String> {
    p.launch
        .argv
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

fn count(args: &[String], word: &str) -> usize {
    args.iter().filter(|a| *a == word).count()
}

fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).map(String::as_str)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn argv_has_every_lever_once() {
    let p = prepared(&["get_quote", "place_order"], None, &[]);
    let a = args(&p);
    assert_eq!(a[0], "/opt/claude/bin/claude", "the program comes first");
    for flag in [
        "-p",
        "--output-format",
        "--verbose",
        "--include-partial-messages",
        "--permission-mode",
        "--tools",
        "--disable-slash-commands",
        "--include-hook-events",
        "--strict-mcp-config",
        "--mcp-config",
        "--allowedTools",
        "--settings",
        "--append-system-prompt-file",
    ] {
        assert_eq!(count(&a, flag), 1, "{flag} once in {a:?}");
    }
    assert_eq!(after(&a, "--output-format"), Some("stream-json"));
    assert_eq!(after(&a, "--permission-mode"), Some("default"));
    assert_eq!(
        after(&a, "--tools"),
        Some(""),
        "no built-in tool: --tools is followed by an empty argument"
    );
    assert_eq!(
        after(&a, "--allowedTools"),
        Some("mcp__hypertrade__get_quote,mcp__hypertrade__place_order"),
        "exactly the mount's tools"
    );
    let conf = p.folder.conf();
    assert_eq!(
        after(&a, "--mcp-config").map(PathBuf::from),
        Some(conf.join("mcp.json"))
    );
    assert_eq!(
        after(&a, "--settings").map(PathBuf::from),
        Some(conf.join("settings.json"))
    );
    assert_eq!(
        after(&a, "--append-system-prompt-file").map(PathBuf::from),
        Some(conf.join("system.md"))
    );
    for absent in [
        "--model",
        "--resume",
        "--continue",
        "--session-id",
        "--dangerously-skip-permissions",
        "--add-dir",
        "--effort",
        "--input-format",
        "--system-prompt",
        "--append-system-prompt",
    ] {
        assert_eq!(count(&a, absent), 0, "{absent} in {a:?}");
    }
    let token = mount(&[]).token.expose().to_string();
    assert!(
        a.iter().all(|w| !w.contains(&token)),
        "the bridge token never goes on the command line"
    );
    assert!(
        a.iter().all(|w| !w.contains("Use only its tools")),
        "the prompt goes through its file, not argv"
    );
}

#[test]
fn effort_is_sent_only_for_a_level_the_cli_takes() {
    for (asked, sent) in [
        (Some("low"), Some("low")),
        (Some("medium"), Some("medium")),
        (Some("high"), Some("high")),
        (Some("off"), None),
        (Some("max"), None),
        (Some("HIGH --model opus"), None),
        (Some(""), None),
        (None, None),
    ] {
        let p = prepared(&["get_quote"], asked, &[]);
        let a = args(&p);
        assert_eq!(after(&a, "--effort"), sent, "{asked:?}");
        assert!(count(&a, "--effort") <= 1);
    }
}

#[test]
fn a_turn_with_no_tools_allows_none() {
    let p = prepared(&[], None, &[]);
    let a = args(&p);
    assert_eq!(count(&a, "--allowedTools"), 0, "{a:?}");
    assert_eq!(after(&a, "--tools"), Some(""));
}

#[test]
fn env_is_the_allowlist_plus_turn_switches() {
    let p = prepared(&["get_quote"], None, &[]);
    let e = &p.launch.env;
    for name in spec::KEEP_OUT_ENV {
        assert!(!e.contains_key(name), "{name} reached the child");
    }
    for name in ["OPENALGO_API_KEY", "RANDOM_VAR"] {
        assert!(!e.contains_key(name), "{name} is not on the allowlist");
    }
    for (name, value) in [
        ("CLAUDE_CODE_DISABLE_FILE_MENTIONS", "1"),
        ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
        ("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1"),
        ("CLAUDE_CODE_DISABLE_CRON", "1"),
        ("MCP_TOOL_TIMEOUT", "540000"),
        ("ENABLE_TOOL_SEARCH", "false"),
        ("DISABLE_AUTOUPDATER", "1"),
        ("LANG", "en_IN.UTF-8"),
        ("HTTPS_PROXY", "http://proxy.local:3128"),
        ("PATH", "/opt/claude/bin:/usr/bin"),
    ] {
        assert_eq!(e.get(name).map(String::as_str), Some(value), "{name}");
    }
    let tmp = p.folder.tmp().to_string_lossy().into_owned();
    for name in ["TMPDIR", "TEMP", "TMP"] {
        assert_eq!(e.get(name), Some(&tmp), "{name} is the run's own tmp");
    }
    assert_eq!(spec::TURN_ENV.len(), 6);
    let token = mount(&[]).token.expose().to_string();
    assert!(
        e.values().all(|v| !v.contains(&token)),
        "the bridge token never goes in the environment"
    );
}

#[test]
fn a_turn_switch_wins_over_a_value_the_trader_set() {
    let p = prepared(
        &["get_quote"],
        None,
        &[
            ("ENABLE_TOOL_SEARCH", "true"),
            ("CLAUDE_CODE_DISABLE_FILE_MENTIONS", "0"),
        ],
    );
    let e = &p.launch.env;
    assert_eq!(
        e.get("ENABLE_TOOL_SEARCH").map(String::as_str),
        Some("false")
    );
    assert_eq!(
        e.get("CLAUDE_CODE_DISABLE_FILE_MENTIONS")
            .map(String::as_str),
        Some("1")
    );
}

#[test]
fn the_child_starts_in_the_empty_work_folder() {
    let p = prepared(&["get_quote"], None, &[]);
    assert_eq!(p.launch.cwd, p.folder.work());
    assert_eq!(fs::read_dir(&p.launch.cwd).unwrap().count(), 0);
    assert_eq!(
        fs::read_to_string(p.folder.conf().join("system.md")).unwrap(),
        PROMPT,
        "the system prompt is written as given"
    );
}

#[test]
fn settings_turn_hooks_off_and_excludes_personal_claude_md() {
    let p = prepared(&["get_quote"], None, &[]);
    let home = p.dir.path().join("home");
    let settings = read_json(&p.folder.conf().join("settings.json"));
    assert_eq!(settings["disableAllHooks"], json!(true));
    assert_eq!(settings["disableSkillShellExecution"], json!(true));
    let personal = home.join(".claude");
    assert_eq!(
        settings["claudeMdExcludes"],
        json!([
            personal.join("CLAUDE.md").to_string_lossy(),
            personal.join("rules").join("**").to_string_lossy(),
        ])
    );
    assert!(
        settings.get("env").is_none(),
        "no web egress settings on the desktop"
    );

    let config = p.dir.path().join("cfg");
    let with_dir = settings_json(
        &env(&[
            ("HOME", &home.to_string_lossy()),
            (spec::HOME_ENV, &config.to_string_lossy()),
        ]),
        Platform::Posix,
    );
    assert_eq!(
        with_dir["claudeMdExcludes"],
        json!([
            personal.join("CLAUDE.md").to_string_lossy(),
            personal.join("rules").join("**").to_string_lossy(),
            config.join("CLAUDE.md").to_string_lossy(),
            config.join("rules").join("**").to_string_lossy(),
        ]),
        "the CLI's own settings folder is left out too"
    );

    // CLAUDE_CONFIG_DIR pointing at ~/.claude adds nothing twice.
    let same = settings_json(
        &env(&[
            ("HOME", &home.to_string_lossy()),
            (spec::HOME_ENV, &personal.to_string_lossy()),
        ]),
        Platform::Posix,
    );
    assert_eq!(same["claudeMdExcludes"].as_array().map(Vec::len), Some(2));

    // No home at all still turns hooks off.
    let bare = settings_json(&EnvMap::new(), Platform::Posix);
    assert_eq!(bare["disableAllHooks"], json!(true));
    assert_eq!(bare["claudeMdExcludes"], json!([]));
}

#[test]
fn windows_settings_read_userprofile_whatever_its_case() {
    let settings = settings_json(
        &env(&[("userprofile", r"C:\Users\trader")]),
        Platform::Windows,
    );
    let excludes = settings["claudeMdExcludes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(excludes.len(), 2, "{settings}");
    assert!(
        excludes[0]
            .as_str()
            .is_some_and(|p| p.starts_with(r"C:\Users\trader") && p.ends_with("CLAUDE.md")),
        "{settings}"
    );
}

#[test]
fn mcp_json_holds_only_the_bridge_and_is_0600() {
    let p = prepared(&["get_quote"], None, &[]);
    let path = p.folder.conf().join("mcp.json");
    let written = read_json(&path);
    let token = mount(&[]).token.expose().to_string();
    assert_eq!(
        written,
        json!({
            "mcpServers": {
                "hypertrade": {
                    "type": "http",
                    "url": "http://127.0.0.1:47123/mcp",
                    "headers": {"Authorization": format!("Bearer {token}")},
                    "alwaysLoad": true,
                }
            }
        })
    );
    assert_eq!(written, mcp_json(&mount(&["get_quote"])));
    #[cfg(unix)]
    {
        for name in ["mcp.json", "settings.json", "system.md"] {
            assert_eq!(super::mode_of(&p.folder.conf().join(name)), 0o600, "{name}");
        }
        assert_eq!(super::mode_of(&p.folder.conf()), 0o700);
    }
}

#[test]
fn preparing_twice_in_one_folder_refuses_rather_than_overwrite() {
    let p = prepared(&["get_quote"], None, &[]);
    let source = source_env(&p.dir.path().join("home"));
    let argv0 = vec![OsString::from("claude")];
    let search_path = OsString::from("/usr/bin");
    let m = mount(&["get_quote"]);
    let again = LaunchSpec {
        argv0: &argv0,
        search_path: &search_path,
        source_env: &source,
        mount: &m,
        system_prompt: "other",
        effort: None,
        platform: Platform::Posix,
    };
    assert!(
        prepare(&again, &p.folder).is_err(),
        "a file already at a conf name (a planted one) is never written through"
    );
}

#[cfg(unix)]
#[test]
fn a_link_planted_at_a_conf_name_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let folder = RunFolder::create(dir.path(), "run_link").unwrap();
    let outside = dir.path().join("outside.json");
    std::os::unix::fs::symlink(&outside, folder.conf().join("mcp.json")).unwrap();
    let source = source_env(dir.path());
    let argv0 = vec![OsString::from("claude")];
    let search_path = OsString::from("/usr/bin");
    let m = mount(&["get_quote"]);
    let s = LaunchSpec {
        argv0: &argv0,
        search_path: &search_path,
        source_env: &source,
        mount: &m,
        system_prompt: PROMPT,
        effort: None,
        platform: Platform::Posix,
    };
    assert!(prepare(&s, &folder).is_err());
    assert!(
        !outside.exists(),
        "the token never landed outside the folder"
    );
}
