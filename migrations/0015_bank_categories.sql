-- Keep Monzo's own category for every payment. Rows already downloaded lack it, so
-- forget the sync position: the next sync re-reads everything. Edits are kept.
ALTER TABLE bank_transactions ADD COLUMN monzo_category TEXT NOT NULL DEFAULT '';
DELETE FROM bank_syncs;
