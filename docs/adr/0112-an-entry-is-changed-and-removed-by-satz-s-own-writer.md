# 0112 — an entry is changed and removed by satz's own writer

- **Status:** accepted
- **Date:** 2026-11-28
- **Amends:** [0093](0093-delegation-is-a-base-and-its-targets-and-entries-are-added-by-one-writer.md)

## Context

A pack declares a list param with `entries`: the key field that names an entry, its fields, a
pattern per field and the value a field takes when left out. `satz add-entry` adds one entry
to such a list in the estate's own `params {}` and knows nothing but the declaration (ADR
0093). It adds; that record leaves changing and removing an entry as edits of the file. A
program that edits a list of objects for a person — satz-studio's editor for such lists —
then has two ways to the same list: satz's writer to add, and text of its own to change and
remove, with none of the writer's checks.

## Options

**Who changes and removes an entry**

1. **Edits of the file**, as ADR 0093 leaves it. Nothing to build. Each editor of an estate
   writes list literals itself: the key held unique, the pattern of each field, the
   declaration's order and the transpile check are repeated there or left out.
2. **Two commands beside `add-entry`**, `satz set-entry` and `satz remove-entry`, with the
   tools `satz_set_entry` and `satz_remove_entry`. Every change to a list a pack declares with
   `entries` goes through one writer and its checks.

For the decisions below, the pull request that made them and the code name no alternative;
each is stated with what follows from it.

## Decision

Option 2. The two commands live beside `add-entry` in `src/entries.rs` and share its lookups
of the list and its fields.

- **The entry is named by the pair of its key field**, `name=payments`, written as
  `add-entry` takes its fields: `satz set-entry <estate> <list> <key field>=<key>
  [<field>=<value>…]`. That pair names the entry and never changes its key.
  `satz remove-entry <estate> <list> <key>` takes the key alone.
- **`--rename <key>` changes the key.** It is refused when the list holds that key already,
  an entry a pack contributes included, and when the key field's pattern refuses it.
- **`--unset <field>` removes a field**, which then takes the declaration's default. Every
  field but the key may be unset: the declaration makes no other field required, `add-entry`
  lets any of them be left out, and the transpile check refuses an estate whose pack needs the
  field. `<field>=` with nothing after it is what `add-entry` makes of it: an empty string or
  an empty list.
- **A field that is not named keeps its text as written**, so a reference or an interpolation
  in it stays. The entry is written again on one line, its fields in the declaration's order.
- **Only an entry the estate writes in its own params is changed or removed.** An entry a
  pack contributes is refused, naming the file and line of its `contributes_<list>`; an entry
  that comes from the declaring pack's default value is refused, naming that file.
  `Contribution` in satz-core carries its entries as values for that lookup.
- **The write is `add-entry`'s**: the checks first, then `write_edited_satz`, then a
  transpile, and the bytes the file held written back when the transpile refuses the estate.
  The three commands share that step (`keep_if_it_transpiles`). A key the list already holds
  is refused by `add-entry` with a pointer to `satz set-entry`.
- **A field whose declaration states no default is typed by the value it holds**: a list
  stays a list.
- **Both tools are `write` and are annotated destructive**: they replace or remove what the
  entry held, and a second rename or removal of the same key is refused, the key being gone.
- **The answers as data.** `set-entry --format json` is `{ estate, list, key, previous_key,
  set, unset, entry, entries }`, `key` being the key after the change and `previous_key` set
  by `--rename` alone; `remove-entry --format json` is `{ estate, list, key, entry, entries }`.

## Consequences

- An editor adds, changes and removes an entry through satz and writes no list literal of its
  own.
- A comment inside a changed entry, or after it on its line, is lost: the entry is written
  again whole. Comments elsewhere in the file stay.
- An entry a pack contributes, and one from a declaring pack's default value, is changed in
  that pack's file by hand; the refusal names the file.
- A call that changes nothing — no field, no `--unset`, no `--rename` — is refused.
- Nothing an estate held is refused by these commands being there: the list literal a person
  edits by hand transpiles as before.
