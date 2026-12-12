//! Rules, seeds and states: defaults given once, a removed default stays
//! removed, an edited rule survives a restart, and deleting an app, a
//! component or a host takes its rules, seeds and states with it.

use crate::{ComponentSave, Db, HostUpsert, Protocol, RuleSave, SshAuth};

mod inbox;

fn component(db: &mut Db, app: &str, host: Option<&str>, locator: &str) -> String {
    db.add_components(&[ComponentSave {
        app_id: app.into(),
        name: locator.into(),
        kind: if host.is_some() {
            "service.systemd"
        } else {
            "provider_deployment"
        }
        .into(),
        host_id: host.map(str::to_string),
        locator: locator.into(),
        sources: vec![if host.is_some() {
            "agentless"
        } else {
            "provider"
        }
        .into()],
    }])
    .unwrap()
    .remove(0)
    .id
}

fn host(db: &mut Db) -> String {
    db.create_host(&HostUpsert {
        display_name: "web".into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address: "192.0.2.40".into(),
        port: 22,
        username: "deploy".into(),
        auth: SshAuth::Agent,
        group_name: None,
        tags: Vec::new(),
        startup_snippet: None,
    })
    .unwrap()
    .id
}

fn default(app: &str, component: Option<&str>, host: Option<&str>, key: &str) -> RuleSave {
    let subject = component.or(host).unwrap();
    RuleSave {
        id: format!("default.{key}.component:{subject}.{app}"),
        app_id: app.into(),
        component_id: component.map(str::to_string),
        host_id: host.map(str::to_string),
        default_key: Some(key.into()),
        version: 1,
        muted_until_ms: None,
        rule_json: format!("{{\"key\":\"{key}\"}}"),
    }
}

#[test]
fn defaults_are_given_once_and_a_removed_one_stays_removed() {
    let mut db = Db::open_in_memory().unwrap();
    let app = db.create_app("Shop").unwrap().id;
    let site = component(&mut db, &app, None, "vercel:prj_1");
    let defaults = [default(&app, Some(&site), None, "failed_deploy")];
    assert_eq!(db.seed_rules(&site, &defaults).unwrap().len(), 1);
    assert!(db.seed_rules(&site, &defaults).unwrap().is_empty());
    assert_eq!(db.list_rules(Some(&app)).unwrap().len(), 1);

    let id = defaults[0].id.clone();
    db.delete_rule(&id).unwrap();
    assert!(db.seed_rules(&site, &defaults).unwrap().is_empty());
    assert!(db.list_rules(None).unwrap().is_empty());
    let seeds = db.rule_seeds(&app).unwrap();
    assert!(seeds[0].removed);
    assert_eq!(seeds[0].rule_id, id);

    let back = db.restore_rule(&defaults[0]).unwrap();
    assert_eq!(back.origin, "default");
    assert!(!db.rule_seeds(&app).unwrap()[0].removed);
}

#[test]
fn an_edited_rule_and_its_state_survive_a_restart() {
    let dir = std::env::temp_dir().join(format!("svk-rules-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let id = {
        let mut db = Db::open(&path).unwrap();
        let app = db.create_app("Shop").unwrap().id;
        let site = component(&mut db, &app, None, "vercel:prj_1");
        let mut save = default(&app, Some(&site), None, "failed_deploy");
        db.seed_rules(&site, std::slice::from_ref(&save)).unwrap();
        save.version = 2;
        save.muted_until_ms = Some(5_000);
        save.rule_json = "{\"edited\":true}".into();
        db.update_rule(&save).unwrap();
        db.save_rule_state(&save.id, &site, "{\"phase\":\"ok\"}")
            .unwrap();
        db.save_rule_state(&save.id, &site, "{\"phase\":\"firing\"}")
            .unwrap();
        save.id
    };
    let db = Db::open(&path).unwrap();
    let rule = db.get_rule(&id).unwrap();
    assert_eq!(rule.version, 2);
    assert_eq!(rule.muted_until_ms, Some(5_000));
    assert_eq!(rule.rule_json, "{\"edited\":true}");
    let states = db.rule_states().unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].state_json, "{\"phase\":\"firing\"}");
    drop(db);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn deleting_an_app_a_component_or_a_host_takes_its_rules_along() {
    let mut db = Db::open_in_memory().unwrap();
    let shop = db.create_app("Shop").unwrap().id;
    let blog = db.create_app("Blog").unwrap().id;
    let web = host(&mut db);
    let site = component(&mut db, &shop, None, "vercel:prj_1");
    let unit = component(&mut db, &shop, Some(&web), "nginx.service");
    let blog_site = component(&mut db, &blog, None, "vercel:prj_2");
    for (subject, save) in [
        (&site, default(&shop, Some(&site), None, "failed_deploy")),
        (&unit, default(&shop, Some(&unit), None, "service_down")),
        (&web, default(&shop, None, Some(&web), "disk_nearly_full")),
        (
            &blog_site,
            default(&blog, Some(&blog_site), None, "failed_deploy"),
        ),
    ] {
        db.seed_rules(subject, std::slice::from_ref(&save)).unwrap();
        db.save_rule_state(&save.id, subject, "{}").unwrap();
    }
    assert_eq!(db.list_rules(None).unwrap().len(), 4);

    db.delete_component(&site).unwrap();
    assert_eq!(db.list_rules(Some(&shop)).unwrap().len(), 2);
    db.delete_host(&web).unwrap();
    assert!(db.list_rules(Some(&shop)).unwrap().is_empty());
    assert!(db.rule_seeds(&shop).unwrap().is_empty());
    db.delete_app(&blog).unwrap();
    assert!(db.list_rules(None).unwrap().is_empty());
    assert!(db.rule_states().unwrap().is_empty());
}

#[test]
fn bad_rules_are_refused_and_a_state_of_a_gone_rule_is_skipped() {
    let mut db = Db::open_in_memory().unwrap();
    let app = db.create_app("Shop").unwrap().id;
    let site = component(&mut db, &app, None, "vercel:prj_1");
    let mut save = default(&app, Some(&site), None, "failed_deploy");
    save.host_id = Some("host-1".into());
    assert!(db.seed_rules(&site, &[save.clone()]).is_err());
    save.host_id = None;
    save.rule_json = String::new();
    assert!(db.add_rule(&save).is_err());
    save.default_key = None;
    save.rule_json = "{}".into();
    assert!(db.seed_rules(&site, &[save.clone()]).is_err());
    assert_eq!(db.add_rule(&save).unwrap().origin, "user");
    db.save_rule_state("no-such-rule", &site, "{}").unwrap();
    assert!(db.rule_states().unwrap().is_empty());
}
