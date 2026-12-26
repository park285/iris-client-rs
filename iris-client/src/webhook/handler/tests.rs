use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http::{HeaderValue, Method, Request, StatusCode, header};
use http_body_util::Full;

use super::{
    Admission, BoxError, Handler, HandlerBuilder, MessageAdmitter, Metrics, SetOnceNonceStore,
};
use crate::hmac::IRIS_MESSAGE_ID;
use crate::webhook::Message;
use crate::webhooksign::sign_with;

mod admission;
mod body;
mod signature;

const TOKEN: &str = "token";
const VALID_BODY: &str = r#"{"messageId":"webhook-test-message-id","text":"hello","room":"room-1","sender":"tester","userId":"user-1"}"#;
const VALID_ID: &str = "webhook-test-message-id";

#[derive(Default)]
struct Counters {
    requests: AtomicUsize,
    unauthorized: AtomicUsize,
    bad_request: AtomicUsize,
    duplicate: AtomicUsize,
    enqueue_failure: AtomicUsize,
    accepted: AtomicUsize,
    decode_latency_nanos: AtomicUsize,
    handler_duration_calls: AtomicUsize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Counts {
    requests: usize,
    unauthorized: usize,
    bad_request: usize,
    duplicate: usize,
    enqueue_failure: usize,
    accepted: usize,
}

const ZERO: Counts = Counts {
    requests: 0,
    unauthorized: 0,
    bad_request: 0,
    duplicate: 0,
    enqueue_failure: 0,
    accepted: 0,
};
const REQUESTED: Counts = Counts {
    requests: 1,
    ..ZERO
};
const UNAUTHORIZED: Counts = Counts {
    unauthorized: 1,
    ..REQUESTED
};
const BAD_REQUEST: Counts = Counts {
    bad_request: 1,
    ..REQUESTED
};
const DUPLICATE: Counts = Counts {
    duplicate: 1,
    ..REQUESTED
};
const ENQUEUE_FAILURE: Counts = Counts {
    enqueue_failure: 1,
    ..REQUESTED
};
const ACCEPTED: Counts = Counts {
    accepted: 1,
    ..REQUESTED
};

impl Counters {
    fn counts(&self) -> Counts {
        Counts {
            requests: self.requests.load(Ordering::SeqCst),
            unauthorized: self.unauthorized.load(Ordering::SeqCst),
            bad_request: self.bad_request.load(Ordering::SeqCst),
            duplicate: self.duplicate.load(Ordering::SeqCst),
            enqueue_failure: self.enqueue_failure.load(Ordering::SeqCst),
            accepted: self.accepted.load(Ordering::SeqCst),
        }
    }
}

struct SharedMetrics(Arc<Counters>);

impl Metrics for SharedMetrics {
    fn observe_request(&self) {
        self.0.requests.fetch_add(1, Ordering::SeqCst);
    }

    fn observe_unauthorized(&self) {
        self.0.unauthorized.fetch_add(1, Ordering::SeqCst);
    }

    fn observe_bad_request(&self) {
        self.0.bad_request.fetch_add(1, Ordering::SeqCst);
    }

    fn observe_duplicate(&self) {
        self.0.duplicate.fetch_add(1, Ordering::SeqCst);
    }

    fn observe_enqueue_failure(&self) {
        self.0.enqueue_failure.fetch_add(1, Ordering::SeqCst);
    }

    fn observe_accepted(&self) {
        self.0.accepted.fetch_add(1, Ordering::SeqCst);
    }

    fn observe_decode_latency(&self, elapsed: Duration) {
        let nanos = usize::try_from(elapsed.as_nanos()).unwrap_or(usize::MAX);
        self.0
            .decode_latency_nanos
            .fetch_add(nanos, Ordering::SeqCst);
    }

