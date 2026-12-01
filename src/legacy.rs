//! One-time conversion from the versioned, append-only schema (migrations 1–11).
//!
//! Effective values (overrides, merchant defaults and account rules) are resolved
//! into plain columns. Confirmed per-purchase deposits become confirmed transfers.
//! Credits and fees from archived CSVs become reviewable transactions. The
//! pre-migration backup keeps the full earlier history.
use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    Error, Result,
    importer::{self, Row},
    merchants,
    transactions::{self, ImportResult},
};

const DROP_LEGACY: &str = "
DROP VIEW IF EXISTS current_account_decisions;
DROP VIEW IF EXISTS current_merchants;
DROP VIEW IF EXISTS current_details;
DROP VIEW IF EXISTS current_handling;
DROP VIEW IF EXISTS current_recon_status;
DROP VIEW IF EXISTS current_recon_memberships;
DROP VIEW IF EXISTS current_account_rules;
DROP VIEW IF EXISTS current_staging;
DROP VIEW IF EXISTS current_operations;
DROP TABLE note_mappings;
DROP TABLE operation_events;
DROP TABLE run_operations;
DROP TABLE recon_runs;
DROP TABLE historical_matches;
DROP TABLE historical_sources;
DROP TABLE observation_repairs;
DROP TABLE exception_decisions;
DROP TABLE source_observations;
DROP TABLE staging_events;
DROP TABLE preview_context;
DROP TABLE review_previews;
DROP TABLE recon_membership_events;
DROP TABLE recon_status_events;
DROP TABLE recons;
DROP TABLE handling_decisions;
DROP TABLE review_decisions;
DROP TABLE purchase_details;
DROP TABLE purchases;
DROP TABLE imports;
DROP TABLE source_accounts;
DROP TABLE merchant_aliases;
DROP TABLE merchant_definitions;
DROP TABLE merchant_sources;
DROP TABLE account_rules;
DROP TABLE recon_cutover;
DROP TABLE destination_settings;
DROP TABLE budget_limits;
DROP TABLE budget_versions;
DROP TABLE review_revision;
";

struct Funded {
    transfer: String,
    account: String,
    category: Option<String>,
    description: String,
}

