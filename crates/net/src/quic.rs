//! Links over QUIC (`quinn`):
//! - One high-priority bidirectional **control stream** per connection for handshakes, inputs,
//!   and per-tick updates.
//! - One lower-priority unidirectional **bulk stream** (server → client) for chunk columns, so
//!   bulk terrain transfers never stall player movement or tick updates.
//!
//! Networking runs on a single-threaded Tokio runtime on its own thread; the game only sees
//! [`Link`]s. Before framed messages begin on the control stream, the client writes an
//! unversioned 8-byte header ([`WIRE_MAGIC`] + [`PROTOCOL_VERSION`]) and the server replies with
//! `1` (OK) or `0` plus a UTF-8 refusal message, so mismatched builds always fail cleanly even
//! when message schemas change.
//!
//! The server persists its self-signed certificate and private key in the world directory when
//! provided, and clients log the server certificate's identity (encryption is always enabled;
//! full authentication can build on this persistent identity later).

use crate::link::{Link, Wire};
use crate::protocol::{PROTOCOL_VERSION, WIRE_MAGIC};
use anyhow::{Context, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use quinn::rustls;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

/// The game's default port (UDP).
pub const DEFAULT_PORT: u16 = 24600;
/// QUIC ALPN identifier.
const ALPN: &[u8] = b"lambda-survival/1";
/// Largest control frame accepted from a client (64 KiB).
const CLIENT_MAX_FRAME: usize = 64 << 10;
/// Largest control frame accepted from the server (4 MiB).
const SERVER_MAX_FRAME: usize = 4 << 20;
/// Largest bulk chunk frame accepted from the server (4 MiB).
const BULK_MAX_FRAME: usize = 4 << 20;
/// Largest unversioned refusal message read during the wire header check (4 KiB).
const MAX_REFUSAL_BYTES: usize = 4096;
/// Chunk size used when reading framed payloads incrementally (prevents eager huge allocations).
const READ_CHUNK: usize = 64 << 10;
/// Capacity of bounded outgoing/incoming queues per connection (frames).
const OUTGOING_QUEUE_CAP: usize = 256;
const INCOMING_QUEUE_CAP: usize = 512;
/// Maximum simultaneous connections accepted by the server.
const MAX_CONNECTIONS: usize = 128;
/// A connection that hears nothing for this long is closed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(20);
/// Keep-alives are sent this often when nothing else is.
const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// How long connecting or completing the initial wire handshake may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum time to wait for a final frame (e.g. `Refused` / `Kicked` / `Bye`) to be acknowledged
/// by the peer before closing the QUIC connection.
const CLOSE_FLUSH_TIMEOUT: Duration = Duration::from_secs(1);
/// Name the server's certificate is issued to (and clients ask for).
const SERVER_NAME: &str = "lambda-survival";
/// Filenames for the persistent server certificate and key when `cert_dir` is provided.
const CERT_FILE: &str = "server_cert.der";
const KEY_FILE: &str = "server_key.der";

/// Handle to a running QUIC listener; call [`shutdown`](Self::shutdown) (or drop) to close the
/// endpoint cleanly.
pub struct ListenerHandle {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl ListenerHandle {
    /// Signals the listener to stop accepting new connections, closes the endpoint, and joins
    /// the network thread.
    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ListenerHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Listens for connections on `port`. Each arrives as a link on the returned channel.
///
/// If `cert_dir` is `Some`, loads or persists the server's self-signed certificate and private
/// key in that directory so the server's identity stays stable across restarts.
pub fn listen<S, R>(port: u16, cert_dir: Option<&Path>) -> anyhow::Result<(Receiver<Link<S, R>>, ListenerHandle)>
where
    S: Serialize + Send + 'static,
    R: DeserializeOwned + Send + 'static,
{
    let (cert_der, key_der) = load_or_create_cert(cert_dir)?;
    log::info!("server certificate fingerprint: {}", cert_fingerprint(cert_der.as_ref()));
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut config =
        quinn::ServerConfig::with_crypto(Arc::new(quinn::crypto::rustls::QuicServerConfig::try_from(tls)?));
    config.transport_config(transport());

    let (links, incoming) = bounded(MAX_CONNECTIONS);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
    let thread = std::thread::Builder::new().name("network".into()).spawn(move || {
        let runtime = runtime();
        runtime.block_on(async move {
            let endpoint = match bind_server_endpoint(config, port) {
                Ok((endpoint, addr)) => {
                    let _ = ready_tx.send(Ok(addr));
                    endpoint
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
            loop {
                tokio::select! {
                    _ = &mut stop_rx => {
                        endpoint.close(0u32.into(), b"server shutdown");
                        let _ = tokio::time::timeout(CLOSE_FLUSH_TIMEOUT, endpoint.wait_idle()).await;
                        break;
                    }
                    incoming = endpoint.accept() => {
                        let Some(incoming) = incoming else { break };
                        let Ok(permit) = permits.clone().try_acquire_owned() else {
                            log::warn!("rejecting connection from {}: server full ({MAX_CONNECTIONS})", incoming.remote_address());
                            incoming.refuse();
                            continue;
                        };
                        let links = links.clone();
                        tokio::spawn(async move {
                            let remote = incoming.remote_address();
                            match accept(incoming, links, permit).await {
                                Ok(()) => log::info!("connection from {remote}"),
                                Err(e) => log::warn!("connection from {remote} failed: {e:#}"),
                            }
                        });
                    }
                }
            }
        });
    })?;
    let bound = ready_rx.recv().context("network thread")?.with_context(|| format!("listening on UDP port {port}"))?;
    log::info!("listening on UDP {bound}");
    Ok((incoming, ListenerHandle { stop: Some(stop_tx), thread: Some(thread) }))
}

/// Binds a dual-stack IPv6 UDP socket when supported, falling back to IPv4-only.
fn bind_server_endpoint(config: quinn::ServerConfig, port: u16) -> std::io::Result<(quinn::Endpoint, SocketAddr)> {
    let v6 = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port);
    match quinn::Endpoint::server(config.clone(), v6) {
        Ok(ep) => Ok((ep, v6)),
        Err(_) => {
            let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
            let ep = quinn::Endpoint::server(config, v4)?;
            Ok((ep, v4))
        }
    }
}

async fn accept<S, R>(
    incoming: quinn::Incoming,
    links: Sender<Link<S, R>>,
    permit: OwnedSemaphorePermit,
) -> anyhow::Result<()>
where
    S: Serialize + Send + 'static,
    R: DeserializeOwned + Send + 'static,
{
    let (connection, mut send, mut receive) = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let connection = incoming.await?;
        let (send, receive) = connection.accept_bi().await?;
        anyhow::Ok((connection, send, receive))
    })
    .await
    .context("handshake timed out")??;

    // Unversioned 8-byte wire header check before postcard frames begin.
    let mut header = [0u8; 8];
    tokio::time::timeout(CONNECT_TIMEOUT, receive.read_exact(&mut header))
        .await
        .context("wire header timed out")?
        .context("reading wire header")?;
    if header[..4] != WIRE_MAGIC {
        connection.close(0u32.into(), b"bad magic");
        bail!("invalid wire magic");
    }
    let protocol = u32::from_le_bytes(header[4..8].try_into().expect("4 bytes"));
    if protocol != PROTOCOL_VERSION {
        let reason = format!("protocol version {protocol}, but the server speaks {PROTOCOL_VERSION}");
        let bytes = reason.as_bytes();
        let _ = send.write_all(&[0u8]).await;
        let _ = send.write_all(&(bytes.len() as u32).to_le_bytes()).await;
        let _ = send.write_all(bytes).await;
        let _ = send.finish();
        let _ = tokio::time::timeout(CLOSE_FLUSH_TIMEOUT, send.stopped()).await;
        connection.close(0u32.into(), b"protocol mismatch");
        bail!("{reason}");
    }
    send.write_all(&[1u8]).await.context("writing wire handshake ok")?;

    let bulk_send = connection.open_uni().await.context("opening bulk stream")?;
    let _ = bulk_send.set_priority(-1);
    let _ = links.send(Link::new(wire_server(connection, send, receive, bulk_send, permit)));
    Ok(())
}

/// Parses `host`, `host:port`, `ipv6`, or `[ipv6]:port` into a [`SocketAddr`].
fn resolve_server_addr(address: &str) -> anyhow::Result<SocketAddr> {
    if let Ok(ip) = address.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, DEFAULT_PORT));
    }
    let with_port = if address.starts_with('[') {
        if address.contains("]:") { address.to_owned() } else { format!("{address}:{DEFAULT_PORT}") }
    } else if address.contains(':') {
        address.to_owned()
    } else {
        format!("{address}:{DEFAULT_PORT}")
    };
    with_port.to_socket_addrs()?.next().with_context(|| format!("no address for {address}"))
}

