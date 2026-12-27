//! Monzo account history, used only for budgets. Nothing here can fund or move money:
//! runs read `transactions`, and these rows live in their own table.
use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Local, NaiveDate, NaiveTime, TimeZone, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::Value;

use crate::{
    Error, Result,
    merchants::{self, normalize},
    settings::valid_id,
    storage::Store,
    transactions::money,
};

/// Monzo only lists the last 90 days once a login is more than 5 minutes old.
const RECENT: Duration = Duration::days(85);
/// Re-read recent history on each sync: pending payments settle, change or disappear.
const OVERLAP: Duration = Duration::days(30);
const PAGE: usize = 50;
/// The card provider whose CSV Recon imports. Its purchases are already in budgets,
/// so repayments to it don't count unless the user says so.
const CARD_PROVIDER: &str = "virgin money";

/// One Monzo transaction, reduced to what budgets need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub monzo_id: String,
    pub date: String,
    pub amount_pence: i64,
    pub name: String,
    pub detail: String,
    pub payee: String,
    pub pending: bool,
    pub counted: bool,
    pub monzo_category: String,
    /// The pot money moved to or from; empty for other payments.
    pub pot_id: String,
    pub notes: String,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("").trim()
}

fn first<'a>(values: &[&'a str]) -> &'a str {
    values.iter().find(|v| !v.is_empty()).copied().unwrap_or("")
}

impl Entry {
    /// `None` for transactions that never moved money (declined, reversed or zero).
    pub fn parse(value: &Value) -> Result<Option<Self>> {
        let invalid = || {
            Error::Invalid("Monzo returned an unexpected transaction. Nothing was saved.".into())
        };
        let id = text(value, "id");
        let amount = value["amount"].as_i64().ok_or_else(invalid)?;
        let amount_pence = amount.checked_neg().ok_or_else(invalid)?;
        if !valid_id(id, "tx_") || value["currency"] != "GBP" {
            return Err(invalid());
        }
        if amount == 0 || !text(value, "decline_reason").is_empty() || value["is_reversed"] == true
        {
            return Ok(None);
        }
        let date = DateTime::parse_from_rfc3339(text(value, "created"))
            .map_err(|_| invalid())?
            .with_timezone(&Local)
            .date_naive()
            .to_string();
        let (merchant, counterparty) = (&value["merchant"], &value["counterparty"]);
        let detail = text(value, "description");
        let merchant_id = first(&[
            text(merchant, "group_id"),
            text(merchant, "id"),
            merchant.as_str().unwrap_or(""),
        ]);
        let scheme = text(value, "scheme");
        let pot_id = match text(&value["metadata"], "pot_id") {
            "" if !scheme.contains("pot") => "",
            "" if valid_id(detail, "pot_") => detail,
            "" => "unknown",
            id => id,
        };
        let pot = !pot_id.is_empty();
        let card = !pot
            && (scheme.contains("mastercard") || (scheme.is_empty() && !merchant_id.is_empty()));
        // Bank transfers get a new anonymous user ID each time; use the name instead.
        let user = Some(text(counterparty, "user_id"))
            .filter(|id| !id.starts_with("anonuser"))
            .unwrap_or("");
        let name = first(&[
            text(merchant, "name"),
            text(counterparty, "name"),
            detail,
            "Unknown",
        ]);
        let repayment = amount < 0 && normalize(name) == CARD_PROVIDER;
        let identity = [
            ("merchant", merchant_id),
            ("account", text(counterparty, "account_id")),
            ("user", user),
            ("name", text(counterparty, "name")),
            ("detail", detail),
        ]
        .into_iter()
        .find(|(_, v)| !v.is_empty())
        .map(|(kind, v)| format!("{kind}:{}", normalize(v)))
        .unwrap_or_else(|| format!("transaction:{id}"));
        let direction = if amount < 0 { "out" } else { "in" };
        Ok(Some(Self {
            monzo_id: id.into(),
            date,
            amount_pence,
            name: name.into(),
            detail: detail.into(),
            payee: format!("{direction}:{identity}"),
            pending: card && text(value, "settled").is_empty(),
            // Money out counts, and so do card refunds. Pots, card repayments and other
            // money in don't. `classify` makes the exceptions that need saved data.
            counted: !pot && !repayment && (amount < 0 || (card && value["is_load"] != true)),
            monzo_category: text(value, "category").into(),
            pot_id: pot_id.into(),
            notes: text(value, "notes").into(),
        }))
    }
}

