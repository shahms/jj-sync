//! Command-line arguments.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::Parser;

const ABOUT: &str = "Fetch, then move unpushed work to follow its remote bookmarks.";

const LONG_ABOUT: &str = "\
Fetch, then move unpushed work to follow its remote bookmarks.

When a fetch moves a remote bookmark, the unpushed work on the bookmark's old
commit is rebased onto its new one. Protected commits stay where they are, so a
sync forces no push unless a flag below releases them.

Unpushed work on an older trunk() commit also catches up to trunk(), as when a
plain `jj git fetch` moved trunk(). Work on a commit holding another remote
bookmark, such as a release branch, stays put.

By default only fast-forwards count. The flags below extend that to the
rewrites and deletions that pull-request workflows make.";

const AFTER_LONG_HELP: &str = "\
Old positions still holding unpushed work get a local bookmark named
jj-sync/<remote>/<name>/<commit>. It lets a later sync finish the move, and it
keeps the commits upstream replaced from passing for unpushed work. It is
deleted once no unpushed work remains on it.

Terms:

  protected  Reachable from a remote bookmark, before or after the fetch,
             unless --force or --restack-deleted released that bookmark.
  unpushed   Visible and mutable, neither protected nor replaced upstream.
             Only unpushed commits move.

During a sync, the revset aliases sync_protected() and sync_unpushed() name
these sets, so sync_scope() can use them.";

#[derive(Debug, Parser)]
#[command(
    name = "jj-sync",
    version,
    about = ABOUT,
    long_about = LONG_ABOUT,
    after_long_help = AFTER_LONG_HELP
)]
pub struct Args {
    /// Only move work whose bottom commit is in REVSET (can be repeated)
    ///
    /// Defaults to the `sync_scope()` revset alias if defined, else
    /// mutable().
    #[arg(short = 'r', long = "revisions", value_name = "REVSET")]
    pub revisions: Vec<String>,

    /// Move work anywhere in mutable(), ignoring `sync_scope()`
    #[arg(long, conflicts_with = "revisions")]
    pub all: bool,

    /// Follow remote bookmarks rewritten upstream, as when a GitHub stack is
    /// changed in the web UI or with `gh`
    #[arg(long)]
    pub follow_rewrites: bool,

    /// Release remote bookmarks deleted upstream, usually by a merged pull
    /// request
    ///
    /// Bookmarks stacked on a deleted one are released too, unless they
    /// contain trunk(). Released commits move like unpushed work, onto
    /// trunk() for a stack based there, and those the move leaves empty are
    /// dropped.
    #[arg(long)]
    pub restack_deleted: bool,

    /// Release remote bookmarks matching PATTERN (can be repeated)
    ///
    /// PATTERN is a jj string pattern, glob by default. Released commits move
    /// like unpushed work, and the next push rewrites them. A commit stays
    /// protected while any other protected bookmark reaches it.
    #[arg(long, value_name = "PATTERN")]
    pub force: Vec<String>,

    /// Leave unpushed work on older trunk() commits unless a moved bookmark
    /// carries it
    #[arg(long)]
    pub no_catch_up: bool,

    #[command(flatten)]
    pub fetch: FetchArgs,

    #[command(flatten)]
    pub global: GlobalArgs,
}

/// Options passed through to `jj git fetch`.
#[derive(Debug, clap::Args)]
#[command(next_help_heading = "Fetch Options")]
pub struct FetchArgs {
    /// Name of the branch to fetch (can be repeated)
    #[arg(short = 'b', long, value_name = "BRANCH")]
    pub branch: Vec<String>,

    /// Fetch only some of the tags (can be repeated)
    #[arg(short = 't', long, value_name = "TAG")]
    pub tag: Vec<String>,

    /// Fetch only tracked bookmarks and tags
    #[arg(long)]
    pub tracked: bool,

    /// The remote to fetch from (can be repeated)
    #[arg(long, value_name = "REMOTE")]
    pub remote: Vec<String>,

    /// Fetch from all remotes
    #[arg(long)]
    pub all_remotes: bool,
}

