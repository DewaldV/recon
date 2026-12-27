//! Backend-only temporary credentials. No remote error body is surfaced or logged.
use crate::{
    settings::Destination,
    transfers::{Bank, BankFailure, BankTransaction, Transfer},
};
use chrono::{DateTime, Utc};
use reqwest::{Client, Method, StatusCode};
use serde_json::Value;
use std::time::Duration;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

pub struct Monzo {
    client: Client,
    token: Zeroizing<String>,
    base_url: String,
    poll_delay: Duration,
}

struct RequestFailure {
    failure: BankFailure,
    status: Option<u16>,
    detail: &'static str,
}

fn preflight_failure(allocation: &str, check: &str, detail: impl AsRef<str>) -> BankFailure {
    let label = match allocation {
        "personal" => "Personal",
        "joint" => "Joint",
        _ => "Configured account",
    };
    let message = format!(
        "{label} preflight failed ({check}): {} Nothing was sent.",
        detail.as_ref()
    );
    // Only locally composed diagnostics: no token, IDs, response bodies or request headers.
    eprintln!("{message}");
    BankFailure::Preflight(message)
}

impl Monzo {
    pub fn new(token: String) -> crate::Result<Self> {
        Self::with_api(token, crate::oauth::API)
    }

    pub fn with_api(token: String, api: &str) -> crate::Result<Self> {
        let token = Zeroizing::new(token);
        if token.trim().is_empty() || token.len() > 4096 || token.chars().any(char::is_control) {
            return Err(crate::Error::Invalid("Connect to Monzo again.".into()));
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .https_only(api.starts_with("https://"))
            .build()
            .map_err(|_| crate::Error::Worker)?;
        Ok(Self {
            client,
            token,
            base_url: api.into(),
            poll_delay: Duration::from_secs(1),
        })
    }
    async fn request(
        &self,
        method: Method,
        path: &str,
        fields: &[(&str, String)],
    ) -> std::result::Result<Value, BankFailure> {
        self.request_detailed(method, path, fields)
            .await
            .map_err(|e| e.failure)
    }

    async fn request_detailed(
        &self,
        method: Method,
        path: &str,
        fields: &[(&str, String)],
    ) -> std::result::Result<Value, RequestFailure> {
        let mut request = self
            .client
            .request(method.clone(), format!("{}{path}", self.base_url))
            .bearer_auth(self.token.as_str());
        request = if method == Method::GET {
            request.query(fields)
        } else {
            request.form(fields)
        };
        let response = request.send().await.map_err(|e| RequestFailure {
            failure: BankFailure::Uncertain,
            status: None,
            detail: if e.is_timeout() {
                "Monzo request timed out."
            } else {
                "Could not connect to Monzo or receive its response."
            },
        })?;
        let status = response.status();
        let failure = match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Some((
                BankFailure::Unauthorized,
                "Approve Recon in the Monzo app, or connect to Monzo again.",
            )),
            StatusCode::TOO_MANY_REQUESTS => Some((
                BankFailure::RateLimited,
                "Monzo rate limit reached; wait before retrying.",
            )),
            StatusCode::REQUEST_TIMEOUT | StatusCode::CONFLICT => Some((
                BankFailure::Uncertain,
                "Monzo could not complete the request; retry later.",
            )),
            s if s.is_client_error() => {
                Some((BankFailure::Rejected, "Monzo rejected this API request."))
            }
            s if !s.is_success() => Some((
                BankFailure::Uncertain,
                "Monzo returned an unsuccessful response; retry later.",
            )),
            _ => None,
        };
        if let Some((failure, detail)) = failure {
            return Err(RequestFailure {
                failure,
                status: Some(status.as_u16()),
                detail,
            });
        }
        response.json().await.map_err(|_| RequestFailure {
            failure: BankFailure::Uncertain,
            status: Some(status.as_u16()),
            detail: "Monzo returned an unreadable JSON response.",
        })
    }

