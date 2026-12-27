//! Monzo OAuth for running transfers. The access token lives in memory only:
//! it is never written to disk, and the refresh token is discarded.
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use reqwest::{Client, Url};
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::{Error, Result};

pub const CALLBACK: &str = "/monzo/callback";
pub const API: &str = "https://api.monzo.com";
pub const AUTH: &str = "https://auth.monzo.com";

/// `$XDG_CONFIG_HOME/recon/monzo.json`, falling back to `~/.config/recon/monzo.json`.
pub fn default_client_file() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|base| base.join("recon/monzo.json"))
}

#[derive(Deserialize)]
struct File {
    client_id: String,
    client_secret: String,
}

pub struct Credentials {
    client_id: String,
    client_secret: Zeroizing<String>,
}

impl Credentials {
    /// Read `{"client_id": "…", "client_secret": "…"}`, refusing a file others can read.
    pub fn read(path: &Path) -> Result<Self> {
        let shown = path.display();
        let metadata = std::fs::metadata(path).map_err(|_| {
            Error::Invalid(format!(
                "Monzo client file {shown} is missing. Add {{\"client_id\": …, \"client_secret\": …}} from the Monzo developer portal."
            ))
        })?;
        if metadata.permissions().mode() & 0o007 != 0 {
            return Err(Error::Invalid(format!(
                "Monzo client file {shown} is readable by other users. Run chmod 600 on it."
            )));
        }
        let bytes = Zeroizing::new(std::fs::read(path)?);
        let file: File = serde_json::from_slice(&bytes).map_err(|_| {
            Error::Invalid(format!(
                "Monzo client file {shown} must be JSON with client_id and client_secret."
            ))
        })?;
        if file.client_id.trim().is_empty() || file.client_secret.trim().is_empty() {
            return Err(Error::Invalid(format!(
                "Monzo client file {shown} is missing client_id or client_secret."
            )));
        }
        Ok(Self {
            client_id: file.client_id.trim().to_owned(),
            client_secret: Zeroizing::new(file.client_secret.trim().to_owned()),
        })
    }

    pub fn authorization_url(&self, auth: &str, redirect: &str, state: &str) -> String {
        let mut url = Url::parse(auth).expect("valid Monzo auth URL");
        url.query_pairs_mut().extend_pairs([
            ("client_id", self.client_id.as_str()),
            ("redirect_uri", redirect),
            ("response_type", "code"),
            ("state", state),
        ]);
        url.into()
    }
}

/// A short-lived Monzo access token.
pub struct Token {
    pub access: Zeroizing<String>,
    pub expires_in: Duration,
}

#[derive(Deserialize)]
struct Exchange {
    access_token: String,
    expires_in: u64,
}

fn client(api: &str) -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .https_only(api.starts_with("https://"))
        .build()
        .map_err(|_| Error::Worker)
}

/// Exchange an authorization code for an access token.
pub async fn exchange(
    credentials: &Credentials,
    api: &str,
    redirect: &str,
    code: &str,
) -> Result<Token> {
    let response = client(api)?
        .post(format!("{api}/oauth2/token"))
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", credentials.client_id.as_str()),
            ("client_secret", credentials.client_secret.as_str()),
            ("redirect_uri", redirect),
            ("code", code),
        ])
        .send()
        .await
        .map_err(|_| Error::Invalid("Could not reach Monzo. Try connecting again.".into()))?;
    if !response.status().is_success() {
        return Err(Error::Invalid(if response.status().is_client_error() {
            "Monzo didn't accept the login. It may have expired or already been used; connect again.".into()
        } else {
            "Monzo couldn't complete the login. Try connecting again shortly.".into()
        }));
    }
    let mut token: Exchange = response
        .json()
        .await
        .map_err(|_| Error::Invalid("Monzo returned an unexpected login response.".into()))?;
    if token.access_token.is_empty() || token.expires_in == 0 {
        return Err(Error::Invalid(
            "Monzo returned an unexpected login response.".into(),
        ));
    }
    Ok(Token {
        access: Zeroizing::new(std::mem::take(&mut token.access_token)),
        expires_in: Duration::from_secs(token.expires_in),
    })
}

