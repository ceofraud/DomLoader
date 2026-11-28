//! Receiving a file over DCC: parsing the bot's `DCC SEND` offer (and its
//! `DCC ACCEPT` answer to a resume), and the thread that connects to the
//! bot and writes the file.

use std::collections::BTreeSet;
use std::io::{Read, Seek, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::engine::{Event, Sink, Status};

/// A sender that sends nothing for this long is given up on.
const STALL_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// A parsed `DCC SEND <file> <ip> <port> <size> [token]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub filename: String,
    pub ip: Ipv4Addr,
    /// 0 for a passive (reverse) offer, where we would have to listen.
    pub port: u16,
    pub size: u64,
    /// The host the bot is on, from its IRC prefix: tried when the offered
    /// address doesn't answer (bots behind NAT often offer their LAN one).
    pub host: Option<String>,
}

/// Parse the arguments of a `DCC` CTCP (everything after `DCC`) as a SEND
/// offer. The filename may be quoted and contain spaces; the IP is a
/// dotted quad or the legacy 32-bit integer.
pub fn parse_send(args: &str) -> Option<Offer> {
    let rest = strip_verb(args, "SEND")?;
    // `<ip> <port> <size>`, or `<ip> 0 <size> <token>` for a passive offer
    let toks: Vec<&str> = rest.split_whitespace().collect();
    let n = toks.len();
    let trailing = if n >= 5 && toks[n - 3] == "0" { 4 } else { 3 };
    let (filename, nums) = split_filename(rest, trailing)?;
    Some(Offer {
        filename,
        ip: parse_ip(nums[0])?,
        port: nums[1].parse().ok()?,
        size: nums[2].parse().ok()?,
        host: None,
    })
}

/// Parse a `DCC ACCEPT <file> <port> <position>`: the port and position.
pub fn parse_accept(args: &str) -> Option<(u16, u64)> {
    let (_, nums) = split_filename(strip_verb(args, "ACCEPT")?, 2)?;
    Some((nums[0].parse().ok()?, nums[1].parse().ok()?))
}

fn strip_verb<'a>(args: &'a str, verb: &str) -> Option<&'a str> {
    let (head, rest) = args.trim_start().split_once(' ')?;
    head.eq_ignore_ascii_case(verb).then_some(rest)
}

/// Split the filename off the `trailing` fields after it. Quoted
/// (`"a b.mkv" …`) it ends at the closing quote; unquoted, everything
/// before the last `trailing` tokens is the name.
fn split_filename(s: &str, trailing: usize) -> Option<(String, Vec<&str>)> {
    let s = s.trim_start();
    if let Some(quoted) = s.strip_prefix('"') {
        let end = quoted.find('"')?;
        let nums: Vec<&str> = quoted[end + 1..].split_whitespace().collect();
        return (nums.len() >= trailing).then(|| (quoted[..end].to_string(), nums));
    }
    let toks: Vec<&str> = s.split_whitespace().collect();
    if toks.len() <= trailing {
        return None;
    }
    let split = toks.len() - trailing;
    Some((toks[..split].join(" "), toks[split..].to_vec()))
}

fn parse_ip(tok: &str) -> Option<Ipv4Addr> {
    if tok.contains('.') {
        return tok.parse().ok();
    }
    tok.parse::<u32>().ok().map(Ipv4Addr::from)
}

/// The paths transfers in this process are writing or about to resume, so
/// two offers of one file never share a `.part`.
static CLAIMED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// A destination reserved for one transfer, released when dropped.
pub struct Claim(PathBuf);

