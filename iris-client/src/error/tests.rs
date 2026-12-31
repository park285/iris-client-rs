use std::assert_matches;
use std::time::Duration;

use super::{
    Error, ErrorKind, Flags, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH, HttpError, TransportError, chain_text,
};

fn http(status: u16, code: Option<&str>) -> Error {
    Error::http(HttpError::new(status, "/reply", "").with_code(code.map(str::to_owned)))
}

fn transport(idempotent: bool, cause: Option<Error>) -> Error {
    Error::transport(TransportError::new("post", "/reply", idempotent, cause))
}

#[test]
fn every_error_kind_keeps_its_exact_flags() {
    let blocked = Flags::BLOCKS_RETRY;
    let permanent = Flags::PERMANENT.union(blocked);
    let invalid_json = jsonv::Syntax::STRICT.validate_bytes(b"{").unwrap_err();
    let cases = [
        (http(399, None), blocked),
        (http(400, None), permanent),
        (http(401, None), permanent.union(Flags::AUTH_FAILED)),
        (http(403, None), permanent.union(Flags::AUTH_FAILED)),
        (
            http(401, Some("AUTH_EPOCH_MISMATCH")),
            Flags::RETRYABLE.union(Flags::NOT_SENT),
        ),
        (http(429, None), Flags::RETRYABLE.union(Flags::RATE_LIMITED)),
        (http(500, None), Flags::RETRYABLE),
        (transport(false, None), Flags::TRANSPORT),
        (
            transport(true, None),
            Flags::TRANSPORT.union(Flags::RETRYABLE),
        ),
        (Error::not_sent("", None), Flags::NOT_SENT),
        (Error::closed(None), Flags::CLOSED.union(blocked)),
        (
            Error::h3_egress_denied(false, None),
            Flags::H3_EGRESS_DENIED.union(blocked),
        ),
        (
            Error::from(ErrorKind::DeadlineExceeded),
            Flags::DEADLINE_EXCEEDED,
        ),
        (
            Error::from(ErrorKind::Http1ProbeOnly),
            Flags::HTTP1_PROBE_ONLY.union(blocked),
        ),
        (Error::from(ErrorKind::MissingH3CaCertFile), blocked),
        (Error::from(ErrorKind::DuplicateQueryKey), blocked),
        (
            Error::from(ErrorKind::ResponseTooLarge { limit: Some(8) }),
            Flags::RESPONSE_TOO_LARGE.union(blocked),
        ),
        (Error::from(ErrorKind::ResponseDrainTimeout), Flags::EMPTY),
        (Error::from(ErrorKind::UnexpectedResponseBytes), blocked),
        (Error::from(ErrorKind::InvalidReplyReceipt("type")), blocked),
        (
            Error::from(ErrorKind::ReplyStatusIdentityMismatch),
            permanent,
        ),
        (Error::invalid_input("input"), Flags::EMPTY),
        (Error::json(invalid_json), Flags::EMPTY),
        (Error::from(ErrorKind::Retryable), Flags::RETRYABLE),
        (Error::from(ErrorKind::Permanent), permanent),
        (
            Error::from(ErrorKind::AuthFailed),
            Flags::AUTH_FAILED.union(blocked),
        ),
        (Error::from(ErrorKind::RateLimited), Flags::RATE_LIMITED),
        (Error::message("message"), Flags::EMPTY),
        (Error::caused("opaque", http(500, None)), Flags::EMPTY),
        (Error::foreign(http(400, None)), Flags::EMPTY),
    ];
    for (error, expected) in cases {
        assert_eq!(error.flags, expected, "{error:?}");
    }
}

#[test]
fn wrappers_preserve_cause_identity_and_override_only_delivery_and_retry() {
    let limited = || Some(transport(true, Some(http(429, None))));
    let blocked = Flags::RATE_LIMITED.union(Flags::BLOCKS_RETRY);
    for (error, expected) in [
        (
            Error::not_sent("dispatch", limited()),
            Flags::RATE_LIMITED
                .union(Flags::NOT_SENT)
                .union(Flags::RETRYABLE),
        ),
        (
            Error::closed(limited()),
            blocked.union(Flags::CLOSED).union(Flags::TRANSPORT),
        ),
        (
            Error::h3_egress_denied(false, limited()),
            blocked
                .union(Flags::H3_EGRESS_DENIED)
                .union(Flags::TRANSPORT),
        ),
        (
            Error::h3_egress_denied(true, limited()),
            blocked
                .union(Flags::H3_EGRESS_DENIED)
                .union(Flags::NOT_SENT),
        ),
        (
            Error::not_sent("", Some(Error::closed(limited()))),
            blocked.union(Flags::CLOSED).union(Flags::NOT_SENT),
        ),
    ] {
        assert_eq!(error.flags, expected, "{error:?}");
        assert_eq!(error.http_error().map(HttpError::status), Some(429));
        assert_eq!(
            error.transport_error().map(TransportError::op),
            Some("post")
        );
    }
}

