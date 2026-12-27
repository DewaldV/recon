# Decision log

Initial decisions recorded 2026-11-01. **Agreed** entries capture user-approved direction.
**Preparation default** entries are concrete technical defaults selected to make
Increment 1 implementable; they can be revised with an explicit follow-up entry.
Future changes should supersede entries rather than erase their rationale.

| ID | Status | Decision and rationale |
| --- | --- | --- |
| D001 | Agreed | Build a new standalone `recon` project under `~/Projects/dewaldv`; leave `monzo-cli` and the existing workflow intact. Port useful code selectively rather than transform the CLI or extract a shared library now. |
| D002 | Agreed | Use Rust, a single local application, and SQLite as the persistent ledger. No hosted service or separate frontend service. |
| D003 | Agreed | Use devenv + direnv for tools. No Node/npm frontend tooling. |
| D004 | Agreed | Use Axum + Askama server-rendered HTML + HTMX. Serve a pinned HTMX asset locally, retaining its license; use ordinary CSS and minimal vanilla JavaScript only where necessary. No CDN or bundler. |
| D005 | Agreed | Optimize for exception review, persistent decisions, bulk operations, and explicit approval—not a spreadsheet clone. All transactions remain inspectable. |
| D006 | Agreed | Keep import/review offline and credential-free. Phase 1 cannot move money. Monzo execution is a separately validated Phase 2 capability. |
| D007 | Superseded by D034 | Keep categories locally; use descriptions as Monzo notes. Preserve one deposit per purchase. The documented API does not offer category updates. |
| D008 | Agreed | Retain manual Virgin export/Proton transfer initially; automate downstream work first. Inbox watching is optional later and must never trigger payment approval. |
| D009 | Agreed | Keep source data, databases, backups, and secrets outside the source repository. Read legacy files without modifying them; commit synthetic fixtures only. |
| D010 | Agreed | Preserve merchant/account decisions with provenance. Merchant category/description rules and Personal/Joint rules are separate. Activate historical suggestions only after approval; explicit overrides win. |
| D011 | Agreed | Use integer pennies and strict parsing. Use source identity and persistent handling state rather than `lastpostingdate.txt` as duplicate/payment authority. Surface refunds/fees/ambiguous rows rather than silently discarding them. |
| D012 | Superseded by D034 | Phase 2 uses persisted stable Monzo deduplication keys, immutable approved instructions, explicit confirmation, and separate deposit/note progress. Never repeat a confirmed deposit just to repair a note. |
| D013 | Superseded by D028 | Keep credentials backend-only, injected through `pass-cli run` for online work. Never persist tokens or expose them to browser storage or logs. |
| D014 | Agreed | First increment is CSV import, transaction table, individual Personal/Joint edits, persistence/restart, and safe reimport. Defer merchant rules, historical decisions migration, bulk editing, exports, and all Monzo access. |
| D015 | Preparation default | Scope a nonempty Virgin reference to a configured source-account identity. Preserve references as text, including leading zeros. Reuse identity only after checking canonical financial fields; quarantine missing references and conflicting observations. Never use a merchant/date/amount fingerprint as automatic identity. See the investigation. |
| D016 | Preparation default (implemented) | Version SQL migrations; use SQLite STRICT tables, foreign keys enabled on every connection, and transactional migrations. Use `rusqlite` with bundled SQLite and the online backup API. |
| D017 | Preparation default | Default to `$XDG_DATA_HOME/recon`, falling back to `$HOME/.local/share/recon`; require absolute non-repository, non-cloud-synced paths for overrides. Create private data directories/files. Separate development databases from real data. |
| D018 | Preparation default | Bind IPv4 loopback `127.0.0.1:7310` only. Use a per-start random access token exchanged for an HttpOnly, SameSite=Strict session cookie; CSRF tokens plus exact Host/Origin validation protect mutations. No sensitive HTTP route is available without a session. See the security contract. |
| D019 | Superseded by D034 | Import full source exports without a posting-date cutoff, but label execution history unknown. Account assignment alone is not readiness to pay; old purchases remain ineligible for execution until explicit later disposition. |
| D020 | Superseded by D034 | Source observations and review decisions are append-only. A repeated identical file is a no-op per source account; overlapping files add provenance without overwriting choices. Keep raw file bytes in SQLite initially for transactional archival and consistent backups. |

