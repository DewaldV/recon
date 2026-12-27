//! Monzo history for budgets: sync on request, then decide what counts and where.
use askama::Template;
use axum::{
    extract::{Form, Path, Query, State},
    response::{Html, Redirect},
};
use chrono::Utc;
use serde::Deserialize;

use super::{AppState, monzo::Status, render};
use crate::{
    Error, Result,
    bank::{BankEdit, BankPage, Coverage, Download, Entry, Pot, View},
    transfers::BankFailure,
};

#[derive(Clone, Default, Deserialize)]
pub(super) struct BankQuery {
    #[serde(default)]
    show: String,
    #[serde(default)]
    account: String,
    #[serde(default)]
    page: Option<usize>,
    #[serde(default)]
    connected: bool,
    added: Option<usize>,
    updated: Option<usize>,
}

fn link(view: View, account: &str, page: usize) -> String {
    format!("/monzo?show={}&account={account}&page={page}", view.key())
}

#[derive(Template)]
#[template(path = "monzo.html")]
struct Page {
    csrf: String,
    data: BankPage,
    view: View,
    account: String,
    coverage: Vec<Coverage>,
    categories: Vec<String>,
    monzo: Status,
    connected_now: bool,
    back: String,
    added: Option<usize>,
    updated: Option<usize>,
}

impl Page {
    fn link(&self, page: &usize) -> String {
        link(self.view, &self.account, *page)
    }
    fn tab(&self, view: &View) -> String {
        link(*view, &self.account, 1)
    }
}

pub(super) async fn page(
    State(state): State<AppState>,
    Query(query): Query<BankQuery>,
) -> Result<Html<String>> {
    let view = View::parse(&query.show)?;
    let account = query.account.clone();
    let (data, coverage, categories) = state
        .work(move |s| {
            Ok((
                s.bank_page(view, &query.account, query.page.unwrap_or(1))?,
                s.coverage()?,
                s.categories()?,
            ))
        })
        .await?;
    render(Page {
        csrf: state.0.csrf.clone(),
        data,
        view,
        account,
        coverage,
        categories,
        monzo: state.monzo_status(),
        connected_now: query.connected,
        back: "/monzo".into(),
        added: query.added,
        updated: query.updated,
    })
}

#[derive(Deserialize)]
pub(super) struct SyncForm {
    csrf: String,
}

fn sync_error(e: BankFailure) -> Error {
    Error::Invalid(
        match e {
            BankFailure::Unauthorized => "Monzo refused access. Approve Recon in the Monzo app, then sync again. If you already have, connect to Monzo again.",
            BankFailure::RateLimited => "Monzo rate limit reached. Sync again in a few minutes.",
            _ => "Monzo didn't return the full history. Nothing was saved; sync again shortly.",
        }
        .into(),
    )
}

/// Download each account's history and pots, then save it all at once. Reads only.
pub(super) async fn sync(
    State(state): State<AppState>,
    Form(form): Form<SyncForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let _permit = state.execution_permit()?;
    let bank = state.bank()?;
    let now = Utc::now();
    let plans = state.work(move |s| s.sync_plan(now)).await?;
    if plans.iter().any(|p| p.needs_fresh_login(now)) && !state.monzo_login_is_fresh() {
        return Err(Error::Invalid(
            "This sync needs more than 90 days of history, which Monzo only allows in the first 5 minutes after connecting. On the Monzo page, disconnect, connect again, approve Recon in the Monzo app and sync straight away.".into(),
        ));
    }
    let mut downloads = Vec::new();
    for plan in plans {
        let rows = bank
            .history(&plan.monzo_account, plan.since)
            .await
            .map_err(sync_error)?;
        let pots = bank.pots(&plan.monzo_account).await.map_err(sync_error)?;
        let entries = rows
            .iter()
            .map(Entry::parse)
            .filter_map(Result::transpose)
            .collect::<Result<Vec<_>>>()?;
        let pots = pots.iter().map(Pot::parse).collect::<Result<_>>()?;
        downloads.push(Download {
            plan,
            entries,
            pots,
        });
    }
    let added = state.work(move |s| s.save_sync(&downloads, now)).await?;
    Ok(Redirect::to(&format!("/monzo?added={added}")))
}

#[derive(Deserialize)]
pub(super) struct EditForm {
    csrf: String,
    version: i64,
    treatment: String,
    #[serde(default)]
    category: String,
    remember: Option<String>,
    #[serde(default)]
    show: String,
    #[serde(default)]
    account: String,
    #[serde(default)]
    page: Option<usize>,
}

pub(super) async fn save(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<EditForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let view = View::parse(&form.show)?;
    if !matches!(form.account.as_str(), "" | "personal" | "joint") {
        return Err(Error::Invalid("Invalid Monzo filter.".into()));
    }
    let counted = match form.treatment.as_str() {
        "counted" => true,
        "excluded" => false,
        _ => return Err(Error::Invalid("Choose whether this counts.".into())),
    };
    let updated = state
        .work(move |s| {
            s.edit_bank_transaction(BankEdit {
                id,
                version: form.version,
                counted,
                category: form.category,
                remember: form.remember.is_some(),
            })
        })
        .await?;
    Ok(Redirect::to(&format!(
        "{}&updated={updated}",
        link(view, &form.account, form.page.unwrap_or(1))
    )))
}

#[derive(Template)]
#[template(path = "monzo_transaction.html")]
struct Detail {
    csrf: String,
    t: crate::bank::BankRow,
    categories: Vec<String>,
}

pub(super) async fn detail(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Html<String>> {
    let (t, categories) = state
        .work(move |s| Ok((s.bank_transaction(id)?, s.categories()?)))
        .await?;
    render(Detail {
        csrf: state.0.csrf.clone(),
        t,
        categories,
    })
}