#[test]
fn http_status_classification_matches_iris_contract() {
    let retryable = http(503, None).context("send");
    assert!(retryable.is_retryable() && !retryable.is_permanent());
    assert_eq!(retryable.http_error().map(HttpError::status), Some(503));
    let permanent = http(400, None);
    assert!(permanent.is_permanent() && !permanent.is_retryable());
    assert!(http(401, None).is_auth_failed());
    assert!(http(403, None).is_auth_failed());
    let limited = Error::http(
        HttpError::new(429, "/reply", "").with_retry_after(Some(Duration::from_secs(2))),
    );
    assert!(limited.is_rate_limited() && limited.is_retryable() && !limited.is_permanent());
    assert_eq!(
        limited.http_error().and_then(HttpError::retry_after),
        Some(Duration::from_secs(2))
    );
}

#[test]
fn http_status_boundaries_keep_every_predicate() {
    let mismatch = Some("AUTH_EPOCH_MISMATCH");
    let cases = [
        (399_u16, None, [false, false, false, false, false, false]),
        (400, None, [false, true, false, false, false, false]),
        (401, None, [false, true, true, false, false, false]),
        (401, mismatch, [true, false, false, false, true, true]),
        (403, None, [false, true, true, false, false, false]),
        (429, None, [true, false, false, true, false, true]),
        (499, None, [false, true, false, false, false, false]),
        (500, None, [true, false, false, false, false, true]),
        (600, None, [true, false, false, false, false, true]),
    ];
    for (status, code, expected) in cases {
        let error = http(status, code);
        let observed = [
            error.is_retryable(),
            error.is_permanent(),
            error.is_auth_failed(),
            error.is_rate_limited(),
            error.is_not_sent(),
            transport(true, Some(error)).is_retryable(),
        ];
        assert_eq!(observed, expected, "{status} {code:?}");
    }
}

#[test]
fn epoch_mismatch_is_retryable_and_not_sent() {
    let mismatch = http(401, Some("AUTH_EPOCH_MISMATCH"));
    assert!(mismatch.is_retryable() && mismatch.is_not_sent());
    assert!(!mismatch.is_auth_failed() && !mismatch.is_permanent());
}

#[test]
fn transport_classification_follows_idempotency_and_causes() {
    let cases = [
        (transport(false, None), true, false, false),
        (transport(true, None), true, false, true),
        (
            transport(false, Some(Error::not_sent("", None))),
            false,
            true,
            true,
        ),
        (
            transport(true, Some(Error::h3_egress_denied(true, None))),
            false,
            true,
            false,
        ),
        (
            transport(
                true,
                Some(Error::from_kind(ErrorKind::ResponseTooLarge {
                    limit: None,
                })),
            ),
            true,
            false,
            false,
        ),
    ];
    for (error, is_transport, is_not_sent, is_retryable) in cases {
        assert_eq!(error.is_transport(), is_transport, "{error}");
        assert_eq!(error.is_not_sent(), is_not_sent, "{error}");
        assert_eq!(error.is_retryable(), is_retryable, "{error}");
    }
}

#[test]
fn identity_mismatch_is_permanent_and_not_retryable() {
    let error = transport(
        true,
        Some(Error::from_kind(ErrorKind::ReplyStatusIdentityMismatch)),
    );
    assert!(error.is_permanent() && !error.is_retryable() && error.is_transport());
}

#[test]
fn unexpected_response_bytes_blocks_idempotent_transport_retry() {
    let direct = transport(
        true,
        Some(Error::from_kind(ErrorKind::UnexpectedResponseBytes)),
    );
    let wrapped = transport(
        true,
        Some(
            Error::from_kind(ErrorKind::UnexpectedResponseBytes).context("decode response trailer"),
        ),
    );
    for error in [direct, wrapped] {
        assert_matches!(
            error
                .transport_error()
                .and_then(TransportError::cause)
                .map(Error::kind),
            Some(ErrorKind::UnexpectedResponseBytes),
        );
        assert!(error.is_transport() && !error.is_not_sent(), "{error}");
        assert!(!error.is_retryable(), "{error}");
    }
}

