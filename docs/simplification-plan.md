# Simplification plan

Status: **implemented**, 2026-12-01 ([D034](decisions.md)). Supersedes the execution and import parts of the
[reliability plan](reliability-improvement-plan.md) and, once agreed, D007, D012,
D019, D020, D025–D031 in the [decision log](decisions.md).

## Why

Recon's job is small: get Virgin credit-card purchases in, decide Personal or
Joint (and a category for budgeting), then move the right money into the right
Monzo pots. The current system does that, but with a lot of machinery around it:

- 11 migrations, ~30 tables and views, and ~50 triggers. Most annotations are
  append-only version chains with "current_*" views.
- Per-purchase handling states, staging snapshots and signatures, a run state
  machine with separate deposit and note progress, note mappings, a transaction
  matching heuristic and an external `execution.guard` file.
- Import provenance (original bytes, per-file observations, repairs, exception
  decisions), a one-time historical decisions importer and a permanent cutover.

Much of this exists because of two early choices: **one deposit per purchase**
and **Recon as the only record of what was paid**. Changing those two removes
most of the rest.

## Target shape

```
CSV ──► transactions (new references only)
            │  review: account + category + description
            ▼
        ready purchases ──► one transfer per allocation ──► Monzo pot deposit
                                  (uuid)                    metadata[recon_transfer]=uuid
```

Three things are stored locally:

| Table | Holds |
| --- | --- |
| `transactions` | One row per Virgin reference. Immutable source fields plus plain, editable columns: `account`, `category`, `description`, `status`, `transfer_id`. |
| `transfers` | One row per Monzo deposit: `id` (uuid), allocation, account, pot, amount, created time, Monzo transaction ID once found. |
| Existing config | Merchants, aliases, account rules, categories, budgets, destinations: unchanged. |

Monzo is the record of whether money moved. Recon only records what it intends to
move and which purchases a transfer covers.

## 1. Use Monzo metadata as the record of payment

**Today:** run → operation → operation events (deposit state × note state) →
note mappings, plus a matching heuristic for equal-amount deposits, plus an
`execution.guard` watermark to catch stale database restores.

**Proposal:**

1. Creating a transfer generates a uuid. It is stored locally on the transfer and
   on each purchase it covers (`transactions.transfer_id`).
2. The deposit uses the uuid as Monzo's `dedupe_id`, so resending is safe.
3. After the deposit, Recon lists the source account's transactions from the
   transfer's creation time onwards and asks the user to confirm an unlabelled
   pot debit. It writes
   `metadata[recon_transfer]=<uuid>` and a summary note on that transaction.
4. A transfer is **confirmed** when a Monzo transaction carrying its uuid exists.
   Purchases on a confirmed transfer are **funded**.

Recovery is the same code path as normal execution, run again:

| Monzo shows | Action |
| --- | --- |
| A transaction with `recon_transfer=<uuid>` | Confirmed. Save the transaction ID. |
| One or more unmarked pot debits of that amount after creation | Ask the user to confirm the correct one, then annotate it. |
| Nothing | Resend the deposit with the same `dedupe_id`, then look again. |
| A saved user choice | Retry its annotation; if it isn't listed, keep the choice and wait. |

A pending transfer can be **cancelled** only before submission or a user-confirmed
match, and after checking Monzo for matches. Its purchases go back to ready.
Submission intent is saved before the API call, so a timeout or delayed listing
cannot lead to cancellation and a new deposit ID.

**Stale-database protection without a guard file.** Before creating a new
transfer, list recent transactions on each configured account. Block if any has a
`recon_transfer` uuid that is not in the local database. This detects forgotten,
labelled transfers within the history window. Unlabelled or older transfers
still require checking the restored ledger against Monzo.

**Removed:** `recon_runs`, `run_operations`, `operation_events`, `note_mappings`,
`execution.guard`, `src/monzo/matching.rs`, and most of `src/execution.rs`
(deposit/note state machine, notes-only recovery, chronological grouping).

