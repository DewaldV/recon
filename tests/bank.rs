//! Monzo history for budgets: what counts, categories, re-syncs and isolation from runs.
use chrono::{DateTime, Duration, NaiveDate, Utc};
use recon::{
    Error,
    bank::{BankEdit, BankRow, Download, Entry, Pot, SyncPlan, View},
    budgets::Budget,
    settings::Settings,
    storage::Store,
};
use serde_json::{Value, json};

fn time(value: &str) -> DateTime<Utc> {
    value.parse().unwrap()
}

fn tx(id: &str, amount: i64, extra: Value) -> Value {
    let mut value = json!({
        "id": format!("tx_{id}"), "created": "2026-10-05T12:00:00Z", "amount": amount,
        "currency": "GBP", "description": format!("DETAIL {id}"), "metadata": {},
        "settled": "2026-10-06T12:00:00Z", "merchant": null, "category": "general",
    });
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    value
}
fn card(id: &str, amount: i64, merchant: &str, category: &str) -> Value {
    tx(
        id,
        amount,
        json!({"scheme":"mastercard","category":category,
        "merchant":{"id":format!("merch_{merchant}"),"group_id":format!("grp_{merchant}"),"name":merchant}}),
    )
}
fn payment(id: &str, amount: i64, name: &str) -> Value {
    tx(
        id,
        amount,
        json!({"scheme":"payport_faster_payments","category":"bills",
        // Monzo gives each bank transfer its own anonymous user.
        "counterparty":{"name":name,"user_id":format!("anonuser_{id}")}}),
    )
}

fn open(dir: &std::path::Path) -> Store {
    let mut store = Store::open(dir).unwrap();
    store
        .save_budget(Budget {
            allocation: "joint".into(),
            version: 0,
            start_day: 1,
            limits: ["groceries", "holiday", "bills", "shopping"]
                .map(|c| (c.to_owned(), 10000))
                .into(),
        })
        .unwrap();
    store
}
fn sync(store: &mut Store, account: &str, rows: &[Value]) -> usize {
    let entries = rows
        .iter()
        .filter_map(|v| Entry::parse(v).unwrap())
        .collect();
    let plan = SyncPlan {
        account: account.into(),
        monzo_account: "acc_1".into(),
        since: time("2026-10-01T00:00:00Z"),
    };
    let pots = [("pot_amex", "Joint Amex"), ("pot_run", "Virgin")]
        .map(|(id, name)| Pot::parse(&json!({"id":id,"name":name})).unwrap())
        .into();
    let download = Download {
        plan,
        entries,
        pots,
    };
    store
        .save_sync(&[download], time("2026-10-20T09:00:00Z"))
        .unwrap()
}
fn rows(store: &Store) -> Vec<BankRow> {
    View::ALL
        .iter()
        .flat_map(|v| store.bank_page(*v, "", 1).unwrap().rows)
        .collect()
}
fn named(store: &Store, detail: &str) -> BankRow {
    rows(store)
        .into_iter()
        .find(|r| r.detail == format!("DETAIL {detail}"))
        .unwrap_or_else(|| panic!("{detail} not stored"))
}
fn edit(store: &mut Store, detail: &str, counted: bool, category: &str, remember: bool) -> usize {
    let row = named(store, detail);
    store
        .edit_bank_transaction(BankEdit {
            id: row.id,
            version: row.version,
            counted,
            category: category.into(),
            remember,
        })
        .unwrap()
}
fn spent(store: &Store, account: &str) -> i64 {
    let day = NaiveDate::from_ymd_opt(2026, 10, 10).unwrap();
    store.spending(account, day).unwrap().spent
}

