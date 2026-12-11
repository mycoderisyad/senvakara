use super::*;

const ID: &str = "4f1c2b3a9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e3f2a";

fn allowed(target: &str) -> String {
    match decide("GET", target) {
        Decision::Allowed(upstream) => upstream.target().to_string(),
        Decision::Refused(why) => panic!("{target} was refused: {why}"),
    }
}

fn refused(method: &str, target: &str) -> Refusal {
    match decide(method, target) {
        Decision::Refused(why) => why,
        Decision::Allowed(upstream) => {
            panic!("{method} {target} was allowed as {}", upstream.target())
        }
    }
}

#[test]
fn every_allowed_path_passes_and_is_forwarded_as_rebuilt() {
    let events = "/events?since=1765440000&filters=%7B%22type%22%3A%5B%22container%22%5D%2C%22event%22%3A%5B%22start%22%2C%22die%22%5D%7D";
    let cases = [
        ("/containers/json", "/containers/json".to_string()),
        ("/containers/json?all=1&limit=50", "/containers/json?all=1&limit=50".into()),
        ("/v1.47/containers/json?all=true", "/v1.47/containers/json?all=true".into()),
        (
            &format!("/containers/{ID}/logs?stdout=1&stderr=1&tail=200&since=1765440000.5"),
            format!("/containers/{ID}/logs?stdout=1&stderr=1&tail=200&since=1765440000.5"),
        ),
        (
            "/containers/app-web-1/logs?follow=1&timestamps=1&tail=all",
            "/containers/app-web-1/logs?follow=1&timestamps=1&tail=all".into(),
        ),
        ("/containers/abcdef012345/stats?stream=0&one-shot=1", "/containers/abcdef012345/stats?stream=0&one-shot=1".into()),
        ("/containers/web/stats?stream=1", "/containers/web/stats?stream=1".into()),
        (
            events,
            "/events?since=1765440000&filters=%7B%22event%22%3A%5B%22start%22%2C%22die%22%5D%2C%22type%22%3A%5B%22container%22%5D%7D".into(),
        ),
    ];
    for (target, forwarded) in cases {
        assert_eq!(allowed(target), forwarded, "{target}");
    }
}

#[test]
fn the_upstream_request_carries_none_of_the_clients_headers() {
    let Decision::Allowed(upstream) = decide("GET", "/containers/json") else {
        panic!("refused");
    };
    assert_eq!(
        upstream.request(),
        "GET /containers/json HTTP/1.1\r\nHost: docker\r\n\
         User-Agent: senvakara-docker-gate\r\nConnection: close\r\n\r\n"
    );
}

#[test]
fn any_method_but_get_is_refused() {
    for method in [
        "POST", "PUT", "DELETE", "HEAD", "OPTIONS", "PATCH", "get", "",
    ] {
        assert_eq!(refused(method, "/containers/json"), Refusal::Method);
    }
}

#[test]
fn inspect_export_archive_exec_and_every_other_path_are_refused() {
    for target in [
        format!("/containers/{ID}/json"),
        format!("/containers/{ID}/export"),
        format!("/containers/{ID}/archive?path=/etc"),
        format!("/containers/{ID}/exec"),
        format!("/containers/{ID}/attach/ws"),
        format!("/containers/{ID}/top"),
        format!("/containers/{ID}/changes"),
        format!("/v1.47/containers/{ID}/json"),
        "/info".into(),
        "/version".into(),
        "/_ping".into(),
        "/images/json".into(),
        "/images/alpine/get".into(),
        "/secrets".into(),
        "/configs".into(),
        "/swarm/unlockkey".into(),
        "/containers".into(),
        "/containers/json/".into(),
        "/".into(),
        "/v1/containers/json".into(),
        "/v1.47".into(),
        format!("/containers/{ID}/logs/extra"),
    ] {
        assert!(
            matches!(decide("GET", &target), Decision::Refused(_)),
            "{target}"
        );
    }
}

#[test]
fn traversal_encoded_slashes_and_odd_targets_are_refused() {
    for target in [
        "/containers/json/../abcdef012345/json",
        "/containers/../containers/json",
        "/containers//json",
        "/containers%2Fjson",
        "/containers/abc%2F..%2Fjson/logs",
        "/containers/%61bcdef012345/logs",
        "containers/json",
        "http://docker/containers/json",
        "/containers/json#x",
        "/containers\\json",
        "/containers/json?all=1 HTTP/1.1",
        "/containers/json\u{0}",
        "/containers/jsön",
        "/containers/-rm/logs",
        "/containers/a/logs",
        "/containers/web.1:x/logs",
    ] {
        assert!(
            matches!(decide("GET", target), Decision::Refused(_)),
            "{target}"
        );
    }
    assert!(matches!(
        decide("GET", &format!("/{}", "a".repeat(3000))),
        Decision::Refused(Refusal::Target(_))
    ));
}

