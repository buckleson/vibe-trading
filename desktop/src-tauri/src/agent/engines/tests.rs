//! Claude Code detection: the parsers, the search path, the Windows shims,
//! choosing a copy, the child environment, the bounded child runner, the
//! listing the web's Engines panel reads, and the cache.
//!
//! Pure tests run on every OS (the Windows rules take a platform parameter).
//! Tests that start a real process are `#[cfg(unix)]` and use `#!/bin/sh`
//! fakes in a temporary folder, so a Claude Code installed on the test
//! machine is never found or run.

use super::probe::{EnvMap, Platform, ProbeOutput};
use std::fs;
use std::path::{Path, PathBuf};

fn env(pairs: &[(&str, &str)]) -> EnvMap {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn answered(code: i32, stdout: &str, stderr: &str) -> ProbeOutput {
    ProbeOutput {
        code: Some(code),
        stdout: stdout.into(),
        stderr: stderr.into(),
        ..ProbeOutput::default()
    }
}

fn touch(path: &Path) -> PathBuf {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, b"").unwrap();
    path.to_path_buf()
}

/// A `#!/bin/sh` script, executable, written and closed before it is run.
#[cfg(unix)]
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Whether a process has ended (a zombie counts: nothing of it runs).
#[cfg(unix)]
fn gone(pid: i32) -> bool {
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

/// Polls `check` every 20 ms for up to `bound`.
async fn eventually(bound: std::time::Duration, mut check: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < bound {
        if check() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    check()
}

/// A pid a script wrote, once the file holds a complete line.
#[cfg(unix)]
fn read_pid(path: &Path) -> Option<i32> {
    let text = fs::read_to_string(path).ok()?;
    if !text.ends_with('\n') {
        return None;
    }
    text.trim().parse().ok()
}

mod parsers {
    use super::super::probe::StartError;
    use super::super::read::{at_least, read_version, version_from, VersionCheck};
    use super::*;

    #[test]
    fn claude_version_lines_are_read() {
        assert_eq!(
            version_from("2.1.284 (Claude Code)\n").as_deref(),
            Some("2.1.284")
        );
        assert_eq!(
            version_from("2.1.300-beta.1 (Claude Code)").as_deref(),
            Some("2.1.300-beta.1")
        );
        assert_eq!(
            version_from("2.1.299 (Claude Code)").as_deref(),
            Some("2.1.299"),
            "the floor itself"
        );
        assert_eq!(
            version_from("  2.1.300+build.7 (Claude Code)  \r\n").as_deref(),
            Some("2.1.300+build.7"),
            "surrounding spaces and a CRLF line end"
        );
        assert_eq!(
            version_from("Welcome back\n2.1.301 (Claude Code)\n").as_deref(),
            Some("2.1.301"),
            "the version line may follow other lines"
        );
    }

    #[test]
    fn another_programs_version_line_is_refused() {
        for text in [
            "curl 8.7.1 (x86_64-apple-darwin23.0) libcurl/8.7.1",
            "my-codex-cli 0.165.0",
            "2.1.284 (Claude Code) extra",
            "v22.11.0",
            "2.1.284",
            "2.1.284 (claude code)",
            "Claude Code 2.1.284",
            "",
        ] {
            assert_eq!(version_from(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_version_with_no_patch_is_not_a_version() {
        assert_eq!(version_from("2.1 (Claude Code)"), None);
        assert_eq!(at_least(Some("2.1"), "2.1.299"), None);
        assert_eq!(at_least(Some("3"), "2.1.299"), None);
    }

    #[test]
    fn the_floor_is_the_version_that_turns_file_mentions_off() {
        let floor = "2.1.299";
        assert_eq!(at_least(Some("2.1.298"), floor), Some(false));
        assert_eq!(at_least(Some("2.1.299"), floor), Some(true));
        assert_eq!(at_least(Some("2.1.300"), floor), Some(true));
        assert_eq!(at_least(Some("2.2.0"), floor), Some(true));
        assert_eq!(at_least(Some("3.0.0"), floor), Some(true));
        assert_eq!(at_least(Some("1.99.999"), floor), Some(false));
        // Integers, never text: "2.1.1000" sorts before "2.1.299" as text.
        assert_eq!(at_least(Some("2.1.1000"), floor), Some(true));
        assert_eq!(at_least(Some("2.10.0"), floor), Some(true));
        // A pre-release suffix does not lower a version, as on the web.
        assert_eq!(at_least(Some("2.1.299-beta.1"), floor), Some(true));
        assert_eq!(at_least(Some("2.1.298-rc.9"), floor), Some(false));
        for junk in ["junk", "", "2.x.1", "v.."] {
            assert_eq!(at_least(Some(junk), floor), None, "{junk:?}");
        }
        assert_eq!(at_least(None, floor), None);
        assert_eq!(at_least(Some("2.1.300"), "junk"), None);
    }

    #[test]
    fn version_falls_back_to_the_first_stderr_line() {
        let path = Path::new("/home/t/.local/bin/claude");
        let out = answered(0, "", "2.1.300 (Claude Code)\nsome warning\n");
        assert_eq!(read_version(&out, path), VersionCheck::Ok("2.1.300".into()));
        let out = answered(0, "  \n\t", "2.1.300 (Claude Code)\n");
        assert_eq!(
            read_version(&out, path),
            VersionCheck::Ok("2.1.300".into()),
            "stdout of only whitespace is empty"
        );
        let out = answered(0, "", "warning first\n2.1.300 (Claude Code)\n");
        assert!(
            matches!(read_version(&out, path), VersionCheck::WrongProgram(_)),
            "only the first stderr line stands in"
        );
        let out = answered(0, "2.1.300 (Claude Code)", "9.9.9 (Claude Code)");
        assert_eq!(
            read_version(&out, path),
            VersionCheck::Ok("2.1.300".into()),
            "stdout wins when it has text"
        );
    }

    #[test]
    fn a_nonzero_exit_is_not_a_version() {
        let path = Path::new("/usr/local/bin/claude");
        for code in [1, 2, 127, -1] {
            let out = answered(code, "2.1.300 (Claude Code)", "");
            assert!(
                matches!(read_version(&out, path), VersionCheck::Failed(_)),
                "exit {code}"
            );
        }
        let killed = ProbeOutput {
            code: None,
            stdout: "2.1.300 (Claude Code)".into(),
            ..ProbeOutput::default()
        };
        assert!(
            matches!(read_version(&killed, path), VersionCheck::Failed(_)),
            "killed by a signal: no exit code"
        );
    }

    #[test]
    fn truncated_output_is_not_a_version() {
        let out = ProbeOutput {
            truncated: true,
            ..answered(0, "2.1.300 (Claude Code)", "")
        };
        assert!(matches!(
            read_version(&out, Path::new("/x/claude")),
            VersionCheck::Failed(_)
        ));
    }

    #[test]
    fn another_program_is_a_wrong_program_naming_the_path() {
        let out = answered(0, "v22.11.0\n", "");
        match read_version(&out, Path::new("/opt/node/bin/claude")) {
            VersionCheck::WrongProgram(s) => {
                assert!(s.contains("/opt/node/bin/claude"), "{s}");
                assert!(s.contains("is not Claude Code"), "{s}");
            }
            other => panic!("{other:?}"),
        }
        assert!(
            matches!(
                read_version(&answered(0, "", ""), Path::new("/x/claude")),
                VersionCheck::Failed(_)
            ),
            "a clean exit that said nothing is not another program"
        );
    }

    #[test]
    fn start_errors_and_timeouts_have_their_sentences() {
        let path = Path::new("/x/claude");
        let failed = |e| ProbeOutput {
            error: Some(e),
            ..ProbeOutput::default()
        };
        match read_version(&failed(StartError::NotFound), path) {
            VersionCheck::NotFound(s) => assert_eq!(s, "Claude Code was not found at /x/claude."),
            other => panic!("{other:?}"),
        }
        match read_version(&failed(StartError::Permission), path) {
            VersionCheck::Permission(s) => {
                assert!(
                    s.starts_with(
                        "HyperTrade found Claude Code at /x/claude but is not allowed to run it."
                    ),
                    "{s}"
                )
            }
            other => panic!("{other:?}"),
        }
        match read_version(&failed(StartError::Failed), path) {
            VersionCheck::Failed(s) => {
                assert!(
                    s.starts_with("HyperTrade could not start Claude Code at /x/claude."),
                    "{s}"
                )
            }
            other => panic!("{other:?}"),
        }
        let slow = ProbeOutput {
            timed_out: true,
            ..ProbeOutput::default()
        };
        match read_version(&slow, path) {
            VersionCheck::Timeout(s) => assert!(
                s.starts_with("Claude Code took longer than 8 seconds to report its version."),
                "{s}"
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_sentence_names_a_status_code_or_a_protocol_term() {
        let path = Path::new("/x/claude");
        let outs = [
            answered(1, "", ""),
            answered(0, "v1.0.0", ""),
            ProbeOutput {
                timed_out: true,
                ..ProbeOutput::default()
            },
        ];
        for out in outs {
            let text = format!("{:?}", read_version(&out, path));
            for word in ["exit code", "stderr", "stdout", "errno", "SIGKILL"] {
                assert!(!text.contains(word), "{text}");
            }
        }
    }
}

mod sign_in {
    use super::super::read::{bounded_text, parse_auth_status, unknown_sign_in, Method};
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_signed_in_and_out() {
        let s = parse_auth_status(
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"trader@example.com","orgName":"Acme Capital","subscriptionType":"max"}"#,
        );
        assert_eq!(s.signed_in, Some(true));
        assert_eq!(s.method, Some(Method::Subscription));
        assert_eq!(s.email.as_deref(), Some("trader@example.com"));
        assert_eq!(s.organization.as_deref(), Some("Acme Capital"));
        // The CLI exits 1 when signed out; the parser never sees the exit code.
        let s = parse_auth_status(r#"{"loggedIn":false,"email":"trader@example.com"}"#);
        assert_eq!(s.signed_in, Some(false));
        assert_eq!(s.method, None, "no method unless signed in");
        assert_eq!(s.email, None, "no account unless signed in");
    }

    #[test]
    fn account_fields_are_bounded() {
        let s = parse_auth_status(
            r#"{"loggedIn":true,"authMethod":"api_key","email":"a@b.co","orgName":"Ac\u200bme"}"#,
        );
        assert_eq!(s.method, Some(Method::ApiKey));
        assert_eq!(s.organization, None, "a zero-width character drops it");
        assert_eq!(s.email.as_deref(), Some("a@b.co"));
        let s = parse_auth_status(r#"{"loggedIn":true}"#);
        assert_eq!(
            s.method,
            Some(Method::Subscription),
            "anything but api_key is a subscription"
        );
        let s = parse_auth_status(r#"{"loggedIn":true,"authMethod":"API_KEY"}"#);
        assert_eq!(s.method, Some(Method::Subscription), "exact match only");
    }

    #[test]
    fn an_email_with_a_direction_override_is_dropped() {
        for email in [
            "trader\u{202e}moc.elpmaxe@x.io",
            "trader@exa\u{2066}mple.com",
            "\u{feff}trader@example.com",
            "trader@example.com\u{7}",
        ] {
            let body = json!({"loggedIn": true, "email": email}).to_string();
            let s = parse_auth_status(&body);
            assert_eq!(s.signed_in, Some(true));
            assert_eq!(s.email, None, "{email:?}");
        }
    }

    #[test]
    fn an_oversized_email_or_organisation_is_dropped() {
        let local = "a".repeat(254 - "@b.co".len());
        let at_limit = format!("{local}@b.co");
        assert_eq!(at_limit.chars().count(), 254);
        let over = format!("a{at_limit}");
        let s = parse_auth_status(&json!({"loggedIn": true, "email": at_limit}).to_string());
        assert_eq!(s.email.as_deref(), Some(at_limit.as_str()));
        let s = parse_auth_status(&json!({"loggedIn": true, "email": over}).to_string());
        assert_eq!(s.email, None);
        let s =
            parse_auth_status(&json!({"loggedIn": true, "email": "x".repeat(100_000)}).to_string());
        assert_eq!(s.email, None);
        let org = "o".repeat(160);
        let s = parse_auth_status(&json!({"loggedIn": true, "orgName": org}).to_string());
        assert_eq!(s.organization.as_deref(), Some(org.as_str()));
        let s =
            parse_auth_status(&json!({"loggedIn": true, "orgName": "o".repeat(161)}).to_string());
        assert_eq!(s.organization, None);
    }

    #[test]
    fn a_limit_counts_characters_not_bytes() {
        // 160 two-byte characters are 320 bytes and still within the limit,
        // as Python's len() counts them on the web.
        let org = "\u{e9}".repeat(160);
        let s = parse_auth_status(&json!({"loggedIn": true, "orgName": org}).to_string());
        assert_eq!(s.organization.as_deref(), Some(org.as_str()));
    }

    #[test]
    fn an_email_must_look_like_one() {
        for email in ["not-an-email", "a b@c.de", "@b.co", "a@b", "a@@b.co", ""] {
            let s = parse_auth_status(&json!({"loggedIn": true, "email": email}).to_string());
            assert_eq!(s.email, None, "{email:?}");
            assert_eq!(s.signed_in, Some(true), "a bad email never unsigns");
        }
        let s = parse_auth_status(r#"{"loggedIn":true,"email":"  t@example.com  "}"#);
        assert_eq!(s.email.as_deref(), Some("t@example.com"), "trimmed");
        let s = parse_auth_status(r#"{"loggedIn":true,"email":42,"orgName":["x"]}"#);
        assert_eq!((s.email, s.organization), (None, None));
    }

    #[test]
    fn malformed_status_is_unknown() {
        for text in [
            "not json",
            "",
            "[]",
            r#"{"loggedIn":"yes"}"#,
            r#"{"authMethod":"claude.ai"}"#,
            r#"{"loggedIn":true"#,
            r#"{"loggedIn":1}"#,
            r#"{"loggedIn":0}"#,
            "true",
            "null",
            r#"[{"loggedIn":true}]"#,
            r#"{"LoggedIn":true}"#,
        ] {
            let s = parse_auth_status(text);
            assert_eq!(s.signed_in, None, "{text:?}");
            assert_eq!(s.method, None, "{text:?}");
        }
    }

    #[test]
    fn status_json_with_logged_in_null_is_unknown_never_signed_out() {
        let s = parse_auth_status(r#"{"loggedIn":null,"email":"t@example.com"}"#);
        assert_eq!(s.signed_in, None);
        assert_ne!(s.signed_in, Some(false));
        assert_eq!(s.email, None);
    }

    #[test]
    fn status_with_noise_around_the_json_is_unknown() {
        let s = parse_auth_status("Update available\n{\"loggedIn\":true}");
        assert_eq!(s.signed_in, None);
    }

    #[test]
    fn bounded_text_reads_only_short_clean_strings() {
        assert_eq!(bounded_text(&json!(" x "), 5).as_deref(), Some("x"));
        assert_eq!(bounded_text(&json!("abcde"), 5).as_deref(), Some("abcde"));
        assert_eq!(bounded_text(&json!("abcdef"), 5), None);
        for v in [
            json!(5),
            json!(null),
            json!(true),
            json!([]),
            json!({}),
            json!(""),
            json!("   "),
        ] {
            assert_eq!(bounded_text(&v, 5), None, "{v}");
        }
        for hidden in [
            "a\u{0}b",
            "a\u{1f}b",
            "a\u{7f}b",
            "a\u{200f}b",
            "a\u{2069}b",
            "a\u{feff}b",
            "a\nb",
        ] {
            assert_eq!(bounded_text(&json!(hidden), 50), None, "{hidden:?}");
        }
    }

    #[test]
    fn an_unknown_sign_in_says_why_and_is_never_signed_out() {
        let slow = unknown_sign_in(&ProbeOutput {
            timed_out: true,
            ..ProbeOutput::default()
        });
        assert_eq!(slow.signed_in, None);
        assert!(slow.detail.as_deref().is_some_and(
            |d| d.starts_with("Claude Code took longer than 8 seconds to report its sign-in.")
        ));
        let failed = unknown_sign_in(&ProbeOutput {
            error: Some(super::super::probe::StartError::Failed),
            ..ProbeOutput::default()
        });
        assert_eq!(
            failed.detail.as_deref(),
            Some("HyperTrade could not ask Claude Code about its sign-in. Check again.")
        );
        let unread = unknown_sign_in(&answered(0, "garbage", ""));
        assert!(unread
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("HyperTrade could not read")));
        assert_eq!(unread.signed_in, None);
    }
}

mod search_path {
    use super::super::search::{
        build_search_path, find_candidates, known_folders, parse_login_shell_marker, SearchInputs,
    };
    use super::*;

    fn inputs(pairs: &[(&str, &str)], home: &Path, platform: Platform) -> SearchInputs {
        SearchInputs {
            env: env(pairs),
            home: home.to_path_buf(),
            platform,
            system_folders: Vec::new(),
        }
    }

    #[test]
    fn search_path_is_path_then_login_shell_then_known_folders() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let local = home.join(".local").join("bin");
        fs::create_dir_all(&local).unwrap();
        let a = t.path().join("a");
        let b = t.path().join("b");
        let c = t.path().join("c");
        let sep = Platform::current().path_separator();
        let path = format!(
            "{}{sep}relative/bin{sep}{}{sep}{sep}{}{sep}./also-relative",
            a.display(),
            b.display(),
            a.display()
        );
        let i = inputs(&[("PATH", &path)], &home, Platform::current());
        let login = vec![b.clone(), c.clone(), local.clone()];
        let got = build_search_path(&i, &login);
        assert_eq!(
            got,
            vec![a, b, c, local],
            "relative entries and duplicates dropped, first place kept"
        );
    }

    #[test]
    fn known_folders_are_added_only_when_they_exist() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        fs::create_dir_all(home.join(".local/bin")).unwrap();
        let i = inputs(&[], home, Platform::current());
        let got = build_search_path(&i, &[]);
        let expected: Vec<PathBuf> = known_folders(&i)
            .into_iter()
            .filter(|f| f.is_dir())
            .collect();
        assert_eq!(got, expected);
        assert!(!got.is_empty());
    }

    #[test]
    fn an_empty_or_missing_path_leaves_the_login_shell_and_known_folders() {
        let t = tempfile::tempdir().unwrap();
        let login = t.path().join("login");
        for pairs in [vec![("PATH", "")], vec![]] {
            let i = inputs(&pairs, t.path(), Platform::current());
            assert_eq!(
                build_search_path(&i, std::slice::from_ref(&login)),
                vec![login.clone()]
            );
        }
        let sep = Platform::current().path_separator().to_string();
        let only_separators = sep.repeat(3);
        let i = inputs(&[("PATH", &only_separators)], t.path(), Platform::current());
        assert_eq!(build_search_path(&i, &[]), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_path_entry_with_a_trailing_separator_is_the_same_folder() {
        // The web compares normpath'd entries: `/a/` and `/a` are one folder.
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        let with_slash = format!("{}{}", a.display(), std::path::MAIN_SEPARATOR);
        let i = inputs(
            &[(
                "PATH",
                &format!(
                    "{}{}{}",
                    a.display(),
                    Platform::current().path_separator(),
                    with_slash
                ),
            )],
            t.path(),
            Platform::current(),
        );
        assert_eq!(build_search_path(&i, &[]).len(), 1);
    }

    #[test]
    fn quoted_path_entries_are_read() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("with space");
        let i = inputs(
            &[("PATH", &format!("\"{}\"", a.display()))],
            t.path(),
            Platform::current(),
        );
        assert_eq!(build_search_path(&i, &[]), vec![a]);
    }

    #[test]
    fn windows_path_entries_compare_without_case_or_slash_direction() {
        let i = inputs(
            &[(
                "Path",
                r"C:\Tools;c:\tools;C:/Tools;relative;\\server\share\bin;D:no-slash",
            )],
            Path::new(""),
            Platform::Windows,
        );
        let got = build_search_path(&i, &[]);
        assert_eq!(
            got,
            vec![
                PathBuf::from(r"C:\Tools"),
                PathBuf::from(r"\\server\share\bin")
            ]
        );
    }

    #[test]
    fn known_folders_cover_local_bin_npm_global_and_nvm_newest_first() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        let nvm = home.join(".nvm/versions/node");
        for v in ["v9.0.0", "v22.11.0", "v18.20.4", "v22.2.0", "not-a-version"] {
            fs::create_dir_all(nvm.join(v).join("bin")).unwrap();
        }
        let mut i = inputs(&[], home, Platform::Posix);
        i.system_folders = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ];
        let got = known_folders(&i);
        let expected: Vec<PathBuf> = [
            ".local/bin",
            ".npm-global/bin",
            ".volta/bin",
            ".bun/bin",
            ".asdf/shims",
            ".local/share/mise/shims",
        ]
        .iter()
        .map(|r| home.join(r))
        .chain(
            ["v22.11.0", "v22.2.0", "v18.20.4", "v9.0.0"]
                .iter()
                .map(|v| nvm.join(v).join("bin")),
        )
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ])
        .collect();
        assert_eq!(got, expected, "numeric order: v9 is older than v18");
    }

    #[test]
    fn tests_never_search_the_system_folders() {
        let t = tempfile::tempdir().unwrap();
        let got = known_folders(&inputs(&[], t.path(), Platform::Posix));
        assert!(got.iter().all(|f| f.starts_with(t.path())), "{got:?}");
    }

    #[test]
    fn an_empty_home_adds_no_home_folders() {
        let got = known_folders(&inputs(&[], Path::new(""), Platform::Posix));
        assert!(got.is_empty(), "{got:?}");
        let got = known_folders(&inputs(&[], Path::new(""), Platform::Windows));
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn windows_known_folders_are_appdata_npm_and_local_bin() {
        let home = PathBuf::from(r"C:\Users\trader");
        let i = inputs(&[("AppData", r"D:\Roaming")], &home, Platform::Windows);
        assert_eq!(
            known_folders(&i),
            vec![
                PathBuf::from(r"D:\Roaming").join("npm"),
                home.join(".local/bin")
            ]
        );
        let i = inputs(&[], &home, Platform::Windows);
        assert_eq!(
            known_folders(&i),
            vec![
                home.join("AppData").join("Roaming").join("npm"),
                home.join(".local/bin")
            ],
            "APPDATA unset falls back under the home folder"
        );
    }

    #[test]
    fn windows_has_no_nvm_or_posix_folders() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join(".nvm/versions/node/v22.0.0/bin")).unwrap();
        let got = known_folders(&inputs(&[("APPDATA", "C:/r")], t.path(), Platform::Windows));
        assert_eq!(got.len(), 2, "{got:?}");
    }

    #[test]
    fn login_shell_marker_is_read_through_noise() {
        let out = "Last login: Tue on ttys001\nwelcome!\n\u{1b}[0m__OA_PATH__/opt/homebrew/bin:relative:/usr/bin::/Users/t/.local/bin__OA_END__trailing prompt $ ";
        assert_eq!(
            parse_login_shell_marker(out),
            vec![
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/Users/t/.local/bin")
            ]
        );
        assert!(parse_login_shell_marker("no marker at all").is_empty());
        assert!(
            parse_login_shell_marker("__OA_PATH__/a\n/b__OA_END__").is_empty(),
            "one line only"
        );
        assert!(parse_login_shell_marker("__OA_PATH____OA_END__").is_empty());
        assert!(
            parse_login_shell_marker("__OA_PATH__/a/b").is_empty(),
            "unterminated"
        );
        assert_eq!(
            parse_login_shell_marker("__OA_PATH__/first__OA_END__ __OA_PATH__/second__OA_END__"),
            vec![PathBuf::from("/first")],
            "the first marker counts"
        );
    }

    #[test]
    fn a_file_without_the_execute_bit_is_not_a_candidate() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let t = tempfile::tempdir().unwrap();
            let plain = touch(&t.path().join("a/claude"));
            fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).unwrap();
            let runnable = script(&t.path().join("b"), "claude", "exit 0");
            let dirs = [t.path().join("a"), t.path().join("b")];
            assert_eq!(find_candidates(&dirs, Platform::Posix, ""), vec![runnable]);
        }
    }

    #[test]
    fn a_directory_named_claude_is_not_a_candidate() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("a/claude")).unwrap();
        fs::create_dir_all(t.path().join("b/claude.exe")).unwrap();
        let dirs = [t.path().join("a"), t.path().join("b")];
        assert!(find_candidates(&dirs, Platform::Posix, "").is_empty());
        assert!(find_candidates(&dirs, Platform::Windows, ".EXE").is_empty());
    }

    #[test]
    fn two_links_to_one_program_are_one_candidate() {
        #[cfg(unix)]
        {
            let t = tempfile::tempdir().unwrap();
            let real = script(&t.path().join("real"), "claude", "exit 0");
            let a = t.path().join("a");
            let b = t.path().join("b");
            fs::create_dir_all(&a).unwrap();
            fs::create_dir_all(&b).unwrap();
            std::os::unix::fs::symlink(&real, a.join("claude")).unwrap();
            std::os::unix::fs::symlink(&real, b.join("claude")).unwrap();
            let dirs = [a.clone(), b, t.path().join("real")];
            assert_eq!(
                find_candidates(&dirs, Platform::Posix, ""),
                vec![a.join("claude")],
                "the first place on the path is kept, not the real file's"
            );
        }
    }

    #[test]
    fn the_same_folder_twice_is_one_candidate() {
        let t = tempfile::tempdir().unwrap();
        let exe = touch(&t.path().join("a/claude.exe"));
        let dirs = [t.path().join("a"), t.path().join("a")];
        assert_eq!(find_candidates(&dirs, Platform::Windows, ".EXE"), vec![exe]);
    }

    #[test]
    fn windows_lookup_follows_pathext_order() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        let cmd = touch(&a.join("claude.cmd"));
        let exe = touch(&a.join("claude.exe"));
        let bare_dir = t.path().join("b");
        let bare = touch(&bare_dir.join("claude"));
        let dirs = [a.clone(), bare_dir.clone()];
        assert_eq!(
            find_candidates(&dirs, Platform::Windows, ".COM;.EXE;.BAT;.CMD"),
            vec![exe.clone(), bare.clone()],
            "one copy per folder, the first extension that exists"
        );
        assert_eq!(
            find_candidates(&dirs, Platform::Windows, ".CMD;.EXE"),
            vec![cmd, bare.clone()]
        );
        assert_eq!(
            find_candidates(&dirs, Platform::Windows, ";;.EXE;"),
            vec![exe, bare],
            "empty extensions are skipped"
        );
    }

    #[test]
    fn a_ps1_alone_is_not_a_windows_candidate() {
        let t = tempfile::tempdir().unwrap();
        touch(&t.path().join("a/claude.ps1"));
        let dirs = [t.path().join("a")];
        assert!(find_candidates(&dirs, Platform::Windows, ".COM;.EXE;.BAT;.CMD").is_empty());
    }

    #[test]
    fn no_folders_no_candidates() {
        assert!(find_candidates(&[], Platform::Posix, "").is_empty());
        assert!(
            find_candidates(&[PathBuf::from("/does/not/exist")], Platform::Posix, "").is_empty()
        );
    }
}

mod login_shell {
    use super::super::search::{login_shell_path, SearchInputs};
    use super::*;

    fn with_shell(shell: Option<&str>, platform: Platform) -> SearchInputs {
        let mut pairs = vec![("PATH", "/usr/bin:/bin")];
        if let Some(s) = shell {
            pairs.push(("SHELL", s));
        }
        SearchInputs {
            env: env(&pairs),
            home: PathBuf::new(),
            platform,
            system_folders: Vec::new(),
        }
    }

    #[cfg(unix)]
    const MARKER: &str = "printf '__OA_PATH__/from/login:/also/login__OA_END__'";

    #[cfg(unix)]
    #[tokio::test]
    async fn a_login_shell_adds_its_path() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("tmp")).unwrap();
        let shell = script(&t.path().join("shells"), "fakesh", MARKER);
        let got = login_shell_path(&with_shell(shell.to_str(), Platform::Posix), t.path()).await;
        assert_eq!(
            got,
            vec![PathBuf::from("/from/login"), PathBuf::from("/also/login")]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failing_login_shell_adds_nothing() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("tmp")).unwrap();
        let shell = script(
            &t.path().join("shells"),
            "failsh",
            &format!("{MARKER}\nexit 1"),
        );
        let got = login_shell_path(&with_shell(shell.to_str(), Platform::Posix), t.path()).await;
        assert!(
            got.is_empty(),
            "a non-zero exit counts for nothing: {got:?}"
        );
        let missing = t.path().join("shells/absent");
        let got = login_shell_path(&with_shell(missing.to_str(), Platform::Posix), t.path()).await;
        assert!(got.is_empty());
    }

    #[tokio::test]
    async fn login_shell_is_skipped_for_unset_relative_nologin_or_false_shell() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("tmp")).unwrap();
        let shells = t.path().join("shells");
        // Each would print the marker if it were run, so an empty answer
        // means it was skipped, not that it failed.
        #[cfg(unix)]
        let (nologin, false_shell) = (
            script(&shells, "nologin", MARKER),
            script(&shells, "false", MARKER),
        );
        #[cfg(not(unix))]
        let (nologin, false_shell) = (shells.join("nologin"), shells.join("false"));
        for shell in [
            None,
            Some("bash"),
            Some("bin/zsh"),
            Some(""),
            nologin.to_str(),
            false_shell.to_str(),
        ] {
            let got = login_shell_path(&with_shell(shell, Platform::Posix), t.path()).await;
            assert!(got.is_empty(), "{shell:?} gave {got:?}");
        }
    }

    #[tokio::test]
    async fn windows_skips_the_login_shell() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("tmp")).unwrap();
        #[cfg(unix)]
        let shell = script(&t.path().join("shells"), "fakesh", MARKER);
        #[cfg(not(unix))]
        let shell = t.path().join("fakesh");
        let got = login_shell_path(&with_shell(shell.to_str(), Platform::Windows), t.path()).await;
        assert!(got.is_empty());
    }
}

