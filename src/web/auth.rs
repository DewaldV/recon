use std::{
    collections::HashMap,
    path::Path,
    time::{Duration, Instant},
};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use askama::Template;
use axum::{
    extract::{Form, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use zeroize::Zeroizing;

use super::{AppState, equal, render};
use crate::{Error, Result};

/// The browser-facing origin is explicit; forwarded headers never establish trust.
pub struct WebConfig {
    /// JSON file with the Monzo OAuth client ID and secret; read when connecting.
    pub(super) monzo_client: Option<std::path::PathBuf>,
    pub(super) monzo_api: String,
    pub(super) monzo_auth: String,
    pub(super) origin: String,
    pub(super) authority: String,
    pub(super) secure: bool,
    pub(super) password_hash: Option<String>,
}

impl WebConfig {
    pub fn new(origin: &str, password_hash_file: Option<&Path>) -> Result<Self> {
        let url = reqwest::Url::parse(origin)
            .map_err(|_| Error::Invalid("External URL must be an HTTP(S) origin.".into()))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::Invalid(
                "External URL must contain only scheme, host and optional port.".into(),
            ));
        }
        let loopback = url.host_str().is_some_and(|h| {
            h == "localhost"
                || h.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        });
        if url.scheme() != "https" && !loopback {
            return Err(Error::Invalid(
                "Non-local external URLs require HTTPS.".into(),
            ));
        }
        let password_hash = password_hash_file
            .map(std::fs::read_to_string)
            .transpose()?
            .map(|hash| hash.trim().to_owned());
        if let Some(hash) = &password_hash {
            let parsed = PasswordHash::new(hash)
                .map_err(|_| Error::Invalid("Invalid Argon2 password hash file.".into()))?;
            // Validate algorithm, parameters, salt and output before starting the service.
            if parsed.algorithm.as_str() != "argon2id"
                || parsed.salt.is_none()
                || parsed.hash.is_none()
                || !matches!(
                    Argon2::default().verify_password(b"validation", &parsed),
                    Ok(()) | Err(argon2::password_hash::Error::Password)
                )
            {
                return Err(Error::Invalid(
                    "Password hash file must contain a complete Argon2id hash.".into(),
                ));
            }
        } else if !loopback || url.scheme() != "http" {
            return Err(Error::Invalid(
                "Hosted access requires --password-hash-file.".into(),
            ));
        }
        let origin = url.origin().ascii_serialization();
        let authority = origin.split_once("://").expect("HTTP origin").1.to_owned();
        Ok(Self {
            monzo_client: None,
            monzo_api: crate::oauth::API.into(),
            monzo_auth: crate::oauth::AUTH.into(),
            secure: url.scheme() == "https",
            origin,
            authority,
            password_hash,
        })
    }

    pub fn monzo_client_file(mut self, path: Option<std::path::PathBuf>) -> Self {
        self.monzo_client = path;
        self
    }

    /// Point Monzo requests elsewhere. Only for tests with a local mock server.
    pub fn monzo_endpoints(mut self, api: &str, auth: &str) -> Self {
        self.monzo_api = api.into();
        self.monzo_auth = auth.into();
        self
    }
}

pub fn hash_password(password: &str) -> Result<String> {
    if password.len() < 12 || password.len() > 1024 {
        return Err(Error::Invalid(
            "Use a password between 12 and 1024 bytes long.".into(),
        ));
    }
    let mut salt = [0; 16];
    getrandom::fill(&mut salt)
        .map_err(|_| Error::Invalid("Operating system randomness unavailable.".into()))?;
    let salt = SaltString::encode_b64(&salt).map_err(|_| Error::Worker)?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| Error::Worker)
}

pub(super) struct Sessions(HashMap<String, Instant>);

impl Sessions {
    pub fn new() -> Self {
        Self(HashMap::new())
    }

    pub fn contains(&self, token: &str) -> bool {
        self.0
            .iter()
            .any(|(key, expires)| *expires > Instant::now() && equal(key, token))
    }

    pub fn insert(&mut self, token: String) {
        self.0.retain(|_, expires| *expires > Instant::now());
        if self.0.len() >= 32
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, expires)| *expires)
                .map(|(key, _)| key.clone())
        {
            self.0.remove(&oldest);
        }
        self.0
            .insert(token, Instant::now() + Duration::from_secs(12 * 60 * 60));
    }

    pub fn remove(&mut self, token: &str) {
        self.0.remove(token);
    }
}