#[test]
fn non_retryable_kinds_block_transport_retry() {
    let blocked = [
        ErrorKind::Permanent,
        ErrorKind::AuthFailed,
        ErrorKind::H3EgressDenied {
            not_sent: false,
            cause: None,
        },
        ErrorKind::ResponseTooLarge { limit: None },
        ErrorKind::UnexpectedResponseBytes,
        ErrorKind::ReplyStatusIdentityMismatch,
        ErrorKind::Http1ProbeOnly,
        ErrorKind::DuplicateQueryKey,
        ErrorKind::MissingH3CaCertFile,
        ErrorKind::Closed { cause: None },
    ];
    for kind in blocked {
        let idempotent = transport(true, Some(Error::from_kind(kind.clone())));
        assert!(!idempotent.is_retryable(), "{idempotent}");
        let not_sent = transport(
            false,
            Some(Error::not_sent("blocked", Some(Error::from_kind(kind)))),
        );
        assert!(
            not_sent.is_not_sent() && !not_sent.is_transport() && !not_sent.is_retryable(),
            "{not_sent}"
        );
    }
    for status in [400_u16, 401, 403, 404] {
        let idempotent = transport(true, Some(http(status, None)));
        assert!(!idempotent.is_retryable(), "{status}: {idempotent}");
        let not_sent = transport(
            false,
            Some(Error::not_sent("blocked", Some(http(status, None)))),
        );
        assert!(!not_sent.is_retryable(), "{status}: {not_sent}");
    }
}

#[test]
fn transient_transport_kinds_keep_retry_classification() {
    for kind in [ErrorKind::ResponseDrainTimeout, ErrorKind::DeadlineExceeded] {
        let idempotent = transport(true, Some(Error::from_kind(kind.clone())));
        assert!(
            idempotent.is_transport() && idempotent.is_retryable(),
            "{idempotent}"
        );
        let non_idempotent = transport(false, Some(Error::from_kind(kind.clone())));
        assert!(
            non_idempotent.is_transport() && !non_idempotent.is_retryable(),
            "{non_idempotent}"
        );
        let not_sent = transport(
            false,
            Some(Error::not_sent("transient", Some(Error::from_kind(kind)))),
        );
        assert!(
            not_sent.is_not_sent() && !not_sent.is_transport() && not_sent.is_retryable(),
            "{not_sent}"
        );
    }
    let epoch_mismatch = transport(true, Some(http(401, Some("AUTH_EPOCH_MISMATCH"))));
    assert!(
        epoch_mismatch.is_not_sent() && epoch_mismatch.is_retryable(),
        "{epoch_mismatch}"
    );
}

#[test]
fn non_retryable_http_statuses_block_idempotent_transport_retry() {
    for status in [202_u16, 300, 304] {
        let idempotent = transport(true, Some(http(status, None)));
        assert!(!idempotent.is_retryable(), "{status}: {idempotent}");
        let not_sent = transport(
            false,
            Some(Error::not_sent("blocked", Some(http(status, None)))),
        );
        assert!(!not_sent.is_retryable(), "{status}: {not_sent}");
    }
    for retryable_http in [
        http(500, None),
        http(503, None),
        http(429, None),
        http(401, Some("AUTH_EPOCH_MISMATCH")),
    ] {
        let wrapped = transport(true, Some(retryable_http));
        assert!(wrapped.is_retryable(), "{wrapped}");
    }
}

#[test]
fn transport_constructor_enforces_redaction_at_creation() {
    let transport_err = Error::transport(TransportError::new(
        "post",
        "https://user:secret@iris.test/reply?token=abc123&room=42#frag",
        false,
        None,
    ));
    let text = transport_err.to_string();
    for leaked in ["user", "secret", "abc123", "token", "room=42", "frag"] {
        assert!(!text.contains(leaked), "{text}");
    }
    assert!(text.contains("https://iris.test/reply"), "{text}");
}

