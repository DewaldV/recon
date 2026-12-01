//! The ledger: one row per Virgin reference, with plain editable review fields.
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Deserialize;

use crate::{
    Error, Result,
    importer::{self, Row as CsvRow},
    merchants::{self, normalize},
    storage::Store,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    NeedsReview,
    Ready,
    Pending,
    Funded,
    Done,
    Ignored,
}

impl Status {
    pub const ALL: [Status; 6] = [
        Status::NeedsReview,
        Status::Ready,
        Status::Pending,
        Status::Funded,
        Status::Done,
        Status::Ignored,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Status::NeedsReview => "needs_review",
            Status::Ready => "ready",
            Status::Pending => "pending",
            Status::Funded => "funded",
            Status::Done => "done",
            Status::Ignored => "ignored",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Status::NeedsReview => "Needs review",
            Status::Ready => "Ready",
            Status::Pending => "Transfer pending",
            Status::Funded => "Funded",
            Status::Done => "Done",
            Status::Ignored => "Ignored",
        }
    }
    pub fn class(self) -> &'static str {
        match self {
            Status::NeedsReview => "missing",
            Status::Ready | Status::Funded => "success",
            Status::Pending => "warning",
            Status::Done | Status::Ignored => "muted",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Transaction {
    pub id: i64,
    pub reference: String,
    pub kind: String,
    pub date: String,
    pub posting_date: String,
    pub amount_pence: i64,
    pub original_currency: String,
    pub merchant: String,
    pub card: String,
    pub account: String,
    pub category: String,
    pub description: String,
    pub handling: String,
    pub transfer_id: String,
    pub transfer_confirmed: bool,
    pub version: i64,
}

impl Transaction {
    pub fn status(&self) -> Status {
        if !self.transfer_id.is_empty() {
            if self.transfer_confirmed {
                Status::Funded
            } else {
                Status::Pending
            }
        } else if self.handling == "external" {
            Status::Done
        } else if self.handling == "ignored" {
            Status::Ignored
        } else if self.account.is_empty() || self.category.is_empty() {
            Status::NeedsReview
        } else {
            Status::Ready
        }
    }
    /// On a transfer: the amount and account are fixed, details stay editable.
    pub fn locked(&self) -> bool {
        !self.transfer_id.is_empty()
    }
    pub fn amount(&self) -> String {
        money(self.amount_pence)
    }
    pub fn is_credit(&self) -> bool {
        self.amount_pence < 0
    }
}

pub fn money(pence: i64) -> String {
    let magnitude = pence.unsigned_abs();
    format!(
        "{}{}.{:02}",
        if pence < 0 { "-" } else { "" },
        magnitude / 100,
        magnitude % 100
    )
}

const SELECT: &str = "SELECT t.id,t.reference,t.kind,t.transaction_date,t.posting_date,t.amount_pence,
    t.original_currency,t.merchant,t.card,coalesce(t.account,''),coalesce(t.category,''),t.description,
    t.handling,coalesce(t.transfer_id,''),coalesce(f.status='confirmed',0),t.version
    FROM transactions t LEFT JOIN transfers f ON f.id=t.transfer_id";

fn map(r: &Row<'_>) -> rusqlite::Result<Transaction> {
    Ok(Transaction {
        id: r.get(0)?,
        reference: r.get(1)?,
        kind: r.get(2)?,
        date: r.get(3)?,
        posting_date: r.get(4)?,
        amount_pence: r.get(5)?,
        original_currency: r.get(6)?,
        merchant: r.get(7)?,
        card: r.get(8)?,
        account: r.get(9)?,
        category: r.get(10)?,
        description: r.get(11)?,
        handling: r.get(12)?,
        transfer_id: r.get(13)?,
        transfer_confirmed: r.get(14)?,
        version: r.get(15)?,
    })
}

/// Ready totals by allocation. Credits reduce the total.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Total {
    pub count: usize,
    pub pence: i64,
}
impl Total {
    pub fn amount(&self) -> String {
        money(self.pence)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadyTotals {
    pub personal: Total,
    pub joint: Total,
}
impl ReadyTotals {
    pub fn get(&self, allocation: &str) -> &Total {
        if allocation == "joint" {
            &self.joint
        } else {
            &self.personal
        }
    }
    fn add(&mut self, t: &Transaction) -> Result<()> {
        let total = if t.account == "joint" {
            &mut self.joint
        } else {
            &mut self.personal
        };
        total.count += 1;
        total.pence = total
            .pence
            .checked_add(t.amount_pence)
            .ok_or_else(|| Error::Invalid("Total exceeds the supported range.".into()))?;
        Ok(())
    }
}

#[derive(Clone, Default, Deserialize)]
pub struct Filters {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub page: Option<usize>,
    #[serde(default)]
    pub import: String,
}

impl Filters {
    pub fn validate(&self) -> Result<()> {
        if !(self.status.is_empty()
            || self.status == "all"
            || Status::ALL.iter().any(|s| s.key() == self.status))
            || !matches!(self.account.as_str(), "" | "unset" | "personal" | "joint")
            || self.q.len() > 200
            || self.import.len() > 64
        {
            return Err(Error::Invalid("Invalid review filter.".into()));
        }
        Ok(())
    }
    pub fn status(&self) -> &str {
        if self.status.is_empty() {
            "needs_review"
        } else {
            &self.status
        }
    }
    pub fn link(&self, page: usize) -> String {
        let query = serde_urlencoded::to_string([
            ("q", self.q.as_str()),
            ("status", self.status()),
            ("account", self.account.as_str()),
            ("page", page.to_string().as_str()),
        ])
        .expect("filters contain only strings");
        format!("/review?{query}")
    }
}

pub struct ReviewPage {
    pub rows: Vec<Transaction>,
    pub total: usize,
    pub page: usize,
    pub pages: usize,
    pub counts: Vec<(Status, usize)>,
    pub ready: ReadyTotals,
    pub categories: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct ImportResult {
    pub added: usize,
    pub known: usize,
    pub skipped: usize,
    /// New transactions marked done because the file was imported as done.
    pub done: usize,
    pub conflicts: Vec<String>,
    pub unreadable: Vec<(i64, &'static str, String)>,
}

/// A single-transaction edit. Account and handling are fixed once on a transfer.
pub struct Edit {
    pub id: i64,
    pub version: i64,
    pub account: String,
    pub category: String,
    pub description: String,
    pub handling: String,
    pub remember_default: bool,
    pub remember_account: bool,
}

pub struct BulkEdit {
    pub ids: Vec<i64>,
    pub account: Option<String>,
    pub category: Option<String>,
    pub handling: Option<String>,
}

fn valid_handling(handling: &str) -> Result<()> {
    if matches!(handling, "open" | "external" | "ignored") {
        Ok(())
    } else {
        Err(Error::Invalid("Choose open, done or ignored.".into()))
    }
}

/// Insert one parsed row if its reference is new. Returns whether it was added.
pub(crate) fn insert(
    db: &Connection,
    t: &importer::Transaction,
    handling: &str,
    result: &mut ImportResult,
) -> Result<bool> {
    let existing = db
        .query_row(
            "SELECT transaction_date,posting_date,amount_pence,merchant,card FROM transactions WHERE reference=?1",
            [&t.reference],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    if let Some(existing) = existing {
        result.known += 1;
        if existing
            != (
                t.transaction_date.clone(),
                t.posting_date.clone(),
                t.amount_pence,
                t.merchant.clone(),
                t.card.clone(),
            )
        {
            result.conflicts.push(format!(
                "Reference {} · {} · £{} differs from the stored transaction, which was kept.",
                t.reference,
                t.merchant,
                money(t.amount_pence)
            ));
        }
        return Ok(false);
    }
    let d = merchants::defaults(db, &t.merchant, &t.card)?;
    db.execute(
        "INSERT INTO transactions(reference,kind,transaction_date,posting_date,amount_pence,original_currency,merchant,card,account,category,description,handling)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            t.reference,
            t.kind,
            t.transaction_date,
            t.posting_date,
            t.amount_pence,
            t.original_currency,
            t.merchant,
            t.card,
            d.account,
            d.category,
            d.description,
            handling
        ],
    )?;
    result.added += 1;
    Ok(true)
}

impl Store {
    pub fn transactions(&self) -> Result<Vec<Transaction>> {
        Ok(self
            .db
            .prepare(&format!(
                "{SELECT} ORDER BY t.transaction_date DESC,t.id DESC"
            ))?
            .query_map([], map)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn transaction(&self, id: i64) -> Result<Transaction> {
        self.db
            .query_row(&format!("{SELECT} WHERE t.id=?1"), [id], map)
            .optional()?
            .ok_or(Error::NotFound)
    }

    pub fn transfer_transactions(&self, transfer: &str) -> Result<Vec<Transaction>> {
        Ok(self
            .db
            .prepare(&format!(
                "{SELECT} WHERE t.transfer_id=?1 ORDER BY t.transaction_date,t.id"
            ))?
            .query_map([transfer], map)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Add new transactions from a Virgin CSV. Known references are skipped.
    /// With `done`, new transactions are marked done: an old export of work
    /// settled before or outside Recon.
    pub fn import_csv(&mut self, bytes: &[u8], done: bool) -> Result<ImportResult> {
        let rows = importer::parse(bytes)?;
        self.backup()?;
        self.atomic(|s| {
            let mut result = ImportResult::default();
            for row in rows {
                match row {
                    CsvRow::Skipped => result.skipped += 1,
                    CsvRow::Unreadable {
                        record,
                        reason,
                        line,
                    } => result.unreadable.push((record, reason, line)),
                    CsvRow::Transaction(t) => {
                        let handling = if done { "external" } else { "open" };
                        if insert(&s.db, &t, handling, &mut result)? && done {
                            result.done += 1;
                        }
                    }
                }
            }
            Ok(result)
        })
    }

    pub fn ready_totals(&self) -> Result<ReadyTotals> {
        let mut totals = ReadyTotals::default();
        for t in self.transactions()? {
            if t.status() == Status::Ready {
                totals.add(&t)?;
            }
        }
        Ok(totals)
    }

    pub fn review_page(&self, filters: &Filters) -> Result<ReviewPage> {
        filters.validate()?;
        let all = self.transactions()?;
        let mut ready = ReadyTotals::default();
        let mut counts: Vec<(Status, usize)> = Status::ALL.iter().map(|s| (*s, 0)).collect();
        for t in &all {
            let status = t.status();
            if status == Status::Ready {
                ready.add(t)?;
            }
            if let Some(count) = counts.iter_mut().find(|(s, _)| *s == status) {
                count.1 += 1;
            }
        }
        let query = normalize(&filters.q);
        let rows: Vec<_> = all
            .into_iter()
            .filter(|t| {
                (filters.status() == "all" || t.status().key() == filters.status())
                    && (query.is_empty()
                        || normalize(&t.merchant).contains(&query)
                        || normalize(&t.category).contains(&query))
                    && match filters.account.as_str() {
                        "" => true,
                        "unset" => t.account.is_empty(),
                        account => t.account == account,
                    }
            })
            .collect();
        let total = rows.len();
        let pages = total.div_ceil(50).max(1);
        let page = filters.page.unwrap_or(1).clamp(1, pages);
        Ok(ReviewPage {
            rows: rows.into_iter().skip((page - 1) * 50).take(50).collect(),
            total,
            page,
            pages,
            counts,
            ready,
            categories: self.categories()?,
        })
    }

    pub fn edit_transaction(&mut self, edit: Edit) -> Result<Transaction> {
        merchants::valid_account(&edit.account)?;
        valid_handling(&edit.handling)?;
        self.atomic(|s| {
            let current = s.transaction(edit.id)?;
            if current.version != edit.version {
                return Err(Error::Stale);
            }
            if current.locked()
                && (current.account != edit.account || current.handling != edit.handling)
            {
                return Err(Error::Invalid(
                    "This transaction is on a transfer. Its account and handling can't change; cancel the pending transfer first if it was never paid.".into(),
                ));
            }
            let category = merchants::category_name(&s.db, &edit.category)?;
            let description = merchants::description(&edit.description)?;
            s.db.execute(
                "UPDATE transactions SET account=?2,category=?3,description=?4,handling=?5,version=version+1 WHERE id=?1",
                params![
                    edit.id,
                    (!edit.account.is_empty()).then_some(&edit.account),
                    category,
                    description,
                    edit.handling
                ],
            )?;
            if edit.remember_default {
                if category.is_none() {
                    return Err(Error::Invalid(
                        "Enter a category to save it as the merchant default.".into(),
                    ));
                }
                let key = merchants::merchant_key(&s.db, &current.merchant)?;
                let name = s
                    .db
                    .query_row("SELECT name FROM merchants WHERE key=?1", [&key], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()?
                    .unwrap_or(current.merchant.clone());
                merchants::save_default(
                    &s.db,
                    &name,
                    category.as_deref().unwrap_or_default(),
                    &description,
                )?;
            }
            if edit.remember_account {
                if edit.account.is_empty() {
                    return Err(Error::Invalid(
                        "Choose Personal or Joint to remember the account.".into(),
                    ));
                }
                merchants::save_rule(&s.db, &current.merchant, "", &edit.account)?;
            }
            s.transaction(edit.id)
        })
    }

    /// Quick edit from the review list: account and category only.
    pub fn quick_edit(
        &mut self,
        id: i64,
        version: i64,
        account: &str,
        category: &str,
    ) -> Result<Transaction> {
        let current = self.transaction(id)?;
        self.edit_transaction(Edit {
            id,
            version,
            account: account.into(),
            category: category.into(),
            description: current.description,
            handling: current.handling,
            remember_default: false,
            remember_account: false,
        })
    }

    pub fn bulk_edit(&mut self, edit: BulkEdit) -> Result<usize> {
        if edit.ids.is_empty() || edit.ids.len() > 200 {
            return Err(Error::Invalid(
                "Select between 1 and 200 transactions.".into(),
            ));
        }
        if let Some(account) = &edit.account {
            merchants::valid_account(account)?;
        }
        if let Some(handling) = &edit.handling {
            valid_handling(handling)?;
        }
        if edit.account.is_none() && edit.category.is_none() && edit.handling.is_none() {
            return Err(Error::Invalid("Choose a change to apply.".into()));
        }
        self.atomic(|s| {
            let category = match &edit.category {
                Some(value) => Some(merchants::category_name(&s.db, value)?),
                None => None,
            };
            for id in &edit.ids {
                let current = s.transaction(*id)?;
                if current.locked() && (edit.account.is_some() || edit.handling.is_some()) {
                    return Err(Error::Invalid(format!(
                        "{} ({}) is on a transfer, so its account and handling can't change. Nothing was saved.",
                        current.merchant, current.date
                    )));
                }
                s.db.execute(
                    "UPDATE transactions SET
                       account=CASE WHEN ?2 THEN ?3 ELSE account END,
                       category=CASE WHEN ?4 THEN ?5 ELSE category END,
                       handling=coalesce(?6,handling),
                       version=version+1
                     WHERE id=?1",
                    params![
                        id,
                        edit.account.is_some(),
                        edit.account.as_ref().filter(|a| !a.is_empty()),
                        category.is_some(),
                        category.clone().flatten(),
                        edit.handling
                    ],
                )?;
            }
            Ok(edit.ids.len())
        })
    }
}
