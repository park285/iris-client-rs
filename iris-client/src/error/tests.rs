use super::{
    Error, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED, HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
    HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH, HttpError, Sentinel, TransportError,
    chain_text,
};

fn http(status: u16, code: Option<&str>) -> Error {
    Error::http(HttpError {
        status,
        url: "/reply".to_owned(),
        retry_after: None,
        body: String::new(),
        code: code.map(str::to_owned),
    })
}

fn transport(idempotent: bool, cause: Option<Error>) -> Error {
    Error::transport(TransportError {
        op: "post".to_owned(),
        url: "/reply".to_owned(),
        idempotent,
        cause,
    })
}

#[test]
fn http_status_classification_matches_go_sentinels() {
    let retryable = http(503, None).context("send");
    assert!(retryable.is_retryable() && !retryable.is_permanent());
    assert_eq!(retryable.http_error().map(|error| error.status), Some(503));
    let permanent = http(400, None);
    assert!(permanent.is_permanent() && !permanent.is_retryable());
    assert!(http(401, None).is_auth_failed());
    assert!(http(403, None).is_auth_failed());
    let limited = http(429, None);
    assert!(limited.is_rate_limited() && limited.is_retryable() && !limited.is_permanent());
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
            transport(false, Some(Error::sentinel(Sentinel::NotSent))),
            false,
            true,
            true,
        ),
        (
            transport(
                true,
                Some(Error::wrap(
                    "denied",
                    vec![
                        Error::sentinel(Sentinel::NotSent),
                        Error::sentinel(Sentinel::H3EgressDenied),
                    ],
                )),
            ),
            false,
            true,
            false,
        ),
        (
            transport(true, Some(Error::sentinel(Sentinel::ResponseTooLarge))),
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
        Some(Error::sentinel(Sentinel::ReplyStatusIdentityMismatch)),
    );
    assert!(error.is_permanent() && !error.is_retryable() && error.is_transport());
}

#[test]
fn unexpected_response_bytes_is_not_retryable_for_idempotent_transport() {
    let direct = transport(
        true,
        Some(Error::sentinel(Sentinel::UnexpectedResponseBytes)),
    );
    let wrapped = transport(
        true,
        Some(Error::sentinel(Sentinel::UnexpectedResponseBytes).context("decode response trailer")),
    );
    for error in [direct, wrapped] {
        assert!(error.is(Sentinel::UnexpectedResponseBytes), "{error}");
        assert!(error.is_transport() && !error.is_not_sent(), "{error}");
        assert!(
            !error.is(Sentinel::Retryable) && !error.is_retryable(),
            "{error}"
        );
    }
}

#[test]
fn non_retryable_sentinels_block_transport_retry() {
    let blocked = [
        Sentinel::Permanent,
        Sentinel::AuthFailed,
        Sentinel::H3EgressDenied,
        Sentinel::ResponseTooLarge,
        Sentinel::UnexpectedResponseBytes,
        Sentinel::ReplyStatusIdentityMismatch,
        Sentinel::Http1ProbeOnly,
        Sentinel::DuplicateQueryKey,
        Sentinel::MissingH3CaCertFile,
        Sentinel::Closed,
    ];
    for sentinel in blocked {
        let idempotent = transport(true, Some(Error::sentinel(sentinel)));
        assert!(
            !idempotent.is(Sentinel::Retryable) && !idempotent.is_retryable(),
            "{sentinel:?}: {idempotent}"
        );
        let not_sent = transport(
            false,
            Some(Error::not_sent("blocked", vec![Error::sentinel(sentinel)])),
        );
        assert!(
            not_sent.is_not_sent()
                && !not_sent.is_transport()
                && !not_sent.is(Sentinel::Retryable)
                && !not_sent.is_retryable(),
            "{sentinel:?}: {not_sent}"
        );
    }
    for status in [400_u16, 401, 403, 404] {
        let idempotent = transport(true, Some(http(status, None)));
        assert!(
            !idempotent.is(Sentinel::Retryable) && !idempotent.is_retryable(),
            "{status}: {idempotent}"
        );
        let not_sent = transport(
            false,
            Some(Error::not_sent("blocked", vec![http(status, None)])),
        );
        assert!(
            !not_sent.is(Sentinel::Retryable) && !not_sent.is_retryable(),
            "{status}: {not_sent}"
        );
    }
}

