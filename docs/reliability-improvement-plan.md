# Reliability and maintainability improvement plan

Status: proposed, 2026-11-13. Based on the codebase review; implementation has not
started. Changes to execution policy below require a follow-up decision entry,
particularly where they refine D028's automatic-note and run-completion contract.

## Objective and order

Make transaction correlation and recovery reliable, keep blockers discoverable,
and make backups durable before expanding workflow automation or moving execution
to an unattended server process.

| Slice | Priority | Outcome | Dependency |
| --- | --- | --- | --- |
| R1 | High | Prevent incorrect automatic note mappings | None |
| R2 | High | Resolve permanently pending notes with an audit trail | R1 correlation policy |
| R3 | Medium | Find every outstanding source exception | None |
| R4 | Medium | Durably publish verified backups | None |
| R5 | Medium | Manage backup and archived-payload growth | R4 |
| R6 | Medium | Bound review/history query costs | Baseline measurements |
| R7 | Incremental | Clarify execution states and query/module boundaries | Alongside relevant slices |

Implement R1/R2 as the first functional milestone. R3 and R4 are independent small
slices. R5–R7 can follow without delaying the first recovery milestone. The hosting
work should incorporate R1/R2/R4 before using the server for real execution.

## R1 — Strengthen transaction correlation

### Problem

`src/monzo/matching.rs` accepts a single unused transaction with a matching pot,
amount, and time window. An isolated probe reproduced the following:

1. An unrelated, unannotated transfer occurs two seconds before submission.
2. Recon's deposit succeeds, but its transaction is not yet visible in the API.
3. Discovery sees only the unrelated transfer and maps it to Recon's operation.
4. Once both transactions are visible the match is ambiguous, but the earlier
   mapping would already have been persisted and annotated.

Temporary uniqueness is not proof of identity. More polling or a pre-submission
baseline alone cannot rule out concurrent unrelated transfers or delayed baseline
visibility.

### Implementation

- Separate candidate discovery from authoritative mapping. Return structured
  results such as verified, needs confirmation, or unavailable, with reasons.
- Investigate whether Monzo exposes a reliable operation-to-transaction identifier
  beyond the documented pot response. Use returned transaction IDs or an existing
  operation marker only with appropriate account/pot/amount validation.
- Treat unmarked amount/time matches as candidates requiring explicit confirmation
  unless a stronger provider-backed correlation contract is established. A baseline
  of pre-existing transactions can narrow candidates but must not elevate a
  heuristic into proof.
- Preserve mappings before any annotation request and enforce transaction uniqueness
  across operations. A lookup failure must never change deposit confirmation.
- Store the evidence used for a mapping, including its source and relevant remote
  fields, without storing access tokens or full unrelated account histories.

**Product tradeoff:** the conservative fallback may require confirmation after a
deposit because the documented API usually returns a pot, not a transaction. Agree
the correlation policy explicitly; retaining automatic operation should depend on
demonstrable identity evidence, not an arbitrary waiting period.

### Verification

Use mocked API responses with an unrelated transfer visible before the actual
deposit, and assert that the unrelated transfer is never annotated. Cover complete
and partial pagination, concurrent equal amounts, clock skew, existing markers,
occupied mappings, and crash/retry after reserving a mapping.

Primary code: `src/monzo.rs`, `src/monzo/matching.rs`, `src/execution.rs`,
`src/monzo/tests.rs`, `tests/execution.rs`.

## R2 — Audited note recovery

### Problem

`complete_pending_notes` stops execution on unresolved matching, and `finish_run`
requires every note to be complete. Permanently ambiguous candidates or permanent
annotation rejection therefore block both the current run and every future run.

### Implementation

- Add a recovery view to the run page showing the confirmed deposit, immutable note,
  candidate transactions, matching evidence, and the specific reason progress stopped.
- Allow a user to preview and confirm a candidate after fetching and validating the
  transaction. Require an evidence/reason entry and protect the commit against stale
  state and concurrent execution using the existing execution permit.
- Propose a separate terminal annotation disposition: **note waived**, with reason,
  time, and actor where available. This does not mean the note was written. Keep it
  distinguishable in run summaries, history, and later audit exports.
- Keep deposit state authoritative: only confirmed deposits can have a waived note;
  failed/unknown deposits still need reconciliation with their original keys.
- Record resolutions append-only. Review the strict schema checks, views, triggers,
  run-completion predicates, and restore watermark together in a versioned migration.
  Existing instructions, events, and deduplication keys must retain their identities.
- Account for an already-persisted incorrect mapping: an explicit, evidenced
  supersession record must preserve the original mapping and any annotation attempt.
  Do not silently replace an immutable mapping or automatically edit an unrelated
  bank transaction to undo a previous annotation.
- Persist recovery outcomes and failure explanations so a restart does not erase
  the information needed to resume. Scope running status and messages to the run ID.

### Verification

Demonstrate recovery from permanently ambiguous candidates and permanent annotation
rejection, completion with an explicitly waived note, and the ability to start the
next run afterward. Assert zero repeated confirmed deposits, unique effective
mappings, preserved historical mappings, serialized recovery/resume, migration
preservation, and stale-restore rejection after recovery events. Exercise the full
recovery workflow in the browser smoke test.

