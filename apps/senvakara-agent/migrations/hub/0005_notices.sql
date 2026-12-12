-- Hub store, schema 5 (ADR-057): the hub runs as its own service and user
-- and cannot write the agent's event log. Incident and issue notices wait
-- here until the agent collects them with hub.notices.since; seq is that
-- method's cursor. A notice the agent has stored is deleted, and at most
-- the newest 10,000 are kept.
CREATE TABLE notices (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    kind TEXT NOT NULL,
    body TEXT NOT NULL
);
