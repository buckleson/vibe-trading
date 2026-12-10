//! The turn's child process: its stdin, the bounded line reader, the stderr
//! drain and the kill of its whole tree. Every child is a `#!/bin/sh` fake.

use super::{env, eventually, gone, read_pid, script};
use crate::agent::engines::cli::launch::Launch;
use crate::agent::engines::cli::process::{LineRead, TurnProcess};
use crate::agent::engines::probe::StartError;
use crate::agent::engines::spec;
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

fn launch(dir: &Path, words: &[&Path]) -> Launch {
    Launch {
        argv: words.iter().map(|w| w.as_os_str().to_os_string()).collect(),
        env: env(&[("PATH", "/usr/bin:/bin")]),
        cwd: dir.to_path_buf(),
    }
}

/// Starts a script just written; a fork elsewhere in the test process can
/// hold it open for a moment (ETXTBSY), which is not what is tested.
async fn start(l: &Launch, stdin: &str) -> TurnProcess {
    let mut last = None;
    for _ in 0..10 {
        match TurnProcess::spawn(l, stdin) {
            Ok(p) => return p,
            Err(e) => last = Some(e),
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the fake did not start: {last:?}");
}

/// The next read, bounded so a broken reader fails instead of hanging.
async fn next(p: &mut TurnProcess) -> LineRead {
    tokio::time::timeout(Duration::from_secs(30), p.next_line())
        .await
        .unwrap_or_else(|_| panic!("no line within 30 s"))
}

fn line(read: LineRead) -> Vec<u8> {
    match read {
        LineRead::Line(l) => l,
        other => panic!("expected a line, got {other:?}"),
    }
}

/// A script that prints `count` bytes of `a` then a newline.
fn long_line_body(count: usize) -> String {
    format!("head -c {count} /dev/zero | tr '\\0' 'a'; printf '\\n'; echo '{{\"after\":1}}'")
}

#[tokio::test]
async fn lines_come_without_their_endings_and_blank_ones_are_skipped() {
    let t = tempfile::tempdir().unwrap();
    let prog = script(
        t.path(),
        "lines",
        r#"printf '{"a":1}\n\n\n{"b":2}\r\n   \n{"c":3}'"#,
    );
    let mut p = start(&launch(t.path(), &[&prog]), "").await;
    assert_eq!(line(next(&mut p).await), br#"{"a":1}"#);
    assert_eq!(line(next(&mut p).await), br#"{"b":2}"#);
    // A line of spaces is not empty: the mapper reads it (and ignores it).
    assert_eq!(line(next(&mut p).await), b"   ");
    assert_eq!(
        line(next(&mut p).await),
        br#"{"c":3}"#,
        "the last line counts without a newline"
    );
    assert_eq!(next(&mut p).await, LineRead::Eof);
    assert_eq!(next(&mut p).await, LineRead::Eof, "Eof stays Eof");
    assert_eq!(p.finish(Duration::from_secs(5)).await, Some(0));
}

#[tokio::test]
async fn a_line_exactly_at_the_limit_is_read() {
    let t = tempfile::tempdir().unwrap();
    let prog = script(t.path(), "at", &long_line_body(spec::TURN_LINE_MAX));
    let mut p = start(&launch(t.path(), &[&prog]), "").await;
    let first = line(next(&mut p).await);
    assert_eq!(first.len(), spec::TURN_LINE_MAX);
    assert!(first.iter().all(|b| *b == b'a'));
    assert_eq!(line(next(&mut p).await), br#"{"after":1}"#);
    assert_eq!(next(&mut p).await, LineRead::Eof);
}

#[tokio::test]
async fn a_line_over_4_mib_ends_too_long() {
    assert_eq!(spec::TURN_LINE_MAX, 4 * 1024 * 1024);
    let t = tempfile::tempdir().unwrap();
    let prog = script(t.path(), "over", &long_line_body(spec::TURN_LINE_MAX + 1));
    let mut p = start(&launch(t.path(), &[&prog]), "").await;
    assert_eq!(next(&mut p).await, LineRead::TooLong);
    p.kill().await;
}

#[tokio::test]
async fn a_line_with_no_end_in_sight_is_too_long_before_the_child_finishes() {
    let t = tempfile::tempdir().unwrap();
    // Writes far past the limit with no newline, then hangs: the reader must
    // not wait for the newline or for the end of the child.
    let prog = script(
        t.path(),
        "endless",
        &format!(
            "head -c {} /dev/zero | tr '\\0' 'a'; sleep 30",
            spec::TURN_LINE_MAX * 2
        ),
    );
    let mut p = start(&launch(t.path(), &[&prog]), "").await;
    let started = Instant::now();
    assert_eq!(next(&mut p).await, LineRead::TooLong);
    assert!(started.elapsed() < Duration::from_secs(20));
    p.kill().await;
}

#[tokio::test]
async fn output_over_64_mib_ends_over_cap() {
    assert_eq!(spec::TURN_OUTPUT_MAX, 64 * 1024 * 1024);
    let t = tempfile::tempdir().unwrap();
    // 1,000-byte lines, each well under the line limit, past the turn's cap.
    let prog = script(
        t.path(),
        "flood",
        &format!(
            "yes \"$(head -c 999 /dev/zero | tr '\\0' 'x')\" | head -c {}",
            spec::TURN_OUTPUT_MAX + 4 * 1024 * 1024
        ),
    );
    let mut p = start(&launch(t.path(), &[&prog]), "").await;
    let mut lines = 0usize;
    let ended = loop {
        match next(&mut p).await {
            LineRead::Line(l) => {
                assert_eq!(l.len(), 999);
                lines += 1;
            }
            other => break other,
        }
    };
    assert_eq!(ended, LineRead::OverCap, "after {lines} lines");
    assert!(
        lines * 1000 <= spec::TURN_OUTPUT_MAX,
        "nothing past the cap was handed over: {lines} lines"
    );
    assert!(
        lines * 1000 > spec::TURN_OUTPUT_MAX - 1024 * 1024,
        "{lines}"
    );
    p.kill().await;
}

#[tokio::test]
async fn output_just_under_the_cap_is_read_whole() {
    let t = tempfile::tempdir().unwrap();
    // Whole 1,000-byte lines, the last ending under the cap.
    let total = (spec::TURN_OUTPUT_MAX / 1000 - 100) * 1000;
    let prog = script(
        t.path(),
        "under",
        &format!("yes \"$(head -c 999 /dev/zero | tr '\\0' 'x')\" | head -c {total}"),
    );
    let mut p = start(&launch(t.path(), &[&prog]), "").await;
    let mut bytes = 0usize;
    let ended = loop {
        match next(&mut p).await {
            LineRead::Line(l) => bytes += l.len() + 1,
            other => break other,
        }
    };
    assert_eq!(ended, LineRead::Eof);
    assert_eq!(bytes, total);
}

#[tokio::test]
async fn the_message_goes_in_on_stdin_and_stdin_is_then_closed() {
    let t = tempfile::tempdir().unwrap();
    let prog = script(t.path(), "echo_in", "cat; echo '{\"stdin\":\"closed\"}'");
    let mut p = start(
        &launch(t.path(), &[&prog]),
        "EARLIER IN THIS CONVERSATION (context only)\nBuy 1 INFY\n",
    )
    .await;
    assert_eq!(
        line(next(&mut p).await),
        b"EARLIER IN THIS CONVERSATION (context only)"
    );
    assert_eq!(line(next(&mut p).await), b"Buy 1 INFY");
    assert_eq!(
        line(next(&mut p).await),
        br#"{"stdin":"closed"}"#,
        "cat ended, so stdin reached its end"
    );
    assert_eq!(next(&mut p).await, LineRead::Eof);
}

#[tokio::test]
async fn a_message_larger_than_the_pipe_never_blocks_the_turn() {
    let t = tempfile::tempdir().unwrap();
    // Prints before reading, so a spawn that wrote stdin inline would wait
    // on a full pipe while the child waits on a reader.
    let prog = script(
        t.path(),
        "late_reader",
        "echo '{\"first\":1}'; wc -c | tr -d ' '",
    );
    let message = "x".repeat(4 * 1024 * 1024);
    let started = Instant::now();
    let mut p = start(&launch(t.path(), &[&prog]), &message).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "spawn returned at once"
    );
    assert_eq!(line(next(&mut p).await), br#"{"first":1}"#);
    assert_eq!(
        line(next(&mut p).await),
        message.len().to_string().as_bytes()
    );
}

#[tokio::test]
async fn a_child_that_never_reads_stdin_still_ends() {
    let t = tempfile::tempdir().unwrap();
    let prog = script(t.path(), "deaf", "exec 0<&-; echo '{\"a\":1}'; exit 2");
    let mut p = start(&launch(t.path(), &[&prog]), &"y".repeat(1024 * 1024)).await;
    assert_eq!(line(next(&mut p).await), br#"{"a":1}"#);
    assert_eq!(next(&mut p).await, LineRead::Eof);
    assert_eq!(p.finish(Duration::from_secs(5)).await, Some(2));
}

#[tokio::test]
async fn the_child_gets_exactly_its_environment_and_folder() {
    let t = tempfile::tempdir().unwrap();
    let prog = script(
        t.path(),
        "show",
        r#"echo "[$FOO][$ANTHROPIC_API_KEY][$HOME]"; pwd"#,
    );
    let cwd = t.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut l = launch(&cwd, &[&prog]);
    l.env.insert("FOO".into(), "bar".into());
    let mut p = start(&l, "").await;
    assert_eq!(
        line(next(&mut p).await),
        b"[bar][][]",
        "nothing of the test process's own environment"
    );
    let shown = String::from_utf8(line(next(&mut p).await)).unwrap();
    assert_eq!(
        std::fs::canonicalize(shown).unwrap(),
        std::fs::canonicalize(&cwd).unwrap()
    );
}

#[tokio::test]
async fn start_errors_are_told_apart() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let missing = t.path().join("absent/claude");
    match TurnProcess::spawn(&launch(t.path(), &[&missing]), "") {
        Err(e) => assert_eq!(e, StartError::NotFound),
        Ok(_) => panic!("a missing program started"),
    }
    let plain = t.path().join("plain");
    std::fs::write(&plain, "#!/bin/sh\necho hi\n").unwrap();
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
    match TurnProcess::spawn(&launch(t.path(), &[&plain]), "") {
        Err(e) => assert_eq!(e, StartError::Permission),
        Ok(_) => panic!("a file without the execute bit started"),
    }
    let empty = Launch {
        argv: Vec::<OsString>::new(),
        env: env(&[]),
        cwd: t.path().to_path_buf(),
    };
    match TurnProcess::spawn(&empty, "") {
        Err(e) => assert_eq!(e, StartError::Failed),
        Ok(_) => panic!("no program at all started"),
    }
}

#[tokio::test]
async fn finish_returns_the_exit_code_and_kills_a_child_that_outlives_its_grace() {
    let t = tempfile::tempdir().unwrap();
    let quick = script(t.path(), "quick", "echo '{\"a\":1}'; exit 7");
    let mut p = start(&launch(t.path(), &[&quick]), "").await;
    while next(&mut p).await != LineRead::Eof {}
    assert_eq!(p.finish(Duration::from_secs(5)).await, Some(7));

    let me = t.path().join("me.pid");
    let slow = script(t.path(), "slow", r#"echo $$ > "$1"; exec 1>&-; sleep 30"#);
    let mut p = start(&launch(t.path(), &[&slow, &me]), "").await;
    assert_eq!(next(&mut p).await, LineRead::Eof, "stdout closed early");
    let started = Instant::now();
    assert_eq!(p.finish(Duration::from_millis(300)).await, None);
    assert!(started.elapsed() < Duration::from_secs(5));
    let pid = read_pid(&me).expect("the script recorded its pid");
    assert!(eventually(Duration::from_secs(3), || gone(pid)).await);
}

#[tokio::test]
async fn finish_takes_a_straggler_left_in_the_group() {
    let t = tempfile::tempdir().unwrap();
    let kid = t.path().join("kid.pid");
    // The leader exits at once and leaves a child of its own running.
    let prog = script(
        t.path(),
        "leaves",
        r#"sleep 30 >/dev/null 2>&1 & echo $! > "$1"; exit 0"#,
    );
    let mut p = start(&launch(t.path(), &[&prog, &kid]), "").await;
    while next(&mut p).await != LineRead::Eof {}
    assert_eq!(p.finish(Duration::from_secs(5)).await, Some(0));
    let kid = read_pid(&kid).expect("the script recorded its child");
    assert!(
        eventually(Duration::from_secs(3), || gone(kid)).await,
        "nothing of the turn keeps running after it finished"
    );
}

/// A script that records its pid and its child's, says it is ready, and waits.
fn hanging(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let me = dir.join("me.pid");
    let kid = dir.join("kid.pid");
    let prog = script(
        dir,
        "hang",
        r#"echo $$ > "$1"; sleep 30 & echo $! > "$2"; echo '{"type":"ready"}'; wait"#,
    );
    (prog, me, kid)
}

async fn pids(me: &Path, kid: &Path) -> (i32, i32) {
    let mut found = (None, None);
    eventually(Duration::from_secs(5), || {
        found = (read_pid(me), read_pid(kid));
        found.0.is_some() && found.1.is_some()
    })
    .await;
    match found {
        (Some(a), Some(b)) => (a, b),
        other => panic!("the script did not record its pids: {other:?}"),
    }
}

#[tokio::test]
async fn kill_takes_the_process_group() {
    let t = tempfile::tempdir().unwrap();
    let (prog, me, kid) = hanging(t.path());
    let mut p = start(&launch(t.path(), &[&prog, &me, &kid]), "").await;
    assert_eq!(line(next(&mut p).await), br#"{"type":"ready"}"#);
    let (me, kid) = pids(&me, &kid).await;
    let started = Instant::now();
    p.kill().await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(
        eventually(Duration::from_secs(3), || gone(me) && gone(kid)).await,
        "the program and the child it started are gone"
    );
    p.kill().await;
    assert_eq!(
        next(&mut p).await,
        LineRead::Eof,
        "a killed child's stdout ends"
    );
}

#[tokio::test]
async fn dropping_a_turn_process_kills_its_group() {
    let t = tempfile::tempdir().unwrap();
    let (prog, me, kid) = hanging(t.path());
    let mut p = start(&launch(t.path(), &[&prog, &me, &kid]), "").await;
    assert_eq!(line(next(&mut p).await), br#"{"type":"ready"}"#);
    let (me, kid) = pids(&me, &kid).await;
    drop(p);
    assert!(
        eventually(Duration::from_secs(3), || gone(me) && gone(kid)).await,
        "a turn dropped mid-read (Stop, quit) leaves nothing running"
    );
}

#[tokio::test]
async fn dropping_a_turn_process_while_a_read_waits_kills_its_group() {
    let t = tempfile::tempdir().unwrap();
    let (prog, me, kid) = hanging(t.path());
    let mut p = start(&launch(t.path(), &[&prog, &me, &kid]), "").await;
    assert_eq!(line(next(&mut p).await), br#"{"type":"ready"}"#);
    let (me, kid) = pids(&me, &kid).await;
    // A select! that drops the read future, then the process.
    assert!(
        tokio::time::timeout(Duration::from_millis(100), p.next_line())
            .await
            .is_err()
    );
    drop(p);
    assert!(eventually(Duration::from_secs(3), || gone(me) && gone(kid)).await);
}

#[tokio::test]
async fn stderr_flood_never_blocks_stdout() {
    let t = tempfile::tempdir().unwrap();
    let prog = script(
        t.path(),
        "noisy",
        "yes eee | head -c 10000000 >&2; echo '{\"after\":\"flood\"}'",
    );
    let mut p = start(&launch(t.path(), &[&prog]), "").await;
    assert_eq!(line(next(&mut p).await), br#"{"after":"flood"}"#);
    assert_eq!(next(&mut p).await, LineRead::Eof);
    // stdout can end before the drain task has read stderr, so wait for it.
    let mut tail = String::new();
    assert!(
        eventually(Duration::from_secs(5), || {
            tail = p.stderr_tail();
            tail.starts_with("eee")
        })
        .await,
        "the start of stderr is kept: {tail:?}"
    );
    assert!(tail.chars().count() <= 400, "{}", tail.len());
}

#[tokio::test]
async fn stderr_tail_is_redacted_and_on_one_line() {
    let t = tempfile::tempdir().unwrap();
    let key = ["sk-ant-", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4"].concat();
    let prog = script(
        t.path(),
        "leaky",
        &format!("printf 'Error:\\n  bad key {key}\\n\\tretry\\n' >&2; exit 1"),
    );
    let mut p = start(&launch(t.path(), &[&prog]), "").await;
    assert_eq!(next(&mut p).await, LineRead::Eof);
    assert_eq!(p.finish(Duration::from_secs(5)).await, Some(1));
    let mut tail = String::new();
    assert!(
        eventually(Duration::from_secs(3), || {
            tail = p.stderr_tail();
            tail.contains("retry")
        })
        .await,
        "{tail:?}"
    );
    assert!(!tail.contains(&key), "{tail}");
    assert!(tail.contains("[redacted]"), "{tail}");
    assert!(!tail.contains('\n') && !tail.contains('\t'), "{tail:?}");
    assert_eq!(tail, "Error: bad key [redacted] retry");
}
