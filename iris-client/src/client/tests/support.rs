use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode, header};
use http_body::{Body, Frame, SizeHint};
use http_body_util::BodyExt;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::Sleep;

use super::peer::Peer;
use crate::client::{Client, ClientBuilder};
use crate::hmac::{
    IRIS_BODY_SHA256, IRIS_NONCE, IRIS_SIGNATURE, IRIS_TIMESTAMP, Signer, sha256_hex,
};
use crate::request_target::canonical_request_target;

pub const TOKEN: &str = "synthetic-epoch-test-token";
pub const EPOCH: &str = "000102030405060708090a0b0c0d0e0f";
pub const NEXT_EPOCH: &str = "101112131415161718191a1b1c1d1e1f";
pub const EPOCH_MISMATCH: &str =
    r#"{"message":"authentication epoch changed","code":"AUTH_EPOCH_MISMATCH"}"#;
pub const ACCEPTED: &str =
    r#"{"success":true,"delivery":"queued","requestId":"reply-123","room":"room-a","type":"text"}"#;

#[derive(Clone, Debug)]
pub struct Recorded {
    pub method: Method,
    pub target: String,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Recorded {
    pub fn path(&self) -> &str {
        self.target
            .split_once('?')
            .map_or(self.target.as_str(), |(path, _)| path)
    }

    pub fn is_discovery(&self) -> bool {
        self.path().ends_with("/auth/epoch")
    }

    pub fn header(&self, name: &HeaderName) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn has_signing_headers(&self) -> bool {
        [
            &IRIS_TIMESTAMP,
            &IRIS_NONCE,
            &IRIS_SIGNATURE,
            &IRIS_BODY_SHA256,
        ]
        .into_iter()
        .any(|name| self.headers.contains_key(name))
    }

    pub fn epoch(&self) -> Option<&str> {
        self.header(&IRIS_NONCE)
            .and_then(|nonce| nonce.split_once('.'))
            .map(|(epoch, _)| epoch)
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("request body is JSON")
    }

    pub fn signed_under(&self, prefix: &str, epoch: &str) -> bool {
        let fields = (
            self.header(&IRIS_TIMESTAMP),
            self.header(&IRIS_NONCE),
            self.header(&IRIS_SIGNATURE),
            self.header(&IRIS_BODY_SHA256),
        );
        let (Some(timestamp), Some(nonce), Some(signature), Some(body_sha256)) = fields else {
            return false;
        };
        let Some(api_target) = self.target.strip_prefix(prefix) else {
            return false;
        };
        let Ok(target) = canonical_request_target(api_target) else {
            return false;
        };
        let suffix = nonce
            .strip_prefix(epoch)
            .and_then(|rest| rest.strip_prefix('.'));
        let random_ok = suffix.is_some_and(|random| {
            random.len() == 64
                && random
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        });
        let canonical = format!(
            "{}\n{target}\n{timestamp}\n{nonce}\n{body_sha256}",
            self.method.as_str().to_ascii_uppercase(),
        );
        random_ok
            && body_sha256 == sha256_hex(&self.body)
            && Signer::new(TOKEN).sign(canonical.as_bytes()) == signature.as_bytes()
    }

    pub fn signed(&self) -> bool {
        self.signed_under("", EPOCH)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Ending {
    Complete,
    DelayComplete,
    Stall,
    Fail,
}

pub struct ScriptBody {
    data: Option<Bytes>,
    length: u64,
    ending: Ending,
    flushed: Pin<Box<Sleep>>,
}

impl Body for ScriptBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        if let Some(data) = self.data.take() {
            return Poll::Ready(Some(Ok(Frame::data(data))));
        }
        match self.ending {
            Ending::Complete => Poll::Ready(None),
            Ending::DelayComplete => self.flushed.as_mut().poll(context).map(|()| None),
            Ending::Stall => Poll::Pending,
            Ending::Fail => self
                .flushed
                .as_mut()
                .poll(context)
                .map(|()| Some(Err(io::Error::other("injected body failure")))),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_none() && matches!(self.ending, Ending::Complete)
    }

    fn size_hint(&self) -> SizeHint {
        match self.ending {
            Ending::Complete => SizeHint::with_exact(self.length),
            Ending::DelayComplete | Ending::Stall | Ending::Fail => SizeHint::default(),
        }
    }
}

pub enum Reply {
    Respond {
        status: StatusCode,
        headers: Vec<(HeaderName, HeaderValue)>,
        body: Bytes,
        ending: Ending,
    },
    Abort,
    Reject,
}

impl Reply {
    pub fn text(status: u16, body: impl Into<Bytes>) -> Self {
        Self::Respond {
            status: StatusCode::from_u16(status).expect("status"),
            headers: Vec::new(),
            body: body.into(),
            ending: Ending::Complete,
        }
    }

    pub fn json(status: u16, body: impl Into<Bytes>) -> Self {
        Self::text(status, body).header(header::CONTENT_TYPE, "application/json")
    }

    pub fn header(mut self, name: HeaderName, value: &str) -> Self {
        if let Self::Respond { headers, .. } = &mut self {
            headers.push((
                name,
                HeaderValue::from_bytes(value.as_bytes()).expect("header value"),
            ));
        }
        self
    }

    pub fn delayed_fin(self) -> Self {
        self.ending(Ending::DelayComplete)
    }

    pub fn stalled(self) -> Self {
        self.ending(Ending::Stall)
    }

    pub fn failing(self) -> Self {
        self.ending(Ending::Fail)
    }

    fn ending(mut self, next: Ending) -> Self {
        if let Self::Respond { ending, .. } = &mut self {
            *ending = next;
        }
        self
    }

    pub fn epoch(epoch: &str) -> Self {
        Self::json(200, format!(r#"{{"epoch":"{epoch}"}}"#))
    }

    fn into_response(self) -> Result<Response<ScriptBody>, io::Error> {
        let Self::Respond {
            status,
            headers,
            body,
            ending,
        } = self
        else {
            return Err(io::Error::other("scripted connection abort"));
        };
        let mut response = Response::new(ScriptBody {
            length: body.len() as u64,
            data: (!body.is_empty()).then_some(body),
            ending,
            flushed: Box::pin(tokio::time::sleep(match ending {
                Ending::DelayComplete => Duration::from_millis(150),
                _ => Duration::from_millis(20),
            })),
        });
        *response.status_mut() = status;
        response.headers_mut().extend(headers);
        Ok(response)
    }
}

#[derive(Debug)]
pub struct Part<'a> {
    headers: &'a str,
    pub body: &'a [u8],
}

impl Part<'_> {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .split("\r\n")
            .filter_map(|line| line.split_once(": "))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(self.body).expect("part is JSON")
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub fn multipart(request: &Recorded) -> Vec<Part<'_>> {
    let content_type = request.header(&header::CONTENT_TYPE).expect("content type");
    let (_, boundary) = content_type.split_once("boundary=").expect("boundary");
    let opening = format!("--{boundary}\r\n");
    let separator = format!("\r\n--{boundary}");
    let mut rest = request
        .body
        .strip_prefix(opening.as_bytes())
        .expect("opening boundary");
    let mut parts = Vec::new();
    loop {
        let end = find(rest, separator.as_bytes()).expect("part separator");
        let raw = &rest[..end];
        let split = find(raw, b"\r\n\r\n").expect("part header end");
        parts.push(Part {
            headers: std::str::from_utf8(&raw[..split]).expect("part headers are UTF-8"),
            body: &raw[split + 4..],
        });
        rest = &rest[end + separator.len()..];
        if rest == b"--\r\n" {
            return parts;
        }
        rest = rest.strip_prefix(b"\r\n").expect("part break");
    }
}

#[derive(Clone, Debug)]
pub struct Turn {
    pub request: Recorded,
    pub attempt: usize,
    pub discovery: usize,
}

pub(super) type Handler =
    Arc<dyn Fn(Turn) -> Pin<Box<dyn Future<Output = Reply> + Send>> + Send + Sync>;

#[derive(Default)]
pub(super) struct Log {
    requests: Mutex<Vec<Recorded>>,
    attempts: AtomicUsize,
    discoveries: AtomicUsize,
}

impl Log {
    pub(super) fn record(&self, request: Recorded) -> Turn {
        let (attempt, discovery) = if request.is_discovery() {
            (
                self.attempts.load(Ordering::SeqCst),
                self.discoveries.fetch_add(1, Ordering::SeqCst) + 1,
            )
        } else {
            (
                self.attempts.fetch_add(1, Ordering::SeqCst) + 1,
                self.discoveries.load(Ordering::SeqCst),
            )
        };
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        Turn {
            request,
            attempt,
            discovery,
        }
    }
}

pub struct Server {
    pub address: SocketAddr,
    pub(super) log: Arc<Log>,
    pub(super) task: JoinHandle<()>,
    pub(super) peer: Option<Peer>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    pub fn url(&self) -> String {
        let scheme = if self.peer.is_some() { "https" } else { "http" };
        format!("{scheme}://{}", self.address)
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.log
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn protected(&self) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| !request.is_discovery())
            .collect()
    }

    pub fn attempts(&self) -> usize {
        self.log.attempts.load(Ordering::SeqCst)
    }

    pub fn discoveries(&self) -> usize {
        self.log.discoveries.load(Ordering::SeqCst)
    }

    pub fn builder(&self) -> ClientBuilder {
        let builder = Client::builder().base_url(self.url()).bot_token(TOKEN);
        match &self.peer {
            Some(peer) => builder
                .h3_ca_cert_file(&peer.authority.ca_file)
                .h3_server_name("localhost"),
            None => builder.unrestricted_http1_for_tests(),
        }
    }

    pub fn client(&self) -> Client {
        self.builder().build().expect("client")
    }
}

async fn record(log: &Log, request: http::Request<hyper::body::Incoming>) -> Turn {
    let (parts, body) = request.into_parts();
    let body = body
        .collect()
        .await
        .map_or_default(http_body_util::Collected::to_bytes);
    log.record(Recorded {
        method: parts.method,
        target: parts
            .uri
            .path_and_query()
            .map_or_else(String::new, |target| target.as_str().to_owned()),
        headers: parts.headers,
        body,
    })
}

async fn respond(
    handler: Handler,
    log: Arc<Log>,
    request: http::Request<hyper::body::Incoming>,
) -> Result<Response<ScriptBody>, io::Error> {
    handler(record(&log, request).await).await.into_response()
}

async fn serve_connection(stream: tokio::net::TcpStream, handler: Handler, log: Arc<Log>) {
    let service =
        service_fn(move |request| respond(Arc::clone(&handler), Arc::clone(&log), request));
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

async fn accept(listener: TcpListener, handler: Handler, log: Arc<Log>) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(serve_connection(
            stream,
            Arc::clone(&handler),
            Arc::clone(&log),
        ));
    }
}

