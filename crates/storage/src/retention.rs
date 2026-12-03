//! Run retention (schema v9): old runs are deleted so the history stays
//! bounded. The caller deletes the log folders of the returned run ids.

use crate::{Db, Result};
use rusqlite::params;

impl Db {
    /// Deletes the runs that are none of: among the newest `keep_per_workflow`
    /// of their workflow, younger than `keep_days` days, or `running`. Runs
    /// without a workflow (legacy recipe runs) count as one workflow. Steps and
    /// outputs go with their run; runs that named a deleted run as parent keep
    /// existing. Returns the deleted run ids.
    pub fn prune_runs(&self, keep_per_workflow: usize, keep_days: u32) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "DELETE FROM workflow_runs WHERE id IN ( \
                 SELECT id FROM ( \
                     SELECT id, status, created_at, ROW_NUMBER() OVER ( \
                         PARTITION BY workflow_id ORDER BY created_at DESC, rowid DESC) AS newest \
                     FROM workflow_runs) \
                 WHERE newest > ?1 AND status <> 'running' \
                   AND created_at < strftime('%Y-%m-%dT%H:%M:%fZ','now', ?2)) \
             RETURNING id",
        )?;
        let ids = st
            .query_map(
                params![keep_per_workflow as i64, format!("-{keep_days} days")],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(ids)
    }
}

#[cfg(test)]
mod tests {
    use crate::Db;
    use std::collections::BTreeSet;

    fn insert(db: &Db, id: &str, workflow: Option<&str>, status: &str, days_old: u32) {
        db.conn
            .execute(
                "INSERT INTO workflow_runs(id, workflow_id, status, created_at) VALUES(?1, ?2, ?3, \
                 strftime('%Y-%m-%dT%H:%M:%fZ','now', ?4))",
                rusqlite::params![id, workflow, status, format!("-{days_old} days")],
            )
            .unwrap();
    }

    fn workflow(db: &Db, name: &str) -> String {
        db.save_workflow(&crate::WorkflowSave {
            id: None,
            name: name.into(),
            graph: serde_json::json!({}),
        })
        .unwrap()
        .id
    }

    fn left(db: &Db) -> BTreeSet<String> {
        let mut st = db.conn.prepare("SELECT id FROM workflow_runs").unwrap();
        let ids = st
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        ids
    }

    #[test]
    fn retention_keeps_the_newest_runs_and_the_young_ones() {
        let db = Db::open_in_memory().unwrap();
        let a = workflow(&db, "a");
        let b = workflow(&db, "b");
        // Workflow a: ages 100, 95, 91 (old) and 10, 1 (young), newest keep is 2.
        for (id, days) in [
            ("a100", 100),
            ("a95", 95),
            ("a91", 91),
            ("a10", 10),
            ("a1", 1),
        ] {
            insert(&db, id, Some(&a), "succeeded", days);
        }
        // Workflow b: two old runs only, newest keep is 2.
        insert(&db, "b200", Some(&b), "failed", 200);
        insert(&db, "b150", Some(&b), "failed", 150);

        let mut gone = db.prune_runs(2, 90).unwrap();
        gone.sort();
        assert_eq!(gone, ["a100", "a91", "a95"]);
        let kept: BTreeSet<String> = ["a10", "a1", "b200", "b150"].map(String::from).into();
        assert_eq!(left(&db), kept);
    }

    #[test]
    fn retention_never_removes_a_running_run() {
        let db = Db::open_in_memory().unwrap();
        let a = workflow(&db, "a");
        insert(&db, "stuck", Some(&a), "running", 500);
        for i in 0..4 {
            insert(&db, &format!("old{i}"), Some(&a), "cancelled", 400 - i);
        }
        let gone = db.prune_runs(0, 0).unwrap();
        assert_eq!(gone.len(), 4);
        assert!(!gone.contains(&"stuck".to_string()));
        assert_eq!(left(&db), BTreeSet::from(["stuck".to_string()]));
    }

    #[test]
    fn legacy_runs_without_a_workflow_share_one_bucket() {
        let db = Db::open_in_memory().unwrap();
        let a = workflow(&db, "a");
        insert(&db, "r1", None, "succeeded", 300);
        insert(&db, "r2", None, "succeeded", 200);
        insert(&db, "r3", None, "succeeded", 100);
        insert(&db, "w1", Some(&a), "succeeded", 400);
        let mut gone = db.prune_runs(1, 30).unwrap();
        gone.sort();
        assert_eq!(gone, ["r1", "r2"]);
        assert!(left(&db).contains("w1"));
    }

    #[test]
    fn pruned_runs_take_their_steps_and_leave_children_orphaned_not_deleted() {
        let mut db = Db::open_in_memory().unwrap();
        let a = workflow(&db, "a");
        let parent = db
            .create_workflow_run(&a, &serde_json::json!({}), &[("n1", "m.x")])
            .unwrap();
        db.conn
            .execute(
                "UPDATE workflow_runs SET status='failed', created_at='2020-01-01T00:00:00.000Z' WHERE id=?1",
                [&parent],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO workflow_runs(id, workflow_id, status, parent_run_id) VALUES('child', ?1, 'succeeded', ?2)",
                [&a, &parent],
            )
            .unwrap();
        assert_eq!(db.prune_runs(1, 30).unwrap(), std::slice::from_ref(&parent));
        let steps: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM workflow_steps", [], |r| r.get(0))
            .unwrap();
        assert_eq!(steps, 0);
        let parent_of_child: Option<String> = db
            .conn
            .query_row(
                "SELECT parent_run_id FROM workflow_runs WHERE id='child'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(parent_of_child, None);
    }
}
