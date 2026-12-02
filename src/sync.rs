//! The sync, phase by phase.
//!
//! Revset caveat: any at_operation() term widens the whole expression to every
//! commit visible at that operation, including ones hidden since. children(),
//! roots(), mutable() and `~` then range over those too. Every set acted on
//! therefore intersects with visible().

use std::collections::{BTreeSet, HashSet};

use anyhow::Result;

use crate::jj::Jj;
use crate::refs::{self, MARKER_PREFIX, Move, REMOTE_TARGETS_TEMPLATE, RemoteTargets};
use crate::revset::{exact, literal, union};

pub struct Options {
    pub follow_rewrites: bool,
    pub restack_deleted: bool,
    pub catch_up: bool,
    /// String patterns from --force.
    pub forced: Vec<String>,
    /// Explicit scope revset, if any.
    pub scope: Option<String>,
    pub fetch_args: Vec<String>,
}

/// A move skipped for want of the named flag.
type Skipped = (Move, &'static str);

/// Template for the remote bookmarks of `commit`, a template expression,
/// each printing as `name@remote`. Skips the git pseudo-remote, which mirrors
/// local bookmarks.
fn remote_refs(commit: &str) -> String {
    format!(r#"{commit}.remote_bookmarks().filter(|b| b.remote() != "git")"#)
}

fn lines(out: &str) -> impl Iterator<Item = &str> {
    out.lines().filter(|l| !l.is_empty())
}

/// Runs the sync. The sync spans many operations, beyond the reach of a single
/// `jj undo`, so any exit after the repo changed prints how to restore it.
pub fn run(jj: &Jj, opts: &Options) -> Result<()> {
    crate::jj::check_version()?;
    let scope = match &opts.scope {
        Some(scope) => scope.clone(),
        // An undefined sync_scope() would fail every revset using it.
        None if jj.succeeds(&["config", "get", r#"revset-aliases."sync_scope()""#])? => {
            "sync_scope()".to_owned()
        }
        None => "mutable()".to_owned(),
    };

    // Every "before" question is answered at this operation. Snapshotting
    // first means restoring it loses no edits.
    let pre = jj.snapshot_op()?;
    let result = Sync {
        jj,
        opts,
        pre: &pre,
    }
    .run(scope);
    if jj.current_op().ok().as_deref() != Some(pre.as_str()) {
        eprintln!("Undo with: jj op restore {}", &pre[..pre.len().min(12)]);
    }
    result
}

struct Sync<'a> {
    jj: &'a Jj,
    opts: &'a Options,
    pre: &'a str,
}

/// Sets derived from the protection rules.
struct Protection {
    unprotected_names: Option<String>,
    released: String,
    /// Commits upstream replaced, as remembered by markers or --force.
    replaced: String,
    is_pushed: String,
    movable: String,
}

impl Sync<'_> {
    fn run(&self, scope: String) -> Result<()> {
        self.fetch()?;
        let now = self.remote_targets(None)?;
        let all_moves = self.all_moves(&now)?;
        let (active, skipped) = self.active_moves(&all_moves)?;
        let prot = self.protection(&active, scope)?;
        self.warn_skipped(&skipped)?;
        let rebased = self.rebase(&active, &prot)?;
        self.cleanup(&all_moves, &prot, &rebased)
    }

    fn fetch(&self) -> Result<()> {
        // Left to itself, the fetch abandons superseded commits and rebases
        // their descendants onto the nearest surviving ancestor. Local work on
        // a restacked pull request would land on old trunk, and a merge would
        // lose that parent outright. The sync needs those parents intact to
        // know what to replace.
        //
        // The fetch keeps its normal output. Other jj calls print only errors.
        let mut args = vec![
            "git",
            "fetch",
            "--config",
            "git.abandon-unreachable-commits=false",
        ];
        args.extend(self.opts.fetch_args.iter().map(String::as_str));
        self.jj.loud(&args)?;

        // Stand-in for the abandon just disabled. Commits published before the
        // fetch and unreachable from every remote bookmark now are gone
        // upstream.
        let gone = format!(
            "visible() & mutable() & ::at_operation({}, remote_bookmarks()) ~ ::remote_bookmarks()",
            self.pre
        );
        // Abandon only what no surviving head reaches, the rule proposed for jj
        // in #8641. Nothing gets rebased this way. A gone commit under local
        // work, a bookmark, @, or a marker stays. Once the rebases move that
        // work away, the final abandon catches it.
        self.jj.mutate(&[
            "abandon",
            "-r",
            &format!("({gone}) ~ ::((visible_heads() | bookmarks() | @) ~ ({gone}))"),
        ])
    }

    fn remote_targets(&self, at_op: Option<&str>) -> Result<RemoteTargets> {
        let mut args = vec![
            "bookmark",
            "list",
            "--all-remotes",
            "-T",
            REMOTE_TARGETS_TEMPLATE,
        ];
        if let Some(op) = at_op {
            args.extend(["--at-op", op]);
        }
        refs::parse_remote_targets(&self.jj.query(&args)?)
    }

    /// Every move from this fetch or a marker, including no-op ones whose
    /// markers still need upkeep.
    fn all_moves(&self, now: &RemoteTargets) -> Result<Vec<Move>> {
        let before = self.remote_targets(Some(self.pre))?;
        let markers = refs::parse_markers(&self.jj.query(&[
            "bookmark",
            "list",
            &format!("glob:{MARKER_PREFIX}/*"),
            "-T",
            refs::MARKER_TEMPLATE,
        ])?)?;
        let all_moves = refs::moves(&before, now, &markers);

        // A fast-forward or rewrite matters only when its OLD has mutable
        // children, since only those move. That also drops an OLD abandoned
        // above. One query covers every OLD.
        //
        // A deletion always matters. It can release a whole stack, with local
        // work on a commit below OLD. An entry with a marker stays, since its
        // marker needs upkeep.
        let olds = union(refs::candidate_olds(&all_moves));
        let relevant: HashSet<String> = lines(&self.jj.log(
            &format!("({olds}) & parents(mutable())"),
            r#"commit_id ++ "\n""#,
        )?)
        .map(str::to_owned)
        .collect();
        Ok(refs::keep_relevant(all_moves, &relevant))
    }

    /// Splits the moves into those to act on and those skipped.
    fn active_moves(&self, all_moves: &[Move]) -> Result<(Vec<Move>, Vec<Skipped>)> {
        let moves: Vec<Move> = all_moves.iter().filter(|m| !m.is_noop()).cloned().collect();
        let (moves, ambiguous) = refs::split_ambiguous(moves);
        for m in ambiguous {
            eprintln!(
                "Skipping {}: the bookmarks at {} moved to different places",
                m.r,
                &m.old[..m.old.len().min(12)]
            );
        }

        // Skipped moves are reported later, once local-only can tell whether
        // they strand anything.
        let mut active = Vec::new();
        let mut skipped = Vec::new();
        for m in moves {
            match &m.new {
                None => {
                    // Another ref still on OLD keeps it published, so nothing
                    // was lost. No later sync acts on this either, so the
                    // marker step drops its marker.
                    if self
                        .jj
                        .nonempty(&format!("{} & remote_bookmarks()", m.old))?
                    {
                        continue;
                    }
                    if !self.opts.restack_deleted {
                        skipped.push((m, "--restack-deleted"));
                        continue;
                    }
                }
                Some(new) => {
                    if !self.jj.nonempty(&format!("{} & ::{new}", m.old))?
                        && !self.opts.follow_rewrites
                    {
                        skipped.push((m, "--follow-rewrites"));
                        continue;
                    }
                }
            }
            active.push(m);
        }
        Ok((active, skipped))
    }

    fn protection(&self, active: &[Move], scope: String) -> Result<Protection> {
        let jj = self.jj;
        let pre = self.pre;

        // Protection is decided by bookmark name, not commit. Lifting it from
        // one ref leaves a commit protected while any other ref still reaches
        // it, as when two bookmarks share a target. A name covers every
        // remote, so deleting s1@origin also unprotects s1@fork.
        //
        // Parenthesized, so joining keeps each pattern intact.
        let forced: Vec<String> = self.opts.forced.iter().map(|p| format!("({p})")).collect();
        let mut unprotected = forced.clone();
        // OLD positions of deletions being acted on. Their markers stop
        // protecting, and the restack starts from them.
        let mut released = vec![];
        for m in active.iter().filter(|m| m.new.is_none()) {
            unprotected.push(exact(&m.r.name));
            released.push(m.old.as_str());
            // Bookmarks built on the deleted one are the rest of its stack.
            // They still carry its original commits, so they restack too. One
            // containing trunk() was already reconciled upstream, as by
            // GitHub's "Update branch".
            //
            // Built on it through a child off trunk(), that is. A pull request
            // merged with a merge commit sits below every later trunk()
            // commit, and so below every bookmark based on one.
            let built_on = jj.log(
                &format!(
                    "remote_bookmarks() & (children({}) ~ ::trunk()):: ~ trunk()::",
                    m.old
                ),
                &(remote_refs("self") + r#".map(|b| stringify(b.name())).join("\n") ++ "\n""#),
            )?;
            unprotected.extend(lines(&built_on).map(exact));
        }
        let released = union(released);

        // A string-pattern negation, valid as remote_bookmarks()'s argument.
        let unprotected_names = (!unprotected.is_empty()).then(|| unprotected.join("|"));
        let protected = match &unprotected_names {
            Some(names) => format!("~({names})"),
            None => "*".to_owned(),
        };

        // Commit IDs instead of the markers revset, since this set must stay
        // valid after the markers it names are deleted.
        let marker_ids = union(lines(&jj.log(
            &format!(r#"bookmarks(glob:"{MARKER_PREFIX}/*")"#),
            r#"commit_id ++ "\n""#,
        )?));
        // Published now, newly fetched commits included.
        let is_pushed = format!("::remote_bookmarks({protected})");
        // Published before the fetch too, which covers commits replaced in
        // this fetch.
        jj.define_alias(
            "sync_protected()",
            &format!("::at_operation({pre}, remote_bookmarks({protected})) | {is_pushed}"),
        );
        // Markers remember commits replaced in earlier fetches but still kept
        // alive by local work. Without them, those would pass for local work.
        let mut replaced = format!("::(({marker_ids}) ~ ({released}))");
        // --force frees what a ref publishes now. What upstream replaced stays
        // replaced, or a forced ref rewritten in this fetch would leave its old
        // commits looking like local work. A deleted ref replaced nothing, and
        // its commits restack from the bottom like any released stack.
        if !forced.is_empty() {
            let forced_names = forced.join("|");
            replaced += &format!(
                " | (::at_operation({pre}, remote_bookmarks({forced_names})) \
                 ~ ::remote_bookmarks({forced_names}) ~ ::({released}))"
            );
        }
        jj.define_alias(
            "sync_unpushed()",
            &format!("visible() & mutable() ~ sync_protected() ~ ({replaced})"),
        );
        // Frozen by change ID before any rebase. A scope such as
        // reachable(@, ...) would otherwise shrink as rebases detach commits
        // from @. change_id() rather than a bare change ID, which fails to
        // resolve when divergent. mutable() needs no freezing. Only mutable
        // commits can move, and a scope such as mine() can name thousands of
        // others, enough to overflow a command line.
        let scope = if scope == "mutable()" {
            scope
        } else {
            let changes = jj.log(
                &format!("({scope}) & mutable()"),
                r#""change_id(" ++ change_id ++ ")\n""#,
            )?;
            union(lines(&changes))
        };
        let movable = format!("sync_unpushed() & ({scope})");
        // Fail here, on a bad revset from arguments or config, before
        // anything acts on it.
        jj.log(&movable, r#""""#)?;

        // A forced ref still reached by a protected one gains nothing from
        // --force.
        if !forced.is_empty() {
            let forced_names = forced.join("|");
            let still = jj.log(
                &format!("remote_bookmarks({forced_names}) & {is_pushed}"),
                &(remote_refs("self") + r#".join("\n") ++ "\n""#),
            )?;
            for r in lines(&still) {
                eprintln!("Still protected by a bookmark built on it: {r}");
            }
        }

        Ok(Protection {
            unprotected_names,
            released,
            replaced,
            is_pushed,
            movable,
        })
    }

    /// Only worth a warning when unpushed work sits on the skipped OLD.
    fn warn_skipped(&self, skipped: &[Skipped]) -> Result<()> {
        for (m, flag) in skipped {
            if self
                .jj
                .nonempty(&format!("children({}) & sync_unpushed()", m.old))?
            {
                let what = if m.new.is_none() {
                    "deleted"
                } else {
                    "rewritten"
                };
                eprintln!(
                    "Skipping {}: {what} upstream; pass {flag} to move the work on it",
                    m.r
                );
            }
        }
        Ok(())
    }

    /// Rebases each root in `roots` onto its parents, with those in `old`
    /// replaced by `new`. Records each root's change ID in `rebased`.
    ///
    /// `-o` takes the whole parent list, so a merge keeps its other parents.
    /// `-s` brings the descendants along.
    ///
    /// An earlier rebase can rewrite a later root, so roots are listed by
    /// change ID. A bare change ID fails to resolve when divergent, so each is
    /// narrowed by `roots` again. A rewritten root still matches, since it
    /// keeps the stale parent. Each divergent copy gets its own rebase.
    ///
    /// --skip-emptied drops commits the rebase empties, as after a squash
    /// merge. Commits empty from the start stay.
    fn reparent(&self, roots: &str, old: &str, new: &str, rebased: &mut Vec<String>) -> Result<()> {
        let changes: BTreeSet<String> = lines(&self.jj.log(roots, r#"change_id ++ "\n""#)?)
            .map(str::to_owned)
            .collect();
        for change in changes {
            let commits = self.jj.log(
                &format!("change_id({change}) & ({roots})"),
                r#"commit_id ++ "\n""#,
            )?;
            for commit in lines(&commits) {
                self.jj.mutate(&[
                    "rebase",
                    "--skip-emptied",
                    "-s",
                    commit,
                    "-o",
                    &format!("(parents({commit}) ~ ({old})) | ({new})"),
                ])?;
            }
            rebased.push(format!("change_id({change})"));
        }
        Ok(())
    }

    /// Returns the change IDs of the rebase roots, as revsets.
    fn rebase(&self, active: &[Move], prot: &Protection) -> Result<Vec<String>> {
        let jj = self.jj;
        let mut rebased = Vec::new();

        // Children of OLD, not descendants. Descendants beyond a protected
        // child stay on that child and follow it only when its own ref moves.
        // A child already in NEW's history stays too. That happens when
        // --force frees a ref that moved forward from an OLD still protected
        // by another ref, and rebasing NEW's own ancestors onto NEW would fail.
        for m in active {
            // An unprotected OLD is a commit of a deleted or forced stack. It
            // moves as a root of its own chain below. Rebasing its children
            // here would cut it out.
            if jj.nonempty(&format!("{} & sync_unpushed()", m.old))? {
                continue;
            }
            // A deleted ref has nothing to follow, and trunk() stands in.
            let new = m.new.as_deref().unwrap_or("trunk()");
            self.reparent(
                &format!("children({}) & ({}) ~ ::({new})", m.old, prot.movable),
                &m.old,
                new,
                &mut rebased,
            )?;
        }

        // The bottom of each unprotected stack, sitting on some trunk commit
        // other than the current one, moves to trunk(). Its base may predate
        // this fetch, as when main moved in an earlier sync.
        //
        // Catching up widens this to every local-only root, since no move
        // records how work fell behind when a plain fetch moved trunk(). A
        // root on a commit holding another remote bookmark stays. Its
        // bookmark, such as a release branch, says where it belongs, and the
        // moves above carry it from there.
        let mut restacked = Vec::new();
        if let Some(names) = &prot.unprotected_names {
            restacked.push(format!(
                "::at_operation({}, remote_bookmarks({names})) | ::remote_bookmarks({names}) | ::({})",
                self.pre, prot.released
            ));
        }
        if self.opts.catch_up {
            restacked.push("~children(remote_bookmarks() ~ trunk())".to_owned());
        }
        if !restacked.is_empty() {
            let restacked = restacked
                .iter()
                .map(|r| format!("({r})"))
                .collect::<Vec<_>>()
                .join(" | ");
            self.reparent(
                &format!(
                    "roots(sync_unpushed()) & ({}) & ({restacked}) & children(::trunk() ~ trunk())",
                    prot.movable
                ),
                "::trunk()",
                "trunk()",
                &mut rebased,
            )?;
        }
        // The guard can't tell trunk work from release work when a release
        // branch was cut where the work sits, so it holds both. Run after the
        // rebases, this lists only the roots still behind.
        if self.opts.catch_up {
            let behind = jj.log(
                &format!(
                    "roots(sync_unpushed()) & ({}) & children(::trunk() ~ trunk()) \
                     & children(remote_bookmarks() ~ trunk())",
                    prot.movable
                ),
                &format!(
                    r#""Not catching up " ++ change_id.short() ++ ": its base holds "
                      ++ parents.map(|p| {}.join(", ")).join(", ") ++ "\n""#,
                    remote_refs("p")
                ),
            )?;
            eprint!("{behind}");
        }
        Ok(rebased)
    }

    fn cleanup(&self, all_moves: &[Move], prot: &Protection, rebased: &[String]) -> Result<()> {
        let jj = self.jj;

        // A bookmark advanced locally while upstream rewrote it conflicts after
        // the fetch. Once the rebases put the local side on the remote side, a
        // single head among its targets contains the others. That head must be
        // local-only. A published head would mean a local move backward, which
        // this must not undo.
        let conflicted = jj.query(&[
            "bookmark",
            "list",
            "--conflicted",
            "-T",
            r#"if(!remote, stringify(name) ++ "\n")"#,
        ])?;
        for name in lines(&conflicted) {
            let targets = format!("heads(bookmarks({}))", exact(name));
            if jj.log(&targets, r#""x""#)? == "x"
                && jj.nonempty(&format!("{targets} & sync_unpushed()"))?
            {
                jj.mutate(&["bookmark", "set", &literal(name), "-r", &targets])?;
            }
        }

        // Swapping one parent of a merge can leave one parent an ancestor of
        // another, as with a megamerge of main and a stack restacked onto
        // main. As upstream does, only rebase roots lose such edges.
        // Descendants keep theirs. Roots are tracked by change ID, so every
        // divergent copy of a root counts as one.
        jj.mutate(&[
            "simplify-parents",
            "-r",
            &format!("({}) & sync_unpushed()", union(rebased)),
        ])?;

        // Mark each old position still holding unpushed work, and unmark the
        // rest. This runs over every entry, since a skipped or ambiguous move
        // strands work too.
        for m in all_moves {
            let name = m.r.marker(&m.old);
            // Nothing needs remembering when the ref is back at OLD, when a
            // deletion is moot because another ref still holds OLD, or when OLD
            // itself is local work, such as a closed pull request, which moves
            // as local work.
            let keep = !m.is_noop()
                && !(m.new.is_none() && jj.nonempty(&format!("{} & remote_bookmarks()", m.old))?)
                && jj.nonempty(&format!("{} & visible() ~ sync_unpushed()", m.old))?
                && jj.nonempty(&format!("children({}) & sync_unpushed()", m.old))?;
            if keep {
                if m.marker.is_none() && !jj.nonempty(&format!("bookmarks({})", exact(&name)))? {
                    jj.mutate(&["bookmark", "create", &literal(&name), "-r", &m.old])?;
                }
            } else if let Some(marker) = &m.marker {
                jj.mutate(&["bookmark", "delete", &exact(marker)])?;
            }
        }

        // Commits replaced upstream, once nothing local builds on them. This
        // uses the same keep rule as the first abandon. It runs after the
        // markers update, since a marker still in place would keep its commit.
        let superseded = format!(
            "visible() & mutable() & (sync_protected() | {}) ~ ({})",
            prot.replaced, prot.is_pushed
        );
        jj.mutate(&[
            "abandon",
            "-r",
            &format!("({superseded}) ~ ::((visible_heads() | bookmarks() | @) ~ ({superseded}))"),
        ])
    }
}
