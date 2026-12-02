mod common;

use common::{PUB, USER, World};
use insta::assert_snapshot;

fn rev(desc: &str) -> String {
    World::rev(desc)
}

/// Commits `desc` on pub's main and pushes main there.
fn advance_main(w: &World, desc: &str) {
    publish(w, "main", desc, "main");
}

/// Commits `desc` on `parent` in pub, points `bookmark` at it, and pushes.
fn publish(w: &World, parent: &str, desc: &str, bookmark: &str) {
    w.commit(PUB, parent, desc);
    w.jj(
        PUB,
        &["bookmark", "set", bookmark, "-r", "@", "--allow-backwards"],
    );
    w.push(&["-b", bookmark]);
}

/// Rebases pub's `bookmark` onto main and force-pushes it, as GitHub does
/// when restacking a pull request.
fn restack(w: &World, bottom: &str, bookmark: &str) {
    w.jj(PUB, &["rebase", "-s", &rev(bottom), "-o", "main"]);
    w.push(&["-b", bookmark]);
}

/// Squash-merges `desc` onto `onto` upstream, then deletes `gone`.
fn squash_merge(w: &World, desc: &str, onto: &str, gone: &str) {
    w.commit_with(PUB, onto, &format!("squashed {desc}"), desc, desc);
    w.jj(PUB, &["bookmark", "set", onto, "-r", "@"]);
    w.push(&["-b", onto]);
    w.jj(PUB, &["bookmark", "delete", gone]);
    w.push(&["--deleted"]);
}

/// Fetches into user and tracks every bookmark on origin, as for bookmarks
/// the user pushed. Untracked ones would be immutable, which hides whether
/// the sync's own protection works.
fn fetch(w: &World) {
    w.jj(USER, &["git", "fetch"]);
    w.jj(USER, &["bookmark", "track", "*", "--remote", "origin"]);
}

fn ok(out: &common::Synced) {
    assert_eq!(out.status, Some(0), "{}", out.stderr);
}

