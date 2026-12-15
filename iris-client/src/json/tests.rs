use serde::Deserialize;

use super::{
    ValueScanner, decode, decode_str, decode_validated, nullable, nullable_elements, validate_bytes,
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