#[test]
fn unknown_repeated_or_malformed_query_parameters_are_refused() {
    for target in [
        "/containers/json?size=1",
        "/containers/json?filters=%7B%7D",
        "/containers/json?all=1&all=0",
        "/containers/json?all",
        "/containers/json?all=yes",
        "/containers/json?limit=-1",
        "/containers/json?limit=99999999",
        "/containers/json?All=1",
        "/containers/json?all=1+1",
        "/containers/json?all=%zz",
        "/containers/json?all=%0a",
        "/containers/web/logs?tail=lots",
        "/containers/web/logs?since=yesterday",
        "/containers/web/logs?until=1.2.3",
        "/containers/web/logs?details=1",
        "/containers/web/stats?stream=maybe",
        "/containers/web/stats?all=1",
        "/events",
        "/events?since=1765440000",
    ] {
        assert!(
            matches!(decide("GET", target), Decision::Refused(_)),
            "{target}"
        );
    }
}

#[test]
fn events_are_limited_to_known_container_events() {
    let target = |filters: &str| {
        let mut encoded = String::new();
        for b in filters.bytes() {
            encoded.push_str(&format!("%{b:02X}"));
        }
        format!("/events?filters={encoded}")
    };
    let ok = [
        r#"{"type":["container"],"event":["start","die","health_status"]}"#,
        r#"{"type":["container"],"event":["oom"],"container":["web","abcdef012345"]}"#,
    ];
    for filters in ok {
        assert!(
            matches!(decide("GET", &target(filters)), Decision::Allowed(_)),
            "{filters}"
        );
    }
    let bad = [
        r#"{"event":["start"]}"#,
        r#"{"type":["container"]}"#,
        r#"{"type":["container","image"],"event":["start"]}"#,
        r#"{"type":["image"],"event":["pull"]}"#,
        r#"{"type":["container"],"event":["exec_start"]}"#,
        r#"{"type":["container"],"event":["start"],"label":["a=b"]}"#,
        r#"{"type":{"container":true},"event":["start"]}"#,
        r#"{"type":["container"],"event":[]}"#,
        r#"{"type":["container"],"event":["start"],"container":["-x"]}"#,
        r#"["type"]"#,
        "not json",
    ];
    for filters in bad {
        assert!(
            matches!(decide("GET", &target(filters)), Decision::Refused(_)),
            "{filters}"
        );
    }
}

#[test]
fn every_listed_event_is_a_container_event_and_never_exec() {
    assert!(EVENTS.iter().all(|e| !e.starts_with("exec")));
    assert!(!EVENTS.contains(&"attach") && !EVENTS.contains(&"export"));
}

#[test]
fn a_plain_head_gives_its_method_and_target() {
    let head =
        parse_head(b"GET /containers/json HTTP/1.1\r\nHost: localhost\r\nUser-Agent: x\r\n\r\n");
    assert_eq!(
        head,
        Ok(Head {
            method: "GET".into(),
            target: "/containers/json".into()
        })
    );
    assert!(parse_head(b"GET /events HTTP/1.0\r\n\r\n").is_ok());
}

#[test]
fn smuggling_and_malformed_heads_are_refused() {
    let heads: [&[u8]; 18] = [
        b"GET /containers/json HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 0\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\ntransfer-encoding : chunked\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nUpgrade: tcp\r\nConnection: Upgrade\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nConnection: Upgrade\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nExpect: 100-continue\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nX: a\r\n b\r\n\r\n",
        b"GET /containers/json HTTP/1.1\nHost: a\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nHost: a\rb\r\n\r\n",
        b"GET  /containers/json HTTP/1.1\r\n\r\n",
        b"GET /containers/json HTTP/2\r\n\r\n",
        b"GET /containers/json\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nNo colon\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\n\r\nGET /info HTTP/1.1\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\nX: \x01\r\n\r\n",
        b"GET /containers/json HTTP/1.1\r\n",
    ];
    for head in heads {
        assert!(
            parse_head(head).is_err(),
            "{}",
            String::from_utf8_lossy(head)
        );
    }
}

#[test]
fn a_head_above_the_caps_is_refused() {
    let mut long = b"GET /containers/json HTTP/1.1\r\n".to_vec();
    long.extend_from_slice(format!("X: {}\r\n\r\n", "a".repeat(MAX_HEAD)).as_bytes());
    assert_eq!(parse_head(&long), Err(HeadError::TooLong));
    let mut many = b"GET /containers/json HTTP/1.1\r\n".to_vec();
    for n in 0..=MAX_HEADERS {
        many.extend_from_slice(format!("X-{n}: a\r\n").as_bytes());
    }
    many.extend_from_slice(b"\r\n");
    assert!(parse_head(&many).is_err());
}