pub(crate) fn convert(db: &Connection) -> Result<()> {
    if let Some(run) = db
        .query_row("SELECT id FROM recon_runs WHERE status='active'", [], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?
    {
        return Err(Error::Invalid(format!(
            "Recon #{run} is still in progress. Finish or resume it with the previous version of Recon before upgrading."
        )));
    }

    db.execute_batch(
        "INSERT INTO merchants(key,name,category,description)
           SELECT merchant_key,original_name,category,coalesce(description,'') FROM current_merchants;
         INSERT INTO aliases(key,target,name)
           SELECT alias_key,target_key,original_name FROM merchant_aliases
           WHERE target_key IN (SELECT key FROM merchants) AND alias_key NOT IN (SELECT key FROM merchants);
         INSERT INTO rules(merchant_key,card,merchant,account)
           SELECT merchant_key,card,merchant_name,account FROM current_account_rules WHERE account IS NOT NULL;
         INSERT INTO budgets(allocation,start_day,version)
           SELECT allocation,start_day,version FROM budget_versions v
           WHERE version=(SELECT max(version) FROM budget_versions w WHERE w.allocation=v.allocation);
         INSERT INTO budget_amounts(allocation,category,amount_pence)
           SELECT l.allocation,l.category,l.amount_pence FROM budget_limits l
           JOIN budgets b ON b.allocation=l.allocation AND b.version=l.version;
         UPDATE settings SET
           version=d.version,personal_account=d.personal_account,personal_pot=d.personal_pot,
           joint_account=d.joint_account,joint_pot=d.joint_pot
         FROM (SELECT * FROM destination_settings ORDER BY version DESC LIMIT 1) d WHERE settings.id=1;",
    )?;

    // Every completed per-purchase deposit becomes a confirmed transfer, keyed by its dedupe ID.
    db.execute_batch(
        "INSERT INTO transfers(id,allocation,account_id,pot_id,amount_pence,note,status,monzo_transaction_id,created_at)
         SELECT o.dedupe_id,o.allocation,o.account_id,o.pot_id,o.amount_pence,o.note,'confirmed',
           coalesce((SELECT transaction_id FROM note_mappings m WHERE m.operation_id=o.id),
                    (SELECT max(transaction_id) FROM operation_events e WHERE e.operation_id=o.id)),
           (SELECT min(created_at) FROM operation_events e WHERE e.operation_id=o.id)
         FROM current_operations o WHERE o.deposit='confirmed';
         INSERT INTO transactions(id,reference,kind,transaction_date,posting_date,amount_pence,original_currency,merchant,card)
         SELECT id,reference,'purchase',transaction_date,posting_date,amount_pence,original_currency,merchant,card_used FROM purchases;",
    )?;
    let funded: BTreeMap<i64, Funded> = db
        .prepare(
            "SELECT purchase_id,dedupe_id,allocation,note,snapshot FROM current_operations WHERE deposit='confirmed'",
        )?
        .query_map([], |r| {
            let note: String = r.get(3)?;
            let snapshot: String = r.get(4)?;
            let fields: serde_json::Value = serde_json::from_str(&snapshot).unwrap_or_default();
            Ok((
                r.get(0)?,
                Funded {
                    transfer: r.get(1)?,
                    account: r.get(2)?,
                    category: fields["category"]
                        .as_str()
                        .filter(|c| !c.is_empty())
                        .map(str::to_owned),
                    description: fields["description"].as_str().unwrap_or(&note).to_owned(),
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;

    // Work before the old cutover was settled in the historical spreadsheets: it is done.
    let cutover: String = db.query_row(
        "SELECT coalesce((SELECT posting_date FROM recon_cutover WHERE id=1),'')",
        [],
        |r| r.get(0),
    )?;
    let purchases: Vec<(i64, String, String, String)> = db
        .prepare("SELECT id,posting_date,merchant,card_used FROM purchases ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, posting, merchant, card) in purchases {
        if let Some(f) = funded.get(&id) {
            db.execute(
                "UPDATE transactions SET account=?2,category=?3,description=?4,transfer_id=?5 WHERE id=?1",
                params![id, f.account, f.category, f.description, f.transfer],
            )?;
            continue;
        }
        let defaults = merchants::defaults(db, &merchant, &card)?;
        let decision: Option<Option<String>> = db
            .query_row(
                "SELECT account FROM current_account_decisions WHERE purchase_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let (category, description): (Option<String>, Option<String>) = db
            .query_row(
                "SELECT category,description FROM current_details WHERE purchase_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or_default();
        let state: Option<String> = db
            .query_row(
                "SELECT state FROM current_handling WHERE purchase_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let mut handling = match state.as_deref() {
            Some("external") => "external",
            Some("excluded") => "ignored",
            _ => "open",
        };
        if handling != "external" && !cutover.is_empty() && posting < cutover {
            handling = "external";
        }
        db.execute(
            "UPDATE transactions SET account=?2,category=?3,description=?4,handling=?5 WHERE id=?1",
            params![
                id,
                decision.flatten().or(defaults.account),
                category.or(defaults.category),
                description
                    .filter(|d| !d.is_empty())
                    .unwrap_or(defaults.description),
                handling
            ],
        )?;
    }

    // Archived CSVs may hold credits and fees that were never purchases. Bring them in
    // once; rows that already had a recorded disposition are ignored.
    let imports: Vec<(i64, Vec<u8>)> = db
        .prepare("SELECT id,original_bytes FROM imports ORDER BY id")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut ignored = ImportResult::default();
    for (import, bytes) in imports {
        let Ok(rows) = importer::parse(&bytes) else {
            continue;
        };
        for (index, row) in rows.into_iter().enumerate() {
            let Row::Transaction(t) = row else { continue };
            let decided: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM source_observations o JOIN exception_decisions e ON e.observation_id=o.id
                  WHERE o.import_id=?1 AND o.record_number=?2)",
                params![import, index as i64 + 2],
                |r| r.get(0),
            )?;
            let handling = if !cutover.is_empty() && t.posting_date < cutover {
                "external"
            } else if decided {
                "ignored"
            } else {
                "open"
            };
            transactions::insert(db, &t, handling, &mut ignored)?;
        }
    }

    db.execute_batch(DROP_LEGACY)?;
    Ok(())
}