## Implementation refinements

### D021 — Browser-compatible referrer policy (implementation default, 2026-11-01)

Use `Referrer-Policy: same-origin`, superseding the prepared `no-referrer` default.
The Firefox smoke test showed that `no-referrer` makes the Origin of ordinary
multipart form navigation null. Keep exact Origin validation rather than accepting
null Origins; `same-origin` still prevents referrer disclosure to other origins.

## Additional agreed decisions

### D022 — One review workspace (agreed)

Consolidate individual account allocation and merchant/bulk review into `/review`.
Keep `/purchases` as an authenticated bookmark redirect, not a second screen.
Inline edits retain version/conflict checks and refresh counts, filter membership,
and bulk versions together.

### D023 — Meaning of legacy Paid (user clarified)

`Paid = Yes` means the purchase was handled outside this recon process. For
example, the user's partner purchased on the credit card and independently moved
the corresponding money into the Monzo credit-card pot. Recon must not deposit
for that purchase again. It does **not** mean the credit-card bill itself was repaid.

Increment 3 should map a confirmed matching legacy Yes to **handled externally**,
not generic exclusion: preserve the purchase and its audit history, but exclude it
from outstanding totals, executable exports, and deposits across all recon workspaces.
A generic exclusion remains a separate state with its own reason. Confirm the
source-row match and provenance before migration; this meaning does not resolve
ambiguous matches or prove that `Paid = No` remains outstanding today.

## Further implementation defaults

### D024 — Increment 3 delivery slices (implementation default)

Deliver the large increment in the documented slices, starting with handling,
explicit recon selection, and totals. Historical migration, source-exception
repair, account rules, and export/handoff remain separate later slices. Do not
label the whole increment complete or offer payment/export operations early.

### D025 — Handling and recon scope safeguards (implementation default)

Unknown is a virtual initial handling state, not a fabricated historical decision.
Manual state changes need evidence notes and preview/confirmation. Reopening any
purchase with prior external/excluded history requires explicit confirmation,
even after an intermediate unknown state. Global handling survives imports and
workspace changes. One purchase may belong to only one active recon; archive and
membership events never settle it. Archived selections retain history but are
never ready. SQL constraints and audit triggers back these domain rules.

### D026 — Single queue and automatically recorded runs (agreed)

Supersedes the named-workspace scope in D024/D025. All outstanding purchases belong
to the next recon. Personal and Joint are grouped within one run; filtering and
pagination never determine execution scope. Only one run can be active. Existing
workspace records remain read-only history and do not confer staging approval.

### D027 — Versioned staging and exact rules (agreed)

Staging explicitly confirms outstanding funding and the effective account,
category and note. Relevant source/decision changes invalidate staging. Defaults
never stage automatically. Account precedence is explicit purchase choice,
merchant+card rule, merchant rule, then missing. Clearing a purchase choice returns
to rule fallback. All outstanding blockers and source exceptions must be resolved
before starting. Save and stage is one atomic transaction.

### D028 — Temporary-token execution and automatic notes (updated)

Supersedes `pass-cli` injection in D013. The user supplies a temporary token through
the local form for each execution/resume attempt. The backend holds it only
in memory; never persist or return it. Immutable instructions and keys precede
remote requests, confirmed deposits are skipped on resume, and uncertain retries
retain their original identity. Deposit confirmation removes a purchase from the
outstanding queue, but a run completes only when its notes also complete.

