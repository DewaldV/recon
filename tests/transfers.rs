use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::Duration,
};

use chrono::{DateTime, Utc};
use recon::{
    Error,
    settings::{Destination, Settings},
    storage::Store,
    transactions::{Edit, Status},
    transfers::{self, Bank, BankFailure, BankTransaction, Transfer},
};

const HEADER: &str = "Transaction Date,Posting Date,Billing Amount,Merchant,Merchant City,Merchant State,Merchant Postcode,Reference Number,Debit or Credit,SICMCC Code,Status,Transaction Currency,Additional Card Holder,Card Used\n";

#[derive(Default)]
struct Fake {
    listed: BTreeMap<String, Vec<BankTransaction>>,
    deposits: Vec<String>,
    deduped: BTreeSet<String>,
    annotations: Vec<(String, String)>,
    /// Whether an accepted deposit appears in the transaction list.
    hidden: bool,
    uncertain_deposit: bool,
    fail_annotate: usize,
    reject_preflight: bool,
    next: usize,
}

#[derive(Default)]
struct FakeBank(Mutex<Fake>);

impl FakeBank {
    fn with<T>(&self, f: impl FnOnce(&mut Fake) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }
    fn add(&self, account: &str, pot: &str, amount: i64, marker: &str) -> String {
        self.with(|f| {
            f.next += 1;
            let id = format!("tx_{:04}", f.next);
            f.listed
                .entry(account.into())
                .or_default()
                .push(BankTransaction {
                    id: id.clone(),
                    created: Utc::now().to_rfc3339(),
                    amount: -amount,
                    currency: "GBP".into(),
                    pot_id: pot.into(),
                    marker: marker.into(),
                    declined: false,
                });
            id
        })
    }
}

impl Bank for FakeBank {
    async fn preflight(&self, _: &[(Destination, i64)]) -> Result<(), BankFailure> {
        if self.with(|f| f.reject_preflight) {
            return Err(BankFailure::Preflight("Insufficient funds.".into()));
        }
        Ok(())
    }
    async fn deposit(&self, t: &Transfer) -> Result<(), BankFailure> {
        let fresh = self.with(|f| {
            f.deposits.push(t.id.clone());
            f.deduped.insert(t.id.clone()) && !f.hidden
        });
        if fresh {
            self.add(&t.account_id, &t.pot_id, t.amount_pence, "");
        }
        if self.with(|f| f.uncertain_deposit) {
            return Err(BankFailure::Uncertain);
        }
        Ok(())
    }
    async fn transactions(
        &self,
        account: &str,
        _: DateTime<Utc>,
    ) -> Result<Vec<BankTransaction>, BankFailure> {
        Ok(self.with(|f| f.listed.get(account).cloned().unwrap_or_default()))
    }
    async fn annotate(&self, t: &Transfer, tx: &str) -> Result<(), BankFailure> {
        self.with(|f| {
            if f.fail_annotate > 0 {
                f.fail_annotate -= 1;
                return Err(BankFailure::Uncertain);
            }
            for listed in f.listed.values_mut() {
                for item in listed.iter_mut().filter(|i| i.id == tx) {
                    item.marker = t.id.clone();
                }
            }
            f.annotations.push((tx.into(), t.id.clone()));
            Ok(())
        })
    }
    fn poll_delay(&self) -> Duration {
        Duration::ZERO
    }
}

type Shared = Arc<Mutex<Store>>;

fn row(reference: &str, merchant: &str, amount: &str, credit: bool) -> String {
    format!(
        "2026-10-01,2026-10-02,{amount},{merchant},CITY,GBR,PC,{reference},{},PR,BILLED,GBP,false,1234\n",
        if credit { "CRDT" } else { "DBIT" }
    )
}

