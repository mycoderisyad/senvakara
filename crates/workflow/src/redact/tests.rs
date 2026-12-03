use super::*;

const SECRET: &str = "s3cr3t-Pass word!";

fn masked(text: &str, secret: &str) -> String {
    redact(text, &secret_forms(secret))
}

/// A tiny xorshift generator, so the loop below is repeatable without a
/// dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// Random text of fewer than `max` characters.
    fn up_to(&mut self, max: usize) -> String {
        let len = self.below(max);
        self.text(len)
    }

    fn text(&mut self, len: usize) -> String {
        const CHARS: &[u8] = b"abcXYZ019 +/=-_.~%\"\\:@!";
        (0..len)
            .map(|_| char::from(CHARS[self.below(CHARS.len())]))
            .collect()
    }
}

#[test]
fn the_value_as_typed_is_masked() {
    assert_eq!(masked(&format!("pw={SECRET};"), SECRET), "pw=[secret];");
}

#[test]
fn standard_and_url_safe_base64_are_masked_with_and_without_padding() {
    let secret = "ab?>c~d"; // 7 bytes: padding, and + / in the alphabet
    for alphabet in [STANDARD, URL_SAFE] {
        for pad in [true, false] {
            let encoded = base64(secret.as_bytes(), alphabet, pad);
            let out = masked(&format!("Authorization: Basic {encoded}"), secret);
            assert_eq!(out, "Authorization: Basic [secret]", "{encoded}");
        }
    }
    assert_eq!(base64(b"ab?>c~d", STANDARD, true), "YWI/PmN+ZA==");
    assert_eq!(base64(b"ab?>c~d", URL_SAFE, false), "YWI_PmN-ZA");
}

#[test]
fn base64_of_a_value_inside_a_longer_text_is_masked_at_every_alignment() {
    for offset in 0..3 {
        let mut data = b"user:".to_vec()[..offset].to_vec();
        data.extend_from_slice(SECRET.as_bytes());
        data.extend_from_slice(b"@host");
        for alphabet in [STANDARD, URL_SAFE] {
            let encoded = base64(&data, alphabet, true);
            let inner = base64_inner(SECRET.as_bytes(), offset, alphabet);
            assert!(encoded.contains(&inner), "offset {offset}");
            let out = masked(&encoded, SECRET);
            assert!(out.contains(REDACTED), "offset {offset}: {out}");
            assert!(!out.contains(&inner));
        }
    }
}

#[test]
fn percent_encoding_is_masked_in_both_cases_and_both_spaces() {
    let secret = "p@ss w/rd";
    for text in [
        "p%40ss%20w%2Frd",
        "p%40ss%20w%2frd",
        "p%40ss+w%2Frd",
        "p%40ss+w%2frd",
    ] {
        assert_eq!(
            masked(&format!("url?x={text}&y"), secret),
            "url?x=[secret]&y"
        );
    }
}

#[test]
fn hex_is_masked_in_both_cases() {
    let secret = "key=42";
    assert_eq!(masked("dump 6b65793d3432 end", secret), "dump [secret] end");
    assert_eq!(masked("dump 6B65793D3432 end", secret), "dump [secret] end");
}

