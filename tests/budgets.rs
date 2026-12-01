use std::collections::BTreeMap;

use chrono::NaiveDate;
use recon::{
    Error,
    budgets::{Budget, Period, money, parse_amount},
    storage::Store,
    transactions::Edit,
};
use rusqlite::{Connection, params};

fn date(value: &str) -> NaiveDate {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()
}
fn edit(store: &mut Store, id: i64, account: &str, category: &str, handling: &str) {
    let t = store.transaction(id).unwrap();
    store
        .edit_transaction(Edit {
            id,
            version: t.version,
            account: account.into(),
            category: category.into(),
            description: t.description,
            handling: handling.into(),
            remember_default: false,
            remember_account: false,
        })
        .unwrap();
}
fn budget(account: &str, day: u32, limits: &[(&str, i64)]) -> Budget {
    Budget {
        allocation: account.into(),
        version: 0,
        start_day: day,
        limits: limits.iter().map(|(c, v)| (c.to_string(), *v)).collect(),
    }
}

#[test]
fn payday_boundaries_are_contiguous_across_short_months_leap_years_and_year_end() {
    for (on, day, start, end) in [
        ("2026-11-16", 25, "2026-10-25", "2026-11-25"),
        ("2026-11-25", 25, "2026-11-25", "2026-12-25"),
        ("2026-02-27", 31, "2026-01-31", "2026-02-28"),
        ("2026-02-28", 31, "2026-02-28", "2026-03-31"),
        ("2024-02-29", 31, "2024-02-29", "2024-03-31"),
        ("2026-04-30", 31, "2026-04-30", "2026-05-31"),
        ("2026-01-01", 25, "2025-12-25", "2026-01-25"),
        ("2026-12-31", 1, "2026-12-01", "2027-01-01"),
    ] {
        let period = Period::containing(date(on), day).unwrap();
        assert_eq!(
            period,
            Period {
                start: date(start),
                end: date(end)
            }
        );
        assert_eq!(
            Period::containing(period.previous(), day).unwrap().end,
            period.start
        );
        assert_eq!(
            Period::containing(period.end, day).unwrap().start,
            period.end
        );
    }
    for day in [0, 32, u32::MAX] {
        assert!(Period::containing(date("2026-01-01"), day).is_err());
    }
    assert!(Period::containing(NaiveDate::MAX, 31).is_err());
}

#[test]
fn amounts_are_exact_pennies_and_reject_negative_fractional_and_overflow_values() {
    for (input, expected) in [
        ("0", 0),
        (" 12.3 ", 1230),
        ("12.34", 1234),
        ("001.01", 101),
        ("92233720368547758.07", i64::MAX),
    ] {
        assert_eq!(parse_amount(input).unwrap(), expected);
    }
    for input in [
        "",
        "-1",
        "+1",
        "NaN",
        "1e3",
        "1,000",
        "0.001",
        "1.2.3",
        "92233720368547758.08",
    ] {
        assert!(parse_amount(input).is_err(), "{input}");
    }
    assert_eq!(money(-1), "-0.01");
}

#[test]
fn plans_are_independent_versioned_atomic_and_survive_restart_and_backup() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let input = budget("personal", 25, &[("Groceries", 20000), ("Shopping", 0)]);
    store.save_budget(input.clone()).unwrap();
    store
        .save_budget(budget("joint", 31, &[(" groceries ", 40000)]))
        .unwrap();
    let saved = store.budget("personal").unwrap();
    assert_eq!(store.budget("joint").unwrap().limits["Groceries"], 40000);
    assert_eq!(store.categories().unwrap(), vec!["Groceries", "Shopping"]);
    assert!(matches!(store.save_budget(input), Err(Error::Stale)));
    store.save_budget(saved.clone()).unwrap();
    assert_eq!(store.budget("personal").unwrap().version, 1);
    let db = Connection::open(dir.path().join("recon.sqlite3")).unwrap();
    db.execute_batch("CREATE TRIGGER fail_budget BEFORE INSERT ON budget_amounts BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
    let mut next = saved.clone();
    next.limits = BTreeMap::from([("New category".into(), 100)]);
    assert!(store.save_budget(next.clone()).is_err());
    assert_eq!(store.budget("personal").unwrap(), saved);
    assert!(!store.categories().unwrap().contains(&"New category".into()));
    db.execute_batch("DROP TRIGGER fail_budget;").unwrap();
    store.save_budget(next).unwrap();
    assert!(
        !store
            .budget("personal")
            .unwrap()
            .limits
            .contains_key("Shopping")
    );
    assert_eq!(store.budget("joint").unwrap().start_day, 31);
    let saved = store.budget("personal").unwrap();
    let backup = store.backup().unwrap();
    drop(store);
    assert_eq!(
        Store::open(dir.path()).unwrap().budget("personal").unwrap(),
        saved
    );
    let restored = tempfile::tempdir().unwrap();
    std::fs::copy(backup, restored.path().join("recon.sqlite3")).unwrap();
    assert_eq!(
        Store::open(restored.path())
            .unwrap()
            .budget("personal")
            .unwrap(),
        saved
    );
}

