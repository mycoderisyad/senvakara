//! The hub record: one hub, its address and settings kept, links to web
//! endpoints only, everything gone with the hub host, the component or a
//! change of hub, and bad input refused.

use super::*;
use crate::{ComponentSave, HostUpsert, Protocol, SshAuth};

fn host(db: &mut Db, name: &str) -> String {
    db.create_host(&HostUpsert {
        display_name: name.into(),
        os_family: "linux".into(),
        protocol: Protocol::Ssh,
        address: "192.0.2.50".into(),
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

fn component(db: &mut Db, kind: &str, locator: &str) -> String {
    let app = db.create_app(&format!("App {kind}")).unwrap();
    db.add_components(&[ComponentSave {
        app_id: app.id,
        name: "site".into(),
        kind: kind.into(),
        host_id: None,
        locator: locator.into(),
        sources: vec!["hub".into()],
    }])
    .unwrap()
    .remove(0)
    .id
}

#[test]
fn the_hub_keeps_its_address_settings_and_links_until_another_host_is_chosen() {
    let mut db = Db::open_in_memory().unwrap();
    assert_eq!(db.hub_record().unwrap(), None);
    let a = host(&mut db, "hub-a");
    let b = host(&mut db, "hub-b");
    let site = component(&mut db, "web_endpoint", "https://shop.example.org");
    db.save_hub(&a, 10).unwrap();
    db.save_hub_public_url(Some("https://hub.example.org"))
        .unwrap();
    db.save_hub_options(r#"{"uptime_checks":true}"#).unwrap();
    db.link_hub_check("site-http", Some(&site)).unwrap();
    db.link_hub_check("site-tls", Some(&site)).unwrap();
    // Choosing the same host again changes nothing.
    db.save_hub(&a, 99).unwrap();
    let hub = db.hub_record().unwrap().unwrap();
    assert_eq!(hub.chosen_ms, 10);
    assert_eq!(hub.public_url.as_deref(), Some("https://hub.example.org"));
    assert_eq!(db.hub_check_links().unwrap().len(), 2);
    db.link_hub_check("site-tls", None).unwrap();
    assert_eq!(db.hub_check_links().unwrap()[0].check_id, "site-http");

    db.save_hub(&b, 20).unwrap();
    let hub = db.hub_record().unwrap().unwrap();
    assert_eq!((hub.host_id.as_str(), hub.chosen_ms), (b.as_str(), 20));
    assert_eq!((hub.public_url, hub.options_json), (None, None));
    assert!(db.hub_check_links().unwrap().is_empty());
}

#[test]
fn links_go_with_the_component_and_the_hub_with_its_host() {
    let mut db = Db::open_in_memory().unwrap();
    let a = host(&mut db, "hub-a");
    let site = component(&mut db, "web_endpoint", "https://shop.example.org");
    db.save_hub(&a, 1).unwrap();
    db.link_hub_check("site", Some(&site)).unwrap();
    db.delete_component(&site).unwrap();
    assert!(db.hub_check_links().unwrap().is_empty());
    let other = component(&mut db, "web_endpoint", "https://blog.example.org");
    db.link_hub_check("blog", Some(&other)).unwrap();
    db.delete_host(&a).unwrap();
    assert_eq!(db.hub_record().unwrap(), None);
    assert!(db.hub_check_links().unwrap().is_empty());
}

#[test]
fn bad_input_is_refused_before_anything_is_written() {
    let mut db = Db::open_in_memory().unwrap();
    assert!(db.save_hub("no-such-host", 1).is_err());
    assert!(db.save_hub_public_url(Some("https://x.example")).is_err());
    let a = host(&mut db, "hub-a");
    let site = component(&mut db, "web_endpoint", "https://shop.example.org");
    let project = component(&mut db, "error_project", "3");
    assert!(
        db.link_hub_check("site", Some(&site)).is_err(),
        "no hub yet"
    );
    db.save_hub(&a, 1).unwrap();
    for url in [
        "ftp://hub.example.org",
        "https://hub example.org",
        "hub.example.org",
    ] {
        assert!(db.save_hub_public_url(Some(url)).is_err(), "{url}");
    }
    let long = format!("https://{}", "a".repeat(MAX_HUB_URL_LEN));
    assert!(db.save_hub_public_url(Some(&long)).is_err());
    assert!(db.save_hub_options("").is_err());
    assert!(db
        .save_hub_options(&"x".repeat(MAX_HUB_OPTIONS_LEN + 1))
        .is_err());
    let long_id = "c".repeat(65);
    for id in ["", "a b", "a/b", long_id.as_str()] {
        assert!(db.link_hub_check(id, Some(&site)).is_err(), "{id}");
    }
    assert!(db.link_hub_check("errors", Some(&project)).is_err());
    assert!(db
        .link_hub_check("ghost", Some("no-such-component"))
        .is_err());
    assert!(db.hub_check_links().unwrap().is_empty());
    assert_eq!(db.hub_record().unwrap().unwrap().public_url, None);
}