mod shims {
    use super::super::shim::{parse_cmd_shim, parse_node_shebang, resolve_command};
    use super::*;
    use std::ffi::OsString;

    /// npm 10's `claude.cmd`, as `npm install -g` writes it.
    const NPM_SHIM: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\cli.js\" %*\r\n";

    fn argv(words: &[&Path]) -> Vec<OsString> {
        words.iter().map(|p| p.as_os_str().to_os_string()).collect()
    }

    fn as_paths(argv: &[OsString]) -> Vec<PathBuf> {
        argv.iter().map(PathBuf::from).collect()
    }

    /// `npm` folder with the shim and the script it names.
    fn npm_folder(root: &Path) -> (PathBuf, PathBuf) {
        let npm = root.join("npm");
        let shim = npm.join("claude.cmd");
        fs::create_dir_all(&npm).unwrap();
        fs::write(&shim, NPM_SHIM).unwrap();
        let cli = touch(&npm.join("node_modules/@anthropic-ai/claude-code/cli.js"));
        (shim, cli)
    }

    #[test]
    fn an_npm_cmd_shim_runs_its_script_under_node_beside_it() {
        let t = tempfile::tempdir().unwrap();
        let (shim, cli) = npm_folder(t.path());
        let node = touch(&shim.parent().unwrap().join("node.exe"));
        let elsewhere = touch(&t.path().join("other/node.exe"));
        let dirs = [elsewhere.parent().unwrap().to_path_buf()];
        let got = parse_cmd_shim(&shim, NPM_SHIM, &dirs).unwrap().unwrap();
        assert_eq!(
            as_paths(&got),
            vec![node.clone(), cli.clone()],
            "the node beside the shim wins"
        );
        let got = resolve_command(&shim, &dirs, Platform::Windows).unwrap();
        assert_eq!(as_paths(&got), vec![node, cli]);
    }