#[derive(Clone, Debug)]
pub struct BankRow {
    pub id: i64,
    pub account: String,
    pub date: String,
    pub amount_pence: i64,
    pub name: String,
    pub detail: String,
    pub pending: bool,
    pub counted: bool,
    pub category: String,
    pub version: i64,
    pub monzo_category: String,
    pub notes: String,
}

impl BankRow {
    /// The note, when it says more than the name and description already do.
    pub fn note(&self) -> &str {
        if self.notes == self.name || self.notes == self.detail {
            ""
        } else {
            &self.notes
        }
    }
    pub fn amount(&self) -> String {
        money(self.amount_pence)
    }
    pub fn is_credit(&self) -> bool {
        self.amount_pence < 0
    }
    pub fn needs_review(&self) -> bool {
        self.counted && self.category.is_empty()
    }
}

const SELECT: &str = "SELECT id,account,date,amount_pence,name,detail,pending,counted,coalesce(category,''),version,monzo_category,notes FROM bank_transactions";

fn map(r: &Row<'_>) -> rusqlite::Result<BankRow> {
    Ok(BankRow {
        id: r.get(0)?,
        account: r.get(1)?,
        date: r.get(2)?,
        amount_pence: r.get(3)?,
        name: r.get(4)?,
        detail: r.get(5)?,
        pending: r.get(6)?,
        counted: r.get(7)?,
        category: r.get(8)?,
        version: r.get(9)?,
        monzo_category: r.get(10)?,
        notes: r.get(11)?,
    })
}

/// How far a Monzo account's history has been downloaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coverage {
    pub account: String,
    pub monzo_account: String,
    pub from: NaiveDate,
    pub synced_at: DateTime<Utc>,
}

impl Coverage {
    pub fn synced(&self) -> String {
        self.synced_at
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M")
            .to_string()
    }
}

/// A Monzo pot, as listed by Monzo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pot {
    pub pot_id: String,
    pub name: String,
}

impl Pot {
    pub fn parse(value: &Value) -> Result<Self> {
        let pot_id = text(value, "id");
        if !valid_id(pot_id, "pot_") {
            return Err(Error::Invalid(
                "Monzo returned an unexpected pot. Nothing was saved.".into(),
            ));
        }
        Ok(Self {
            pot_id: pot_id.into(),
            name: text(value, "name").into(),
        })
    }
}

/// A pot that can be marked as saving up for a card Recon doesn't import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PotChoice {
    pub pot_id: String,
    pub account: String,
    pub name: String,
    pub card: bool,
}

/// Everything read from Monzo for one account.
pub struct Download {
    pub plan: SyncPlan,
    pub entries: Vec<Entry>,
    pub pots: Vec<Pot>,
}

/// One account to download, and from when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPlan {
    pub account: String,
    pub monzo_account: String,
    pub since: DateTime<Utc>,
}

