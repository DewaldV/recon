use std::{io::Read, net::SocketAddr, path::PathBuf};

use clap::Parser;
use recon::{
    config,
    storage::Store,
    web::{AppState, WebConfig, hash_password, router},
};

#[derive(Parser)]
#[command(about = "Virgin credit-card review and Monzo pot reconciliation.")]
struct Args {
    /// Backend listener. Caddy should proxy to this loopback address.
    #[arg(long, default_value = "127.0.0.1:7310")]
    listen: SocketAddr,
    /// Browser-facing origin, e.g. https://recon.example.org (no path).
    #[arg(long)]
    external_url: Option<String>,
    /// Runtime file containing an Argon2id password hash; enables password login.
    #[arg(long)]
    password_hash_file: Option<PathBuf>,
    /// JSON file with the Monzo OAuth client_id and client_secret, read when connecting.
    /// Defaults to $XDG_CONFIG_HOME/recon/monzo.json (or ~/.config/recon/monzo.json).
    #[arg(long)]
    monzo_client_file: Option<PathBuf>,
    /// Monzo login page. Only for browser tests with a local stand-in.
    #[arg(long, hide = true, default_value = recon::oauth::AUTH)]
    monzo_auth_url: String,
    /// Read a password from stdin, print its Argon2id hash, and exit.
    #[arg(long, conflicts_with = "backup")]
    hash_password: bool,
    /// Private local directory outside the repository and cloud-sync folders.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Write a verified SQLite snapshot and exit, with the app otherwise stopped.
    #[arg(long)]
    backup: bool,
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("Recon: {error}");
        std::process::exit(1);
    }
}

async fn run() -> recon::Result<()> {
    let args = Args::parse();
    if args.hash_password {
        let mut password = zeroize::Zeroizing::new(String::new());
        std::io::stdin().take(1027).read_to_string(&mut password)?;
        let password = password.strip_suffix('\n').unwrap_or(&password);
        let password = password.strip_suffix('\r').unwrap_or(password);
        println!("{}", hash_password(password)?);
        return Ok(());
    }
    // Validate service settings and reserve the listener before opening the ledger:
    // Store::open can migrate an existing database. Maintenance commands do not
    // need a listener or authentication configuration.
    let server = if args.backup {
        None
    } else {
        if !args.listen.ip().is_loopback() || args.listen.port() == 0 {
            return Err(recon::Error::Invalid(
                "Listen on a loopback address with a nonzero port; use Caddy for HTTPS access."
                    .into(),
            ));
        }
        let external_url = args
            .external_url
            .unwrap_or_else(|| format!("http://{}", args.listen));
        let config = WebConfig::new(&external_url, args.password_hash_file.as_deref())?
            .monzo_client_file(
                args.monzo_client_file
                    .or_else(recon::oauth::default_client_file),
            )
            .monzo_endpoints(recon::oauth::API, &args.monzo_auth_url);
        let listener = tokio::net::TcpListener::bind(args.listen)
            .await
            .map_err(|_| {
                recon::Error::Invalid(format!(
                    "Cannot bind {}. Stop the other process using this port.",
                    args.listen
                ))
            })?;
        Some((config, listener))
    };
    let directory = config::data_directory(args.data_dir)?;
    let store = tokio::task::spawn_blocking(move || Store::open(&directory))
        .await
        .map_err(|_| recon::Error::Worker)??;
    if args.backup {
        let path = tokio::task::spawn_blocking(move || store.backup())
            .await
            .map_err(|_| recon::Error::Worker)??;
        println!("Verified backup: {}", path.display());
        return Ok(());
    }
    let (config, listener) = server.expect("Maintenance commands return before serving");
    let state = AppState::with_config(store, config)?;
    println!(
        "Recon is running. Open it in your browser:\n{}",
        state.startup_url()
    );
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let shutdown_state = state.clone();
    axum::serve(listener, router(state.clone()))
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
            shutdown_state.begin_shutdown();
        })
        .await?;
    state.finish_shutdown().await;
    Ok(())
}
