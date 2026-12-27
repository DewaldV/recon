use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use askama::Template;
use axum::{
    Router,
    extract::{DefaultBodyLimit, Form, Multipart, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

use crate::{Error, Result, importer::MAX_UPLOAD, storage::Store, transactions::ImportResult};
mod auth;
mod bank;
mod budgets;
mod merchants;
mod monzo;
mod review;
mod settings;
mod share;
mod transfers;
pub use auth::{WebConfig, hash_password};

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

struct Inner {
    store: Arc<Mutex<Store>>,
    worker: Arc<Semaphore>,
    bootstrap: String,
    config: WebConfig,
    sessions: Mutex<auth::Sessions>,
    login_worker: Arc<Semaphore>,
    next_login: Mutex<Instant>,
    stopping: AtomicBool,
    csrf: String,
    execution: Arc<Semaphore>,
    csp: HeaderValue,
    /// The Monzo connection for transfers and syncing. Memory only; gone on restart.
    monzo: Mutex<Option<monzo::Connection>>,
    /// A Monzo login in progress: state nonce, page to return to, start time.
    oauth: Mutex<Option<(String, String, Instant)>>,
    /// Recent import results, shown once on the review page. Not persisted.
    imports: Mutex<VecDeque<(String, ImportResult)>>,
}

impl AppState {
    pub fn new(store: Store) -> Result<Self> {
        Self::with_config(store, WebConfig::new("http://127.0.0.1:7310", None)?)
    }

    pub fn with_config(store: Store, config: WebConfig) -> Result<Self> {
        // Connecting to Monzo posts a form that redirects to Monzo's login page, and
        // form-action applies to redirect targets too, so allow that one origin.
        let monzo_login = reqwest::Url::parse(&config.monzo_auth)
            .map_err(|_| Error::Invalid("Invalid Monzo login URL.".into()))?
            .origin()
            .ascii_serialization();
        let csp = HeaderValue::from_str(&format!(
            "default-src 'none'; script-src 'self'; worker-src 'self'; manifest-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; form-action 'self' {monzo_login}; base-uri 'none'; frame-ancestors 'none'"
        ))
        .map_err(|_| Error::Invalid("Invalid Monzo login URL.".into()))?;
        Ok(Self(Arc::new(Inner {
            csp,
            store: Arc::new(Mutex::new(store)),
            worker: Arc::new(Semaphore::new(1)),
            bootstrap: crate::config::random_secret()?,
            config,
            sessions: Mutex::new(auth::Sessions::new()),
            login_worker: Arc::new(Semaphore::new(1)),
            next_login: Mutex::new(Instant::now()),
            stopping: AtomicBool::new(false),
            csrf: crate::config::random_secret()?,
            execution: Arc::new(Semaphore::new(1)),
            monzo: Mutex::new(None),
            oauth: Mutex::new(None),
            imports: Mutex::new(VecDeque::new()),
        })))
    }

    /// Deliberately explicit: only main prints this capability, never request logs.
    pub fn startup_url(&self) -> String {
        if self.0.config.password_hash.is_some() {
            format!("{}/login", self.0.config.origin)
        } else {
            format!("{}/start#{}", self.0.config.origin, self.0.bootstrap)
        }
    }

    pub fn begin_shutdown(&self) {
        self.0.stopping.store(true, Ordering::SeqCst);
    }

    /// Called after draining HTTP requests; waits for any bank work to reach a stopping point.
    pub async fn finish_shutdown(&self) {
        let _permit = self.0.execution.acquire().await;
    }

    fn check_csrf(&self, token: &str) -> Result<()> {
        if !equal(token, &self.0.csrf) {
            return Err(Error::Invalid(
                "Invalid CSRF token. Reload the page.".into(),
            ));
        }
        Ok(())
    }

    fn execution_permit(&self) -> Result<tokio::sync::OwnedSemaphorePermit> {
        if self.0.stopping.load(Ordering::SeqCst) {
            return Err(Error::Invalid(
                "Recon is shutting down. Retry after restart.".into(),
            ));
        }
        self.0
            .execution
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Invalid("A transfer or Monzo sync is already in progress.".into()))
    }

    async fn work<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // Bound queued work too, so a flood cannot spawn unlimited blocking tasks.
        let permit = self
            .0
            .worker
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Invalid("Recon is busy. Retry shortly.".into()))?;
        let store = self.0.store.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut store = store.lock().map_err(|_| Error::Worker)?;
            f(&mut store)
        })
        .await
        .map_err(|_| Error::Worker)?
    }

    fn remember_import(&self, result: ImportResult) -> Result<String> {
        let key = crate::config::random_secret()?[..16].to_owned();
        let mut imports = self.0.imports.lock().map_err(|_| Error::Worker)?;
        imports.push_back((key.clone(), result));
        while imports.len() > 10 {
            imports.pop_front();
        }
        Ok(key)
    }

    fn import_result(&self, key: &str) -> Option<ImportResult> {
        self.0
            .imports
            .lock()
            .ok()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, r)| r.clone())
    }
}

