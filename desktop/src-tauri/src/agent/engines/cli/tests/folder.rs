//! The run folder and the scratch root above it.

use crate::agent::engines::cli::folder::{
    marker_above, scratch_root_at, sweep_left_behind, RunFolder, LEFT_BEHIND_AGE,
};
use std::fs;
use std::time::Duration;
#[cfg(unix)]
use std::{path::Path, time::SystemTime};

#[cfg(unix)]
/// Sets a folder's modification time, after its contents were written
/// (writing into it moves the time again).
fn age(path: &Path, by: Duration) {
    let past = SystemTime::now() - by;
    fs::File::open(path)
        .and_then(|f| f.set_modified(past))
        .unwrap_or_else(|e| panic!("could not age {}: {}", path.display(), e));
}

#[test]
fn work_folder_is_empty_and_the_run_folder_is_removed_on_drop() {
    let t = tempfile::tempdir().unwrap();
    let folder = RunFolder::create(t.path(), "run_1").unwrap();
    let (work, conf, tmp) = (folder.work(), folder.conf(), folder.tmp());
    for dir in [&work, &conf, &tmp] {
        assert!(dir.is_dir(), "{}", dir.display());
        assert!(dir.starts_with(t.path().join("run_1")), "{}", dir.display());
    }
    assert_eq!(fs::read_dir(&work).unwrap().count(), 0, "work starts empty");
    #[cfg(unix)]
    for dir in [
        t.path().join("run_1"),
        work.clone(),
        conf.clone(),
        tmp.clone(),
    ] {
        assert_eq!(super::mode_of(&dir), 0o700, "{}", dir.display());
    }
    fs::write(work.join("left.txt"), b"x").unwrap();
    fs::create_dir_all(tmp.join("deep/er")).unwrap();
    drop(folder);
    assert!(
        !t.path().join("run_1").exists(),
        "the run folder and everything in it is gone"
    );
}

#[test]
fn a_run_id_that_is_a_path_is_refused() {
    let t = tempfile::tempdir().unwrap();
    for bad in ["", "..", "../escape", "a/b", "a\\b", "run 1", "."] {
        assert!(
            RunFolder::create(t.path(), bad).is_err(),
            "{bad:?} must not name a folder"
        );
    }
    assert!(!t.path().join("escape").exists());
    assert!(!t.path().parent().unwrap().join("escape").exists());
}

#[test]
fn a_run_folder_that_already_exists_is_refused_and_kept() {
    let t = tempfile::tempdir().unwrap();
    let first = RunFolder::create(t.path(), "run_1").unwrap();
    fs::write(first.work().join("mine"), b"x").unwrap();
    assert!(
        RunFolder::create(t.path(), "run_1").is_err(),
        "a second turn with the same id does not share the folder"
    );
    assert!(
        first.work().join("mine").exists(),
        "the refused create removed nothing of the first"
    );
}

#[test]
fn a_claude_md_above_the_root_refuses_but_home_dot_claude_is_exempt() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let root = home.join("scratch").join("hypertrade-engines");
    fs::create_dir_all(home.join(".claude")).unwrap();
    assert!(
        scratch_root_at(&root, Some(&home)).is_ok(),
        "the trader's own ~/.claude is configuration, not a project marker"
    );
    assert_eq!(marker_above(&root, Some(&home)), None);

    for marker in ["CLAUDE.md", "CLAUDE.local.md", ".mcp.json"] {
        let at = home.join("scratch").join(marker);
        fs::write(&at, b"x").unwrap();
        let refused = scratch_root_at(&root, Some(&home))
            .err()
            .unwrap_or_else(|| panic!("{marker} above the root must refuse"));
        assert!(
            refused.sentence.contains(marker) && refused.sentence.contains("Claude Code"),
            "{}",
            refused.sentence
        );
        assert_eq!(
            marker_above(&root, Some(&home)).as_deref(),
            Some(at.as_path())
        );
        fs::remove_file(&at).unwrap();
    }

    // A `.claude` that is not the home one is a project's.
    fs::create_dir_all(home.join("scratch").join(".claude")).unwrap();
    assert!(scratch_root_at(&root, Some(&home)).is_err());
    fs::remove_dir_all(home.join("scratch").join(".claude")).unwrap();

    // Without a known home, even ~/.claude counts.
    assert!(scratch_root_at(&root, None).is_err());
}

