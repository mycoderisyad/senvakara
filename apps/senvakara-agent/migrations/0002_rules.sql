-- Agent store, schema 2 (MON-IMPL-37): the rules the desktop pushed and
-- their states, so a restart continues where it stopped.

-- The whole rule set as the desktop sent it (JSON list of
-- protocol::HostRule), with its version; one row.
CREATE TABLE rule_set (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL,
    body TEXT NOT NULL
);

-- The state of one rule for one subject (JSON of rules::RuleState).
CREATE TABLE rule_states (
    rule TEXT NOT NULL,
    subject TEXT NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (rule, subject)
) WITHOUT ROWID;
