//! Check 11: a secret setting is masked in every form a script prints it in,
//! in the step log the API returns and in the log file on disk.
//!
//! No bundled module with a secret setting runs without root, and custom
//! scripts have no secret setting, so the probe uses the smallest one
//! (Valkey: one optional secret, `password`) with all three of its scripts
//! replaced by node-level overrides that only echo. The module's own scripts
//! never run. It needs a Debian or Ubuntu test host and a sudo password.

use anyhow::{bail, Context, Result};
use senvakara_app::{RunMode, RunStatus, Secret, StepStatus};
use serde_json::json;

use crate::forms;
use crate::graphs::{grant_all, graph, node};
use crate::history::read_log;
use crate::lab::Lab;

const MODULE: &str = "database.valkey";

/// Prints the secret (`SV_PASSWORD`) raw, as base64 alone and inside a longer
/// text, percent-encoded, as hex and inside a JSON string. Touches nothing.
const PRINT_FORMS: &str = r##"s="$SV_PASSWORD"
pct() {
  local str="$1" i c out=""
  for ((i = 0; i < ${#str}; i++)); do
    c="${str:i:1}"
    case "$c" in
      [[:alnum:]._~-]) out+="$c" ;;
      *) out+=$(printf '%%%02X' "'$c") ;;
    esac
  done
  printf '%s' "$out"
}
j=${s//\\/\\\\}
j=${j//\"/\\\"}
echo "raw: $s"
echo "base64: $(printf '%s' "$s" | base64 -w0)"
echo "base64 in text: $(printf 'xx%s' "$s" | base64 -w0)"
echo "percent: $(pct "$s")"
echo "hex: $(printf '%s' "$s" | od -An -tx1 | tr -d ' \n')"
echo "json: {\"password\":\"$j\"}"
echo "forms printed"
"##;

/// Everything in the run's folder under the scratch data folder, as text.
fn raw_log(lab: &Lab, run_id: &str) -> Result<String> {
    let dir = lab.app.paths.data_dir.join("runs").join(run_id);
    let mut text = String::new();
    for entry in std::fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
        text.push_str(&String::from_utf8_lossy(&std::fs::read(entry?.path())?));
    }
    Ok(text)
}

pub(crate) fn redaction(lab: &mut Lab) -> Result<()> {
    let Some(host) = lab.host_with_os(|id| matches!(id, "debian" | "ubuntu"))? else {
        lab.checks
            .skip("no Debian or Ubuntu test host (the only systems a secret module supports)");
        return Ok(());
    };
    let value = forms::random_secret();
    let reference = lab
        .backend
        .block_on(lab.app.workflow_secret_put(Secret::new(value.clone())))?;
    let result = on_real_run(lab, host, &value, &reference);
    // Whatever happened above, the secret does not stay in Credential Manager.
    let deleted = lab
        .backend
        .block_on(lab.app.workflow_secret_delete(reference.clone()));
    let gone = lab
        .app
        .state
        .secrets
        .as_ref()
        .is_some_and(|store| matches!(store.get(&reference), Ok(None)));
    lab.checks.check(
        deleted.is_ok() && gone,
        "the throw-away secret is deleted from Credential Manager again",
    );
    result
}

fn on_real_run(lab: &mut Lab, host: usize, value: &str, reference: &str) -> Result<()> {
    let mut v = node("v", MODULE);
    v.params.insert("password".into(), json!(reference));
    // Up to date once the apply has run: the engine checks again after it.
    v.scripts.insert(
        "check.sh".into(),
        "[ -f /tmp/sv-prod-probe/redact-done ] && exit 0 || exit 10\n".into(),
    );
    v.scripts.insert(
        "apply.sh".into(),
        format!(
            "{PRINT_FORMS}\nmkdir -p /tmp/sv-prod-probe && touch /tmp/sv-prod-probe/redact-done\n"
        ),
    );
    v.scripts.insert(
        "health.sh".into(),
        "echo 'SV_HEALTH running probe'\n".into(),
    );
    let mut wf = graph(&[lab.hosts[host].as_str()], vec![(0, v)], Vec::new());
    grant_all(&mut wf);
    let id = lab.save("probe redaction", &wf)?;
    let sudo = lab.sudo_secret(host);

    let report = lab.preflight(&id, RunMode::Full, Some(sudo.clone()))?;
    if !report.can_run {
        for item in &report.items {
            println!("    {:?} {}: {}", item.level, item.code, item.message);
        }
        lab.checks
            .skip("preflight blocks the run on this host, so nothing was run");
        return Ok(());
    }
    let out = lab.run_as(&id, RunMode::Full, None, Some(sudo))?;
    lab.checks.check(
        out.status == RunStatus::Succeeded && out.status_of("v") == Some(StepStatus::Succeeded),
        "the run with the echo-only scripts succeeded",
    );
    let detail = lab.app.workflow_run_detail(&out.run_id)?;
    let Some(ordinal) = detail
        .steps
        .iter()
        .find(|s| s.node_id.as_deref() == Some("v"))
        .map(|s| s.ordinal)
    else {
        bail!("the run has no step for the node");
    };

    let shapes = forms::variants(value);
    let names: Vec<&str> = shapes.iter().map(|(name, _)| *name).collect();
    println!("    looked for {} forms: {}", names.len(), names.join("; "));
    let (api_log, _) = read_log(lab, &out.run_id, ordinal, 256 * 1024)?;
    let files = raw_log(lab, &out.run_id)?;
    for (source, text) in [("workflow_run_log", &api_log), ("the raw log file", &files)] {
        let leaked: Vec<&str> = shapes
            .iter()
            .filter(|(_, form)| text.contains(form.as_str()))
            .map(|(name, _)| *name)
            .collect();
        lab.checks.check(
            text.contains("forms printed"),
            format!("{source} holds the whole output of the script"),
        );
        lab.checks.check(
            leaked.is_empty(),
            format!("{source} holds no form of the secret (leaked: {leaked:?})"),
        );
        lab.checks.check(
            text.contains("[secret]"),
            format!("{source} shows [secret] where it was"),
        );
    }
    Ok(())
}
