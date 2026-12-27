use super::*;
use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    response::IntoResponse,
};
use chrono::DateTime;
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
struct Call {
    method: String,
    path: String,
    fields: BTreeMap<String, String>,
    authorization: String,
}
#[derive(Default)]
struct Script {
    replies: VecDeque<(u16, String)>,
    calls: Vec<Call>,
}
struct Server {
    task: tokio::task::JoinHandle<()>,
    script: Arc<Mutex<Script>>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn mock(replies: Vec<(u16, String)>) -> (Monzo, Server) {
    async fn handle(
        State(state): State<Arc<Mutex<Script>>>,
        request: Request,
    ) -> impl IntoResponse {
        let method = request.method().to_string();
        let path = request.uri().path().to_owned();
        let query = request.uri().query().unwrap_or("").to_owned();
        let authorization = request.headers()["authorization"]
            .to_str()
            .unwrap()
            .to_owned();
        let body = to_bytes(request.into_body(), 100_000).await.unwrap();
        let fields = serde_urlencoded::from_bytes(if method == "GET" {
            query.as_bytes()
        } else {
            &body
        })
        .unwrap();
        let mut state = state.lock().unwrap();
        state.calls.push(Call {
            method,
            path,
            fields,
            authorization,
        });
        let (status, body) = state.replies.pop_front().expect("unexpected HTTP request");
        (
            axum::http::StatusCode::from_u16(status).unwrap(),
            [("content-type", "application/json")],
            body,
        )
    }
    let script = Arc::new(Mutex::new(Script {
        replies: replies.into(),
        ..Default::default()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(handle).with_state(script.clone());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (
        Monzo {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .unwrap(),
            token: Zeroizing::new("synthetic-token".into()),
            base_url,
            poll_delay: Duration::ZERO,
        },
        Server { task, script },
    )
}

fn transfer() -> Transfer {
    Transfer {
        id: "11111111-2222-4333-8444-555555555555".into(),
        allocation: "personal".into(),
        account_id: "acc_1".into(),
        pot_id: "pot_1".into(),
        amount_pence: 934,
        note: "Recon 2026-12-01 · 3 transactions · £9.34".into(),
        status: "pending".into(),
        monzo_transaction_id: String::new(),
        message: String::new(),
        candidates: Vec::new(),
        created_at: "2026-12-01T10:00:00Z".into(),
        count: 3,
        submitted: false,
    }
}

#[tokio::test]
async fn deposit_uses_the_transfer_id_as_dedupe_id() {
    let (bank, server) = mock(vec![(
        200,
        json!({"id":"pot_1","currency":"GBP"}).to_string(),
    )])
    .await;
    bank.deposit(&transfer()).await.unwrap();
    let calls = server.script.lock().unwrap().calls.clone();
    assert_eq!(calls[0].method, "PUT");
    assert_eq!(calls[0].path, "/pots/pot_1/deposit");
    assert_eq!(calls[0].fields["dedupe_id"], transfer().id);
    assert_eq!(calls[0].fields["amount"], "934");
    assert_eq!(calls[0].fields["source_account_id"], "acc_1");
    assert_eq!(calls[0].authorization, "Bearer synthetic-token");
}

#[tokio::test]
async fn transactions_page_through_results_and_read_both_markers() {
    let full: Vec<_> = (0..100)
        .map(|i| json!({"id": format!("tx_{i:03}"), "created":"2026-12-01T10:00:00Z", "amount": -1, "currency":"GBP", "account_id":"acc_1", "metadata": {}}))
        .collect();
    let last = json!({"transactions": [
        {"id":"tx_099","created":"2026-12-01T10:00:00Z","amount":-1,"currency":"GBP","metadata":{}},
        {"id":"tx_new","created":"2026-12-01T10:01:00Z","amount":-934,"currency":"GBP","metadata":{"pot_id":"pot_1","recon_transfer":"abc"}},
        {"id":"tx_old","created":"2026-12-01T10:02:00Z","amount":-5,"currency":"GBP","metadata":{"recon_operation":"legacy"},"decline_reason":"INSUFFICIENT_FUNDS"},
        {"id":"tx_elsewhere","created":"2026-12-01T10:02:00Z","amount":-5,"currency":"GBP","account_id":"acc_2","metadata":{}}
    ]});
    let (bank, server) = mock(vec![
        (200, json!({"transactions": full}).to_string()),
        (200, last.to_string()),
    ])
    .await;
    let since = DateTime::parse_from_rfc3339("2026-12-01T09:58:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let listed = bank.transactions("acc_1", since).await.unwrap();
    assert_eq!(listed.len(), 102);
    let new = listed.iter().find(|t| t.id == "tx_new").unwrap();
    assert_eq!(
        (new.pot_id.as_str(), new.marker.as_str(), new.amount),
        ("pot_1", "abc", -934)
    );
    let old = listed.iter().find(|t| t.id == "tx_old").unwrap();
    assert!(old.declined && old.marker == "legacy");
    let calls = server.script.lock().unwrap().calls.clone();
    assert_eq!(calls[0].fields["since"], since.to_rfc3339());
    assert_eq!(calls[1].fields["since"], "tx_099");
}

#[tokio::test]
async fn annotate_writes_the_note_and_marker() {
    let (bank, server) = mock(vec![(
        200,
        json!({"transaction":{"id":"tx_1"}}).to_string(),
    )])
    .await;
    bank.annotate(&transfer(), "tx_1").await.unwrap();
    let calls = server.script.lock().unwrap().calls.clone();
    assert_eq!(calls[0].method, "PATCH");
    assert_eq!(calls[0].path, "/transactions/tx_1");
    assert_eq!(calls[0].fields["metadata[recon_transfer]"], transfer().id);
    assert_eq!(calls[0].fields["metadata[notes]"], transfer().note);
    assert!(matches!(
        bank.annotate(&transfer(), "../evil").await,
        Err(BankFailure::Rejected)
    ));
}

#[tokio::test]
async fn http_failures_map_to_retryable_messages() {
    for (status, expected) in [
        (401, "refused access"),
        (429, "rate limit"),
        (500, "unclear"),
        (400, "rejected"),
    ] {
        let (bank, _server) = mock(vec![(status, "{}".into())]).await;
        let error = bank.deposit(&transfer()).await.unwrap_err();
        assert!(
            error.message().contains(expected),
            "{status}: {}",
            error.message()
        );
    }
}
