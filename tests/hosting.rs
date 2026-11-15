use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    response::Response,
};
use http_body_util::BodyExt;
use recon::{
    storage::Store,
    web::{AppState, WebConfig, hash_password, router},
};
use tower::ServiceExt;

const PASSWORD: &str = "synthetic-test-password";
const ORIGIN: &str = "https://recon.example.org";

fn request(method: &str, path: &str, body: &str, cookie: &str) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("host", "recon.example.org")
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded");
    if method == "POST" {
        builder = builder.header("origin", ORIGIN);
    }
    builder.body(Body::from(body.to_owned())).unwrap()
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

fn fixture() -> (tempfile::TempDir, AppState, Router) {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("password-hash"),
        hash_password(PASSWORD).unwrap(),
    )
    .unwrap();
    let state = state(&directory);
    let app = router(state.clone());
    (directory, state, app)
}

fn state(directory: &tempfile::TempDir) -> AppState {
    AppState::with_config(
        Store::open(&directory.path().join("data")).unwrap(),
        WebConfig::new(ORIGIN, Some(&directory.path().join("password-hash"))).unwrap(),
    )
    .unwrap()
}

async fn login(app: &Router) -> String {
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/login",
            &format!("password={PASSWORD}"),
            "",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/");
    let cookie = response.headers()["set-cookie"].to_str().unwrap();
    for attribute in [
        "HttpOnly",
        "SameSite=Strict",
        "Secure",
        "Path=/",
        "Max-Age=43200",
    ] {
        assert!(cookie.contains(attribute), "{attribute}");
    }
    assert!(!cookie.contains("Domain="));
    cookie.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn hosted_login_logout_and_restart_with_the_same_password() {
    let (directory, state_before, app) = fixture();
    assert_eq!(state_before.startup_url(), format!("{ORIGIN}/login"));
    let response = app
        .clone()
        .oneshot(request("GET", "/review", "", ""))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()["location"], "/login");
    let mut fragment = request("GET", "/review", "", "");
    fragment
        .headers_mut()
        .insert("hx-request", "true".parse().unwrap());
    let response = app.clone().oneshot(fragment).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["hx-redirect"], "/login");
    assert!(text(response).await.is_empty());
    let page = text(
        app.clone()
            .oneshot(request("GET", "/login", "", ""))
            .await
            .unwrap(),
    )
    .await;
    assert!(page.contains("type=\"password\""));
    assert!(!page.contains(PASSWORD) && !page.contains("bootstrap-status"));
    assert_eq!(
        app.clone()
            .oneshot(request("POST", "/session", "token=anything", ""))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let cookie = login(&app).await;
    assert_eq!(
        app.clone()
            .oneshot(request("GET", "/review", "", &cookie))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let page = text(
        app.clone()
            .oneshot(request("GET", "/logout", "", &cookie))
            .await
            .unwrap(),
    )
    .await;
    let csrf = page
        .split("name=\"csrf\" value=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    assert_eq!(
        app.clone()
            .oneshot(request("POST", "/logout", "csrf=wrong", &cookie))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let response = app
        .clone()
        .oneshot(request("POST", "/logout", &format!("csrf={csrf}"), &cookie))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(
        response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(
        app.clone()
            .oneshot(request("GET", "/review", "", &cookie))
            .await
            .unwrap()
            .status(),
        StatusCode::SEE_OTHER
    );
    drop(app);
    drop(state_before);

    let app = router(state(&directory));
    assert_eq!(
        app.clone()
            .oneshot(request("GET", "/review", "", &cookie))
            .await
            .unwrap()
            .status(),
        StatusCode::SEE_OTHER
    );
    let fresh_cookie = login(&app).await;
    assert_ne!(cookie, fresh_cookie);
    assert_eq!(
        app.oneshot(request("GET", "/review", "", &fresh_cookie))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn proxy_headers_cannot_bypass_host_origin_or_authentication() {
    let (_directory, _state, app) = fixture();
    assert_eq!(
        app.clone()
            .oneshot(request(
                "POST",
                "/login",
                &format!("password={}", "x".repeat(4096)),
                ""
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    for field in ["host", "origin"] {
        let mut req = request("POST", "/login", &format!("password={PASSWORD}"), "");
        req.headers_mut()
            .insert(field, "https://evil.example".parse().unwrap());
        req.headers_mut()
            .insert("x-forwarded-host", "recon.example.org".parse().unwrap());
        req.headers_mut()
            .insert("x-forwarded-proto", "https".parse().unwrap());
        assert_eq!(
            app.clone().oneshot(req).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let mut req = request("POST", "/login", &format!("password={PASSWORD}"), "");
    req.headers_mut().remove("origin");
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let mut req = request("POST", "/settings", "version=0", "");
    req.headers_mut()
        .insert("remote-user", "admin".parse().unwrap());
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let response = app
        .clone()
        .oneshot(request("POST", "/login", "password=wrong-password", ""))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(!response.headers().contains_key("set-cookie"));
    assert!(!text(response).await.contains("wrong-password"));
    let response = app
        .oneshot(request(
            "POST",
            "/login",
            &format!("password={PASSWORD}"),
            "",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["retry-after"], "1");
}

#[test]
fn hosted_configuration_rejects_insecure_or_ambiguous_origins_and_invalid_hashes() {
    let directory = tempfile::tempdir().unwrap();
    let hash = directory.path().join("password-hash");
    std::fs::write(&hash, hash_password(PASSWORD).unwrap()).unwrap();
    for origin in [
        "http://recon.example.org",
        "https://user@recon.example.org",
        "https://recon.example.org/path",
        "https://recon.example.org/?query",
        "https://recon.example.org/#fragment",
        "ftp://recon.example.org",
    ] {
        assert!(WebConfig::new(origin, Some(&hash)).is_err(), "{origin}");
    }
    assert!(WebConfig::new(ORIGIN, None).is_err());
    assert!(WebConfig::new("http://127.0.0.1:7311", None).is_ok());
    assert!(WebConfig::new("http://127.0.0.2:7311", None).is_ok());
    assert!(WebConfig::new("http://[::1]:7311", None).is_ok());
    assert!(WebConfig::new("https://recon.example.org:8443/", Some(&hash)).is_ok());
    std::fs::write(&hash, "not-a-password-hash").unwrap();
    assert!(WebConfig::new(ORIGIN, Some(&hash)).is_err());
    assert!(hash_password("short").is_err());
}