#[test]
fn http_constructor_enforces_redaction_at_creation() {
    let http_err = HttpError::new(
        500,
        "/rooms/1/nickname-history/search?match=exact&name=secret-nickname",
        "error context Bearer abcdef1234567890 trailing",
    )
    .with_message(Some("X-Iris-Secret: super-secret".to_owned()));
    for output in [
        http_err.to_string(),
        format!("{http_err:?}"),
        http_err.url().to_owned(),
        http_err.body().to_owned(),
        http_err.message().unwrap_or_default().to_owned(),
    ] {
        assert!(!output.contains("abcdef1234567890"), "{output}");
        assert!(!output.contains("secret-nickname"), "{output}");
        assert!(!output.contains("super-secret"), "{output}");
    }
    assert_eq!(http_err.url(), "/rooms/1/nickname-history/search");
}

#[test]
fn client_request_id_conflict_predicates() {
    use super::ReplyConflict;
    let cases = [
        (
            Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED),
            ReplyConflict::FailedBeforeHandoff,
        ),
        (
            Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH),
            ReplyConflict::PayloadMismatch,
        ),
        (
            Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN),
            ReplyConflict::OutcomeUnknown,
        ),
        (
            Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS),
            ReplyConflict::AlreadyExists,
        ),
        (None, ReplyConflict::Unknown),
        (Some("SOMETHING_ELSE"), ReplyConflict::Unknown),
    ];
    for (code, expected) in cases {
        let error = http(409, code).context("publish reply");
        assert_eq!(error.reply_conflict(), Some(expected));
        assert_eq!(
            error.is_reissuable_reply(),
            expected == ReplyConflict::FailedBeforeHandoff
        );
    }
    for status in [400, 500] {
        let error = http(status, Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED));
        assert_eq!(error.reply_conflict(), None);
        assert!(!error.is_reissuable_reply());
    }
    assert_eq!(Error::message("network unavailable").reply_conflict(), None);
    let cause = || http(409, Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED));
    assert!(!Error::not_sent("epoch", Some(cause())).is_reissuable_reply());
    assert!(!transport(true, Some(cause())).is_reissuable_reply());
}

#[test]
fn closed_transport_is_never_retryable() {
    let closed = Error::closed(Some(Error::message("connection closed")));
    let error = transport(true, Some(closed)).context("post /reply");
    assert!(error.is_closed() && error.is_transport(), "{error}");
    assert!(!error.is_retryable(), "{error}");
    assert!(transport(true, None).is_retryable());
}

#[test]
fn display_prints_full_chain_without_source_duplication() {
    let cause = http(503, None).context("fetch epoch");
    let error = Error::not_sent("", Some(cause)).context("send reply");
    let rendered = error.to_string();
    assert_eq!(
        rendered,
        "send reply: fetch epoch: iris /reply returned 503"
    );
    assert_eq!(chain_text(&error), rendered);
    assert!(std::error::Error::source(&error).is_none());

    let io = std::io::Error::other("connection reset");
    let caused =
        transport(true, Some(Error::caused("connect iris.test:443", io))).context("get /rooms");
    assert_eq!(
        caused.to_string(),
        "get /rooms: iris transport post /reply: connect iris.test:443: connection reset"
    );
    assert_eq!(chain_text(&caused), caused.to_string());
    assert!(std::error::Error::source(&caused).is_none());
}

#[test]
fn wrapped_error_kinds_format_without_redundant_prefixes() {
    let cases = [
        (
            Error::not_sent("resolve host", Some(http(503, None))).context("send reply"),
            "send reply: resolve host: iris /reply returned 503",
        ),
        (Error::not_sent("", None), "iris: request not sent"),
        (
            Error::not_sent("blocked", None),
            "iris: request not sent: blocked",
        ),
        (Error::closed(None), "iris: client is closed"),
        (
            Error::closed(Some(Error::message("h3 client closed"))),
            "h3 client closed",
        ),
        (
            Error::h3_egress_denied(true, None),
            "iris: H3 egress denied",
        ),
        (
            Error::h3_egress_denied(true, Some(Error::message("blocked"))),
            "blocked",
        ),
        (
            Error::from(ErrorKind::ResponseTooLarge { limit: None }),
            "iris: response body exceeds maximum allowed size",
        ),
        (
            Error::from(ErrorKind::ResponseTooLarge { limit: Some(8) }),
            "iris: response body exceeds maximum allowed size (limit 8 bytes)",
        ),
        (
            Error::transport(TransportError::new("  ", "", true, None)),
            "iris transport transport",
        ),
        (
            Error::transport(TransportError::new("  get ", "", true, None)),
            "iris transport get",
        ),
        (
            Error::transport(TransportError::new("", " /rooms ", true, None)),
            "iris transport /rooms",
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(error.to_string(), expected);
    }
}
