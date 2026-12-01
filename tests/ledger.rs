use recon::{
    Error,
    storage::Store,
    transactions::{BulkEdit, Edit, Filters, Status},
};

const HEADER: &str = "Transaction Date,Posting Date,Billing Amount,Merchant,Merchant City,Merchant State,Merchant Postcode,Reference Number,Debit or Credit,SICMCC Code,Status,Transaction Currency,Additional Card Holder,Card Used\n";

fn csv(rows: &[&str]) -> Vec<u8> {
    let mut text = HEADER.to_owned();
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    text.into_bytes()
}

fn row(reference: &str, merchant: &str, amount: &str, kind: &str) -> String {
    let (direction, code) = match kind {
        "credit" => ("CRDT", "PR"),
        "fee" => ("DBIT", "FE"),
        "payment" => ("CRDT", "PY"),
        _ => ("DBIT", "PR"),
    };
    format!(
        "2026-10-01,2026-10-02,{amount},{merchant},CITY,GBR,PC,{reference},{direction},{code},BILLED,GBP,false,1234"
    )
}

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    (dir, store)
}

fn edit(store: &mut Store, id: i64, account: &str, category: &str) -> Result<(), Error> {
    let t = store.transaction(id)?;
    store
        .edit_transaction(Edit {
            id,
            version: t.version,
            account: account.into(),
            category: category.into(),
            description: t.description,
            handling: t.handling,
            remember_default: false,
            remember_account: false,
        })
        .map(|_| ())
}

#[test]
fn importing_adds_only_new_references_and_reimporting_changes_nothing() {
    let (_dir, mut store) = store();
    let first = csv(&[
        &row("0001", "SHOP", "12.34", "purchase"),
        &row("0002", "SHOP", "5.00", "credit"),
        &row("0003", "BANK", "1.50", "fee"),
        &row("0004", "PAYMENT", "100.00", "payment"),
        "2026-10-01,,9.99,SHOP,CITY,GBR,PC,,DBIT,PR,PENDING,GBP,false,1234",
        "2026-10-01,2026-10-02,7.00,NO REF,CITY,GBR,PC,,DBIT,PR,BILLED,GBP,false,1234",
    ]);
    let result = store.import_csv(&first, false).unwrap();
    assert_eq!((result.added, result.known, result.skipped), (3, 0, 2));
    assert_eq!(result.unreadable.len(), 1);
    assert_eq!(result.unreadable[0].0, 7);

    // A credit is decided once and stays decided, however often it is imported.
    edit(&mut store, 2, "personal", "Refunds").unwrap();
    let again = store.import_csv(&first, false).unwrap();
    assert_eq!((again.added, again.known), (0, 3));
    assert_eq!(store.transaction(2).unwrap().category, "Refunds");
    assert_eq!(store.transactions().unwrap().len(), 3);

    // Overlapping exports add only the new rows; differing known rows are reported.
    let overlap = store
        .import_csv(
            &csv(&[
                &row("0001", "SHOP", "99.99", "purchase"),
                &row("0005", "\"SHOP, LTD\"", "3.00", "purchase"),
            ]),
            false,
        )
        .unwrap();
    assert_eq!((overlap.added, overlap.known), (1, 1));
    assert_eq!(overlap.conflicts.len(), 1);
    assert_eq!(store.transaction(1).unwrap().amount_pence, 1234);
    assert_eq!(store.transaction(4).unwrap().merchant, "SHOP, LTD");
}

#[test]
fn kinds_and_signs_follow_the_export() {
    let (_dir, mut store) = store();
    store
        .import_csv(
            &csv(&[
                &row("0001", "SHOP", "12.34", "purchase"),
                &row("0002", "SHOP", "5.00", "credit"),
                &row("0003", "BANK", "1.50", "fee"),
            ]),
            false,
        )
        .unwrap();
    let kinds: Vec<_> = (1..=3)
        .map(|id| {
            let t = store.transaction(id).unwrap();
            (t.kind, t.amount_pence)
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("purchase".into(), 1234),
            ("credit".into(), -500),
            ("fee".into(), 150)
        ]
    );
}

