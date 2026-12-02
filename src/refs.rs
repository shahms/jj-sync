//! Remote bookmarks, markers, and the moves between them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use anyhow::{Context, Result, bail};

/// Prefix of every marker bookmark.
pub const MARKER_PREFIX: &str = "jj-sync";

/// Template for `jj bookmark list --all-remotes`: `name\tremote\ttarget`
/// lines, `conflict` for a conflicted target. Skips the git pseudo-remote,
/// which mirrors local bookmarks.
///
/// stringify() gives the raw name. Plain `name` prints a revset symbol, quoted
/// when needed.
pub const REMOTE_TARGETS_TEMPLATE: &str = r#"
  if(remote && remote != "git" && present,
    stringify(name) ++ "\t" ++ stringify(remote) ++ "\t"
      ++ if(conflict, "conflict", normal_target.commit_id()) ++ "\n")"#;

/// Template for `jj bookmark list` over markers: `name\tcommit` lines.
pub const MARKER_TEMPLATE: &str = r#"
  if(!remote && normal_target,
    stringify(name) ++ "\t" ++ normal_target.commit_id() ++ "\n")"#;

/// A bookmark on a remote, as `name@remote`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RemoteRef {
    pub name: String,
    pub remote: String,
}

impl RemoteRef {
    /// The marker remembering this ref's old position at `commit`.
    ///
    /// The commit ID allows several generations per ref. It also keeps every
    /// marker a leaf, so `x` and `x/y` never collide as git refs.
    pub fn marker(&self, commit: &str) -> String {
        let short = &commit[..commit.len().min(12)];
        format!("{MARKER_PREFIX}/{}/{}/{short}", self.remote, self.name)
    }
}

impl fmt::Display for RemoteRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.name, self.remote)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Commit(String),
    Conflict,
}

pub type RemoteTargets = BTreeMap<RemoteRef, Target>;

pub fn parse_remote_targets(out: &str) -> Result<RemoteTargets> {
    let mut targets = RemoteTargets::new();
    for line in out.lines().filter(|l| !l.is_empty()) {
        let mut fields = line.split('\t');
        let (Some(name), Some(remote), Some(target), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            bail!("unexpected bookmark list line: {line:?}");
        };
        let target = match target {
            "conflict" => Target::Conflict,
            id => Target::Commit(id.to_owned()),
        };
        let r = RemoteRef {
            name: name.to_owned(),
            remote: remote.to_owned(),
        };
        targets.insert(r, target);
    }
    Ok(targets)
}

/// The ref a marker name remembers, or `None` for a bookmark merely sharing
/// the prefix.
///
/// jj refuses remote names containing a slash, so the first segment is the
/// remote, the last is the commit, and the name is everything between.
/// Markers are ordinary bookmarks, so one lacking those three parts was made
/// by hand.
fn parse_marker(marker: &str) -> Option<RemoteRef> {
    let rest = marker.strip_prefix(MARKER_PREFIX)?.strip_prefix('/')?;
    let (remote, rest) = rest.split_once('/')?;
    let (name, commit) = rest.rsplit_once('/')?;
    if remote.is_empty() || name.is_empty() || commit.is_empty() {
        return None;
    }
    Some(RemoteRef {
        name: name.to_owned(),
        remote: remote.to_owned(),
    })
}

/// A remote bookmark leaving `old` for `new`, `None` when deleted. It comes
/// from a fetch, or from the `marker` left by an earlier sync.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    pub r: RemoteRef,
    pub old: String,
    pub new: Option<String>,
    pub marker: Option<String>,
}

impl Move {
    pub fn is_noop(&self) -> bool {
        self.new.as_deref() == Some(self.old.as_str())
    }
}

/// Every move from the fetch (`before` to `now`) or from `markers`, given as
/// `(name, commit)` pairs.
pub fn moves(
    before: &RemoteTargets,
    now: &RemoteTargets,
    markers: &[(String, String)],
) -> Vec<Move> {
    combine(remembered(markers, now), fetched(before, now))
}

/// A move whose ends may be conflicted, before [`combine`] drops those.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RawMove {
    r: RemoteRef,
    old: Target,
    new: Option<Target>,
    marker: Option<String>,
}

