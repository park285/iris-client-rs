use std::fmt::Write as _;

use super::is_json;

#[test]
fn json_media_type_follows_rfc_9110_parameter_parsing() {
    let accepted = [
        "application/json",
        "Application/JSON",
        "application/json; charset=utf-8",
        " application/json ;charset=utf-8",
        " Application/JSON ; charset=utf-8 ",
        "\u{2003}application/json\u{2003};charset=utf-8",
        "application/json;",
        "application/json; charset=utf-8; charset=utf-8",
        "application/json; q=\"a\\\"b\"",
        "application/json; name=\"\"",
        "application/json; Charset=utf-8; charset=\"utf-8\"",
        "application/json; a=\"x\\y\"; A=\"x\\y\"",
        "application/json; a=\"x\\y\"; a=\"xy\"",
        "  APPLICATION/Json  ",
    ];
    for value in accepted {
        assert!(is_json(value), "{value:?}");
    }
    let rejected = [
        "",
        "text/plain",
        "application",
        "application/",
        "application/json garbage",
        "application/json garbage; charset=utf-8",
        "application/jso한",
        "application/json/extra",
        "image/png",
        "application/json; charset=a; charset=b",
        "application/json; =x",
        "application/json; x",
        "application/json; x=\"unterminated",
        "application/json; x=\"a\r\nb\"",
        "application/json-patch+json",
        "application/json; Charset=utf-8; charset=UTF-8",
        "application/json; a=1; b=2; A=3",
        "application/json; a=\"x\\y\"; a=\"xz\"",
        "application/json;;",
        "application/\u{212a}son",
    ];
    for value in rejected {
        assert!(!is_json(value), "{value:?}");
    }
}

#[test]
fn many_parameters_are_checked_in_linear_time() {
    let mut value = String::from("application/json");
    for index in 0..20_000 {
        write!(value, "; p{index}=v").expect("write to string");
    }
    let started = std::time::Instant::now();
    assert!(is_json(&value));
    value.push_str("; P0=w");
    assert!(!is_json(&value));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}
