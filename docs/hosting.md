# Hosting Recon on NixOS

Recon exports `packages.<system>.recon` (also `default`), an app for `nix run`,
and `nixosModules.default`. Supported package platforms are x86_64-linux and
aarch64-linux. The package contains the templates, assets and migrations; only
the state directory and runtime password hash are external.

## Build and check

```sh
nix build
nix flake check
```

The checks build the package, run Rust tests, and run a NixOS VM with Recon behind
Caddy HTTPS. The VM checks login, cookie attributes, state permissions, SIGTERM
shutdown and session invalidation on restart. VM tests require virtualization
support. New files must be tracked by Git before building a Git-backed flake.

For deployment from a matching Linux workstation, `nixos-rebuild` with
`--target-host` builds locally and transfers the Nix closure to the server.
The server does not need to compile Recon. A binary cache is optional; a future
CI builder can publish the same package closure without a separate archive format.

## Password login

Hosted Recon uses a single shared password, with no username or account setup.
Generate a salted Argon2id hash from a password of at least 12 bytes:

```sh
umask 077
mkdir -p "$HOME/.config/recon"
systemd-ask-password 'Recon password:' | nix run . -- --hash-password > "$HOME/.config/recon/password-hash"
```

`--hash-password` reads stdin and prints only the hash. It does not open the
database. The command also works as `cargo run -- --hash-password` in development.
Keep the hash outside source control and the Nix store. Provision it using a
runtime secret manager such as agenix, or a root-readable file on the server.

Passwords are verified in the backend. Each login creates an independent,
12-hour session; signing out revokes that browser's session. Up to 32 sessions
are retained. Sessions are in memory and expire on service restart, but the
password remains the same. Password verification is serialized and rate-limited
globally; incorrect attempts return 401 and throttled attempts return 429.

To rotate the password, replace the runtime hash and restart Recon. All old
sessions are invalidated. Hosted mode disables startup-token authentication and
prints only the ordinary login URL. Monzo access is a separate OAuth connection
made before each run (see below) and is never persisted.

## Import the module

Add Recon to your system flake's inputs and make that input available to the
host configuration:

```nix
inputs.recon = {
  url = "github:DewaldV/recon";
  inputs.nixpkgs.follows = "nixpkgs";
};
```

Then import the module and configure the service:

```nix
{ config, recon, ... }:
{
  imports = [ recon.nixosModules.default ];

  services.recon = {
    enable = true;
    externalUrl = "https://recon.example.org";
    passwordHashFile = config.age.secrets.recon-password-hash.path;
    monzoClientFile = config.age.secrets.recon-monzo-client.path;
    # Defaults: listenAddress = "127.0.0.1"; port = 7310;
  };

  services.caddy.virtualHosts."recon.example.org".extraConfig = ''
    reverse_proxy http://127.0.0.1:7310
  '';
}
```

This assumes the host already enables Caddy and provisions its TLS certificates
and DNS. The `recon` function argument must be passed through your flake's
`specialArgs` or equivalent host helper. Pin updates through the host's flake lock.

The module provides a dedicated `recon` user/group and `/var/lib/recon` state
directory (0700), systemd sandboxing, and restart-on-failure. systemd reads the
password hash and the optional Monzo client file using `LoadCredential`; the
original secrets can remain root-owned.

`monzoClientFile` is JSON with the Monzo OAuth `client_id` and `client_secret`.
Register `<externalUrl>/monzo/callback` (for example
`https://recon.example.org/monzo/callback`) as the client's redirect URL. Without
it, the Run page explains that no Monzo client is configured.
The service sets `HOME` explicitly and passes the data directory to Recon.
`services.recon.package` can override the packaged application.

## Caddy and origin handling

Recon listens on loopback HTTP; Caddy terminates HTTPS and preserves the browser's
Host header. Do not rewrite Host or Origin to the backend address. Recon validates
both against `externalUrl`, not `Forwarded`/`X-Forwarded-*` headers. The external URL
must be an origin only: scheme, hostname and optional port, with no path, query,
fragment or embedded credentials. Subpath hosting is not supported.

Non-local external URLs require HTTPS and a password hash. HTTPS sessions use
Secure, HttpOnly, SameSite=Strict, host-only cookies. Existing CSRF protections
remain active. The module does not open the backend port in the firewall.
Configure access to the Caddy virtual host according to your LAN/VPN policy.