impl SyncPlan {
    /// Whether Monzo only lists this much history just after connecting.
    pub fn needs_fresh_login(&self, now: DateTime<Utc>) -> bool {
        now - self.since > RECENT
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Review,
    Counted,
    Excluded,
}

impl View {
    pub const ALL: [View; 3] = [View::Review, View::Counted, View::Excluded];
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "" | "review" => Ok(View::Review),
            "counted" => Ok(View::Counted),
            "excluded" => Ok(View::Excluded),
            _ => Err(Error::Invalid("Invalid Monzo filter.".into())),
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            View::Review => "review",
            View::Counted => "counted",
            View::Excluded => "excluded",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            View::Review => "Needs a category",
            View::Counted => "In budgets",
            View::Excluded => "Not counted",
        }
    }
    fn condition(self) -> &'static str {
        match self {
            View::Review => "counted=1 AND category IS NULL",
            View::Counted => "counted=1 AND category IS NOT NULL",
            View::Excluded => "counted=0",
        }
    }
}

pub struct BankPage {
    pub rows: Vec<BankRow>,
    pub page: usize,
    pub pages: usize,
    pub counts: Vec<(View, usize)>,
}

pub struct BankEdit {
    pub id: i64,
    pub version: i64,
    pub counted: bool,
    pub category: String,
    /// Apply to this payee's other payments, now and on later syncs.
    pub remember: bool,
}

/// The pots runs deposit into. Their purchases are imported, so they never count here.
const RUN_POTS: &str = "SELECT personal_pot FROM settings UNION SELECT joint_pot FROM settings";

/// An existing category matching Monzo's. Never creates one.
fn matching_category(db: &Connection, monzo: &str) -> Result<Option<String>> {
    let key = normalize(monzo);
    // Monzo says "holidays"; accept the singular too.
    Ok(db
        .query_row(
            "SELECT name FROM categories WHERE normalized IN (?1,?2) ORDER BY normalized=?1 DESC LIMIT 1",
            [key.as_str(), key.strip_suffix('s').unwrap_or(&key)],
            |r| r.get(0),
        )
        .optional()?)
}

/// Whether a payment pays off a card whose purchases are counted elsewhere: it is sent
/// to an imported card's number, or a card's pot released the same amount that day.
fn repays_card(db: &Connection, account: &str, entry: &Entry) -> Result<bool> {
    if entry.amount_pence <= 0 || entry.payee.starts_with("out:merchant:") {
        return Ok(false);
    }
    let number: String = entry.detail.split_whitespace().collect();
    if (15..=19).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()) {
        let known: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM transactions WHERE card=?1)",
            [&number[number.len() - 4..]],
            |r| r.get(0),
        )?;
        if known {
            return Ok(true);
        }
    }
    Ok(db.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM bank_transactions
             WHERE account=?1 AND date=?2 AND amount_pence=?3 AND pot_id!=''
             AND (pot_id IN ({RUN_POTS}) OR pot_id IN (SELECT pot_id FROM bank_pots WHERE card=1)))"
        ),
        params![account, entry.date, -entry.amount_pence],
        |r| r.get(0),
    )?)
}

/// Whether an unedited entry counts, and its category: a remembered payee wins, then
/// card pots and repayments, then the merchant default, then a match for Monzo's category.
fn classify(db: &Connection, account: &str, entry: &Entry) -> Result<(bool, Option<String>)> {
    if let Some(saved) = db
        .query_row(
            "SELECT counted,category FROM bank_payees WHERE account=?1 AND payee=?2",
            [account, &entry.payee],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
    {
        return Ok(saved);
    }
    if !entry.pot_id.is_empty() {
        let card: bool = db.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM bank_pots WHERE pot_id=?1 AND card=1 AND pot_id NOT IN ({RUN_POTS}))"
            ),
            [&entry.pot_id],
            |r| r.get(0),
        )?;
        if !card || entry.amount_pence <= 0 {
            return Ok((false, None));
        }
        // Monzo tags every pot transfer "savings" until someone changes it.
        let category = match entry.monzo_category.as_str() {
            "savings" => None,
            tag => matching_category(db, tag)?,
        };
        return Ok((true, category));
    }
    if !entry.counted || repays_card(db, account, entry)? {
        return Ok((false, None));
    }
    for name in [&entry.name, &entry.detail] {
        if let Some(category) = merchants::defaults(db, name, "")?.category {
            return Ok((true, Some(category)));
        }
    }
    Ok((true, matching_category(db, &entry.monzo_category)?))
}

