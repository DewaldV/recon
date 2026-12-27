pub mod bank;
pub mod budgets;
pub mod config;
pub mod importer;
mod legacy;
pub mod merchants;
pub mod monzo;
pub mod oauth;
pub mod settings;
pub mod storage;
pub mod transactions;
pub mod transfers;
pub mod web;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("That record was not found.")]
    NotFound,
    #[error("This changed in another tab. Reload and try again.")]
    Stale,
    #[error("Database unavailable or busy. Retry shortly; no partial changes were saved.")]
    Database(#[from] rusqlite::Error),
    #[error("Local storage unavailable. Check the data directory and permissions.")]
    Io(#[from] std::io::Error),
    #[error("The local worker is unavailable. Restart the app.")]
    Worker,
}

pub type Result<T> = std::result::Result<T, Error>;
