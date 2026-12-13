# 0115 — what a merge does to the output is a warning, and a report-only run previews it

- **Status:** accepted
- **Date:** 2026-12-13

## Context

`merge-presets` proves a fork's repoint by transpile identity: it transpiles the estate
before the run and after it, and a difference rolls everything back with "the fork repoint
changed the transpiled output — rolled back everything (this should be impossible)".

The comparison covered the whole run, not the repoint. The same run also writes files the
repoint does not cover, and some of them change what the estate writes:

- an artifact the transpile reads — a catalog, `import-config.yaml`, a `.txt` list;
- the pristine copy of a pack that has a fork beside it, while the estate still `use`s the
  pristine name (`ForkDiffRefreshed`);
- a pack the `use` walk did not count as used (`UnusedOverwritten`).

With a fork in the same run, any such change was blamed on the repoint and the whole merge
rolled back — an error for a library change that is legitimate and only needs reading.
Without a fork, the same changes went through with nothing said at all. And `--report-only`
did not transpile, so it could not tell in advance whether the output would move: a merge
from satz-studio failed, or silently changed the plan, with no way to look first.

## Options

1. **Keep the whole-run proof.** Costs the false rollback above, and the silent change in a
   run without a fork.
2. **Drop the proof.** The repoint is no longer checked, and a `use` the walk missed (a pack
   read through another pack under its pristine name) changes the estate unnoticed.
3. **Prove the repoint alone, warn about the rest, preview it.** The run holds back every
   write that is not part of a repoint, proves the repoints against the baseline, then
   writes the rest and compares the result with the baseline: a difference is a warning
   with the resources that move (the delta an adoption already printed), never a refusal.
   A `--report-only` run makes the merge in a copy of the estate's folder and reports the
   same delta before anything is written. Costs: the copy (the folder without `.git`, the
   HCL folder and the schemas, which the copy reads in place) and its transpiles; every path
   the merge reads or writes — `yaml_dir`, `presets_dir`, `packs_dir`, `interfaces_dir`,
   `include_dirs`, the estate — must lie inside the estate's folder, or the preview refuses
   rather than write outside the copy.

## Decision

Option 3.

- The repoint proof compares the estate with its forks against the estate before them,
  every other write held back. A difference is a `use` the walk did not repoint; the run
  rolls back and names it, with the delta.
- After the run, the output is compared with the baseline. A change is a `Warning` event
  and an `EmissionDelta` event; it does not set `attention`, so it alone neither fails
  `merge-presets` nor satz-studio's merge. An estate that no longer transpiles after the
  merge is a warning that sets `attention`.
- `--report-only` previews the same when its walk would write anything: a copy of the
  folder under the system's temporary directory, merged with the same library and
  `--adopt`, compared, removed. A walk that writes nothing makes no copy. A copy that
  cannot be made, or a merge the copy refuses, is a warning that sets `attention`.
- The transpile's own messages print once per run, from the baseline; the proof, the
  comparison and the copy's transpiles are silent.

## Consequences

- An adoption's delta is now this comparison; its wording is the run's: "what this merge
  changed in the transpiled output" ("would change" for a report-only run).
- `--report-only` exits non-zero where it said nothing before: when the merge would leave
  the estate unable to transpile, or the preview cannot run. `presets/CHANGELOG.md` lists it.
- A release that changes this is a minor (ADR 0010): the same estate merges where it was
  refused.
