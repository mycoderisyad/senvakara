use super::*;

const DEVICE_CODE: &str = "3584d83530557fdd1f46af8289938c8ef79f9dc5";
const ACCESS: &str = "ghu_16C7e42F292c6912E7710c838347Ae178B4a";
const REFRESH: &str = "ghr_1B4a2e77838347a7E420ce178F2E7c6912E1";

fn response(status: u16, body: &str) -> crate::wire::Response {
    crate::wire::Response {
        status,
        headers: Vec::new(),
        body: body.as_bytes().to_vec(),
    }
}

fn device_body(uri: &str, user_code: &str, expires_in: u64, interval: u64) -> String {
    format!(
        r#"{{"device_code":"{DEVICE_CODE}","user_code":"{user_code}","verification_uri":"{uri}","expires_in":{expires_in},"interval":{interval}}}"#
    )
}

fn device(body: &str) -> Result<DeviceCode, Error> {
    parse_device_code(&response(200, body))
}

fn poll(body: &str, interval: u64) -> Result<Poll, Error> {
    parse_poll(&response(200, body), interval)
}

/// Fails the test when a secret shows up in `text`.
fn assert_no_secret(text: &str) {
    for secret in [DEVICE_CODE, ACCESS, REFRESH, "ghu_", "ghr_", "3584d835"] {
        assert!(!text.contains(secret), "a secret leaked: {text}");
    }
}

#[test]
fn the_requests_are_these_exact_form_bodies() {
    let start = device_code_request("Iv23li.Test_client-1");
    assert_eq!(start.url, "https://github.com/login/device/code");
    assert_eq!(start.form.as_str(), "client_id=Iv23li.Test_client-1");

    let next = poll_request("Iv23liTest", DEVICE_CODE);
    assert_eq!(next.url, "https://github.com/login/oauth/access_token");
    assert_eq!(
        next.form.as_str(),
        format!("client_id=Iv23liTest&device_code={DEVICE_CODE}&grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code")
    );

    let renew = refresh_request("Iv23liTest", "ghr_a+b/c=");
    assert_eq!(renew.url, "https://github.com/login/oauth/access_token");
    assert_eq!(
        renew.form.as_str(),
        "client_id=Iv23liTest&grant_type=refresh_token&refresh_token=ghr_a%2Bb%2Fc%3D"
    );
}

#[test]
fn a_request_debug_shows_the_body_length_but_not_the_body() {
    let text = format!("{:?}", poll_request("Iv23liTest", DEVICE_CODE));
    assert!(text.contains("bytes"), "{text}");
    assert_no_secret(&text);
    assert_no_secret(&format!("{:?}", refresh_request("Iv23liTest", REFRESH)));
}

#[test]
fn a_device_code_is_read_and_its_debug_hides_the_secret_half() {
    let code = device(&device_body(VERIFICATION_URI, "WDJB-MJHT", 900, 5)).unwrap();
    assert_eq!(code.user_code, "WDJB-MJHT");
    assert_eq!(code.verification_uri, "https://github.com/login/device");
    assert_eq!((code.expires_in_secs, code.interval_secs), (900, 5));
    assert_eq!(code.secret(), DEVICE_CODE);
    let text = format!("{code:?}");
    assert!(text.contains("WDJB-MJHT"), "{text}");
    assert_no_secret(&text);
}

#[test]
fn a_device_code_without_lifetimes_takes_the_documented_defaults() {
    let body = format!(
        r#"{{"device_code":"{DEVICE_CODE}","user_code":"AB12-CD34","verification_uri":"{VERIFICATION_URI}"}}"#
    );
    let code = device(&body).unwrap();
    assert_eq!((code.expires_in_secs, code.interval_secs), (900, 5));
}

#[test]
fn the_interval_and_lifetime_are_clamped() {
    let slow = device(&device_body(VERIFICATION_URI, "WDJB-MJHT", 86_400, 3600)).unwrap();
    assert_eq!((slow.expires_in_secs, slow.interval_secs), (1800, 60));
    let fast = device(&device_body(VERIFICATION_URI, "WDJB-MJHT", 600, 0)).unwrap();
    assert_eq!((fast.expires_in_secs, fast.interval_secs), (600, 5));
}

