//! The IRC transport: TLS on 6697 when the server offers it, plain TCP on
//! 6667 otherwise. Many XDCC networks present self-signed or mismatched
//! certificates, so a TLS handshake that fails verification is retried
//! without it (as mIRC's "accept invalid certificate" does), and the log says so.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a read waits for the server before the worker gets a turn to
/// look at its commands and timers.
pub const READ_POLL: Duration = Duration::from_millis(100);

pub enum Stream {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

impl Stream {
    /// The address of the connection on this computer.
    pub fn local_ip(&self) -> Option<std::net::IpAddr> {
        let tcp = match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        };
        tcp.local_addr().ok().map(|a| a.ip())
    }
}

/// Whether a read error only means nothing arrived before the read timeout.
pub fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// Connect to `host`, trying TLS first. `log` hears about each attempt.
pub fn connect(host: &str, log: &mut dyn FnMut(String)) -> Result<Stream, String> {
    match tcp(host, 6697) {
        Ok(stream) => match handshake(host, stream, verifying_config()) {
            Ok(s) => {
                log(format!("Connected to {host}:6697 (TLS)"));
                return Ok(s);
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                log(format!(
                    "TLS certificate rejected ({e}), retrying unverified"
                ));
                if let Ok(s) = tcp(host, 6697).and_then(|tcp| {
                    handshake(host, tcp, unverified_config()).map_err(|e| e.to_string())
                }) {
                    log(format!(
                        "Connected to {host}:6697 (TLS, certificate not verified)"
                    ));
                    return Ok(s);
                }
            }
            // macOS reports a read timeout as EAGAIN, "Resource
            // temporarily unavailable": say what it means
            Err(e) if is_timeout(&e) => log("TLS on 6697 failed: the handshake timed out".into()),
            Err(e) => log(format!("TLS on 6697 failed: {e}")),
        },
        Err(e) => log(format!("{host}:6697: {e}")),
    }
    let tcp = tcp(host, 6667).map_err(|e| format!("could not connect to {host}: {e}"))?;
    tcp.set_read_timeout(Some(READ_POLL))
        .map_err(|e| e.to_string())?;
    log(format!("Connected to {host}:6667"));
    Ok(Stream::Plain(tcp))
}

/// TCP to the first address of `host` that answers, IPv4 first: a
/// black-holed IPv6 route would otherwise use up the whole timeout.
fn tcp(host: &str, port: u16) -> Result<TcpStream, String> {
    let mut addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("could not resolve: {e}"))?
        .collect();
    addrs.sort_by_key(SocketAddr::is_ipv6);
    let mut last = "no addresses".to_string();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                let _ = s.set_write_timeout(Some(Duration::from_secs(15)));
                return Ok(s);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

fn handshake(host: &str, mut tcp: TcpStream, config: Arc<ClientConfig>) -> io::Result<Stream> {
    let name = ServerName::try_from(host.to_string())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let mut conn = ClientConnection::new(config, name).map_err(io::Error::other)?;
    tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    while conn.is_handshaking() {
        conn.complete_io(&mut tcp)?;
    }
    tcp.set_read_timeout(Some(READ_POLL))?;
    Ok(Stream::Tls(Box::new(StreamOwned::new(conn, tcp))))
}

/// `ring`, not the `aws-lc-rs` default, which needs CMake and (Windows)
/// NASM to build.
fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    static PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();
    PROVIDER
        .get_or_init(|| Arc::new(rustls::crypto::ring::default_provider()))
        .clone()
}

/// The OS trust store, or Mozilla's bundled roots where it is empty
/// (minimal Linux containers).
fn verifying_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(cert);
            }
            if roots.is_empty() {
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            }
            Arc::new(
                ClientConfig::builder_with_provider(crypto_provider())
                    .with_safe_default_protocol_versions()
                    .expect("ring supports the default protocol versions")
                    .with_root_certificates(roots)
                    .with_no_client_auth(),
            )
        })
        .clone()
}

fn unverified_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            Arc::new(
                ClientConfig::builder_with_provider(crypto_provider())
                    .with_safe_default_protocol_versions()
                    .expect("ring supports the default protocol versions")
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(AcceptAnyCert(crypto_provider())))
                    .with_no_client_auth(),
            )
        })
        .clone()
}

/// Accepts any certificate. Signatures are still checked by the real
/// provider: only the identity checks are skipped, not a malformed handshake.
#[derive(Debug)]
struct AcceptAnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AcceptAnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "connects to a live IRC network"]
    fn connects_to_a_live_network_over_tls() {
        let mut log = Vec::new();
        let mut stream = connect("irc.rizon.net", &mut |l| log.push(l)).expect("connect");
        println!("{log:?}");
        assert!(matches!(stream, Stream::Tls(_)), "{log:?}");
        stream
            .write_all(b"NICK dltest4821\r\nUSER dltest4821 0 * :t\r\n")
            .unwrap();
        let mut seen = String::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut buf = [0u8; 4096];
        while !seen.contains(" 001 ") && std::time::Instant::now() < deadline {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => seen.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(_) => {}
            }
            if let Some(token) = seen.lines().find_map(|l| l.strip_prefix("PING ")) {
                let pong = format!("PONG {token}\r\n");
                stream.write_all(pong.as_bytes()).unwrap();
                seen = seen.replace("PING ", "PING-ANSWERED ");
            }
        }
        let _ = stream.write_all(b"QUIT\r\n");
        assert!(seen.contains(" 001 "), "not registered: {seen}");
    }
}
