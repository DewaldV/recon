# Recon documentation

## Guides

- [Workflow](workflow.md): import, review, defaults and rules, budgets, runs and retries.
- [Development](development.md): commands, runtime protections, and backup/restore.
- [Hosting](hosting.md): NixOS module, Caddy HTTPS, password login and deployment.
- [Decisions](decisions.md): rationale and superseded choices.
- [Schema](phase-1/schema.md): migrations and storage invariants.

## Architecture

Recon is one Rust executable with a local SQLite ledger. Axum serves Askama
templates, HTMX, CSS, and JavaScript from the application. HTTP handlers delegate
to domain modules; SQLite work runs on a bounded blocking worker.

| Code | Responsibility |
| --- | --- |
| `src/main.rs`, `src/config.rs` | CLI, private data paths, loopback startup. |
| `src/storage.rs`, `migrations/` | Opening, migrations, snapshots. |
| `src/legacy.rs` | One-time conversion from the earlier versioned schema. |
| `src/importer.rs` | Virgin CSV parsing, including the extra-column repair. |
| `src/transactions.rs` | The ledger: import, statuses, review edits, ready totals. |
| `src/merchants.rs` | Merchant defaults, aliases, account rules, categories. |
| `src/transfers.rs`, `src/monzo.rs` | Run plan, transfers, Monzo lookup, deposit and labelling. |
| `src/settings.rs` | Personal/Joint account and pot destinations. |
| `src/bank.rs` | Monzo account history for budgets: what counts, categories, syncs. Separate from runs. |
| `src/budgets.rs` | Recurring Personal/Joint category budgets, custom monthly periods and spending totals. |
| `src/web/`, `src/web.rs`, `templates/`, `static/` | HTTP interface and assets. |
| `src/web/auth.rs`, `flake.nix`, `nix/` | Password sessions, proxy origin configuration, packaging and service module. |

Transactions are identified by Virgin reference. Source fields are fixed; account,
category, description and handling are plain columns edited in place. Money uses
integer pennies; credits are negative. A transfer is one Monzo pot deposit per
account per run. Its ID is the deposit's deduplication ID and is written to the
Monzo transaction's metadata, so Monzo is the record of whether it was paid.

Import and review work offline. Running and syncing Monzo transactions need a Monzo
OAuth connection, made from the Run or Monzo page and held in backend memory only.

## Planning and delivery history

Current design: [Simplification plan](simplification-plan.md) (implemented) — Monzo
metadata as the record of payment, one transfer per account, and imports that only
add new transactions. It supersedes the import and execution parts of the earlier
[reliability plan](reliability-improvement-plan.md).

These records describe their original scope. Use the guides above for current behavior.

- [Frontend selection](frontend-options.md)
- [Reference-number investigation](phase-1/reference-investigation.md)
- [Phase 1: Offline import and review](phase-1-import-and-review.md)
  - [Increment 1](phase-1/increment-1.md) · [verification](phase-1/increment-1-verification.md)
  - [Increment 2](phase-1/increment-2.md) · [verification](phase-1/increment-2-verification.md)
  - [Increment 3](phase-1/increment-3.md) · [Slice 1 delivery](phase-1/increment-3-slice-1.md)
- [Phase 2: Monzo execution](phase-2-monzo-execution.md)
- [Phase 3: Workflow improvements](phase-3-workflow-improvements.md) — candidate work.
