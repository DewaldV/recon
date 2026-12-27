//! Upgrading a database from the versioned schema (migration 11) to the simplified ledger.
use recon::{storage::Store, transactions::Status};
use rusqlite::{Connection, params};

const OLD: [&str; 11] = [
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_original_currency.sql"),
    include_str!("../migrations/0003_merchant_review.sql"),
    include_str!("../migrations/0004_recon_handling.sql"),
    include_str!("../migrations/0005_single_queue.sql"),
    include_str!("../migrations/0006_runs.sql"),
    include_str!("../migrations/0007_historical_decisions.sql"),
    include_str!("../migrations/0008_recon_cutover.sql"),
    include_str!("../migrations/0009_import_repairs.sql"),
    include_str!("../migrations/0010_destination_settings.sql"),
    include_str!("../migrations/0011_budgets.sql"),
];

const CSV: &str = "Transaction Date,Posting Date,Billing Amount,Merchant,Merchant City,Merchant State,Merchant Postcode,Reference Number,Debit or Credit,SICMCC Code,Status,Transaction Currency,Additional Card Holder,Card Used
2026-10-01,2026-10-02,12.34,SHOP,CITY,GBR,PC,0001,DBIT,PR,BILLED,GBP,false,1234
2026-10-01,2026-10-02,4.00,SHOP,CITY,GBR,PC,0002,DBIT,PR,BILLED,GBP,false,1234
2026-10-01,2026-10-02,3.00,CAFE,CITY,GBR,PC,0003,DBIT,PR,BILLED,GBP,false,1234
2026-10-01,2026-10-02,2.00,CAFE,CITY,GBR,PC,0004,DBIT,PR,BILLED,GBP,false,1234
2026-10-01,2026-10-02,5.00,SHOP,CITY,GBR,PC,0005,CRDT,PR,BILLED,GBP,false,1234
2026-10-01,2026-10-02,6.00,SHOP,CITY,GBR,PC,0006,CRDT,PR,BILLED,GBP,false,1234
2026-10-01,2026-10-02,1.50,BANK,CITY,GBR,PC,0007,DBIT,FE,BILLED,GBP,false,1234
2026-09-01,2026-09-10,9.00,OLD SHOP,CITY,GBR,PC,0008,DBIT,PR,BILLED,GBP,false,1234
2026-10-01,,9.99,SHOP,CITY,GBR,PC,,DBIT,PR,PENDING,GBP,false,1234
";

