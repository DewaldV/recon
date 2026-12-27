-- Monzo account history, for budgets only. Runs and transfers never read these tables.
CREATE TABLE bank_transactions (
 id INTEGER PRIMARY KEY,
 monzo_id TEXT NOT NULL UNIQUE,
 account TEXT NOT NULL CHECK(account IN ('personal','joint')),
 date TEXT NOT NULL,
 amount_pence INTEGER NOT NULL, -- positive is spending, as in transactions
 name TEXT NOT NULL,
 detail TEXT NOT NULL,
 payee TEXT NOT NULL, -- identifies repeat payments to the same payee and direction
 pending INTEGER NOT NULL CHECK(pending IN (0,1)),
 counted INTEGER NOT NULL CHECK(counted IN (0,1)),
 category TEXT REFERENCES categories(name),
 edited INTEGER NOT NULL DEFAULT 0 CHECK(edited IN (0,1)),
 version INTEGER NOT NULL DEFAULT 1 CHECK(version > 0)
) STRICT;
CREATE INDEX bank_transactions_date ON bank_transactions(date);

CREATE TABLE bank_payees (
 account TEXT NOT NULL CHECK(account IN ('personal','joint')),
 payee TEXT NOT NULL,
 counted INTEGER NOT NULL CHECK(counted IN (0,1)),
 category TEXT REFERENCES categories(name),
 PRIMARY KEY(account, payee)
) STRICT;

CREATE TABLE bank_syncs (
 account TEXT PRIMARY KEY CHECK(account IN ('personal','joint')),
 monzo_account TEXT NOT NULL,
 covered_from TEXT NOT NULL,
 synced_at TEXT NOT NULL
) STRICT;