If adding a proxy upload limit, allow at least 10 MiB plus 64 KiB multipart
overhead; Recon enforces its own CSV/body limits. Health checks can use
`https://recon.example.org/health`; direct backend checks must supply the
configured Host header. The health endpoint contains no financial data.

To test password login locally:

```sh
cargo run -- --password-hash-file "$HOME/.config/recon/password-hash"
```

For direct local development without a password hash, Recon retains the
loopback-only startup-link workflow. `--listen` changes the loopback address/port;
the external URL defaults to that listener. For HTTPS hosting, supply both
`--external-url` and `--password-hash-file`.

## Android CSV sharing

After deploying the app, open its usual HTTPS URL in **Chrome on Android** with
Tailscale connected. On the Import page, expand **Share directly from Android**
and wait for “Sharing is ready”. Use Chrome's **Install app** menu entry (on some
versions, **Add to home screen → Install**). Install the app rather than creating
a plain shortcut. Recon should then appear in Android's share chooser for CSVs.

In Virgin, export the transactions, choose **Share → Recon**, sign in with Proton
Pass if prompted, and tap **Import CSV**. The existing import/review workflow
continues. HTTPS and access to the same server hostname are required; keep
Tailscale connected. Nothing needs to be exposed outside your tailnet.

The installed service worker receives the file into this browser's IndexedDB
before opening Recon. It survives navigation, login and server restarts. Files
are sent to the backend only on **Import CSV**, using the ordinary authenticated,
CSRF-protected upload. The app does not cache authenticated pages or API responses.
Pending files are deleted after a successful import or **Discard file**. Up to
five files of 10 MiB each can wait; files older than 24 hours are removed on the
next sharing-page/storage access. Browser data clearing or storage eviction can
also remove them. Open **Import → Share directly from Android → Open pending
shared files** to recover an interrupted flow. This is not an offline app: if
the landing page cannot load, reconnect and open the pending files page.

The manifest accepts common CSV MIME types plus plain text and generic binary,
since exporters may label the same CSV differently. Recon still validates the
actual Virgin CSV format on import. If Recon does not appear, confirm it was
installed in Chrome, look under the chooser's full app list, and try a CSV from
Android's Files app. Reinstall the PWA if an old installation predates sharing
support (import/discard pending files first). The final compatibility check must
use a real Virgin export on the phone; desktop tests cannot emulate Android's
share chooser or the exporter’s MIME labeling.

## State, restart and migration

SIGINT and SIGTERM stop new requests and stop a run between transfers. An
in-flight Monzo request is allowed to finish and its result is recorded before
shutdown. The service waits up to five minutes before systemd forcibly stops it.
An interrupted transfer stays pending; after restart, sign in, connect to Monzo
again and retry it from **Transfers**.

Enabling the NixOS module starts Recon automatically during activation, so the
destination may already have a database open. For initial migration:

1. Stop the original Recon process and wait for it to exit.
2. On the destination, stop `recon.service` with `systemctl stop recon` and confirm
   it is inactive with `systemctl is-active recon` (expected: `inactive`, exit 3).
   Run service-management commands with administrator privileges. Keep both
   instances stopped throughout the transfer; do not activate another NixOS
   configuration or reboot the destination during it.
3. Preserve any existing destination state separately before replacing it. Copy
   the original instance's full data directory into `/var/lib/recon`, preserving
   `recon.sqlite3` and existing backups. Do not
   mix the source ledger with an automatically initialized destination ledger.
4. Set ownership to `recon:recon`, directory permissions to 0700 and file
   permissions to 0600.
5. Start only the destination with `systemctl start recon`. Sign in and inspect
   transfers and settings before running.

Use one authoritative copy of the ledger; don't continue executing against the
old local copy.

See [backup and restore](development.md#backups) for SQLite snapshots.
`--backup` requires the service to be stopped. Retain off-host copies and establish
snapshot retention; local snapshots alone are not off-host backups.

Service startup validates the external URL, listener and password hash and reserves
the backend port before opening the ledger. Configuration errors or an occupied
port therefore cannot trigger a schema migration. Offline maintenance commands
such as `--backup` do not require service or authentication configuration.

Upgrades apply schema migrations at startup and snapshot existing versioned
databases first. Rolling back a NixOS generation does not roll back the database;
an older Recon binary rejects a newer schema. Prefer rolling forward. If restoring
state, follow the [restore procedure](development.md#restore).