/// Invalidate an access token. Best effort: the token is dropped locally regardless.
pub async fn logout(api: &str, token: &str) {
    if let Ok(client) = client(api) {
        let _ = client
            .post(format!("{api}/oauth2/logout"))
            .bearer_auth(token)
            .send()
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, mode: u32, text: &str) -> PathBuf {
        let path = dir.join("monzo.json");
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn credentials_must_be_private_and_complete() {
        let dir = tempfile::tempdir().unwrap();
        let good = r#"{"client_id":"oauth2client_1","client_secret":"secret"}"#;
        let path = write(dir.path(), 0o644, good);
        assert!(
            Credentials::read(&path)
                .err()
                .unwrap()
                .to_string()
                .contains("chmod 600")
        );
        let path = write(dir.path(), 0o600, good);
        let credentials = Credentials::read(&path).unwrap();
        let url = credentials.authorization_url(AUTH, "https://r.example/monzo/callback", "abc");
        assert!(url.starts_with("https://auth.monzo.com/?client_id=oauth2client_1&redirect_uri=https%3A%2F%2Fr.example%2Fmonzo%2Fcallback&response_type=code&state=abc"));
        assert!(!url.contains("secret"));
        for bad in ["{}", r#"{"client_id":"x","client_secret":" "}"#, "not json"] {
            let path = write(dir.path(), 0o600, bad);
            assert!(Credentials::read(&path).is_err(), "{bad}");
        }
        assert!(Credentials::read(&dir.path().join("missing.json")).is_err());
    }

    type Seen = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    async fn mock(status: u16, response: &'static str) -> (String, Seen) {
        use axum::{Router, extract::State, routing::post};
        let seen = Seen::default();
        let router = Router::new()
            .route(
                "/oauth2/token",
                post(move |State(seen): State<Seen>, body: String| async move {
                    seen.lock().unwrap().push(body);
                    (
                        axum::http::StatusCode::from_u16(status).unwrap(),
                        [("content-type", "application/json")],
                        response,
                    )
                }),
            )
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (url, seen)
    }

    fn credentials() -> Credentials {
        Credentials {
            client_id: "oauth2client_1".into(),
            client_secret: Zeroizing::new("secret".into()),
        }
    }

    #[tokio::test]
    async fn exchange_sends_the_code_and_keeps_only_the_access_token() {
        let (api, seen) = mock(
            200,
            r#"{"access_token":"tok_1","refresh_token":"ref_1","expires_in":21600,"token_type":"Bearer","user_id":"user_1"}"#,
        )
        .await;
        let token = exchange(
            &credentials(),
            &api,
            "http://127.0.0.1:7310/monzo/callback",
            "code&1",
        )
        .await
        .unwrap();
        assert_eq!(
            (token.access.as_str(), token.expires_in.as_secs()),
            ("tok_1", 21600)
        );
        let body: std::collections::BTreeMap<String, String> =
            serde_urlencoded::from_str(&seen.lock().unwrap()[0]).unwrap();
        assert_eq!(body["grant_type"], "authorization_code");
        assert_eq!(body["client_secret"], "secret");
        assert_eq!(body["code"], "code&1");
        assert_eq!(body["redirect_uri"], "http://127.0.0.1:7310/monzo/callback");
    }

    #[tokio::test]
    async fn exchange_failures_are_explained() {
        for (status, response, expected) in [
            (401, "{}", "connect again"),
            (500, "{}", "shortly"),
            (200, r#"{"access_token":"","expires_in":10}"#, "unexpected"),
            (200, "not json", "unexpected"),
        ] {
            let (api, _) = mock(status, response).await;
            let error = exchange(&credentials(), &api, "r", "c")
                .await
                .err()
                .unwrap();
            assert!(
                error.to_string().contains(expected),
                "{status} {response}: {error}"
            );
        }
    }
}
