use std::future::{Future, pending};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::{Buf, Bytes};
use h3::server::{RequestResolver, RequestStream};
use h3_quinn::BidiStream;
use quinn::crypto::rustls::QuicServerConfig;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tempfile::TempDir;

use super::support::{Ending, Handler, Log, Recorded, Reply, Server, Turn};

type Stream = RequestStream<BidiStream<Bytes>, Bytes>;
type Connections = Arc<Mutex<Vec<quinn::Connection>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Authority {
    pub ca_file: String,
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    _directory: TempDir,
}

pub fn authority() -> Authority {
    let ca_key = KeyPair::generate().expect("CA key");
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA params");
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "synthetic iris test CA");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let ca = ca_params.self_signed(&ca_key).expect("CA certificate");
    let issuer = Issuer::new(ca_params, ca_key);
    let mut leaf = CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
        .expect("leaf params");
    leaf.distinguished_name
        .push(DnType::CommonName, "localhost");
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().expect("leaf key");
    let certificate = leaf
        .signed_by(&leaf_key, &issuer)
        .expect("leaf certificate");
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("ca.pem");
    std::fs::write(&path, ca.pem()).expect("write CA");
    Authority {
        ca_file: path.to_str().expect("utf-8 path").to_owned(),
        chain: vec![certificate.der().clone()],
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
        _directory: directory,
    }
}

pub struct Peer {
    pub authority: Authority,
    connections: Connections,
    going_away: Arc<AtomicBool>,
}

impl Server {
    pub fn connections(&self) -> usize {
        self.peer
            .as_ref()
            .map_or(0, |peer| lock(&peer.connections).len())
    }

    pub fn go_away_after_each_request(&self) {
        if let Some(peer) = &self.peer {
            peer.going_away.store(true, Ordering::SeqCst);
        }
    }

    pub fn close_connections(&self) {
        if let Some(peer) = &self.peer {
            for connection in lock(&peer.connections).iter() {
                connection.close(0_u32.into(), b"peer closed");
            }
        }
    }
}

fn server_config(authority: &Authority) -> quinn::ServerConfig {
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .expect("TLS 1.3")
    .with_no_client_auth()
    .with_single_cert(authority.chain.clone(), authority.key.clone_key())
    .expect("server certificate");
    tls.alpn_protocols = vec![b"h3".to_vec()];
    quinn::ServerConfig::with_crypto(Arc::new(
        QuicServerConfig::try_from(tls).expect("QUIC server config"),
    ))
}

pub fn serve_h3<F, R>(handler: F) -> Server
where
    F: Fn(Turn) -> R + Send + Sync + 'static,
    R: Future<Output = Reply> + Send + 'static,
{
    let authority = authority();
    let endpoint = quinn::Endpoint::server(
        server_config(&authority),
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
    )
    .expect("bind h3 peer");
    let address = endpoint.local_addr().expect("h3 peer address");
    let handler: Handler = Arc::new(move |turn| Box::pin(handler(turn)));
    let log = Arc::new(Log::default());
    let connections = Connections::default();
    let going_away = Arc::new(AtomicBool::new(false));
    let shared = Shared {
        handler,
        log: Arc::clone(&log),
        connections: Arc::clone(&connections),
        going_away: Arc::clone(&going_away),
    };
    let task = tokio::spawn(accept(endpoint, shared));
    Server {
        address,
        log,
        task,
        peer: Some(Peer {
            authority,
            connections,
            going_away,
        }),
    }
}

#[derive(Clone)]
struct Shared {
    handler: Handler,
    log: Arc<Log>,
    connections: Connections,
    going_away: Arc<AtomicBool>,
}

async fn accept(endpoint: quinn::Endpoint, shared: Shared) {
    while let Some(incoming) = endpoint.accept().await {
        tokio::spawn(connection(incoming, shared.clone()));
    }
}

async fn connection(incoming: quinn::Incoming, shared: Shared) {
    let Ok(quic) = incoming.await else {
        return;
    };
    lock(&shared.connections).push(quic.clone());
    let Ok(mut h3) = h3::server::builder()
        .build::<_, Bytes>(h3_quinn::Connection::new(quic.clone()))
        .await
    else {
        return;
    };
    while let Ok(Some(resolver)) = h3.accept().await {
        tokio::spawn(exchange(
            resolver,
            Arc::clone(&shared.handler),
            Arc::clone(&shared.log),
            quic.clone(),
        ));
        if shared.going_away.load(Ordering::SeqCst) {
            let _ = h3.shutdown(0).await;
        }
    }
    if shared.going_away.load(Ordering::SeqCst) {
        pending::<()>().await;
    }
}

async fn exchange(
    resolver: RequestResolver<h3_quinn::Connection, Bytes>,
    handler: Handler,
    log: Arc<Log>,
    quic: quinn::Connection,
) {
    let Ok((request, mut stream)) = resolver.resolve_request().await else {
        return;
    };
    let mut body = Vec::new();
    while let Ok(Some(mut chunk)) = stream.recv_data().await {
        body.extend_from_slice(&chunk.copy_to_bytes(chunk.remaining()));
    }
    let (parts, ()) = request.into_parts();
    let turn = log.record(Recorded {
        method: parts.method,
        target: parts
            .uri
            .path_and_query()
            .map_or_else(String::new, |target| target.as_str().to_owned()),
        headers: parts.headers,
        body: Bytes::from(body),
    });
    answer(handler(turn).await, &mut stream, &quic).await;
}

async fn answer(reply: Reply, stream: &mut Stream, quic: &quinn::Connection) {
    let (status, headers, body, ending) = match reply {
        Reply::Respond {
            status,
            headers,
            body,
            ending,
        } => (status, headers, body, ending),
        Reply::Abort => {
            quic.close(0_u32.into(), b"scripted abort");
            return;
        }
        Reply::Reject => {
            stream.stop_stream(h3::error::Code::H3_REQUEST_REJECTED);
            return;
        }
    };
    let mut response = http::Response::new(());
    *response.status_mut() = status;
    response.headers_mut().extend(headers);
    let _ = stream.send_response(response).await;
    if !body.is_empty() {
        let _ = stream.send_data(body).await;
    }
    finish_stream(ending, stream).await;
}

async fn finish_stream(ending: Ending, stream: &mut Stream) {
    match ending {
        Ending::Complete => {
            let _ = stream.finish().await;
        }
        Ending::DelayComplete => {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let _ = stream.finish().await;
        }
        Ending::Stall => pending::<()>().await,
        Ending::Fail => stream.stop_stream(h3::error::Code::H3_INTERNAL_ERROR),
    }
}