impl Claim {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        CLAIMED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// Where an offered file goes in `dir`, and how much of it is already there:
/// an earlier attempt's `.part` to resume (`Some(len)`), or a fresh name
/// that nothing is using.
pub fn destination(dir: &Path, filename: &str, size: u64) -> (Claim, Option<u64>) {
    let base = sanitize_filename(filename);
    let mut claimed = CLAIMED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for attempt in 0..10_000 {
        let path = numbered(dir, &base, attempt);
        if path.exists() || claimed.contains(&path) {
            continue;
        }
        let resume = match std::fs::metadata(part_path(&path)).map(|m| m.len()) {
            Ok(len) if len > 0 && len < size => Some(len),
            Ok(_) => continue,
            Err(_) => None,
        };
        claimed.insert(path.clone());
        return (Claim(path), resume);
    }
    (Claim(dir.join(base)), None)
}

fn numbered(dir: &Path, base: &str, attempt: usize) -> PathBuf {
    if attempt == 0 {
        return dir.join(base);
    }
    let p = Path::new(base);
    let stem = p
        .file_stem()
        .map_or_else(|| base.to_string(), |s| s.to_string_lossy().into_owned());
    match p.extension().map(|s| s.to_string_lossy()) {
        Some(e) if !e.is_empty() => dir.join(format!("{stem} ({attempt}).{e}")),
        _ => dir.join(format!("{stem} ({attempt})")),
    }
}

/// Where a download is written until it is complete.
pub fn part_path(dest: &Path) -> PathBuf {
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    PathBuf::from(part)
}

/// Strip path separators and other filesystem-hostile characters from a
/// bot-supplied filename (it is attacker-controlled). Leading dots go too,
/// so it can never be hidden or `..`.
pub fn sanitize_filename(name: &str) -> String {
    let mut out: String = name
        .chars()
        .filter(|c| {
            !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                && !c.is_control()
                // bidi controls reorder what is displayed: `a\u{202E}fdp.exe`
                && !matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    while out.starts_with('.') {
        out.remove(0);
    }
    // Windows drops trailing dots and spaces when opening a file
    out = out.trim_end_matches(['.', ' ']).to_string();
    if out.trim().is_empty() {
        return "download".into();
    }
    let stem = out
        .split('.')
        .next()
        .unwrap_or(&out)
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if reserved {
        out.insert(0, '_');
    }
    out
}

/// Lets the worker cancel a receiver and see when it has finished.
#[derive(Default)]
pub struct Control {
    pub cancel: AtomicBool,
    pub finished: AtomicBool,
    outcome: Mutex<Outcome>,
}

#[derive(Default)]
struct Outcome {
    /// A failure worth asking the bot again for, left for the worker.
    retry: Option<String>,
    /// The worker is gone: nobody will ask again.
    orphaned: bool,
}

impl Control {
    /// Take a failure the worker may retry by asking the bot again. Until
    /// it is taken (or given up with [`Control::give_up`]) nothing has
    /// reported the download failed.
    pub fn take_retry(&self) -> Option<String> {
        self.outcome().retry.take()
    }

    /// The worker is going away: a retryable failure is final now, and is
    /// reported as such, whether it happened already or happens later.
    pub fn give_up(&self, id: u64, sink: &Sink) {
        let mut o = self.outcome();
        o.orphaned = true;
        if let Some(e) = o.retry.take() {
            report_failure(id, sink, e);
        }
    }

    fn outcome(&self) -> std::sync::MutexGuard<'_, Outcome> {
        self.outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn report_failure(id: u64, sink: &Sink, e: String) {
    sink.log(id, format!("Transfer failed: {e}"));
    sink.status(id, Status::Failed(e));
}

/// Why a transfer stopped, and whether asking the bot again may help: a
/// refused or dropped connection may, a full disk won't.
#[derive(Debug)]
struct Failure {
    why: String,
    retry: bool,
}

impl Failure {
    fn fatal(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            retry: false,
        }
    }

    fn network(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            retry: true,
        }
    }
}

/// Connect to the bot at `offer` and receive the file into `path`, from
/// `start` bytes on (a resume). Reports progress and the outcome itself,
/// except a network failure, which it leaves to the worker to retry (see
/// [`Control::take_retry`]).
pub fn spawn_receiver(id: u64, offer: Offer, claim: Claim, start: u64, sink: Sink) -> Arc<Control> {
    let control = Arc::new(Control::default());
    let ctl = control.clone();
    std::thread::spawn(move || {
        let path = claim.path();
        // a bug in receiving fails this download rather than leaving it
        // "downloading" forever with nobody to finish it
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            receive(id, &offer, path, start, &sink, &ctl.cancel)
        }))
        .unwrap_or_else(|_| Err(Failure::fatal("the transfer stopped unexpectedly")));
        let part = part_path(path);
        match result {
            Ok(()) => {
                sink.log(id, format!("Saved {}", path.display()));
                sink.status(id, Status::Done);
            }
            Err(_) if ctl.cancel.load(Ordering::Relaxed) => {
                let _ = std::fs::remove_file(&part);
            }
            Err(e) => {
                // keep what arrived for a resume, unless nothing did
                if std::fs::metadata(&part).is_ok_and(|m| m.len() == 0) {
                    let _ = std::fs::remove_file(&part);
                }
                let mut o = ctl.outcome();
                if e.retry && !o.orphaned {
                    sink.log(id, format!("Transfer interrupted: {}", e.why));
                    o.retry = Some(e.why);
                } else {
                    report_failure(id, &sink, e.why);
                }
            }
        }
        // the claim goes before the worker can see this one finished, so
        // a retry can claim the same file to resume it
        drop(claim);
        ctl.finished.store(true, Ordering::Relaxed);
    });
    control
}

