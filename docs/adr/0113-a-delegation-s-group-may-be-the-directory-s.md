# 0113 — a delegation's estate account user group may be the directory's

- **Status:** accepted
- **Date:** 2026-12-09
- **Amends:** [0110](0110-the-delegation-base-creates-the-estate-account-user-group.md)

## Context

ADR 0110 made `presets/delegation.satz` create each delegation's estate account user group
and rejected an opt-out that leaves the group to the directory. Some organizations provision
that group themselves — synced into Cloud Identity from another identity provider — and the
estate may grant to it but must neither create nor own it: the sync owns its display name,
description and members, and the group outlives any one delegation.

What satz offered did not cover that case:

- `satz adopt --only google_cloud_identity_group --execute --import` imports the group, so
  the estate then manages its display name and description against the sync, and removing
  the delegation's entry deletes the group.
- `suppress` cannot name a block an `each` writes: neither the expanded label nor the
  template label matches, and the first is reported as a suppression that matches nothing.
- A request file holds `contributes_*` params alone, so a workload's team cannot switch the
  group off for its own entry.
- A `.local.satz` fork of the pack carries the whole pack for one line and leaves the
  library's updates behind.

## Options

1. **An entry field `create_group`, `true` by default.** The group block is written with
   `each delegations by name as "deploy_{each.name}_users" when create_group`; an entry with
   `false` writes no group. The grants still name the group by address, and the emitter adds
   a `depends_on` only on a group the estate declares, so they wait for nothing. Costs: one
   field more in the entry, and a second way the group comes about, which the docs state.
2. **A pack param switching the group off for every delegation.** One switch, but an
   organization that syncs some groups and lets the estate create others cannot express it.
3. **Keep 0110: import, or fork the pack.** No change in satz; the estate owns a group it
   must not own, or the operator maintains a fork.

## Decision

Option 1. The default keeps every entry as 0110 wrote it — the plan of an existing estate
does not move. An entry that says `create_group = false` names a group someone else
provisions; Google refuses a grant to a group that does not exist, so it is provisioned
before the apply that adds the entry.

Everything that reads the written resources follows by itself, since no group is written for
such an entry: the transpile's refusal of two groups with one address does not count it,
`satz adopt` finds no group to import, and `satz update-prerequisites` names Groups Admin
only when the estate writes some group.

## Consequences

- `delegation` 2.4 declares the field in `entries delegations`; `satz add-entry`,
  `set-entry` and `check-request` take `create_group=false` like any other field.
- The delegation's interface publishes `estate_account_user_group` in both cases; the
  workload estate does not see the difference.
- Removing an entry with `create_group = false` removes its grants and leaves the group in the
  directory.
- An entry may name with `create_group = false` an address a group of the estate itself has
  — its own estate account user group, a group of S1 or S2 — since only one group is
  created.
