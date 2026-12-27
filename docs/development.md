# Development

## Commands

Enter the devenv environment with `direnv allow`, or prefix a command with
`devenv shell --`.

| Command | Purpose |
| --- | --- |
| `cargo run` | Run with the regular data directory. |
| `recon-dev` | Watch/run against `/tmp/opencode/recon-development`. |
| `recon-check` | Check formatting, Clippy with warnings denied, and all Rust tests. |
| `recon-coverage` | Run Rust tests with coverage; print a summary and generate HTML. |
| `recon-browser-check` | Build and run the headless Firefox smoke test. |

Browser checks require free ports **7310** (or set `RECON_SMOKE_PORT`) and **4444**. devenv supplies Python
and geckodriver; install Firefox or set `RECON_FIREFOX` to its executable.
The script uses a temporary database and cleans up its processes.

Tests use synthetic data, a fake bank and a mocked Monzo server. Rust tests cover
CSV parsing, import identity and re-imports, credits, defaults and rules, edits and
statuses, ready totals, budgets, transfers (one per account, labelling, recovery,
explicit match confirmation, delayed visibility, timeout/restart recovery,
cancelling before submission, unknown-transfer detection), the Monzo client's
requests, the upgrade from the versioned schema, hosted authentication and HTTP
protections. Firefox covers password login/logout, SIGTERM/restart, Android
sharing (service-worker share POSTs, retention through login and session expiry,
validation, discard, limits and expiry), import and re-import, HTMX quick edits,
catalogue defaults, bulk edits, handling, account rules, settings, run preview,
budgets (start days, period navigation, persistence and mobile layout), and the
pending-transfer recovery page, the Monzo connect step and its callback page.
Browser checks use a synthetic Monzo client and never contact Monzo. OAuth and
sync tests run against a local mock of Monzo.

`recon-coverage` uses devenv's `cargo-llvm-cov` and matching LLVM tools. Open
`target/llvm-cov/html/index.html` for per-file line, function, and region coverage.
The report covers Rust tests; browser/JavaScript and branch coverage are not included.

## Runtime protections

For the hosted password-login service, HTTPS proxy configuration and NixOS checks,
see [hosting](hosting.md). The startup-link behavior below is the default direct
local mode; hosted mode uses a persistent password and the configured external origin.

- Bind `127.0.0.1:7310`. Each start generates a private URL whose fragment is
  exchanged for an in-memory session and removed from browser history.
- Data routes require an HttpOnly, SameSite=Strict, host-only cookie. Requests
  validate the exact Host; mutations also require Origin and CSRF validation.
  Session bootstrap uses the startup token. Sessions expire after 12 hours or on restart.
- Askama escapes imported text. Assets are local; CSP restricts scripts/styles
  to same-origin files. HTMX evaluation, script execution, and history caching
  are disabled. Responses use `no-store`, framing/MIME protections, and
  `Referrer-Policy: same-origin` ([D021](decisions.md#d021--browser-compatible-referrer-policy-implementation-default-2026-11-01)).
- Uploads are limited to 10 MiB, with 64 KiB multipart overhead. Parsing/SQLite
  work is bounded; SQL is parameterized. Upload filenames are display metadata.
- Android sharing uses an installable manifest and a root-scoped service worker.
  Only share-target POSTs are intercepted; they store pending files in browser
  IndexedDB, not on the server. The public `/share` shell contains no server data;
  `/share/session` requires authentication and supplies the current CSRF token.
  Login return paths accept only a 32-character lowercase hex share ID. See
  [Android sharing](hosting.md#android-csv-sharing) for installation and retention.
  Regenerate the app icons with `python3 tools/generate_icons.py`.
- Errors omit SQL, raw financial rows, and remote response bodies. The Monzo
  access token stays in backend memory and the refresh token is discarded; the
  private startup URL is printed only at launch.
- Monzo's OAuth redirect is cross-site, so it carries no session cookie. The public
  `/monzo/callback` page holds only the code and state and posts them back from
  Recon's origin; completing needs a signed-in session, the Origin check and the
  single-use state (valid for 15 minutes). The Monzo client file must not be
  readable by other users.

Data defaults to `$XDG_DATA_HOME/recon`, falling back to `~/.local/share/recon`.
`--data-dir` must be absolute and outside the repository, `~/Projects`, legacy
recons, and configured sync roots. Existing ancestors are resolved to check symlinks.
Directories use mode 0700; database and lock files use 0600.

Keep live SQLite data outside cloud-sync folders. Known home-directory sync roots
are rejected; add others through colon-separated `RECON_SYNC_ROOTS` paths.

Edits check the transaction's version, so a change made in another tab is
rejected rather than overwritten. A run checks that the set of ready transactions
and the destination settings haven't changed since its preview.

Before calling the deposit API, Recon persists a `submitted` flag. A submitted
transfer cannot be cancelled based on absent transaction history: the deposit
may still be in flight or not yet visible. Migration 0013 treats existing pending
transfers as submitted. User-selected Monzo transaction IDs are also saved before
annotation, so retries retain their correlation across restarts.

## Backups

Recon takes verified SQLite snapshots before imports, before recording a run's
transfers, and before schema upgrades. There is no automatic retention policy.

With the app stopped, create a snapshot manually:

```sh
cargo run -- --backup
```

For a custom database, include its `--data-dir`. Verified snapshots are named
`backups/recon-*.sqlite3`; `pending-*.sqlite3` files are incomplete and must not
be restored.

### Restore

With the app stopped:

1. Create a private local directory (0700).
2. Copy a verified snapshot into it as `recon.sqlite3` (0600).
3. Start with `cargo run -- --data-dir /absolute/path/to/restore`.
4. Check transactions, transfers and settings before adopting the restore.

Startup checks integrity, foreign keys, and schema compatibility.

Monzo is the record of what was paid. Before a run, Recon lists recent Monzo
transactions on each source account and stops if one is labelled with a Recon
transfer this database doesn't know about, which is what a restore from before a
run looks like. The scan is limited to recent history (at most 85 days). It can't
detect older transfers or a deposit that was never labelled (for example, if the
restore lost a transfer that failed before labelling). After restoring, check
**Transfers** against the Monzo app before running.

Earlier versions kept an `execution.guard` file next to the database. It is no
longer used and can be deleted after upgrading.
