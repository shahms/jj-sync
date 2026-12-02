//! A bare upstream, a "pub" clone that publishes to it, and a "user" clone
//! that syncs. Every command runs with a hermetic, deterministic environment.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

pub const PUB: &str = "pub";
pub const USER: &str = "user";

/// Shows each commit's description, bookmarks, and emptiness.
const LOG_TEMPLATE: &str =
    r#"separate(" ", description.first_line(), bookmarks, if(empty, "(empty)")) ++ "\n""#;

pub struct World {
    dir: TempDir,
    seed: Cell<u32>,
}

pub struct Synced {
    pub status: Option<i32>,
    pub stderr: String,
}

impl World {
    /// An upstream whose main holds commit "m1", cloned as pub and user.
    pub fn new() -> Self {
        let w = Self {
            dir: TempDir::new().unwrap(),
            seed: Cell::new(0),
        };
        fs::write(
            w.path("config.toml"),
            "user.name = \"Test\"\nuser.email = \"test@example.com\"\n",
        )
        .unwrap();
        w.git(&["init", "-q", "--bare", "-b", "main", "upstream.git"]);
        w.jj(".", &["git", "clone", "upstream.git", PUB]);
        w.commit(PUB, "root()", "m1");
        w.jj(PUB, &["bookmark", "create", "main", "-r", "@"]);
        w.push(&["-b", "main"]);
        w.jj(".", &["git", "clone", "upstream.git", USER]);
        w
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn env(&self, cmd: &mut Command) {
        let seed = self.seed.get() + 1;
        self.seed.set(seed);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.dir.path())
            .env("JJ_CONFIG", self.path("config.toml"))
            .env("JJ_USER", "Test")
            .env("JJ_EMAIL", "test@example.com")
            .env("JJ_TIMESTAMP", "2026-01-01T00:00:00Z")
            .env("JJ_OP_TIMESTAMP", "2026-01-01T00:00:00Z")
            .env("JJ_OP_HOSTNAME", "host")
            .env("JJ_OP_USERNAME", "test")
            .env("JJ_RANDOMNESS_SEED", seed.to_string())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("TZ", "UTC");
    }

    fn run(&self, mut cmd: Command, dir: &str) -> Output {
        self.env(&mut cmd);
        cmd.current_dir(self.path(dir)).output().unwrap()
    }

    fn checked(&self, cmd: Command, dir: &str, shown: &str) -> String {
        let out = self.run(cmd, dir);
        assert!(
            out.status.success(),
            "{shown} failed in {dir}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Runs git in the world's root, asserting success.
    pub fn git(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.args(args);
        self.checked(cmd, ".", &format!("git {args:?}"))
    }

    /// Runs jj in `repo`, asserting success.
    pub fn jj(&self, repo: &str, args: &[&str]) -> String {
        let mut cmd = Command::new("jj");
        cmd.args(args).stdin(std::process::Stdio::null());
        self.checked(cmd, repo, &format!("jj {args:?}"))
    }

    /// Starts a commit described `desc` on `parent`, adding the file `desc`
    /// with its own name as content. Leaves @ on it. The next jj command
    /// snapshots the file.
    pub fn commit(&self, repo: &str, parent: &str, desc: &str) {
        self.jj(repo, &["new", "-m", desc, parent]);
        fs::write(self.path(repo).join(desc), desc).unwrap();
        self.jj(repo, &["status"]);
    }

    /// Like [`Self::commit`], with the content of `file` set to `content`.
    pub fn commit_with(&self, repo: &str, parent: &str, desc: &str, file: &str, content: &str) {
        self.jj(repo, &["new", "-m", desc, parent]);
        fs::write(self.path(repo).join(file), content).unwrap();
        self.jj(repo, &["status"]);
    }

    /// `jj git push` from pub.
    pub fn push(&self, args: &[&str]) {
        let mut all = vec!["git", "push"];
        all.extend(args);
        self.jj(PUB, &all);
    }

    /// The revset of the commit described `desc`.
    pub fn rev(desc: &str) -> String {
        format!("description(exact:\"{desc}\\n\")")
    }

    /// The whole graph of `repo`, without IDs.
    pub fn log(&self, repo: &str) -> String {
        self.jj(
            repo,
            &[
                "log",
                "--ignore-working-copy",
                "-r",
                "all()",
                "-T",
                LOG_TEMPLATE,
            ],
        )
    }

    /// Runs jj-sync in user.
    pub fn sync(&self, args: &[&str]) -> Synced {
        self.sync_from(USER, args)
    }

    /// Runs jj-sync in `dir`.
    pub fn sync_from(&self, dir: &str, args: &[&str]) -> Synced {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_jj-sync"));
        cmd.args(args).stdin(std::process::Stdio::null());
        let out = self.run(cmd, dir);
        Synced {
            status: out.status.code(),
            stderr: String::from_utf8(out.stderr).unwrap(),
        }
    }

    /// Whether `file` exists in the working copy of `repo`.
    pub fn has_file(&self, repo: &str, file: &str) -> bool {
        Path::new(&self.path(repo)).join(file).exists()
    }
}