#[test]
fn a_value_inside_a_json_string_is_masked() {
    let secret = "he said \"hi\"\tok";
    let json = serde_json::json!({ "token": secret }).to_string();
    assert_eq!(masked(&json, secret), r#"{"token":"[secret]"}"#);
}

#[test]
fn a_multi_line_secret_is_masked_whole_line_by_line_and_escaped() {
    let secret = "first-line\nsecond-line";
    let forms = secret_forms(secret);
    assert_eq!(redact("a first-line b", &forms), "a [secret] b");
    assert_eq!(redact("second-line", &forms), "[secret]");
    assert_eq!(
        redact(r#""first-line\nsecond-line""#, &forms),
        r#""[secret]""#
    );
    assert_eq!(redact(secret, &forms), "[secret]");
}

#[test]
fn short_values_and_short_forms_are_left_alone() {
    assert!(secret_forms("abc").is_empty());
    let forms = secret_forms("abcd");
    assert_eq!(forms[0], "61626364");
    assert!(forms
        .iter()
        .all(|f| f == "abcd" || f.chars().count() >= MIN_FORM_LEN));
    assert!(forms.contains(&"abcd".to_string()));
    assert_eq!(redact("abc stays", &forms), "abc stays");
    // The inner base64 parts of a short value are under 6 characters and
    // would hit ordinary text; they are dropped.
    for offset in 0..3 {
        let inner = base64_inner(b"abcd", offset, STANDARD);
        assert!(inner.len() < MIN_FORM_LEN && !forms.contains(&inner));
    }
}

#[test]
fn forms_come_longest_first_without_repeats() {
    let forms = secret_forms("plainword");
    assert!(forms.windows(2).all(|w| w[0].len() >= w[1].len()));
    let mut unique = forms.clone();
    unique.dedup();
    assert_eq!(unique.len(), forms.len());
    // The percent form of a plain word is the word itself: kept once.
    assert_eq!(forms.iter().filter(|f| *f == "plainword").count(), 1);
}

#[test]
fn two_overlapping_secrets_leave_no_piece_of_either() {
    let mut forms = secret_forms("alpha-bravo");
    forms.extend(secret_forms("bravo-charlie"));
    forms.sort_by_key(|f| std::cmp::Reverse(f.len()));
    let out = redact("x alpha-bravo-charlie y", &forms);
    assert_eq!(out, "x [secret] y");
    let out = redact("alpha-bravo bravo-charlie", &forms);
    assert_eq!(out, "[secret] [secret]");
}

#[test]
fn a_secret_split_across_chunks_is_still_masked() {
    let forms = secret_forms(SECRET);
    let text = format!("start {SECRET} middle {SECRET}end");
    for size in 1..text.len() {
        let mut out = String::new();
        let mut buffer: Vec<u8> = Vec::new();
        for chunk in text.as_bytes().chunks(size) {
            buffer.extend_from_slice(chunk);
            let cut = safe_cut(&buffer, &forms);
            let head: Vec<u8> = buffer.drain(..cut).collect();
            out.push_str(&redact(&String::from_utf8_lossy(&head), &forms));
            let longest = forms.iter().map(String::len).max().unwrap();
            assert!(buffer.len() < longest, "carry {}", buffer.len());
        }
        out.push_str(&redact(&String::from_utf8_lossy(&buffer), &forms));
        assert!(!out.contains(SECRET), "chunk size {size}: {out}");
        assert!(!out.contains("s3cr3t"), "chunk size {size}: {out}");
        assert_eq!(out.replace(REDACTED, "#"), "start # middle #end");
    }
}

#[test]
fn a_cut_never_splits_a_character_or_a_match() {
    let forms = secret_forms("geheimnis");
    let text = "ééé geheimnis ééé".as_bytes();
    for end in 1..=text.len() {
        let buffer = &text[..end];
        let cut = safe_cut(buffer, &forms);
        assert!(cut <= end);
        let shown = redact(&String::from_utf8_lossy(&buffer[..cut]), &forms);
        assert!(
            !shown.contains(char::REPLACEMENT_CHARACTER),
            "{end}: {shown}"
        );
        assert!(!shown.contains("ge"), "{end}: {shown}");
    }
    assert_eq!(safe_cut(b"anything", &[]), 8);
}

#[test]
fn random_secrets_at_random_places_never_show_in_any_form() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..300 {
        let len = 4 + rng.below(40);
        let secret = rng.text(len);
        if secret.trim_end().chars().count() < MIN_SECRET_CHARS {
            continue;
        }
        let secret = secret.trim_end().to_string();
        let forms = secret_forms(&secret);
        let bytes = secret.as_bytes();
        let shapes = [
            secret.clone(),
            base64(bytes, STANDARD, true),
            base64(bytes, URL_SAFE, false),
            percent(bytes, rng.below(2) == 0, rng.below(2) == 0),
            hex(bytes, rng.below(2) == 0),
            json_escaped(&secret).unwrap(),
        ];
        for shape in shapes {
            if shape != secret && shape.chars().count() < MIN_FORM_LEN {
                // Too short to mask without hitting ordinary text.
                continue;
            }
            let before = rng.up_to(30);
            let after = rng.up_to(30);
            let out = redact(&format!("{before}{shape}{after}"), &forms);
            assert!(!out.contains(&shape), "{secret:?} as {shape:?} in {out:?}");
        }
        // Inside a longer base64 text, at a random alignment.
        let mut data = rng.up_to(7).into_bytes();
        let offset = data.len() % 3;
        data.extend_from_slice(bytes);
        data.extend(rng.up_to(7).into_bytes());
        let encoded = base64(&data, STANDARD, true);
        let inner = base64_inner(bytes, offset, STANDARD);
        let out = redact(&encoded, &forms);
        assert!(
            inner.len() < MIN_FORM_LEN || !out.contains(&inner),
            "{secret:?} at {offset} in {encoded:?}"
        );
    }
}