    #[test]
    fn an_npm_cmd_shim_runs_its_script_under_node_from_the_search_path() {
        let t = tempfile::tempdir().unwrap();
        let (shim, cli) = npm_folder(t.path());
        let first = t.path().join("empty");
        fs::create_dir_all(&first).unwrap();
        let node = touch(&t.path().join("nodejs/node.exe"));
        let later = touch(&t.path().join("later/node.exe"));
        let dirs = [
            first,
            node.parent().unwrap().to_path_buf(),
            later.parent().unwrap().to_path_buf(),
        ];
        let got = resolve_command(&shim, &dirs, Platform::Windows).unwrap();
        assert_eq!(
            as_paths(&got),
            vec![node, cli],
            "the first node on the path"
        );
    }

    #[test]
    fn npms_entry_shim_form_is_understood() {
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("npm");
        let shim = folder.join("claude.cmd");
        let text = "@ECHO OFF\r\nSETLOCAL\r\nSET \"NPM_CLI_JS=%~dp0\\node_modules\\@anthropic-ai\\claude-code\\cli.js\"\r\n\"%NODE_EXE%\" \"%NPM_CLI_JS%\" %*\r\n";
        fs::create_dir_all(&folder).unwrap();
        fs::write(&shim, text).unwrap();
        let cli = touch(&folder.join("node_modules/@anthropic-ai/claude-code/cli.js"));
        let node = touch(&folder.join("node.exe"));
        let got = parse_cmd_shim(&shim, text, &[]).unwrap().unwrap();
        assert_eq!(as_paths(&got), vec![node, cli]);
    }

