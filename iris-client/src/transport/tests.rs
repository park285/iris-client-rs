use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Method};
use http_body::Body;
use http_body_util::BodyExt;

use super::{Chunks, Outgoing};

#[tokio::test]
async fn request_assembly_preserves_the_target_headers_and_replayable_chunks() {
    let payload = [
        Bytes::from("first".to_owned()),
        Bytes::from_static(b"second"),
    ];
    for prefix in ["/tenant", "https://example.test/tenant"] {
        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        let message = Outgoing {
            method: Method::POST,
            target: "/reply?key=a%20b",
            headers,
            body: Chunks::multipart(payload.to_vec()),
        }
        .into_message(prefix)
        .unwrap();
        assert_eq!(message.uri(), format!("{prefix}/reply?key=a%20b").as_str());
        assert_eq!(message.headers()[CONTENT_LENGTH], "11");
        assert_eq!(message.headers()[CONTENT_TYPE], "application/octet-stream");
        let mut body = message.into_body();
        for part in &payload {
            let chunk = body.frame().await.unwrap().unwrap().into_data().unwrap();
            assert_eq!(chunk.as_ptr(), part.as_ptr());
            assert_eq!(&chunk, part);
        }
        assert!(body.is_end_stream());
    }
}

#[test]
fn empty_probe_has_no_entity_headers() {
    let request = Outgoing::get("/ready").into_message("/tenant").unwrap();
    assert_eq!(request.method(), Method::GET);
    assert!(request.headers().is_empty());
    assert!(request.body().is_end_stream());
}

#[test]
fn size_hint_counts_only_unsent_chunks() {
    let mut body = Chunks::multipart(vec![
        Bytes::from_static(b"abc"),
        Bytes::from_static(b"defg"),
    ]);
    let mut context = Context::from_waker(Waker::noop());
    let first = Pin::new(&mut body).poll_frame(&mut context);
    assert!(matches!(first, Poll::Ready(Some(Ok(_)))));
    assert_eq!(body.size_hint().exact(), Some(4));
    let _ = Pin::new(&mut body).poll_frame(&mut context);
    assert_eq!(body.size_hint().exact(), Some(0));
}