fn receive(
    id: u64,
    offer: &Offer,
    path: &Path,
    start: u64,
    sink: &Sink,
    cancel: &AtomicBool,
) -> Result<(), Failure> {
    let mut s = connect(id, offer, sink)?;
    let _ = s.set_nodelay(true);
    // short timeouts, so a cancel is noticed while the sender is quiet
    let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(10)));

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| Failure::fatal(format!("could not create {}: {e}", dir.display())))?;
    }
    let part = part_path(path);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&part)
        .map_err(|e| Failure::fatal(format!("could not create {}: {e}", part.display())))?;
    let disk = |e: std::io::Error| Failure::fatal(format!("disk write failed: {e}"));
    file.set_len(start).map_err(disk)?;
    file.seek(std::io::SeekFrom::Start(start)).map_err(disk)?;

    sink.status(id, Status::Downloading);
    sink.send(Event::Progress {
        id,
        received: start,
    });
    let mut received = start;
    // big reads: fewer syscalls, acks and disk writes on a fast link
    let mut buf = vec![0u8; 256 * 1024];
    let mut last_data = Instant::now();
    let mut last_report = Instant::now();
    while received < offer.size {
        if cancel.load(Ordering::Relaxed) {
            return Err(Failure::fatal("cancelled"));
        }
        match s.read(&mut buf) {
            Ok(0) => {
                return Err(Failure::network(
                    "the bot closed the connection before the file was complete",
                ))
            }
            Ok(n) => {
                last_data = Instant::now();
                // a sender may pad its last block past the end of the file
                let take = (n as u64).min(offer.size - received) as usize;
                file.write_all(&buf[..take]).map_err(disk)?;
                received += take as u64;
                // ack every read with the low 32 bits of the position:
                // some senders wait for each block's ack. One that has sent
                // everything may hang up before reading the last ack, which
                // is no reason to throw the complete file away.
                let ack = s.write_all(&(received as u32).to_be_bytes());
                if let Err(e) = ack {
                    if received < offer.size {
                        return Err(Failure::network(format!("connection lost: {e}")));
                    }
                }
                if last_report.elapsed() >= Duration::from_millis(200) {
                    sink.send(Event::Progress { id, received });
                    last_report = Instant::now();
                }
            }
            Err(e) if crate::net::is_timeout(&e) => {
                if last_data.elapsed() >= STALL_TIMEOUT {
                    return Err(Failure::network("the bot stopped sending"));
                }
                // nothing new, but said anyway now and then, so the speed
                // shown falls while the bot is quiet instead of freezing
                if last_report.elapsed() >= Duration::from_secs(1) {
                    sink.send(Event::Progress { id, received });
                    last_report = Instant::now();
                }
            }
            Err(e) => return Err(Failure::network(format!("connection error: {e}"))),
        }
    }
    sink.send(Event::Progress { id, received });
    file.sync_all().map_err(disk)?;
    drop(file);
    if path.exists() {
        return Err(Failure::fatal(format!(
            "{} appeared meanwhile",
            path.display()
        )));
    }
    std::fs::rename(&part, path)
        .map_err(|e| Failure::fatal(format!("could not save the file: {e}")))
}