/// Ready: Personal 12.34 + 2.00 − 5.00 = 9.34; Joint 3.00.
fn setup() -> (tempfile::TempDir, Shared) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    store
        .save_settings(Settings {
            version: 0,
            personal_account: "acc_personal".into(),
            personal_pot: "pot_personal".into(),
            joint_account: "acc_joint".into(),
            joint_pot: "pot_joint".into(),
        })
        .unwrap();
    let csv = format!(
        "{HEADER}{}{}{}{}",
        row("0001", "SHOP", "12.34", false),
        row("0002", "SHOP", "2.00", false),
        row("0003", "SHOP", "5.00", true),
        row("0004", "CAFE", "3.00", false),
    );
    store.import_csv(csv.as_bytes(), false).unwrap();
    for (id, account) in [
        (1, "personal"),
        (2, "personal"),
        (3, "personal"),
        (4, "joint"),
    ] {
        edit(&mut store, id, account, "Shopping").unwrap();
    }
    (dir, Arc::new(Mutex::new(store)))
}

fn edit(store: &mut Store, id: i64, account: &str, category: &str) -> recon::Result<()> {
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

fn token(store: &Shared) -> String {
    store.lock().unwrap().plan().unwrap().token
}

fn status(store: &Shared, id: i64) -> Status {
    store.lock().unwrap().transaction(id).unwrap().status()
}

fn create(store: &Shared) -> Vec<Transfer> {
    let token = token(store);
    let mut s = store.lock().unwrap();
    let ids = s.create_transfers(&token).unwrap();
    ids.iter().map(|id| s.transfer(id).unwrap()).collect()
}

async fn run_and_confirm(store: &Shared, bank: &FakeBank) -> Vec<String> {
    let result = transfers::run(store.clone(), bank, token(store), &AtomicBool::new(false)).await;
    assert!(result.unwrap_err().to_string().contains("Confirm which"));
    let pending = store.lock().unwrap().pending_transfers().unwrap();
    for t in &pending {
        assert!(t.submitted);
        assert_eq!(t.candidates.len(), 1);
        transfers::choose(store.clone(), bank, &t.id, &t.candidates[0].id)
            .await
            .unwrap();
    }
    // The history is sorted differently to execution order (Personal then Joint).
    let mut ids: Vec<_> = pending.into_iter().map(|t| (t.allocation, t.id)).collect();
    ids.sort_by(|a, b| b.0.cmp(&a.0));
    ids.into_iter().map(|(_, id)| id).collect()
}

#[tokio::test]
async fn a_run_sends_one_marked_deposit_per_account_with_credits_netted() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    let ids = run_and_confirm(&store, &bank).await;
    assert_eq!(ids.len(), 2);
    let s = store.lock().unwrap();
    let personal = s.transfer(&ids[0]).unwrap();
    let joint = s.transfer(&ids[1]).unwrap();
    assert_eq!(
        (
            personal.allocation.as_str(),
            personal.amount_pence,
            personal.count
        ),
        ("personal", 934, 3)
    );
    assert_eq!((joint.amount_pence, joint.count), (300, 1));
    assert!(!personal.pending() && !joint.pending());
    assert!(personal.note.contains("3 transactions · £9.34"));
    bank.with(|f| {
        assert_eq!(f.deposits, ids);
        assert_eq!(f.annotations.len(), 2);
        assert!(f.listed["acc_personal"][0].marker == ids[0]);
    });
    for id in 1..=4 {
        assert_eq!(s.transaction(id).unwrap().status(), Status::Funded);
    }
    assert_eq!(s.ready_totals().unwrap().personal.count, 0);
}