fn legacy_database(dir: &std::path::Path, active_run: bool) {
    let db = Connection::open(dir.join("recon.sqlite3")).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    for sql in OLD {
        db.execute_batch(sql).unwrap();
    }
    db.pragma_update(None, "user_version", 11).unwrap();
    db.execute_batch(
        "INSERT INTO source_accounts(provider,account_key) VALUES('virgin','virgin-primary');
         INSERT INTO categories(name,normalized) VALUES('Shopping','shopping'),('Dining','dining');
         INSERT INTO merchant_definitions(merchant_key,original_name,version,category,description) VALUES('shop','SHOP',1,'Shopping','Things');
         INSERT INTO merchant_aliases(alias_key,target_key,original_name) VALUES('shop two','shop','Shop Two');
         INSERT INTO account_rules(merchant_key,merchant_name,card,version,account) VALUES('shop','SHOP','',1,'personal');
         INSERT INTO account_rules(merchant_key,merchant_name,card,version,account) VALUES('cafe','CAFE','',1,'joint');
         INSERT INTO account_rules(merchant_key,merchant_name,card,version,account) VALUES('cafe','CAFE','',2,NULL);
         INSERT INTO destination_settings(version,personal_account,personal_pot,joint_account,joint_pot) VALUES(1,'acc_p','pot_p','acc_j','pot_j');
         INSERT INTO budget_versions(allocation,version,start_day) VALUES('personal',1,25);
         INSERT INTO budget_limits(allocation,version,category,amount_pence) VALUES('personal',1,'Shopping',1000);
         INSERT INTO recon_cutover(id,posting_date,reason) VALUES(1,'2026-09-15','Earlier months reconciled in spreadsheets');",
    )
    .unwrap();
    db.execute(
        "INSERT INTO imports(source_account_id,sha256,original_filename,original_bytes) VALUES(1,?1,'old.csv',?2)",
        params!["a".repeat(64), CSV.as_bytes()],
    )
    .unwrap();
    for (id, reference, amount, merchant, posting) in [
        (1, "0001", 1234, "SHOP", "2026-10-02"),
        (2, "0002", 400, "SHOP", "2026-10-02"),
        (3, "0003", 300, "CAFE", "2026-10-02"),
        (4, "0004", 200, "CAFE", "2026-10-02"),
        (8, "0008", 900, "OLD SHOP", "2026-09-10"),
    ] {
        db.execute(
            "INSERT INTO purchases(id,source_account_id,reference,transaction_date,posting_date,amount_pence,currency,merchant,card_used,original_currency)
             VALUES(?1,1,?2,'2026-10-01',?3,?4,'GBP',?5,'1234','GBP')",
            params![id, reference, posting, amount, merchant],
        )
        .unwrap();
    }
    // The credit on row 6 (reference 0005) already had a recorded disposition.
    db.execute_batch(
        "INSERT INTO source_observations(import_id,source_account_id,record_number,source_text,disposition,reason) VALUES(1,1,6,'credit row','credit','Credit');
         INSERT INTO exception_decisions(observation_id,reason) VALUES(1,'Refund handled by the shop');
         INSERT INTO review_decisions(purchase_id,version,account) VALUES(2,1,'joint');
         INSERT INTO purchase_details(purchase_id,version,category,description) VALUES(2,1,'Dining','Lunch');
         INSERT INTO handling_decisions(purchase_id,version,state,reason,reopen_confirmed,provenance) VALUES(3,1,'external','Partner paid',0,'manual');
         INSERT INTO handling_decisions(purchase_id,version,state,reason,reopen_confirmed,provenance) VALUES(4,1,'excluded','Not ours',0,'manual');
         INSERT INTO recon_runs(status) VALUES('active');
         INSERT INTO run_operations(run_id,purchase_id,allocation,account_id,pot_id,amount_pence,note,merchant,signature,snapshot,dedupe_id)
           VALUES(1,1,'personal','acc_p','pot_p',1234,'Things','SHOP','sig','{\"account\":\"personal\",\"category\":\"Shopping\",\"description\":\"Things\"}','legacy-dedupe-1');
         INSERT INTO operation_events(operation_id,deposit,note,message) VALUES(1,'confirmed','pending','Deposit confirmed');
         INSERT INTO note_mappings(operation_id,transaction_id) VALUES(1,'tx_legacy');
         INSERT INTO operation_events(operation_id,deposit,note,message,transaction_id) VALUES(1,'confirmed','complete','Note applied','tx_legacy');",
    )
    .unwrap();
    if !active_run {
        db.execute("UPDATE recon_runs SET status='complete' WHERE id=1", [])
            .unwrap();
    }
}

fn by_reference(store: &Store, reference: &str) -> recon::transactions::Transaction {
    store
        .transactions()
        .unwrap()
        .into_iter()
        .find(|t| t.reference == reference)
        .unwrap()
}

