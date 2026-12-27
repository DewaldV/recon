-- Old pending transfers may already have reached Monzo. Missing transaction
-- history cannot establish otherwise. New transfers explicitly start at zero.
ALTER TABLE transfers ADD COLUMN submitted INTEGER NOT NULL DEFAULT 1 CHECK(submitted IN (0,1));