/// Recheck whether stored money out counts, after the pots or cards it depends on
/// change. Edited rows, and rows whose treatment is unchanged, are left alone.
pub(crate) fn reclassify(db: &Connection) -> Result<()> {
    let rows: Vec<(i64, String, bool, Entry)> = db
        .prepare(
            "SELECT id,account,counted,monzo_id,date,amount_pence,name,detail,payee,pending,monzo_category,pot_id,notes
             FROM bank_transactions WHERE edited=0 AND amount_pence>0",
        )?
        .query_map([], |r| {
            let (name, pot_id): (String, String) = (r.get(6)?, r.get(11)?);
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                Entry {
                    monzo_id: r.get(3)?,
                    date: r.get(4)?,
                    amount_pence: r.get(5)?,
                    detail: r.get(7)?,
                    payee: r.get(8)?,
                    pending: r.get(9)?,
                    // As `Entry::parse` decides for money out.
                    counted: pot_id.is_empty() && normalize(&name) != CARD_PROVIDER,
                    monzo_category: r.get(10)?,
                    notes: r.get(12)?,
                    name,
                    pot_id,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (id, account, was_counted, entry) in rows {
        let (counted, category) = classify(db, &account, &entry)?;
        if counted != was_counted {
            db.execute(
                "UPDATE bank_transactions SET counted=?2,category=?3,version=version+1 WHERE id=?1",
                params![id, counted, category],
            )?;
        }
    }
    Ok(())
}

impl Store {
    /// The configured accounts and how far back each needs reading. The first sync
    /// starts where the card history does, so both sources cover the same period.
    pub fn sync_plan(&self, now: DateTime<Utc>) -> Result<Vec<SyncPlan>> {
        let settings = self.settings()?;
        let coverage = self.coverage()?;
        let first: Option<String> =
            self.db
                .query_row("SELECT min(transaction_date) FROM transactions", [], |r| {
                    r.get(0)
                })?;
        let start = first
            .and_then(|d| NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok())
            .and_then(|d| {
                Local
                    .from_local_datetime(&d.and_time(NaiveTime::MIN))
                    .earliest()
            })
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or(now - RECENT);
        let plan: Vec<_> = ["personal", "joint"]
            .iter()
            .filter_map(|account| settings.destination(account))
            .map(|d| SyncPlan {
                since: coverage
                    .iter()
                    .find(|c| c.account == d.allocation && c.monzo_account == d.account_id)
                    .map_or(start, |c| c.synced_at - OVERLAP),
                account: d.allocation,
                monzo_account: d.account_id,
            })
            .collect();
        if plan.is_empty() {
            return Err(Error::Invalid(
                "Save your Monzo account IDs in Settings before syncing.".into(),
            ));
        }
        Ok(plan)
    }

    pub fn coverage(&self) -> Result<Vec<Coverage>> {
        let rows = self
            .db
            .prepare("SELECT account,monzo_account,covered_from,synced_at FROM bank_syncs ORDER BY account DESC")?
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(account, monzo_account, from, synced)| {
                Ok(Coverage {
                    account,
                    monzo_account,
                    from: from.parse().map_err(|_| Error::Worker)?,
                    synced_at: synced.parse().map_err(|_| Error::Worker)?,
                })
            })
            .collect()
    }

    /// Save every account's download together. Returns how many entries are new.
    pub fn save_sync(&mut self, downloads: &[Download], started: DateTime<Utc>) -> Result<usize> {
        self.atomic(|s| {
            let mut added = 0;
            for Download { plan, entries, pots } in downloads {
                for pot in pots {
                    s.db.execute(
                        "INSERT INTO bank_pots(pot_id,account,name) VALUES(?1,?2,?3)
                         ON CONFLICT(pot_id) DO UPDATE SET account=excluded.account,name=excluded.name",
                        params![pot.pot_id, plan.account, pot.name],
                    )?;
                }
                let since = plan.since.with_timezone(&Local).date_naive().to_string();
                let listed: BTreeSet<&str> = entries.iter().map(|e| e.monzo_id.as_str()).collect();
                // A payment that was declined, reversed or dropped is no longer listed.
                // The first day may only be partly covered, so leave it alone.
                let stored: Vec<(i64, String)> =
                    s.db.prepare(
                        "SELECT id,monzo_id FROM bank_transactions WHERE account=?1 AND date>?2 AND pending=1",
                    )?
                    .query_map([&plan.account, &since], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                for (id, monzo_id) in stored {
                    if !listed.contains(monzo_id.as_str()) {
                        s.db.execute("DELETE FROM bank_transactions WHERE id=?1", [id])?;
                    }
                }
                for e in entries {
                    let (counted, category) = classify(&s.db, &plan.account, e)?;
                    let known: bool = s.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM bank_transactions WHERE monzo_id=?1)",
                        [&e.monzo_id],
                        |r| r.get(0),
                    )?;
                    added += usize::from(!known);
                    s.db.execute(
                        "INSERT INTO bank_transactions(monzo_id,account,date,amount_pence,name,detail,payee,pending,counted,category,monzo_category,pot_id,notes)
                         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
                         ON CONFLICT(monzo_id) DO UPDATE SET
                           date=excluded.date,amount_pence=excluded.amount_pence,name=excluded.name,
                           detail=excluded.detail,payee=excluded.payee,pending=excluded.pending,
                           monzo_category=excluded.monzo_category,pot_id=excluded.pot_id,notes=excluded.notes,
                           counted=CASE WHEN edited=1 THEN counted ELSE excluded.counted END,
                           category=CASE WHEN edited=1 THEN category ELSE excluded.category END",
                        params![
                            e.monzo_id, plan.account, e.date, e.amount_pence, e.name, e.detail,
                            e.payee, e.pending, counted, category, e.monzo_category, e.pot_id, e.notes
                        ],
                    )?;
                }
                s.db.execute(
                    "INSERT INTO bank_syncs(account,monzo_account,covered_from,synced_at) VALUES(?1,?2,?3,?4)
                     ON CONFLICT(account) DO UPDATE SET
                       covered_from=CASE WHEN monzo_account=excluded.monzo_account
                         THEN min(covered_from,excluded.covered_from) ELSE excluded.covered_from END,
                       monzo_account=excluded.monzo_account,synced_at=excluded.synced_at",
                    params![plan.account, plan.monzo_account, since, started.to_rfc3339()],
                )?;
            }
            s.db.execute(
                "UPDATE bank_transactions SET name=p.name FROM bank_pots p
                 WHERE p.pot_id=bank_transactions.pot_id AND p.name!='' AND p.name!=bank_transactions.name",
                [],
            )?;
            // A repayment can be listed before the pot withdrawal that identifies it.
            reclassify(&s.db)?;
            Ok(added)
        })
    }

    /// Pots that could be saving up for a card, leaving out the ones runs use.
    pub fn pot_choices(&self) -> Result<Vec<PotChoice>> {
        Ok(self
            .db
            .prepare(&format!(
                "SELECT pot_id,account,name,card FROM bank_pots WHERE pot_id NOT IN ({RUN_POTS})
                 ORDER BY account,name='',name COLLATE NOCASE,pot_id"
            ))?
            .query_map([], |r| {
                Ok(PotChoice {
                    pot_id: r.get(0)?,
                    account: r.get(1)?,
                    name: r.get(2)?,
                    card: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Mark pots as card pots or not, and apply that to everything already downloaded.
    pub fn save_card_pots(&mut self, choices: &[(String, bool)]) -> Result<()> {
        self.atomic(|s| {
            for (pot_id, card) in choices {
                let changed = s.db.execute(
                    &format!(
                        "UPDATE bank_pots SET card=?2 WHERE pot_id=?1 AND pot_id NOT IN ({RUN_POTS})"
                    ),
                    params![pot_id, card],
                )?;
                if changed == 0 {
                    return Err(Error::Stale);
                }
            }
            reclassify(&s.db)
        })
    }

    pub fn bank_page(&self, view: View, account: &str, page: usize) -> Result<BankPage> {
        if !matches!(account, "" | "personal" | "joint") {
            return Err(Error::Invalid("Invalid Monzo filter.".into()));
        }
        let mut counts = Vec::new();
        for v in View::ALL {
            let count: i64 = self.db.query_row(
                &format!(
                    "SELECT count(*) FROM bank_transactions WHERE (?1='' OR account=?1) AND {}",
                    v.condition()
                ),
                [account],
                |r| r.get(0),
            )?;
            counts.push((v, count as usize));
        }
        let total = counts
            .iter()
            .find(|(v, _)| *v == view)
            .map_or(0, |(_, n)| *n);
        let pages = total.div_ceil(PAGE).max(1);
        let page = page.clamp(1, pages);
        let rows = self
            .db
            .prepare(&format!(
                "{SELECT} WHERE (?1='' OR account=?1) AND {} ORDER BY date DESC,id DESC LIMIT ?2 OFFSET ?3",
                view.condition()
            ))?
            .query_map(
                params![account, PAGE as i64, ((page - 1) * PAGE) as i64],
                map,
            )?
            .collect::<rusqlite::Result<_>>()?;
        Ok(BankPage {
            rows,
            page,
            pages,
            counts,
        })
    }

    pub fn bank_transaction(&self, id: i64) -> Result<BankRow> {
        self.db
            .query_row(&format!("{SELECT} WHERE id=?1"), [id], map)
            .optional()?
            .ok_or(Error::NotFound)
    }

    /// Counted rows for one account's budget in `[start, end)`.
    pub(crate) fn bank_spending(
        &self,
        account: &str,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Vec<BankRow>> {
        Ok(self
            .db
            .prepare(&format!(
                "{SELECT} WHERE account=?1 AND counted=1 AND date>=?2 AND date<?3 ORDER BY date,id"
            ))?
            .query_map([account, &start.to_string(), &end.to_string()], map)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Returns how many of the payee's other payments were updated too.
    pub fn edit_bank_transaction(&mut self, edit: BankEdit) -> Result<usize> {
        self.atomic(|s| {
            if s.bank_transaction(edit.id)?.version != edit.version {
                return Err(Error::Stale);
            }
            let category = if edit.counted {
                merchants::category_name(&s.db, &edit.category)?
            } else {
                None
            };
            if edit.remember && edit.counted && category.is_none() {
                return Err(Error::Invalid(
                    "Choose a category before applying it to this payee's other payments.".into(),
                ));
            }
            s.db.execute(
                "UPDATE bank_transactions SET counted=?2,category=?3,edited=1,version=version+1 WHERE id=?1",
                params![edit.id, edit.counted, category],
            )?;
            if !edit.remember {
                return Ok(0);
            }
            s.db.execute(
                "INSERT INTO bank_payees(account,payee,counted,category)
                 SELECT account,payee,?2,?3 FROM bank_transactions WHERE id=?1
                 ON CONFLICT(account,payee) DO UPDATE SET counted=excluded.counted,category=excluded.category",
                params![edit.id, edit.counted, category],
            )?;
            Ok(s.db.execute(
                "UPDATE bank_transactions SET counted=?2,category=?3,version=version+1
                 WHERE edited=0 AND (counted!=?2 OR category IS NOT ?3)
                 AND (account,payee)=(SELECT account,payee FROM bank_transactions WHERE id=?1)",
                params![edit.id, edit.counted, category],
            )?)
        })
    }
}