    #[test]
    fn a_shim_without_node_is_refused_with_the_sentence() {
        let t = tempfile::tempdir().unwrap();
        let (shim, _) = npm_folder(t.path());
        let empty = t.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let refused = resolve_command(&shim, &[empty], Platform::Windows).unwrap_err();
        let said = format!("{refused:?}");
        assert!(
            said.contains("HyperTrade found `claude` but not the Node.js that runs it"),
            "{said}"
        );
    }

    #[test]
    fn a_shim_whose_script_is_missing_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("npm");
        let shim = folder.join("claude.cmd");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&shim, NPM_SHIM).unwrap();
        touch(&folder.join("node.exe"));
        let refused = resolve_command(&shim, &[], Platform::Windows).unwrap_err();
        assert!(
            format!("{refused:?}").contains("cannot start this copy of `claude` safely"),
            "a node.exe alone is not the program"
        );
    }

    #[test]
    fn a_cmd_wrapping_an_exe_runs_the_exe() {
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("bin");
        let shim = folder.join("claude.cmd");
        let text = "@echo off\r\n\"%~dp0\\native\\claude.exe\" %*\r\n";
        fs::create_dir_all(&folder).unwrap();
        fs::write(&shim, text).unwrap();
        let exe = touch(&folder.join("native/claude.exe"));
        let got = resolve_command(&shim, &[], Platform::Windows).unwrap();
        assert_eq!(as_paths(&got), vec![exe]);
    }

    #[test]
    fn a_cmd_wrapping_a_node_script_without_extension_runs_it_under_node() {
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("bin");
        let shim = folder.join("claude.cmd");
        let text = "@echo off\r\n\"%~dp0\\lib\\claude-entry\" %*\r\n";
        fs::create_dir_all(&folder).unwrap();
        fs::write(&shim, text).unwrap();
        let entry = folder.join("lib/claude-entry");
        fs::create_dir_all(entry.parent().unwrap()).unwrap();
        fs::write(&entry, "#!/usr/bin/env node\nrequire('./cli')\n").unwrap();
        // The web looks for node beside the script itself, then on the path.
        let node = touch(&folder.join("node.exe"));
        let got = resolve_command(&shim, std::slice::from_ref(&folder), Platform::Windows).unwrap();
        assert_eq!(as_paths(&got), vec![node, entry]);
    }

    #[test]
    fn an_unknown_shim_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let shim = t.path().join("claude.cmd");
        fs::write(&shim, "@echo hello\r\n").unwrap();
        let refused = resolve_command(&shim, &[], Platform::Windows).unwrap_err();
        let said = format!("{refused:?}");
        assert!(
            said.contains(
                "HyperTrade cannot start this copy of `claude` safely; point it at the program itself."
            ),
            "{said}"
        );
        assert_eq!(parse_cmd_shim(&shim, "@echo hello\r\n", &[]).unwrap(), None);
    }

    #[test]
    fn a_powershell_launcher_is_refused_on_purpose() {
        // The web's PowerShell `-File` branch is left out: such a copy gets
        // the refusal sentence.
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("bin");
        fs::create_dir_all(&folder).unwrap();
        touch(&folder.join("claude.ps1"));
        let shim = folder.join("claude.cmd");
        let text = "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"%~dp0claude.ps1\" %*\r\n";
        fs::write(&shim, text).unwrap();
        assert!(resolve_command(&shim, &[], Platform::Windows).is_err());
        let ps1 = folder.join("claude.ps1");
        assert!(resolve_command(&ps1, &[], Platform::Windows).is_err());
    }

    #[test]
    fn a_shim_that_cannot_be_read_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let missing = t.path().join("claude.cmd");
        assert!(resolve_command(&missing, &[], Platform::Windows).is_err());
    }

    #[test]
    fn an_exe_runs_as_itself() {
        let t = tempfile::tempdir().unwrap();
        for name in ["claude.exe", "claude.EXE", "claude.com"] {
            let exe = touch(&t.path().join(name));
            let got = resolve_command(&exe, &[], Platform::Windows).unwrap();
            assert_eq!(got, argv(&[&exe]), "{name}");
        }
    }

    #[test]
    fn posix_runs_the_file_itself() {
        let t = tempfile::tempdir().unwrap();
        for name in ["claude", "claude.cmd", "claude.js"] {
            let file = t.path().join(name);
            fs::write(&file, NPM_SHIM).unwrap();
            let got = resolve_command(&file, &[], Platform::Posix).unwrap();
            assert_eq!(got, argv(&[&file]), "{name}");
        }
    }

    #[test]
    fn a_node_shebang_script_runs_under_node() {
        let t = tempfile::tempdir().unwrap();
        let folder = t.path().join("bin");
        let file = folder.join("claude");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&file, "#!/usr/bin/env node\nconsole.log(1)\n").unwrap();
        let node = touch(&t.path().join("nodejs/node.exe"));
        let dirs = [node.parent().unwrap().to_path_buf()];
        let got = parse_node_shebang(&file, &dirs).unwrap().unwrap();
        assert_eq!(as_paths(&got), vec![node.clone(), file.clone()]);
        let got = resolve_command(&file, &dirs, Platform::Windows).unwrap();
        assert_eq!(as_paths(&got), vec![node, file]);
    }

    #[test]
    fn a_script_that_is_not_node_is_not_a_shebang_launch() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("claude");
        fs::write(&file, "#!/bin/sh\necho nodejs\n").unwrap();
        touch(&t.path().join("node.exe"));
        assert_eq!(parse_node_shebang(&file, &[]).unwrap(), None);
        assert!(resolve_command(&file, &[], Platform::Windows).is_err());
        let binary = t.path().join("blob");
        fs::write(&binary, [0u8, 159, 146, 150, 0xff]).unwrap();
        assert_eq!(parse_node_shebang(&binary, &[]).unwrap(), None);
    }

    #[test]
    fn a_node_shebang_without_node_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("claude");
        fs::write(&file, "#!/usr/bin/env node\n").unwrap();
        let refused = parse_node_shebang(&file, &[]).unwrap_err();
        assert!(format!("{refused:?}").contains("but not the Node.js that runs it"));
    }
}

mod choosing {
    use super::super::discover::{probe_claude, EngineState, Probe};
    use super::super::read::Method;
    use super::*;
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::sync::Mutex;
    use std::time::Duration;

    #[derive(Clone)]
    struct Answer {
        version: ProbeOutput,
        status: ProbeOutput,
    }

    /// Answers by the name of the folder the program sits in, and records
    /// every call with its limit.
    #[derive(Default)]
    struct Script {
        answers: HashMap<String, Answer>,
        calls: Mutex<Vec<(Vec<String>, Duration)>>,
    }

    impl Script {
        fn with(mut self, folder: &str, version: ProbeOutput, status: ProbeOutput) -> Script {
            self.answers
                .insert(folder.into(), Answer { version, status });
            self
        }

        fn calls(&self) -> Vec<(Vec<String>, Duration)> {
            self.calls.lock().unwrap().clone()
        }