#[test]
fn ready_needs_account_and_category_and_totals_net_credits() {
    let (_dir, mut store) = store();
    store
        .import_csv(
            &csv(&[
                &row("0001", "SHOP", "12.34", "purchase"),
                &row("0002", "SHOP", "5.00", "credit"),
                &row("0003", "CAFE", "3.00", "purchase"),
            ]),
            false,
        )
        .unwrap();
    assert_eq!(store.transaction(1).unwrap().status(), Status::NeedsReview);
    edit(&mut store, 1, "personal", "").unwrap();
    assert_eq!(store.transaction(1).unwrap().status(), Status::NeedsReview);
    edit(&mut store, 1, "personal", "Shopping").unwrap();
    edit(&mut store, 2, "personal", "Shopping").unwrap();
    edit(&mut store, 3, "joint", "Dining").unwrap();
    assert_eq!(store.transaction(1).unwrap().status(), Status::Ready);
    let totals = store.ready_totals().unwrap();
    assert_eq!((totals.personal.count, totals.personal.pence), (2, 734));
    assert_eq!((totals.joint.count, totals.joint.pence), (1, 300));
    let page = store
        .review_page(&Filters {
            status: "ready".into(),
            ..Filters::default()
        })
        .unwrap();
    assert_eq!(page.total, 3);
    assert_eq!(page.ready, totals);
}

#[test]
fn stale_edits_are_rejected_and_handling_removes_items_from_ready() {
    let (_dir, mut store) = store();
    store
        .import_csv(&csv(&[&row("0001", "SHOP", "12.34", "purchase")]), false)
        .unwrap();
    let t = store.transaction(1).unwrap();
    edit(&mut store, 1, "personal", "Shopping").unwrap();
    let stale = store.edit_transaction(Edit {
        id: 1,
        version: t.version,
        account: "joint".into(),
        category: "Shopping".into(),
        description: String::new(),
        handling: "open".into(),
        remember_default: false,
        remember_account: false,
    });
    assert!(matches!(stale, Err(Error::Stale)));
    store
        .bulk_edit(BulkEdit {
            ids: vec![1],
            account: None,
            category: None,
            handling: Some("external".into()),
        })
        .unwrap();
    assert_eq!(store.transaction(1).unwrap().status(), Status::Done);
    assert_eq!(store.ready_totals().unwrap().personal.count, 0);
}

#[test]
fn defaults_and_rules_fill_new_and_open_transactions_without_overwriting_choices() {
    let (_dir, mut store) = store();
    store
        .save_merchant_default("SHOP", "Shopping", "Things")
        .unwrap();
    store.save_rule("SHOP", "", "personal").unwrap();
    store.save_rule("SHOP", "9999", "joint").unwrap();
    store
        .import_csv(
            &csv(&[
                &row("0001", "SHOP", "12.34", "purchase"),
                &row("0002", "CAFE", "3.00", "purchase"),
                &row("0003", "Cafe  Two", "4.00", "purchase"),
            ]),
            false,
        )
        .unwrap();
    let shop = store.transaction(1).unwrap();
    assert_eq!(
        (
            shop.account.as_str(),
            shop.category.as_str(),
            shop.description.as_str()
        ),
        ("personal", "Shopping", "Things")
    );
    assert_eq!(shop.status(), Status::Ready);

    // Saving a default later fills blanks on open transactions only.
    edit(&mut store, 2, "joint", "Treats").unwrap();
    store
        .save_merchant_default("cafe", "Dining", "Coffee")
        .unwrap();
    store.save_alias("CAFE TWO", "cafe").unwrap();
    assert_eq!(store.transaction(2).unwrap().category, "Treats");
    assert_eq!(store.transaction(2).unwrap().description, "Coffee");
    assert_eq!(store.transaction(3).unwrap().category, "Dining");

    // Card-specific rules win over merchant-wide rules.
    let card = row("0004", "SHOP", "1.00", "purchase").replace(",1234", ",9999");
    store.import_csv(&csv(&[&card]), false).unwrap();
    assert_eq!(store.transaction(4).unwrap().account, "joint");
}

