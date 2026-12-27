//! Connecting to Monzo with OAuth before running transfers or syncing.
use std::time::{Duration, Instant};

use askama::Template;
use axum::{
    extract::{Form, Query, State},
    response::{Html, Redirect},
};
use serde::Deserialize;
use zeroize::Zeroizing;

use super::{AppState, equal, render, transfer_id};
use crate::{
    Error, Result,
    monzo::Monzo,
    oauth::{self, CALLBACK, Credentials},
};

/// How long a started Monzo login stays valid.
const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
/// Monzo lists history older than 90 days only this soon after a login.
const FULL_HISTORY: Duration = Duration::from_secs(5 * 60);

pub(super) struct Connection {
    token: Zeroizing<String>,
    expires: Instant,
    started: Instant,
}

/// What the Run and transfer pages show about the Monzo connection.
pub struct Status {
    pub connected: bool,
    pub minutes_left: u64,
    pub problem: String,
}

impl AppState {
    fn redirect_uri(&self) -> String {
        format!("{}{CALLBACK}", self.0.config.origin)
    }

    fn credentials(&self) -> Result<Credentials> {
        let path = self.0.config.monzo_client.as_ref().ok_or_else(|| {
            Error::Invalid(
                "No Monzo client file is configured. Start Recon with --monzo-client-file or create ~/.config/recon/monzo.json.".into(),
            )
        })?;
        Credentials::read(path)
    }

    /// A Monzo client using the current connection.
    pub(super) fn bank(&self) -> Result<Monzo> {
        let mut connection = self.0.monzo.lock().map_err(|_| Error::Worker)?;
        match connection.as_ref() {
            Some(c) if c.expires > Instant::now() => {
                Monzo::with_api(c.token.as_str().to_owned(), &self.0.config.monzo_api)
            }
            _ => {
                connection.take();
                Err(Error::Invalid(
                    "Connect to Monzo first. Recon only keeps the connection until it expires or restarts.".into(),
                ))
            }
        }
    }

    /// Whether Monzo still lists this connection's full history.
    pub(super) fn monzo_login_is_fresh(&self) -> bool {
        self.0.monzo.lock().is_ok_and(|c| {
            c.as_ref()
                .is_some_and(|c| c.started.elapsed() < FULL_HISTORY)
        })
    }

    pub(super) fn monzo_status(&self) -> Status {
        let now = Instant::now();
        let left = self
            .0
            .monzo
            .lock()
            .ok()
            .and_then(|c| c.as_ref().map(|c| c.expires.saturating_duration_since(now)))
            .unwrap_or_default();
        Status {
            connected: !left.is_zero(),
            minutes_left: left.as_secs() / 60,
            problem: self
                .credentials()
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default(),
        }
    }
}

/// Only return to the Run page, the Monzo page or a transfer page.
fn return_path(value: &str) -> Result<String> {
    if value == "/monzo" {
        return Ok(value.into());
    }
    match value.strip_prefix("/transfers/") {
        Some(id) => Ok(format!("/transfers/{}", transfer_id(id)?)),
        None => Ok("/run".into()),
    }
}

#[derive(Deserialize)]
pub(super) struct ConnectForm {
    csrf: String,
    #[serde(default)]
    back: String,
}

/// Start a Monzo login and send the browser to Monzo.
pub(super) async fn connect(
    State(state): State<AppState>,
    Form(form): Form<ConnectForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let back = return_path(&form.back)?;
    let credentials = state.credentials()?;
    let nonce = crate::config::random_secret()?;
    let url =
        credentials.authorization_url(&state.0.config.monzo_auth, &state.redirect_uri(), &nonce);
    *state.0.oauth.lock().map_err(|_| Error::Worker)? = Some((nonce, back, Instant::now()));
    Ok(Redirect::to(&url))
}

#[derive(Deserialize)]
pub(super) struct CallbackQuery {
    #[serde(default)]
    code: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    error: String,
}

#[derive(Template)]
#[template(path = "monzo_callback.html")]
struct Callback {
    code: String,
    state: String,
    error: String,
}

/// Monzo redirects here. The redirect is cross-site, so it carries no Recon
/// session cookie: this public page only posts the code back from Recon's own
/// origin, where the session applies. It shows no account data.
pub(super) async fn callback(Query(query): Query<CallbackQuery>) -> Result<Html<String>> {
    let error = if !query.error.is_empty() {
        "Monzo didn't complete the login. You can try again from the Run page."
    } else if query.state.len() != 64 || query.code.is_empty() || query.code.len() > 4096 {
        "This Monzo login link is incomplete. Start again from the Run page."
    } else {
        ""
    };
    render(Callback {
        code: if error.is_empty() {
            query.code
        } else {
            String::new()
        },
        state: if error.is_empty() {
            query.state
        } else {
            String::new()
        },
        error: error.into(),
    })
}

#[derive(Deserialize)]
pub(super) struct CompleteForm {
    code: String,
    state: String,
}

/// Exchange the code for an access token. The single-use state nonce, an
/// authenticated session and the same-origin check protect this request.
pub(super) async fn complete(
    State(state): State<AppState>,
    Form(form): Form<CompleteForm>,
) -> Result<Redirect> {
    let back = {
        let mut pending = state.0.oauth.lock().map_err(|_| Error::Worker)?;
        match pending.take() {
            Some((nonce, back, started))
                if equal(&form.state, &nonce) && started.elapsed() < LOGIN_WINDOW =>
            {
                back
            }
            other => {
                // A mismatched attempt doesn't cancel a login still in progress.
                if other
                    .as_ref()
                    .is_some_and(|(_, _, started)| started.elapsed() < LOGIN_WINDOW)
                {
                    *pending = other;
                }
                return Err(Error::Invalid(
                    "This Monzo login expired or was already used. Connect again from the Run page."
                        .into(),
                ));
            }
        }
    };
    let credentials = state.credentials()?;
    let started = Instant::now();
    let token = oauth::exchange(
        &credentials,
        &state.0.config.monzo_api,
        &state.redirect_uri(),
        &form.code,
    )
    .await?;
    *state.0.monzo.lock().map_err(|_| Error::Worker)? = Some(Connection {
        token: token.access,
        started,
        // Leave a margin so a run never starts on a token about to expire.
        expires: Instant::now() + token.expires_in.saturating_sub(Duration::from_secs(120)),
    });
    Ok(Redirect::to(&format!(
        "{back}{}connected=true",
        if back.contains('?') { "&" } else { "?" }
    )))
}

#[derive(Deserialize)]
pub(super) struct DisconnectForm {
    csrf: String,
    #[serde(default)]
    back: String,
}

pub(super) async fn disconnect(
    State(state): State<AppState>,
    Form(form): Form<DisconnectForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let back = return_path(&form.back)?;
    let connection = state.0.monzo.lock().map_err(|_| Error::Worker)?.take();
    if let Some(connection) = connection {
        oauth::logout(&state.0.config.monzo_api, &connection.token).await;
    }
    Ok(Redirect::to(&back))
}
