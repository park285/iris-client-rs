use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use http_body::Body;

use super::Chunks;

#[test]
fn size_hint_counts_only_unsent_chunks() {
    let mut body = Chunks {
        chunks: VecDeque::from([Bytes::from_static(b"abc"), Bytes::from_static(b"defg")]),
        length: 7,
    };
    let mut context = Context::from_waker(Waker::noop());
    let first = Pin::new(&mut body).poll_frame(&mut context);
    assert!(matches!(first, Poll::Ready(Some(Ok(_)))));
    assert_eq!(body.size_hint().exact(), Some(4));
    let _ = Pin::new(&mut body).poll_frame(&mut context);
    assert_eq!(body.size_hint().exact(), Some(0));
}