/// Connects to a server at `address` (`host`, `host:port`, bare IPv6, or `[ipv6]:port`).
pub fn connect<S, R>(address: &str) -> anyhow::Result<Link<S, R>>
where
    S: Serialize + Send + 'static,
    R: DeserializeOwned + Send + 'static,
{
    let server = resolve_server_addr(address)?;
    let mut crypto = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate))
        .with_no_client_auth();
    crypto.alpn_protocols = vec![ALPN.to_vec()];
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
                let (mut send, mut receive) = connection.open_bi().await?;
                // Unversioned wire header exchange.
                let mut header = [0u8; 8];
                header[..4].copy_from_slice(&WIRE_MAGIC);
                header[4..8].copy_from_slice(&PROTOCOL_VERSION.to_le_bytes());
                send.write_all(&header).await?;
                let mut status = [0u8; 1];
                tokio::time::timeout(CONNECT_TIMEOUT, receive.read_exact(&mut status))
                    .await
                    .context("wire handshake timed out")??;
                if status[0] == 0 {
                    let msg_bytes = read_frame(&mut receive, MAX_REFUSAL_BYTES).await.unwrap_or_default();
                    let reason = String::from_utf8_lossy(&msg_bytes);
                    bail!("the server refused: {reason}");
                } else if status[0] != 1 {
                    bail!("unexpected wire handshake status {}", status[0]);
                }
                anyhow::Ok((endpoint, connection, send, receive))
            };
            match connected.await {
                Ok((endpoint, connection, send, receive)) => {
                    let _ = result_tx.send(Ok(wire_client(connection, send, receive)));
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

/// Server-side wire: high-priority bidi control stream + low-priority uni bulk send stream.
fn wire_server(
    connection: quinn::Connection,
    mut send: quinn::SendStream,
    mut receive: quinn::RecvStream,
    mut bulk_send: quinn::SendStream,
    permit: OwnedSemaphorePermit,
) -> Wire {
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(OUTGOING_QUEUE_CAP);
    let (bulk_tx, mut bulk_rx) = mpsc::channel::<Vec<u8>>(OUTGOING_QUEUE_CAP);
    let (in_tx, in_rx) = bounded::<Vec<u8>>(INCOMING_QUEUE_CAP);
    let (_bulk_in_tx, bulk_in_rx) = bounded::<Vec<u8>>(1);
    let backlog = Arc::new(AtomicUsize::new(0));

    // Outgoing control frames (owns connection permit until teardown).
    tokio::spawn({
        let backlog = backlog.clone();
        let connection = connection.clone();
        async move {
            let _permit = permit;
            while let Some(bytes) = out_rx.recv().await {
                let len = bytes.len();
                let ok = write_frame(&mut send, &bytes).await;
                backlog.fetch_sub(len, Ordering::Relaxed);
                if !ok {
                    break;
                }
            }
            let _ = send.finish();
            let _ = tokio::time::timeout(CLOSE_FLUSH_TIMEOUT, send.stopped()).await;
            connection.close(0u32.into(), b"bye");
        }
    });

    // Outgoing bulk frames (chunk columns).
    tokio::spawn({
        let backlog = backlog.clone();
        async move {
            while let Some(bytes) = bulk_rx.recv().await {
                let len = bytes.len();
                let ok = write_frame(&mut bulk_send, &bytes).await;
                backlog.fetch_sub(len, Ordering::Relaxed);
                if !ok {
                    break;
                }
            }
            let _ = bulk_send.finish();
        }
    });

    // Incoming client control frames.
    tokio::spawn(async move {
        while let Ok(bytes) = read_frame(&mut receive, CLIENT_MAX_FRAME).await {
            if in_tx.send(bytes).is_err() {
                break;
            }
        }
    });

    Wire {
        send: Box::new({
            let backlog = backlog.clone();
            move |bytes| {
                let len = bytes.len();
                backlog.fetch_add(len, Ordering::Relaxed);
                if out_tx.try_send(bytes).is_ok() {
                    true
                } else {
                    backlog.fetch_sub(len, Ordering::Relaxed);
                    false
                }
            }
        }),
        receive: in_rx,
        send_bulk: Box::new({
            let backlog = backlog.clone();
            move |bytes| {
                let len = bytes.len();
                backlog.fetch_add(len, Ordering::Relaxed);
                if bulk_tx.try_send(bytes).is_ok() {
                    true
                } else {
                    backlog.fetch_sub(len, Ordering::Relaxed);
                    false
                }
            }
        }),
        receive_bulk: bulk_in_rx,
        backlog,
    }
}

/// Client-side wire: high-priority bidi control stream + background uni bulk receive stream.
fn wire_client(connection: quinn::Connection, mut send: quinn::SendStream, mut receive: quinn::RecvStream) -> Wire {
    let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(OUTGOING_QUEUE_CAP);
    let (in_tx, in_rx) = bounded::<Vec<u8>>(INCOMING_QUEUE_CAP);
    let (bulk_in_tx, bulk_in_rx) = bounded::<Vec<u8>>(INCOMING_QUEUE_CAP);
    let backlog = Arc::new(AtomicUsize::new(0));

    // Outgoing control frames.
    tokio::spawn({
        let backlog = backlog.clone();
        let connection = connection.clone();
        async move {
            while let Some(bytes) = out_rx.recv().await {
                let len = bytes.len();
                let ok = write_frame(&mut send, &bytes).await;
                backlog.fetch_sub(len, Ordering::Relaxed);
                if !ok {
                    break;
                }
            }
            let _ = send.finish();
            let _ = tokio::time::timeout(CLOSE_FLUSH_TIMEOUT, send.stopped()).await;
            connection.close(0u32.into(), b"bye");
        }
    });

    // Incoming server control frames.
    tokio::spawn(async move {
        while let Ok(bytes) = read_frame(&mut receive, SERVER_MAX_FRAME).await {
            if in_tx.send(bytes).is_err() {
                break;
            }
        }
    });

    // Incoming server bulk frames (lazily accepts the uni stream once the server writes to it).
    tokio::spawn(async move {
        if let Ok(mut bulk_recv) = connection.accept_uni().await {
            while let Ok(bytes) = read_frame(&mut bulk_recv, BULK_MAX_FRAME).await {
                if bulk_in_tx.send(bytes).is_err() {
                    break;
                }
            }
        }
    });

    Wire {
        send: Box::new({
            let backlog = backlog.clone();
            move |bytes| {
                let len = bytes.len();
                backlog.fetch_add(len, Ordering::Relaxed);
                if out_tx.try_send(bytes).is_ok() {
                    true
                } else {
                    backlog.fetch_sub(len, Ordering::Relaxed);
                    false
                }
            }
        }),
        receive: in_rx,
        send_bulk: Box::new(|_| false),
        receive_bulk: bulk_in_rx,
        backlog,
    }
}

async fn write_frame(send: &mut quinn::SendStream, bytes: &[u8]) -> bool {
    let Ok(len) = u32::try_from(bytes.len()) else { return false };
    send.write_all(&len.to_le_bytes()).await.is_ok() && send.write_all(bytes).await.is_ok()
}

/// Reads a length-prefixed frame incrementally in [`READ_CHUNK`] pieces so a malicious header
/// cannot force an eager multi-megabyte allocation before bytes actually arrive.
async fn read_frame(receive: &mut quinn::RecvStream, max_len: usize) -> Result<Vec<u8>, ()> {
    let mut header = [0u8; 4];
    receive.read_exact(&mut header).await.map_err(|_| ())?;
    let len = u32::from_le_bytes(header) as usize;
    if len > max_len {
        log::warn!("closing connection: {len}-byte frame exceeds limit {max_len}");
        return Err(());
    }
    let mut bytes = Vec::with_capacity(len.min(READ_CHUNK));
    let mut remaining = len;
    let mut buf = [0u8; READ_CHUNK];
    while remaining > 0 {
        let take = remaining.min(READ_CHUNK);
        receive.read_exact(&mut buf[..take]).await.map_err(|_| ())?;
        bytes.extend_from_slice(&buf[..take]);
        remaining -= take;
    }
    Ok(bytes)
}

fn load_or_create_cert(
    cert_dir: Option<&Path>,
) -> anyhow::Result<(rustls::pki_types::CertificateDer<'static>, rustls::pki_types::PrivateKeyDer<'static>)> {
    if let Some(dir) = cert_dir {
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);
        if cert_path.exists() && key_path.exists() {
            let cert_bytes = std::fs::read(&cert_path).with_context(|| format!("reading {}", cert_path.display()))?;
            let key_bytes = std::fs::read(&key_path).with_context(|| format!("reading {}", key_path.display()))?;
            let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key_bytes);
            return Ok((rustls::pki_types::CertificateDer::from(cert_bytes), key.into()));
        }
        let cert = rcgen::generate_simple_self_signed(vec![SERVER_NAME.into()]).context("making a certificate")?;
        let cert_der = cert.cert.der().clone();
        let key_bytes = cert.key_pair.serialize_der();
        if let Err(e) =
            std::fs::write(&cert_path, cert_der.as_ref()).and_then(|()| std::fs::write(&key_path, &key_bytes))
        {
            log::warn!("could not persist server certificate in {}: {e}", dir.display());
        }
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key_bytes);
        return Ok((cert_der, key.into()));
    }
    let cert = rcgen::generate_simple_self_signed(vec![SERVER_NAME.into()]).context("making a certificate")?;
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der());
    Ok((cert.cert.der().clone(), key.into()))
}

/// Formats a compact 64-bit hex fingerprint of a DER certificate for logging.
fn cert_fingerprint(der: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in der {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a Tokio runtime")
}

fn transport() -> Arc<quinn::TransportConfig> {
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(IDLE_TIMEOUT.try_into().expect("a valid timeout")));
    transport.keep_alive_interval(Some(KEEP_ALIVE));
    Arc::new(transport)
}

/// Accepts any server certificate while logging its fingerprint (see the module documentation).
#[derive(Debug)]
struct AnyCertificate;

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        log::info!("connected to server certificate fingerprint: {}", cert_fingerprint(end_entity.as_ref()));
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
