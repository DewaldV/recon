use askama::Template;
use axum::{
    extract::{Form, Query, State},
    response::{Html, Redirect},
};
use serde::Deserialize;

use super::{AppState, render};
use crate::{Result, bank::PotChoice, settings::Settings};

#[derive(Template)]
#[template(path = "settings.html")]
struct Page {
    csrf: String,
    settings: Settings,
    pots: Vec<PotChoice>,
    saved: bool,
}

#[derive(Default, Deserialize)]
pub(super) struct SettingsQuery {
    #[serde(default)]
    saved: bool,
}

pub(super) async fn page(
    State(state): State<AppState>,
    Query(query): Query<SettingsQuery>,
) -> Result<Html<String>> {
    let (settings, pots) = state
        .work(|s| Ok((s.settings()?, s.pot_choices()?)))
        .await?;
    render(Page {
        csrf: state.0.csrf.clone(),
        settings,
        pots,
        saved: query.saved,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SettingsForm {
    csrf: String,
    version: i64,
    personal_account: String,
    personal_pot: String,
    joint_account: String,
    joint_pot: String,
}

pub(super) async fn save(
    State(state): State<AppState>,
    Form(form): Form<SettingsForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    state
        .work(move |s| {
            s.save_settings(Settings {
                version: form.version,
                personal_account: form.personal_account,
                personal_pot: form.personal_pot,
                joint_account: form.joint_account,
                joint_pot: form.joint_pot,
            })
        })
        .await?;
    Ok(Redirect::to("/settings?saved=true"))
}

/// Each listed pot arrives as `pot`, and again as `card` when it is ticked.
pub(super) async fn save_card_pots(
    State(state): State<AppState>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Redirect> {
    let values = |name: &str| -> Vec<String> {
        fields
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .collect()
    };
    state.check_csrf(values("csrf").first().map_or("", String::as_str))?;
    let ticked = values("card");
    let choices: Vec<_> = values("pot")
        .into_iter()
        .map(|pot| {
            let card = ticked.contains(&pot);
            (pot, card)
        })
        .collect();
    state.work(move |s| s.save_card_pots(&choices)).await?;
    Ok(Redirect::to("/settings?saved=true"))
}