pub(super) fn cookie_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|pair| pair.trim().strip_prefix("recon_session="))
}

fn cookie(state: &AppState, token: &str, max_age: u32) -> String {
    format!(
        "recon_session={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{}",
        if state.0.config.secure {
            "; Secure"
        } else {
            ""
        }
    )
}

pub(super) fn signed_in(state: &AppState, mut response: Response) -> Result<Response> {
    let token = crate::config::random_secret()?;
    state
        .0
        .sessions
        .lock()
        .map_err(|_| Error::Worker)?
        .insert(token.clone());
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie(state, &token, 12 * 60 * 60)
            .parse()
            .map_err(|_| Error::Worker)?,
    );
    Ok(response)
}

#[derive(Template)]
#[template(path = "login.html")]
struct Login {
    error: &'static str,
    share: String,
}

#[derive(Deserialize)]
pub(super) struct LoginQuery {
    share: Option<String>,
}

pub(super) async fn login_page(
    State(state): State<AppState>,
    Query(query): Query<LoginQuery>,
) -> Result<Response> {
    if state.0.config.password_hash.is_none() {
        return Ok(Redirect::to("/start").into_response());
    }
    Ok(render(Login {
        error: "",
        share: query
            .share
            .filter(|id| super::share::valid_id(id))
            .unwrap_or_default(),
    })?
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LoginForm {
    password: String,
    share: Option<String>,
}

fn retry_login(share: String) -> Result<Response> {
    Ok((
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, "1")],
        render(Login {
            error: "Try signing in again shortly.",
            share,
        })?,
    )
        .into_response())
}

pub(super) async fn login(
    State(state): State<AppState>,
    Form(form): Form<LoginForm>,
) -> Result<Response> {
    let password = Zeroizing::new(form.password);
    let share = form
        .share
        .filter(|id| super::share::valid_id(id))
        .unwrap_or_default();
    let Some(hash) = state.0.config.password_hash.clone() else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    // One verifier at a time, at most one attempt per second across the service.
    // This also bounds Argon2 memory/CPU use without trusting client IP headers.
    let Ok(permit) = state.0.login_worker.clone().try_acquire_owned() else {
        return retry_login(share);
    };
    {
        let mut next = state.0.next_login.lock().map_err(|_| Error::Worker)?;
        if Instant::now() < *next {
            return retry_login(share);
        }
        *next = Instant::now() + Duration::from_secs(1);
    }
    let valid = tokio::task::spawn_blocking(move || {
        // Keep the permit even if the client disconnects while verification runs.
        let _permit = permit;
        password.len() <= 1024
            && PasswordHash::new(&hash).is_ok_and(|hash| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &hash)
                    .is_ok()
            })
    })
    .await
    .map_err(|_| Error::Worker)?;
    *state.0.next_login.lock().map_err(|_| Error::Worker)? =
        Instant::now() + Duration::from_secs(1);
    if !valid {
        return Ok((
            StatusCode::UNAUTHORIZED,
            render(Login {
                error: "Incorrect password.",
                share,
            })?,
        )
            .into_response());
    }
    let destination = if share.is_empty() {
        "/".to_owned()
    } else {
        format!("/share?id={share}")
    };
    signed_in(&state, Redirect::to(&destination).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LogoutForm {
    csrf: String,
}

#[derive(Template)]
#[template(path = "logout.html")]
struct Logout {
    csrf: String,
}

pub(super) async fn logout_page(
    State(state): State<AppState>,
) -> Result<axum::response::Html<String>> {
    render(Logout {
        csrf: state.0.csrf.clone(),
    })
}

pub(super) async fn logout(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Form(form): Form<LogoutForm>,
) -> Result<Response> {
    state.check_csrf(&form.csrf)?;
    if let Some(token) = cookie_token(&headers) {
        state
            .0
            .sessions
            .lock()
            .map_err(|_| Error::Worker)?
            .remove(token);
    }
    let mut response = Redirect::to("/login").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        cookie(&state, "", 0).parse().map_err(|_| Error::Worker)?,
    );
    Ok(response)
}
