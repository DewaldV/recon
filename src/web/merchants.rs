use askama::Template;
use axum::{
    extract::{Form, Multipart, Query, State},
    response::{Html, Redirect},
};
use serde::Deserialize;

use super::{AppState, read_upload, render};
use crate::{
    Error, Result,
    merchants::{MerchantDefault, Rule, RuleChoices},
};

#[derive(Default, Deserialize)]
pub(super) struct MerchantQuery {
    #[serde(default)]
    merchant: String,
    #[serde(default)]
    notice: String,
}

#[derive(Template)]
#[template(path = "merchants.html")]
struct Merchants {
    csrf: String,
    merchants: Vec<MerchantDefault>,
    uncategorised: Vec<(String, usize)>,
    categories: Vec<String>,
    merchant: String,
    category: String,
    description: String,
    notice: String,
}

fn notice(code: &str) -> String {
    match code {
        "saved" => "Merchant default saved. Open transactions with blank details were filled in.",
        "deleted" => "Merchant default removed.",
        "updated" => "Merchant updated. Open transactions with blank details were filled in; a renamed merchant keeps its old name as an alias.",
        "alias" => {
            "Saved as another name for an existing merchant. Its open transactions were filled in."
        }
        "alias-deleted" => "Alias removed.",
        "catalogue" => "Catalogue imported. Existing merchant defaults were kept.",
        _ => "",
    }
    .into()
}

pub(super) async fn page(
    State(state): State<AppState>,
    Query(query): Query<MerchantQuery>,
) -> Result<Html<String>> {
    let lookup = query.merchant.clone();
    let (merchants, uncategorised, categories, current) = state
        .work(move |s| {
            Ok((
                s.merchant_defaults()?,
                s.uncategorised_merchants()?,
                s.categories()?,
                if lookup.is_empty() {
                    None
                } else {
                    s.merchant_default(&lookup)?
                },
            ))
        })
        .await?;
    let (category, description) = current
        .map(|m| (m.category, m.description))
        .unwrap_or_default();
    render(Merchants {
        csrf: state.0.csrf.clone(),
        merchants,
        uncategorised,
        categories,
        merchant: query.merchant,
        category,
        description,
        notice: notice(&query.notice),
    })
}

#[derive(Deserialize)]
pub(super) struct MerchantForm {
    csrf: String,
    merchant: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    target: String,
}

/// Save a new merchant's default, or make the name an alias of an existing merchant.
pub(super) async fn save(
    State(state): State<AppState>,
    Form(form): Form<MerchantForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    match form.kind.as_str() {
        "" | "new" => {
            state
                .work(move |s| {
                    s.save_merchant_default(&form.merchant, &form.category, &form.description)
                })
                .await?;
            Ok(Redirect::to("/merchants?notice=saved"))
        }
        "alias" => {
            if form.target.is_empty() {
                return Err(Error::Invalid("Choose the existing merchant.".into()));
            }
            state
                .work(move |s| s.save_alias(&form.merchant, &form.target))
                .await?;
            Ok(Redirect::to("/merchants?notice=alias"))
        }
        _ => Err(Error::Invalid("Choose new or existing merchant.".into())),
    }
}

#[derive(Deserialize)]
pub(super) struct EditForm {
    csrf: String,
    key: String,
    merchant: String,
    category: String,
    description: String,
}

/// Inline edit from the merchants table.
pub(super) async fn update(
    State(state): State<AppState>,
    Form(form): Form<EditForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    state
        .work(move |s| {
            s.update_merchant(&form.key, &form.merchant, &form.category, &form.description)
        })
        .await?;
    Ok(Redirect::to("/merchants?notice=updated"))
}

#[derive(Deserialize)]
pub(super) struct KeyForm {
    csrf: String,
    key: String,
}

pub(super) async fn delete(
    State(state): State<AppState>,
    Form(form): Form<KeyForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    state
        .work(move |s| s.delete_merchant_default(&form.key))
        .await?;
    Ok(Redirect::to("/merchants?notice=deleted"))
}

pub(super) async fn delete_alias(
    State(state): State<AppState>,
    Form(form): Form<KeyForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    state.work(move |s| s.delete_alias(&form.key)).await?;
    Ok(Redirect::to("/merchants?notice=alias-deleted"))
}

pub(super) async fn catalogue(
    State(state): State<AppState>,
    multipart: Multipart,
) -> Result<Redirect> {
    let upload = read_upload(&state, multipart).await?;
    state
        .work(move |s| s.import_catalogue(&upload.bytes))
        .await?;
    Ok(Redirect::to("/merchants?notice=catalogue"))
}

#[derive(Default, Deserialize)]
pub(super) struct RuleQuery {
    #[serde(default)]
    merchant: String,
    #[serde(default)]
    card: String,
    #[serde(default)]
    saved: bool,
}

#[derive(Template)]
#[template(path = "rules.html")]
struct Rules {
    csrf: String,
    rules: Vec<Rule>,
    choices: RuleChoices,
    merchant: String,
    card: String,
    saved: bool,
}

impl Rules {
    /// The preselected merchant, matched by key so any spelling or alias finds it.
    fn chosen(&self, name: &str) -> bool {
        !self.merchant.is_empty()
            && crate::merchants::normalize(name) == crate::merchants::normalize(&self.merchant)
    }
}

pub(super) async fn rules(
    State(state): State<AppState>,
    Query(query): Query<RuleQuery>,
) -> Result<Html<String>> {
    let (rules, choices) = state.work(|s| Ok((s.rules()?, s.rule_choices()?))).await?;
    render(Rules {
        csrf: state.0.csrf.clone(),
        rules,
        choices,
        merchant: query.merchant,
        card: query.card,
        saved: query.saved,
    })
}

#[derive(Deserialize)]
pub(super) struct RuleForm {
    csrf: String,
    merchant: String,
    #[serde(default)]
    card: String,
    account: String,
}

pub(super) async fn save_rule(
    State(state): State<AppState>,
    Form(form): Form<RuleForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    state
        .work(move |s| s.save_rule(&form.merchant, &form.card, &form.account))
        .await?;
    Ok(Redirect::to("/rules?saved=true"))
}

#[derive(Deserialize)]
pub(super) struct RuleEditForm {
    csrf: String,
    key: String,
    old_card: String,
    merchant: String,
    #[serde(default)]
    card: String,
    account: String,
}

/// Inline edit from the rules table.
pub(super) async fn update_rule(
    State(state): State<AppState>,
    Form(form): Form<RuleEditForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    state
        .work(move |s| {
            s.update_rule(
                &form.key,
                &form.old_card,
                &form.merchant,
                &form.card,
                &form.account,
            )
        })
        .await?;
    Ok(Redirect::to("/rules?saved=true"))
}
