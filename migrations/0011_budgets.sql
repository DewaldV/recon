CREATE TABLE budget_versions (
 allocation TEXT NOT NULL CHECK(allocation IN ('personal','joint')),
 version INTEGER NOT NULL CHECK(version > 0),
 start_day INTEGER NOT NULL CHECK(start_day BETWEEN 1 AND 31),
 created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
 PRIMARY KEY(allocation,version)
) STRICT;
CREATE TABLE budget_limits (
 allocation TEXT NOT NULL,
 version INTEGER NOT NULL,
 category TEXT NOT NULL REFERENCES categories(name),
 amount_pence INTEGER NOT NULL CHECK(amount_pence >= 0),
 PRIMARY KEY(allocation,version,category),
 FOREIGN KEY(allocation,version) REFERENCES budget_versions(allocation,version)
) STRICT;
CREATE TRIGGER budget_versions_sequence BEFORE INSERT ON budget_versions
WHEN NEW.version != coalesce((SELECT max(version) FROM budget_versions WHERE allocation=NEW.allocation),0)+1
BEGIN SELECT RAISE(ABORT,'nonsequential budget version'); END;
CREATE TRIGGER budget_versions_no_update BEFORE UPDATE ON budget_versions BEGIN SELECT RAISE(ABORT,'append-only budget data'); END;
CREATE TRIGGER budget_versions_no_delete BEFORE DELETE ON budget_versions BEGIN SELECT RAISE(ABORT,'append-only budget data'); END;
CREATE TRIGGER budget_limits_no_update BEFORE UPDATE ON budget_limits BEGIN SELECT RAISE(ABORT,'append-only budget data'); END;
CREATE TRIGGER budget_limits_no_delete BEFORE DELETE ON budget_limits BEGIN SELECT RAISE(ABORT,'append-only budget data'); END;