    async fn preflight_request(
        &self,
        allocation: &str,
        path: &str,
        fields: &[(&str, String)],
    ) -> std::result::Result<Value, BankFailure> {
        self.request_detailed(Method::GET, path, fields)
            .await
            .map_err(|e| {
                let detail = if let Some(status) = e.status {
                    format!("HTTP {status}. {}", e.detail)
                } else {
                    e.detail.into()
                };
                preflight_failure(allocation, path, detail)
            })
    }
}

impl Monzo {
    /// An account's transactions with merchant details, for budgets.
    pub async fn history(
        &self,
        account_id: &str,
        since: DateTime<Utc>,
    ) -> std::result::Result<Vec<Value>, BankFailure> {
        self.list(account_id, since, true).await
    }

    /// The account's pots, including closed ones.
    pub async fn pots(&self, account_id: &str) -> std::result::Result<Vec<Value>, BankFailure> {
        let fields = [("current_account_id", account_id.to_owned())];
        let mut response = self.request(Method::GET, "/pots", &fields).await?;
        match response["pots"].take() {
            Value::Array(pots) => Ok(pots),
            _ => Err(BankFailure::Uncertain),
        }
    }

    /// Every transaction on the account since a time, oldest first, without repeats.
    async fn list(
        &self,
        account_id: &str,
        since: DateTime<Utc>,
        merchants: bool,
    ) -> std::result::Result<Vec<Value>, BankFailure> {
        let mut cursor = since.to_rfc3339();
        let mut seen = std::collections::BTreeSet::new();
        let mut listed = Vec::new();
        for _ in 0..100 {
            let mut fields = vec![
                ("account_id", account_id.to_owned()),
                ("since", cursor.clone()),
                ("limit", "100".into()),
            ];
            if merchants {
                fields.push(("expand[]", "merchant".into()));
            }
            let mut page = self.request(Method::GET, "/transactions", &fields).await?;
            let Value::Array(rows) = page["transactions"].take() else {
                return Err(BankFailure::Uncertain);
            };
            let full = rows.len() >= 100;
            for tx in rows {
                let id = tx["id"].as_str().ok_or(BankFailure::Uncertain)?.to_owned();
                cursor.clone_from(&id);
                if seen.insert(id) && tx["account_id"].as_str().is_none_or(|a| a == account_id) {
                    listed.push(tx);
                }
            }
            if !full {
                return Ok(listed);
            }
        }
        Err(BankFailure::Uncertain)
    }
}

