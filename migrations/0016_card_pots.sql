-- Pots that set money aside for cards Recon doesn't import. Money into them is spending.
CREATE TABLE bank_pots (
 pot_id TEXT PRIMARY KEY,
 account TEXT NOT NULL CHECK(account IN ('personal','joint')),
 name TEXT NOT NULL DEFAULT '', -- empty until the next sync
 card INTEGER NOT NULL DEFAULT 0 CHECK(card IN (0,1))
) STRICT;

ALTER TABLE bank_transactions ADD COLUMN pot_id TEXT NOT NULL DEFAULT '';
ALTER TABLE bank_transactions ADD COLUMN notes TEXT NOT NULL DEFAULT '';
-- Monzo describes a pot transfer by its pot ID.
UPDATE bank_transactions SET pot_id=detail WHERE substr(detail,1,4)='pot_';
INSERT OR IGNORE INTO bank_pots(pot_id,account)
 SELECT DISTINCT pot_id,account FROM bank_transactions WHERE pot_id!='';