**To check:**
- How long Monzo honours a `dedupe_id`. If it is short, step 3's lookup must
  always run before a resend, not only after a failure. The table above already
  works in that order.
- Monzo limits transaction listing to the last 90 days unless the token was
  approved in the last 5 minutes. The stale-database scan and recovery stay well
  inside that window. Very old pending transfers would need a fresh approval.

## 2. One transfer per allocation, not per purchase

**Today:** each purchase is its own deposit and note, so the run tracks N deposits,
N notes and N transaction mappings.

**Proposal:** a run sums ready purchases by allocation and makes **at most one
deposit per source account**: one for Personal, one for Joint. The note is a
summary, for example `Recon 2026-12-01 · 14 purchases · £482.17`. Categories and
per-purchase detail stay in Recon, which already powers budgets.

The run page becomes a preview, a confirm button and per-allocation progress.
A run is the set of transfers created together. There is no separate run table
unless the history page needs a grouping, and the shared creation time covers that.

**Staging is replaced by `ready` (agreed):** per-purchase *staging* existed so
each purchase's deposit and note were approved individually. With one summary
transfer, the run preview is the approval. A transaction is `ready` once it is
open and has an account and a category. The description is optional, because it
no longer becomes the Monzo note. Excluded or externally handled
purchases become `ignored` or `external`. Staging snapshots, signatures and
"relevant change invalidates staging" logic go away.

**Running ready total (agreed):** review shows the current `ready` total per
allocation (purchases minus offsetting credits), updated as purchases become
ready. This is exactly what the next run would transfer.

**Categories are required (agreed):** a purchase needs an account *and* a
category to become `ready`. Recon's records are the intended source for
category budgets, so every funded purchase must be categorised.

Statuses after this change:

| Status | Meaning | Counts in next transfer? |
| --- | --- | --- |
| `needs_review` | Missing account or category | No |
| `ready` | Complete; not on any transfer | Yes |
| `pending` | On a transfer that is not confirmed yet | No |
| `funded` | On a confirmed transfer | No |
| `external` | Paid outside Recon, for example by a partner | No |
| `ignored` | Not something Recon should fund | No |

`pending` and `funded` are derived from `transfer_id` and the transfer's state,
not stored separately.

**Removed:** `staging_events`, `handling_decisions` (it becomes a status column),
the reopen-confirmation triggers, the per-purchase run-freeze triggers (replaced by
"a purchase with a `transfer_id` cannot change account or amount"), and much of
`src/queue.rs`.

## 3. Imports bring in new transactions, nothing else

**Today:** every upload is archived with its bytes, every row becomes an
observation tied to that file, and credits, fees and malformed rows are
exceptions per observation. Uploading an overlapping file creates new
observations, so the same credit must be resolved again. Historical decisions,
the cutover and the repair path all add to this.

**Proposal:** an import parses the CSV, then for each row:

| Row | Action |
| --- | --- |
| Billed purchase, reference not seen | Insert as `needs_review` (or `ready` if defaults complete it). |
| Billed credit or fee, reference not seen | Insert with `kind = credit` / `fee`, status `needs_review`. |
| Reference already stored | Skip. If key fields differ, list it on the results page. Do not store it or block. |
| Pending | Skip. It comes back when billed. |
| Card payment | Skip. |
| Unparseable (after the existing extra-column repair) | List on the results page with the raw line. Do not store it. |

The results page shows *n new, n already known, n skipped, n could not be read*.
Nothing that comes from an import blocks a run.

Because credits are stored by reference like purchases, they are decided once.
**Credits offset the next transfer (agreed):** a credit is reviewed like a
purchase (account and category) and, once `ready`, reduces that allocation's next
transfer. It can also be marked `ignored` or `external`. Recon never withdraws
from a pot. If an allocation's ready total is zero or negative, the run preview
says so clearly and skips that allocation's transfer. Its ready items stay ready
and carry to the next run. The other allocation still runs.