#[test]
fn a_verification_page_other_than_githubs_own_is_refused() {
    for uri in [
        "https://github.com.evil.example/login/device",
        "http://github.com/login/device",
        "https://github.com/login/device/extra",
        "https://github.com/login/device?next=https://evil.example",
        "https://github.com/login/device#x",
        "https://github.com/login/device/",
        "https://GITHUB.com/login/device",
        "https://evil.example/login/device",
        " https://github.com/login/device",
        "",
    ] {
        let error = device(&device_body(uri, "WDJB-MJHT", 900, 5)).unwrap_err();
        assert!(
            matches!(&error, Error::Unexpected { message, .. } if message.contains("other than")),
            "{uri:?} gave {error:?}"
        );
        assert!(!error.to_string().contains("evil"), "{error}");
    }
    let missing = format!(r#"{{"device_code":"{DEVICE_CODE}","user_code":"WDJB-MJHT"}}"#);
    assert!(matches!(device(&missing), Err(Error::Unexpected { .. })));
}

#[test]
fn a_malformed_user_code_is_refused() {
    for user_code in [
        "",
        "WDJBMJHT",
        "wdjb-mjht",
        "WDJB-MJH",
        "WDJB-MJHTX",
        "WDJB_MJHT",
        "WDJ--MJHT",
        "WDJB-MJ\u{c9}",
        "WDJB-MJHT\\n",
    ] {
        assert!(
            matches!(
                device(&device_body(VERIFICATION_URI, user_code, 900, 5)),
                Err(Error::Unexpected { .. })
            ),
            "{user_code:?} was accepted"
        );
    }
}

#[test]
fn a_device_code_that_is_not_token_shaped_is_refused() {
    let body = format!(
        r#"{{"device_code":"two words","user_code":"WDJB-MJHT","verification_uri":"{VERIFICATION_URI}"}}"#
    );
    assert!(matches!(device(&body), Err(Error::Unexpected { .. })));
}

#[test]
fn the_device_code_request_reports_a_disabled_flow_or_a_wrong_client_id() {
    assert_eq!(
        device(r#"{"error":"device_flow_disabled","error_description":"Device flow has not been enabled in the app's settings"}"#)
            .map(|_| ()),
        Err(Error::DeviceFlowDisabled)
    );
    assert_eq!(
        device(r#"{"error":"incorrect_client_credentials"}"#).map(|_| ()),
        Err(Error::BadClientId)
    );
    assert_eq!(
        parse_device_code(&response(
            400,
            r#"{"error":"incorrect_client_credentials"}"#
        ))
        .map(|_| ()),
        Err(Error::BadClientId)
    );
    assert!(matches!(
        parse_device_code(&response(404, "Not Found")),
        Err(Error::Unexpected { status: 404, .. })
    ));
}

#[test]
fn a_pending_poll_keeps_the_interval() {
    assert_eq!(
        poll(r#"{"error":"authorization_pending"}"#, 5),
        Ok(Poll::Pending { interval_secs: 5 })
    );
    assert_eq!(
        poll(r#"{"error":"authorization_pending"}"#, 0),
        Ok(Poll::Pending { interval_secs: 5 })
    );
}

#[test]
fn slow_down_adds_five_seconds_or_takes_githubs_larger_interval() {
    assert_eq!(
        poll(r#"{"error":"slow_down"}"#, 5),
        Ok(Poll::Pending { interval_secs: 10 })
    );
    assert_eq!(
        poll(r#"{"error":"slow_down","interval":10}"#, 10),
        Ok(Poll::Pending { interval_secs: 15 })
    );
    assert_eq!(
        poll(r#"{"error":"slow_down","interval":25}"#, 10),
        Ok(Poll::Pending { interval_secs: 25 })
    );
    assert_eq!(
        poll(r#"{"error":"slow_down","interval":600}"#, 10),
        Ok(Poll::Pending { interval_secs: 60 })
    );
    assert_eq!(
        poll(r#"{"error":"slow_down"}"#, 60),
        Ok(Poll::Pending { interval_secs: 60 })
    );
}

#[test]
fn every_polling_error_code_maps_to_its_error() {
    for (code, expected) in [
        ("expired_token", Error::CodeExpired),
        ("token_expired", Error::CodeExpired),
        ("incorrect_device_code", Error::CodeExpired),
        ("bad_verification_code", Error::CodeExpired),
        ("access_denied", Error::AccessDenied),
        ("device_flow_disabled", Error::DeviceFlowDisabled),
        ("incorrect_client_credentials", Error::BadClientId),
    ] {
        let body = format!(r#"{{"error":"{code}","error_description":"x"}}"#);
        assert_eq!(poll(&body, 5), Err(expected), "{code}");
    }
    for (code, word) in [
        ("unsupported_grant_type", "unsupported_grant_type"),
        ("something_new", "something_new"),
        ("Bad Word\u{202e}", "unknown_error"),
    ] {
        let body = format!(r#"{{"error":"{code}"}}"#);
        let error = poll(&body, 5).unwrap_err();
        assert!(
            matches!(&error, Error::Unexpected { status: 200, message } if message.contains(word)),
            "{code}: {error:?}"
        );
    }
}

#[test]
fn an_approved_poll_returns_the_tokens_with_their_lifetimes() {
    let body = format!(
        r#"{{"access_token":"{ACCESS}","expires_in":28800,"refresh_token":"{REFRESH}","refresh_token_expires_in":15897600,"scope":"","token_type":"bearer"}}"#
    );
    let Ok(Poll::Done(tokens)) = poll(&body, 5) else {
        panic!("not done");
    };
    assert_eq!(
        tokens,
        Tokens {
            access: ACCESS.into(),
            refresh: Some(REFRESH.into()),
            expires_in_secs: Some(28_800),
            refresh_expires_in_secs: Some(15_897_600),
        }
    );
    let text = format!("{tokens:?} {:?}", Poll::Done(tokens.clone()));
    assert!(text.contains("28800"), "{text}");
    assert_no_secret(&text);
}

#[test]
fn an_approved_poll_without_expiry_has_no_refresh_token_or_lifetimes() {
    let body = format!(r#"{{"access_token":"{ACCESS}","token_type":"bearer","scope":""}}"#);
    assert_eq!(
        poll(&body, 5),
        Ok(Poll::Done(Tokens {
            access: ACCESS.into(),
            refresh: None,
            expires_in_secs: None,
            refresh_expires_in_secs: None,
        }))
    );
    let empty = format!(r#"{{"access_token":"{ACCESS}","refresh_token":""}}"#);
    let Ok(Poll::Done(tokens)) = poll(&empty, 5) else {
        panic!("not done");
    };
    assert_eq!(tokens.refresh, None);
}

#[test]
fn tokens_of_the_wrong_shape_or_type_are_refused_without_echoing_them() {
    for body in [
        r#"{"token_type":"bearer"}"#.to_owned(),
        r#"{"access_token":""}"#.to_owned(),
        format!(r#"{{"access_token":"{ACCESS} x"}}"#),
        format!(r#"{{"access_token":"{ACCESS}","token_type":"mac"}}"#),
        format!(r#"{{"access_token":"{ACCESS}","refresh_token":"{REFRESH}\n"}}"#),
        format!(r#"{{"access_token":"{}"}}"#, "t".repeat(1025)),
    ] {
        let error = poll(&body, 5).unwrap_err();
        assert!(matches!(error, Error::Unexpected { .. }), "{body}");
        assert_no_secret(&format!("{error} {error:?}"));
    }
}

#[test]
fn a_refresh_returns_the_new_pair() {
    let body = format!(
        r#"{{"access_token":"{ACCESS}","expires_in":28800,"refresh_token":"{REFRESH}","refresh_token_expires_in":15897600,"token_type":"bearer"}}"#
    );
    let tokens = parse_refresh(&response(200, &body)).unwrap();
    assert_eq!(tokens.refresh.as_deref(), Some(REFRESH));
    assert_eq!(tokens.expires_in_secs, Some(28_800));
}

#[test]
fn any_refused_refresh_means_signing_in_again_with_the_code_word() {
    for (code, word) in [
        ("bad_refresh_token", "bad_refresh_token"),
        (
            "incorrect_client_credentials",
            "incorrect_client_credentials",
        ),
        ("unsupported_grant_type", "unsupported_grant_type"),
        ("<script>", "unknown_error"),
    ] {
        let body = format!(r#"{{"error":"{code}","error_description":"x"}}"#);
        let error = parse_refresh(&response(200, &body)).unwrap_err();
        assert_eq!(error, Error::SignInAgain(word.into()), "{code}");
        assert!(error.to_string().contains("Sign in to GitHub again"));
    }
}

#[test]
fn a_non_json_or_refused_answer_is_unexpected() {
    assert!(matches!(
        parse_refresh(&response(200, "access_token=x&token_type=bearer")),
        Err(Error::Unexpected { status: 200, .. })
    ));
    assert!(matches!(
        parse_refresh(&response(500, "<html>")),
        Err(Error::Unexpected { status: 500, .. })
    ));
    assert!(matches!(
        parse_poll(&response(502, "{}"), 5),
        Err(Error::Unexpected { status: 502, .. })
    ));
}

#[test]
fn a_client_id_must_be_short_and_plain() {
    for id in [
        "Iv23liAbCdEf",
        "Iv1.0123456789abcdef",
        "a",
        "x".repeat(64).as_str(),
    ] {
        assert_eq!(check_client_id(id), Ok(()), "{id}");
    }
    for id in [
        "",
        "two words",
        "a&b=c",
        "a/b",
        "caf\u{e9}",
        "line\n",
        "x".repeat(65).as_str(),
    ] {
        assert!(
            matches!(check_client_id(id), Err(Error::Invalid(_))),
            "{id:?}"
        );
    }
}