#[test]
fn transient_transport_sentinels_keep_retry_classification() {
    for sentinel in [Sentinel::ResponseDrainTimeout, Sentinel::DeadlineExceeded] {
        let idempotent = transport(true, Some(Error::sentinel(sentinel)));
        assert!(
            idempotent.is_transport() && idempotent.is_retryable(),
            "{sentinel:?}: {idempotent}"
        );
        let non_idempotent = transport(false, Some(Error::sentinel(sentinel)));
        assert!(
            non_idempotent.is_transport() && !non_idempotent.is_retryable(),
            "{sentinel:?}: {non_idempotent}"
        );
        let not_sent = transport(
            false,
            Some(Error::not_sent(
                "transient",
                vec![Error::sentinel(sentinel)],
            )),
        );
        assert!(
            not_sent.is_not_sent() && !not_sent.is_transport() && not_sent.is_retryable(),
            "{sentinel:?}: {not_sent}"
        );
    }
    let epoch_mismatch = transport(true, Some(http(401, Some("AUTH_EPOCH_MISMATCH"))));
    assert!(
        epoch_mismatch.is_not_sent() && epoch_mismatch.is_retryable(),
        "{epoch_mismatch}"
    );
}

#[test]
fn multi_child_wrap_blocks_retry_when_any_child_blocks_retry() {
    let cases = [
        Error::wrap(
            "unexpected trailer after retryable status",
            vec![
                http(503, None),
                Error::sentinel(Sentinel::UnexpectedResponseBytes),
            ],
        ),
        Error::wrap(
            "egress denied alongside retryable sentinel",
            vec![
                Error::sentinel(Sentinel::Retryable),
                Error::sentinel(Sentinel::H3EgressDenied),
            ],
        ),
        Error::wrap(
            "closed alongside retryable status",
            vec![http(503, None), Error::sentinel(Sentinel::Closed)],
        ),
        Error::wrap(
            "nested transport alongside permanent sentinel",
            vec![
                transport(true, Some(http(503, None))),
                Error::sentinel(Sentinel::Permanent),
            ],
        ),
        transport(
            true,
            Some(Error::wrap(
                "nested idempotent transport alongside permanent sentinel",
                vec![transport(true, None), Error::sentinel(Sentinel::Permanent)],
            )),
        ),
    ];
    for error in cases {
        let with_context = error.clone().context("post /reply");
        for candidate in [error, with_context] {
            assert!(
                !candidate.is(Sentinel::Retryable) && !candidate.is_retryable(),
                "{candidate}"
            );
        }
    }
}

#[test]
fn non_retryable_http_statuses_block_idempotent_transport_retry() {
    for status in [202_u16, 300, 304] {
        let idempotent = transport(true, Some(http(status, None)));
        assert!(
            !idempotent.is(Sentinel::Retryable) && !idempotent.is_retryable(),
            "{status}: {idempotent}"
        );
        let not_sent = transport(
            false,
            Some(Error::not_sent("blocked", vec![http(status, None)])),
        );
        assert!(
            !not_sent.is(Sentinel::Retryable) && !not_sent.is_retryable(),
            "{status}: {not_sent}"
        );
    }
    for retryable_http in [
        http(500, None),
        http(503, None),
        http(429, None),
        http(401, Some("AUTH_EPOCH_MISMATCH")),
    ] {
        let wrapped = transport(true, Some(retryable_http));
        assert!(
            wrapped.is(Sentinel::Retryable) && wrapped.is_retryable(),
            "{wrapped}"
        );
    }
}

#[test]
fn transport_error_display_redacts_url_secrets() {
    let error = Error::transport(TransportError {
        op: "post".to_owned(),
        url: "https://user:secret@iris.test/reply?token=abc123&room=42#frag".to_owned(),
        idempotent: false,
        cause: None,
    });
    let text = error.to_string();
    for leaked in ["user", "secret", "abc123", "token", "room=42", "frag"] {
        assert!(!text.contains(leaked), "{text}");
    }
    assert!(text.contains("https://iris.test/reply"), "{text}");
}

#[test]
fn http_error_display_redacts_body_tokens() {
    let mut error = HttpError {
        status: 500,
        url: "/reply".to_owned(),
        retry_after: None,
        body: "error context Bearer abcdef1234567890 trailing".to_owned(),
        code: None,
    };
    assert!(!error.to_string().contains("abcdef1234567890"));
    error.body = "X-Iris-Secret: abcdef1234567890".to_owned();
    assert!(!error.to_string().contains("abcdef1234567890"));
    assert!(!format!("{error:?}").contains("abcdef1234567890"));
}

#[test]
fn http_error_display_and_debug_omit_the_query() {
    let error = HttpError {
        status: 500,
        url: "/rooms/1/nickname-history/search?match=exact&name=secret-nickname".to_owned(),
        retry_after: None,
        body: "boom".to_owned(),
        code: None,
    };
    let wrapped = Error::http(error.clone()).context("get /rooms/1/nickname-history/search");
    for text in [error.to_string(), format!("{error:?}"), wrapped.to_string()] {
        assert!(!text.contains("secret-nickname"), "{text}");
        assert!(text.contains("/rooms/1/nickname-history/search"), "{text}");
    }
    assert_eq!(
        error.to_string(),
        "iris /rooms/1/nickname-history/search returned 500: boom"
    );
}

