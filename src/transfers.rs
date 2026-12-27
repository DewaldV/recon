//! One Monzo pot deposit per allocation. Monzo is the record of whether money moved.
//!
//! Each transfer has a uuid. It is the deposit's `dedupe_id` and is written to the
//! resulting Monzo transaction as `metadata[recon_transfer]`. Recovery repeats the
//! normal path: look for the marker, confirm an unmarked match with the user, or
//! resend with the same `dedupe_id`. Submitted transfers retain their identity.
use std::{
    collections::BTreeSet,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Error, Result,
    settings::Destination,
    storage::Store,
    transactions::{ReadyTotals, Status, Total, money},
};

/// Allow for clock differences between Recon and Monzo when matching by time.
const CLOCK_MARGIN: chrono::Duration = chrono::Duration::minutes(2);
/// Monzo only lists the last 90 days once a login is more than 5 minutes old.
const LOOKBACK_LIMIT: chrono::Duration = chrono::Duration::days(85);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Candidate {
    pub id: String,
    pub created: String,
}

#[derive(Clone, Debug)]
pub struct Transfer {
    pub id: String,
    pub allocation: String,
    pub account_id: String,
    pub pot_id: String,
    pub amount_pence: i64,
    pub note: String,
    pub status: String,
    pub monzo_transaction_id: String,
    pub message: String,
    pub candidates: Vec<Candidate>,
    pub created_at: String,
    pub count: usize,
    pub submitted: bool,
}

impl Transfer {
    pub fn amount(&self) -> String {
        money(self.amount_pence)
    }
    pub fn pending(&self) -> bool {
        self.status == "pending"
    }
    pub fn cancellable(&self) -> bool {
        self.pending() && !self.submitted && self.monzo_transaction_id.is_empty()
    }
    pub fn allocation_name(&self) -> &'static str {
        allocation_name(&self.allocation)
    }
}

pub fn allocation_name(allocation: &str) -> &'static str {
    if allocation == "joint" {
        "Joint"
    } else {
        "Personal"
    }
}

/// A transaction as listed by the bank, reduced to what matching needs.
#[derive(Clone, Debug, Default)]
pub struct BankTransaction {
    pub id: String,
    pub created: String,
    pub amount: i64,
    pub currency: String,
    pub pot_id: String,
    /// `recon_transfer` metadata, or `recon_operation` from earlier versions.
    pub marker: String,
    pub declined: bool,
}

#[derive(Debug)]
pub enum BankFailure {
    Rejected,
    Unauthorized,
    RateLimited,
    Uncertain,
    Preflight(String),
}

impl BankFailure {
    pub fn message(&self) -> &str {
        match self {
            Self::Rejected => {
                "Monzo rejected the request. Check the destination and available funds, then retry."
            }
            Self::Unauthorized => {
                "Monzo refused access. Approve Recon in the Monzo app (or connect to Monzo again), then retry."
            }
            Self::RateLimited => "Monzo rate limit reached. Retry in a few minutes.",
            Self::Uncertain => {
                "Monzo's response was unclear. Retry: Recon checks Monzo first and reuses the original deposit ID."
            }
            Self::Preflight(message) => message,
        }
    }
}

pub trait Bank: Send + Sync {
    fn preflight(
        &self,
        destinations: &[(Destination, i64)],
    ) -> impl Future<Output = std::result::Result<(), BankFailure>> + Send;
    fn deposit(
        &self,
        transfer: &Transfer,
    ) -> impl Future<Output = std::result::Result<(), BankFailure>> + Send;
    fn transactions(
        &self,
        account_id: &str,
        since: DateTime<Utc>,
    ) -> impl Future<Output = std::result::Result<Vec<BankTransaction>, BankFailure>> + Send;
    fn annotate(
        &self,
        transfer: &Transfer,
        transaction_id: &str,
    ) -> impl Future<Output = std::result::Result<(), BankFailure>> + Send;
    /// How long to wait for a new deposit to appear in the transaction list.
    fn poll_delay(&self) -> Duration {
        Duration::from_secs(1)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    Marked(String),
    Unmarked(Vec<Candidate>),
}

fn timestamp(value: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| Error::Invalid("Invalid timestamp.".into()))
}

