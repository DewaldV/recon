//! Recurring category budgets and spending, independent of funding status.
use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Months, NaiveDate};
use rusqlite::{OptionalExtension, params};

pub use crate::transactions::money;
use crate::{
    Error, Result, bank::Coverage, merchants::normalize, storage::Store, transactions::Transaction,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Budget {
    pub allocation: String,
    pub version: i64,
    pub start_day: u32,
    pub limits: BTreeMap<String, i64>,
}

pub fn allocation_name(allocation: &str) -> Result<&'static str> {
    match allocation {
        "personal" => Ok("Personal"),
        "joint" => Ok("Joint"),
        _ => Err(Error::Invalid("Choose Personal or Joint.".into())),
    }
}

pub fn parse_amount(value: &str) -> Result<i64> {
    let value = value.trim();
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 2
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(Error::Invalid(
            "Enter a non-negative GBP amount with at most two decimal places.".into(),
        ));
    }
    let whole: i64 = whole
        .parse()
        .map_err(|_| Error::Invalid("Budget amount is too large.".into()))?;
    let fraction: i64 = format!("{fraction:0<2}").parse().unwrap_or(0);
    whole
        .checked_mul(100)
        .and_then(|v| v.checked_add(fraction))
        .ok_or_else(|| Error::Invalid("Budget amount is too large.".into()))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Period {
    pub start: NaiveDate,
    /// Exclusive upper bound.
    pub end: NaiveDate,
}

impl Period {
    pub fn containing(date: NaiveDate, start_day: u32) -> Result<Self> {
        if !(1..=31).contains(&start_day) || !(1900..=9998).contains(&date.year()) {
            return Err(Error::Invalid(
                "Choose a valid date (1900–9998) and start day (1–31).".into(),
            ));
        }
        let first = date.with_day(1).unwrap();
        let start_month = if date < boundary(first, start_day) {
            first.checked_sub_months(Months::new(1)).unwrap()
        } else {
            first
        };
        Ok(Self {
            start: boundary(start_month, start_day),
            end: boundary(
                start_month.checked_add_months(Months::new(1)).unwrap(),
                start_day,
            ),
        })
    }

    pub fn last(&self) -> NaiveDate {
        self.end.pred_opt().unwrap()
    }
    pub fn previous(&self) -> NaiveDate {
        self.start.pred_opt().unwrap()
    }
    fn includes(&self, date: &str) -> bool {
        date >= self.start.to_string().as_str() && date < self.end.to_string().as_str()
    }
}

fn boundary(first: NaiveDate, day: u32) -> NaiveDate {
    let last = first
        .checked_add_months(Months::new(1))
        .unwrap()
        .pred_opt()
        .unwrap()
        .day();
    first.with_day(day.min(last)).unwrap()
}

/// One line of spending, from a card CSV or a Monzo account.
pub struct Purchase {
    pub link: String,
    pub date: String,
    pub name: String,
    pub amount_pence: i64,
    pub source: &'static str,
}
impl Purchase {
    pub fn amount(&self) -> String {
        money(self.amount_pence)
    }
}

pub struct CategorySpending {
    pub category: String,
    pub limit: Option<i64>,
    pub spent: i64,
    pub purchases: Vec<Purchase>,
}
impl CategorySpending {
    pub fn label(&self) -> &str {
        if self.category.is_empty() {
            "Uncategorised"
        } else {
            &self.category
        }
    }
    pub fn budget(&self) -> String {
        self.limit.map(money).unwrap_or_else(|| "—".into())
    }
    pub fn used(&self) -> String {
        money(self.spent)
    }
    pub fn balance(&self) -> String {
        self.limit
            .map(|v| money(v - self.spent))
            .unwrap_or_else(|| "—".into())
    }
    pub fn status(&self) -> &str {
        match self.limit {
            None => "Not budgeted",
            Some(v) if self.spent > v => "Over budget",
            Some(v) if self.spent == v => "Fully used",
            _ => "Within budget",
        }
    }
    pub fn class(&self) -> &str {
        match self.limit {
            None => "missing",
            Some(v) if self.spent > v => "error",
            _ => "success",
        }
    }
    pub fn percent(&self) -> i64 {
        match self.limit {
            Some(v) if v > 0 => ((self.spent as i128 * 100 / v as i128).min(100)) as i64,
            Some(0) if self.spent > 0 => 100,
            _ => 0,
        }
    }
}

pub struct Spending {
    pub budget: Budget,
    pub period: Period,
    pub categories: Vec<CategorySpending>,
    pub unallocated: Vec<Transaction>,
    pub planned: i64,
    pub spent: i64,
    pub unbudgeted: i64,
    pub over: i64,
    pub unallocated_pence: i64,
    /// How much of this account's Monzo history is downloaded, if any.
    pub coverage: Option<Coverage>,
}

fn add(total: &mut i64, amount: i64) -> Result<()> {
    *total = total
        .checked_add(amount)
        .ok_or_else(|| Error::Invalid("Budget total is too large.".into()))?;
    Ok(())
}

