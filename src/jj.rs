//! Running `jj`.

use std::cell::RefCell;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, bail};

use crate::revset::literal;

/// The oldest jj whose CLI the sync relies on.
const MIN_VERSION: [u32; 3] = [0, 40, 0];

// Flags for each kind of command.
//
// Read-only commands skip the snapshot. Snapshotting a large working copy
// costs far more than a query, and the one taken before the fetch covers the
// whole sync.
const QUERY: &[&str] = &["--quiet", "--ignore-working-copy", "--color=never"];
// Mutations snapshot. Many can rewrite `@`, and in a colocated repository jj
// 0.48 exports to Git only from commands that snapshot. Otherwise the next
// command records an extra operation for the export.
const MUTATE: &[&str] = &["--quiet"];

const CURRENT_OP: &[&str] = &["op", "log", "-n1", "--no-graph", "-T", "id"];

/// A `jj` command that exited unsuccessfully. jj has already printed why.
#[derive(Debug)]
pub struct Failed {
    pub command: String,
    pub status: ExitStatus,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`jj {}` failed: {}", self.command, self.status)
    }
}

impl std::error::Error for Failed {}

/// Fails unless the `jj` on `PATH` runs and is at least [`MIN_VERSION`]. A
/// version that doesn't parse, as from an unusual build, only warns.
pub fn check_version() -> Result<()> {
    let output = match Command::new("jj")
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
    {
        Err(err) if err.kind() == io::ErrorKind::NotFound => bail!("no jj on PATH"),
        result => result.context("running `jj --version`")?,
    };
    if !output.status.success() {
        return Err(Failed {
            command: "--version".to_owned(),
            status: output.status,
        }
        .into());
    }
    let printed = String::from_utf8_lossy(&output.stdout);
    let printed = printed.trim();
    let [major, minor, patch] = MIN_VERSION;
    let min = format!("{major}.{minor}.{patch}");
    let Some(version) = parse_version(printed) else {
        eprintln!(
            "jj-sync: warning: can't tell whether the jj on PATH, {printed:?}, is jj {min} or later"
        );
        return Ok(());
    };
    if version < MIN_VERSION {
        bail!("needs jj {min} or later, but the jj on PATH is {printed:?}");
    }
    Ok(())
}

/// Parses `jj 0.48.0` and suffixed forms like `jj 0.48.0-7c41378f`.
fn parse_version(printed: &str) -> Option<[u32; 3]> {
    let rest = printed.strip_prefix("jj ")?;
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.'));
    let mut parts = rest[..end.unwrap_or(rest.len())].split('.');
    let mut next = || parts.next()?.parse().ok();
    Some([next()?, next()?, next()?])
}

pub struct Jj {
    /// Global arguments for every command, such as `-R` and `--config`.
    global: Vec<OsString>,
    /// `--config` arguments defining revset aliases.
    aliases: RefCell<Vec<OsString>>,
}

impl Jj {
    pub fn new(global: Vec<OsString>) -> Self {
        Self {
            global,
            aliases: RefCell::default(),
        }
    }

    /// Defines revset alias `name` for every later command, overriding the
    /// user's own.
    pub fn define_alias(&self, name: &str, definition: &str) {
        // A jj string literal is also a TOML basic string.
        let arg = format!("revset-aliases.{}={}", literal(name), literal(definition));
        self.aliases
            .borrow_mut()
            .extend(["--config".into(), arg.into()]);
    }

    /// Stdin is closed so no command can stall on a prompt.
    fn command(&self, args: &[&str], flags: &[&str]) -> Command {
        // Options follow the subcommand. jj drops every --config before the
        // subcommand once another follows it.
        let mut cmd = Command::new("jj");
        cmd.args(args)
            .args(flags)
            .arg("--no-pager")
            .args(&self.global)
            .args(self.aliases.borrow().iter())
            .stdin(Stdio::null());
        cmd
    }

    /// The subcommand `cmd` runs, such as `bookmark set`, for messages.
    fn subcommand(cmd: &Command) -> String {
        let words: Vec<_> = cmd
            .get_args()
            .map_while(|a| a.to_str().filter(|a| !a.starts_with('-')))
            .collect();
        words.join(" ")
    }

    fn check(cmd: &Command, status: ExitStatus) -> Result<()> {
        if status.success() {
            return Ok(());
        }
        Err(Failed {
            command: Self::subcommand(cmd),
            status,
        }
        .into())
    }

    fn run(&self, mut cmd: Command) -> Result<()> {
        let status = cmd.status().context("running jj")?;
        Self::check(&cmd, status)
    }

    fn output(&self, mut cmd: Command) -> Result<String> {
        let output = cmd
            .stderr(Stdio::inherit())
            .output()
            .context("running jj")?;
        Self::check(&cmd, output.status)?;
        String::from_utf8(output.stdout)
            .with_context(|| format!("`jj {}` printed non-UTF-8", Self::subcommand(&cmd)))
    }

    /// Runs a read-only command and returns its output.
    pub fn query(&self, args: &[&str]) -> Result<String> {
        self.output(self.command(args, QUERY))
    }

    /// `jj log` over `revset`, printing `template` per commit.
    pub fn log(&self, revset: &str, template: &str) -> Result<String> {
        self.query(&["log", "--no-graph", "-r", revset, "-T", template])
    }

    /// Whether `revset` contains any commit.
    pub fn nonempty(&self, revset: &str) -> Result<bool> {
        Ok(!self.log(revset, r#""x""#)?.is_empty())
    }

    /// Whether a read-only command succeeds, quietly.
    pub fn succeeds(&self, args: &[&str]) -> Result<bool> {
        let mut cmd = self.command(args, QUERY);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        Ok(cmd.status().context("running jj")?.success())
    }

    pub fn mutate(&self, args: &[&str]) -> Result<()> {
        self.run(self.command(args, MUTATE))
    }

    /// The current operation, after snapshotting the working copy.
    pub fn snapshot_op(&self) -> Result<String> {
        self.output(self.command(CURRENT_OP, &["--quiet", "--color=never"]))
    }

    /// The current operation, without a snapshot.
    pub fn current_op(&self) -> Result<String> {
        self.query(CURRENT_OP)
    }

    /// Runs a command with its normal output, such as the fetch.
    pub fn loud(&self, args: &[&str]) -> Result<()> {
        self.run(self.command(args, &[]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("jj 0.48.0"), Some([0, 48, 0]));
        assert_eq!(parse_version("jj 0.48.0-7c41378fabc3"), Some([0, 48, 0]));
        assert_eq!(parse_version("jj 1.2.3+dev"), Some([1, 2, 3]));
        assert_eq!(parse_version("jj 0.48"), None);
        assert_eq!(parse_version("jujutsu 0.48.0"), None);
    }
}