/// Find this transfer's Monzo transaction, or the unmarked pot debits that could be it.
pub fn lookup(transfer: &Transfer, listed: &[BankTransaction], known: &BTreeSet<String>) -> Lookup {
    if let Some(tx) = listed.iter().find(|tx| tx.marker == transfer.id) {
        return Lookup::Marked(tx.id.clone());
    }
    let earliest = timestamp(&transfer.created_at)
        .ok()
        .map(|t| t - CLOCK_MARGIN);
    Lookup::Unmarked(
        listed
            .iter()
            .filter(|tx| {
                tx.marker.is_empty()
                    && !tx.declined
                    && tx.currency == "GBP"
                    && tx.pot_id == transfer.pot_id
                    && tx.amount == -transfer.amount_pence
                    && !known.contains(&tx.id)
                    && crate::settings::valid_id(&tx.id, "tx_")
                    && match (earliest, timestamp(&tx.created)) {
                        (Some(earliest), Ok(created)) => created >= earliest,
                        _ => false,
                    }
            })
            .map(|tx| Candidate {
                id: tx.id.clone(),
                created: tx.created.clone(),
            })
            .collect(),
    )
}

pub struct PlanItem {
    pub allocation: String,
    pub total: Total,
    pub destination: Option<Destination>,
    pub problem: String,
}

impl PlanItem {
    pub fn name(&self) -> &'static str {
        allocation_name(&self.allocation)
    }
    pub fn runnable(&self) -> bool {
        self.problem.is_empty()
    }
}

pub struct Plan {
    pub items: Vec<PlanItem>,
    pub pending: Vec<Transfer>,
    pub needs_review: usize,
    /// Changes when the ready set changes, so a stale preview cannot start a run.
    pub token: String,
}

impl Plan {
    pub fn runnable(&self) -> bool {
        self.pending.is_empty() && self.items.iter().any(PlanItem::runnable)
    }
}