        fn asked(&self, folder: &str, word: &str) -> bool {
            self.calls().iter().any(|(argv, _)| {
                Path::new(&argv[0])
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|n| n == folder)
                    && argv.iter().any(|a| a == word)
            })
        }
    }

    #[async_trait::async_trait]
    impl Probe for Script {
        async fn run(&self, argv: &[OsString], limit: Duration) -> ProbeOutput {
            let words: Vec<String> = argv
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            self.calls.lock().unwrap().push((words.clone(), limit));
            let folder = Path::new(&words[0])
                .parent()
                .and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let Some(answer) = self.answers.get(&folder) else {
                return ProbeOutput {
                    error: Some(super::super::probe::StartError::NotFound),
                    ..ProbeOutput::default()
                };
            };
            if words.last().map(String::as_str) == Some("--version") {
                answer.version.clone()
            } else {
                answer.status.clone()
            }
        }
    }

    fn version(v: &str) -> ProbeOutput {
        answered(0, &format!("{v} (Claude Code)\n"), "")
    }

    fn signed_in() -> ProbeOutput {
        answered(
            0,
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"t@example.com"}"#,
            "",
        )
    }

    fn slow() -> ProbeOutput {
        ProbeOutput {
            timed_out: true,
            ..ProbeOutput::default()
        }
    }

    /// Folders `a`, `b`, ... each holding a `claude.exe`. Windows rules run
    /// on any host and need no execute bit.
    fn folders(root: &Path, names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| {
                let dir = root.join(n);
                touch(&dir.join("claude.exe"));
                dir
            })
            .collect()
    }

    async fn probe(dirs: &[PathBuf], script: &Script) -> EngineState {
        probe_claude(dirs, Platform::Windows, script).await
    }

    #[tokio::test]
    async fn a_current_copy_later_on_the_path_wins_over_an_outdated_earlier_one() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a", "b"]);
        let script = Script::default()
            .with("a", version("2.1.200"), signed_in())
            .with("b", version("2.1.300"), signed_in());
        let state = probe(&dirs, &script).await;
        assert!(state.installed);
        assert_eq!(
            state.path.as_deref(),
            Some(dirs[1].join("claude.exe").as_path())
        );
        assert_eq!(state.version.as_deref(), Some("2.1.300"));
        assert!(!state.outdated);
        assert_eq!(state.reason, None);
        assert_eq!(state.candidates.len(), 2);
        assert!(
            !script.asked("a", "auth"),
            "the outdated copy is not asked for its sign-in"
        );
        assert!(script.asked("b", "auth"));
    }

    #[tokio::test]
    async fn the_first_current_copy_stops_the_search() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a", "b"]);
        let script = Script::default()
            .with("a", version("2.1.299"), signed_in())
            .with("b", version("3.0.0"), signed_in());
        let state = probe(&dirs, &script).await;
        assert_eq!(
            state.version.as_deref(),
            Some("2.1.299"),
            "exactly the floor is current"
        );
        assert!(!state.outdated);
        assert!(!script.asked("b", "--version"));
    }

    #[tokio::test]
    async fn when_every_copy_is_outdated_the_first_is_used() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a", "b"]);
        let script = Script::default()
            .with("a", version("2.1.100"), signed_in())
            .with("b", version("2.1.298"), signed_in());
        let state = probe(&dirs, &script).await;
        assert!(state.installed);
        assert!(state.outdated);
        assert_eq!(state.version.as_deref(), Some("2.1.100"));
        assert_eq!(
            state.path.as_deref(),
            Some(dirs[0].join("claude.exe").as_path())
        );
        let reason = state.reason.unwrap_or_default();
        assert!(
            reason.starts_with("Claude Code 2.1.100 is older than 2.1.299, the version HyperTrade needs. Update Claude Code"),
            "{reason}"
        );
        assert!(
            script.asked("b", "--version"),
            "every copy is asked before settling"
        );
        assert!(
            script.asked("a", "auth"),
            "the outdated copy in use is asked for its sign-in"
        );
        assert_eq!(state.sign_in.and_then(|s| s.signed_in), Some(true));
    }

    #[tokio::test]
    async fn a_wrong_program_earlier_on_the_path_is_passed_over() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a", "b"]);
        let script = Script::default()
            .with("a", answered(0, "v22.11.0\n", ""), signed_in())
            .with("b", version("2.1.300"), signed_in());
        let state = probe(&dirs, &script).await;
        assert_eq!(
            state.path.as_deref(),
            Some(dirs[1].join("claude.exe").as_path())
        );
        assert_eq!(state.version.as_deref(), Some("2.1.300"));
        assert!(!script.asked("a", "auth"));
    }

    #[tokio::test]
    async fn a_slow_version_stops_the_search_and_reads_unknown() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a", "b"]);
        let script = Script::default().with("a", slow(), signed_in()).with(
            "b",
            version("2.1.300"),
            signed_in(),
        );
        let state = probe(&dirs, &script).await;
        assert!(!script.asked("b", "--version"), "a timeout ends the search");
        assert!(!script.asked("a", "auth"));
        assert_eq!(state.version, None);
        assert_ne!(
            state.sign_in.as_ref().and_then(|s| s.signed_in),
            Some(false),
            "never signed out"
        );
        assert!(state
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("took longer than 8 seconds to report its version")));
    }

    #[tokio::test]
    async fn the_version_and_status_are_asked_with_their_limits() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a"]);
        let script = Script::default().with("a", version("2.1.300"), signed_in());
        probe(&dirs, &script).await;
        let exe = dirs[0].join("claude.exe").to_string_lossy().into_owned();
        let calls = script.calls();
        assert_eq!(
            calls,
            vec![
                (
                    vec![exe.clone(), "--version".into()],
                    Duration::from_secs(8)
                ),
                (
                    vec![exe, "auth".into(), "status".into(), "--json".into()],
                    Duration::from_secs(8)
                ),
            ]
        );
    }

    #[tokio::test]
    async fn status_is_not_asked_when_no_copy_answered() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a", "b"]);
        let script = Script::default()
            .with("a", answered(0, "my-codex-cli 0.165.0", ""), signed_in())
            .with("b", answered(1, "", "boom"), signed_in());
        let state = probe(&dirs, &script).await;
        assert!(!script
            .calls()
            .iter()
            .any(|(argv, _)| argv.iter().any(|a| a == "auth")));
        assert_eq!(state.version, None);
        assert_ne!(state.sign_in.as_ref().and_then(|s| s.signed_in), Some(true));
        assert!(state.reason.is_some(), "the trader is told why");
    }

    #[tokio::test]
    async fn nothing_on_the_path_is_not_installed_and_asks_nothing() {
        let t = tempfile::tempdir().unwrap();
        let empty = t.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let script = Script::default();
        for dirs in [vec![], vec![empty]] {
            let state = probe(&dirs, &script).await;
            assert!(!state.installed);
            assert!(state.candidates.is_empty());
            assert_eq!(state.path, None);
        }
        assert!(script.calls().is_empty());
    }

    #[tokio::test]
    async fn a_status_timeout_is_unknown_never_signed_out() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a"]);
        let script = Script::default().with("a", version("2.1.300"), slow());
        let state = probe(&dirs, &script).await;
        assert!(state.installed);
        let sign_in = state.sign_in.unwrap_or_default();
        assert_eq!(sign_in.signed_in, None);
        assert!(sign_in
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("took longer than 8 seconds to report its sign-in")));
    }

    #[tokio::test]
    async fn a_truncated_or_unreadable_status_is_unknown() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a"]);
        for status in [
            ProbeOutput {
                truncated: true,
                ..answered(0, r#"{"loggedIn":false}"#, "")
            },
            answered(0, "Please sign in", ""),
            answered(1, r#"{"loggedIn":null}"#, ""),
            ProbeOutput {
                error: Some(super::super::probe::StartError::Failed),
                ..ProbeOutput::default()
            },
        ] {
            let script = Script::default().with("a", version("2.1.300"), status.clone());
            let state = probe(&dirs, &script).await;
            let sign_in = state.sign_in.unwrap_or_default();
            assert_eq!(sign_in.signed_in, None, "{status:?}");
            assert!(sign_in.detail.is_some(), "{status:?}");
        }
    }

    #[tokio::test]
    async fn a_signed_out_answer_with_exit_one_is_signed_out() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a"]);
        let script = Script::default().with(
            "a",
            version("2.1.300"),
            answered(1, r#"{"loggedIn":false,"authMethod":"none"}"#, ""),
        );
        let state = probe(&dirs, &script).await;
        assert_eq!(state.sign_in.and_then(|s| s.signed_in), Some(false));
    }

    #[tokio::test]
    async fn an_api_key_sign_in_is_reported_as_such() {
        let t = tempfile::tempdir().unwrap();
        let dirs = folders(t.path(), &["a"]);
        let script = Script::default().with(
            "a",
            version("2.1.300"),
            answered(0, r#"{"loggedIn":true,"authMethod":"api_key"}"#, ""),
        );
        let state = probe(&dirs, &script).await;
        assert_eq!(state.sign_in.and_then(|s| s.method), Some(Method::ApiKey));
    }

    #[tokio::test]
    async fn a_shim_refused_earlier_on_the_path_is_passed_over() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        let shim = a.join("claude.cmd");
        fs::create_dir_all(&a).unwrap();
        fs::write(&shim, "@echo hello\r\n").unwrap();
        let b = folders(t.path(), &["b"]).remove(0);
        let script = Script::default().with("b", version("2.1.300"), signed_in());
        let state = probe_claude(&[a, b.clone()], Platform::Windows, &script).await;
        assert_eq!(state.path.as_deref(), Some(b.join("claude.exe").as_path()));
        assert_eq!(state.candidates.len(), 2);
    }
}

