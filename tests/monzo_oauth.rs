//! Connecting to Monzo with OAuth before a run, against a local mock of Monzo.
use std::{
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use http_body_util::BodyExt;
use recon::{
    settings::Settings,
    storage::Store,
    web::{AppState, WebConfig, router},
};
use tower::ServiceExt;

const FIRST: &str = include_str!("fixtures/virgin-first.csv");
const ORIGIN: &str = "http://127.0.0.1:7310";

/// Requests Monzo received: method, path, authorization header and body.
type Calls = Arc<Mutex<Vec<(String, String, String, String)>>>;

async fn monzo() -> (String, Calls) {
    async fn handle(State(calls): State<Calls>, request: Request) -> Response {
        let method = request.method().to_string();
        let path = request.uri().path().to_owned();
        let auth = request
            .headers()
            .get(header::AUTHORIZATION)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default();
        let body = String::from_utf8(
            request
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        calls
            .lock()
            .unwrap()
            .push((method, path.clone(), auth, body));
        match path.as_str() {
            "/oauth2/token" => (
                [(header::CONTENT_TYPE, "application/json")],
                r#"{"access_token":"tok_synthetic","refresh_token":"ref_synthetic","expires_in":21600,"token_type":"Bearer","user_id":"user_1"}"#,
            )
                .into_response(),
            "/oauth2/logout" => "{}".into_response(),
            "/transactions" => (
                [(header::CONTENT_TYPE, "application/json")],
                r#"{"transactions":[{"id":"tx_1","created":"2026-10-05T12:00:00Z","amount":-1234,"currency":"GBP","description":"SYNTHETIC GROCER","settled":"2026-10-06T12:00:00Z","scheme":"mastercard","category":"shopping","metadata":{},"merchant":{"id":"merch_1","name":"Synthetic Grocer"}}]}"#,
            )
                .into_response(),
            "/pots" => (
                [(header::CONTENT_TYPE, "application/json")],
                r#"{"pots":[{"id":"pot_1","name":"Virgin","deleted":false},{"id":"pot_2","name":"Synthetic Amex","deleted":false}]}"#,
            )
                .into_response(),
            // Monzo blocks data access until the user approves in the app.
            _ => StatusCode::FORBIDDEN.into_response(),
        }
    }
    let calls = Calls::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(handle).with_state(calls.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, calls)
}

fn request(
    method: &str,
    path: &str,
    cookie: &str,
    body: impl Into<Body>,
) -> axum::http::Request<Body> {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:7310")
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded");
    if method == "POST" {
        builder = builder.header("origin", ORIGIN);
    }
    builder.body(body.into()).unwrap()
}

async fn text(response: Response) -> String {
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

struct App {
    _dir: tempfile::TempDir,
    app: Router,
    cookie: String,
    csrf: String,
}

impl App {
    async fn get(&self, path: &str) -> String {
        text(
            self.app
                .clone()
                .oneshot(request("GET", path, &self.cookie, ""))
                .await
                .unwrap(),
        )
        .await
    }
    async fn post(&self, path: &str, body: String) -> Response {
        self.app
            .clone()
            .oneshot(request("POST", path, &self.cookie, body))
            .await
            .unwrap()
    }
}

/// A local app with ready transactions and destinations, and a Monzo client file.
async fn app(api: &str, client_file: Option<&str>) -> App {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("data")).unwrap();
    store.import_csv(FIRST.as_bytes(), false).unwrap();
    store.save_rule("SYNTHETIC SHOP", "", "personal").unwrap();
    store
        .save_merchant_default("SYNTHETIC SHOP", "Shopping", "")
        .unwrap();
    store
        .save_settings(Settings {
            version: 0,
            personal_account: "acc_1".into(),
            personal_pot: "pot_1".into(),
            ..Settings::default()
        })
        .unwrap();
    let file = client_file.map(|text| {
        let path = dir.path().join("monzo.json");
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path
    });
    let config = WebConfig::new(ORIGIN, None)
        .unwrap()
        .monzo_client_file(file)
        .monzo_endpoints(api, "https://auth.monzo.example/");
    let state = AppState::with_config(store, config).unwrap();
    let token = state.startup_url().split('#').nth(1).unwrap().to_owned();
    let app = router(state);
    let response = app
        .clone()
        .oneshot(request("POST", "/session", "", format!("token={token}")))
        .await
        .unwrap();
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let html = text(
        app.clone()
            .oneshot(request("GET", "/", &cookie, ""))
            .await
            .unwrap(),
    )
    .await;
    let csrf = html
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    App {
        _dir: dir,
        app,
        cookie,
        csrf,
    }
}

const CLIENT: &str = r#"{"client_id":"oauth2client_synthetic","client_secret":"synthetic-secret"}"#;

#[tokio::test]
async fn connecting_to_monzo_unlocks_the_run_and_keeps_the_token_in_memory() {
    let (api, calls) = monzo().await;
    let app = app(&api, Some(CLIENT)).await;

    // The connect form redirects to Monzo's login, so the CSP must allow that origin.
    let response = app
        .app
        .clone()
        .oneshot(request("GET", "/run", &app.cookie, ""))
        .await
        .unwrap();
    let csp = response.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        csp.contains("form-action 'self' https://auth.monzo.example;"),
        "{csp}"
    );
    assert!(!csp.contains("unsafe"));

    // Before connecting, the run offers only the connect step.
    let html = app.get("/run").await;
    assert!(html.contains("Connect to Monzo") && !html.contains("Send transfers"));
    let plan = html
        .split("name=\"plan\" value=\"")
        .nth(1)
        .map(|s| s.split('"').next().unwrap().to_owned());
    assert!(plan.is_none());
    let response = app.post("/run", format!("csrf={}&plan=x", app.csrf)).await;
    assert!(text(response).await.contains("Connect to Monzo first"));

    // Connect sends the browser to Monzo with a fresh state and the callback URL.
    let response = app
        .post("/monzo/connect", format!("csrf={}&back=/run", app.csrf))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()["location"].to_str().unwrap().to_owned();
    assert!(location.starts_with(
        "https://auth.monzo.example/?client_id=oauth2client_synthetic&redirect_uri=http%3A%2F%2F127.0.0.1%3A7310%2Fmonzo%2Fcallback&response_type=code&state="
    ));
    assert!(!location.contains("synthetic-secret"));
    let state = location.rsplit("state=").next().unwrap().to_owned();
    assert_eq!(state.len(), 64);

    // Monzo's redirect is cross-site and carries no session cookie.
    let response = app
        .app
        .clone()
        .oneshot(request(
            "GET",
            &format!("/monzo/callback?code=code_1&state={state}"),
            "",
            "",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["referrer-policy"], "same-origin");
    let html = text(response).await;
    assert!(html.contains("action=\"/monzo/complete\" data-autosubmit"));
    assert!(html.contains("value=\"code_1\""));
    assert!(!html.contains("csrf") && !html.contains("SYNTHETIC"));

    // Completing needs a signed-in session and the matching state.
    let response = app
        .app
        .clone()
        .oneshot(request(
            "POST",
            "/monzo/complete",
            "",
            format!("code=code_1&state={state}"),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let wrong = app
        .post(
            "/monzo/complete",
            format!("code=code_1&state={}", "0".repeat(64)),
        )
        .await;
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    let response = app
        .post("/monzo/complete", format!("code=code_1&state={state}"))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/run?connected=true");
    // The state is single-use.
    let again = app
        .post("/monzo/complete", format!("code=code_1&state={state}"))
        .await;
    assert_eq!(again.status(), StatusCode::BAD_REQUEST);
    let exchange = calls.lock().unwrap()[0].clone();
    assert_eq!(
        (exchange.0.as_str(), exchange.1.as_str()),
        ("POST", "/oauth2/token")
    );
    assert!(
        exchange.3.contains("code=code_1") && exchange.3.contains("client_secret=synthetic-secret")
    );

    // Connected: the run uses the connection's token. This mock Monzo refuses
    // access, as it does until the user approves Recon in the app.
    let html = app.get("/run?connected=true").await;
    assert!(
        html.contains("Connected to Monzo") && html.contains("Approve Recon in your Monzo app")
    );
    assert!(html.contains("Send transfers"));
    let plan = html
        .split("name=\"plan\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    // A stale plan is refused before contacting Monzo.
    let before = calls.lock().unwrap().len();
    let stale = app
        .post("/run", format!("csrf={}&plan=stale", app.csrf))
        .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(calls.lock().unwrap().len(), before);
    let response = app
        .post("/run", format!("csrf={}&plan={plan}", app.csrf))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        text(response)
            .await
            .contains("Approve Recon in the Monzo app")
    );
    let used = calls.lock().unwrap().last().unwrap().clone();
    assert_eq!(used.1, "/accounts");
    assert_eq!(used.2, "Bearer tok_synthetic");

    // The token is never written to the data directory.
    for entry in walk(app._dir.path()) {
        let bytes = std::fs::read(&entry).unwrap();
        assert!(
            !bytes.windows(13).any(|w| w == b"tok_synthetic"),
            "{entry:?}"
        );
    }

    // Disconnect tells Monzo and forgets the token.
    let response = app
        .post("/monzo/disconnect", format!("csrf={}&back=/run", app.csrf))
        .await;
    assert_eq!(response.headers()["location"], "/run");
    let logout = calls.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        (logout.1.as_str(), logout.2.as_str()),
        ("/oauth2/logout", "Bearer tok_synthetic")
    );
    assert!(!app.get("/run").await.contains("Send transfers"));
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[tokio::test]
async fn callback_errors_bad_returns_and_missing_credentials_are_handled() {
    let (api, _) = monzo().await;
    let app = app(&api, Some(CLIENT)).await;
    for path in [
        "/monzo/callback?error=access_denied",
        "/monzo/callback?code=x&state=short",
    ] {
        let html = text(
            app.app
                .clone()
                .oneshot(request("GET", path, "", ""))
                .await
                .unwrap(),
        )
        .await;
        assert!(html.contains("id=\"error-message\"") && !html.contains("/monzo/complete"));
    }
    // Return paths are limited to the Run page and transfer pages.
    let response = app
        .post(
            "/monzo/connect",
            format!("csrf={}&back=https://evil.example/", app.csrf),
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let state = response.headers()["location"]
        .to_str()
        .unwrap()
        .rsplit("state=")
        .next()
        .unwrap()
        .to_owned();
    let response = app
        .post("/monzo/complete", format!("code=c&state={state}"))
        .await;
    assert_eq!(response.headers()["location"], "/run?connected=true");
    assert_eq!(
        app.post("/monzo/connect", "csrf=bad&back=/run".to_string())
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    let (api, _) = monzo().await;
    let missing = app_without_client(&api).await;
    let html = missing.get("/run").await;
    assert!(html.contains("No Monzo client file is configured"));
    assert!(!html.contains("action=\"/monzo/connect\""));
}

async fn app_without_client(api: &str) -> App {
    app(api, None).await
}

#[tokio::test]
async fn syncing_downloads_history_into_budgets_without_changing_the_run() {
    let (api, calls) = monzo().await;
    let app = app(&api, Some(CLIENT)).await;
    let csrf = format!("csrf={}", app.csrf);
    let refused = app.post("/monzo/sync", csrf.clone()).await;
    assert!(text(refused).await.contains("Connect to Monzo first"));
    assert!(!app.get("/monzo").await.contains("Sync now"));

    let response = app
        .post("/monzo/connect", format!("{csrf}&back=/monzo"))
        .await;
    let state = response.headers()["location"]
        .to_str()
        .unwrap()
        .rsplit("state=")
        .next()
        .unwrap()
        .to_owned();
    let response = app
        .post("/monzo/complete", format!("code=c&state={state}"))
        .await;
    assert_eq!(response.headers()["location"], "/monzo?connected=true");
    let run = |html: String| html.split("name=\"plan\" value=\"").nth(1).unwrap()[..64].to_owned();
    let before = run(app.get("/run").await);

    assert_eq!(
        app.post("/monzo/sync", "csrf=bad".into()).await.status(),
        StatusCode::BAD_REQUEST
    );
    let response = app.post("/monzo/sync", csrf.clone()).await;
    assert_eq!(response.headers()["location"], "/monzo?added=1");
    let html = app.get("/monzo?show=counted&account=personal").await;
    assert!(html.contains("Synthetic Grocer") && html.contains("£12.34"));

    // Settings lists the account's pots, except the one runs use.
    let html = app.get("/settings").await;
    assert!(html.contains("Synthetic Amex"));
    let form = format!("{csrf}&pot=pot_2&card=pot_2");
    let bad = app
        .post("/settings/card-pots", "csrf=bad&pot=pot_2".into())
        .await;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
    let response = app.post("/settings/card-pots", form).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let html = app.get("/settings").await;
    assert!(html.contains("name=\"card\" value=\"pot_2\" checked"));
    assert!(!html.contains("name=\"card\" value=\"pot_1\""));
    let html = app.get("/budgets?account=personal&date=2026-10-05").await;
    assert!(html.contains("href=\"/monzo/1\"") && html.contains("last synced"));
    assert_eq!(run(app.get("/run").await), before);
    // Syncing only reads.
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .all(|(method, path, ..)| method == "GET" || path == "/oauth2/token")
    );

    let response = app
        .post(
            "/monzo/1",
            format!("{csrf}&version=1&treatment=excluded&category=&show=counted&page=1"),
        )
        .await;
    assert_eq!(
        response.headers()["location"],
        "/monzo?show=counted&account=&page=1&updated=0"
    );
    let html = app.get("/budgets?account=personal&date=2026-10-05").await;
    assert!(!html.contains("Synthetic Grocer"));
    let detail = app.get("/monzo/1").await;
    assert!(detail.contains("SYNTHETIC GROCER"));
    let evil = app
        .post(
            "/monzo/1",
            format!("{csrf}&version=2&treatment=excluded&account=x%26y"),
        )
        .await;
    assert_eq!(evil.status(), StatusCode::BAD_REQUEST);
}