#[test]
fn spending_counts_but_pots_income_and_declines_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    store
        .save_merchant_default("Corner Shop", "shopping", "")
        .unwrap();
    let added = sync(
        &mut store,
        "joint",
        &[
            card("shop", -1000, "Grocer", "groceries"),
            card("trip", -2000, "Hotel", "holidays"),
            card("default", -300, "Corner Shop", "groceries"),
            card("refund", 400, "Grocer", "groceries"),
            card("general", -50, "Mystery", "general"),
            payment("bill", -500, "Energy Co"),
            payment("repayment", -60000, "Virgin Money"),
            payment("salary", 90000, "Employer"),
            tx(
                "pot",
                -7000,
                json!({"scheme":"uk_retail_pot","metadata":{"pot_id":"pot_1"}}),
            ),
            tx("declined", -10, json!({"decline_reason":"CARD_BLOCKED"})),
            tx("zero", 0, json!({})),
        ],
    );
    assert_eq!(added, 9);
    for (name, counted, category) in [
        ("shop", true, "groceries"),
        ("trip", true, "holiday"),
        ("default", true, "shopping"),
        ("refund", true, "groceries"),
        // Monzo's category isn't an existing one, so it isn't invented.
        ("general", true, ""),
        ("bill", true, "bills"),
        // Card purchases are already counted, whatever Monzo calls the repayment.
        ("repayment", false, ""),
        ("salary", false, ""),
        ("pot", false, ""),
    ] {
        let row = named(&store, name);
        assert_eq!(
            (row.counted, row.category.as_str()),
            (counted, category),
            "{name}"
        );
    }
    assert_eq!(spent(&store, "joint"), 1000 + 2000 + 300 - 400 + 50 + 500);
    assert_eq!(spent(&store, "personal"), 0);
    // Runs and review never see Monzo rows.
    assert!(store.transactions().unwrap().is_empty());
    assert_eq!(store.categories().unwrap().len(), 4);
}

#[test]
fn a_remembered_payee_applies_to_other_payments_and_later_syncs_but_not_individual_edits() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let repayment = |id: &str| payment(id, -5000, "Card Company");
    let first = [
        repayment("one"),
        repayment("two"),
        repayment("three"),
        payment("in", 100, "Card Company"),
        payment("joint", -80000, "Joint Account"),
    ];
    sync(&mut store, "personal", &first);
    edit(&mut store, "two", true, "shopping", false);
    assert_eq!(edit(&mut store, "one", false, "", true), 1);
    assert!(!named(&store, "three").counted);
    assert_eq!(named(&store, "two").category, "shopping");
    edit(&mut store, "joint", true, "bills", true);
    sync(
        &mut store,
        "personal",
        &[
            first.as_slice(),
            &[
                repayment("four"),
                payment("joint2", -80000, "Joint Account"),
            ],
        ]
        .concat(),
    );
    assert!(!named(&store, "four").counted);
    assert_eq!(named(&store, "joint2").category, "bills");
    assert_eq!(named(&store, "two").category, "shopping");
    assert_eq!(spent(&store, "personal"), 5000 + 80000 * 2);
    // The choice belongs to one account.
    sync(&mut store, "joint", &[repayment("elsewhere")]);
    assert!(named(&store, "elsewhere").counted);

    let row = named(&store, "elsewhere");
    let bad = |version, remember| BankEdit {
        id: row.id,
        version,
        counted: true,
        category: String::new(),
        remember,
    };
    assert!(matches!(
        store.edit_bank_transaction(bad(row.version + 1, false)),
        Err(Error::Stale)
    ));
    assert!(matches!(
        store.edit_bank_transaction(bad(row.version, true)),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_later_sync_settles_pending_payments_and_drops_vanished_ones() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let pending = |id, amount| {
        let mut v = card(id, amount, "Grocer", "groceries");
        v["settled"] = json!("");
        v
    };
    sync(
        &mut store,
        "joint",
        &[
            pending("a", -100),
            pending("b", -200),
            card("c", -300, "Grocer", "groceries"),
        ],
    );
    assert!(named(&store, "a").pending);
    edit(&mut store, "a", true, "shopping", false);
    let added = sync(
        &mut store,
        "joint",
        &[card("a", -150, "Grocer", "groceries")],
    );
    assert_eq!(added, 0);
    let a = named(&store, "a");
    assert_eq!(
        (a.pending, a.amount_pence, a.category.as_str()),
        (false, 150, "shopping")
    );
    // b was never settled and is gone; c is settled history and stays.
    assert_eq!(rows(&store).len(), 2);
    assert_eq!(spent(&store, "joint"), 450);
}

#[test]
fn the_first_sync_matches_card_history_and_later_ones_overlap() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    let now = time("2026-12-27T12:00:00Z");
    assert!(store.sync_plan(now).is_err());
    store
        .save_settings(Settings {
            joint_account: "acc_1".into(),
            joint_pot: "pot_1".into(),
            ..Settings::default()
        })
        .unwrap();
    store
        .import_csv(include_bytes!("fixtures/virgin-first.csv"), false)
        .unwrap();
    let earliest = store
        .transactions()
        .unwrap()
        .iter()
        .map(|t| t.date.clone())
        .min()
        .unwrap();
    let plan = store.sync_plan(now).unwrap();
    assert_eq!(plan.len(), 1);
    assert_eq!(
        plan[0]
            .since
            .with_timezone(&chrono::Local)
            .date_naive()
            .to_string(),
        earliest
    );
    assert!(plan[0].needs_fresh_login(plan[0].since + Duration::days(86)));
    assert!(!plan[0].needs_fresh_login(plan[0].since + Duration::days(84)));

    sync(&mut store, "joint", &[]);
    let plan = store.sync_plan(now).unwrap();
    assert_eq!(plan[0].since, time("2026-09-20T09:00:00Z"));
    let coverage = store.coverage().unwrap();
    assert_eq!(coverage[0].from.to_string(), "2026-10-01");
}