Applying the note is part of execution, immediately after each deposit. This
supersedes the initial manual transaction-ID forms. Use a returned transaction ID
when present; the documented pot response otherwise requires automatic lookup.
Match account-scoped pot debits by currency, amount, submission window and existing
operation markers, excluding occupied mappings and unrelated notes. Recover older
deposits-only runs in complete chronological groups, retaining ambiguous matches
as pending. Reserve mappings before annotation and reuse them on resume. Notes-only
recovery skips deposits and funds checks. The user has confirmed successful live
completion of the existing run using automatic note recovery.

### D029 — Migration, source dispositions and restore guard (implementation default)

Historical CSV rows must match verified Virgin references. Preserve raw bytes,
proposals and prior snapshots; never overwrite existing explicit decisions or run
instructions. Paid Yes can establish external handling when no handling decision
exists; Paid No cannot establish outstanding status. Neither stages purchases.
Source dispositions retain canonical purchases/reject conflicting observations or
explicitly exclude non-purchase observations; they do not manufacture repaired rows.

Persist an independent execution watermark to detect stale database restores.
Missing/stale recovery evidence blocks execution; restoration of both old database
and old watermark still requires external reconciliation. See the restore guide.

## Later implementation records

### D030 — Permanent historical cutover (implemented)

Refines D019: an optional inclusive posting-date boundary leaves completed earlier
reconciliation in historical spreadsheets. Exclude earlier unresolved/outstanding
purchases while retaining their evidence. The boundary applies to future imports,
cannot change once set, and prevents reopening pre-cutover purchases. Active runs
or recorded instructions crossing the boundary block configuration. Migration 0008.

### D031 — Validated extra-column repair (implemented)

Refines D020's identical-file no-op: reuploads may recover unresolved malformed
observations. For standard Virgin layouts, join surplus merchant columns with spaces
to match `monzo batch vcc` names, validating the remaining fields. Preserve original
bytes, link corrected observations, respect manual dispositions and cutover, and
commit recovery atomically after a backup. Migration 0009.

### D032 — Persistent destinations (implemented)

Store versioned Personal/Joint account and pot IDs locally. Changes invalidate run
previews while preserving purchase staging; existing runs retain recorded destinations.
Each execution attempt still requires a temporary token. Migration 0010.

### D033 — NixOS hosting and password login (agreed, 2026-11-15)

Refines D002/D018: support the same single-process SQLite application as a NixOS
service behind Caddy HTTPS. Export a locked Nix flake package and reusable module.
Use an explicit external origin for Host/Origin validation and Secure cookies;
forwarded headers do not establish trust. Keep the backend on loopback.

Hosted access uses a shared password verified against a runtime Argon2id hash
file, supplied through systemd credentials. There is no startup URL token in
hosted mode. Individual browser sessions expire after 12 hours or restart and
can be revoked by signing out. Direct local development retains startup links.
Temporary Monzo credentials and persisted execution identities are unchanged.

SIGTERM/SIGINT stop new work and drain in-flight bank requests to recorded recovery
points before process exit. State and the latest execution guard move together;
NixOS generation rollback does not imply database rollback. See [hosting](hosting.md).

### D034 — Simplified ledger with Monzo as the record of payment (agreed, 2026-12-01)

Supersedes D007, D012, D019 and D020, and the staging, handling-history, cutover,
source-disposition, repair-provenance and execution-guard parts of D025–D031.
See the [simplification plan](simplification-plan.md).

- **Monzo records what was paid.** Each transfer has a uuid. It is the pot
  deposit's deduplication ID and is written to the Monzo transaction as
  `recon_transfer` metadata. A transfer is confirmed when Monzo has a transaction
  carrying its ID. Recovery repeats the normal path: find the labelled
  transaction, adopt a single unlabelled match, ask when several match, or resend
  with the same deduplication ID. A pending transfer can be cancelled only when
  Monzo shows no match. Before a run, a labelled transfer unknown to the database
  blocks it; this replaces `execution.guard`.
- **One deposit per account per run.** Ready items for an account are summed and
  credits are taken off. A zero or negative total is reported and skipped; Recon
  never withdraws from a pot. The Monzo note is a summary; categories stay in
  Recon and feed budgets.