pub async fn serve<F, R>(handler: F) -> Server
where
    F: Fn(Turn) -> R + Send + Sync + 'static,
    R: Future<Output = Reply> + Send + 'static,
{
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .await
        .expect("bind test server");
    let address = listener.local_addr().expect("test server address");
    let handler: Handler = Arc::new(move |turn| Box::pin(handler(turn)));
    let log = Arc::new(Log::default());
    let task = tokio::spawn(accept(listener, handler, Arc::clone(&log)));
    Server {
        address,
        log,
        task,
        peer: None,
    }
}

pub async fn serve_protected<F, R>(handler: F) -> Server
where
    F: Fn(Turn) -> R + Send + Sync + 'static,
    R: Future<Output = Reply> + Send + 'static,
{
    let handler = Arc::new(handler);
    serve(move |turn: Turn| {
        let handler = Arc::clone(&handler);
        async move {
            if turn.request.is_discovery() {
                Reply::epoch(EPOCH)
            } else {
                handler(turn).await
            }
        }
    })
    .await
}

const MEDIA_METADATA: &str = r#"{"totalLength":2,"mimeType":"image/png","sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","eof":true,"mediaCount":1}"#;

pub fn media_reply(body: impl Into<Bytes>) -> Reply {
    Reply::text(200, body)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(HeaderName::from_static("x-iris-media"), MEDIA_METADATA)
}

pub fn success_for(request: &Recorded) -> Reply {
    let path = request.path();
    let body = if path.ends_with("/rooms") {
        r#"{"rooms":[]}"#
    } else if path.ends_with("/media/chunk") {
        return media_reply(Bytes::from_static(&[0, 0xff]));
    } else if path.ends_with("/query/recent-messages") {
        r#"{"chatId":42,"messages":[]}"#
    } else if path.ends_with("/reply") {
        let metadata = if request
            .header(&header::CONTENT_TYPE)
            .is_some_and(|value| value.starts_with("multipart/"))
        {
            multipart(request)[0].json()
        } else {
            request.json()
        };
        return Reply::json(
            202,
            serde_json::json!({
                "success": true, "delivery": "queued", "requestId": "reply-123",
                "room": metadata["room"], "type": metadata["type"],
            })
            .to_string(),
        );
    } else {
        r#"{"status":"ready"}"#
    };
    Reply::json(200, body)
}

pub async fn constant(reply: impl Fn() -> Reply + Send + Sync + 'static) -> Server {
    serve_protected(move |_| std::future::ready(reply())).await
}

pub async fn replying(status: u16, body: &'static str) -> Server {
    serve_protected(move |_| async move { Reply::json(status, body) }).await
}
