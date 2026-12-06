use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use quinn::crypto::rustls::QuicServerConfig;
use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls_pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tempfile::TempDir;
use tokio::sync::oneshot;

use super::support::TOKEN;
use crate::client::Client;

struct ReadyPeer {
    address: SocketAddr,
    ca_file: String,
    stop_sending: oneshot::Receiver<u64>,
    _directory: TempDir,
}

fn ready_peer(body_delay: Duration) -> ReadyPeer {
    let ca_key = KeyPair::generate().expect("CA key");
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("CA params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let ca = ca_params.self_signed(&ca_key).expect("CA certificate");
    let issuer = Issuer::new(ca_params, ca_key);
    let mut leaf = CertificateParams::new(vec!["localhost".to_owned()]).expect("leaf params");
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let leaf_key = KeyPair::generate().expect("leaf key");
    let certificate = leaf.signed_by(&leaf_key, &issuer).expect("leaf");
    let directory = tempfile::tempdir().expect("tempdir");
    let ca_file = directory.path().join("ca.pem");
    std::fs::write(&ca_file, ca.pem()).expect("write CA");
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .expect("TLS 1.3")
    .with_no_client_auth()
    .with_single_cert(
        vec![certificate.der().clone()],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
    )
    .expect("server certificate");
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let config = quinn::ServerConfig::with_crypto(Arc::new(
        QuicServerConfig::try_from(tls).expect("QUIC server config"),
    ));
    let endpoint = quinn::Endpoint::server(config, SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
        .expect("bind h3 peer");
    let (report, stop_sending) = oneshot::channel();
    let address = endpoint.local_addr().expect("h3 peer address");
    tokio::spawn(answer_once(endpoint, body_delay, report));
    ReadyPeer {
        address,
        ca_file: ca_file.to_str().expect("utf-8 path").to_owned(),
        stop_sending,
        _directory: directory,
    }
}

async fn answer_once(
    endpoint: quinn::Endpoint,
    body_delay: Duration,
    report: oneshot::Sender<u64>,
) {
    let quic = endpoint
        .accept()
        .await
        .expect("incoming")
        .await
        .expect("handshake");
    let mut h3 = h3::server::builder()
        .send_grease(false)
        .build::<_, Bytes>(h3_quinn::Connection::new(quic.clone()))
        .await
        .expect("h3 connection");
    let resolver = h3.accept().await.expect("accept").expect("request");
    let (_, stream) = resolver.resolve_request().await.expect("resolve");
    respond_late(stream, body_delay).await;
    let _ = report.send(quic.stats().frame_rx.stop_sending);
    quic.closed().await;
}

async fn respond_late(
    mut stream: h3::server::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>,
    body_delay: Duration,
) {
    stream
        .send_response(http::Response::new(()))
        .await
        .expect("response headers");
    tokio::time::sleep(body_delay).await;
    let _ = stream.send_data(Bytes::from_static(b"ready")).await;
    let _ = stream.finish().await;
}

#[tokio::test]
async fn ping_reads_a_late_ready_body_without_stopping_the_stream() {
    let peer = ready_peer(Duration::from_millis(50));
    let client = Client::builder()
        .base_url(format!("https://{}", peer.address))
        .bot_token(TOKEN)
        .h3_ca_cert_file(&peer.ca_file)
        .h3_server_name("localhost")
        .build()
        .expect("client");
    client.ping().await.expect("ping");
    let stopped = tokio::time::timeout(Duration::from_secs(5), peer.stop_sending)
        .await
        .expect("peer answered")
        .expect("peer report");
    client.close().await;
    assert_eq!(stopped, 0);
}
