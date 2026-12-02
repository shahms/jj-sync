# jj-sync

> [!WARNING]
> jj-sync is preliminary work, still being cleaned up. Expect rough edges and
> changes to its flags and behavior.

Fetch, then move your unpushed [jj](https://jj-vcs.github.io/jj/) work to
follow its remote bookmarks.

When a fetch moves a remote bookmark, jj-sync rebases the unpushed work on the
bookmark's old commit onto its new one. Published commits, those a remote
bookmark reaches before or after the fetch, stay where they are unless a flag
below releases them, so a sync never forces a push on its own.

Unpushed work on an older `trunk()` commit also catches up to `trunk()`. Work
on a commit holding another remote bookmark, such as a release branch, does
not. `--no-catch-up` turns this off.

By default jj-sync follows only fast-forwards. These flags handle what
pull-request workflows do to branches:

- `--follow-rewrites` follows a bookmark rewritten upstream, as when a GitHub
  stack is changed in the web UI or with `gh`.
- `--restack-deleted` releases a bookmark deleted upstream, usually because its
  pull request merged, along with the bookmarks stacked on it that don't
  contain `trunk()`. Their commits then move like unpushed work, onto `trunk()`
  for a stack based there. Commits the move leaves empty, such as squash-merged
  ones, are dropped.
- `--force PATTERN` releases the matching remote bookmarks, so their commits
  move too. The next push rewrites them.

A sync moves only work whose bottom commit is in its scope: the revsets given
with `-r`, else a `sync_scope()` revset alias if you define one, else all of
`mutable()`. `--all` ignores `sync_scope()`.

When work can't move yet, as when it needs a flag not given, jj-sync marks its
old base with a bookmark named `jj-sync/<remote>/<name>/<commit>`, so a later
sync can finish the move. The marker is deleted once no unpushed work remains
on it.

See `jj-sync --help` for every option.

## Revset aliases

These aliases show what a sync treats as protected and as unpushed:

```toml
[revset-aliases]
"sync_protected()" = "::remote_bookmarks()"
"sync_unpushed()" = "mutable() ~ sync_protected() ~ ::bookmarks(glob:'jj-sync/*')"
```

Between syncs they match jj-sync's own sets, except that they ignore what
`--force` and `--restack-deleted` would release. `jj log -r 'sync_unpushed()'`
lists the work a sync can move.

During a sync, jj-sync defines both aliases exactly, overriding yours, so a
`sync_scope()` alias can use them.

## Install

```sh
cargo install --locked --git https://github.com/shahms/jj-sync
```

Then add an alias to your jj config, so `jj sync` runs it:

```toml
[aliases]
sync = ["util", "exec", "--", "jj-sync", "--follow-rewrites", "--restack-deleted"]
```

jj-sync drives the `jj` on your `PATH`, and is tested against jj 0.40.0 and
the latest release.

## Undo

A sync runs many jj commands, so one `jj undo` reverts only the last of them.
Whenever a sync changes the repository, it prints the operation to restore
instead:

```
Undo with: jj op restore 0123456789ab
```

## Development

The integration tests build throwaway repositories with the `jj` and `git` on
your `PATH`. Snapshots use [insta](https://insta.rs):

```sh
cargo test
cargo insta review   # after a deliberate behavior change
```

## License

Apache-2.0. See [LICENSE](LICENSE).
