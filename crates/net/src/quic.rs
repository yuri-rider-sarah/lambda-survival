//! Links over QUIC (`quinn`): one reliable, ordered stream per connection for reliable
//! messages, and datagrams for unreliable ones.
//!
//! Networking runs on a Tokio runtime on a thread of its own; the game only sees [`Link`]s.
//! On the stream, each message is a frame: a `u32` length (little endian), then the message.
//!
//! The server presents a fresh self-signed certificate, and clients accept any certificate:
//! the connection is encrypted, but the server isn't authenticated (fine among friends; a
//! known server key or a password check can come later).

use crate::link::{Delivery, Link, Wire};
use anyhow::{Context, bail};
use bytes::Bytes;
use crossbeam_channel::{Receiver, Sender, unbounded};
use quinn::rustls;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

/// The game's default port (UDP).
pub const DEFAULT_PORT: u16 = 24600;
/// The largest frame accepted (bytes); larger ones close the connection.
const MAX_FRAME: usize = 16 << 20;
/// A connection that hears nothing for this long is closed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(20);
/// Keep-alives are sent this often when nothing else is.
const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// How long connecting may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Name the server's certificate is issued to (and clients ask for).
const SERVER_NAME: &str = "lambda-survival";

/// Listens for connections on `port`. Each arrives as a link on the returned channel. Runs until
/// the process ends.
pub fn listen<S, R>(port: u16) -> anyhow::Result<Receiver<Link<S, R>>>
where
    S: Serialize + Send + 'static,
    R: DeserializeOwned + Send + 'static,
{
    let cert = rcgen::generate_simple_self_signed(vec![SERVER_NAME.into()]).context("making a certificate")?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der());
    let mut config = quinn::ServerConfig::with_single_cert(vec![cert.cert.der().clone()], key.into())?;
    config.transport_config(transport());
    let (links, incoming) = unbounded();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("network".into()).spawn(move || {
        let runtime = runtime();
        runtime.block_on(async move {
            let endpoint = match quinn::Endpoint::server(config, SocketAddr::from(([0, 0, 0, 0], port))) {
                Ok(endpoint) => {
                    let _ = ready_tx.send(Ok(()));
                    endpoint
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            while let Some(incoming) = endpoint.accept().await {
                let links = links.clone();
                tokio::spawn(async move {
                    let remote = incoming.remote_address();
                    match accept(incoming, links).await {
                        Ok(()) => log::info!("connection from {remote}"),
                        Err(e) => log::warn!("connection from {remote} failed: {e:#}"),
                    }
                });
            }
        });
    })?;
    ready_rx.recv().context("network thread")?.with_context(|| format!("listening on UDP port {port}"))?;
    log::info!("listening on UDP port {port}");
    Ok(incoming)
}

async fn accept<S, R>(incoming: quinn::Incoming, links: Sender<Link<S, R>>) -> anyhow::Result<()>
where
    S: Serialize + Send + 'static,
    R: DeserializeOwned + Send + 'static,
{
    let connection = incoming.await?;
    // The client opens the stream (and writes its hello to it).
    let (send, receive) = connection.accept_bi().await?;
    let _ = links.send(Link::new(wire(connection, send, receive)));
    Ok(())
}

/// Connects to a server at `address` (`host` or `host:port`).
pub fn connect<S, R>(address: &str) -> anyhow::Result<Link<S, R>>
where
    S: Serialize + Send + 'static,
    R: DeserializeOwned + Send + 'static,
{
    let with_port = if address.contains(':') { address.to_owned() } else { format!("{address}:{DEFAULT_PORT}") };
    let server = with_port.to_socket_addrs()?.next().with_context(|| format!("no address for {address}"))?;
    let crypto = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate))
        .with_no_client_auth();
    let mut config = quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(crypto)?));
    config.transport_config(transport());

    let (result_tx, result_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("network".into()).spawn(move || {
        runtime().block_on(async move {
            let connected = async {
                let bind = if server.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
                let mut endpoint = quinn::Endpoint::client(bind.parse()?)?;
                endpoint.set_default_client_config(config);
                let connection = tokio::time::timeout(CONNECT_TIMEOUT, endpoint.connect(server, SERVER_NAME)?)
                    .await
                    .context("timed out")??;
                let (send, receive) = connection.open_bi().await?;
                anyhow::Ok((endpoint, connection, send, receive))
            };
            match connected.await {
                Ok((endpoint, connection, send, receive)) => {
                    let _ = result_tx.send(Ok(wire(connection, send, receive)));
                    // Keep the runtime (and so the connection) alive until it closes.
                    endpoint.wait_idle().await;
                }
                Err(e) => {
                    let _ = result_tx.send(Err(e));
                }
            }
        });
    })?;
    match result_rx.recv() {
        Ok(Ok(wire)) => Ok(Link::new(wire)),
        Ok(Err(e)) => Err(e).with_context(|| format!("connecting to {server}")),
        Err(_) => bail!("the network thread stopped"),
    }
}