#[test]
fn upgrade_resolves_effective_values_funded_purchases_and_credits() {
    let dir = tempfile::tempdir().unwrap();
    legacy_database(dir.path(), false);
    let store = Store::open(dir.path()).unwrap();

    let funded = by_reference(&store, "0001");
    assert_eq!(funded.status(), Status::Funded);
    assert_eq!(funded.transfer_id, "legacy-dedupe-1");
    let transfer = store.transfer("legacy-dedupe-1").unwrap();
    assert_eq!(
        (
            transfer.monzo_transaction_id.as_str(),
            transfer.amount_pence,
            transfer.count
        ),
        ("tx_legacy", 1234, 1)
    );

    // Explicit choices win over defaults.
    let lunch = by_reference(&store, "0002");
    assert_eq!(
        (
            lunch.account.as_str(),
            lunch.category.as_str(),
            lunch.description.as_str()
        ),
        ("joint", "Dining", "Lunch")
    );
    assert_eq!(lunch.status(), Status::Ready);
    assert_eq!(by_reference(&store, "0003").status(), Status::Done);
    assert_eq!(by_reference(&store, "0004").status(), Status::Ignored);
    // A disabled rule leaves the account unset.
    assert_eq!(by_reference(&store, "0004").account, "");
    // Before the old cutover: settled in the historical spreadsheets.
    assert_eq!(by_reference(&store, "0008").status(), Status::Done);

    // Credits and fees from the archived CSV become transactions, decided ones ignored.
    let decided = by_reference(&store, "0005");
    assert_eq!(
        (decided.amount_pence, decided.status()),
        (-500, Status::Ignored)
    );
    let credit = by_reference(&store, "0006");
    assert_eq!(
        (credit.kind.as_str(), credit.amount_pence),
        ("credit", -600)
    );
    assert_eq!(credit.status(), Status::Ready);
    assert_eq!(by_reference(&store, "0007").status(), Status::NeedsReview);
    assert_eq!(store.transactions().unwrap().len(), 8);

    let settings = store.settings().unwrap();
    assert_eq!(settings.personal_pot, "pot_p");
    assert_eq!(store.budget("personal").unwrap().limits["Shopping"], 1000);
    assert_eq!(store.rules().unwrap().len(), 1);
    let shop = store.merchant_default("Shop Two").unwrap().unwrap();
    assert_eq!((shop.name.as_str(), shop.aliases.len()), ("SHOP", 1));
    drop(store);

    let db = Connection::open(dir.path().join("recon.sqlite3")).unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 16);
    let old: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name IN ('purchases','run_operations','source_observations','review_revision')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old, 0);
    assert_eq!(
        std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .count(),
        1
    );
    // Opening again is a no-op.
    assert_eq!(
        Store::open(dir.path())
            .unwrap()
            .transactions()
            .unwrap()
            .len(),
        8
    );
}

#[test]
fn upgrade_refuses_while_a_run_is_in_progress() {
    let dir = tempfile::tempdir().unwrap();
    legacy_database(dir.path(), true);
    let error = Store::open(dir.path()).err().unwrap();
    assert!(error.to_string().contains("still in progress"));
    let db = Connection::open(dir.path().join("recon.sqlite3")).unwrap();
    let version: i64 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 11);
}

#[test]
fn a_schema_12_database_from_another_branch_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    legacy_database(dir.path(), false);
    let db = Connection::open(dir.path().join("recon.sqlite3")).unwrap();
    db.execute_batch("CREATE TABLE monzo_accounts(id TEXT) STRICT; PRAGMA user_version=12;")
        .unwrap();
    drop(db);
    let error = Store::open(dir.path()).err().unwrap();
    assert!(error.to_string().contains("another branch"));
    assert!(!dir.path().join("backups").exists());
}

#[test]
fn pending_transfers_from_schema_12_keep_their_retry_identity() {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(dir.path()).unwrap());
    let db = Connection::open(dir.path().join("recon.sqlite3")).unwrap();
    db.execute_batch(
        "ALTER TABLE transfers DROP COLUMN submitted;
         DROP TABLE bank_transactions; DROP TABLE bank_payees; DROP TABLE bank_syncs;
         DROP TABLE bank_pots;
         PRAGMA user_version=12;
         INSERT INTO transfers(id,allocation,account_id,pot_id,amount_pence,note,status)
         VALUES('old-pending','personal','acc_p','pot_p',100,'Earlier deposit','pending');",
    )
    .unwrap();
    drop(db);
    let store = Store::open(dir.path()).unwrap();
    let transfer = store.transfer("old-pending").unwrap();
    assert!(transfer.pending() && transfer.submitted);
    assert!(!transfer.cancellable());
    assert_eq!(transfer.amount_pence, 100);
    assert_eq!(
        std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .count(),
        1
    );
}