#[test]
fn invalid_plans_cannot_partially_save_or_create_categories() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    for invalid in [
        budget("other", 25, &[]),
        budget("personal", 0, &[]),
        budget("personal", 32, &[]),
        budget("personal", 25, &[("Shopping", -1)]),
        budget("personal", 25, &[(" ", 1)]),
        budget("personal", 25, &[("Shopping", 1), (" shopping ", 2)]),
        budget("personal", 25, &[("One", i64::MAX), ("Two", 1)]),
    ] {
        assert!(store.save_budget(invalid).is_err());
    }
    assert_eq!(store.budget("personal").unwrap().version, 0);
    assert!(store.categories().unwrap().is_empty());
    store.save_budget(budget("personal", 1, &[])).unwrap();
    assert_eq!(store.budget("personal").unwrap().version, 1);
}

#[test]
fn spending_counts_every_status_by_transaction_date_and_credits_reduce_categories() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    store
        .save_merchant_default("SYNTHETIC SHOP", "Shopping", "Purchase")
        .unwrap();
    store.save_rule("SYNTHETIC SHOP", "", "personal").unwrap();
    store
        .import_csv(include_bytes!("fixtures/virgin-first.csv"), false)
        .unwrap();
    edit(&mut store, 2, "joint", "Groceries", "open");
    edit(&mut store, 1, "personal", "Shopping", "external");
    let db = Connection::open(dir.path().join("recon.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO categories(name,normalized) VALUES('Dining','dining')",
        [],
    )
    .unwrap();
    for (reference, when, amount, account, category, handling) in [
        (
            "x3",
            "2026-09-25",
            100,
            Some("personal"),
            Some("Shopping"),
            "ignored",
        ), // inclusive start
        ("x4", "2026-10-24", 200, Some("personal"), None, "open"), // uncategorised
        (
            "x5",
            "2026-10-25",
            800,
            Some("personal"),
            Some("Shopping"),
            "open",
        ), // exclusive end
        (
            "x6",
            "2026-09-24",
            900,
            Some("personal"),
            Some("Shopping"),
            "open",
        ), // prior period
        ("x7", "2026-10-01", 300, None, None, "open"),             // unallocated
        (
            "x8",
            "2026-10-02",
            400,
            Some("personal"),
            Some("Dining"),
            "open",
        ),
        (
            "x9",
            "2026-10-03",
            -50,
            Some("personal"),
            Some("Shopping"),
            "open",
        ), // refund
    ] {
        db.execute(
            "INSERT INTO transactions(reference,kind,transaction_date,posting_date,amount_pence,original_currency,merchant,card,account,category,handling)
             VALUES(?1,CASE WHEN ?3<0 THEN 'credit' ELSE 'purchase' END,?2,'2026-10-25',?3,'GBP','Other','0000',?4,?5,?6)",
            params![reference, when, amount, account, category, handling],
        )
        .unwrap();
    }
    store
        .save_budget(budget(
            "personal",
            25,
            &[("Shopping", 1000), ("Unused", 10000)],
        ))
        .unwrap();
    store
        .save_budget(budget("joint", 1, &[("Groceries", 2000)]))
        .unwrap();
    let personal = store.spending("personal", date("2026-10-10")).unwrap();
    assert_eq!(
        (
            personal.planned,
            personal.spent,
            personal.over,
            personal.unbudgeted,
            personal.unallocated_pence
        ),
        (11000, 1884, 284, 600, 300)
    );
    assert_eq!(personal.unallocated[0].reference, "x7");
    let shopping = personal
        .categories
        .iter()
        .find(|r| r.category == "Shopping")
        .unwrap();
    assert_eq!(shopping.purchases.len(), 3);
    assert_eq!(shopping.balance(), "-2.84");
    assert_eq!(shopping.status(), "Over budget");
    assert!(
        personal
            .categories
            .iter()
            .any(|r| r.category == "Unused" && r.spent == 0)
    );
    assert!(
        personal
            .categories
            .iter()
            .any(|r| r.category.is_empty() && r.spent == 200 && r.limit.is_none())
    );
    assert_eq!(
        store.spending("joint", date("2026-10-10")).unwrap().spent,
        1234
    );
    // A zero allowance is an overspent budget, not an absent budget.
    let mut next = store.budget("personal").unwrap();
    next.limits.insert("Dining".into(), 0);
    store.save_budget(next).unwrap();
    let next = store.spending("personal", date("2026-10-10")).unwrap();
    assert_eq!((next.over, next.unbudgeted), (684, 200));
}
