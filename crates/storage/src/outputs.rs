//! Step outputs (schema v9): small non-secret values a node prints for later
//! nodes, such as a port or a version. The caller guarantees a value holds no
//! secret; storage only bounds the size.

use crate::{Db, Result, StorageError};
use rusqlite::params;
use serde::Serialize;

pub const MAX_OUTPUT_KEY_LEN: usize = 32;
pub const MAX_OUTPUT_VALUE_LEN: usize = 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepOutput {
    pub run_id: String,
    pub node_id: String,
    pub key: String,
    pub value: String,
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StepOutput> {
    Ok(StepOutput {
        run_id: r.get(0)?,
        node_id: r.get(1)?,
        key: r.get(2)?,
        value: r.get(3)?,
    })
}

impl Db {
    /// Stores one output of a node in a run, replacing an earlier value of the
    /// same key. A key has 1 to 32 characters and a value at most 1024 bytes.
    pub fn put_step_output(
        &self,
        run_id: &str,
        node_id: &str,
        key: &str,
        value: &str,
    ) -> Result<()> {
        if key.is_empty() || key.chars().count() > MAX_OUTPUT_KEY_LEN {
            return Err(StorageError::Invalid(format!(
                "an output key needs 1 to {MAX_OUTPUT_KEY_LEN} characters"
            )));
        }
        if value.len() > MAX_OUTPUT_VALUE_LEN {
            return Err(StorageError::Invalid(format!(
                "an output value holds at most {MAX_OUTPUT_VALUE_LEN} bytes"
            )));
        }
        self.conn.execute(
            "INSERT INTO workflow_step_outputs(run_id, node_id, key, value) VALUES(?1, ?2, ?3, ?4) \
             ON CONFLICT(run_id, node_id, key) DO UPDATE SET value=excluded.value",
            params![run_id, node_id, key, value],
        )?;
        Ok(())
    }

    /// Every output of a run, by node then key.
    pub fn list_run_outputs(&self, run_id: &str) -> Result<Vec<StepOutput>> {
        let mut st = self.conn.prepare(
            "SELECT run_id, node_id, key, value FROM workflow_step_outputs WHERE run_id=?1 \
             ORDER BY node_id, key",
        )?;
        let rows = st
            .query_map([run_id], row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The outputs of one node in a run, by key.
    pub fn list_node_outputs(&self, run_id: &str, node_id: &str) -> Result<Vec<StepOutput>> {
        let mut st = self.conn.prepare(
            "SELECT run_id, node_id, key, value FROM workflow_step_outputs \
             WHERE run_id=?1 AND node_id=?2 ORDER BY key",
        )?;
        let rows = st
            .query_map(params![run_id, node_id], row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_OUTPUT_KEY_LEN, MAX_OUTPUT_VALUE_LEN};
    use crate::{Db, RunStart};
    use serde_json::json;

    fn run(db: &mut Db) -> String {
        let wf = db
            .save_workflow(&crate::WorkflowSave {
                id: None,
                name: "x".into(),
                graph: json!({}),
            })
            .unwrap();
        db.start_workflow_run(
            &RunStart {
                workflow_id: &wf.id,
                mode: "full",
                parent_run_id: None,
                summary: &json!({}),
                graph_snapshot: None,
                graph_sha256: None,
            },
            &[("n1", "a.b")],
        )
        .unwrap()
    }

    #[test]
    fn an_output_put_twice_keeps_the_latest_value() {
        let mut db = Db::open_in_memory().unwrap();
        let id = run(&mut db);
        db.put_step_output(&id, "n1", "port", "22").unwrap();
        db.put_step_output(&id, "n1", "port", "2222").unwrap();
        db.put_step_output(&id, "n1", "user", "deploy").unwrap();
        db.put_step_output(&id, "n2", "port", "80").unwrap();
        let of_node = db.list_node_outputs(&id, "n1").unwrap();
        let pairs: Vec<_> = of_node.iter().map(|o| (&o.key[..], &o.value[..])).collect();
        assert_eq!(pairs, [("port", "2222"), ("user", "deploy")]);
        assert_eq!(db.list_run_outputs(&id).unwrap().len(), 3);
        assert!(db.list_node_outputs(&id, "n3").unwrap().is_empty());
    }

    #[test]
    fn outputs_refuse_a_long_key_a_long_value_and_an_unknown_run() {
        let mut db = Db::open_in_memory().unwrap();
        let id = run(&mut db);
        let key = "k".repeat(MAX_OUTPUT_KEY_LEN);
        let value = "v".repeat(MAX_OUTPUT_VALUE_LEN);
        db.put_step_output(&id, "n1", &key, &value).unwrap();
        assert!(db
            .put_step_output(&id, "n1", &format!("{key}k"), "1")
            .is_err());
        assert!(db.put_step_output(&id, "n1", "", "1").is_err());
        assert!(db
            .put_step_output(&id, "n1", "k", &format!("{value}v"))
            .is_err());
        assert!(db.put_step_output("run-missing", "n1", "k", "1").is_err());
        assert_eq!(db.list_run_outputs(&id).unwrap().len(), 1);
    }

    #[test]
    fn outputs_go_with_their_run() {
        let mut db = Db::open_in_memory().unwrap();
        let id = run(&mut db);
        db.put_step_output(&id, "n1", "port", "22").unwrap();
        db.conn
            .execute("DELETE FROM workflow_runs WHERE id=?1", [&id])
            .unwrap();
        assert!(db.list_run_outputs(&id).unwrap().is_empty());
    }
}