impl FetchArgs {
    pub fn to_args(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (flag, values) in [
            ("--branch", &self.branch),
            ("--tag", &self.tag),
            ("--remote", &self.remote),
        ] {
            for value in values {
                out.push(flag.to_owned());
                out.push(value.clone());
            }
        }
        if self.tracked {
            out.push("--tracked".to_owned());
        }
        if self.all_remotes {
            out.push("--all-remotes".to_owned());
        }
        out
    }
}

/// jj's global options, applied to every jj command.
#[derive(Debug, clap::Args)]
#[command(next_help_heading = "Global Options")]
pub struct GlobalArgs {
    /// Path to repository to operate on
    ///
    /// Defaults to $JJ_WORKSPACE_ROOT, set by `jj util exec`, else the
    /// closest .jj/ directory in an ancestor of the current directory.
    #[arg(
        short = 'R',
        long,
        value_name = "REPOSITORY",
        env = "JJ_WORKSPACE_ROOT",
        hide_env = true
    )]
    pub repository: Option<PathBuf>,

    /// Additional configuration options (can be repeated)
    #[arg(long, value_name = "NAME=VALUE")]
    pub config: Vec<String>,

    /// Additional configuration files (can be repeated)
    #[arg(long, value_name = "PATH")]
    pub config_file: Vec<PathBuf>,
}

impl GlobalArgs {
    pub fn to_args(&self) -> Vec<OsString> {
        let mut out = Vec::new();
        if let Some(repo) = &self.repository {
            out.push("--repository".into());
            out.push(repo.into());
        }
        for config in &self.config {
            out.push("--config".into());
            out.push(config.into());
        }
        for file in &self.config_file {
            out.push("--config-file".into());
            out.push(file.into());
        }
        out
    }
}

impl Args {
    /// The requested scope, or `None` to fall back on `sync_scope()` or
    /// mutable(). Each revset is parenthesized, so joining keeps it intact.
    pub fn explicit_scope(&self) -> Option<String> {
        if self.all {
            return Some("mutable()".to_owned());
        }
        if self.revisions.is_empty() {
            return None;
        }
        let terms: Vec<_> = self.revisions.iter().map(|r| format!("({r})")).collect();
        Some(terms.join("|"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(args: &[&str]) -> Args {
        Args::try_parse_from(std::iter::once("jj-sync").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn verify_cli() {
        Args::command().debug_assert();
    }

    #[test]
    fn scope() {
        assert_eq!(parse(&[]).explicit_scope(), None);
        assert_eq!(
            parse(&["-r", "a", "--revisions=b|c"])
                .explicit_scope()
                .as_deref(),
            Some("(a)|(b|c)")
        );
        assert_eq!(
            parse(&["--all"]).explicit_scope().as_deref(),
            Some("mutable()")
        );
        assert!(Args::try_parse_from(["jj-sync", "-r", "a", "--all"]).is_err());
    }

    #[test]
    fn repeated_options_and_equals_forms() {
        let args = parse(&[
            "--force=a*",
            "--force",
            "b",
            "--follow-rewrites",
            "--no-catch-up",
        ]);
        assert_eq!(args.force, vec!["a*", "b"]);
        assert!(args.follow_rewrites);
        assert!(!args.restack_deleted);
        assert!(args.no_catch_up);
    }

    #[test]
    fn fetch_args_pass_through() {
        let args = parse(&[
            "--remote",
            "origin",
            "-b",
            "main",
            "--remote=fork",
            "--tracked",
            "-tv1",
        ]);
        assert_eq!(
            args.fetch.to_args(),
            [
                "--branch",
                "main",
                "--tag",
                "v1",
                "--remote",
                "origin",
                "--remote",
                "fork",
                "--tracked"
            ]
        );
    }

    #[test]
    fn global_args_pass_through() {
        let args = Args::try_parse_from([
            "jj-sync",
            "-R",
            "repo",
            "--config",
            "a=1",
            "--config-file",
            "c.toml",
        ])
        .unwrap();
        assert_eq!(
            args.global.to_args(),
            [
                "--repository",
                "repo",
                "--config",
                "a=1",
                "--config-file",
                "c.toml"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn rejects_unknown_flags() {
        assert!(Args::try_parse_from(["jj-sync", "--bogus"]).is_err());
        assert!(Args::try_parse_from(["jj-sync", "extra"]).is_err());
    }
}