#[tokio::test]
async fn a_lost_annotation_is_recovered_without_a_second_deposit() {
    let (dir, store) = setup();
    let bank = FakeBank::default();
    let result = transfers::run(store.clone(), &bank, token(&store), &AtomicBool::new(false)).await;
    assert!(result.is_err());
    let all = store.lock().unwrap().pending_transfers().unwrap();
    let personal = all.iter().find(|t| t.allocation == "personal").unwrap();
    let joint = all.iter().find(|t| t.allocation == "joint").unwrap();
    bank.with(|f| f.fail_annotate = 1);
    assert!(
        transfers::choose(
            store.clone(),
            &bank,
            &personal.id,
            &personal.candidates[0].id
        )
        .await
        .is_err()
    );
    transfers::choose(store.clone(), &bank, &joint.id, &joint.candidates[0].id)
        .await
        .unwrap();
    let pending = store.lock().unwrap().pending_transfers().unwrap();
    assert_eq!(pending.len(), 1);
    assert!(!pending[0].message.is_empty());
    assert_eq!(status(&store, 1), Status::Pending);
    assert_eq!(status(&store, 4), Status::Funded);
    // The explicit choice survives restart and missing bank history.
    drop(store);
    let store = Arc::new(Mutex::new(Store::open(dir.path()).unwrap()));
    let hidden = bank.with(|f| f.listed.remove("acc_personal").unwrap());
    assert!(
        transfers::send(store.clone(), &bank, &personal.id, &AtomicBool::new(false))
            .await
            .is_err()
    );
    bank.with(|f| {
        assert_eq!(f.deposits.len(), 2);
        f.listed.insert("acc_personal".into(), hidden);
    });
    // Retry labels the chosen receipt without asking again or submitting a deposit.
    transfers::send(
        store.clone(),
        &bank,
        &pending[0].id,
        &AtomicBool::new(false),
    )
    .await
    .unwrap();
    let id = pending[0].id.clone();
    bank.with(|f| assert_eq!(f.deposits.iter().filter(|d| **d == id).count(), 1));
    assert_eq!(status(&store, 1), Status::Funded);
}

#[tokio::test]
async fn a_transfer_already_marked_in_monzo_is_confirmed_without_sending() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    let created = create(&store);
    for t in &created {
        bank.add(&t.account_id, &t.pot_id, t.amount_pence, &t.id);
    }
    for t in &created {
        transfers::send(store.clone(), &bank, &t.id, &AtomicBool::new(false))
            .await
            .unwrap();
    }
    bank.with(|f| assert!(f.deposits.is_empty() && f.annotations.is_empty()));
    assert_eq!(status(&store, 4), Status::Funded);
}

#[tokio::test]
async fn ambiguous_matches_are_offered_and_the_choice_is_confirmed() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    let t = create(&store).remove(0);
    let first = bank.add(&t.account_id, &t.pot_id, t.amount_pence, "");
    bank.add(&t.account_id, &t.pot_id, t.amount_pence, "");
    let result = transfers::send(store.clone(), &bank, &t.id, &AtomicBool::new(false)).await;
    assert!(result.is_err());
    let saved = store.lock().unwrap().transfer(&t.id).unwrap();
    assert_eq!(saved.candidates.len(), 2);
    assert!(
        transfers::choose(store.clone(), &bank, &t.id, "tx_9999")
            .await
            .is_err()
    );
    transfers::choose(store.clone(), &bank, &t.id, &first)
        .await
        .unwrap();
    let saved = store.lock().unwrap().transfer(&t.id).unwrap();
    assert_eq!(saved.monzo_transaction_id, first);
    bank.with(|f| assert!(f.deposits.is_empty()));
}

#[tokio::test]
async fn an_unlisted_deposit_stays_pending_and_retries_reuse_the_same_dedupe_id() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    let t = create(&store).remove(0);
    bank.with(|f| f.hidden = true);
    let result = transfers::send(store.clone(), &bank, &t.id, &AtomicBool::new(false)).await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("hasn't listed this transfer yet")
    );
    bank.with(|f| f.hidden = false);
    assert!(
        transfers::cancel(store.clone(), &bank, &t.id)
            .await
            .is_err()
    );
    // Monzo now lists the original deposit; the user confirms the match.
    let receipt = bank.add(&t.account_id, &t.pot_id, t.amount_pence, "");
    assert!(
        transfers::send(store.clone(), &bank, &t.id, &AtomicBool::new(false))
            .await
            .is_err()
    );
    transfers::choose(store.clone(), &bank, &t.id, &receipt)
        .await
        .unwrap();
    bank.with(|f| {
        assert_eq!(f.deposits, vec![t.id.clone()]);
        assert_eq!(f.deduped.len(), 1);
    });
}