mod environment {
    use super::super::probe::child_env;
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn child_env_holds_only_the_allowlist() {
        let source = env(&[
            ("HOME", "/home/t"),
            ("PATH", "/usr/bin"),
            ("LANG", "en_IN.UTF-8"),
            ("LC_ALL", "en_IN.UTF-8"),
            ("LC_TIME", "C"),
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("https_proxy", "http://proxy:3128"),
            ("NO_PROXY", "localhost"),
            ("CLAUDE_CONFIG_DIR", "/home/t/.claude-work"),
            ("XDG_CONFIG_HOME", "/home/t/.config"),
            ("ANTHROPIC_API_KEY", "sk-test-not-a-key"),
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "oauth-test-not-a-token"),
            ("CLAUDECODE", "1"),
            ("AWS_SECRET_ACCESS_KEY", "aws-test"),
            ("OPENALGO_MCP_TOKEN", "mcp-test"),
            ("RANDOM_THING", "x"),
            ("DISABLE_AUTOUPDATER", "0"),
            ("TMPDIR", "/tmp/elsewhere"),
        ]);
        let tmp = Path::new("/data/engines/tmp");
        let got = child_env(&source, OsStr::new("/a/bin:/b/bin"), tmp, Platform::Posix);
        for absent in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDECODE",
            "AWS_SECRET_ACCESS_KEY",
            "OPENALGO_MCP_TOKEN",
            "RANDOM_THING",
        ] {
            assert!(!got.contains_key(absent), "{absent} reached the child");
        }
        assert_eq!(got["PATH"], "/a/bin:/b/bin");
        assert_eq!(got["DISABLE_AUTOUPDATER"], "1", "set, never copied");
        for name in ["TMPDIR", "TEMP", "TMP"] {
            assert_eq!(got[name], "/data/engines/tmp", "{name}");
        }
        for (name, value) in [
            ("HOME", "/home/t"),
            ("LANG", "en_IN.UTF-8"),
            ("LC_ALL", "en_IN.UTF-8"),
            ("LC_TIME", "C"),
            ("HTTPS_PROXY", "http://proxy:3128"),
            ("https_proxy", "http://proxy:3128"),
            ("NO_PROXY", "localhost"),
            ("CLAUDE_CONFIG_DIR", "/home/t/.claude-work"),
            ("XDG_CONFIG_HOME", "/home/t/.config"),
        ] {
            assert_eq!(got.get(name).map(String::as_str), Some(value), "{name}");
        }
        let values: Vec<&String> = got.values().collect();
        assert!(!values
            .iter()
            .any(|v| v.contains("not-a-key") || v.contains("not-a-token")));
    }

    #[test]
    fn a_keep_out_name_never_arrives_even_through_the_allowlist() {
        // CLAUDE_CONFIG_DIR is allowed; the keep-out list still wins for its
        // own names whatever else the source holds.
        let source = env(&[
            ("ANTHROPIC_AUTH_TOKEN", "x"),
            ("CLAUDE_CODE_ENTRYPOINT", "cli"),
        ]);
        let got = child_env(&source, OsStr::new(""), Path::new("/t"), Platform::Posix);
        assert!(!got.contains_key("ANTHROPIC_AUTH_TOKEN"));
        assert!(!got.contains_key("CLAUDE_CODE_ENTRYPOINT"));
        assert_eq!(
            got["PATH"], "",
            "an empty search path is still the child's whole PATH"
        );
    }

    #[test]
    fn windows_child_env_keeps_system_root_whatever_its_case() {
        let source = env(&[
            ("SystemRoot", r"C:\Windows"),
            ("ComSpec", r"C:\Windows\system32\cmd.exe"),
            ("Path", r"C:\Windows\system32"),
            ("UserProfile", r"C:\Users\t"),
            ("AppData", r"C:\Users\t\AppData\Roaming"),
            ("PathExt", ".COM;.EXE;.BAT;.CMD"),
            ("anthropic_api_key", "lower-case-key"),
            ("Lc_Messages", "C"),
        ]);
        let got = child_env(
            &source,
            OsStr::new(r"C:\npm;C:\node"),
            Path::new(r"C:\t"),
            Platform::Windows,
        );
        let get = |name: &str| {
            got.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(
            get("SYSTEMROOT"),
            Some(r"C:\Windows"),
            "a Windows child needs SystemRoot"
        );
        assert_eq!(get("COMSPEC"), Some(r"C:\Windows\system32\cmd.exe"));
        assert_eq!(get("USERPROFILE"), Some(r"C:\Users\t"));
        assert_eq!(get("APPDATA"), Some(r"C:\Users\t\AppData\Roaming"));
        assert_eq!(get("PATHEXT"), Some(".COM;.EXE;.BAT;.CMD"));
        assert_eq!(get("PATH"), Some(r"C:\npm;C:\node"));
        assert_eq!(
            got.keys()
                .filter(|k| k.eq_ignore_ascii_case("PATH"))
                .count(),
            1,
            "the source's own Path never travels beside the search path"
        );
        assert_eq!(get("ANTHROPIC_API_KEY"), None);
        assert_eq!(get("LC_MESSAGES"), Some("C"));
    }

    #[test]
    fn posix_names_match_case_exactly() {
        let source = env(&[("home", "/wrong"), ("Lang", "x"), ("HOME", "/home/t")]);
        let got = child_env(
            &source,
            OsStr::new("/bin"),
            Path::new("/t"),
            Platform::Posix,
        );
        assert_eq!(got.get("HOME").map(String::as_str), Some("/home/t"));
        assert!(!got.contains_key("home"));
        assert!(!got.contains_key("Lang"));
    }
}

#[cfg(unix)]
mod process {
    use super::super::probe::{child_env, run_probe, StartError};
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::time::{Duration, Instant};

    fn argv(words: &[&OsStr]) -> Vec<OsString> {
        words.iter().map(|w| w.to_os_string()).collect()
    }

    fn base_env() -> EnvMap {
        env(&[("PATH", "/usr/bin:/bin")])
    }

    /// Runs a script just written; a fork elsewhere in the test process can
    /// hold it open for a moment (ETXTBSY), which is not what is tested.
    async fn run_fresh(
        argv: &[OsString],
        env: &EnvMap,
        cwd: &Path,
        limit: Duration,
        cap: usize,
        keep_stderr: bool,
    ) -> ProbeOutput {
        let mut out = run_probe(argv, env, cwd, limit, cap, keep_stderr).await;
        for _ in 0..5 {
            if out.error != Some(StartError::Failed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            out = run_probe(argv, env, cwd, limit, cap, keep_stderr).await;
        }
        out
    }

    #[tokio::test]
    async fn a_child_gets_exactly_its_environment_and_folder() {
        let t = tempfile::tempdir().unwrap();
        let prog = script(
            t.path(),
            "show",
            r#"echo "[$FOO][$HOME][$ANTHROPIC_API_KEY]"; pwd"#,
        );
        let cwd = t.path().join("cwd");
        fs::create_dir_all(&cwd).unwrap();
        let mut e = base_env();
        e.insert("FOO".into(), "bar".into());
        let out = run_fresh(
            &argv(&[prog.as_os_str()]),
            &e,
            &cwd,
            Duration::from_secs(5),
            4096,
            true,
        )
        .await;
        assert_eq!(out.code, Some(0), "{out:?}");
        let mut lines = out.stdout.lines();
        assert_eq!(
            lines.next(),
            Some("[bar][][]"),
            "nothing of the test's own environment"
        );
        let shown = PathBuf::from(lines.next().unwrap_or_default());
        assert_eq!(
            fs::canonicalize(shown).unwrap(),
            fs::canonicalize(&cwd).unwrap()
        );
        assert!(!out.timed_out && !out.truncated);
    }

    #[tokio::test]
    async fn exit_codes_and_both_streams_are_kept() {
        let t = tempfile::tempdir().unwrap();
        let prog = script(t.path(), "both", "echo out; echo err >&2; exit 3");
        let out = run_fresh(
            &argv(&[prog.as_os_str()]),
            &base_env(),
            t.path(),
            Duration::from_secs(5),
            4096,
            true,
        )
        .await;
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(3), "out\n", "err\n")
        );
        assert_eq!(out.error, None);
        let out = run_fresh(
            &argv(&[prog.as_os_str()]),
            &base_env(),
            t.path(),
            Duration::from_secs(5),
            4096,
            false,
        )
        .await;
        assert_eq!(out.stderr, "", "stderr discarded when not kept");
        assert_eq!(out.stdout, "out\n");
    }

    #[tokio::test]
    async fn start_errors_are_told_apart() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let missing = t.path().join("absent/claude");
        let out = run_probe(
            &argv(&[missing.as_os_str()]),
            &base_env(),
            t.path(),
            Duration::from_secs(5),
            4096,
            true,
        )
        .await;
        assert_eq!(out.error, Some(StartError::NotFound));
        assert_eq!(out.code, None);
        let plain = t.path().join("plain");
        fs::write(&plain, "#!/bin/sh\necho hi\n").unwrap();
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).unwrap();
        let out = run_probe(
            &argv(&[plain.as_os_str()]),
            &base_env(),
            t.path(),
            Duration::from_secs(5),
            4096,
            true,
        )
        .await;
        assert_eq!(out.error, Some(StartError::Permission));
        let out = run_probe(
            &[],
            &base_env(),
            t.path(),
            Duration::from_secs(5),
            4096,
            true,
        )
        .await;
        assert_eq!(out.error, Some(StartError::Failed), "no program at all");
    }

    #[tokio::test]
    async fn a_hanging_child_is_killed_at_the_deadline() {
        let t = tempfile::tempdir().unwrap();
        let me = t.path().join("me.pid");
        let kid = t.path().join("kid.pid");
        let prog = script(
            t.path(),
            "hang",
            r#"echo $$ > "$1"; sleep 30 & echo $! > "$2"; wait"#,
        );
        let started = Instant::now();
        let out = run_fresh(
            &argv(&[prog.as_os_str(), me.as_os_str(), kid.as_os_str()]),
            &base_env(),
            t.path(),
            Duration::from_millis(300),
            4096,
            true,
        )
        .await;
        assert!(out.timed_out, "{out:?}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        let (me, kid) = (read_pid(&me), read_pid(&kid));
        let (Some(me), Some(kid)) = (me, kid) else {
            panic!("the script did not record its pids: {me:?} {kid:?}");
        };
        assert!(
            eventually(Duration::from_secs(3), || gone(me) && gone(kid)).await,
            "the program and the child it started are gone (process group kill)"
        );
    }

    #[tokio::test]
    async fn output_over_the_cap_is_truncated() {
        let t = tempfile::tempdir().unwrap();
        let prog = script(
            t.path(),
            "lots",
            "i=0; while [ $i -lt 400 ]; do echo 0123456789012345678901234567890123456789; i=$((i+1)); done",
        );
        let out = run_fresh(
            &argv(&[prog.as_os_str()]),
            &base_env(),
            t.path(),
            Duration::from_secs(10),
            1024,
            true,
        )
        .await;
        assert!(out.truncated, "{:?}", out.stdout.len());
        assert!(!out.timed_out);
        assert!(out.stdout.len() <= 1024, "{}", out.stdout.len());
        let out = run_fresh(
            &argv(&[prog.as_os_str()]),
            &base_env(),
            t.path(),
            Duration::from_secs(10),
            64 * 1024,
            true,
        )
        .await;
        assert!(!out.truncated, "under the cap is whole");
        assert_eq!(out.stdout.len(), 400 * 41);
        assert_eq!(out.code, Some(0));
    }

    #[tokio::test]
    async fn a_flood_on_either_stream_ends_at_once() {
        let t = tempfile::tempdir().unwrap();
        for (name, body) in [
            (
                "flood_out",
                "while :; do echo xxxxxxxxxxxxxxxxxxxxxxxx; done",
            ),
            (
                "flood_err",
                "while :; do echo xxxxxxxxxxxxxxxxxxxxxxxx >&2; done",
            ),
        ] {
            let prog = script(t.path(), name, body);
            let started = Instant::now();
            let out = run_fresh(
                &argv(&[prog.as_os_str()]),
                &base_env(),
                t.path(),
                Duration::from_secs(20),
                1024,
                true,
            )
            .await;
            assert!(out.truncated, "{name}");
            assert!(!out.timed_out, "{name}");
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{name}: {:?}",
                started.elapsed()
            );
        }
    }

    #[tokio::test]
    async fn a_flood_on_a_discarded_stderr_is_not_read() {
        let t = tempfile::tempdir().unwrap();
        let prog = script(
            t.path(),
            "noisy",
            "i=0; while [ $i -lt 3000 ]; do echo noise-noise-noise >&2; i=$((i+1)); done; echo done",
        );
        let out = run_fresh(
            &argv(&[prog.as_os_str()]),
            &base_env(),
            t.path(),
            Duration::from_secs(10),
            1024,
            false,
        )
        .await;
        assert!(!out.truncated);
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(0), "done\n", "")
        );
    }

    #[tokio::test]
    async fn a_fake_claude_is_found_versioned_and_asked_for_its_sign_in() {
        use super::super::discover::{probe_claude, ChildProbe};
        use super::super::read::Method;
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        script(
            &bin,
            "claude",
            r#"case "$1" in
  --version) echo "2.1.300 (Claude Code)" ;;
  auth)
    if [ -n "$ANTHROPIC_API_KEY" ]; then
      echo '{"loggedIn":true,"authMethod":"api_key"}'
    else
      echo '{"loggedIn":true,"authMethod":"claude.ai","email":"t@example.com"}'
    fi ;;
  *) exit 2 ;;