**Removed:** `imports` (and stored file bytes), `source_observations`,
`exception_decisions`, `observation_repairs`, `historical_sources`,
`historical_matches`, `recon_cutover`; `src/history_import.rs`,
`src/import_repair.rs`, `src/cutover.rs`, the `--repair-import` and
`--start-date` CLI flags, and the "One-time historical decisions" UI. The
extra-column repair stays inside the parser as a pure function.

**To check:** that Virgin credits and fees carry a reference number. If some do
not, they are listed as unreadable rows, like a purchase with no reference today.

## Migration

One migration moves existing data into the new shape. It runs only when no run is
active. It takes a backup first and writes a short report.

| Old | New |
| --- | --- |
| `purchases` + effective account, category and description (rules and overrides resolved) | `transactions` with those values copied as plain columns |
| Confirmed `run_operations` with a mapped transaction | One legacy `transfers` row per operation, status confirmed, Monzo transaction ID kept; purchase `funded` |
| Handling `external` / `excluded` | `external` / `ignored` |
| Before the cutover date | `ignored` (or `external` if already marked) |
| Staged / outstanding | `ready` if complete, else `needs_review` |
| Unresolved credit/fee observations with a reference | `transactions` rows with `needs_review` |
| Other unresolved exceptions | Listed in the migration report only |

Legacy per-purchase transfers stay as history. New runs use summary transfers.
Old tables are dropped in the same migration. The pre-migration backup is the
audit record.

## Implementation notes

- All of the above shipped together as migration 0012, rather than in the separate
  steps below, because each step depended on the new `transactions` table.
- Migration 0013 adds persisted submission intent. D036 refines the original
  automatic matching and cancellation proposal with explicit correlation and
  preservation of submitted transfer IDs.
- A run sends every account's transfer even if an earlier one fails, then reports
  the first problem. Each transfer page shows its own message and recovery options.
- The permanent cutover is replaced by a **mark as done** option on import, for
  an export of old, settled history. There is no date setting. Migration marks
  transactions from before the old cutover as done.
- "Paid externally" is labelled **Done**: settled outside Recon, whether a partner
  paid it or it was reconciled before Recon.
- Merchant defaults and account rules became plain tables too (no version chains),
  and the preview/confirm pages for them were removed.
- The `Budgets` branch has its own, unmerged migration 0012. Recon refuses to open
  a database at schema 12 without the `transactions` table, rather than treating it
  as current. That branch needs rebasing onto this schema before it can merge.

## Delivery order

Each step ships on its own, keeps `recon-check` green, and deletes the code it
replaces in the same change.

1. **Data model.** Add `transactions` with plain editable columns. Migrate data.
   Point review, rules, merchants and budgets at it. Drop version chains,
   `current_*` views and the append-only and revision triggers for these
   annotations. Optimistic concurrency stays, as one `updated_at` or `version`
   column per row.
2. **Imports.** Rewrite import as described in section 3, including credits as
   transactions. Remove observations, exceptions, repair, history import and
   cutover.
3. **Transfers.** Add `transfers`, the summary run, Monzo metadata lookup and
   recovery, and the stale-database scan. Remove the run, operation, note and
   guard machinery and staging.
4. **Docs.** Rewrite the workflow guide, schema and decision log entries to
   match. Archive the phase documents as history.

Step 1 is the largest. Steps 2 and 3 are mostly deletion once it lands.

## Kept as is

Password and session auth, hosting, Android CSV sharing, merchant defaults and
aliases, account rules, budgets, destination settings, temporary per-attempt
tokens, preflight checks (account, pot, balance).

## Decisions (2026-12-01)

1. Staging is replaced by an automatic `ready` status, with a running ready
   total on the review page.
2. Credits offset the same allocation's next transfer. Recon never withdraws
   from a pot. A zero or negative allocation total is reported and skipped.
3. Account and category are both required for `ready`. Categorisation is what
   makes budgets possible later.

4. No edit history. Transactions keep current values only; Monzo and the
   transfer links are the record of what moved.
