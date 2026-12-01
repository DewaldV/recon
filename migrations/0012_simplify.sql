-- Simplified ledger. Source fields are fixed; review fields are plain, editable columns.
-- Monzo holds the record of payment; a transfer links funded transactions to one deposit.
-- Data from the earlier schema is copied by src/legacy.rs, which then drops the old tables.

DROP TRIGGER IF EXISTS categories_no_update;
DROP TRIGGER IF EXISTS categories_no_delete;
DROP TRIGGER IF EXISTS categories_revision;

CREATE TABLE transfers (
 id TEXT PRIMARY KEY CHECK(length(id) BETWEEN 1 AND 100),
 allocation TEXT NOT NULL CHECK(allocation IN ('personal','joint')),
 account_id TEXT NOT NULL,
 pot_id TEXT NOT NULL,
 amount_pence INTEGER NOT NULL CHECK(amount_pence > 0),
 note TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('pending','confirmed')),
 monzo_transaction_id TEXT UNIQUE,
 message TEXT NOT NULL DEFAULT '',
 candidates TEXT NOT NULL DEFAULT '[]',
 created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
) STRICT;
CREATE UNIQUE INDEX one_pending_transfer_per_allocation ON transfers(allocation) WHERE status='pending';

CREATE TABLE transactions (
 id INTEGER PRIMARY KEY,
 reference TEXT NOT NULL UNIQUE CHECK(length(trim(reference)) > 0),
 kind TEXT NOT NULL CHECK(kind IN ('purchase','credit','fee')),
 transaction_date TEXT NOT NULL,
 posting_date TEXT NOT NULL,
 amount_pence INTEGER NOT NULL CHECK(amount_pence != 0),
 original_currency TEXT NOT NULL,
 merchant TEXT NOT NULL,
 card TEXT NOT NULL,
 account TEXT CHECK(account IN ('personal','joint')),
 category TEXT REFERENCES categories(name),
 description TEXT NOT NULL DEFAULT '',
 handling TEXT NOT NULL DEFAULT 'open' CHECK(handling IN ('open','external','ignored')),
 transfer_id TEXT REFERENCES transfers(id),
 version INTEGER NOT NULL DEFAULT 1 CHECK(version > 0),
 imported_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
 CHECK(transfer_id IS NULL OR (handling = 'open' AND account IS NOT NULL))
) STRICT;
CREATE INDEX transactions_transfer ON transactions(transfer_id);
CREATE INDEX transactions_date ON transactions(transaction_date);

CREATE TABLE merchants (
 key TEXT PRIMARY KEY,
 name TEXT NOT NULL,
 category TEXT REFERENCES categories(name),
 description TEXT NOT NULL DEFAULT ''
) STRICT;

CREATE TABLE aliases (
 key TEXT PRIMARY KEY,
 target TEXT NOT NULL REFERENCES merchants(key),
 name TEXT NOT NULL,
 CHECK(key != target)
) STRICT;

CREATE TABLE rules (
 merchant_key TEXT NOT NULL,
 card TEXT NOT NULL DEFAULT '',
 merchant TEXT NOT NULL,
 account TEXT NOT NULL CHECK(account IN ('personal','joint')),
 PRIMARY KEY(merchant_key, card)
) STRICT;

CREATE TABLE budgets (
 allocation TEXT PRIMARY KEY CHECK(allocation IN ('personal','joint')),
 start_day INTEGER NOT NULL CHECK(start_day BETWEEN 1 AND 31),
 version INTEGER NOT NULL CHECK(version > 0)
) STRICT;

CREATE TABLE budget_amounts (
 allocation TEXT NOT NULL REFERENCES budgets(allocation),
 category TEXT NOT NULL REFERENCES categories(name),
 amount_pence INTEGER NOT NULL CHECK(amount_pence >= 0),
 PRIMARY KEY(allocation, category)
) STRICT;

CREATE TABLE settings (
 id INTEGER PRIMARY KEY CHECK(id = 1),
 version INTEGER NOT NULL CHECK(version >= 0),
 personal_account TEXT NOT NULL DEFAULT '',
 personal_pot TEXT NOT NULL DEFAULT '',
 joint_account TEXT NOT NULL DEFAULT '',
 joint_pot TEXT NOT NULL DEFAULT '',
 CHECK((personal_account = '') = (personal_pot = '')),
 CHECK((joint_account = '') = (joint_pot = ''))
) STRICT;
INSERT INTO settings(id, version) VALUES (1, 0);