#[test]
fn client_request_id_conflict_predicates() {
    let cases = [
        (
            http(409, Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED)).context("publish reply"),
            true,
            true,
        ),
        (
            http(
                409,
                Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH),
            ),
            false,
            true,
        ),
        (
            http(409, Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN)),
            false,
            true,
        ),
        (
            http(409, Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS)),
            false,
            true,
        ),
        (http(409, None), false, false),
        (http(409, Some("SOMETHING_ELSE")), false, false),
        (
            http(400, Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED)),
            false,
            false,
        ),
        (
            http(500, Some(HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED)),
            false,
            false,
        ),
        (Error::message("network unavailable"), false, false),
    ];
    for (error, pre_handoff, unrecoverable) in cases {
        assert_eq!(
            error.is_pre_handoff_client_request_id_conflict(),
            pre_handoff,
            "{error}"
        );
        assert_eq!(
            error.is_unrecoverable_client_request_id_conflict(),
            unrecoverable,
            "{error}"
        );
    }
}

#[test]
fn closed_transport_is_never_retryable() {
    let closed = Error::wrap(
        Sentinel::Closed.text(),
        vec![
            Error::sentinel(Sentinel::Closed),
            Error::message("connection closed"),
        ],
    );
    let error = transport(true, Some(closed)).context("post /reply");
    assert!(error.is_closed() && error.is_transport(), "{error}");
    assert!(!error.is_retryable(), "{error}");
    assert!(transport(true, None).is_retryable());
}

#[test]
fn each_level_displays_only_its_own_layer() {
    let cause = http(503, None).context("fetch epoch");
    let error = Error::not_sent("fetch epoch", vec![cause]).context("send reply");
    assert_eq!(
        levels(&error),
        [
            "send reply",
            "iris: request not sent: fetch epoch",
            "fetch epoch",
            "iris /reply returned 503",
        ]
    );
    assert_eq!(
        chain_text(&error),
        "send reply: iris: request not sent: fetch epoch: fetch epoch: iris /reply returned 503"
    );
    let marked = Error::not_sent("denied", vec![Error::sentinel(Sentinel::H3EgressDenied)]);
    assert!(std::error::Error::source(&marked).is_none());
}

#[test]
fn no_level_repeats_its_source_text() {
    let io = || std::io::Error::other("connection reset");
    let errors = [
        crate::transport::transport_failure(io()).context("post /reply"),
        Error::caused("build iris request", io()),
        Error::wrap(
            Sentinel::Closed.text(),
            vec![
                Error::sentinel(Sentinel::Closed),
                crate::transport::transport_failure(io()),
            ],
        ),
        transport(true, Some(Error::caused("connect iris.test:443", io()))).context("get /rooms"),
        Error::not_sent("discover authentication epoch", vec![http(503, None)]),
    ];
    for error in errors {
        let levels = levels(&error);
        for pair in levels.windows(2) {
            assert!(!pair[0].contains(&pair[1]), "{levels:?}");
        }
        assert!(
            chain_text(&error).contains("connection reset") || chain_text(&error).contains("503")
        );
    }
}

#[test]
fn wrapped_foreign_errors_are_their_own_sources() {
    let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
    let error = crate::transport::transport_failure(refused).context("post /reply");
    let io = std::error::Error::source(&error)
        .and_then(|source| source.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind);
    assert_eq!(io, Some(std::io::ErrorKind::ConnectionRefused));
    assert_eq!(levels(&error).len(), 2);
}

fn levels(error: &Error) -> Vec<String> {
    std::iter::successors(Some(error as &dyn std::error::Error), |error| {
        error.source()
    })
    .map(ToString::to_string)
    .collect()
}

#[test]
fn foreign_causes_stay_reachable_through_transport_errors() {
    let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
    let cause = Error::caused("dial tcp 127.0.0.1:1: connection refused", refused);
    let error = transport(true, Some(cause)).context("get /rooms");
    let found = std::iter::successors(Some(&error as &dyn std::error::Error), |error| {
        error.source()
    })
    .find_map(|error| error.downcast_ref::<std::io::Error>())
    .map(std::io::Error::kind);
    assert_eq!(found, Some(std::io::ErrorKind::ConnectionRefused));
    let typed = error.transport_error().expect("transport error");
    let through_struct = std::error::Error::source(typed).map(ToString::to_string);
    assert_eq!(
        through_struct.as_deref(),
        Some("dial tcp 127.0.0.1:1: connection refused")
    );
    assert!(error.is_retryable() && error.is_transport());
}