Primary code: `src/execution.rs`, `src/web/workflow.rs`, `templates/run.html`,
`migrations/`, `tests/execution.rs`, `tests/http.rs`, `tools/browser_smoke.py`.

## R3 — Global exception navigation

### Implementation

- Add a paginated unresolved-exceptions page spanning all imports, including rows
  with no canonical purchase. Show import ID/name, record, classification, evidence,
  and a link to the existing disposition/repair workflow.
- Link the queue's exception count directly to that page.
- Add paginated import history while retaining the convenient recent-import list.
- Derive the global count and listing from the same unresolved predicate, so pending
  transactions, payments, repaired rows, and dispositioned observations agree.
- Index the listing query based on its query plan and use stable ordering.

### Acceptance

An unresolved exception in the first import remains discoverable and actionable
after at least 21 imports. Counts and pages update correctly after disposition and
repair. Filtering never hides a blocker from the global count.

Primary code: `src/storage.rs`, `src/queue.rs`, `src/web.rs`,
`templates/home.html`, `templates/review_workspace.html`, new exception template.

## R4 — Durable backup publication

### Implementation

- Keep using SQLite's backup API and integrity/foreign-key verification.
- Explicitly sync the completed snapshot, rename the pending file, and sync the
  backup directory before reporting success or proceeding with the guarded mutation.
  Ensure a newly created backup directory is durably linked from its parent too.
- Reuse or extract the durable-file publication pattern used for `execution.guard`.
- Treat sync/rename failure as backup failure. Record incomplete files distinctly;
  cleanup must never mistake them for verified snapshots.

### Acceptance

Inject failures at publication boundaries and verify that callers do not continue
with the protected mutation or advertise an unsuccessful backup. Reopen successful
snapshots and check integrity and provenance. Tests verify control flow; a real
power-loss exercise is a separate filesystem-level validation.

Primary code: `src/storage.rs`, `src/execution.rs`, `src/config.rs`, storage tests.

## R5 — Storage lifecycle

- Inventory database, preview, and backup sizes first; expose backup date, schema
  version, execution watermark, and size in a manifest or listing command.
- Add explicit retention configuration and a dry-run prune command. Protect pinned
  migration/cutover/recovery snapshots and preserve the latest successful backup.
  Run retention only after a new backup has been durably verified.
- Introduce content-addressed upload blobs referenced by previews and committed
  imports, rather than repeatedly serializing raw bytes as JSON integer arrays.
- Preserve committed audit evidence. The existing preview immutability triggers
  mean normalization or expiry needs a deliberate migration, not ad hoc deletion.
  Define abandoned-preview retention separately from committed decision history.
- Keep off-host backup and execution-guard recovery policy explicit; deleting old
  snapshots must not roll back the latest known execution evidence.

Acceptance: retained snapshots restore, immutable histories remain readable, repeated
uploads/previews reuse payload storage, and pruning never removes protected records.

## R6 — Query scalability

- Benchmark review pages, individual edits, run history, and imports with synthetic
  multi-year data (for example 10k and 50k purchases, overlapping imports, and growing
  decision/event histories). Record timings, allocations where practical, and query
  plans before choosing indexes or materialization.
- Replace `detail_row()`'s full-ledger load with a targeted effective-row query.
- Page list queries in SQL; calculate global queue counts separately with the same
  eligibility semantics. Preserve snapshot consistency for counts and displayed rows.
- Index rules by normalized merchant/card rather than scanning every rule for each
  purchase. Avoid loading every operation just to render the run-history index.
- Consolidate effective-field resolution so targeted and batch paths cannot diverge
  on aliases, overrides, immutable run snapshots, staging signatures, or conflicts.

Acceptance: semantic parity with existing tests, bounded page result allocations,
and documented improvement against the recorded benchmark. Set a response-time
budget from measurements on the deployment machine rather than inventing one now.

## R7 — Incremental maintainability

- Introduce typed allocation, handling, deposit, and annotation states with explicit
  database/string conversion. Keep invalid persisted values as errors.
- Extract long SQL into named multiline queries and separate review querying,
  catalogue parsing, and preview/commit responsibilities.
- Consolidate repeated worker and durable-file helpers where their concurrency and
  failure contracts genuinely agree.
- Make these changes within the relevant functional slices. Avoid a broad rewrite
  before the correlation and recovery fixes are established.

## Delivery checks

For each functional slice, run `recon-check` and focused fault/regression tests.
Run `recon-browser-check` for UI changes. Test schema upgrades using fixtures with
an active run, confirmed deposits, pending notes, and immutable histories. Record
operator-visible changes in the workflow/recovery guides and append decision-log
entries when the proposed policies are agreed.

Review baseline: formatting and Clippy passed; 122 Rust tests and the Firefox smoke
test passed. Isolated probes reproduced incorrect delayed-visibility matching and
old exceptions disappearing from navigation. Existing passing tests do not cover
those failure cases.