#[tokio::test]
async fn a_submitted_but_unlisted_deposit_cannot_be_cancelled_after_restart() {
    let (dir, store) = setup();
    let bank = FakeBank::default();
    let t = create(&store).remove(0);
    bank.with(|f| {
        f.hidden = true;
        f.uncertain_deposit = true;
    });
    assert!(
        transfers::send(store.clone(), &bank, &t.id, &AtomicBool::new(false))
            .await
            .is_err()
    );
    drop(store);
    let store = Arc::new(Mutex::new(Store::open(dir.path()).unwrap()));
    assert!(
        transfers::cancel(store.clone(), &bank, &t.id)
            .await
            .is_err(),
        "Missing history does not prove that the submitted deposit failed"
    );
    assert_eq!(status(&store, 1), Status::Pending);
    assert!(
        transfers::send(store.clone(), &bank, &t.id, &AtomicBool::new(false))
            .await
            .is_err()
    );
    bank.with(|f| {
        assert_eq!(f.deposits, vec![t.id.clone(), t.id]);
        assert_eq!(f.deduped.len(), 1);
    });
}

#[tokio::test]
async fn a_single_unmarked_match_requires_confirmation_before_any_deposit() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    let t = create(&store).remove(0);
    let unrelated = bank.add(&t.account_id, &t.pot_id, t.amount_pence, "");
    assert!(
        transfers::send(store.clone(), &bank, &t.id, &AtomicBool::new(false))
            .await
            .is_err()
    );
    let saved = store.lock().unwrap().transfer(&t.id).unwrap();
    assert!(saved.pending());
    assert_eq!(saved.candidates[0].id, unrelated);
    bank.with(|f| assert!(f.deposits.is_empty() && f.annotations.is_empty()));
}

#[tokio::test]
async fn changing_destinations_invalidates_the_confirmed_plan() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    let old = token(&store);
    {
        let mut s = store.lock().unwrap();
        let mut settings = s.settings().unwrap();
        settings.personal_pot = "pot_other".into();
        s.save_settings(settings).unwrap();
    }
    assert!(matches!(
        transfers::run(store.clone(), &bank, old, &AtomicBool::new(false)).await,
        Err(Error::Stale)
    ));
    bank.with(|f| assert!(f.deposits.is_empty()));
}

#[tokio::test]
async fn cancelling_needs_monzo_to_show_no_matching_transfer() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    let mut created = create(&store);
    let joint = created.pop().unwrap();
    let personal = created.pop().unwrap();
    bank.add(&joint.account_id, &joint.pot_id, joint.amount_pence, "");
    assert!(
        transfers::cancel(store.clone(), &bank, &joint.id)
            .await
            .is_err()
    );
    transfers::cancel(store.clone(), &bank, &personal.id)
        .await
        .unwrap();
    assert_eq!(status(&store, 1), Status::Ready);
    assert_eq!(status(&store, 4), Status::Pending);
    assert!(matches!(
        store.lock().unwrap().transfer(&personal.id),
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn credits_that_outweigh_purchases_skip_that_account_only() {
    let (_dir, store) = setup();
    {
        let mut s = store.lock().unwrap();
        edit(&mut s, 1, "joint", "Shopping").unwrap();
    }
    // Personal is now 2.00 − 5.00.
    let plan = store.lock().unwrap().plan().unwrap();
    assert!(!plan.items[0].runnable());
    assert!(
        plan.items[0]
            .problem
            .contains("Credits outweigh purchases (£-3.00)")
    );
    assert!(plan.runnable());
    let bank = FakeBank::default();
    let ids = run_and_confirm(&store, &bank).await;
    assert_eq!(ids.len(), 1);
    assert_eq!(status(&store, 2), Status::Ready);
    assert_eq!(status(&store, 3), Status::Ready);
    assert_eq!(status(&store, 1), Status::Funded);
}

#[tokio::test]
async fn unknown_recon_transfers_in_monzo_block_a_run() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    bank.add("acc_personal", "pot_personal", 100, "forgotten-transfer");
    let result = transfers::run(store.clone(), &bank, token(&store), &AtomicBool::new(false)).await;
    assert!(result.unwrap_err().to_string().contains("no record of"));
    assert!(store.lock().unwrap().transfers().unwrap().is_empty());
    bank.with(|f| assert!(f.deposits.is_empty()));
}

#[tokio::test]
async fn stale_plans_failed_preflight_and_pending_transfers_block_new_runs() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    let old = token(&store);
    {
        let mut s = store.lock().unwrap();
        edit(&mut s, 2, "joint", "Shopping").unwrap();
    }
    let stale = transfers::run(store.clone(), &bank, old, &AtomicBool::new(false)).await;
    assert!(matches!(stale, Err(Error::Stale)));
    bank.with(|f| f.reject_preflight = true);
    let rejected =
        transfers::run(store.clone(), &bank, token(&store), &AtomicBool::new(false)).await;
    assert!(rejected.is_err());
    assert!(store.lock().unwrap().transfers().unwrap().is_empty());
    bank.with(|f| {
        f.reject_preflight = false;
        f.hidden = true;
    });
    let _ = transfers::run(store.clone(), &bank, token(&store), &AtomicBool::new(false)).await;
    let plan = store.lock().unwrap().plan().unwrap();
    assert_eq!(plan.pending.len(), 2);
    assert!(!plan.runnable());
}