impl Bank for Monzo {
    async fn preflight(
        &self,
        destinations: &[(Destination, i64)],
    ) -> std::result::Result<(), BankFailure> {
        for (target, total) in destinations {
            let allocation = target.allocation.as_str();
            if !crate::settings::valid_id(&target.account_id, "acc_")
                || !crate::settings::valid_id(&target.pot_id, "pot_")
            {
                return Err(preflight_failure(
                    allocation,
                    "configuration",
                    "Account or pot ID format is invalid. Check Settings.",
                ));
            }
            let kind = if target.allocation == "personal" {
                "uk_retail"
            } else {
                "uk_retail_joint"
            };
            let accounts = self
                .preflight_request(allocation, "/accounts", &[("account_type", kind.into())])
                .await?;
            let accounts = accounts["accounts"].as_array().ok_or_else(|| {
                preflight_failure(
                    allocation,
                    "accounts response",
                    "Monzo did not return an accounts list.",
                )
            })?;
            let account = accounts.iter().find(|a| a["id"] == target.account_id)
                .ok_or_else(|| preflight_failure(allocation,"account lookup","The saved account ID was not returned for this account type. Check the Personal/Joint allocation and that you approved access to this account."))?;
            if account["closed"] == true {
                return Err(preflight_failure(
                    allocation,
                    "account status",
                    "The saved account is closed.",
                ));
            }
            let pots = self
                .preflight_request(
                    allocation,
                    "/pots",
                    &[("current_account_id", target.account_id.clone())],
                )
                .await?;
            let pots = pots["pots"].as_array().ok_or_else(|| {
                preflight_failure(
                    allocation,
                    "pots response",
                    "Monzo did not return a pots list.",
                )
            })?;
            let pot = pots.iter().find(|p| p["id"] == target.pot_id)
                .ok_or_else(|| preflight_failure(allocation,"pot lookup","The saved pot ID was not returned for the saved account. Check that the pot belongs to this account."))?;
            if pot["deleted"] != false {
                return Err(preflight_failure(
                    allocation,
                    "pot status",
                    "The pot is deleted or Monzo did not confirm its active status.",
                ));
            }
            if pot["currency"] != "GBP" {
                return Err(preflight_failure(
                    allocation,
                    "pot currency",
                    "Monzo did not report GBP as the pot currency.",
                ));
            }
            let balance = self
                .preflight_request(
                    allocation,
                    "/balance",
                    &[("account_id", target.account_id.clone())],
                )
                .await?;
            if balance["currency"] != "GBP" {
                return Err(preflight_failure(
                    allocation,
                    "account currency",
                    "Monzo did not report GBP as the account currency.",
                ));
            }
            let available = balance["balance"].as_i64().ok_or_else(|| {
                preflight_failure(
                    allocation,
                    "balance response",
                    "Monzo did not return a valid available account balance.",
                )
            })?;
            if available < *total {
                return Err(preflight_failure(
                    allocation,
                    "insufficient funds",
                    format!(
                        "The source account's available balance is below the £{} required for this allocation. Money already in pots is not part of the available account balance.",
                        crate::transactions::money(*total)
                    ),
                ));
            }
        }
        Ok(())
    }
    async fn deposit(&self, transfer: &Transfer) -> std::result::Result<(), BankFailure> {
        let result = self
            .request(
                Method::PUT,
                &format!("/pots/{}/deposit", transfer.pot_id),
                &[
                    ("source_account_id", transfer.account_id.clone()),
                    ("amount", transfer.amount_pence.to_string()),
                    ("dedupe_id", transfer.id.clone()),
                ],
            )
            .await?;
        if result["id"] != transfer.pot_id.as_str() {
            return Err(BankFailure::Uncertain);
        }
        Ok(())
    }

    async fn transactions(
        &self,
        account_id: &str,
        since: DateTime<Utc>,
    ) -> std::result::Result<Vec<BankTransaction>, BankFailure> {
        self.list(account_id, since, false)
            .await?
            .iter()
            .map(|tx| {
                let metadata = &tx["metadata"];
                Ok(BankTransaction {
                    id: tx["id"].as_str().unwrap_or_default().into(),
                    created: tx["created"].as_str().unwrap_or_default().into(),
                    amount: tx["amount"].as_i64().ok_or(BankFailure::Uncertain)?,
                    currency: tx["currency"].as_str().unwrap_or_default().into(),
                    pot_id: metadata["pot_id"].as_str().unwrap_or_default().into(),
                    marker: metadata["recon_transfer"]
                        .as_str()
                        .or_else(|| metadata["recon_operation"].as_str())
                        .unwrap_or_default()
                        .into(),
                    declined: tx["decline_reason"].as_str().is_some_and(|r| !r.is_empty()),
                })
            })
            .collect()
    }

    async fn annotate(
        &self,
        transfer: &Transfer,
        transaction_id: &str,
    ) -> std::result::Result<(), BankFailure> {
        if !crate::settings::valid_id(transaction_id, "tx_") {
            return Err(BankFailure::Rejected);
        }
        let response = self
            .request(
                Method::PATCH,
                &format!("/transactions/{transaction_id}"),
                &[
                    ("metadata[notes]", transfer.note.clone()),
                    ("metadata[recon_transfer]", transfer.id.clone()),
                ],
            )
            .await?;
        if response["transaction"]["id"] != transaction_id {
            return Err(BankFailure::Uncertain);
        }
        Ok(())
    }

    fn poll_delay(&self) -> Duration {
        self.poll_delay
    }
}