esac"#,
        );
        let cwd = t.path().join("probe");
        let tmp = t.path().join("tmp");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&tmp).unwrap();
        // The key is in the app's environment and never reaches the child,
        // so it cannot make the sign-in read as an API key.
        let source = env(&[
            ("HOME", "/home/t"),
            ("ANTHROPIC_API_KEY", "sk-test-not-a-key"),
        ]);
        let search = OsString::from(format!("{}:/usr/bin:/bin", bin.display()));
        let probe = ChildProbe {
            env: child_env(&source, &search, &tmp, Platform::Posix),
            cwd,
        };
        let mut state = probe_claude(std::slice::from_ref(&bin), Platform::Posix, &probe).await;
        for _ in 0..3 {
            if state.version.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            state = probe_claude(std::slice::from_ref(&bin), Platform::Posix, &probe).await;
        }
        assert!(state.installed);
        assert_eq!(state.path.as_deref(), Some(bin.join("claude").as_path()));
        assert_eq!(state.version.as_deref(), Some("2.1.300"));
        assert!(!state.outdated);
        let sign_in = state.sign_in.unwrap_or_default();
        assert_eq!(sign_in.signed_in, Some(true));
        assert_eq!(sign_in.method, Some(Method::Subscription));
        assert_eq!(sign_in.email.as_deref(), Some("t@example.com"));
    }
}

mod listing {
    use super::super::discover::EngineState;
    use super::super::listing::{listing_json, sign_in_command};
    use super::super::read::{Method, SignIn};
    use super::*;
    use serde_json::{json, Value};
    use std::collections::BTreeSet;
    use std::time::{Duration, SystemTime};

    /// Every key of the web's `EngineSnapshot` (frontend/src/api/agentEngines.ts).
    const WEB_SNAPSHOT_KEYS: [&str; 28] = [
        "kind",
        "title",
        "available",
        "unavailable_reason",
        "installed",
        "path",
        "candidates",
        "cli_path",
        "version",
        "needs_update",
        "signed_in",
        "account",
        "sign_in_method",
        "confinement",
        "changed_since_test",
        "confinement_reason",
        "loads_personal_instructions",
        "reason",
        "install_command",
        "sign_in_kind",
        "sign_in_command",
        "can_sign_out",
        "link_hosts",
        "docs_url",
        "models",
        "models_note",
        "checked_at",
        "enabled",
    ];
    /// Every key of the web's `EnginesListing`.
    const WEB_LISTING_KEYS: [&str; 4] = ["engines", "refreshing", "run_as", "command_shell"];

    fn state(sign_in: Option<SignIn>) -> EngineState {
        EngineState {
            installed: true,
            path: Some(PathBuf::from("/home/a b/.local/bin/claude")),
            candidates: vec![
                PathBuf::from("/home/a b/.local/bin/claude"),
                PathBuf::from("/usr/local/bin/claude"),
            ],
            version: Some("2.1.300".into()),
            outdated: false,
            sign_in,
            reason: None,
            checked_at: SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_000_000),
        }
    }

    fn signed(signed_in: Option<bool>, method: Option<Method>, email: Option<&str>) -> SignIn {
        SignIn {
            signed_in,
            method,
            email: email.map(str::to_string),
            ..SignIn::default()
        }
    }

    fn keys(v: &Value) -> BTreeSet<String> {
        v.as_object().unwrap().keys().cloned().collect()
    }

    fn row(v: &Value) -> &Value {
        &v["engines"][0]
    }

    #[test]
    fn listing_carries_every_key_of_the_web_snapshot() {
        let expected: BTreeSet<String> = WEB_SNAPSHOT_KEYS.iter().map(|k| k.to_string()).collect();
        let listing_keys: BTreeSet<String> =
            WEB_LISTING_KEYS.iter().map(|k| k.to_string()).collect();
        let st = state(Some(signed(
            Some(true),
            Some(Method::Subscription),
            Some("t@example.com"),
        )));
        for (s, refreshing, platform) in [
            (Some(&st), false, Platform::Posix),
            (Some(&st), true, Platform::Windows),
            (None, true, Platform::Posix),
        ] {
            let v = listing_json(s, refreshing, platform, false);
            assert_eq!(keys(&v), listing_keys);
            assert_eq!(v["engines"].as_array().map(Vec::len), Some(1));
            assert_eq!(keys(row(&v)), expected, "no key missing and none extra");
        }
    }

    #[test]
    fn listing_envelope_says_the_shell_and_refreshing() {
        let v = listing_json(None, true, Platform::Posix, false);
        assert_eq!(v["refreshing"], json!(true));
        assert_eq!(
            v["run_as"],
            Value::Null,
            "the desktop is single-user and local"
        );
        assert_eq!(v["command_shell"], json!("sh"));
        let v = listing_json(None, false, Platform::Windows, false);
        assert_eq!(v["refreshing"], json!(false));
        assert_eq!(v["command_shell"], json!("powershell"));
    }

    #[test]
    fn fields_with_no_desktop_meaning_have_their_fixed_values() {
        let st = state(Some(signed(Some(true), Some(Method::Subscription), None)));
        let r = listing_json(Some(&st), false, Platform::Posix, false)["engines"][0].clone();
        assert_eq!(r["kind"], json!("claude_code"));
        assert_eq!(r["title"], json!("Claude Code"));
        assert_eq!(r["available"], json!(true));
        assert_eq!(r["unavailable_reason"], Value::Null);
        assert_eq!(r["confinement"], json!("untested"));
        assert_eq!(r["changed_since_test"], json!(false));
        assert_eq!(r["confinement_reason"], Value::Null);
        assert_eq!(r["loads_personal_instructions"], json!(false));
        assert_eq!(r["sign_in_kind"], json!("terminal"));
        assert_eq!(r["can_sign_out"], json!(false));
        assert_eq!(r["link_hosts"], json!([]));
        assert_eq!(r["models"], Value::Null);
        assert_eq!(r["models_note"], Value::Null);
        assert_eq!(r["enabled"], json!(true), "signed in, at the floor");
        assert_eq!(r["cli_path"], Value::Null);
        assert_eq!(
            r["install_command"],
            json!("npm install -g @anthropic-ai/claude-code")
        );
        assert_eq!(r["docs_url"], json!("https://claude.com/claude-code"));
    }

    #[test]
    fn internal_names_are_renamed_to_the_webs() {
        let mut st = state(Some(signed(
            Some(true),
            Some(Method::ApiKey),
            Some("t@example.com"),
        )));
        st.outdated = true;
        st.reason = Some("Claude Code 2.1.200 is older than 2.1.299".into());
        let r = listing_json(Some(&st), false, Platform::Posix, false)["engines"][0].clone();
        assert_eq!(r["needs_update"], json!(true));
        assert_eq!(r["account"], json!("t@example.com"));
        assert_eq!(r["sign_in_method"], json!("api_key"));
        assert_eq!(r["signed_in"], json!(true));
        assert_eq!(r["checked_at"], json!(1_765_000_000u64), "Unix seconds");
        assert_eq!(r["path"], json!("/home/a b/.local/bin/claude"));
        assert_eq!(
            r["candidates"],
            json!(["/home/a b/.local/bin/claude", "/usr/local/bin/claude"])
        );
        assert_eq!(r["version"], json!("2.1.300"));
        assert_eq!(r["installed"], json!(true));
        assert_eq!(
            r["reason"],
            json!("Claude Code 2.1.200 is older than 2.1.299")
        );
        assert!(
            r.get("outdated").is_none() && r.get("email").is_none() && r.get("method").is_none()
        );
    }

    #[test]
    fn a_sign_in_method_is_sent_only_when_signed_in() {
        for (sign_in, expected_signed_in) in [
            (
                Some(signed(
                    Some(false),
                    Some(Method::ApiKey),
                    Some("t@example.com"),
                )),
                json!(false),
            ),
            (
                Some(signed(
                    None,
                    Some(Method::Subscription),
                    Some("t@example.com"),
                )),
                Value::Null,
            ),
            (None, Value::Null),
        ] {
            let st = state(sign_in);
            let r = listing_json(Some(&st), false, Platform::Posix, false)["engines"][0].clone();
            assert_eq!(r["signed_in"], expected_signed_in);
            assert_eq!(r["sign_in_method"], Value::Null);
        }
    }

    #[test]
    fn an_unknown_sign_in_carries_its_reason() {
        let st = state(Some(SignIn {
            detail: Some("Claude Code took longer than 8 seconds to report its sign-in.".into()),
            ..SignIn::default()
        }));
        let r = listing_json(Some(&st), false, Platform::Posix, false)["engines"][0].clone();
        assert_eq!(r["signed_in"], Value::Null);
        assert!(r["reason"]
            .as_str()
            .is_some_and(|s| s.contains("took longer than 8 seconds")));
    }

    #[test]
    fn before_the_first_check_nothing_reads_signed_out() {
        let r = listing_json(None, true, Platform::Posix, false)["engines"][0].clone();
        assert_eq!(r["kind"], json!("claude_code"));
        assert_eq!(r["signed_in"], Value::Null, "unknown, never false");
        assert_eq!(r["checked_at"], Value::Null);
        assert_eq!(r["path"], Value::Null);
        assert_eq!(r["sign_in_command"], Value::Null);
        assert_eq!(r["version"], Value::Null);
        assert_eq!(r["candidates"], json!([]));
    }

    #[test]
    fn the_sign_in_command_is_the_quoted_path_in_use() {
        let st = state(Some(signed(Some(false), None, None)));
        let r = listing_json(Some(&st), false, Platform::Posix, false)["engines"][0].clone();
        assert_eq!(
            r["sign_in_command"],
            json!("'/home/a b/.local/bin/claude' auth login")
        );
        let mut gone = state(None);
        gone.installed = false;
        gone.path = None;
        gone.version = None;
        let r = listing_json(Some(&gone), false, Platform::Posix, false)["engines"][0].clone();
        assert_eq!(
            r["sign_in_command"],
            Value::Null,
            "no command without a program"
        );
        assert_eq!(r["installed"], json!(false));
    }

    #[test]
    fn sign_in_command_quotes_paths_for_sh_and_powershell() {
        let sh = |p: &str| sign_in_command(Path::new(p), Platform::Posix);
        let ps = |p: &str| sign_in_command(Path::new(p), Platform::Windows);
        assert_eq!(
            sh("/home/a b/.local/bin/claude"),
            "'/home/a b/.local/bin/claude' auth login"
        );
        assert_eq!(
            sh("/usr/local/bin/claude"),
            "/usr/local/bin/claude auth login"
        );
        assert_eq!(
            sh("/opt/a@b%c+d=e:f,g_h-i/claude"),
            "/opt/a@b%c+d=e:f,g_h-i/claude auth login",
            "shlex's safe characters stay bare"
        );
        assert_eq!(
            sh("/home/o'brien/bin/claude"),
            r#"'/home/o'"'"'brien/bin/claude' auth login"#
        );
        assert_eq!(sh("/home/$USER/claude"), "'/home/$USER/claude' auth login");
        assert_eq!(
            sh("/home/t/claude;rm -rf ~"),
            "'/home/t/claude;rm -rf ~' auth login"
        );
        assert_eq!(
            sh("/home/jos\u{e9}/claude"),
            "'/home/jos\u{e9}/claude' auth login"
        );
        assert_eq!(
            ps(r"C:\Users\o'brien\AppData\Roaming\npm\claude.exe"),
            r"& 'C:\Users\o''brien\AppData\Roaming\npm\claude.exe' auth login"
        );
        assert_eq!(
            ps(r"C:\Tools\claude.exe"),
            r"& 'C:\Tools\claude.exe' auth login",
            "the path is always quoted for the call operator"
        );
        assert_eq!(
            ps("C:\\Users\\o\u{2019}brien\\claude.exe"),
            "& 'C:\\Users\\o\u{2019}\u{2019}brien\\claude.exe' auth login",
            "PowerShell reads a typographic quote as a quote too"
        );
        assert_eq!(
            ps("C:\\a\u{2018}b\u{201a}c\u{201b}\\claude.exe"),
            "& 'C:\\a\u{2018}\u{2018}b\u{201a}\u{201a}c\u{201b}\u{201b}\\claude.exe' auth login"
        );
        assert_eq!(
            ps(r"C:\Program Files\$x\claude.exe"),
            r"& 'C:\Program Files\$x\claude.exe' auth login"
        );
    }

    #[test]
    fn no_sign_in_command_carries_a_sudo_prefix() {
        for platform in [Platform::Posix, Platform::Windows] {
            let c = sign_in_command(Path::new("/x/claude"), platform);
            assert!(!c.contains("sudo") && !c.contains("HOME="), "{c}");
        }
    }
}