#[tokio::test]
async fn funded_transactions_keep_their_account_but_details_stay_editable() {
    let (_dir, store) = setup();
    let bank = FakeBank::default();
    run_and_confirm(&store, &bank).await;
    let mut s = store.lock().unwrap();
    assert!(edit(&mut s, 1, "joint", "Shopping").is_err());
    edit(&mut s, 1, "personal", "Groceries").unwrap();
    assert_eq!(s.transaction(1).unwrap().category, "Groceries");
    // A known transaction re-imported later stays funded.
    let csv = format!("{HEADER}{}", row("0001", "SHOP", "12.34", false));
    assert_eq!(s.import_csv(csv.as_bytes(), false).unwrap().known, 1);
    assert_eq!(s.transaction(1).unwrap().status(), Status::Funded);
}

#[test]
fn lookup_ignores_other_pots_amounts_declines_and_known_transactions() {
    let transfer = Transfer {
        id: "abc".into(),
        allocation: "personal".into(),
        account_id: "acc_1".into(),
        pot_id: "pot_1".into(),
        amount_pence: 500,
        note: String::new(),
        status: "pending".into(),
        monzo_transaction_id: String::new(),
        message: String::new(),
        candidates: Vec::new(),
        created_at: "2026-10-01T10:00:00Z".into(),
        count: 1,
        submitted: false,
    };
    let tx = |id: &str, created: &str, amount: i64, pot: &str, marker: &str, declined: bool| {
        BankTransaction {
            id: id.into(),
            created: created.into(),
            amount,
            currency: "GBP".into(),
            pot_id: pot.into(),
            marker: marker.into(),
            declined,
        }
    };
    let listed = vec![
        tx("tx_old", "2026-10-01T09:00:00Z", -500, "pot_1", "", false),
        tx("tx_pot", "2026-10-01T10:01:00Z", -500, "pot_2", "", false),
        tx(
            "tx_amount",
            "2026-10-01T10:01:00Z",
            -400,
            "pot_1",
            "",
            false,
        ),
        tx(
            "tx_declined",
            "2026-10-01T10:01:00Z",
            -500,
            "pot_1",
            "",
            true,
        ),
        tx(
            "tx_other",
            "2026-10-01T10:01:00Z",
            -500,
            "pot_1",
            "xyz",
            false,
        ),
        tx("tx_known", "2026-10-01T10:01:00Z", -500, "pot_1", "", false),
        tx("tx_good", "2026-10-01T09:59:00Z", -500, "pot_1", "", false),
    ];
    let known = BTreeSet::from(["tx_known".to_owned()]);
    assert_eq!(
        transfers::lookup(&transfer, &listed, &known),
        transfers::Lookup::Unmarked(vec![transfers::Candidate {
            id: "tx_good".into(),
            created: "2026-10-01T09:59:00Z".into()
        }])
    );
    let mut marked = listed.clone();
    marked.push(tx(
        "tx_marked",
        "2026-10-01T10:02:00Z",
        -1,
        "pot_9",
        "abc",
        false,
    ));
    assert_eq!(
        transfers::lookup(&transfer, &marked, &known),
        transfers::Lookup::Marked("tx_marked".into())
    );
}