/// Connect to the bot: at the address it offered, or else at the address
/// of the host it is on. A bot behind NAT may offer its LAN address, which
/// nothing answers on here (or worse, some machine on this LAN refuses).
fn connect(id: u64, offer: &Offer, sink: &Sink) -> Result<TcpStream, Failure> {
    let offered = SocketAddr::from((offer.ip, offer.port));
    let routable = is_routable(offer.ip);
    // a private address is tried after the bot's host, a public one first;
    // the host is only looked up when it is needed
    let mut tried = Vec::new();
    let mut first_err = None;
    let mut attempt = |addr: SocketAddr, tried: &mut Vec<SocketAddr>| {
        tried.push(addr);
        sink.log(id, format!("Connecting to the bot at {addr}"));
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => Some(s),
            Err(e) => {
                sink.log(id, format!("{addr}: {e}"));
                first_err.get_or_insert_with(|| format!("{addr}: {e}"));
                None
            }
        }
    };
    if routable {
        if let Some(s) = attempt(offered, &mut tried) {
            return Ok(s);
        }
    }
    for addr in host_addrs(offer.host.as_deref(), offer.port) {
        if !tried.contains(&addr) {
            if let Some(s) = attempt(addr, &mut tried) {
                return Ok(s);
            }
        }
    }
    if !routable {
        if let Some(s) = attempt(offered, &mut tried) {
            return Ok(s);
        }
    }
    let mut why = format!(
        "could not connect to the bot: {}",
        first_err.unwrap_or_else(|| "no address to try".into())
    );
    if !routable {
        why.push_str(&format!(
            " ({} is a private address: the bot is set up wrong for DCC)",
            offer.ip
        ));
    }
    Err(Failure::network(why))
}

/// The IPv4 addresses `host` resolves to (a cloaked host resolves to none).
fn host_addrs(host: Option<&str>, port: u16) -> Vec<SocketAddr> {
    let Some(host) = host.filter(|h| !h.is_empty() && h.contains('.')) else {
        return Vec::new();
    };
    (host, port)
        .to_socket_addrs()
        .map(|addrs| addrs.filter(|a| matches!(a.ip(), IpAddr::V4(_))).collect())
        .unwrap_or_default()
}

