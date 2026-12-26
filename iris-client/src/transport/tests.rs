use bytes::Bytes;
use http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Method};
use http_body::Body;
use http_body_util::BodyExt;

use super::{Chunks, Outgoing};
use crate::multipart::{Metadata, image_envelope};
use crate::types::{MediaMetadata, PartSpec};

fn upload(payload: &[Bytes; 8]) -> Chunks {
    let images: [_; 8] = std::array::from_fn(|index| PartSpec {
        index,
        data: &payload[index],
        content_type: "image/png",
        file_name: None,
    });
    let metadata = MediaMetadata {
        client_request_id: None,
        kind: "image_multiple",
        room: "room",
        thread_id: None,
        images: Some(&images),
        files: None,
    };
    let boundary = "test-boundary";
    let encoded = Metadata::encode(boundary.len(), &metadata).unwrap();
    let envelope = image_envelope(boundary, encoded, &images).unwrap();
    Chunks::Multipart {
        body: envelope.body,
        remaining: envelope.length,
    }
}

async fn next_data(body: &mut Chunks) -> Option<Bytes> {
    body.frame()
        .await
        .map(|frame| frame.unwrap().into_data().unwrap())
}

#[tokio::test]
async fn request_assembly_preserves_the_target_headers_and_replayable_chunks() {
    let payload = std::array::from_fn(|index| Bytes::from(vec![1; index + 1]));
    let body = upload(&payload);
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
            body: body.clone(),
        }
        .into_message(prefix)
        .unwrap();
        assert_eq!(message.uri(), format!("{prefix}/reply?key=a%20b").as_str());
        assert_eq!(message.headers()[CONTENT_TYPE], "application/octet-stream");
        let expected = message.headers()[CONTENT_LENGTH]
            .to_str()
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let mut body = message.into_body();
        let mut parts = payload.iter().peekable();
        let mut received = 0;
        while let Some(chunk) = next_data(&mut body).await {
            received += chunk.len();
            if let Some(part) = parts.next_if(|part| **part == chunk) {
                assert_eq!(chunk.as_ptr(), part.as_ptr());
            }
        }
        assert_eq!(received, expected);
        assert!(parts.next().is_none());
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

#[tokio::test]
async fn size_hint_counts_only_unsent_chunks() {
    let payload = std::array::from_fn(|_| Bytes::from_static(b"image"));
    let mut body = upload(&payload);
    let mut replay = body.clone();
    let mut remaining = body.size_hint().exact().unwrap();
    let head = next_data(&mut body).await.unwrap();
    let mut resumed = body.clone();
    remaining -= head.len() as u64;
    assert_eq!(body.size_hint().exact(), Some(remaining));
    assert_eq!(next_data(&mut replay).await, Some(head));
    while let Some(chunk) = next_data(&mut body).await {
        remaining -= chunk.len() as u64;
        assert_eq!(body.size_hint().exact(), Some(remaining));
        assert_eq!(next_data(&mut resumed).await.as_ref(), Some(&chunk));
        assert_eq!(next_data(&mut replay).await, Some(chunk));
    }
    assert_eq!(remaining, 0);
    for stream in [&mut body, &mut resumed, &mut replay] {
        assert!(stream.is_end_stream());
        assert_eq!(stream.size_hint().exact(), Some(0));
        assert!(next_data(stream).await.is_none());
    }
}
