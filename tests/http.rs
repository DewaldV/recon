use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    response::Response,
};
use http_body_util::BodyExt;
use recon::{
    storage::Store,
    web::{AppState, router},
};
use tower::ServiceExt;

const FIRST: &str = include_str!("fixtures/virgin-first.csv");

#[tokio::test]
async fn budgets_configure_both_accounts_render_period_spending_and_reject_stale_or_invalid_saves()
{
    let (_directory, app, cookie, csrf) = app().await;
    upload(&app, &cookie, &csrf, FIRST).await;
    let response = app
        .clone()
        .oneshot(request("GET", "/budgets", "", "", "text/html"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let html = text(
        app.clone()
            .oneshot(request(
                "GET",
                "/budgets?date=2026-10-01",
                &cookie,
                "",
                "text/html",
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("Unallocated purchases · £24.68"));
    assert!(html.contains("Set up your Personal budget"));
    let html = text(
        app.clone()
            .oneshot(request(
                "GET",
                "/budgets/personal/edit",
                &cookie,
                "",
                "text/html",
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("Monthly start day") && html.contains("No categories yet"));
    let fields = serde_urlencoded::to_string([
        ("csrf", csrf.as_str()),
        ("version", "0"),
        ("start_day", "31"),
        ("new_category", "Shopping & <extras>"),
        ("new_amount", "50.01"),
    ])
    .unwrap();
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/budgets/personal/edit",
            &cookie,
            fields.clone(),
            "application/x-www-form-urlencoded",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response.headers()["location"],
        "/budgets?account=personal&saved=true"
    );
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/budgets/personal/edit",
            &cookie,
            fields,
            "application/x-www-form-urlencoded",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    for (token, day, amount) in [
        ("bad", "25", "10"),
        (csrf.as_str(), "32", "10"),
        (csrf.as_str(), "25", "-1"),
        (csrf.as_str(), "25", "1.001"),
    ] {
        let fields = format!(
            "csrf={token}&version=1&start_day={day}&new_category=Other&new_amount={amount}"
        );
        let response = app
            .clone()
            .oneshot(request(
                "POST",
                "/budgets/personal/edit",
                &cookie,
                fields,
                "application/x-www-form-urlencoded",
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/budgets/joint/edit",
            &cookie,
            format!("csrf={csrf}&version=0&start_day=25&new_category=Shared&new_amount=200"),
            "application/x-www-form-urlencoded",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let html = text(
        app.clone()
            .oneshot(request(
                "GET",
                "/budgets?account=personal&date=2026-02-28",
                &cookie,
                "",
                "text/html",
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("2026-02-28 → 2026-03-30") && html.contains("£50.01"));
    assert!(!html.contains("Shopping & <extras>") && html.contains("&amp;"));
    assert!(html.contains("Within budget"));
    let fields = serde_urlencoded::to_string([
        ("csrf", csrf.as_str()),
        ("version", "1"),
        ("start_day", "31"),
        ("amount:Shopping & <extras>", "0"),
        ("amount:Shared", ""),
    ])
    .unwrap();
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/budgets/personal/edit",
            &cookie,
            fields,
            "application/x-www-form-urlencoded",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let html = text(
        app.clone()
            .oneshot(request(
                "GET",
                "/budgets/personal/edit",
                &cookie,
                "",
                "text/html",
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("value=\"0.00\"") && html.contains("value=\"31\""));
    let html = text(
        app.clone()
            .oneshot(request(
                "GET",
                "/budgets?account=joint&date=2026-02-28",
                &cookie,
                "",
                "text/html",
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(html.contains("2026-02-25 → 2026-03-24") && html.contains("£200.00"));
    for path in [
        "/budgets?account=invalid",
        "/budgets?date=2026-02-30",
        "/budgets?date=0001-01-01",
        "/budgets/invalid/edit",
    ] {
        let response = app
            .clone()
            .oneshot(request("GET", path, &cookie, "", "text/html"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}

fn request(
    method: &str,
    path: &str,
    cookie: &str,
    body: impl Into<Body>,
    content_type: &str,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:7310")
        .header("cookie", cookie);
    if method == "POST" {
        builder = builder.header("origin", "http://127.0.0.1:7310");
    }
    builder
        .header("content-type", content_type)
        .body(body.into())
        .unwrap()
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

async fn app() -> (tempfile::TempDir, Router, String, String) {
    let directory = tempfile::tempdir().unwrap();
    let state = AppState::new(Store::open(directory.path()).unwrap()).unwrap();
    let token = state.startup_url().split('#').nth(1).unwrap().to_owned();
    let app = router(state);
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/session",
            "",
            format!("token={token}"),
            "application/x-www-form-urlencoded",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let response = app
        .clone()
        .oneshot(request("GET", "/", &cookie, "", "text/html"))
        .await
        .unwrap();
    let html = text(response).await;
    let csrf = html
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    (directory, app, cookie, csrf)
}

fn multipart(csrf: &str, file: &str) -> String {
    format!(
        "--boundary\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\n{csrf}\r\n--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"synthetic.csv\"\r\nContent-Type: text/csv\r\n\r\n{file}\r\n--boundary--\r\n"
    )
}

async fn upload(app: &Router, cookie: &str, csrf: &str, file: &str) -> Response {
    app.clone()
        .oneshot(request(
            "POST",
            "/imports",
            cookie,
            multipart(csrf, file),
            "multipart/form-data; boundary=boundary",
        ))
        .await
        .unwrap()
}

const FORM: &str = "application/x-www-form-urlencoded";

async fn get(app: &Router, cookie: &str, path: &str) -> String {
    text(
        app.clone()
            .oneshot(request("GET", path, cookie, "", "text/html"))
            .await
            .unwrap(),
    )
    .await
}

async fn post(app: &Router, cookie: &str, path: &str, body: String) -> Response {
    app.clone()
        .oneshot(request("POST", path, cookie, body, FORM))
        .await
        .unwrap()
}

fn version(html: &str, id: i64) -> String {
    html.split(&format!("action=\"/review/{id}?"))
        .nth(1)
        .unwrap()
        .split("name=\"version\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn upload_redirects_to_review_with_the_result_and_reimporting_is_safe() {
    let (_directory, app, cookie, csrf) = app().await;
    let response = upload(&app, &cookie, &csrf, FIRST).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response.headers()["location"].to_str().unwrap().to_owned();
    assert!(location.starts_with("/review?import="));
    let html = get(&app, &cookie, &location).await;
    assert!(html.contains("Import complete"));
    assert!(html.contains("<strong>2</strong> new"));
    assert!(html.contains("1 could not be read"));
    assert!(html.contains("Transaction has no reference number."));
    let response = upload(&app, &cookie, &csrf, FIRST).await;
    let location = response.headers()["location"].to_str().unwrap().to_owned();
    let html = get(&app, &cookie, &location).await;
    assert!(html.contains("<strong>0</strong> new · 2 already known"));
    assert!(
        get(&app, &cookie, "/")
            .await
            .contains("2 transactions stored")
    );
}

#[tokio::test]
async fn host_origin_authentication_and_csrf_are_required() {
    let (_directory, app, cookie, csrf) = app().await;
    let response = app
        .clone()
        .oneshot(request("GET", "/review", "", "", "text/html"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(!text(response).await.contains("SYNTHETIC"));
    for field in ["host", "origin"] {
        let mut req = request(
            "POST",
            "/imports",
            &cookie,
            multipart(&csrf, FIRST),
            "multipart/form-data; boundary=boundary",
        );
        req.headers_mut()
            .insert(field, "https://evil.invalid".parse().unwrap());
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        upload(&app, &cookie, "bad", FIRST).await.status(),
        StatusCode::BAD_REQUEST
    );
    upload(&app, &cookie, &csrf, FIRST).await;
    for (path, body) in [
        ("/review/1", "csrf=bad&version=1&account=joint&category=x"),
        ("/review/bulk", "csrf=bad&ids=1&handling=ignored"),
        (
            "/transactions/1",
            "csrf=bad&version=1&account=&category=&description=&handling=open&back=",
        ),
        ("/run", "csrf=bad&plan=x&token=t"),
        ("/transfers/abc/retry", "csrf=bad&token=t"),
        ("/transfers/abc/cancel", "csrf=bad&token=t"),
        ("/merchants", "csrf=bad&merchant=a&category=b&description=c"),
        ("/rules", "csrf=bad&merchant=a&card=&account=joint"),
    ] {
        assert!(
            post(&app, &cookie, path, body.into())
                .await
                .status()
                .is_client_error(),
            "{path}"
        );
        assert_eq!(
            post(&app, "", path, body.replace("bad", &csrf))
                .await
                .status(),
            StatusCode::UNAUTHORIZED,
            "{path}"
        );
    }
    let html = get(&app, &cookie, "/review?status=all").await;
    assert!(html.contains("Needs review (2)"));
}

#[tokio::test]
async fn imported_html_is_escaped_and_security_headers_present() {
    let (_directory, app, cookie, csrf) = app().await;
    let evil = FIRST.replace(
        "SYNTHETIC SHOP",
        "<script>alert(1)</script><b hx-get='/evil'>test</b>",
    );
    assert_eq!(
        upload(&app, &cookie, &csrf, &evil).await.status(),
        StatusCode::SEE_OTHER
    );
    let response = app
        .clone()
        .oneshot(request("GET", "/review", &cookie, "", "text/html"))
        .await
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["referrer-policy"], "same-origin");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    assert!(
        !response.headers()["content-security-policy"]
            .to_str()
            .unwrap()
            .contains("unsafe")
    );
    let html = text(response).await;
    assert!(!html.contains("<script>alert"));
    assert!(!html.contains("<b hx-get"));
    assert!(html.contains("&lt;script&gt;") || html.contains("&#60;script&#62;"));
}

#[tokio::test]
async fn oversized_upload_is_rejected_without_import() {
    let (_directory, app, cookie, csrf) = app().await;
    let response = upload(
        &app,
        &cookie,
        &csrf,
        &"x".repeat(recon::importer::MAX_UPLOAD + 1),
    )
    .await;
    assert!(response.status().is_client_error());
    assert!(
        get(&app, &cookie, "/")
            .await
            .contains("No transactions yet")
    );
}

#[tokio::test]
async fn pagination_fragments_and_not_found() {
    let (_directory, app, cookie, csrf) = app().await;
    let header = FIRST.lines().next().unwrap();
    let row = FIRST.lines().nth(1).unwrap();
    let mut csv = format!("{header}\n");
    for id in 1..=51 {
        csv.push_str(&row.replace("00000000000000000000001", &format!("{id:023}")));
        csv.push('\n');
    }
    upload(&app, &cookie, &csrf, &csv).await;
    let mut req = request("GET", "/review?page=2", &cookie, "", "text/html");
    req.headers_mut()
        .insert("hx-request", "true".parse().unwrap());
    let html = text(app.clone().oneshot(req).await.unwrap()).await;
    assert!(!html.contains("<!doctype html>"));
    assert!(html.contains("Page 2 of 2"));
    assert_eq!(html.matches("<tr id=\"t-").count(), 1);
    for path in [
        "/transactions/999",
        "/transfers/missing",
        "/transfers/bad%20id",
    ] {
        let response = app
            .clone()
            .oneshot(request("GET", path, &cookie, "", "text/html"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let response = app
        .clone()
        .oneshot(request(
            "GET",
            "/review?status=bogus",
            &cookie,
            "",
            "text/html",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn quick_edits_refresh_the_list_and_ready_totals_and_reject_stale_versions() {
    let (_directory, app, cookie, csrf) = app().await;
    upload(&app, &cookie, &csrf, FIRST).await;
    let html = get(&app, &cookie, "/review").await;
    let old = version(&html, 1);
    let mut req = request(
        "POST",
        "/review/1?status=needs_review",
        &cookie,
        format!("csrf={csrf}&version={old}&account=personal&category=Shopping"),
        FORM,
    );
    req.headers_mut()
        .insert("hx-request", "true".parse().unwrap());
    let html = text(app.clone().oneshot(req).await.unwrap()).await;
    assert!(!html.contains("<!doctype html>"));
    assert!(html.contains("Saved SYNTHETIC SHOP · Ready."));
    assert!(html.contains("£12.34"));
    assert!(html.contains("Ready (1)"));
    assert_eq!(html.matches("<tr id=\"t-").count(), 1);
    let response = post(
        &app,
        &cookie,
        "/review/1",
        format!("csrf={csrf}&version={old}&account=joint&category=Shopping"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    // Without htmx the form falls back to a redirect.
    let html = get(&app, &cookie, "/review").await;
    let response = post(
        &app,
        &cookie,
        "/review/2?status=needs_review&q=shop",
        format!(
            "csrf={csrf}&version={}&account=joint&category=",
            version(&html, 2)
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response.headers()["location"],
        "/review?q=shop&status=needs_review&account=&page=1"
    );
}

#[tokio::test]
async fn the_transaction_page_edits_details_and_only_returns_to_review() {
    let (_directory, app, cookie, csrf) = app().await;
    upload(&app, &cookie, &csrf, FIRST).await;
    let html = get(&app, &cookie, "/transactions/1?status=all").await;
    assert!(html.contains("Reference 00000000000000000000001"));
    let back = html
        .split("name=\"back\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    assert!(
        back.starts_with("/review?q=&") && back.contains("status=all"),
        "{back}"
    );
    let form = |back: &str| {
        serde_urlencoded::to_string([
            ("csrf", csrf.as_str()),
            ("version", "1"),
            ("account", "joint"),
            ("category", "Groceries"),
            ("description", "Weekly shop"),
            ("handling", "open"),
            ("back", back),
            ("remember_default", "on"),
        ])
        .unwrap()
    };
    for evil in [
        "https://evil.invalid/",
        "//evil.invalid",
        "/review?status=bogus",
    ] {
        assert_eq!(
            post(&app, &cookie, "/transactions/1", form(evil))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    let response = post(&app, &cookie, "/transactions/1", form("/review?status=all")).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response.headers()["location"],
        "/review?q=&status=all&account=&page=1"
    );
    // Remembering the default filled the other purchase from the same merchant.
    let html = get(&app, &cookie, "/transactions/2").await;
    assert!(html.contains("value=\"Groceries\""));
    assert!(
        get(&app, &cookie, "/merchants")
            .await
            .contains("Weekly shop")
    );
}

#[tokio::test]
async fn bulk_changes_apply_to_selected_transactions() {
    let (_directory, app, cookie, csrf) = app().await;
    upload(&app, &cookie, &csrf, FIRST).await;
    let response = post(
        &app,
        &cookie,
        "/review/bulk?status=all",
        format!("csrf={csrf}&ids=1&ids=2&account=personal&category=Shopping&handling=keep"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let html = get(&app, &cookie, "/review").await;
    assert!(html.contains("Ready (2)") && html.contains("£24.68"));
    post(
        &app,
        &cookie,
        "/review/bulk",
        format!("csrf={csrf}&ids=2&account=keep&category=&handling=external"),
    )
    .await;
    let html = get(&app, &cookie, "/review").await;
    assert!(html.contains("Ready (1)") && html.contains("Done (1)"));
    let response = post(
        &app,
        &cookie,
        "/review/bulk",
        format!("csrf={csrf}&account=keep&category=&handling=keep"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn run_page_explains_what_is_missing_and_needs_a_monzo_connection() {
    let (_directory, app, cookie, csrf) = app().await;
    upload(&app, &cookie, &csrf, FIRST).await;
    let html = get(&app, &cookie, "/run").await;
    assert!(html.contains("Nothing is ready."));
    assert!(html.contains("2 transactions still need an account or category"));
    assert!(!html.contains("Send transfers"));
    post(
        &app,
        &cookie,
        "/review/bulk",
        format!("csrf={csrf}&ids=1&ids=2&account=personal&category=Shopping&handling=keep"),
    )
    .await;
    assert!(
        get(&app, &cookie, "/run")
            .await
            .contains("Save the account and pot IDs in Settings.")
    );
    let settings = format!(
        "csrf={csrf}&version=0&personal_account=acc_1&personal_pot=pot_1&joint_account=&joint_pot="
    );
    assert_eq!(
        post(&app, &cookie, "/settings", settings.clone())
            .await
            .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        post(&app, &cookie, "/settings", settings).await.status(),
        StatusCode::CONFLICT
    );
    // Ready to run, but Monzo must be connected first (no client file is configured here).
    let html = get(&app, &cookie, "/run").await;
    assert!(html.contains("acc_1 → pot_1") && html.contains("No Monzo client file is configured"));
    assert!(!html.contains("Send transfers") && !html.contains("name=\"token\""));
    let response = post(&app, &cookie, "/run", format!("csrf={csrf}&plan=stale")).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(text(response).await.contains("Connect to Monzo first"));
    assert!(
        get(&app, &cookie, "/transfers")
            .await
            .contains("No transfers yet.")
    );
}

#[tokio::test]
async fn merchants_aliases_and_rules_are_managed_and_escaped() {
    let (_directory, app, cookie, csrf) = app().await;
    upload(&app, &cookie, &csrf, FIRST).await;
    let response = post(
        &app,
        &cookie,
        "/merchants",
        format!(
            "csrf={csrf}&merchant=SYNTHETIC+SHOP&category=%3Cb%3EShops%3C%2Fb%3E&description=Things"
        ),
    )
    .await;
    assert_eq!(response.headers()["location"], "/merchants?notice=saved");
    let html = get(&app, &cookie, "/merchants?notice=saved").await;
    assert!(html.contains("Merchant default saved"), "{html}");
    assert!(
        !html.contains("<b>Shops")
            && (html.contains("&lt;b&gt;Shops") || html.contains("&#60;b&#62;Shops"))
    );
    let html = get(&app, &cookie, "/merchants").await;
    assert!(html.contains("name=\"kind\" value=\"alias\""));
    assert!(html.contains("<option value=\"SYNTHETIC SHOP\">SYNTHETIC SHOP</option>"));
    let response = post(
        &app,
        &cookie,
        "/merchants",
        format!("csrf={csrf}&merchant=Synthetic+Shop+Ltd&kind=alias&category=&description=&target=SYNTHETIC+SHOP"),
    )
    .await;
    assert_eq!(response.headers()["location"], "/merchants?notice=alias");
    let html = get(&app, &cookie, "/merchants").await;
    assert!(html.contains("name=\"key\" value=\"synthetic shop ltd\">Synthetic Shop Ltd"));
    // Aliases don't become merchants of their own.
    assert!(!html.contains("<option value=\"Synthetic Shop Ltd\">"));
    let html = get(&app, &cookie, "/merchants").await;
    assert!(html.contains("action=\"/merchants/edit\" id=\"edit-1\""));
    assert!(html.contains("form=\"edit-1\" name=\"merchant\" value=\"SYNTHETIC SHOP\""));
    let response = post(
        &app,
        &cookie,
        "/merchants/edit",
        format!("csrf={csrf}&key=synthetic+shop&merchant=Synthetic+Shop&category=Shopping&description=Updated"),
    )
    .await;
    assert_eq!(response.headers()["location"], "/merchants?notice=updated");
    assert!(
        get(&app, &cookie, "/merchants")
            .await
            .contains("value=\"Updated\"")
    );
    assert_eq!(
        post(
            &app,
            &cookie,
            "/merchants/edit",
            "csrf=bad&key=synthetic+shop&merchant=x&category=&description=".to_string()
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    for body in [
        format!("csrf={csrf}&merchant=x&kind=alias&target="),
        format!("csrf={csrf}&merchant=x&kind=alias&target=missing"),
        format!("csrf={csrf}&merchant=x&kind=other"),
    ] {
        assert_eq!(
            post(&app, &cookie, "/merchants", body).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    post(
        &app,
        &cookie,
        "/rules",
        format!("csrf={csrf}&merchant=SYNTHETIC+SHOP&card=&account=joint"),
    )
    .await;
    let html = get(&app, &cookie, "/rules?merchant=synthetic+shop").await;
    assert!(html.contains("<option value=\"SYNTHETIC SHOP\" selected>SYNTHETIC SHOP</option>"));
    assert!(html.contains("<option value=\"0000\">Card 0000</option>"));
    assert!(html.contains("action=\"/rules/edit\" id=\"rule-1\""));
    // Aliases aren't offered separately.
    assert!(!html.contains("<option value=\"Synthetic Shop Ltd\""));
    let html = get(&app, &cookie, "/rules?saved=true").await;
    assert!(html.contains("Rule saved.") && html.contains("<span data-view>Joint</span>"));
    let html = get(&app, &cookie, "/review?status=ready").await;
    assert!(html.contains("Ready (2)"));
    let response = post(
        &app,
        &cookie,
        "/rules/edit",
        format!("csrf={csrf}&key=synthetic+shop&old_card=&merchant=SYNTHETIC+SHOP&card=0000&account=personal"),
    )
    .await;
    assert_eq!(response.headers()["location"], "/rules?saved=true");
    let html = get(&app, &cookie, "/rules").await;
    assert!(html.contains("<option value=\"0000\" selected>Card 0000</option>"));
    assert!(html.contains("<span data-view>Personal</span>"));
    assert_eq!(
        post(
            &app,
            &cookie,
            "/rules/edit",
            format!("csrf={csrf}&key=missing&old_card=&merchant=X&card=&account=joint")
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    post(
        &app,
        &cookie,
        "/rules",
        format!("csrf={csrf}&merchant=SYNTHETIC+SHOP&card=0000&account="),
    )
    .await;
    assert!(get(&app, &cookie, "/rules").await.contains("No rules yet."));
}

#[tokio::test]
async fn importing_with_the_done_box_marks_new_transactions_done() {
    let (_directory, app, cookie, csrf) = app().await;
    let body = format!(
        "--boundary\r\nContent-Disposition: form-data; name=\"csrf\"\r\n\r\n{csrf}\r\n--boundary\r\nContent-Disposition: form-data; name=\"done\"\r\n\r\non\r\n--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"old.csv\"\r\nContent-Type: text/csv\r\n\r\n{FIRST}\r\n--boundary--\r\n"
    );
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/imports",
            &cookie,
            body,
            "multipart/form-data; boundary=boundary",
        ))
        .await
        .unwrap();
    let location = response.headers()["location"].to_str().unwrap().to_owned();
    let html = get(&app, &cookie, &location).await;
    assert!(html.contains("2 marked done"));
    assert!(html.contains("Done (2)") && html.contains("Needs review (0)"));
    assert!(!get(&app, &cookie, "/settings").await.contains("ignore"));
}