/// Whether `ip` can be reached across the internet: not a LAN, loopback,
/// carrier-grade NAT or otherwise special address.
fn is_routable(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_send_offers() {
        let o = parse_send("SEND Some.File.mkv 3232235777 5000 1048576").unwrap();
        assert_eq!(o.filename, "Some.File.mkv");
        assert_eq!(o.ip, Ipv4Addr::new(192, 168, 1, 1));
        assert_eq!((o.port, o.size), (5000, 1_048_576));

        let o = parse_send(r#"SEND "a file with spaces.mkv" 10.0.0.1 6000 42"#).unwrap();
        assert_eq!(o.filename, "a file with spaces.mkv");
        assert_eq!(o.ip, Ipv4Addr::new(10, 0, 0, 1));

        let o = parse_send("SEND Movie 2024 10.0.0.1 6000 42").unwrap();
        assert_eq!(o.filename, "Movie 2024");

        // passive: port 0 and a token
        let o = parse_send("send file.bin 10.0.0.1 0 42 7").unwrap();
        assert_eq!((o.port, o.size), (0, 42));

        assert_eq!(parse_send("CHAT chat 10.0.0.1 6000"), None);
        assert_eq!(parse_send("SEND file.bin"), None);
    }

    #[test]
    fn parses_accept() {
        assert_eq!(
            parse_accept("ACCEPT file.bin 5000 1024"),
            Some((5000, 1024))
        );
        assert_eq!(
            parse_accept(r#"ACCEPT "a b.bin" 5000 1024"#),
            Some((5000, 1024))
        );
        assert_eq!(parse_accept("RESUME file.bin 5000 1024"), None);
    }

    #[test]
    fn filenames_are_made_safe() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "etcpasswd");
        assert_eq!(sanitize_filename("..."), "download");
        assert_eq!(sanitize_filename("con.txt"), "_con.txt");
        assert_eq!(sanitize_filename("COM1"), "_COM1");
        assert_eq!(sanitize_filename("COM10.bin"), "COM10.bin");
        assert_eq!(sanitize_filename("a\u{202E}fdp.exe"), "afdp.exe");
        assert_eq!(sanitize_filename("report.txt. "), "report.txt");
    }

    #[test]
    fn destination_resumes_a_part_or_picks_a_free_name() {
        let dir = std::env::temp_dir().join(format!("domloader-dest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dest = |name: &str| {
            let (claim, resume) = destination(&dir, name, 10);
            (claim.path().to_path_buf(), resume)
        };
        assert_eq!(dest("f.bin"), (dir.join("f.bin"), None));
        std::fs::write(dir.join("f.bin.part"), b"abc").unwrap();
        assert_eq!(dest("f.bin"), (dir.join("f.bin"), Some(3)));
        // a second offer of a file being written gets a name of its own
        let (busy, _) = destination(&dir, "f.bin", 10);
        assert_eq!(dest("f.bin"), (dir.join("f (1).bin"), None));
        drop(busy);
        assert_eq!(dest("f.bin"), (dir.join("f.bin"), Some(3)));
        std::fs::write(dir.join("f.bin"), b"done").unwrap();
        assert_eq!(dest("f.bin"), (dir.join("f (1).bin"), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Wait for the receiver to finish; the events it sent meanwhile.
    fn wait_finished(control: &Control, rx: &std::sync::mpsc::Receiver<Event>) -> Vec<Event> {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !control.finished.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(control.finished.load(Ordering::Relaxed), "never finished");
        rx.try_iter().collect()
    }

    fn failed(events: &[Event]) -> bool {
        events.iter().any(|e| {
            matches!(
                e,
                Event::Status {
                    status: Status::Failed(_),
                    ..
                }
            )
        })
    }

    fn done(events: &[Event]) -> bool {
        events.iter().any(|e| {
            matches!(
                e,
                Event::Status {
                    status: Status::Done,
                    ..
                }
            )
        })
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("domloader-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn lan_and_special_addresses_are_not_routable() {
        for ip in [
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.5",
            "127.0.0.1",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "0.1.2.3",
            "192.0.2.1",
            "255.255.255.255",
        ] {
            assert!(!is_routable(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.2.3.4", "100.128.0.1", "172.32.0.1", "8.8.8.8"] {
            assert!(is_routable(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_private_offer_falls_back_to_the_bots_host() {
        use std::net::TcpListener;
        let dir = temp_dir("fallback");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let bot = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"hello").unwrap();
            let mut ack = [0u8; 4];
            s.read_exact(&mut ack).unwrap();
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let (claim, _) = destination(&dir, "f.txt", 5);
        let path = claim.path().to_path_buf();
        let offer = Offer {
            filename: "f.txt".into(),
            // a documentation address: nothing answers there
            ip: Ipv4Addr::new(192, 0, 2, 1),
            port,
            size: 5,
            host: Some("127.0.0.1".into()),
        };
        let control = spawn_receiver(1, offer, claim, 0, Sink::for_test(tx));
        bot.join().unwrap();
        assert!(done(&wait_finished(&control, &rx)));
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cut_off_transfer_is_left_to_the_worker_to_retry() {
        use std::net::TcpListener;
        let dir = temp_dir("cutoff");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let bot = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"half").unwrap();
            let mut ack = [0u8; 4];
            s.read_exact(&mut ack).unwrap();
            // hang up mid-file
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = Sink::for_test(tx);
        let (claim, _) = destination(&dir, "f.bin", 10);
        let path = claim.path().to_path_buf();
        let offer = Offer {
            filename: "f.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: 10,
            host: None,
        };
        let control = spawn_receiver(1, offer, claim, 0, sink.clone());
        bot.join().unwrap();
        let events = wait_finished(&control, &rx);
        assert!(!failed(&events), "a retryable failure isn't final yet");
        // what arrived is kept, for the retry to resume
        assert_eq!(std::fs::read(part_path(&path)).unwrap(), b"half");
        // and the destination is free again for that retry
        let (again, resume) = destination(&dir, "f.bin", 10);
        assert_eq!((again.path(), resume), (path.as_path(), Some(4)));
        drop(again);
        assert!(control.take_retry().is_some());
        assert!(control.take_retry().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_connection_is_retryable_and_fails_once_the_worker_is_gone() {
        let dir = temp_dir("refused");
        // a port that was just free: nothing listens there now
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = Sink::for_test(tx);
        let (claim, _) = destination(&dir, "f.bin", 10);
        let offer = Offer {
            filename: "f.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: 10,
            host: None,
        };
        let control = spawn_receiver(1, offer, claim, 0, sink.clone());
        let events = wait_finished(&control, &rx);
        assert!(!failed(&events));
        control.give_up(1, &sink);
        let events: Vec<Event> = rx.try_iter().collect();
        assert!(failed(&events));
        assert!(control.take_retry().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_after_the_worker_is_gone_is_reported_at_once() {
        let dir = temp_dir("orphan");
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = Sink::for_test(tx);
        let (claim, _) = destination(&dir, "f.bin", 10);
        let offer = Offer {
            filename: "f.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: 10,
            host: None,
        };
        let control = spawn_receiver(1, offer, claim, 0, sink.clone());
        control.give_up(1, &sink);
        assert!(failed(&wait_finished(&control, &rx)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bot_that_hangs_up_after_the_last_byte_still_delivers_the_file() {
        use std::net::TcpListener;
        let dir = temp_dir("hangup");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let data = vec![7u8; 1_000_000];
        let sent = data.clone();
        let bot = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(&sent).unwrap();
            // reads no acks at all: closing with them unread resets
            let _ = s.shutdown(std::net::Shutdown::Write);
            std::thread::sleep(Duration::from_millis(200));
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let (claim, _) = destination(&dir, "f.bin", 1);
        let path = claim.path().to_path_buf();
        let offer = Offer {
            filename: "f.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: data.len() as u64,
            host: None,
        };
        let control = spawn_receiver(1, offer, claim, 0, Sink::for_test(tx));
        bot.join().unwrap();
        assert!(done(&wait_finished(&control, &rx)));
        assert_eq!(std::fs::read(&path).unwrap(), data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn receives_a_file_and_acks_it() {
        use std::net::TcpListener;
        let dir = std::env::temp_dir().join(format!("domloader-recv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let data: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
        let sent = data.clone();
        let bot = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(&sent).unwrap();
            let mut ack = [0u8; 4];
            loop {
                s.read_exact(&mut ack).unwrap();
                if u32::from_be_bytes(ack) as usize == sent.len() {
                    break;
                }
            }
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = Sink::for_test(tx);
        let (claim, _) = destination(&dir, "out.bin", 1);
        let path = claim.path().to_path_buf();
        let offer = Offer {
            filename: "out.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: data.len() as u64,
            host: None,
        };
        let control = spawn_receiver(1, offer, claim, 0, sink);
        bot.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !control.finished.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rx.try_iter().any(|e| matches!(
            e,
            Event::Status {
                status: Status::Done,
                ..
            }
        )));
        assert_eq!(std::fs::read(&path).unwrap(), data);
        assert!(!part_path(&path).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
