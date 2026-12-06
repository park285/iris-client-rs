use super::support::{ACCEPTED, EPOCH, Reply, replying, serve_protected};
use crate::client::{PATH_REPLY, SendOptions};

#[tokio::test]
async fn send_message_posts_signed_text_reply() {
    let server = replying(200, ACCEPTED).await;
    let client = server.client();
    let options = SendOptions {
        thread_id: Some("12345".to_owned()),
        ..SendOptions::default()
    };
    let accepted = client
        .send_message("room-a", "hello", &options)
        .await
        .expect("accepted");
    assert_eq!(accepted.request_id, "reply-123");
    assert_eq!(server.discoveries(), 1);
    let protected = server.protected();
    assert_eq!(protected.len(), 1);
    let request = &protected[0];
    assert_eq!(request.target, PATH_REPLY);
    assert!(request.signed());
    assert_eq!(request.epoch(), Some(EPOCH));
    assert_eq!(
        request.json(),
        serde_json::json!({"type": "text", "room": "room-a", "data": "hello", "threadId": "12345"})
    );
}

#[tokio::test]
async fn aborted_connection_is_a_transport_error() {
    let server = serve_protected(|_| async { Reply::Abort }).await;
    let error = server
        .client()
        .send_message("room-a", "hello", &SendOptions::default())
        .await
        .expect_err("aborted");
    assert!(error.is_transport(), "{error}");
    assert!(!error.is_retryable(), "{error}");
    assert_eq!(server.attempts(), 1);
}