mod cache {
    //! The cache in `mod.rs`, with `Engines::for_tests`: the search is a
    //! folder of the test's own and the probe is scripted, so no login shell
    //! and no real `claude` ever runs.
    use super::super::discover::Probe;
    use super::super::probe::StartError;
    use super::super::search::SearchInputs;
    use super::super::{scratch_dir, Engines};
    use super::*;
    use serde_json::{json, Value};
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::sync::Semaphore;

    fn refreshing(v: &Value) -> bool {
        v["refreshing"] == json!(true)
    }

    const CHECK_BOUND: Duration = Duration::from_secs(10);

    /// Answers like a signed-in Claude Code once `gate` has a permit; with
    /// `hang` it never answers at all.
    struct Fake {
        hang: bool,
        gate: Arc<Semaphore>,
        calls: AtomicUsize,
    }

    impl Fake {
        fn open() -> Arc<Fake> {
            Arc::new(Fake {
                hang: false,
                gate: Arc::new(Semaphore::new(1000)),
                calls: AtomicUsize::new(0),
            })
        }

        fn gated() -> Arc<Fake> {
            Arc::new(Fake {
                hang: false,
                gate: Arc::new(Semaphore::new(0)),
                calls: AtomicUsize::new(0),
            })
        }

        fn never() -> Arc<Fake> {
            Arc::new(Fake {
                hang: true,
                gate: Arc::new(Semaphore::new(0)),
                calls: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait::async_trait]
    impl Probe for Fake {
        async fn run(&self, argv: &[OsString], _limit: Duration) -> ProbeOutput {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.hang {
                std::future::pending::<()>().await;
            }
            let Ok(_permit) = self.gate.acquire().await else {
                return ProbeOutput {
                    error: Some(StartError::Failed),
                    ..ProbeOutput::default()
                };
            };
            if argv.last().is_some_and(|a| a == "--version") {
                answered(0, "2.1.300 (Claude Code)\n", "")
            } else {
                answered(0, r#"{"loggedIn":true}"#, "")
            }
        }
    }

    /// A search over one folder holding a `claude` file, and nothing else.
    fn world(root: &Path) -> SearchInputs {
        let bin = root.join("bin");
        #[cfg(unix)]
        script(&bin, "claude", "");
        #[cfg(not(unix))]
        touch(&bin.join("claude.exe"));
        SearchInputs {
            env: env(&[("PATH", &bin.to_string_lossy())]),
            home: PathBuf::new(),
            platform: Platform::current(),
            system_folders: Vec::new(),
        }
    }

    fn engines(root: &Path, fake: &Arc<Fake>) -> Engines {
        Engines::for_tests(world(root), fake.clone())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn listing_never_waits_on_a_probe() {
        let t = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(t.path());
        let fake = Fake::never();
        let engines = engines(t.path(), &fake);
        let started = Instant::now();
        let v = engines.listing(&scratch);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert!(refreshing(&v), "the first read starts a check: {v}");
        let row = &v["engines"][0];
        assert_eq!(row["kind"], json!("claude_code"));
        assert_eq!(
            row["signed_in"],
            Value::Null,
            "unknown before the first answer"
        );
        assert_eq!(row["checked_at"], Value::Null);
        assert!(
            eventually(CHECK_BOUND, || fake.calls.load(Ordering::SeqCst) == 1).await,
            "the check reached the probe, which never answers"
        );
        assert!(refreshing(&engines.listing(&scratch)), "still checking");
        engines.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refresh_is_single_flight() {
        let t = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(t.path());
        let fake = Fake::gated();
        let engines = engines(t.path(), &fake);
        assert!(engines.request_refresh(&scratch, true), "the first starts");
        assert!(
            !engines.request_refresh(&scratch, true),
            "a second while it runs starts nothing"
        );
        assert!(!engines.request_refresh(&scratch, false));
        fake.gate.add_permits(1000);
        assert!(
            eventually(CHECK_BOUND, || !refreshing(&engines.listing(&scratch))).await,
            "the check finishes"
        );
        let calls = fake.calls.load(Ordering::SeqCst);
        assert_eq!(calls, 2, "one check asks the version and the sign-in once");
        let v = engines.listing(&scratch);
        assert!(
            !refreshing(&v),
            "a fresh answer is served without a new check"
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), calls);
        assert!(v["engines"][0]["checked_at"].is_u64(), "{v}");
        assert_eq!(v["engines"][0]["version"], json!("2.1.300"));
        assert_eq!(v["engines"][0]["signed_in"], json!(true));
        assert!(
            engines.request_refresh(&scratch, false),
            "once it ended, a new one may start"
        );
        engines.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_aborts_the_refresh_and_frees_the_slot() {
        let t = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(t.path());
        let engines = engines(t.path(), &Fake::never());
        assert!(engines.request_refresh(&scratch, false));
        engines.stop();
        engines.stop();
        assert!(
            engines.request_refresh(&scratch, false),
            "a stopped check no longer holds the slot"
        );
        engines.stop();
    }

    #[test]
    fn without_a_runtime_nothing_starts_and_nothing_panics() {
        let t = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(t.path());
        let engines = Engines::default();
        assert!(!engines.request_refresh(&scratch, true));
        let v = engines.listing(&scratch);
        assert!(!refreshing(&v));
        assert_eq!(v["engines"][0]["kind"], json!("claude_code"));
        engines.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_check_prepares_its_private_folders() {
        let t = tempfile::tempdir().unwrap();
        let scratch = scratch_dir(t.path());
        let engines = engines(t.path(), &Fake::open());
        assert!(engines.request_refresh(&scratch, false));
        assert!(eventually(CHECK_BOUND, || !refreshing(&engines.listing(&scratch))).await);
        assert!(scratch.is_dir());
        assert!(scratch.join("tmp").is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [scratch.clone(), scratch.join("tmp")] {
                let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode & 0o077, 0, "{} is {mode:o}", dir.display());
            }
        }
        engines.stop();
    }

    /// What `Engines::stop` relies on: a probe whose future is dropped (its
    /// task aborted) kills the program and the children it started.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stop_aborts_the_refresh_and_kills_its_child() {
        use super::super::probe::run_probe;
        use std::ffi::OsString;
        let t = tempfile::tempdir().unwrap();
        let me = t.path().join("me.pid");
        let kid = t.path().join("kid.pid");
        let prog = script(
            t.path(),
            "claude",
            r#"echo $$ > "$1"; sleep 30 & echo $! > "$2"; wait"#,
        );
        let argv: Vec<OsString> = vec![prog.into(), me.clone().into(), kid.clone().into()];
        let cwd = t.path().to_path_buf();
        let task = tokio::spawn(async move {
            run_probe(
                &argv,
                &env(&[("PATH", "/usr/bin:/bin")]),
                &cwd,
                Duration::from_secs(60),
                4096,
                true,
            )
            .await
        });
        assert!(
            eventually(Duration::from_secs(5), || read_pid(&me).is_some()
                && read_pid(&kid).is_some())
            .await,
            "the fake claude started"
        );
        let (Some(me), Some(kid)) = (read_pid(&me), read_pid(&kid)) else {
            panic!("no pids");
        };
        assert!(!gone(me) && !gone(kid), "it hangs until stopped");
        task.abort();
        assert!(
            eventually(Duration::from_secs(5), || gone(me) && gone(kid)).await,
            "aborting the check kills the program and its children"
        );
    }
}