#[test]
fn a_marker_inside_the_root_itself_refuses() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let root = t.path().join("root");
    scratch_root_at(&root, Some(&home)).unwrap();
    fs::write(root.join("CLAUDE.md"), b"x").unwrap();
    assert!(scratch_root_at(&root, Some(&home)).is_err());
}

#[cfg(unix)]
#[test]
fn a_dangling_link_named_like_a_marker_still_refuses() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let root = t.path().join("a").join("root");
    fs::create_dir_all(t.path().join("a")).unwrap();
    std::os::unix::fs::symlink(t.path().join("nowhere"), t.path().join("a/.mcp.json")).unwrap();
    assert!(
        scratch_root_at(&root, Some(&home)).is_err(),
        "the CLI follows the name, so a link counts whatever it points at"
    );
}

#[cfg(unix)]
#[test]
fn an_open_or_foreign_root_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    fs::create_dir_all(&home).unwrap();

    let fresh = t.path().join("fresh");
    scratch_root_at(&fresh, Some(&home)).unwrap();
    assert_eq!(super::mode_of(&fresh), 0o700, "created closed to others");
    scratch_root_at(&fresh, Some(&home)).expect("a second turn accepts the same root");

    let open = t.path().join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
    let Err(refused) = scratch_root_at(&open, Some(&home)) else {
        panic!("0755 is open");
    };
    assert!(!refused.sentence.is_empty());
    assert_eq!(
        super::mode_of(&open),
        0o755,
        "a root someone else prepared is refused, never quietly narrowed"
    );

    let target = t.path().join("target");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    let link = t.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(
        scratch_root_at(&link, Some(&home)).is_err(),
        "a link at the root's name is refused, whatever it points at"
    );

    let file = t.path().join("file");
    fs::write(&file, b"x").unwrap();
    assert!(scratch_root_at(&file, Some(&home)).is_err());

    // Another owner: only the superuser can make one here.
    // SAFETY: geteuid takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        let foreign = t.path().join("foreign");
        fs::create_dir(&foreign).unwrap();
        fs::set_permissions(&foreign, fs::Permissions::from_mode(0o700)).unwrap();
        let path = std::ffi::CString::new(foreign.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: chown takes a valid NUL-terminated path and two integers.
        assert_eq!(unsafe { libc::chown(path.as_ptr(), 4242, 4242) }, 0);
        assert!(scratch_root_at(&foreign, Some(&home)).is_err());
    }
}

// Setting a folder's time needs a handle Windows does not give a plain open.
#[cfg(unix)]
#[test]
fn left_behind_folders_older_than_an_hour_are_swept() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    for name in ["old_a", "old_b", "young"] {
        fs::create_dir_all(root.join(name).join("work")).unwrap();
        fs::write(root.join(name).join("work/file"), b"x").unwrap();
    }
    age(
        &root.join("old_a"),
        LEFT_BEHIND_AGE + Duration::from_secs(60),
    );
    age(&root.join("old_b"), Duration::from_secs(5 * 3600));
    age(&root.join("young"), Duration::from_secs(60));
    // A stray file is not a run folder.
    fs::write(root.join("stray.txt"), b"x").unwrap();
    age(&root.join("stray.txt"), Duration::from_secs(5 * 3600));

    let removed = sweep_left_behind(root, LEFT_BEHIND_AGE);
    assert_eq!(removed, 2);
    assert!(!root.join("old_a").exists());
    assert!(!root.join("old_b").exists());
    assert!(
        root.join("young/work/file").exists(),
        "a running turn's folder stays"
    );
    assert!(root.join("stray.txt").exists());
    assert_eq!(LEFT_BEHIND_AGE, Duration::from_secs(3600));
}

#[test]
fn sweeping_a_missing_root_removes_nothing() {
    let t = tempfile::tempdir().unwrap();
    assert_eq!(
        sweep_left_behind(&t.path().join("absent"), LEFT_BEHIND_AGE),
        0
    );
}

#[cfg(unix)]
#[test]
fn a_link_in_the_root_is_never_followed_by_the_sweep() {
    let t = tempfile::tempdir().unwrap();
    let outside = t.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("keep"), b"x").unwrap();
    let root = t.path().join("root");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("old_link")).unwrap();
    age(&outside, Duration::from_secs(5 * 3600));
    sweep_left_behind(&root, LEFT_BEHIND_AGE);
    assert!(
        outside.join("keep").exists(),
        "the link's target is untouched"
    );
}
