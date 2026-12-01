# Recon

A Virgin Money credit-card reconciliation app, built in Rust with SQLite.
**Import → Review → Run**: bring in new transactions from a Virgin CSV, give each
an account and a category, then move each account's total into its Monzo pot in
one deposit. Monzo holds the record of what was paid; Recon's categories feed budgets.

## Start

Development tools are provided by devenv and direnv.

```sh
direnv allow
cargo run
```

Without direnv, use `devenv shell -- cargo run`.

Open the private startup URL printed in the terminal. Each restart needs a new
URL; your data persists. Stop with Ctrl+C.

Data defaults to `$XDG_DATA_HOME/recon` or `~/.local/share/recon`. Override it with
`cargo run -- --data-dir /absolute/private/local/path`. Keep live data outside the
repository and cloud-sync folders.

Follow the [workflow guide](docs/workflow.md) to import, review, configure
destinations, and run or retry a reconciliation.

## Hosting

Recon provides a [Nix flake and NixOS module](docs/hosting.md) for a systemd
service behind Caddy HTTPS. Hosted access uses a simple password login, configured
through a runtime Argon2id hash file. Build with `nix build`; import
`recon.nixosModules.default` and configure `services.recon` on the host.

## Development

```sh
recon-check
recon-dev
```

`recon-check` runs formatting, Clippy, and Rust tests. `recon-dev` watches the app
using a separate database at `/tmp/opencode/recon-development`.

See [development](docs/development.md) for browser checks, runtime protections,
and backup/restore instructions.

## Documentation

- [Architecture and documentation index](docs/README.md)
- [Decisions](docs/decisions.md)
- [Simplification plan](docs/simplification-plan.md)
