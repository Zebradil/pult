# ADR 0011: TUI snapshot lifetime, filters and keys

Status: accepted, 2026-12-11

## Context

Spec §11 lists the TUI's views and keys but leaves open when the triage snapshot is renewed, how the flags of
`pult triage` (§8.1) and `pult inbox` (§9.4) combine on one command line, and whether `pult tui` runs re-proposal
(§5.6 names only `pult sync` and `pult triage`).

## Decision

- **Re-proposal:** `pult tui` runs it at start, as `pult triage` does, so batches follow the current rules.
- **Flags:** `pult tui` takes the union. `--rule` narrows the triage view only. `--limit` caps the inbox items and
  the rows per batch. `--tier none` selects inbox threads no rule matched; given alone it leaves the triage view
  empty, since every proposal has a tier. `--filter` initializes the interactive expression (§11.1); the flag
  constraints use the same predicates. Editing the expression narrows the current snapshots, with the inbox limit
  applied to the filtered, sorted items.
- **Snapshot:** `Tab` and inbox actions keep the triage view's snapshot (a row an inbox action decided is reported
  as skipped when the batch is applied). `R` reloads the store and takes a fresh snapshot; `n` and `p` rebuild it
  from the batches of the last reload. Both drop unapplied edits. After `a`, both views are read again from the
  store and the same batch position shows what follows: the next batch, or the
  rows whose write failed.
- **Keys:** inbox `d` and `r` toggle the selected row's staged action; `a` applies the stages after `y`. Leaving
  the inbox, quitting or reloading with stages requires confirmation to discard them. `s` also un-excludes the
  row, as in §8.3. `o` opens only `http://` and `https://` links. `/` edits the filter, `S` cycles sort columns,
  `I` inverts the sort order. `Ctrl-C` clears the filter when editing it and otherwise quits like `q`.
- **Status line:** the outcome counts of `pult triage` (`applied`, `overridden`, `excluded`, `skipped`, `stale`,
  `failed`), then each failed row with its error.
- **Event loop:** a blocking read of the next key, not a poll with a timeout as ADR 0005 sketched: nothing on
  screen changes without a key, since the TUI never polls the forge. Ages refresh on the next key or `R`.

## Consequences

- A batch applied in the TUI is exactly the visible rows of the snapshot, in their displayed order, even after
  inbox actions meanwhile. Filtering or sorting does not change the stored snapshot or its edits.
- One flag set serves both views; a flag that only fits one view is ignored by the other.
