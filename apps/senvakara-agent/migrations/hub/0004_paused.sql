-- Hub store, schema 4: a check the user paused (CheckSpec.paused). The
-- hub neither runs nor judges a paused check and reports no signal for
-- it; its state and history stay. This column is the only place the flag
-- is kept: the spec JSON is stored without it.
ALTER TABLE checks ADD COLUMN paused INTEGER NOT NULL DEFAULT 0;
