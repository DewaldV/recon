# Schema and migrations

The ledger schema is defined in [`migrations/`](../../migrations/) and applied by
`src/storage.rs`. Add a numbered migration for changes; do not rewrite applied SQL.

## Migration map

| Migration | Adds |
| --- | --- |
| [0001](../../migrations/0001_initial.sql) | Source accounts, imports, canonical purchases, observations, account decisions. |
| [0002](../../migrations/0002_original_currency.sql) | Original transaction currency for overlap checks. |
| [0003](../../migrations/0003_merchant_review.sql) | Merchant catalogue, aliases, categories, overrides, audited previews. |
| [0004](../../migrations/0004_recon_handling.sql) | Handling, named workspace status, and membership events. |
| [0005](../../migrations/0005_single_queue.sql) | Single-queue staging, account rules, source dispositions. |
| [0006](../../migrations/0006_runs.sql) | Immutable runs, operations, execution events, transaction mappings. |
| [0007](../../migrations/0007_historical_decisions.sql) | Historical decision import provenance. |
| [0008](../../migrations/0008_recon_cutover.sql) | Permanent posting-date boundary. |
| [0009](../../migrations/0009_import_repairs.sql) | Audited links between original and repaired observations. |
| [0010](../../migrations/0010_destination_settings.sql) | Versioned Personal/Joint account and pot settings. |
| [0011](../../migrations/0011_budgets.sql) | Versioned Personal/Joint monthly start days and category allowances in pennies. |
| [0012](../../migrations/0012_simplify.sql) | The simplified ledger: transactions, transfers, merchants, aliases, rules, budgets, settings. `src/legacy.rs` copies data from 0001–0011 and drops those tables. |

Migrations 0001–0011 only matter for upgrading older databases. A new database
runs them and then 0012, which leaves only the current tables.

## Current tables

| Table | Holds |
| --- | --- |
| `transactions` | One row per Virgin reference. Fixed source fields (dates, signed amount in pennies, merchant, card, original currency) and editable `account`, `category`, `description` and `handling` (`open`, `external` (shown as Done), `ignored`). `transfer_id` links a funded or pending transaction; `version` guards concurrent edits. |
| `transfers` | One Monzo pot deposit: uuid `id` (also the deduplication ID and `recon_transfer` metadata), account, destination, amount, note, `pending`/`confirmed`, Monzo transaction ID, last message and candidate matches. At most one pending transfer per account. |
| `merchants`, `aliases`, `rules` | Merchant defaults by normalized name, exact aliases to a merchant, and Personal/Joint rules per merchant and optional card. |
| `categories` | Category names, unique by normalized name. |
| `budgets`, `budget_amounts` | Start day and version per account, and category allowances. |
| `bank_transactions`, `bank_payees`, `bank_syncs` | Monzo history for budgets, remembered payee choices and sync positions. Runs never read these. |
| `bank_pots` | Monzo pots by ID, with account, name and whether deposits count as spending on another card. |
| `settings` | One row: destinations and a version. |

Invariants:

- A reference is imported once. Re-imports skip it; differing details are reported
  and the stored row is kept.
- A transaction on a transfer is `open` with an account (enforced by a CHECK).
  Its account, amount and handling don't change; Rust enforces this.
- Status is derived: transfer state first, then handling, then whether account and
  category are set.
- Deposits from before 0012 were one per purchase; each became a confirmed
  transfer, keyed by its original deduplication ID.

## Connection and migration policy

- SQLite STRICT tables, foreign keys enabled, three-second busy timeout,
  `synchronous=FULL`, and the default rollback journal.
- An advisory process lock per data directory and serialized database access.
- Each migration and its `user_version` update commit in one exclusive transaction.
  Unsupported newer schemas and nonempty unversioned databases are rejected.
- Existing versioned databases receive a verified snapshot before migration.
  Startup checks integrity and foreign keys.
- SQLite's backup API creates consistent snapshots. Data directories use 0700;
  database/lock files use 0600.

Follow the [restore procedure](../development.md#restore) when restoring a snapshot.