#[test]
fn unexpected_transactions_are_refused() {
    for bad in [
        tx("x", -1, json!({"currency":"EUR"})),
        tx("x", -1, json!({"created":"yesterday"})),
        tx("x", -1, json!({"amount":"1"})),
        tx("x", -1, json!({"id":"../x"})),
    ] {
        assert!(Entry::parse(&bad).is_err());
    }
}

fn pot(id: &str, amount: i64, pot: &str, category: &str, notes: &str) -> Value {
    tx(
        id,
        amount,
        json!({"scheme":"uk_retail_pot","category":category,"notes":notes,"metadata":{"pot_id":pot}}),
    )
}

#[test]
fn card_pots_count_deposits_and_leave_out_the_repayments_they_fund() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    store
        .save_settings(Settings {
            joint_account: "acc_1".into(),
            joint_pot: "pot_run".into(),
            ..Settings::default()
        })
        .unwrap();
    let history = [
        // Listed before the withdrawal that identifies it.
        payment("repay", -3500, "Partner"),
        payment("gift", -900, "Partner"),
        pot("food", -3000, "pot_amex", "groceries", "Big shop"),
        pot("untagged", -500, "pot_amex", "savings", ""),
        pot("release", 3500, "pot_amex", "savings", ""),
        card("same", -3500, "Grocer", "groceries"),
        pot("run", -7000, "pot_run", "groceries", ""),
    ];
    sync(&mut store, "joint", &history);
    assert_eq!(spent(&store, "joint"), 3500 + 900 + 3500);
    // Runs' own pots aren't offered, and can't be marked.
    let choices = store.pot_choices().unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(
        (choices[0].name.as_str(), choices[0].card),
        ("Joint Amex", false)
    );
    assert!(matches!(
        store.save_card_pots(&[("pot_run".into(), true)]),
        Err(Error::Stale)
    ));

    let check = |store: &Store| {
        for (name, counted, category) in [
            ("repay", false, ""),
            ("gift", true, "bills"),
            ("food", true, "groceries"),
            ("untagged", true, ""),
            ("release", false, ""),
            // A purchase isn't a repayment, even for the same amount.
            ("same", true, "groceries"),
            ("run", false, ""),
        ] {
            let row = named(store, name);
            assert_eq!(
                (row.counted, row.category.as_str()),
                (counted, category),
                "{name}"
            );
        }
        assert_eq!(spent(store, "joint"), 900 + 3000 + 500 + 3500);
    };
    store.save_card_pots(&[("pot_amex".into(), true)]).unwrap();
    check(&store);
    sync(&mut store, "joint", &history);
    check(&store);
    let food = named(&store, "food");
    assert_eq!(
        (food.name.as_str(), food.note()),
        ("Joint Amex", "Big shop")
    );

    // Individual edits survive, and unticking restores the rest.
    edit(&mut store, "untagged", true, "shopping", false);
    store.save_card_pots(&[("pot_amex".into(), false)]).unwrap();
    assert_eq!(named(&store, "untagged").category, "shopping");
    assert!(named(&store, "repay").counted);
    assert!(!named(&store, "food").counted);
}

#[test]
fn payments_to_an_imported_cards_number_are_repayments() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path());
    store
        .import_csv(include_bytes!("fixtures/virgin-first.csv"), false)
        .unwrap();
    let last4 = store.transactions().unwrap()[0].card.clone();
    let to = |id: &str, number: String| {
        let mut value = payment(id, -5000, "My Name");
        value["description"] = json!(number);
        value
    };
    sync(
        &mut store,
        "personal",
        &[
            to("mine", format!("000000000000{last4}")),
            to("reference", format!("INV {last4}")),
            to("other", "9999999999999999".into()),
        ],
    );
    assert_eq!(spent(&store, "personal"), 10000);
}