- **Imports only add new references.** Known references are skipped, credits and
  fees are stored like purchases and decided once, pending rows and card payments
  are skipped, and unreadable rows are reported without being stored. Source
  files, observations, dispositions, repair provenance, historical-decision
  imports and the permanent cutover are removed. To bring in old, settled history,
  tick **mark as done** when importing: new transactions from that file are done
  (settled outside Recon) and are never funded. There is no date setting.
- **Plain editable fields, no edit history.** Account, category, description and
  handling are columns with an optimistic version. Ready means an open transaction
  with an account and a category; staging is removed. Defaults and rules fill
  blanks on import and on open, unfunded transactions when saved. A transaction
  on a transfer keeps its account, amount and handling.
- Migration 0012 converts existing data once after a backup and refuses while an
  old-style run is active.

### D035 — Monzo OAuth before a run (agreed, 2026-12-01)

Refines D028: replace the pasted temporary token with a Monzo OAuth connection
made from the Run page (or a transfer page) just before running or retrying.
The client ID and secret are read from `~/.config/recon/monzo.json` by default,
`--monzo-client-file`, or the NixOS `monzoClientFile` credential, and must not be
readable by other users. The access token stays in memory until it expires,
Recon restarts or the user disconnects; the refresh token is discarded, so no
long-lived Monzo credential exists. The cross-site callback lands on a public
page that posts the code back from Recon's origin, where the signed-in session,
Origin check and single-use state protect the exchange.

### D036 — Preserve transfer identity during recovery (2026-12-02)

Refines D034's matching and cancellation behaviour:

- Amount, pot and time matches require explicit confirmation, including a single
  candidate. A persisted user choice or a Recon marker establishes identity.
- Save the chosen Monzo transaction before annotating it. Annotation retries use
  that choice, even after a restart; missing history does not trigger a new deposit.
- Persist submission intent before calling Monzo. Once attempted, a transfer
  cannot be cancelled using absence from transaction history as evidence. Retries
  retain the original deduplication ID. Migration 0013 conservatively treats
  existing transfers as submitted.
- Destination changes invalidate the run preview as well as changes to its totals.

### D037 — Monzo transactions in budgets (agreed, 2026-12-27)

- Monzo history lives in `bank_transactions`, separate from the card ledger, so it
  can't be reviewed for funding or included in a run. Budgets add up both sources.
- Money out and card refunds count. Pot transfers, other money in and
  repayments to Virgin Money don't: the card purchases are already included.
- Categories come from merchant defaults, then Monzo's category when it matches an
  existing one. Anything else waits for a category. A choice can be remembered per
  payee and account.
- The Personal payment to Joint counts as `bills` in Personal. Money arriving in
  Joint isn't spending and doesn't reduce it.
- Syncing is manual and uses the in-memory connection (D035). The first sync starts
  at the earliest card transaction; later ones re-read 30 days before the last sync.

### D038 — Pots for cards Recon doesn't import (agreed, 2026-12-27)

Refines D037, which left out every pot transfer and counted the repayments instead:

- A pot can be marked as a card pot in Settings. Deposits into it are the spending,
  on the day the money is moved, categorised by Monzo's tag. "Savings" is Monzo's
  default for pot transfers, so it means untagged. The pots runs use can't be marked.
- Payments that repay a card don't count. They are recognised by an imported card's
  number as the reference, or by a same-day withdrawal of the same amount from a card
  pot, not by payee: other payments to the same person still count.
- Withdrawals never reduce spending. Money put in a card pot by mistake and taken out
  again needs a manual **Don't count**.
- Pot names and transaction notes are saved on sync. Migration 0016.

## Remaining open decisions

- Merchant pattern/rule language and historical suggestion thresholds.
- Any future withdrawal support (credits currently offset the next transfer only).
- Any Proton acquisition integration, or keeping a Monzo refresh token for unattended runs.
