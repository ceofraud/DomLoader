//! The IRC transport: TLS on 6697 when the server offers it, plain TCP on
//! 6667 otherwise. Many XDCC networks present self-signed or mismatched
//! certificates, so a TLS handshake that fails verification is retried
//! without it (as mIRC's "accept invalid certificate" does), and the log says so.
//!
//! Such a certificate is trusted on first use: its SHA-256 fingerprint is
//! remembered per server, in `irc_certificates.txt` beside the settings.
//! A later connection that shows the same one is as good as a verified one
//! for the saved NickServ password; one that shows another still connects
//! (downloads are public anyway), but the saved password isn't sent over it.
//!
//! A server that once spoke TLS is remembered too (`irc_tls.txt`), and is
//! never used unencrypted after that. A handshake that stalls (servers
//! hold back clients that reconnect quickly) is tried again in a while
//! rather than given up for plain 6667 at once.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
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
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>, Trust),
}

/// How far a TLS connection's certificate can be trusted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Verified against the trust store.
    Verified,
    /// Not verifiable, but the one this server showed before (or the first
    /// one it showed).
    Pinned,
    /// Not verifiable, and not the one this server showed before.
    Changed,
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s, _) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s, _) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s, _) => s.flush(),
        }
    }
}

impl Stream {
    /// Why a saved password shouldn't be sent over it, if it shouldn't:
    /// it isn't encrypted, or its certificate isn't the one seen before
    /// (someone may be in between).
    pub fn password_risk(&self) -> Option<&'static str> {
        match self {
            Stream::Plain(_) => Some("isn't encrypted"),
            Stream::Tls(_, Trust::Changed) => {
                Some("shows a different certificate than it did before")
            }
            Stream::Tls(_, Trust::Verified | Trust::Pinned) => None,
        }
    }

    /// The address of the connection on this computer.
    pub fn local_ip(&self) -> Option<std::net::IpAddr> {
        let tcp = match self {
            Stream::Plain(s) => s,
            Stream::Tls(s, _) => s.get_ref(),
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

/// How long to wait before trying TLS again after a handshake stalled.
pub const TLS_STALL_RETRY: Duration = Duration::from_secs(30);

/// Why a connection couldn't be made, and when to try again if that is
/// sooner or later than usual.
#[derive(Debug)]
pub struct ConnectError {
    pub message: String,
    pub retry_after: Option<Duration>,
}

impl ConnectError {
    fn new(message: String) -> Self {
        Self {
            message,
            retry_after: None,
        }
    }
}

/// Connect to `host`, trying TLS first. `log` hears about each attempt.
/// `after_stall`: the last attempt's TLS handshake stalled, so this one
/// may fall back to plain 6667 if it stalls again (unless the server
/// spoke TLS before: then never).
pub fn connect(
    host: &str,
    after_stall: bool,
    log: &mut dyn FnMut(String),
) -> Result<Stream, ConnectError> {
    let tls_hosts = tls_hosts_file();
    let mut stalled = false;
    match tcp(host, 6697) {
        Ok(stream) => match handshake(host, stream, verifying_config()) {
            Ok(s) => {
                log(format!("Connected to {host}:6697 (TLS)"));
                remember_host(&tls_hosts, host);
                return Ok(s);
            }
            // only a rejected certificate is retried unverified: rustls
            // reports every other protocol error as InvalidData too
            Err(e) if is_certificate_error(&e) => {
                log(format!(
                    "TLS certificate rejected ({e}), retrying unverified"
                ));
                match tcp(host, 6697).and_then(|tcp| {
                    handshake(host, tcp, unverified_config()).map_err(|e| e.to_string())
                }) {
                    Ok(Stream::Tls(s, _)) => {
                        let trust = fingerprint(&s.conn)
                            .map_or(Trust::Changed, |fp| pin(&pins_file(), host, &fp, log));
                        log(format!(
                            "Connected to {host}:6697 (TLS, certificate not verified)"
                        ));
                        remember_host(&tls_hosts, host);
                        return Ok(Stream::Tls(s, trust));
                    }
                    Ok(plain) => return Ok(plain),
                    Err(e) => log(format!("TLS on 6697 failed unverified too: {e}")),
                }
            }
            // macOS reports a read timeout as EAGAIN, "Resource
            // temporarily unavailable": say what it means
            Err(e) if is_timeout(&e) => {
                stalled = true;
                log("TLS on 6697 failed: the handshake timed out".into());
            }
            Err(e) => log(format!("TLS on 6697 failed: {e}")),
        },
        Err(e) => log(format!("{host}:6697: {e}")),
    }
    let retry_after = stalled.then_some(TLS_STALL_RETRY);
    if knows_host(&tls_hosts, host) {
        return Err(ConnectError {
            message: format!(
                "{host} offered TLS before, so it isn't used unencrypted; trying again later \
                 (if it no longer offers TLS, remove its line from {})",
                tls_hosts.display()
            ),
            retry_after,
        });
    }
    if stalled && !after_stall {
        // likely held back for reconnecting quickly: a plain connection
        // now would be one more quick reconnect, and unencrypted
        return Err(ConnectError {
            message: format!(
                "the TLS handshake with {host} stalled (the server may be holding back quick \
                 reconnects); trying TLS again in {}s",
                TLS_STALL_RETRY.as_secs()
            ),
            retry_after,
        });
    }
    let tcp = tcp(host, 6667)
        .map_err(|e| ConnectError::new(format!("could not connect to {host}: {e}")))?;
    tcp.set_read_timeout(Some(READ_POLL))
        .map_err(|e| ConnectError::new(e.to_string()))?;
    log(format!("Connected to {host}:6667"));
    Ok(Stream::Plain(tcp))
}

/// Whether a handshake failed on the server's certificate (self-signed,
/// expired, for another name), not on anything else.
fn is_certificate_error(e: &io::Error) -> bool {
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some_and(|e| matches!(e, rustls::Error::InvalidCertificate(_)))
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
    Ok(Stream::Tls(
        Box::new(StreamOwned::new(conn, tcp)),
        Trust::Verified,
    ))
}

/// The SHA-256 fingerprint of the server's certificate, in hex.
fn fingerprint(conn: &ClientConnection) -> Option<String> {
    let cert = conn.peer_certificates()?.first()?;
    let digest = ring::digest::digest(&ring::digest::SHA256, cert.as_ref());
    Some(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// A file of ours beside the settings; in tests, a folder of the test
/// run's own, so they never touch the user's.
fn data_file(name: &str) -> PathBuf {
    let dir = if cfg!(test) {
        std::env::temp_dir().join(format!("domloader-test-{}", std::process::id()))
    } else {
        eframe::storage_dir(crate::WINDOW_APP_ID).unwrap_or_else(std::env::temp_dir)
    };
    dir.join(name)
}

/// Where the fingerprints of certificates that couldn't be verified are
/// kept: one `host fingerprint` line each.
fn pins_file() -> PathBuf {
    data_file("irc_certificates.txt")
}

/// The servers that spoke TLS: one host a line.
fn tls_hosts_file() -> PathBuf {
    data_file("irc_tls.txt")
}

/// Serialises the read-modify-writes of our files: workers for different
/// networks may connect at once.
static FILES: Mutex<()> = Mutex::new(());

fn knows_host(file: &Path, host: &str) -> bool {
    let _guard = FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .any(|l| l.trim().eq_ignore_ascii_case(host))
}

/// Add `host` to `file` unless it is there. Best effort: a host that isn't
/// remembered is only trusted less.
fn remember_host(file: &Path, host: &str) {
    if knows_host(file, host) {
        return;
    }
    let _guard = FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut text = std::fs::read_to_string(file).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&host.to_ascii_lowercase());
    text.push('\n');
    let _ = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(file, text));
}

/// Check `fp`, the fingerprint of the certificate `host` just showed,
/// against the one kept in `file`, keeping it if there is none yet.
fn pin(file: &Path, host: &str, fp: &str, log: &mut dyn FnMut(String)) -> Trust {
    let _guard = FILES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let host = host.to_ascii_lowercase();
    let known = text.lines().find_map(|line| {
        let (h, f) = line.trim().split_once(' ')?;
        (h == host).then(|| f.trim().to_string())
    });
    match known {
        Some(known) if known == fp => Trust::Pinned,
        Some(known) => {
            log(format!(
                "The certificate of {host} changed: it was {known}, now it is {fp}. \
                 The saved NickServ password won't be sent. If the network changed its \
                 certificate, remove its line from {} to accept the new one.",
                file.display()
            ));
            Trust::Changed
        }
        None => {
            let mut text = text;
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!("{host} {fp}\n"));
            let saved = file
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(file, text));
            match saved {
                Ok(()) => log(format!(
                    "First connection to {host}: remembering its certificate ({fp})"
                )),
                Err(e) => log(format!(
                    "Could not remember the certificate of {host} ({e}); it is trusted this once"
                )),
            }
            Trust::Pinned
        }
    }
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
    fn a_certificate_is_trusted_on_first_use_and_a_changed_one_is_not() {
        let dir = std::env::temp_dir().join(format!("domloader-pins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("irc_certificates.txt");
        let mut log = Vec::new();
        let mut say = |l: String| log.push(l);
        assert_eq!(pin(&file, "irc.Example.net", "aa", &mut say), Trust::Pinned);
        assert_eq!(pin(&file, "irc.example.net", "aa", &mut say), Trust::Pinned);
        assert_eq!(
            pin(&file, "irc.example.net", "bb", &mut say),
            Trust::Changed
        );
        // the changed one doesn't replace the one kept
        assert_eq!(pin(&file, "irc.example.net", "aa", &mut say), Trust::Pinned);
        assert_eq!(pin(&file, "other.net", "bb", &mut say), Trust::Pinned);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "irc.example.net aa\nother.net bb\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_host_is_remembered_once_case_blind() {
        let dir = std::env::temp_dir().join(format!("domloader-tls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("irc_tls.txt");
        assert!(!knows_host(&file, "irc.example.net"));
        remember_host(&file, "irc.Example.net");
        remember_host(&file, "irc.example.net");
        assert!(knows_host(&file, "IRC.example.net"));
        assert!(!knows_host(&file, "other.net"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "irc.example.net\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_rejected_certificate_counts_as_one() {
        let cert = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        assert!(is_certificate_error(&cert));
        let other = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidMessage(rustls::InvalidMessage::InvalidContentType),
        );
        assert!(!is_certificate_error(&other));
        assert!(!is_certificate_error(&io::Error::from(
            io::ErrorKind::ConnectionReset
        )));
    }

    #[test]
    #[ignore = "connects to a live IRC network"]
    fn connects_to_a_live_network_over_tls() {
        let mut log = Vec::new();
        // the server may hold back a quick reconnect from this machine:
        // wait as the worker would, once
        let mut stream = match connect("irc.rizon.net", false, &mut |l| log.push(l)) {
            Ok(s) => s,
            Err(e) => {
                let wait = e.retry_after.expect(&e.message);
                std::thread::sleep(wait);
                connect("irc.rizon.net", false, &mut |l| log.push(l))
                    .unwrap_or_else(|e| panic!("{}: {log:?}", e.message))
            }
        };
        println!("{log:?}");
        assert!(matches!(stream, Stream::Tls(..)), "{log:?}");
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