/// main moves forward upstream; local work on it follows, files and all.
#[test]
fn fast_forward() {
    let w = World::new();
    w.commit(USER, "main", "local");
    advance_main(&w, "m2");

    let out = w.sync(&[]);
    ok(&out);
    assert_snapshot!(w.log(USER), @"
    @  local
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
    assert!(w.has_file(USER, "m2"));
    assert!(w.has_file(USER, "local"));
    assert!(
        out.stderr.contains("Undo with: jj op restore "),
        "{}",
        out.stderr
    );
}

/// Nothing upstream changed, so nothing locally changes either.
#[test]
fn nothing_to_do() {
    let w = World::new();
    w.commit(USER, "main", "local");
    let before = w.log(USER);
    let out = w.sync(&[]);
    ok(&out);
    assert_eq!(w.log(USER), before);
    assert!(!out.stderr.contains("Undo with"), "{}", out.stderr);
}

/// Work on a published bookmark that did not move stays put, and the
/// published commit never moves.
#[test]
fn protected_commits_stay() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    fetch(&w);
    w.commit(USER, &rev("f1"), "local");
    advance_main(&w, "m2");

    ok(&w.sync(&[]));
    assert_snapshot!(w.log(USER), @"
    @  local
    ○  f1 feature
    │ ◆  m2 main
    ├─╯
    ◆  m1
    ◆  (empty)
    ");
}

/// A restacked pull request is skipped without --follow-rewrites, leaving a
/// marker. A later sync with the flag finishes the move and drops it.
#[test]
fn rewrite_skipped_then_followed() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    fetch(&w);
    w.commit(USER, &rev("f1"), "local");
    advance_main(&w, "m2");
    restack(&w, "f1", "feature");

    let out = w.sync(&[]);
    ok(&out);
    assert!(
        out.stderr
            .contains("Skipping feature@origin: rewritten upstream; pass --follow-rewrites"),
        "{}",
        out.stderr
    );
    let log = w.log(USER);
    assert!(log.contains("jj-sync/origin/feature/"), "{log}");
    assert_snapshot!(log, @"
    @  local
    ○  f1 jj-sync/origin/feature/3f4af775ff0b
    │ ○  f1 feature
    │ ◆  m2 main
    ├─╯
    ◆  m1
    ◆  (empty)
    ");

    ok(&w.sync(&["--follow-rewrites"]));
    assert_snapshot!(w.log(USER), @"
    @  local
    ○  f1 feature
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
}

/// The same restack followed in a single sync.
#[test]
fn rewrite_followed() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    publish(&w, "feature", "f2", "feature");
    fetch(&w);
    w.commit(USER, &rev("f2"), "local");
    advance_main(&w, "m2");
    restack(&w, "f1", "feature");

    let out = w.sync(&["--follow-rewrites"]);
    ok(&out);
    assert_snapshot!(w.log(USER), @"
    @  local
    ○  f2 feature
    ○  f1
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
}

/// A pull request squash-merged and deleted upstream. Without
/// --restack-deleted it is skipped; with it, the stack lands on main and the
/// merged commit drops out.
#[test]
fn deleted_skipped_then_restacked() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    fetch(&w);
    w.commit(USER, &rev("f1"), "local");
    squash_merge(&w, "f1", "main", "feature");

    let out = w.sync(&[]);
    ok(&out);
    assert!(
        out.stderr
            .contains("Skipping feature@origin: deleted upstream; pass --restack-deleted"),
        "{}",
        out.stderr
    );
    assert_snapshot!(w.log(USER), @"
    @  local
    ○  f1 jj-sync/origin/feature/3f4af775ff0b
    │ ◆  squashed f1 main
    ├─╯
    ◆  m1
    ◆  (empty)
    ");

    ok(&w.sync(&["--restack-deleted"]));
    assert_snapshot!(w.log(USER), @"
    @  local
    ◆  squashed f1 main
    ◆  m1
    ◆  (empty)
    ");
}

/// Deleting the bottom of a stack releases the bookmarks built on it.
#[test]
fn deleted_stack_restacks() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    publish(&w, "feature", "f2", "feature2");
    fetch(&w);
    w.commit(USER, &rev("f2"), "local");
    squash_merge(&w, "f1", "main", "feature");

    ok(&w.sync(&["--follow-rewrites", "--restack-deleted"]));
    assert_snapshot!(w.log(USER), @"
    @  local
    ○  f2 feature2*
    ◆  squashed f1 main
    ◆  m1
    ◆  (empty)
    ");
}

/// Work left behind by a plain `jj git fetch` catches up to trunk(), unless
/// --no-catch-up.
#[test]
fn catch_up() {
    let w = World::new();
    w.commit(USER, "main", "local");
    advance_main(&w, "m2");
    fetch(&w);

    ok(&w.sync(&["--no-catch-up"]));
    assert_snapshot!(w.log(USER), @"
    @  local
    │ ◆  m2 main
    ├─╯
    ◆  m1
    ◆  (empty)
    ");

    ok(&w.sync(&[]));
    assert_snapshot!(w.log(USER), @"
    @  local
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
}

/// Work on a commit holding another remote bookmark, such as a release
/// branch, does not catch up.
#[test]
fn catch_up_spares_release_branches() {
    let w = World::new();
    w.jj(PUB, &["bookmark", "create", "release", "-r", "main"]);
    w.push(&["-b", "release"]);
    fetch(&w);
    w.commit(USER, "main", "local");
    advance_main(&w, "m2");
    fetch(&w);

    let out = w.sync(&[]);
    ok(&out);
    assert!(out.stderr.contains("Not catching up "), "{}", out.stderr);
    assert!(
        out.stderr.contains(": its base holds release@origin"),
        "{}",
        out.stderr
    );
    assert_snapshot!(w.log(USER), @"
    @  local
    │ ◆  m2 main
    ├─╯
    ◆  m1 release
    ◆  (empty)
    ");
}

/// --force lifts protection, so the published stack moves too.
#[test]
fn force() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    fetch(&w);
    w.commit(USER, &rev("f1"), "local");
    advance_main(&w, "m2");

    ok(&w.sync(&["--force", "feature"]));
    assert_snapshot!(w.log(USER), @"
    @  local
    ○  f1 feature*
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
}

/// --force gains nothing while another protected bookmark reaches the ref.
#[test]
fn force_still_protected() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    publish(&w, "feature", "f2", "feature2");
    fetch(&w);
    w.commit(USER, &rev("f2"), "local");
    advance_main(&w, "m2");

    let out = w.sync(&["--force=feature"]);
    ok(&out);
    assert!(
        out.stderr
            .contains("Still protected by a bookmark built on it: feature@origin"),
        "{}",
        out.stderr
    );
    assert_snapshot!(w.log(USER), @"
    @  local
    ○  f2 feature2
    ○  f1 feature
    │ ◆  m2 main
    ├─╯
    ◆  m1
    ◆  (empty)
    ");
}

/// Refs leaving one commit for different places give no single destination.
#[test]
fn ambiguous_moves_skipped() {
    let w = World::new();
    w.git(&["init", "-q", "--bare", "-b", "main", "fork.git"]);
    w.jj(PUB, &["git", "remote", "add", "fork", "../fork.git"]);
    w.jj(USER, &["git", "remote", "add", "fork", "../fork.git"]);
    w.jj(PUB, &["bookmark", "track", "main@fork"]);
    w.push(&["--remote", "fork", "-b", "main"]);
    w.jj(USER, &["git", "fetch", "--all-remotes"]);
    w.commit(USER, "main", "local");

    advance_main(&w, "m2");
    w.commit(PUB, &rev("m1"), "m3");
    w.jj(
        PUB,
        &["bookmark", "set", "main", "-r", "@", "--allow-backwards"],
    );
    w.push(&["--remote", "fork", "-b", "main"]);

    let out = w.sync(&["--all-remotes"]);
    ok(&out);
    assert!(
        out.stderr.contains("Skipping main@fork: the bookmarks at "),
        "{}",
        out.stderr
    );
    assert!(
        out.stderr
            .contains("Skipping main@origin: the bookmarks at "),
        "{}",
        out.stderr
    );
    assert_snapshot!(w.log(USER), @"
    @  local
    ◆  m2 main
    │ ◆  m3 main@fork
    ├─╯
    ◆  m1
    ◆  (empty)
    ");
}

/// A bookmark advanced locally while upstream restacked it ends up conflicted
/// after the fetch, and resolves to the rebased local head.
#[test]
fn conflicted_bookmark_resolves() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    fetch(&w);
    w.commit(USER, &rev("f1"), "f2");
    w.jj(USER, &["bookmark", "set", "feature", "-r", "@"]);
    advance_main(&w, "m2");
    restack(&w, "f1", "feature");

    ok(&w.sync(&["--follow-rewrites"]));
    assert_snapshot!(w.log(USER), @"
    @  f2 feature*
    ○  f1 feature@origin
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
}

/// A merge of main and a restacked stack loses its now-redundant main parent.
#[test]
fn merge_parents_simplified() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    fetch(&w);
    w.jj(USER, &["new", "-m", "merge", "main", &rev("f1")]);
    advance_main(&w, "m2");
    restack(&w, "f1", "feature");

    ok(&w.sync(&["--follow-rewrites"]));
    assert_snapshot!(w.log(USER), @"
    @  merge (empty)
    ○  f1 feature
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
}

/// -r limits which roots move.
#[test]
fn scope_by_revisions() {
    let w = World::new();
    w.commit(USER, "main", "a");
    w.commit(USER, "main", "b");
    advance_main(&w, "m2");

    ok(&w.sync(&["-r", &rev("a")]));
    assert_snapshot!(w.log(USER), @"
    @  b
    │ ○  a
    │ ◆  m2 main
    ├─╯
    ◆  m1 jj-sync/origin/main/f9a9ab52a162
    ◆  (empty)
    ");
}

/// The sync_scope() alias limits which roots move.
#[test]
fn scope_by_alias() {
    let w = World::new();
    w.jj(
        USER,
        &[
            "config",
            "set",
            "--repo",
            r#"revset-aliases."sync_scope()""#,
            &rev("a"),
        ],
    );
    w.commit(USER, "main", "a");
    w.commit(USER, "main", "b");
    advance_main(&w, "m2");

    ok(&w.sync(&[]));
    assert_snapshot!(w.log(USER), @"
    @  b
    │ ○  a
    │ ◆  m2 main
    ├─╯
    ◆  m1 jj-sync/origin/main/f9a9ab52a162
    ◆  (empty)
    ");
}

/// A bad revset fails after the fetch, with a hint for undoing it.
#[test]
fn bad_revset_fails_with_undo_hint() {
    let w = World::new();
    w.commit(USER, "main", "local");
    advance_main(&w, "m2");

    let out = w.sync(&["-r", "bogus("]);
    assert_ne!(out.status, Some(0));
    assert!(
        out.stderr.contains("Undo with: jj op restore "),
        "{}",
        out.stderr
    );
}

/// A pull request merged with a merge commit sits below every later main
/// commit. Deleting it leaves bookmarks based on those alone.
#[test]
fn merged_pull_request_spares_later_bookmarks() {
    let w = World::new();
    publish(&w, "main", "f1", "feature");
    w.jj(PUB, &["new", "-m", "merge", "main", "feature"]);
    w.jj(PUB, &["bookmark", "set", "main", "-r", "@"]);
    w.push(&["-b", "main"]);
    publish(&w, "main", "y1", "other");
    advance_main(&w, "m2");
    fetch(&w);
    w.jj(PUB, &["bookmark", "delete", "feature"]);
    w.push(&["--deleted"]);

    ok(&w.sync(&["--restack-deleted"]));
    assert_snapshot!(w.log(USER), @"
    @  (empty)
    ◆  m2 main
    │ ○  y1 other
    ├─╯
    ◆    merge (empty)
    ├─╮
    │ ◆  f1
    ├─╯
    ◆  m1
    ◆  (empty)
    ");
}

/// --config reaches every jj command, not just the fetch.
#[test]
fn config_applies_to_whole_sync() {
    let w = World::new();
    w.commit(USER, "main", "a");
    w.commit(USER, "main", "b");
    advance_main(&w, "m2");

    let config = format!(r#"revset-aliases."sync_scope()"='{}'"#, rev("a"));
    ok(&w.sync(&["--config", &config]));
    assert_snapshot!(w.log(USER), @"
    @  b
    │ ○  a
    │ ◆  m2 main
    ├─╯
    ◆  m1 jj-sync/origin/main/f9a9ab52a162
    ◆  (empty)
    ");
}

/// --config reaches the fetch, despite the fetch's own --config.
#[test]
fn config_reaches_fetch() {
    let w = World::new();
    let out = w.sync(&["--config", r#"git.fetch=["nosuch"]"#]);
    assert_ne!(out.status, Some(0), "{}", out.stderr);
    assert!(out.stderr.contains("nosuch"), "{}", out.stderr);
}

/// --config reaches the mutations: a rebase records the configured committer.
#[test]
fn config_reaches_mutations() {
    let w = World::new();
    w.commit(USER, "main", "local");
    advance_main(&w, "m2");

    ok(&w.sync(&["--config", "user.name=Syncer"]));
    let committer = w.jj(
        USER,
        &[
            "log",
            "--no-graph",
            "-r",
            &rev("local"),
            "-T",
            "committer.name()",
        ],
    );
    assert_eq!(committer, "Syncer");
}

/// -R syncs the named repository, wherever jj-sync runs.
#[test]
fn repository_applies_to_whole_sync() {
    let w = World::new();
    w.commit(USER, "main", "local");
    advance_main(&w, "m2");

    ok(&w.sync_from(".", &["-R", USER]));
    assert_snapshot!(w.log(USER), @"
    @  local
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
}

/// Unknown flags fail before anything happens, rather than reaching the fetch.
#[test]
fn unknown_flags_rejected() {
    let w = World::new();
    advance_main(&w, "m2");
    let out = w.sync(&["--bogus"]);
    assert_eq!(out.status, Some(2));
    assert!(!w.log(USER).contains("m2"));
}

/// Bookmark names that need quoting as revset symbols, here one containing
/// `"`, work in patterns and in marker names.
#[test]
fn quoted_bookmark_names() {
    let w = World::new();
    // A string literal, since jj parses bookmark names as symbols.
    publish(&w, "main", "f1", r#""we\"ird""#);
    fetch(&w);
    w.commit(USER, &rev("f1"), "local");
    advance_main(&w, "m2");
    w.jj(PUB, &["bookmark", "delete", r#"exact:"we\"ird""#]);
    w.push(&["--deleted"]);

    ok(&w.sync(&[]));
    assert_snapshot!(w.log(USER), @r#"
    @  local
    ○  f1 "jj-sync/origin/we\"ird/3f4af775ff0b"
    │ ◆  m2 main
    ├─╯
    ◆  m1
    ◆  (empty)
    "#);

    ok(&w.sync(&["--restack-deleted"]));
    assert_snapshot!(w.log(USER), @"
    @  local
    ○  f1
    ◆  m2 main
    ◆  m1
    ◆  (empty)
    ");
}

/// Runs jj-sync with only a stand-in jj on PATH, which runs `on_version` for
/// `--version` and fails everything else. With `None`, PATH has no jj.
#[cfg(unix)]
fn sync_with_fake_jj(on_version: Option<&str>) -> common::Synced {
    use std::os::unix::fs::PermissionsExt;

    let bin = tempfile::TempDir::new().unwrap();
    if let Some(on_version) = on_version {
        let jj = bin.path().join("jj");
        let script =
            format!("#!/bin/sh\nif [ \"$1\" = --version ]; then {on_version}; else exit 1; fi\n");
        std::fs::write(&jj, script).unwrap();
        std::fs::set_permissions(&jj, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_jj-sync"))
        .env("PATH", bin.path())
        .current_dir(bin.path())
        .output()
        .unwrap();
    common::Synced {
        status: out.status.code(),
        stderr: String::from_utf8(out.stderr).unwrap(),
    }
}

/// Without a jj to run, the sync stops before anything else.
#[cfg(unix)]
#[test]
fn missing_jj_refused() {
    let out = sync_with_fake_jj(None);
    assert_eq!(out.status, Some(1));
    assert_snapshot!(out.stderr, @"jj-sync: no jj on PATH");
}

/// A jj that can't report its version stops the sync, keeping its exit code.
#[cfg(unix)]
#[test]
fn failing_jj_refused() {
    let out = sync_with_fake_jj(Some("echo 'jj: broken' >&2; exit 3"));
    assert_eq!(out.status, Some(3));
    assert_snapshot!(out.stderr, @"
    jj: broken
    jj-sync: `jj --version` failed: exit status: 3
    ");
}

/// A jj older than the minimum is refused before any command runs.
#[cfg(unix)]
#[test]
fn old_jj_refused() {
    let out = sync_with_fake_jj(Some("echo 'jj 0.39.0-abc'"));
    assert_eq!(out.status, Some(1));
    assert_snapshot!(out.stderr, @r#"jj-sync: needs jj 0.40.0 or later, but the jj on PATH is "jj 0.39.0-abc""#);
}

/// A version that doesn't parse warns, then the sync goes ahead.
#[cfg(unix)]
#[test]
fn unrecognized_jj_warns() {
    let out = sync_with_fake_jj(Some("echo 'jj dev'"));
    let warning = out.stderr.lines().next().unwrap();
    assert_snapshot!(warning, @r#"jj-sync: warning: can't tell whether the jj on PATH, "jj dev", is jj 0.40.0 or later"#);
    assert!(out.stderr.lines().count() > 1, "{}", out.stderr);
}