    fn observe_handler_duration(&self, _elapsed: Duration) {
        self.0.handler_duration_calls.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy)]
enum Behavior {
    Accept,
    Duplicate,
    Fail,
    Block,
    Delayed(Duration),
}

type Admitted = Arc<Mutex<Vec<(Message, Bytes)>>>;

#[derive(Clone)]
struct Recorder {
    admitted: Admitted,
    behavior: Behavior,
}

impl MessageAdmitter for Recorder {
    fn admit_message(
        &self,
        message: &Message,
        body: &Bytes,
    ) -> impl Future<Output = Result<Admission, BoxError>> + Send {
        self.admitted
            .lock()
            .expect("admitted")
            .push((message.clone(), body.clone()));
        let behavior = self.behavior;
        async move {
            match behavior {
                Behavior::Accept => Ok(Admission::Accepted),
                Behavior::Duplicate => Ok(Admission::AlreadyAdmitted),
                Behavior::Fail => Err("commit failed".into()),
                Behavior::Block => std::future::pending().await,
                Behavior::Delayed(delay) => {
                    tokio::time::sleep(delay).await;
                    Ok(Admission::Accepted)
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum NonceBehavior {
    Memory,
    Fail,
    Stall,
    Delayed(Duration),
}

type Nonces = Arc<Mutex<HashMap<String, Duration>>>;

#[derive(Clone)]
struct NonceStore {
    seen: Nonces,
    calls: Arc<AtomicUsize>,
    behavior: NonceBehavior,
}

impl SetOnceNonceStore for NonceStore {
    fn is_duplicate(
        &self,
        key: &str,
        ttl: Duration,
    ) -> impl Future<Output = Result<bool, BoxError>> + Send {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let behavior = self.behavior;
        let outcome = match behavior {
            NonceBehavior::Memory | NonceBehavior::Delayed(_) => Ok(self
                .seen
                .lock()
                .expect("nonces")
                .insert(key.to_owned(), ttl)
                .is_some()),
            NonceBehavior::Fail | NonceBehavior::Stall => Err(BoxError::from("nonce store down")),
        };
        async move {
            match behavior {
                NonceBehavior::Stall => std::future::pending::<()>().await,
                NonceBehavior::Delayed(delay) => tokio::time::sleep(delay).await,
                NonceBehavior::Memory | NonceBehavior::Fail => {}
            }
            outcome
        }
    }
}

type TestHandler = Handler<Recorder, NonceStore>;
type TestBuilder = HandlerBuilder<Recorder, NonceStore>;

struct Fixture {
    handler: Arc<TestHandler>,
    admitted: Admitted,
    nonces: Nonces,
    nonce_calls: Arc<AtomicUsize>,
    counters: Arc<Counters>,
}

impl Fixture {
    fn with(
        behavior: Behavior,
        nonce: NonceBehavior,
        configure: impl FnOnce(TestBuilder) -> TestBuilder,
    ) -> Self {
        let admitted = Admitted::default();
        let nonces = Nonces::default();
        let nonce_calls = Arc::new(AtomicUsize::new(0));
        let counters = Arc::new(Counters::default());
        let builder = Handler::builder(
            Recorder {
                admitted: Arc::clone(&admitted),
                behavior,
            },
            NonceStore {
                seen: Arc::clone(&nonces),
                calls: Arc::clone(&nonce_calls),
                behavior: nonce,
            },
        )
        .token(TOKEN)
        .metrics(SharedMetrics(Arc::clone(&counters)));
        let handler = configure(builder).build().expect("handler");
        Self {
            handler: Arc::new(handler),
            admitted,
            nonces,
            nonce_calls,
            counters,
        }
    }

    fn new() -> Self {
        Self::with(Behavior::Accept, NonceBehavior::Memory, |builder| builder)
    }

    fn handler_mut(&mut self) -> &mut TestHandler {
        Arc::get_mut(&mut self.handler).expect("unshared handler")
    }

    fn admission_count(&self) -> usize {
        self.admitted.lock().expect("admitted").len()
    }

    fn take_admission(&self) -> (Message, Bytes) {
        let mut admitted = self.admitted.lock().expect("admitted");
        assert_eq!(admitted.len(), 1);
        admitted.pop().expect("one admission")
    }

    async fn status(&self, request: Request<Full<Bytes>>) -> StatusCode {
        self.handler.handle(request).await
    }

    async fn valid_status_at(&self, nonce: &str, timestamp: i64) -> StatusCode {
        self.status(signed_at(VALID_BODY, VALID_ID, nonce, timestamp))
            .await
    }
}

fn now_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis();
    i64::try_from(millis).expect("millis")
}

fn client_request(body: &str, message_id: &str) -> Request<Bytes> {
    Request::builder()
        .method(Method::POST)
        .uri("http://bot.test/webhook/iris")
        .header(IRIS_MESSAGE_ID, message_id)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Bytes::copy_from_slice(body.as_bytes()))
        .expect("request")
}

fn server_request(request: Request<Bytes>) -> Request<Full<Bytes>> {
    let (mut parts, body) = request.into_parts();
    let authority = parts.uri.authority().expect("authority").as_str();
    parts.headers.insert(
        header::HOST,
        HeaderValue::from_str(authority).expect("host"),
    );
    parts.uri = parts
        .uri
        .path_and_query()
        .expect("path")
        .as_str()
        .parse()
        .expect("origin form");
    Request::from_parts(parts, Full::new(body))
}

fn signed_at(body: &str, message_id: &str, nonce: &str, timestamp: i64) -> Request<Full<Bytes>> {
    let mut request = client_request(body, message_id);
    sign_with(&mut request, TOKEN, &timestamp.to_string(), nonce).expect("sign");
    server_request(request)
}

fn signed(body: &str, message_id: &str, nonce: &str) -> Request<Full<Bytes>> {
    signed_at(body, message_id, nonce, now_ms())
}

fn with_header(
    mut request: Request<Full<Bytes>>,
    name: &http::HeaderName,
    value: &str,
) -> Request<Full<Bytes>> {
    request
        .headers_mut()
        .insert(name, HeaderValue::from_str(value).expect("value"));
    request
}

fn body_with_message_id(message_id: &str) -> String {
    format!(
        r#"{{"messageId":"{message_id}","text":"hello","room":"room-1","sender":"tester","userId":"user-1"}}"#
    )
}

fn unsigned_request() -> Request<Full<Bytes>> {
    Request::builder()
        .method(Method::POST)
        .uri("/webhook/iris")
        .header(header::HOST, "bot.test")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from_static(VALID_BODY.as_bytes())))
        .expect("request")
}

fn get_request() -> Request<Full<Bytes>> {
    Request::builder()
        .method(Method::GET)
        .uri("/webhook/iris")
        .body(Full::new(Bytes::new()))
        .expect("request")
}