/// Refs present before the fetch, paired with their targets now.
fn fetched(before: &RemoteTargets, now: &RemoteTargets) -> Vec<RawMove> {
    before
        .iter()
        .map(|(r, old)| RawMove {
            r: r.clone(),
            old: old.clone(),
            new: now.get(r).cloned(),
            marker: None,
        })
        .collect()
}

/// Each marker becomes the move from the marked commit to wherever its ref
/// points now.
fn remembered(markers: &[(String, String)], now: &RemoteTargets) -> Vec<RawMove> {
    markers
        .iter()
        .filter_map(|(marker, old)| {
            let r = parse_marker(marker)?;
            Some(RawMove {
                new: now.get(&r).cloned(),
                old: Target::Commit(old.clone()),
                marker: Some(marker.clone()),
                r,
            })
        })
        .collect()
}

pub fn parse_markers(out: &str) -> Result<Vec<(String, String)>> {
    out.lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            let (name, commit) = line
                .split_once('\t')
                .with_context(|| format!("unexpected marker line: {line:?}"))?;
            Ok((name.to_owned(), commit.to_owned()))
        })
        .collect()
}

/// Drops moves with a conflicted end, which give no position. Markers come
/// first, so a duplicate keeps its marker, which can then be deleted once
/// drained.
fn combine(remembered: Vec<RawMove>, fetched: Vec<RawMove>) -> Vec<Move> {
    let mut seen = HashSet::new();
    remembered
        .into_iter()
        .chain(fetched)
        .filter_map(|m| {
            let Target::Commit(old) = m.old else {
                return None;
            };
            let new = match m.new {
                None => None,
                Some(Target::Commit(new)) => Some(new),
                Some(Target::Conflict) => return None,
            };
            seen.insert((m.r.clone(), old.clone())).then_some(Move {
                r: m.r,
                old,
                new,
                marker: m.marker,
            })
        })
        .collect()
}

/// OLDs worth asking about: those of unmarked entries that moved.
pub fn candidate_olds(moves: &[Move]) -> Vec<&str> {
    moves
        .iter()
        .filter(|m| m.marker.is_none() && !m.is_noop())
        .map(|m| m.old.as_str())
        .collect()
}

/// Keeps entries whose OLD is in `relevant`, every deletion, and every marked
/// entry, since its marker needs upkeep.
pub fn keep_relevant(moves: Vec<Move>, relevant: &HashSet<String>) -> Vec<Move> {
    moves
        .into_iter()
        .filter(|m| m.marker.is_some() || m.new.is_none() || relevant.contains(&m.old))
        .collect()
}

