use askama::Template;
use axum::{
    extract::{Form, Path, Query, State},
    response::{Html, Redirect},
};
use serde::Deserialize;

use super::monzo::Status;
use super::{AppState, render, transfer_id};
use crate::{
    Error, Result,
    transactions::Transaction,
    transfers::{self as engine, Plan, Transfer},
};

#[derive(Template)]
#[template(path = "run.html")]
struct RunPage {
    csrf: String,
    plan: Plan,
    monzo: Status,
    connected_now: bool,
    back: String,
}

#[derive(Default, Deserialize)]
pub(super) struct ConnectedQuery {
    #[serde(default)]
    connected: bool,
}

pub(super) async fn plan(
    State(state): State<AppState>,
    Query(query): Query<ConnectedQuery>,
) -> Result<Html<String>> {
    render(RunPage {
        csrf: state.0.csrf.clone(),
        plan: state.work(|s| s.plan()).await?,
        monzo: state.monzo_status(),
        connected_now: query.connected,
        back: "/run".into(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunForm {
    csrf: String,
    plan: String,
}

/// Check, record and send this run's transfers within the request.
pub(super) async fn run(
    State(state): State<AppState>,
    Form(form): Form<RunForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let _permit = state.execution_permit()?;
    let bank = state.bank()?;
    let before = state.work(|s| s.pending_transfers()).await?.len();
    let result = engine::run(state.0.store.clone(), &bank, form.plan, &state.0.stopping).await;
    match result {
        Ok(_) => Ok(Redirect::to("/transfers?sent=true")),
        Err(error) => {
            // Once this run recorded transfers, their pages show what happened and how to retry.
            let after = state.work(|s| s.pending_transfers()).await?.len();
            if after > before {
                Ok(Redirect::to("/transfers"))
            } else {
                Err(error)
            }
        }
    }
}

#[derive(Default, Deserialize)]
pub(super) struct ListQuery {
    #[serde(default)]
    sent: bool,
}

#[derive(Template)]
#[template(path = "transfers.html")]
struct List {
    transfers: Vec<Transfer>,
    sent: bool,
}

pub(super) async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Html<String>> {
    render(List {
        transfers: state.work(|s| s.transfers()).await?,
        sent: query.sent,
    })
}

#[derive(Template)]
#[template(path = "transfer.html")]
struct Detail {
    csrf: String,
    transfer: Transfer,
    transactions: Vec<Transaction>,
    monzo: Status,
    connected_now: bool,
    back: String,
}

pub(super) async fn detail(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ConnectedQuery>,
) -> Result<Html<String>> {
    let id = transfer_id(&id)?;
    let back = format!("/transfers/{id}");
    let (transfer, transactions) = state
        .work(move |s| Ok((s.transfer(&id)?, s.transfer_transactions(&id)?)))
        .await?;
    render(Detail {
        csrf: state.0.csrf.clone(),
        transfer,
        transactions,
        monzo: state.monzo_status(),
        connected_now: query.connected,
        back,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TransferForm {
    csrf: String,
    #[serde(default)]
    transaction: String,
}

pub(super) async fn retry(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<TransferForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let id = transfer_id(&id)?;
    let _permit = state.execution_permit()?;
    let bank = state.bank()?;
    // The outcome, including any error, is saved on the transfer and shown there.
    let _ = engine::send(state.0.store.clone(), &bank, &id, &state.0.stopping).await;
    Ok(Redirect::to(&format!("/transfers/{id}")))
}

pub(super) async fn choose(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<TransferForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let id = transfer_id(&id)?;
    if form.transaction.is_empty() {
        return Err(Error::Invalid("Choose the Monzo transaction.".into()));
    }
    let _permit = state.execution_permit()?;
    let bank = state.bank()?;
    engine::choose(state.0.store.clone(), &bank, &id, &form.transaction).await?;
    Ok(Redirect::to(&format!("/transfers/{id}")))
}

pub(super) async fn cancel(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<TransferForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let id = transfer_id(&id)?;
    let _permit = state.execution_permit()?;
    let bank = state.bank()?;
    engine::cancel(state.0.store.clone(), &bank, &id).await?;
    Ok(Redirect::to("/run"))
}