impl Store {
    pub fn budget(&self, allocation: &str) -> Result<Budget> {
        allocation_name(allocation)?;
        let (version, start_day) = self
            .db
            .query_row(
                "SELECT version,start_day FROM budgets WHERE allocation=?1",
                [allocation],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((0, 1));
        let limits = self
            .db
            .prepare("SELECT category,amount_pence FROM budget_amounts WHERE allocation=?1 ORDER BY category")?
            .query_map([allocation], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Budget {
            allocation: allocation.into(),
            version,
            start_day,
            limits,
        })
    }

    pub fn save_budget(&mut self, budget: Budget) -> Result<()> {
        allocation_name(&budget.allocation)?;
        if !(1..=31).contains(&budget.start_day) || budget.limits.len() > 1000 {
            return Err(Error::Invalid(
                "Choose a start day from 1 to 31 and at most 1,000 categories.".into(),
            ));
        }
        let mut total = 0;
        let mut keys = BTreeSet::new();
        for (category, amount) in &budget.limits {
            if category.trim().is_empty()
                || category.len() > 200
                || *amount < 0
                || !keys.insert(normalize(category))
            {
                return Err(Error::Invalid(
                    "Use distinct category names (up to 200 bytes) and non-negative amounts."
                        .into(),
                ));
            }
            add(&mut total, *amount)?;
        }
        self.atomic(|s| {
            let current = s.budget(&budget.allocation)?;
            if budget.version != current.version {
                return Err(Error::Stale);
            }
            if current.version > 0 && current == budget {
                return Ok(());
            }
            s.db.execute(
                "INSERT INTO budgets(allocation,start_day,version) VALUES(?1,?2,?3)
                 ON CONFLICT(allocation) DO UPDATE SET start_day=excluded.start_day,version=excluded.version",
                params![budget.allocation, budget.start_day, current.version + 1],
            )?;
            s.db.execute("DELETE FROM budget_amounts WHERE allocation=?1", [&budget.allocation])?;
            for (category, amount) in &budget.limits {
                let canonical = crate::merchants::category_name(&s.db, category)?
                    .expect("category names are validated as non-empty");
                s.db.execute(
                    "INSERT INTO budget_amounts(allocation,category,amount_pence) VALUES(?1,?2,?3)
                     ON CONFLICT(allocation,category) DO UPDATE SET amount_pence=excluded.amount_pence",
                    params![budget.allocation, canonical, amount],
                )?;
            }
            Ok(())
        })
    }

    pub fn spending(&self, allocation: &str, date: NaiveDate) -> Result<Spending> {
        let budget = self.budget(allocation)?;
        let period = Period::containing(date, budget.start_day)?;
        let mut categories: BTreeMap<String, CategorySpending> = budget
            .limits
            .iter()
            .map(|(category, limit)| {
                (
                    category.clone(),
                    CategorySpending {
                        category: category.clone(),
                        limit: Some(*limit),
                        spent: 0,
                        purchases: Vec::new(),
                    },
                )
            })
            .collect();
        let mut result = Spending {
            budget,
            period,
            categories: Vec::new(),
            unallocated: Vec::new(),
            planned: 0,
            spent: 0,
            unbudgeted: 0,
            over: 0,
            unallocated_pence: 0,
            coverage: self
                .coverage()?
                .into_iter()
                .find(|c| c.account == allocation),
        };
        let mut purchases = Vec::new();
        for row in self.transactions()? {
            if !result.period.includes(&row.date) {
                continue;
            }
            if row.account.is_empty() {
                add(&mut result.unallocated_pence, row.amount_pence)?;
                result.unallocated.push(row);
            } else if row.account == allocation {
                purchases.push((
                    row.category.clone(),
                    Purchase {
                        link: format!("/transactions/{}", row.id),
                        date: row.date,
                        name: row.merchant,
                        amount_pence: row.amount_pence,
                        source: "Card",
                    },
                ));
            }
        }
        for row in self.bank_spending(allocation, result.period.start, result.period.end)? {
            let name = match row.note() {
                "" => row.name.clone(),
                note => format!("{} · {note}", row.name),
            };
            purchases.push((
                row.category,
                Purchase {
                    link: format!("/monzo/{}", row.id),
                    date: row.date,
                    name,
                    amount_pence: row.amount_pence,
                    source: "Monzo",
                },
            ));
        }
        purchases.sort_by(|a, b| b.1.date.cmp(&a.1.date));
        for (name, purchase) in purchases {
            let category = categories
                .entry(name.clone())
                .or_insert_with(|| CategorySpending {
                    category: name,
                    limit: None,
                    spent: 0,
                    purchases: Vec::new(),
                });
            add(&mut category.spent, purchase.amount_pence)?;
            category.purchases.push(purchase);
        }
        for category in categories.into_values() {
            add(&mut result.spent, category.spent)?;
            if let Some(limit) = category.limit {
                add(&mut result.planned, limit)?;
                add(&mut result.over, (category.spent - limit).max(0))?;
            } else {
                add(&mut result.unbudgeted, category.spent)?;
            }
            result.categories.push(category);
        }
        Ok(result)
    }
}
