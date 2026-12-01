use std::collections::BTreeMap;

use chrono::{Local, NaiveDate};

use askama::Template;
use axum::{
    extract::{Form, Path, Query, State},
    response::{Html, Redirect},
};
use serde::Deserialize;

use super::{AppState, render};
use crate::budgets::{Budget, Spending, allocation_name, money, parse_amount};
use crate::{Error, Result};

#[derive(Default, Deserialize)]
pub(super) struct BudgetQuery {
    account: Option<String>,
    date: Option<String>,
    #[serde(default)]
    saved: bool,
}

#[derive(Template)]
#[template(path = "budgets.html")]
struct Overview {
    name: &'static str,
    date: String,
    spending: Spending,
    planned: String,
    used: String,
    remaining: String,
    unbudgeted: String,
    over: String,
    unallocated: String,
    saved: bool,
}

pub(super) async fn overview(
    State(state): State<AppState>,
    Query(query): Query<BudgetQuery>,
) -> Result<Html<String>> {
    let account = query.account.unwrap_or_else(|| "personal".into());
    let name = allocation_name(&account)?;
    let date = match query.date.filter(|d| !d.is_empty()) {
        Some(date) => NaiveDate::parse_from_str(&date, "%Y-%m-%d")
            .map_err(|_| Error::Invalid("Choose a valid date for the budget period.".into()))?,
        None => Local::now().date_naive(),
    };
    let spending = state.work(move |s| s.spending(&account, date)).await?;
    render(Overview {
        name,
        date: date.to_string(),
        planned: money(spending.planned),
        used: money(spending.spent),
        remaining: money(spending.planned - spending.spent),
        unbudgeted: money(spending.unbudgeted),
        over: money(spending.over),
        unallocated: money(spending.unallocated_pence),
        spending,
        saved: query.saved,
    })
}

struct LimitInput {
    category: String,
    amount: String,
}

#[derive(Template)]
#[template(path = "budget_edit.html")]
struct Edit {
    csrf: String,
    name: &'static str,
    budget: Budget,
    categories: Vec<LimitInput>,
}

pub(super) async fn edit(
    State(state): State<AppState>,
    Path(allocation): Path<String>,
) -> Result<Html<String>> {
    let name = allocation_name(&allocation)?;
    let (budget, categories) = state
        .work(move |s| {
            let budget = s.budget(&allocation)?;
            let categories = s
                .categories()?
                .into_iter()
                .map(|category| {
                    let amount = budget
                        .limits
                        .get(&category)
                        .map(|v| money(*v))
                        .unwrap_or_default();
                    LimitInput { category, amount }
                })
                .collect();
            Ok((budget, categories))
        })
        .await?;
    render(Edit {
        csrf: state.0.csrf.clone(),
        name,
        budget,
        categories,
    })
}

pub(super) async fn save(
    State(state): State<AppState>,
    Path(allocation): Path<String>,
    Form(mut fields): Form<BTreeMap<String, String>>,
) -> Result<Redirect> {
    state.check_csrf(&fields.remove("csrf").unwrap_or_default())?;
    allocation_name(&allocation)?;
    let version = fields
        .remove("version")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| Error::Invalid("Missing budget version. Reload the page.".into()))?;
    let start_day = fields
        .remove("start_day")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| Error::Invalid("Choose a start day from 1 to 31.".into()))?;
    let new_category = fields
        .remove("new_category")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let new_amount = fields.remove("new_amount").unwrap_or_default();
    let mut limits = BTreeMap::new();
    for (field, value) in fields {
        let category = field
            .strip_prefix("amount:")
            .ok_or_else(|| Error::Invalid("Invalid budget form field.".into()))?;
        if !value.trim().is_empty() {
            limits.insert(category.to_owned(), parse_amount(&value)?);
        }
    }
    if !new_category.is_empty() || !new_amount.trim().is_empty() {
        if new_category.is_empty() || new_amount.trim().is_empty() {
            return Err(Error::Invalid(
                "Provide both a name and an amount for the new category.".into(),
            ));
        }
        if limits
            .insert(new_category, parse_amount(&new_amount)?)
            .is_some()
        {
            return Err(Error::Invalid(
                "Edit the existing category amount instead of adding it again.".into(),
            ));
        }
    }
    let destination = format!("/budgets?account={allocation}&saved=true");
    state
        .work(move |s| {
            s.save_budget(Budget {
                allocation,
                version,
                start_day,
                limits,
            })
        })
        .await?;
    Ok(Redirect::to(&destination))
}