#[test]
fn remembering_from_a_transaction_saves_the_default_and_rule() {
    let (_dir, mut store) = store();
    store
        .import_csv(
            &csv(&[
                &row("0001", "SHOP", "12.34", "purchase"),
                &row("0002", "SHOP", "2.00", "purchase"),
            ]),
            false,
        )
        .unwrap();
    let t = store.transaction(1).unwrap();
    store
        .edit_transaction(Edit {
            id: 1,
            version: t.version,
            account: "joint".into(),
            category: "Household".into(),
            description: "Supplies".into(),
            handling: "open".into(),
            remember_default: true,
            remember_account: true,
        })
        .unwrap();
    let other = store.transaction(2).unwrap();
    assert_eq!(
        (other.account.as_str(), other.category.as_str()),
        ("joint", "Household")
    );
    assert_eq!(store.rules().unwrap().len(), 1);
    assert_eq!(
        store.merchant_default("shop").unwrap().unwrap().description,
        "Supplies"
    );
}

#[test]
fn importing_old_history_as_done_marks_only_new_transactions() {
    let (_dir, mut store) = store();
    store
        .import_csv(&csv(&[&row("0001", "SHOP", "12.34", "purchase")]), false)
        .unwrap();
    let result = store
        .import_csv(
            &csv(&[
                &row("0001", "SHOP", "12.34", "purchase"),
                &row("0002", "SHOP", "1.00", "purchase"),
                &row("0003", "SHOP", "2.00", "credit"),
            ]),
            true,
        )
        .unwrap();
    assert_eq!((result.added, result.known, result.done), (2, 1, 2));
    assert_eq!(store.transaction(1).unwrap().status(), Status::NeedsReview);
    assert_eq!(store.transaction(2).unwrap().status(), Status::Done);
    assert_eq!(store.transaction(3).unwrap().status(), Status::Done);
    assert_eq!(store.plan().unwrap().needs_review, 1);
}

#[test]
fn catalogue_adds_new_merchants_and_rejects_conflicting_rows() {
    let (_dir, mut store) = store();
    store
        .save_merchant_default("Synthetic Cafe", "Dining", "Mine")
        .unwrap();
    let result = store
        .import_catalogue(include_bytes!("fixtures/merchants.csv"))
        .unwrap();
    assert!(result.added + result.existing > 0);
    let conflict = store.import_catalogue(b"Merchant,Category,Description\nA,One,x\na,Two,y\n");
    assert!(conflict.is_err());
    assert!(store.merchant_default("A").unwrap().is_none());
}