fn equal(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/start", get(start))
        .route("/session", post(session))
        .route(
            "/login",
            get(auth::login_page)
                .post(auth::login)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route("/logout", get(auth::logout_page).post(auth::logout))
        .route("/health", get(|| async { "ok" }))
        .merge(share::routes())
        .route(
            "/assets/htmx.min.js",
            get(|| async { asset("text/javascript", include_str!("../static/htmx.min.js")) }),
        )
        .route(
            "/assets/app.js",
            get(|| async { asset("text/javascript", include_str!("../static/app.js")) }),
        )
        .route(
            "/assets/app.css",
            get(|| async { asset("text/css", include_str!("../static/app.css")) }),
        )
        .route("/", get(home))
        .route("/imports", post(upload))
        .route("/review", get(review::page))
        .route("/review/bulk", post(review::bulk))
        .route("/review/{id}", post(review::quick))
        .route(
            "/transactions/{id}",
            get(review::transaction).post(review::save),
        )
        .route("/merchants", get(merchants::page).post(merchants::save))
        .route("/merchants/delete", post(merchants::delete))
        .route("/merchants/edit", post(merchants::update))
        .route("/merchants/alias/delete", post(merchants::delete_alias))
        .route("/merchants/catalogue", post(merchants::catalogue))
        .route("/rules", get(merchants::rules).post(merchants::save_rule))
        .route("/rules/edit", post(merchants::update_rule))
        .route("/settings", get(settings::page).post(settings::save))
        .route("/settings/card-pots", post(settings::save_card_pots))
        .route("/budgets", get(budgets::overview))
        .route(
            "/budgets/{allocation}/edit",
            get(budgets::edit).post(budgets::save),
        )
        .route("/monzo/connect", post(monzo::connect))
        .route(crate::oauth::CALLBACK, get(monzo::callback))
        .route("/monzo/complete", post(monzo::complete))
        .route("/monzo/disconnect", post(monzo::disconnect))
        .route("/monzo", get(bank::page))
        .route("/monzo/sync", post(bank::sync))
        .route("/monzo/{id}", get(bank::detail).post(bank::save))
        .route("/run", get(transfers::plan).post(transfers::run))
        .route("/transfers", get(transfers::list))
        .route("/transfers/{id}", get(transfers::detail))
        .route("/transfers/{id}/retry", post(transfers::retry))
        .route("/transfers/{id}/choose", post(transfers::choose))
        .route("/transfers/{id}/cancel", post(transfers::cancel))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD + 64 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

async fn guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let mutation = !matches!(request.method().as_str(), "GET" | "HEAD");
    let public = matches!(
        request.uri().path(),
        "/start"
            | "/session"
            | "/login"
            | "/health"
            | "/assets/htmx.min.js"
            | "/assets/app.js"
            | "/assets/app.css"
            | "/manifest.webmanifest"
            | "/sw.js"
            | "/assets/pwa.js"
            | "/assets/share-store.js"
            | "/assets/share.js"
            | "/assets/icon-192.png"
            | "/assets/icon-512.png"
            | "/share"
            | crate::oauth::CALLBACK
    );
    let authorized = auth::cookie_token(headers).is_some_and(|token| {
        state
            .0
            .sessions
            .lock()
            .is_ok_and(|sessions| sessions.contains(token))
    });
    let mut response = if host != Some(state.0.config.authority.as_str())
        || (mutation && origin != Some(state.0.config.origin.as_str()))
    {
        (StatusCode::FORBIDDEN, "Invalid Host or Origin.").into_response()
    } else if state.0.stopping.load(Ordering::SeqCst) {
        (StatusCode::SERVICE_UNAVAILABLE, "Recon is shutting down.").into_response()
    } else if !public && !authorized {
        if state.0.config.password_hash.is_some()
            && !mutation
            && request.uri().path() != "/share/session"
        {
            // Browsers consume 3xx headers before HTMX can see them. Use an
            // explicit full-page redirect for fragment requests after expiry.
            let mut response = if is_htmx(headers) {
                StatusCode::OK.into_response()
            } else {
                Redirect::to("/login").into_response()
            };
            response
                .headers_mut()
                .insert("hx-redirect", HeaderValue::from_static("/login"));
            response
        } else {
            (
                StatusCode::UNAUTHORIZED,
                if state.0.config.password_hash.is_some() {
                    "Sign in to Recon before continuing."
                } else {
                    "Open the startup link printed by Recon to sign in."
                },
            )
                .into_response()
        }
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    for (name, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "same-origin"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.insert("content-security-policy", state.0.csp.clone());
    response
}

fn asset(kind: &'static str, text: &'static str) -> Response {
    ([(header::CONTENT_TYPE, kind)], text).into_response()
}

fn is_htmx(headers: &HeaderMap) -> bool {
    headers.get("hx-request").is_some_and(|v| v == "true")
}

#[derive(Template)]
#[template(path = "start.html")]
struct Start;

async fn start(State(state): State<AppState>) -> Result<Response> {
    if state.0.config.password_hash.is_some() {
        return Ok(Redirect::to("/login").into_response());
    }
    Ok(render(Start)?.into_response())
}

#[derive(Deserialize)]
struct SessionForm {
    token: String,
}

async fn session(State(state): State<AppState>, Form(form): Form<SessionForm>) -> Response {
    if state.0.config.password_hash.is_some() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !equal(&form.token, &state.0.bootstrap) {
        return (
            StatusCode::FORBIDDEN,
            "Invalid startup link. Use the link from this app process.",
        )
            .into_response();
    }
    auth::signed_in(&state, StatusCode::NO_CONTENT.into_response()).into_response()
}

#[derive(Template)]
#[template(path = "home.html")]
struct Home {
    csrf: String,
    count: usize,
}

async fn home(State(state): State<AppState>) -> Result<Html<String>> {
    let count = state.work(|s| Ok(s.transactions()?.len())).await?;
    render(Home {
        csrf: state.0.csrf.clone(),
        count,
    })
}

/// A file upload form: the file, and whether the optional `done` box was ticked.
struct Upload {
    bytes: Vec<u8>,
    done: bool,
}

async fn read_upload(state: &AppState, mut multipart: Multipart) -> Result<Upload> {
    let mut csrf = None;
    let mut file = None;
    let mut done = false;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| Error::Invalid("Invalid or oversized upload (10 MiB file limit).".into()))?
    {
        match field.name() {
            Some("csrf") if csrf.is_none() => {
                csrf = Some(
                    field
                        .text()
                        .await
                        .map_err(|_| Error::Invalid("Invalid upload form.".into()))?,
                );
            }
            Some("file") if file.is_none() => {
                let bytes = field.bytes().await.map_err(|_| {
                    Error::Invalid("Invalid or oversized upload (10 MiB file limit).".into())
                })?;
                if bytes.len() > MAX_UPLOAD {
                    return Err(Error::Invalid("CSV exceeds the 10 MiB limit.".into()));
                }
                file = Some(bytes);
            }
            Some("done") if !done => done = true,
            _ => return Err(Error::Invalid("Unexpected upload form field.".into())),
        }
    }
    state.check_csrf(csrf.as_deref().unwrap_or_default())?;
    let file = file.ok_or_else(|| Error::Invalid("Choose a CSV to import.".into()))?;
    Ok(Upload {
        bytes: file.to_vec(),
        done,
    })
}

async fn upload(State(state): State<AppState>, multipart: Multipart) -> Result<Redirect> {
    let upload = read_upload(&state, multipart).await?;
    let result = state
        .work(move |s| s.import_csv(&upload.bytes, upload.done))
        .await?;
    let key = state.remember_import(result)?;
    Ok(Redirect::to(&format!("/review?import={key}")))
}

fn render(template: impl Template) -> Result<Html<String>> {
    template.render().map(Html).map_err(|_| Error::Worker)
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let code = match &self {
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::NotFound => StatusCode::NOT_FOUND,
            Error::Stale => StatusCode::CONFLICT,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        };
        // Error Display deliberately excludes SQL, paths, and financial input.
        let page = ErrorPage {
            message: self.to_string(),
        };
        match page.render() {
            Ok(html) => (code, Html(html)).into_response(),
            Err(_) => (code, "Recon could not complete this request.").into_response(),
        }
    }
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage {
    message: String,
}

/// Parse `name=value` pairs where a key may repeat (checkbox lists).
fn pairs(body: &str) -> Result<Vec<(String, String)>> {
    serde_urlencoded::from_str(body).map_err(|_| Error::Invalid("Invalid form.".into()))
}

fn field<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// Accept only Monzo-style IDs in paths and forms.
fn transfer_id(id: &str) -> Result<String> {
    if id.is_empty()
        || id.len() > 100
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::NotFound);
    }
    Ok(id.to_owned())
}