/// The link's end of a connection: tasks moving bytes between it and the game.
fn wire(connection: quinn::Connection, mut send: quinn::SendStream, mut receive: quinn::RecvStream) -> Wire {
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(Delivery, Vec<u8>)>();
    let (in_tx, in_rx) = unbounded::<Vec<u8>>();
    let backlog = Arc::new(AtomicUsize::new(0));

    // Outgoing: frames on the stream, or datagrams.
    tokio::spawn({
        let (connection, backlog) = (connection.clone(), backlog.clone());
        async move {
            while let Some((delivery, bytes)) = out_rx.recv().await {
                let len = bytes.len();
                let sent = match delivery {
                    Delivery::Reliable => {
                        let header = (len as u32).to_le_bytes();
                        send.write_all(&header).await.is_ok() && send.write_all(&bytes).await.is_ok()
                    }
                    Delivery::Unreliable => {
                        // Too big for a datagram, or datagrams unsupported: dropped, as
                        // unreliable messages may be.
                        let _ = connection.send_datagram(Bytes::from(bytes));
                        true
                    }
                };
                backlog.fetch_sub(len, Ordering::Relaxed);
                if !sent {
                    break;
                }
            }
            // The game dropped its link (or the stream failed).
            let _ = send.finish();
            connection.close(0u32.into(), b"bye");
        }
    });

    // Incoming frames.
    tokio::spawn({
        let in_tx = in_tx.clone();
        async move {
            loop {
                let mut header = [0u8; 4];
                if receive.read_exact(&mut header).await.is_err() {
                    break;
                }
                let len = u32::from_le_bytes(header) as usize;
                if len > MAX_FRAME {
                    log::warn!("closing a connection: a {len}-byte frame");
                    break;
                }
                let mut bytes = vec![0; len];
                if receive.read_exact(&mut bytes).await.is_err() || in_tx.send(bytes).is_err() {
                    break;
                }
            }
        }
    });

    // Incoming datagrams.
    tokio::spawn({
        let connection = connection.clone();
        async move {
            while let Ok(datagram) = connection.read_datagram().await {
                if in_tx.send(datagram.to_vec()).is_err() {
                    break;
                }
            }
        }
    });

    Wire {
        send: Box::new({
            let backlog = backlog.clone();
            move |delivery, bytes| {
                backlog.fetch_add(bytes.len(), Ordering::Relaxed);
                out_tx.send((delivery, bytes)).is_ok()
            }
        }),
        receive: in_rx,
        backlog,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("a Tokio runtime")
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(IDLE_TIMEOUT.try_into().expect("a valid timeout")));
    transport.keep_alive_interval(Some(KEEP_ALIVE));
    Arc::new(transport)
}

/// Accepts any server certificate (see the module documentation).
#[derive(Debug)]
struct AnyCertificate;

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider().signature_verification_algorithms.supported_schemes()
    }
}