#[test]
fn editing_a_merchant_updates_details_and_a_rename_keeps_the_old_name_matching() {
    let (_dir, mut store) = store();
    store
        .save_merchant_default("SHOP", "Shopping", "Things")
        .unwrap();
    store.save_merchant_default("CAFE", "Dining", "").unwrap();
    store.save_alias("SHOP LTD", "SHOP").unwrap();
    store.save_rule("SHOP", "", "joint").unwrap();
    store.save_rule("SHOP", "1234", "personal").unwrap();

    // Same name, new details: blanks on open transactions are filled.
    store
        .import_csv(&csv(&[&row("0001", "Shop", "1.00", "purchase")]), false)
        .unwrap();
    edit(&mut store, 1, "", "").unwrap();
    store
        .update_merchant("shop", "Shop", "Groceries", "Food")
        .unwrap();
    let shop = store.merchant_default("shop").unwrap().unwrap();
    assert_eq!(
        (
            shop.name.as_str(),
            shop.category.as_str(),
            shop.description.as_str()
        ),
        ("Shop", "Groceries", "Food")
    );
    assert_eq!(store.transaction(1).unwrap().category, "Groceries");

    // Renaming keeps the old spelling as an alias and moves aliases and rules.
    store
        .update_merchant("shop", "Corner Shop", "Groceries", "Food")
        .unwrap();
    assert!(store.merchant_default("Corner Shop").unwrap().is_some());
    let renamed = store.merchant_default("SHOP").unwrap().unwrap();
    assert_eq!(renamed.key, "corner shop");
    let mut aliases: Vec<_> = renamed.aliases.iter().map(|a| a.name.clone()).collect();
    aliases.sort();
    assert_eq!(aliases, vec!["SHOP LTD", "Shop"]);
    let rules = store.rules().unwrap();
    assert_eq!(rules.len(), 2);
    assert!(rules.iter().all(|r| r.merchant == "Corner Shop"));
    store
        .import_csv(&csv(&[&row("0002", "SHOP", "2.00", "purchase")]), false)
        .unwrap();
    let new = store.transaction(2).unwrap();
    assert_eq!(
        (new.account.as_str(), new.category.as_str()),
        ("personal", "Groceries")
    );

    // An alias of this merchant can become its main name; other names can't be taken.
    store
        .update_merchant("corner shop", "Shop Ltd", "Groceries", "Food")
        .unwrap();
    assert_eq!(
        store.merchant_default("shop ltd").unwrap().unwrap().key,
        "shop ltd"
    );
    assert!(store.update_merchant("shop ltd", "Cafe", "", "").is_err());
    assert!(store.update_merchant("missing", "X", "", "").is_err());
    assert!(store.update_merchant("shop ltd", "  ", "", "").is_err());
    assert_eq!(store.merchant_defaults().unwrap().len(), 2);
}

#[test]
fn rule_choices_and_inline_rule_edits() {
    let (_dir, mut store) = store();
    store.save_merchant_default("Shop", "Shopping", "").unwrap();
    store.save_alias("Shop Ltd", "shop").unwrap();
    store
        .import_csv(
            &csv(&[
                &row("0001", "SHOP", "1.00", "purchase"),
                &row("0002", "Shop Ltd", "1.00", "purchase"),
                &row("0003", "CAFE", "1.00", "purchase").replace(",1234", ",9999"),
            ]),
            false,
        )
        .unwrap();
    let choices = store.rule_choices().unwrap();
    assert_eq!(choices.merchants, vec!["CAFE", "Shop"]);
    assert_eq!(choices.cards, vec!["1234", "9999"]);

    store.save_rule("Shop", "", "personal").unwrap();
    store.save_rule("CAFE", "9999", "joint").unwrap();
    // Change card and account; open transactions with blank accounts are filled.
    store
        .update_rule("shop", "", "Shop", "1234", "joint")
        .unwrap();
    let rules = store.rules().unwrap();
    assert!(
        rules
            .iter()
            .any(|r| r.key == "shop" && r.card == "1234" && r.account == "joint")
    );
    assert!(!rules.iter().any(|r| r.key == "shop" && r.card.is_empty()));
    // Moving onto an existing rule is refused, and nothing changes.
    assert!(
        store
            .update_rule("shop", "1234", "CAFE", "9999", "personal")
            .is_err()
    );
    assert_eq!(store.rules().unwrap().len(), 2);
    assert!(
        store
            .update_rule("missing", "", "CAFE", "", "joint")
            .is_err()
    );
    assert!(
        store
            .update_rule("shop", "1234", "Shop", "1234", "")
            .is_err()
    );
    // Renaming the merchant on a rule.
    store
        .update_rule("shop", "1234", "CAFE", "1234", "personal")
        .unwrap();
    assert!(store.rules().unwrap().iter().all(|r| r.key == "cafe"));
}