/// Splits off moves from an OLD whose refs moved to different places, as
/// with main@origin and main@fork diverging. Those give no single
/// destination. Returns `(kept, ambiguous)`.
pub fn split_ambiguous(moves: Vec<Move>) -> (Vec<Move>, Vec<Move>) {
    let mut news: HashMap<&str, HashSet<Option<&str>>> = HashMap::new();
    for m in &moves {
        news.entry(&m.old).or_default().insert(m.new.as_deref());
    }
    let ambiguous: HashSet<String> = news
        .into_iter()
        .filter(|(_, n)| n.len() > 1)
        .map(|(old, _)| old.to_owned())
        .collect();
    moves.into_iter().partition(|m| !ambiguous.contains(&m.old))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(name: &str, remote: &str) -> RemoteRef {
        RemoteRef {
            name: name.into(),
            remote: remote.into(),
        }
    }

    fn c(id: &str) -> Target {
        Target::Commit(id.into())
    }

    fn mv(name: &str, old: &str, new: Option<&str>, marker: Option<&str>) -> Move {
        Move {
            r: r(name, "origin"),
            old: old.into(),
            new: new.map(Into::into),
            marker: marker.map(Into::into),
        }
    }

    #[test]
    fn parses_remote_targets() {
        let out = "main\torigin\tabc\nfeat/x\tfork\tconflict\n\n";
        let targets = parse_remote_targets(out).unwrap();
        assert_eq!(targets.get(&r("main", "origin")), Some(&c("abc")));
        assert_eq!(targets.get(&r("feat/x", "fork")), Some(&Target::Conflict));
        assert!(parse_remote_targets("bad line").is_err());
    }

    #[test]
    fn marker_round_trip() {
        let commit = "0123456789abcdef0123";
        for (name, remote) in [("main", "origin"), ("user/feat/x", "fork")] {
            let marker = r(name, remote).marker(commit);
            assert!(marker.ends_with("/0123456789ab"));
            assert_eq!(parse_marker(&marker), Some(r(name, remote)));
        }
    }

    #[test]
    fn ignores_hand_made_markers() {
        for marker in [
            "jj-sync",
            "jj-sync/x",
            "jj-sync/origin/abc",
            "jj-sync/origin//abc",
            "jj-sync//main/abc",
            "jj-sync/origin/main/",
            "jj-syncx/origin/main/abc",
        ] {
            assert_eq!(parse_marker(marker), None, "{marker}");
        }
    }

    #[test]
    fn fetched_pairs_before_with_now() {
        let before = RemoteTargets::from([(r("a", "origin"), c("1")), (r("b", "origin"), c("2"))]);
        let now = RemoteTargets::from([(r("a", "origin"), c("3")), (r("c", "origin"), c("4"))]);
        let moves = fetched(&before, &now);
        assert_eq!(
            moves,
            vec![
                RawMove {
                    r: r("a", "origin"),
                    old: c("1"),
                    new: Some(c("3")),
                    marker: None
                },
                RawMove {
                    r: r("b", "origin"),
                    old: c("2"),
                    new: None,
                    marker: None
                },
            ]
        );
    }

    #[test]
    fn remembered_looks_up_current_target() {
        let now = RemoteTargets::from([(r("main", "origin"), c("new"))]);
        let markers = vec![
            ("jj-sync/origin/main/old".to_owned(), "oldfull".to_owned()),
            ("jj-sync/origin/gone/old".to_owned(), "gonefull".to_owned()),
            ("jj-sync/bogus".to_owned(), "x".to_owned()),
        ];
        let moves = remembered(&markers, &now);
        assert_eq!(moves.len(), 2);
        assert_eq!(moves[0].new, Some(c("new")));
        assert_eq!(moves[0].old, c("oldfull"));
        assert_eq!(moves[1].new, None);
    }

    #[test]
    fn combine_drops_conflicts_and_prefers_markers() {
        let marked = RawMove {
            r: r("a", "origin"),
            old: c("1"),
            new: Some(c("2")),
            marker: Some("jj-sync/origin/a/1".into()),
        };
        let fetched = vec![
            RawMove {
                marker: None,
                ..marked.clone()
            },
            RawMove {
                r: r("b", "origin"),
                old: Target::Conflict,
                new: Some(c("2")),
                marker: None,
            },
            RawMove {
                r: r("c", "origin"),
                old: c("3"),
                new: Some(Target::Conflict),
                marker: None,
            },
            RawMove {
                r: r("d", "origin"),
                old: c("4"),
                new: None,
                marker: None,
            },
        ];
        let moves = combine(vec![marked], fetched);
        assert_eq!(
            moves,
            vec![
                mv("a", "1", Some("2"), Some("jj-sync/origin/a/1")),
                mv("d", "4", None, None),
            ]
        );
    }

    #[test]
    fn relevance() {
        let moves = vec![
            mv("a", "1", Some("2"), None),
            mv("b", "3", Some("3"), None),
            mv("c", "4", None, None),
            mv("d", "5", Some("6"), Some("m")),
            mv("e", "7", Some("8"), None),
        ];
        assert_eq!(candidate_olds(&moves), vec!["1", "4", "7"]);
        let relevant = HashSet::from(["1".to_owned()]);
        let kept: Vec<_> = keep_relevant(moves, &relevant)
            .into_iter()
            .map(|m| m.r.name)
            .collect();
        assert_eq!(kept, vec!["a", "c", "d"]);
    }

    #[test]
    fn ambiguous_moves_split_off() {
        let moves = vec![
            mv("a", "1", Some("2"), None),
            mv("b", "1", Some("3"), None),
            mv("c", "4", Some("5"), None),
            mv("d", "4", Some("5"), None),
            mv("e", "6", Some("7"), None),
            mv("f", "6", None, None),
        ];
        let (kept, ambiguous) = split_ambiguous(moves);
        let names = |v: Vec<Move>| v.into_iter().map(|m| m.r.name).collect::<Vec<_>>();
        assert_eq!(names(kept), vec!["c", "d"]);
        assert_eq!(names(ambiguous), vec!["a", "b", "e", "f"]);
    }
}
