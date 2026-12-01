use askama::Template;
use axum::{
    extract::{Form, Path, Query, State},
    http::HeaderMap,
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use super::{AppState, field, is_htmx, pairs, render};
use crate::{
    Error, Result,
    transactions::{BulkEdit, Edit, Filters, ImportResult, ReviewPage, Transaction},
};

#[derive(Template)]
#[template(path = "review.html")]
struct Review {
    view: View,
}

#[derive(Template)]
#[template(path = "review_workspace.html")]
struct Workspace {
    view: View,
}

struct View {
    csrf: String,
    data: ReviewPage,
    filters: Filters,
    imported: Option<ImportResult>,
    saved: String,
}

impl View {
    fn link(&self, page: usize) -> String {
        self.filters.link(page)
    }
    /// The current filters, for forms that post back and re-render this view.
    fn query(&self) -> String {
        self.link(self.data.page)
            .trim_start_matches("/review?")
            .to_owned()
    }
    fn tabs(&self) -> Vec<Tab> {
        let mut tabs: Vec<Tab> = self
            .data
            .counts
            .iter()
            .map(|(status, count)| self.tab(status.key(), status.label(), *count))
            .collect();
        let all = self.data.counts.iter().map(|(_, c)| c).sum();
        tabs.push(self.tab("all", "All", all));
        tabs
    }
    fn tab(&self, key: &str, label: &'static str, count: usize) -> Tab {
        let filters = Filters {
            status: key.into(),
            ..self.filters.clone()
        };
        Tab {
            link: filters.link(1),
            label,
            count,
            current: self.filters.status() == key,
        }
    }
}

struct Tab {
    link: String,
    label: &'static str,
    count: usize,
    current: bool,
}

pub(super) async fn page(
    State(state): State<AppState>,
    Query(filters): Query<Filters>,
    headers: HeaderMap,
) -> Result<Html<String>> {
    let imported = state.import_result(&filters.import);
    let query = filters.clone();
    let data = state.work(move |s| s.review_page(&query)).await?;
    let view = View {
        csrf: state.0.csrf.clone(),
        data,
        filters,
        imported,
        saved: String::new(),
    };
    if is_htmx(&headers) {
        render(Workspace { view })
    } else {
        render(Review { view })
    }
}

#[derive(Deserialize)]
pub(super) struct QuickForm {
    csrf: String,
    version: i64,
    account: String,
    category: String,
}

/// Save account and category from the list, then re-render the list and totals.
pub(super) async fn quick(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(filters): Query<Filters>,
    headers: HeaderMap,
    Form(form): Form<QuickForm>,
) -> Result<Response> {
    state.check_csrf(&form.csrf)?;
    filters.validate()?;
    let query = filters.clone();
    let (saved, data) = state
        .work(move |s| {
            let saved = s.quick_edit(id, form.version, &form.account, &form.category)?;
            Ok((saved, s.review_page(&query)?))
        })
        .await?;
    let view = View {
        csrf: state.0.csrf.clone(),
        saved: format!("Saved {} · {}.", saved.merchant, saved.status().label()),
        data,
        filters,
        imported: None,
    };
    if is_htmx(&headers) {
        Ok(render(Workspace { view })?.into_response())
    } else {
        Ok(Redirect::to(&view.link(view.data.page)).into_response())
    }
}

pub(super) async fn bulk(
    State(state): State<AppState>,
    Query(filters): Query<Filters>,
    body: String,
) -> Result<Redirect> {
    let form = pairs(&body)?;
    state.check_csrf(field(&form, "csrf").unwrap_or_default())?;
    filters.validate()?;
    let ids = form
        .iter()
        .filter(|(k, _)| k == "ids")
        .map(|(_, v)| v.parse())
        .collect::<std::result::Result<Vec<i64>, _>>()
        .map_err(|_| Error::Invalid("Invalid selection.".into()))?;
    let choice = |name: &str| {
        field(&form, name)
            .filter(|v| *v != "keep")
            .map(str::to_owned)
    };
    let edit = BulkEdit {
        ids,
        account: choice("account"),
        category: field(&form, "category")
            .filter(|v| !v.trim().is_empty())
            .map(str::to_owned),
        handling: choice("handling"),
    };
    state.work(move |s| s.bulk_edit(edit)).await?;
    Ok(Redirect::to(&filters.link(filters.page.unwrap_or(1))))
}

#[derive(Template)]
#[template(path = "transaction.html")]
struct TransactionPage {
    csrf: String,
    t: Transaction,
    categories: Vec<String>,
    back: String,
}

pub(super) async fn transaction(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(filters): Query<Filters>,
) -> Result<Html<String>> {
    filters.validate()?;
    let (t, categories) = state
        .work(move |s| Ok((s.transaction(id)?, s.categories()?)))
        .await?;
    render(TransactionPage {
        csrf: state.0.csrf.clone(),
        t,
        categories,
        back: filters.link(filters.page.unwrap_or(1)),
    })
}

#[derive(Deserialize)]
pub(super) struct EditForm {
    csrf: String,
    version: i64,
    account: String,
    category: String,
    description: String,
    handling: String,
    back: String,
    remember_default: Option<String>,
    remember_account: Option<String>,
}

pub(super) async fn save(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Form(form): Form<EditForm>,
) -> Result<Redirect> {
    state.check_csrf(&form.csrf)?;
    let back = back_link(&form.back)?;
    state
        .work(move |s| {
            s.edit_transaction(Edit {
                id,
                version: form.version,
                account: form.account,
                category: form.category,
                description: form.description,
                handling: form.handling,
                remember_default: form.remember_default.is_some(),
                remember_account: form.remember_account.is_some(),
            })
        })
        .await?;
    Ok(Redirect::to(&back))
}

/// Only return to a validated review list, never a browser-supplied location.
fn back_link(value: &str) -> Result<String> {
    let filters: Filters = match value.strip_prefix("/review?") {
        Some(query) => serde_urlencoded::from_str(query)
            .map_err(|_| Error::Invalid("Invalid return page.".into()))?,
        None if value.is_empty() || value == "/review" => Filters::default(),
        None => return Err(Error::Invalid("Invalid return page.".into())),
    };
    filters.validate()?;
    Ok(filters.link(filters.page.unwrap_or(1)))
}