fn uuid() -> Result<String> {
    let mut b = [0_u8; 16];
    getrandom::fill(&mut b)
        .map_err(|_| Error::Invalid("Operating system randomness unavailable.".into()))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

const TRANSFER: &str =
    "SELECT f.id,f.allocation,f.account_id,f.pot_id,f.amount_pence,f.note,f.status,
    coalesce(f.monzo_transaction_id,''),f.message,f.candidates,f.created_at,
    (SELECT count(*) FROM transactions t WHERE t.transfer_id=f.id),f.submitted FROM transfers f";

fn map_transfer(r: &rusqlite::Row<'_>) -> rusqlite::Result<Transfer> {
    let candidates: String = r.get(9)?;
    Ok(Transfer {
        id: r.get(0)?,
        allocation: r.get(1)?,
        account_id: r.get(2)?,
        pot_id: r.get(3)?,
        amount_pence: r.get(4)?,
        note: r.get(5)?,
        status: r.get(6)?,
        monzo_transaction_id: r.get(7)?,
        message: r.get(8)?,
        candidates: serde_json::from_str(&candidates).unwrap_or_default(),
        created_at: r.get(10)?,
        count: r.get(11)?,
        submitted: r.get(12)?,
    })
}

impl Store {
    pub fn transfers(&self) -> Result<Vec<Transfer>> {
        Ok(self
            .db
            .prepare(&format!(
                "{TRANSFER} ORDER BY f.created_at DESC,f.allocation"
            ))?
            .query_map([], map_transfer)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn transfer(&self, id: &str) -> Result<Transfer> {
        self.db
            .query_row(&format!("{TRANSFER} WHERE f.id=?1"), [id], map_transfer)
            .optional()?
            .ok_or(Error::NotFound)
    }

    pub fn pending_transfers(&self) -> Result<Vec<Transfer>> {
        Ok(self
            .transfers()?
            .into_iter()
            .filter(Transfer::pending)
            .collect())
    }

    pub fn plan(&self) -> Result<Plan> {
        let settings = self.settings()?;
        let rows = self.transactions()?;
        let mut totals = ReadyTotals::default();
        let mut hasher = Sha256::new();
        hasher.update(format!("destinations:{};", settings.version));
        let mut needs_review = 0;
        for t in &rows {
            match t.status() {
                Status::Ready => {
                    hasher.update(format!("{}:{}:{};", t.id, t.account, t.amount_pence));
                    let total = if t.account == "joint" {
                        &mut totals.joint
                    } else {
                        &mut totals.personal
                    };
                    total.count += 1;
                    total.pence = total.pence.checked_add(t.amount_pence).ok_or_else(|| {
                        Error::Invalid("Total exceeds the supported range.".into())
                    })?;
                }
                Status::NeedsReview => needs_review += 1,
                _ => {}
            }
        }
        let items = ["personal", "joint"]
            .into_iter()
            .map(|allocation| {
                let total = totals.get(allocation).clone();
                let destination = settings.destination(allocation);
                let problem = if total.count == 0 {
                    "Nothing is ready.".into()
                } else if total.pence <= 0 {
                    format!(
                        "Credits outweigh purchases (£{}). Recon never takes money out of a pot, so nothing is transferred; these items stay ready for the next run.",
                        total.amount()
                    )
                } else if destination.is_none() {
                    "Save the account and pot IDs in Settings.".into()
                } else {
                    String::new()
                };
                PlanItem {
                    allocation: allocation.into(),
                    total,
                    destination,
                    problem,
                }
            })
            .collect();
        Ok(Plan {
            items,
            pending: self.pending_transfers()?,
            needs_review,
            token: format!("{:x}", hasher.finalize()),
        })
    }

    /// Record one pending transfer per runnable allocation and link its ready items.
    pub fn create_transfers(&mut self, token: &str) -> Result<Vec<String>> {
        self.backup()?;
        self.atomic(|s| {
            let plan = s.plan()?;
            if plan.token != token {
                return Err(Error::Stale);
            }
            if !plan.pending.is_empty() {
                return Err(Error::Invalid(
                    "Finish or cancel the pending transfer before starting another run.".into(),
                ));
            }
            let date = Utc::now().format("%Y-%m-%d");
            let mut ids = Vec::new();
            for item in plan.items.iter().filter(|i| i.runnable()) {
                let destination = item.destination.as_ref().expect("runnable has destination");
                let id = uuid()?;
                let note = format!(
                    "Recon {date} · {} {} · £{}",
                    item.total.count,
                    if item.total.count == 1 { "transaction" } else { "transactions" },
                    item.total.amount()
                );
                s.db.execute(
                    "INSERT INTO transfers(id,allocation,account_id,pot_id,amount_pence,note,status,submitted) VALUES(?1,?2,?3,?4,?5,?6,'pending',0)",
                    params![id, item.allocation, destination.account_id, destination.pot_id, item.total.pence, note],
                )?;
                let linked = s.db.execute(
                    "UPDATE transactions SET transfer_id=?1,version=version+1
                     WHERE transfer_id IS NULL AND handling='open' AND account=?2 AND category IS NOT NULL",
                    params![id, item.allocation],
                )?;
                if linked != item.total.count {
                    return Err(Error::Stale);
                }
                ids.push(id);
            }
            Ok(ids)
        })
    }

    pub(crate) fn known_bank_transactions(&self) -> Result<BTreeSet<String>> {
        Ok(self
            .db
            .prepare(
                "SELECT monzo_transaction_id FROM transfers WHERE monzo_transaction_id IS NOT NULL",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn transfer_ids(&self) -> Result<BTreeSet<String>> {
        Ok(self
            .db
            .prepare("SELECT id FROM transfers")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn confirm_transfer(&mut self, id: &str, transaction: &str) -> Result<()> {
        let changed = self.db.execute(
            "UPDATE transfers SET status='confirmed',monzo_transaction_id=?2,message='',candidates='[]' WHERE id=?1 AND status='pending'",
            params![id, transaction],
        )?;
        if changed == 0 {
            return Err(Error::Invalid("This transfer is no longer pending.".into()));
        }
        Ok(())
    }

    pub(crate) fn note_transfer(
        &mut self,
        id: &str,
        message: &str,
        candidates: &[Candidate],
    ) -> Result<()> {
        self.db.execute(
            "UPDATE transfers SET message=?2,candidates=?3 WHERE id=?1 AND status='pending'",
            params![
                id,
                message,
                serde_json::to_string(candidates).map_err(|_| Error::Worker)?
            ],
        )?;
        Ok(())
    }

    /// Persist intent before the network call, including calls that time out or crash.
    fn mark_submitted(&mut self, id: &str) -> Result<()> {
        if self.db.execute(
            "UPDATE transfers SET submitted=1 WHERE id=?1 AND status='pending'",
            [id],
        )? != 1
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Keep the user's correlation even if annotating Monzo fails or times out.
    fn select_transaction(&mut self, id: &str, transaction: &str) -> Result<()> {
        if self.db.execute(
            "UPDATE transfers SET monzo_transaction_id=?2 WHERE id=?1 AND status='pending'
             AND (monzo_transaction_id IS NULL OR monzo_transaction_id=?2)",
            params![id, transaction],
        )? != 1
        {
            return Err(Error::Stale);
        }
        Ok(())
    }

    /// Remove an unsubmitted transfer with no bank match. Its items become ready again.
    pub(crate) fn delete_pending_transfer(&mut self, id: &str) -> Result<()> {
        self.atomic(|s| {
            if !s.transfer(id)?.cancellable() {
                return Err(Error::Invalid(
                    "Only an unsubmitted transfer can be cancelled. Retry with its original ID."
                        .into(),
                ));
            }
            s.db.execute(
                "UPDATE transactions SET transfer_id=NULL,version=version+1 WHERE transfer_id=?1",
                [id],
            )?;
            s.db.execute("DELETE FROM transfers WHERE id=?1", [id])?;
            Ok(())
        })
    }

    /// Where to start looking for Recon transfers this database might not know about.
    fn scan_start(&self, account: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
        let latest: Option<String> = self.db.query_row(
            "SELECT max(created_at) FROM transfers WHERE account_id=?1",
            [account],
            |r| r.get(0),
        )?;
        let floor = now - LOOKBACK_LIMIT;
        Ok(latest
            .and_then(|t| timestamp(&t).ok())
            .map(|t| (t - chrono::Duration::days(1)).max(floor))
            .unwrap_or(floor))
    }
}

pub async fn storage<T: Send + 'static>(
    store: Arc<Mutex<Store>>,
    f: impl FnOnce(&mut Store) -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(move || {
        let mut guard = store.lock().map_err(|_| Error::Worker)?;
        f(&mut guard)
    })
    .await
    .map_err(|_| Error::Worker)?
}

fn bank_error(failure: BankFailure) -> Error {
    Error::Invalid(failure.message().into())
}

fn check_shutdown(stopping: &AtomicBool) -> Result<()> {
    if stopping.load(Ordering::SeqCst) {
        return Err(Error::Invalid(
            "Recon is shutting down. Retry the pending transfer after restart.".into(),
        ));
    }
    Ok(())
}

/// Check, create and send this run's transfers. The caller holds the execution permit.
pub async fn run<B: Bank>(
    store: Arc<Mutex<Store>>,
    bank: &B,
    token: String,
    stopping: &AtomicBool,
) -> Result<Vec<String>> {
    let plan = storage(store.clone(), |s| s.plan()).await?;
    if plan.token != token {
        return Err(Error::Stale);
    }
    if !plan.runnable() {
        return Err(Error::Invalid(if plan.pending.is_empty() {
            "Nothing can be transferred yet.".into()
        } else {
            "Finish or cancel the pending transfer before starting another run.".into()
        }));
    }
    let targets: Vec<_> = plan
        .items
        .iter()
        .filter(|i| i.runnable())
        .map(|i| (i.destination.clone().expect("runnable"), i.total.pence))
        .collect();
    check_shutdown(stopping)?;
    bank.preflight(&targets).await.map_err(bank_error)?;
    check_unknown_transfers(store.clone(), bank, &targets).await?;
    check_shutdown(stopping)?;
    let ids = storage(store.clone(), move |s| s.create_transfers(&token)).await?;
    // Each account's transfer is independent: try them all, then report the first problem.
    let mut first_error = None;
    for id in &ids {
        if let Err(error) = send(store.clone(), bank, id, stopping).await {
            first_error.get_or_insert(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(ids),
    }
}

/// Block when Monzo shows a Recon transfer this database has no record of,
/// for example after restoring an old backup.
async fn check_unknown_transfers<B: Bank>(
    store: Arc<Mutex<Store>>,
    bank: &B,
    targets: &[(Destination, i64)],
) -> Result<()> {
    let now = Utc::now();
    for (destination, _) in targets {
        let account = destination.account_id.clone();
        let (since, ids) = storage(store.clone(), move |s| {
            Ok((s.scan_start(&account, now)?, s.transfer_ids()?))
        })
        .await?;
        let listed = bank
            .transactions(&destination.account_id, since)
            .await
            .map_err(bank_error)?;
        if let Some(tx) = listed
            .iter()
            .find(|tx| !tx.marker.is_empty() && !ids.contains(&tx.marker))
        {
            return Err(Error::Invalid(format!(
                "Monzo shows a Recon transfer from {} that this database has no record of. The database may have been restored from an older backup. Restore the latest backup before running again; nothing was sent.",
                tx.created
            )));
        }
    }
    Ok(())
}

/// Bring one pending transfer to confirmed, or leave it pending with a message.
pub async fn send<B: Bank>(
    store: Arc<Mutex<Store>>,
    bank: &B,
    id: &str,
    stopping: &AtomicBool,
) -> Result<()> {
    let key = id.to_owned();
    let (transfer, mut known) = storage(store.clone(), move |s| {
        Ok((s.transfer(&key)?, s.known_bank_transactions()?))
    })
    .await?;
    if !transfer.pending() {
        return Ok(());
    }
    known.remove(&transfer.monzo_transaction_id);
    check_shutdown(stopping)?;
    let since = timestamp(&transfer.created_at)? - CLOCK_MARGIN;
    let result: Result<Outcome> = async {
        let listed = bank
            .transactions(&transfer.account_id, since)
            .await
            .map_err(bank_error)?;
        if let Some(outcome) = settle(bank, &transfer, &listed, &known)
            .await
            .map_err(bank_error)?
        {
            return Ok(outcome);
        }
        let key = transfer.id.clone();
        storage(store.clone(), move |s| s.mark_submitted(&key)).await?;
        check_shutdown(stopping)?;
        bank.deposit(&transfer).await.map_err(bank_error)?;
        for _ in 0..5 {
            tokio::time::sleep(bank.poll_delay()).await;
            let listed = bank
                .transactions(&transfer.account_id, since)
                .await
                .map_err(bank_error)?;
            if let Some(outcome) = settle(bank, &transfer, &listed, &known)
                .await
                .map_err(bank_error)?
            {
                return Ok(outcome);
            }
        }
        Ok(Outcome::NotListed)
    }
    .await;
    let key = id.to_owned();
    match result {
        Ok(Outcome::Confirmed(transaction)) => {
            storage(store, move |s| s.confirm_transfer(&key, &transaction)).await
        }
        Ok(Outcome::NeedsConfirmation(candidates)) => {
            let message = "Confirm which Monzo pot transfer is this one. Matching the amount and time alone doesn't establish its identity.";
            storage(store, move |s| s.note_transfer(&key, message, &candidates)).await?;
            Err(Error::Invalid(message.into()))
        }
        Ok(Outcome::NotListed) => {
            let message = "Monzo hasn't listed this transfer yet. Retry in a minute: Recon keeps your choice and reuses the original deposit ID.";
            storage(store, move |s| s.note_transfer(&key, message, &[])).await?;
            Err(Error::Invalid(message.into()))
        }
        Err(failure) => {
            let message = failure.to_string();
            let saved = message.clone();
            storage(store, move |s| s.note_transfer(&key, &saved, &[])).await?;
            Err(Error::Invalid(message))
        }
    }
}

enum Outcome {
    Confirmed(String),
    NeedsConfirmation(Vec<Candidate>),
    NotListed,
}

/// Only a marker or the user's persisted choice establishes the transaction's identity.
async fn settle<B: Bank>(
    bank: &B,
    transfer: &Transfer,
    listed: &[BankTransaction],
    known: &BTreeSet<String>,
) -> std::result::Result<Option<Outcome>, BankFailure> {
    match lookup(transfer, listed, known) {
        Lookup::Marked(tx) => Ok(Some(Outcome::Confirmed(tx))),
        Lookup::Unmarked(candidates) if !transfer.monzo_transaction_id.is_empty() => {
            if candidates
                .iter()
                .any(|c| c.id == transfer.monzo_transaction_id)
            {
                bank.annotate(transfer, &transfer.monzo_transaction_id)
                    .await?;
                Ok(Some(Outcome::Confirmed(
                    transfer.monzo_transaction_id.clone(),
                )))
            } else {
                // Do not submit another deposit when the chosen receipt disappears.
                Ok(Some(Outcome::NotListed))
            }
        }
        Lookup::Unmarked(candidates) if !candidates.is_empty() => {
            Ok(Some(Outcome::NeedsConfirmation(candidates)))
        }
        Lookup::Unmarked(_) => Ok(None),
    }
}

/// The user picked which Monzo transaction is this transfer.
pub async fn choose<B: Bank>(
    store: Arc<Mutex<Store>>,
    bank: &B,
    id: &str,
    transaction: &str,
) -> Result<()> {
    let key = id.to_owned();
    let (transfer, mut known) = storage(store.clone(), move |s| {
        Ok((s.transfer(&key)?, s.known_bank_transactions()?))
    })
    .await?;
    if !transfer.pending() {
        return Err(Error::Invalid("This transfer is no longer pending.".into()));
    }
    if !transfer.monzo_transaction_id.is_empty() && transfer.monzo_transaction_id != transaction {
        return Err(Error::Invalid(
            "This transfer already has a chosen Monzo transaction. Retry it to finish labelling."
                .into(),
        ));
    }
    known.remove(&transfer.monzo_transaction_id);
    let since = timestamp(&transfer.created_at)? - CLOCK_MARGIN;
    let listed = bank
        .transactions(&transfer.account_id, since)
        .await
        .map_err(bank_error)?;
    let valid = match lookup(&transfer, &listed, &known) {
        Lookup::Marked(tx) => tx == transaction,
        Lookup::Unmarked(candidates) => candidates.iter().any(|c| c.id == transaction),
    };
    if !valid {
        return Err(Error::Invalid(
            "That Monzo transaction doesn't match this transfer. Retry to refresh the choices."
                .into(),
        ));
    }
    let key = id.to_owned();
    let selected = transaction.to_owned();
    storage(store.clone(), move |s| {
        s.select_transaction(&key, &selected)
    })
    .await?;
    bank.annotate(&transfer, transaction)
        .await
        .map_err(bank_error)?;
    let key = id.to_owned();
    let transaction = transaction.to_owned();
    storage(store, move |s| s.confirm_transfer(&key, &transaction)).await
}

/// Cancel only before submission, with no matching transaction in Monzo.
pub async fn cancel<B: Bank>(store: Arc<Mutex<Store>>, bank: &B, id: &str) -> Result<()> {
    let key = id.to_owned();
    let (transfer, known) = storage(store.clone(), move |s| {
        Ok((s.transfer(&key)?, s.known_bank_transactions()?))
    })
    .await?;
    if !transfer.cancellable() {
        return Err(Error::Invalid(
            "This transfer may already have reached Monzo and can't be cancelled. Retry with its original ID.".into(),
        ));
    }
    let since = timestamp(&transfer.created_at)? - CLOCK_MARGIN;
    let listed = bank
        .transactions(&transfer.account_id, since)
        .await
        .map_err(bank_error)?;
    if lookup(&transfer, &listed, &known) != Lookup::Unmarked(Vec::new()) {
        return Err(Error::Invalid(
            "Monzo shows a pot transfer that could be this one, so it can't be cancelled. Retry it instead.".into(),
        ));
    }
    let key = id.to_owned();
    storage(store, move |s| s.delete_pending_transfer(&key)).await
}
