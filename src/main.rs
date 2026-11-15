use std::{io::Read, net::SocketAddr, path::PathBuf};

use clap::Parser;
use recon::{
    config,
    storage::Store,
    web::{AppState, WebConfig, hash_password, router},
};

#[derive(Parser)]
#[command(about = "Local Virgin credit-card review, staging, and resumable Monzo reconciliation.")]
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
    /// Read a password from stdin, print its Argon2id hash, and exit.
    #[arg(long, conflicts_with_all = ["backup", "start_date", "repair_import"])]
    hash_password: bool,
    /// Private local directory outside the repository and cloud-sync folders.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Write a verified SQLite snapshot and exit, with the app otherwise stopped.
    #[arg(long)]
    backup: bool,
    /// Set a permanent inclusive posting-date start boundary and exit (app must be stopped).
    #[arg(
        long,
        value_name = "YYYY-MM-DD",
        requires = "cutover_reason",
        conflicts_with = "backup"
    )]
    start_date: Option<String>,
    /// Evidence that earlier purchases belong to historical reconciliation.
    #[arg(long, requires = "start_date")]
    cutover_reason: Option<String>,
    /// Retry validated CSV repairs for an archived import, then exit (app stopped).
    #[arg(long, value_name = "IMPORT_ID", conflicts_with_all = ["backup", "start_date"])]
    repair_import: Option<i64>,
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
    let server = if args.backup || args.start_date.is_some() || args.repair_import.is_some() {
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
        let config = WebConfig::new(&external_url, args.password_hash_file.as_deref())?;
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
    let mut store = tokio::task::spawn_blocking(move || Store::open(&directory))
        .await
        .map_err(|_| recon::Error::Worker)??;
    if let Some(id) = args.repair_import {
        let result = tokio::task::spawn_blocking(move || store.repair_import(id))
            .await
            .map_err(|_| recon::Error::Worker)??;
        if let Some(path) = result.backup {
            println!("Verified backup: {}", path.display());
        }
        println!("Recovered {} quarantined source rows.", result.repaired);
        return Ok(());
    }
    if let Some(date) = args.start_date {
        let reason = args.cutover_reason.expect("clap requires cutover evidence");
        let result = tokio::task::spawn_blocking(move || store.set_cutover(&date, &reason))
            .await
            .map_err(|_| recon::Error::Worker)??;
        println!(
            "Verified backup: {}\nExcluded {} pre-cutover purchases; resolved {} pre-cutover source exceptions.",
            result.backup.display(),
            result.excluded,
            result.resolved_exceptions
        );
        return Ok(());
    }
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
        "Recon is running. Execution needs a temporary Monzo token.\nOpen Recon in your browser:\n{}",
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
