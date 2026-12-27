use std::{
    fs::File,
    path::{Path, PathBuf},
    time::Duration,
};

use fs2::FileExt;
use rusqlite::{Connection, TransactionBehavior};

use crate::{Error, Result, config};

const MIGRATIONS: [&str; 16] = [
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_original_currency.sql"),
    include_str!("../migrations/0003_merchant_review.sql"),
    include_str!("../migrations/0004_recon_handling.sql"),
    include_str!("../migrations/0005_single_queue.sql"),
    include_str!("../migrations/0006_runs.sql"),
    include_str!("../migrations/0007_historical_decisions.sql"),
    include_str!("../migrations/0008_recon_cutover.sql"),
    include_str!("../migrations/0009_import_repairs.sql"),
    include_str!("../migrations/0010_destination_settings.sql"),
    include_str!("../migrations/0011_budgets.sql"),
    include_str!("../migrations/0012_simplify.sql"),
    include_str!("../migrations/0013_transfer_attempts.sql"),
    include_str!("../migrations/0014_bank_transactions.sql"),
    include_str!("../migrations/0015_bank_categories.sql"),
    include_str!("../migrations/0016_card_pots.sql"),
];
/// Migration 12 also copies data out of the earlier schema in Rust.
const SIMPLIFY: usize = 11;

pub struct Store {
    pub(crate) db: Connection,
    pub(crate) directory: PathBuf,
    _lock: File,
}

impl Store {
    /// The closure may read effective fields as well as write; RAII rolls back every error path.
    pub(crate) fn atomic<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let result = f(self)?;
        tx.commit()?;
        Ok(result)
    }
    pub fn open(directory: &Path) -> Result<Self> {
        config::private_directory(directory)?;
        let lock = config::private_file(&directory.join("recon.lock"))?;
        lock.try_lock_exclusive().map_err(|_| {
            Error::Invalid("Another Recon process is using this data directory.".into())
        })?;
        let path = directory.join("recon.sqlite3");
        config::private_file(&path)?;
        let db = Connection::open(&path)?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
        let mut store = Self {
            db,
            directory: directory.to_owned(),
            _lock: lock,
        };
        store.check_integrity()?;
        let version: usize = store
            .db
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > MIGRATIONS.len() {
            return Err(Error::Invalid(
                "Database schema is newer than this app; upgrade Recon before opening it.".into(),
            ));
        }
        if version == 0 {
            let tables: i64 = store.db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )?;
            if tables != 0 {
                return Err(Error::Invalid(
                    "Unversioned nonempty database; refusing to guess its schema.".into(),
                ));
            }
        }
        // A schema-12 database from an unmerged branch would otherwise look current.
        if version > SIMPLIFY && !store.has_table("transactions")? {
            return Err(Error::Invalid(
                "This database's schema doesn't match this version of Recon; it may come from another branch. Open it with the version that created it, or restore a backup.".into(),
            ));
        }
        if version > 0 && version < MIGRATIONS.len() {
            store.backup()?;
        }
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = store
                .db
                .transaction_with_behavior(TransactionBehavior::Exclusive)?;
            tx.execute_batch(sql)?;
            if index == SIMPLIFY {
                crate::legacy::convert(&tx)?;
            }
            tx.pragma_update(None, "user_version", index + 1)?;
            tx.commit()?;
        }
        Ok(store)
    }

    fn has_table(&self, name: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [name],
            |r| r.get(0),
        )?)
    }

    fn check_integrity(&self) -> Result<()> {
        let check: String = self
            .db
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if check != "ok" || self.db.prepare("PRAGMA foreign_key_check")?.exists([])? {
            return Err(Error::Invalid(
                "Database integrity check failed; restore a verified backup before continuing."
                    .into(),
            ));
        }
        Ok(())
    }

    pub fn backup(&self) -> Result<PathBuf> {
        let directory = self.directory.join("backups");
        config::private_directory(&directory)?;
        let suffix = crate::config::random_secret()?;
        let path = directory.join(format!("pending-{suffix}.sqlite3"));
        config::private_file(&path)?;
        let mut destination = Connection::open(&path)?;
        let backup = rusqlite::backup::Backup::new(&self.db, &mut destination)?;
        if backup.step(-1)? != rusqlite::backup::StepResult::Done {
            return Err(Error::Invalid("Backup could not acquire a database lock. Close external database tools and retry.".into()));
        }
        drop(backup);
        let check: String = destination.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if check != "ok"
            || destination
                .prepare("PRAGMA foreign_key_check")?
                .exists([])?
        {
            return Err(Error::Invalid("Backup verification failed.".into()));
        }
        drop(destination);
        let verified = directory.join(format!("recon-{suffix}.sqlite3"));
        std::fs::rename(path, &verified)?;
        Ok(verified)
    }
}
