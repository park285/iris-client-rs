use serde::Deserialize;

use super::{
    DeserializeOwned, Error, ValueScanner, decode, decode_validated, nullable, nullable_elements,
};

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
struct Sample {
    #[serde(deserialize_with = "nullable")]
    name: String,
    #[serde(deserialize_with = "nullable_elements")]
    items: Vec<i64>,
}

#[test]
fn decode_rejects_duplicate_names_at_any_depth() {
    assert!(decode::<serde_json::Value>(br#"{"a":1,"a":2}"#).is_err());
    assert!(decode::<serde_json::Value>(br#"{"a":{"b":1,"b":2}}"#).is_err());
    assert!(decode::<serde_json::Value>(br#"[{"x":1},{"x":2,"x":3}]"#).is_err());
    assert!(decode::<serde_json::Value>(br#"{"a":{"b":1},"c":{"b":2}}"#).is_ok());
}

#[test]
fn decode_requires_objects_where_structs_are_expected() {
    #[derive(Debug, Deserialize)]
    struct Outer {
        #[serde(rename = "inner")]
        _inner: Option<Sample>,
        #[serde(rename = "list")]
        _list: Vec<Sample>,
        #[serde(rename = "pair")]
        _pair: (i64, Sample),
    }
    assert!(decode::<Sample>(br#"["a",[1]]"#).is_err());
    assert!(decode::<Outer>(br#"{"inner":{"name":"a"},"list":[{}],"pair":[1,{}]}"#).is_ok());
    assert!(decode::<Outer>(br#"{"inner":["a",[1]],"list":[{}],"pair":[1,{}]}"#).is_err());
    assert!(decode::<Outer>(br#"{"inner":null,"list":[["a",[1]]],"pair":[1,{}]}"#).is_err());
    assert!(decode::<Outer>(br#"{"inner":null,"list":[],"pair":[1,["a",[1]]]}"#).is_err());
}

#[test]
fn decode_zero_fills_null_members_and_elements() {
    let sample: Sample = decode(br#"{"name":null,"items":[1,null,3]}"#).expect("decode");
    assert_eq!(
        sample,
        Sample {
            name: String::new(),
            items: vec![1, 0, 3],
        }
    );
    let sample: Sample = decode_str(r#"{"items":null}"#).expect("decode_str");
    assert_eq!(sample, Sample::default());
    let raw: jsonv::RawJson = decode_str(r#"{"name":"ok","items":[2]}"#).expect("raw");
    let validated: Sample = decode_validated(&raw).expect("decode_validated");
    assert_eq!(
        validated,
        Sample {
            name: "ok".to_owned(),
            items: vec![2],
        }
    );
    let array_raw: jsonv::RawJson = decode_str(r#"["a",[1]]"#).expect("raw array");
    assert!(decode_validated::<Sample>(&array_raw).is_err());
    assert!(validate_bytes(br#"{"ok":1}"#).is_ok());
    assert!(validate_bytes(br#"{"ok":1,"ok":2}"#).is_err());
}

#[test]
fn decode_refuses_ambiguous_documents() {
    let accepted: [&[u8]; 4] = [
        br#"{"name":"a"}  "#,
        br#"{"Name":"x"}"#,
        br#"{"name":"a","items":[1,2]}"#,
        br#"{"name":"a\u0000"}"#,
    ];
    let rejected: [&[u8]; 10] = [
        br#"{"name":"a","name":"b"}"#,
        br#"{"other":1e400}"#,
        br#"{"name":"a"} x"#,
        br#"{"name":"\ud800"}"#,
        b"{\"name\":\"\xff\"}",
        "\u{feff}{\"name\":\"a\"}".as_bytes(),
        br#"{"other":{"x":1,"x":2}}"#,
        b"{\"name\":\"a\tb\"}",
        br#"{"items":[1.5]}"#,
        br#"{"other":-01}"#,
    ];
    for input in accepted {
        assert!(
            decode::<Sample>(input).is_ok(),
            "{}",
            String::from_utf8_lossy(input)
        );
    }
    for input in rejected {
        assert!(
            decode::<Sample>(input).is_err(),
            "{}",
            String::from_utf8_lossy(input)
        );
    }
}

#[test]
fn decode_is_case_sensitive_and_ignores_unknown_members() {
    let sample: Sample = decode(br#"{"Name":"x","other":true}"#).expect("decode");
    assert_eq!(sample, Sample::default());
}

fn scan(chunks: &[&[u8]]) -> Option<usize> {
    let mut scanner = ValueScanner::default();
    chunks.iter().find_map(|chunk| scanner.feed(chunk))
}

#[test]
fn value_scanner_finds_the_end_of_the_first_value() {
    assert_eq!(scan(&[br#"  {"a":"}","b":[1,{"c":"\""}]}  {}"#]), Some(30));
    assert_eq!(scan(&[b"[1,", b"2]", b" trailing"]), Some(5));
    assert_eq!(scan(&[br#""text\"quoted" "#]), Some(14));
    assert_eq!(scan(&[b"12345 "]), Some(5));
    assert_eq!(scan(&[b"true"]), None);
    assert_eq!(scan(&[b"{\"open\":"]), None);
}

#[test]
fn value_scanner_counts_text_only_frames_and_split_escapes() {
    let content = r#"한글😃\"\\\n[]{}\ud834\udd1e"#.repeat(17);
    for value in [
        format!(r#""{content}""#),
        format!(r#"{{"a":["{content}"]}}"#),
    ] {
        let input = format!("  {value}\n{{}}");
        let expected = Some(2 + value.len());
        for width in 1..=64 {
            let mut scanner = ValueScanner::default();
            let end = input.as_bytes().chunks(width).find_map(|chunk| {
                assert_eq!(scanner.feed(&[]), None);
                scanner.feed(chunk)
            });
            assert_eq!(end, expected, "width {width}");
        }
    }
}

const BLOCK_EDGE_OFFSETS: [usize; 9] = [0, 1, 14, 15, 16, 17, 31, 32, 33];

fn assert_end_of_value(value: &str) {
    assert!(validate_bytes(value.as_bytes()).is_ok(), "{value}");
    let input = format!("{value} ]}}\"{}", "z".repeat(40)).into_bytes();
    assert_eq!(scan(&[&input]), Some(value.len()), "{value}");
    for cut in 0..=input.len() {
        assert_eq!(
            scan(&[&input[..cut], &input[cut..]]),
            Some(value.len()),
            "cut {cut} of {value}"
        );
    }
}

fn assert_end_around_text(text: &str) {
    assert_end_of_value(&format!(r#""{text}""#));
    assert_end_of_value(&format!(r#"["{text}"]"#));
    assert_end_of_value(&format!(r#"{{"key":"{text}","n":[1]}}"#));
}

#[test]
fn value_scanner_finds_closing_quotes_at_block_edges() {
    for offset in BLOCK_EDGE_OFFSETS {
        assert_end_around_text(&"x".repeat(offset));
    }
}

#[test]
fn value_scanner_skips_escapes_at_block_edges() {
    for offset in BLOCK_EDGE_OFFSETS {
        let plain = "x".repeat(offset);
        for escape in [r#"\""#, r"\\", r#"\\\""#, r"\n"] {
            assert_end_around_text(&format!("{plain}{escape}"));
            assert_end_around_text(&format!("{plain}{escape}]}}"));
        }
    }
}

#[test]
fn value_scanner_resumes_after_a_split_escape() {
    let trailing = [b' '; 32];
    assert_eq!(scan(&[br#"["a\"#, br#""]"]"#, &trailing]), Some(8));
    assert_eq!(scan(&[br#"["a\"#, br#"\"]"#, &trailing]), Some(7));
    assert_eq!(
        scan(&[br#"["0123456789abc\"#, br#""]", "0123456789"]"#, &trailing]),
        Some(34)
    );
    assert_eq!(
        scan(&[br#"["0123456789abc\"#, br#"\", "0123456789"]"#, &trailing]),
        Some(33)
    );
}

#[test]
fn value_scanner_ignores_brackets_inside_nested_text() {
    assert_end_of_value(r#"{"a":[{"}]":"]}{["},["\"]]}}",[[],{}]]],"b":{"[{":{"c":"[[{{"}}}"#);
    assert_end_of_value(r#"[[[["[[[[[[[[[[[[[[[[[[[["]]],{"{{{{{{{{{{{{{{{{{{{{":"}}}}"}]"#);
}

#[test]
fn value_scanner_ends_top_level_text_at_its_closing_quote() {
    assert_end_of_value(r#""""#);
    assert_end_of_value(r#""{[top-level \"text\"]} \\""#);
    assert_end_of_value(r#""한글 [응답] {본문} \ud83d\ude03 끝""#);
}

#[test]
fn value_scanner_ends_top_level_scalars_before_the_next_delimiter() {
    assert_end_of_value("12345");
    assert_end_of_value("  true");
    assert_end_of_value("1234567890123456789012345678901234567890");
}

#[test]
fn value_scanner_leaves_string_validation_to_the_decoder() {
    for input in [
        b"\"invalid\tstring\"".as_slice(),
        b"\"invalid\\qescape\"",
        b"\"invalid\xffutf8\"",
    ] {
        assert_eq!(scan(&[input]), Some(input.len()));
        assert!(decode::<String>(input).is_err());
    }
}

fn decode_str<T: DeserializeOwned>(text: &str) -> Result<T, Error> {
    jsonv::Syntax::STRICT.from_str(text).map_err(Error::json)
}

fn validate_bytes(bytes: &[u8]) -> Result<(), Error> {
    jsonv::Syntax::STRICT
        .validate_bytes(bytes)
        .map_err(Error::json)
}
