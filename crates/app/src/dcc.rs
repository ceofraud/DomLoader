//! Receiving a file over DCC: parsing the bot's `DCC SEND` offer (and its
//! `DCC ACCEPT` answer to a resume), and the thread that connects to the
//! bot and writes the file.
//!
//! A passive (reverse) offer turns that around: the bot can't take
//! connections, so it asks us to listen. The thread then opens a port
//! (forwarded by the router over UPnP, see [`crate::portmap`], or by hand),
//! has the worker tell the bot where with a `DCC SEND` of our own, and
//! waits for the bot to connect.

use std::collections::BTreeSet;
use std::io::{Read, Seek, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::engine::{Event, Sink, Status};

/// A sender that sends nothing for this long is given up on.
const STALL_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a bot gets to connect to us for a passive transfer.
const PASSIVE_WAIT: Duration = Duration::from_secs(60);
/// How long the worker gets to tell the bot where to connect (it may be
/// reconnecting to the network) before the transfer is given up.
const PASSIVE_TELL_WAIT: Duration = Duration::from_secs(300);
/// How many ports from the one set are tried, for passive transfers at once.
const PASSIVE_PORTS: u16 = 10;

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
    /// A passive offer's token, which our answers to it carry.
    pub token: Option<String>,
}

impl Offer {
    /// Whether the bot asks us to listen and connects itself.
    pub fn is_passive(&self) -> bool {
        self.port == 0
    }

    /// Its file's name as sent in a DCC message: quoted if it has spaces.
    pub fn quoted_name(&self) -> String {
        if self.filename.contains(' ') {
            format!("\"{}\"", self.filename)
        } else {
            self.filename.clone()
        }
    }
}

/// How passive transfers get a port the bot can reach, from the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Passive {
    /// The port to listen on (and the next few, for several at once);
    /// 0 for any free one, which only works with `upnp`.
    pub port: u16,
    /// Ask the router to forward it.
    pub upnp: bool,
}

/// What a passive receiver knows of where this computer is reachable,
/// besides what the router says.
#[derive(Clone, Debug, Default)]
pub struct Whereabouts {
    /// The host the IRC server sees us connect from (from `USERHOST`):
    /// our address, or a name for it, unless the network hides it.
    pub irc_host: Option<String>,
    /// The address of the IRC connection on this computer.
    pub local_ip: Option<IpAddr>,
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
    let port = nums[1].parse().ok()?;
    Some(Offer {
        filename,
        ip: parse_ip(nums[0])?,
        port,
        size: nums[2].parse().ok()?,
        host: None,
        token: (port == 0)
            .then(|| nums.get(3).map(|t| (*t).to_string()))
            .flatten(),
    })
}

/// A parsed `DCC ACCEPT`: the bot's answer to our resume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Accept {
    pub filename: String,
    pub port: u16,
    pub position: u64,
    /// The passive offer's token, when the answer carries it.
    pub token: Option<String>,
}

/// Whether the arguments of a `DCC` CTCP are an `ACCEPT`.
pub fn is_accept(args: &str) -> bool {
    strip_verb(args, "ACCEPT").is_some()
}

/// Parse a `DCC ACCEPT <file> <port> <position>`, or, answering a passive
/// offer with `token`, `<file> 0 <position> <token>`. The message alone
/// can't tell the two apart (an unquoted name's last word may be `0`, and
/// a bot may leave the token out), so it is read as carrying the token
/// only when it ends in `token` itself.
pub fn parse_accept(args: &str, token: Option<&str>) -> Option<Accept> {
    let rest = strip_verb(args, "ACCEPT")?;
    let toks: Vec<&str> = rest.split_whitespace().collect();
    let n = toks.len();
    let tokened = token.is_some_and(|t| n >= 4 && toks[n - 3] == "0" && toks[n - 1] == t);
    let (filename, nums) = split_filename(rest, if tokened { 3 } else { 2 })?;
    Some(Accept {
        filename,
        port: nums[0].parse().ok()?,
        position: nums[1].parse().ok()?,
        token: tokened.then(|| nums[2].to_string()),
    })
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
/// that nothing is using. None when every name it may take is in use.
pub fn destination(dir: &Path, filename: &str, size: u64) -> Option<(Claim, Option<u64>)> {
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
        return Some((Claim(path), resume));
    }
    // not a name of another transfer's: its claim would go with ours
    None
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
    /// A passive receiver the bot hasn't connected to yet (from the
    /// moment it is started): the bot holds a send slot for it, which a
    /// cancel should free.
    pub listening: AtomicBool,
    /// A passive receiver that ended without the bot connecting (and
    /// without a cancel, which frees it already): the bot may still hold
    /// a send slot for it, which the worker should free.
    pub unanswered: AtomicBool,
    outcome: Mutex<Outcome>,
}

#[derive(Default)]
struct Outcome {
    /// A failure worth asking the bot again for, left for the worker.
    retry: Option<String>,
    /// The worker is gone: nobody will ask again.
    orphaned: bool,
    /// A DCC message for the worker to send the bot: where to connect to,
    /// for a passive transfer.
    reply: Option<String>,
    /// The worker took `reply` to send it.
    replied: bool,
    /// The IRC connection dropped before the bot connected (see
    /// [`Control::irc_dropped`]).
    dropped: bool,
    /// The worker gave up waiting for the bot (see [`Control::abandon`]).
    abandoned: bool,
}

impl Control {
    /// Take a failure the worker may retry by asking the bot again. Until
    /// it is taken (or given up with [`Control::give_up`]) nothing has
    /// reported the download failed.
    pub fn take_retry(&self) -> Option<String> {
        self.outcome().retry.take()
    }

    /// Take the DCC message the receiver wants sent to the bot, if any.
    pub fn take_reply(&self) -> Option<String> {
        let mut o = self.outcome();
        let reply = o.reply.take();
        o.replied |= reply.is_some();
        reply
    }

    /// The IRC connection dropped. A receiver still waiting for a bot it
    /// told where to connect gives up as a retryable failure: the message
    /// may never have reached the bot, and many bots drop a transfer to a
    /// nick that quit, so the pack is asked for again once the worker is
    /// back, as an interrupted transfer is. So does one that hasn't told
    /// the bot yet: the bot may have dropped the offer to the nick that
    /// quit, and the address worked out before may be stale.
    pub fn irc_dropped(&self) {
        if self.listening.load(Ordering::Relaxed) {
            let mut o = self.outcome();
            o.dropped = true;
            o.reply = None;
        }
    }

    /// The worker failed the download (the bot refused, or is gone) while
    /// this passive receiver still waits for the bot: it stops waiting
    /// without a report of its own, and, unlike a cancel, keeps what an
    /// earlier attempt left for a resume. False when it no longer waits
    /// (the bot connected, or it ended).
    pub fn abandon(&self) -> bool {
        let mut o = self.outcome();
        if !self.listening.load(Ordering::Acquire) {
            return false;
        }
        o.abandoned = true;
        o.reply = None;
        true
    }

    /// The worker is going away: a retryable failure is final now, and is
    /// reported as such, whether it happened already or happens later.
    pub fn give_up(&self, id: u64, sink: &Sink) {
        let mut o = self.outcome();
        o.orphaned = true;
        if let Some(e) = o.retry.take() {
            // not a passive one the bot never connected for: the engine
            // fails that over itself (its status was never `Downloading`)
            if !self.unanswered.load(Ordering::Relaxed) {
                report_failure(id, sink, e);
            }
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
    /// Not reported: the engine already failed the download over (see
    /// [`Failure::orphaned`]).
    silent: bool,
}

impl Failure {
    fn fatal(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            retry: false,
            silent: false,
        }
    }

    fn network(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            retry: true,
            silent: false,
        }
    }

    /// The worker went away (a bug) before the bot connected: the engine
    /// fails such a download over to its next source itself (its status
    /// isn't `Downloading`), so a later report of ours would fail that
    /// source too.
    fn orphaned() -> Self {
        Self {
            why: "the IRC worker stopped".into(),
            retry: false,
            silent: true,
        }
    }

    /// The worker failed the download while the bot hadn't connected yet
    /// (see [`Control::abandon`]): it reported that itself.
    fn abandoned() -> Self {
        Self {
            why: "the download failed before the bot connected".into(),
            retry: false,
            silent: true,
        }
    }
}

/// Connect to the bot at `offer` and receive the file into `path`, from
/// `start` bytes on (a resume). Reports progress and the outcome itself,
/// except a network failure, which it leaves to the worker to retry (see
/// [`Control::take_retry`]).
pub fn spawn_receiver(id: u64, offer: Offer, claim: Claim, start: u64, sink: Sink) -> Arc<Control> {
    spawn(
        id,
        offer,
        claim,
        start,
        sink,
        false,
        |id, offer, sink, _| connect(id, offer, sink),
    )
}

/// Receive the file of the passive `offer` into `claim`: listen for the
/// bot, have the worker tell it where (see [`Control::take_reply`]), and
/// take the file once it connects. Otherwise as [`spawn_receiver`].
pub fn spawn_passive_receiver(
    id: u64,
    offer: Offer,
    claim: Claim,
    start: u64,
    sink: Sink,
    passive: Passive,
    whereabouts: Whereabouts,
) -> Arc<Control> {
    spawn(
        id,
        offer,
        claim,
        start,
        sink,
        true,
        move |id, offer, sink, ctl| listen(id, offer, sink, ctl, passive, &whereabouts),
    )
}

/// The receiver's thread: `open` gets the connection to the bot, then the
/// file comes over it. `listening` for a passive one, set before the thread
/// starts so that a cancel at once frees the bot's slot too.
fn spawn(
    id: u64,
    offer: Offer,
    claim: Claim,
    start: u64,
    sink: Sink,
    listening: bool,
    open: impl FnOnce(u64, &Offer, &Sink, &Control) -> Result<TcpStream, Failure> + Send + 'static,
) -> Arc<Control> {
    let control = Arc::new(Control::default());
    control.listening.store(listening, Ordering::Relaxed);
    let ctl = control.clone();
    std::thread::spawn(move || {
        let path = claim.path();
        // a bug in receiving fails this download rather than leaving it
        // "downloading" forever with nobody to finish it
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let stream = open(id, &offer, &sink, &ctl)?;
            receive(id, &offer, path, start, &sink, &ctl.cancel, stream)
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
                // a passive one the bot never connected for, whose worker
                // is gone: the engine failed it over already (its status
                // was never `Downloading`), so a report would fail that too
                let abandoned = o.orphaned && ctl.unanswered.load(Ordering::Relaxed);
                if e.silent || abandoned {
                    sink.log(id, format!("Transfer abandoned: {}", e.why));
                } else if e.retry && !o.orphaned {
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
        // Release: whoever sees it finished sees `unanswered` too
        ctl.finished.store(true, Ordering::Release);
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
    mut s: TcpStream,
) -> Result<(), Failure> {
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

/// For the passive `offer`: open a port, have the worker tell the bot
/// where it is, and wait for the bot to connect to it.
fn listen(
    id: u64,
    offer: &Offer,
    sink: &Sink,
    ctl: &Control,
    passive: Passive,
    whereabouts: &Whereabouts,
) -> Result<TcpStream, Failure> {
    // not waiting for the bot any more however this ends (set since the
    // receiver started: the bot holds its slot from its offer on); ended
    // without the bot, nor a cancel, the worker frees that slot
    struct Listening<'a> {
        ctl: &'a Control,
        connected: bool,
    }
    impl Drop for Listening<'_> {
        fn drop(&mut self) {
            if !self.connected && !self.ctl.cancel.load(Ordering::Relaxed) {
                self.ctl.unanswered.store(true, Ordering::Relaxed);
            }
            // Release: whoever sees it no longer listening sees `unanswered`
            self.ctl.listening.store(false, Ordering::Release);
        }
    }
    let mut listening = Listening {
        ctl,
        connected: false,
    };
    let listener = bind(passive.port)?;
    let port = listener
        .local_addr()
        .map_err(|e| Failure::fatal(format!("could not open a port: {e}")))?
        .port();
    // the router's forwarding, removed when this returns: the bot's
    // connection doesn't need it once it is made
    let mut mapping = None;
    if passive.upnp {
        sink.log(
            id,
            format!("Asking the router to forward port {port} (UPnP)"),
        );
        match crate::portmap::map(port) {
            Ok(m) => {
                sink.log(
                    id,
                    format!(
                        "The router forwards {}:{} to port {port} here",
                        m.external_ip, m.external_port
                    ),
                );
                mapping = Some(m);
            }
            Err(e) => sink.log(id, format!("UPnP: {e}")),
        }
    }
    let upnp = mapping.as_ref().and_then(|m| match m.external_ip {
        IpAddr::V4(ip) if is_routable(ip) => Some((ip, m.external_port)),
        _ => None,
    });
    if mapping.is_some() && upnp.is_none() {
        sink.log(
            id,
            "The router has no address on the internet itself (another router or \
             the provider's NAT is in front of it): its forwarding won't reach here",
        );
    }
    // an ephemeral port nobody forwards (no mapping, or one behind another
    // NAT) can't be reached
    if upnp.is_none() && passive.port == 0 {
        let advice = if mapping.is_some() {
            "the router's forwarding can't reach this computer, as another router or \
             the provider's NAT is in front of it: forward a port on the router in \
             front, if there is one you control, and set it in Settings"
        } else if passive.upnp {
            "turn on UPnP on the router, or forward a port to this computer and set \
             it in Settings"
        } else {
            "turn on UPnP in Settings, or forward a port to this computer and set it \
             there"
        };
        return Err(Failure::fatal(format!(
            "the bot offered a passive (reverse) DCC transfer, and no port could be \
             opened for it: {advice}"
        )));
    }
    // asking the router can take a while: a cancel meanwhile stops here
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(Failure::fatal("cancelled"));
    }
    let (ip, external_port) = match upnp {
        Some(found) => found,
        None => (
            public_ip(whereabouts).ok_or_else(|| {
                // DCC gives the bot an IPv4 address, which an IRC
                // connection over IPv6 doesn't tell
                let ipv6 = matches!(whereabouts.local_ip, Some(IpAddr::V6(_)));
                // what UPnP did, not just to turn it on when it is on
                let advice = if mapping.is_some() {
                    "another router or the provider's NAT is in front of the router: \
                     forward the port on the one in front, if there is one you control"
                } else if passive.upnp {
                    "turn on UPnP on the router"
                } else {
                    "turn on UPnP, on the router and in Settings"
                };
                Failure::fatal(format!(
                    "the bot offered a passive (reverse) DCC transfer, but this computer's \
                     address on the internet is unknown ({}{advice})",
                    if ipv6 {
                        "the IRC connection runs over IPv6, and DCC needs the IPv4 one: "
                    } else {
                        ""
                    }
                ))
            })?,
            port,
        ),
    };
    let token = offer
        .token
        .as_deref()
        .map_or_else(String::new, |t| format!(" {t}"));
    {
        let mut o = ctl.outcome();
        if o.abandoned {
            return Err(Failure::abandoned());
        }
        // the IRC connection dropped meanwhile: nothing for the bot, the
        // pack is asked for again (see `Control::irc_dropped`)
        if o.dropped {
            return Err(Failure::network(
                "the IRC connection dropped before the bot connected",
            ));
        }
        o.reply = Some(format!(
            "DCC SEND {} {} {external_port} {}{token}",
            offer.quoted_name(),
            u32::from(ip),
            offer.size
        ));
    }
    sink.log(
        id,
        format!("Waiting for the bot to connect to {ip}:{external_port} (passive DCC)"),
    );
    // anyone can connect to the port: only the bot's addresses are let
    // in, when they are known
    let bot = bot_ips(offer);
    if bot.is_empty() {
        sink.log(
            id,
            "The bot's address is unknown (its host is hidden): the first \
             connection is taken as the bot's",
        );
    }
    // a blocking accept would never see a cancel, nor the bot's time run out
    listener
        .set_nonblocking(true)
        .map_err(|e| Failure::fatal(format!("could not open a port: {e}")))?;
    // the bot's time runs from when the worker has told it where to
    // connect, not before (the worker may be reconnecting meanwhile)
    let tell_by = Instant::now() + PASSIVE_TELL_WAIT;
    let mut until = None;
    let mut refused: Vec<IpAddr> = Vec::new();
    loop {
        if ctl.cancel.load(Ordering::Relaxed) {
            return Err(Failure::fatal("cancelled"));
        }
        let (replied, dropped, orphaned, abandoned) = {
            let o = ctl.outcome();
            (o.replied, o.dropped, o.orphaned, o.abandoned)
        };
        if orphaned {
            return Err(Failure::orphaned());
        }
        if abandoned {
            return Err(Failure::abandoned());
        }
        if dropped {
            return Err(Failure::network(
                "the IRC connection dropped before the bot connected",
            ));
        }
        if replied && until.is_none() {
            until = Some(Instant::now() + PASSIVE_WAIT);
        }
        match listener.accept() {
            // the bot can't connect before it was told where: whoever
            // does is someone else (the port is open to the internet),
            // even when the bot's address is unknown. Read afresh, as the
            // worker may have told it since the top of this round
            Ok((stream, peer)) if !ctl.outcome().replied => {
                sink.log(
                    id,
                    format!("Refused a connection from {peer}: the bot wasn't told where to connect yet"),
                );
                drop(stream);
            }
            Ok((stream, peer)) if !from_bot(peer.ip(), &bot) => {
                sink.log(id, format!("Refused a connection from {peer}: not the bot"));
                if !refused.contains(&peer.ip()) {
                    refused.push(peer.ip());
                }
                drop(stream);
            }
            Ok((stream, peer)) => {
                {
                    let mut o = ctl.outcome();
                    // the worker gave up on it since the top of this round
                    // (under the lock `Control::abandon` and
                    // `Control::give_up` take): the download is failed, or
                    // failed over to its next source, already
                    if o.orphaned {
                        return Err(Failure::orphaned());
                    }
                    if o.abandoned {
                        return Err(Failure::abandoned());
                    }
                    // connected: nothing more for the worker to tell the
                    // bot, and an IRC drop from now on is no reason to
                    // give up
                    o.reply = None;
                    ctl.listening.store(false, Ordering::Release);
                }
                sink.log(id, format!("The bot connected from {peer}"));
                listening.connected = true;
                let _ = stream.set_nonblocking(false);
                // removing it waits on the router (up to seconds): not
                // while the bot waits for its first acks. The port stays
                // taken until then, so that a passive transfer starting
                // meanwhile can't map it anew only to have this removal
                // undo its forwarding.
                if let Some(mapping) = mapping {
                    std::thread::spawn(move || {
                        drop(mapping);
                        drop(listener);
                    });
                }
                return Ok(stream);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => {
                return Err(Failure::fatal(format!(
                    "could not take the connection: {e}"
                )))
            }
        }
        let now = Instant::now();
        if until.is_none() && now >= tell_by {
            return Err(Failure::fatal(
                "the bot of the passive (reverse) DCC transfer couldn't be told where \
                 to connect: no connection to its network",
            ));
        }
        if until.is_some_and(|until| now >= until) {
            // asking again would only end the same way: let the next
            // source have a go instead
            let why = if refused.is_empty() {
                format!(
                    "port {external_port} on {ip} isn't reachable from the internet{}",
                    if passive.upnp {
                        " (forward it on the router by hand if its UPnP doesn't)"
                    } else {
                        " (forward it on the router, or turn on UPnP in Settings)"
                    }
                )
            } else {
                let from: Vec<String> = refused.iter().map(ToString::to_string).collect();
                format!(
                    "connections from {} were refused, as the bot's address is {}: \
                     the bot may connect from another address than it says",
                    from.join(", "),
                    bot.iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            return Err(Failure::fatal(format!(
                "the bot never connected for its passive (reverse) DCC transfer: {why}"
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A listener on `port`, or one of the few after it if that is taken (by
/// another passive transfer); on any free port for 0.
fn bind(port: u16) -> Result<TcpListener, Failure> {
    let ports: Vec<u16> = if port == 0 {
        vec![0]
    } else {
        (0..PASSIVE_PORTS)
            .filter_map(|i| port.checked_add(i))
            .collect()
    };
    let mut last = None;
    for p in ports {
        match TcpListener::bind((Ipv4Addr::UNSPECIFIED, p)) {
            Ok(l) => return Ok(l),
            Err(e) => last = Some(e),
        }
    }
    Err(Failure::fatal(format!(
        "could not open port {port} for a passive DCC transfer: {}",
        last.map_or_else(|| "no port to try".into(), |e| e.to_string())
    )))
}

/// The addresses the bot of `offer` may connect from: the one it offered,
/// if that is a public one, and its IRC host if that is an address, plus
/// what its host name resolves to. None when only that name could tell (a
/// vhost may resolve to another machine) or nothing does (a LAN address
/// and a hidden host): then nothing is known for sure.
fn bot_ips(offer: &Offer) -> Vec<IpAddr> {
    let offered = is_routable(offer.ip).then_some(offer.ip);
    let literal = offer
        .host
        .as_deref()
        .and_then(|h| h.parse::<Ipv4Addr>().ok());
    let sure: Vec<IpAddr> = offered.into_iter().chain(literal).map(IpAddr::V4).collect();
    if sure.is_empty() {
        return sure;
    }
    let resolved = host_addrs(offer.host.as_deref(), 0)
        .into_iter()
        .map(|a| a.ip());
    sure.into_iter().chain(resolved).collect()
}

/// Whether a connection from `peer` is the bot's: one of its addresses
/// `bot`, or any if those are unknown.
fn from_bot(peer: IpAddr, bot: &[IpAddr]) -> bool {
    let peer = match peer {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(peer, IpAddr::V4),
        v4 => v4,
    };
    bot.is_empty() || bot.contains(&peer)
}

/// This computer's address on the internet, as far as the IRC connection
/// tells, surest first: the connection's own address if it is a public
/// one, the address the server sees (if it isn't hidden), or what the host
/// name the server sees resolves to (a vhost may resolve elsewhere).
fn public_ip(whereabouts: &Whereabouts) -> Option<Ipv4Addr> {
    let local = match whereabouts.local_ip {
        Some(IpAddr::V4(ip)) => Some(ip),
        _ => None,
    };
    let host = whereabouts.irc_host.as_deref();
    let literal = host.and_then(|h| h.parse::<Ipv4Addr>().ok());
    let resolved = || {
        host_addrs(host, 0).into_iter().find_map(|a| match a.ip() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        })
    };
    local
        .into_iter()
        .chain(literal)
        .find(|ip| is_routable(*ip))
        .or_else(|| resolved().filter(|ip| is_routable(*ip)))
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
        assert_eq!(o.token.as_deref(), Some("7"));
        assert!(o.is_passive());
        assert_eq!(parse_send("SEND f 10.0.0.1 6000 42").unwrap().token, None);

        assert_eq!(parse_send("CHAT chat 10.0.0.1 6000"), None);
        assert_eq!(parse_send("SEND file.bin"), None);
    }

    #[test]
    fn parses_accept() {
        let parse = |args: &str, token: Option<&str>| {
            parse_accept(args, token).map(|a| (a.filename, a.port, a.position, a.token))
        };
        assert_eq!(
            parse("ACCEPT file.bin 5000 1024", None),
            Some(("file.bin".into(), 5000, 1024, None))
        );
        assert_eq!(
            parse(r#"ACCEPT "a b.bin" 5000 1024"#, None),
            Some(("a b.bin".into(), 5000, 1024, None))
        );
        // passive: port 0 and the offer's token
        assert_eq!(
            parse("ACCEPT a b.bin 0 1024 77", Some("77")),
            Some(("a b.bin".into(), 0, 1024, Some("77".into())))
        );
        // and one whose answer leaves the token out
        assert_eq!(
            parse("ACCEPT a b.bin 0 1024", Some("77")),
            Some(("a b.bin".into(), 0, 1024, None))
        );
        // nor is a name's last `0` word taken for the port then
        assert_eq!(
            parse("ACCEPT Part 0 0 1024", Some("77")),
            Some(("Part 0".into(), 0, 1024, None))
        );
        // an active one whose name ends in a `0` word isn't taken for one
        assert_eq!(
            parse("ACCEPT Part 0 5000 1024", None),
            Some(("Part 0".into(), 5000, 1024, None))
        );
        assert_eq!(parse("RESUME file.bin 5000 1024", None), None);
        assert!(is_accept("ACCEPT a 0 1 x") && !is_accept("RESUME a 0 1"));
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
            let (claim, resume) = destination(&dir, name, 10).unwrap();
            (claim.path().to_path_buf(), resume)
        };
        assert_eq!(dest("f.bin"), (dir.join("f.bin"), None));
        std::fs::write(dir.join("f.bin.part"), b"abc").unwrap();
        assert_eq!(dest("f.bin"), (dir.join("f.bin"), Some(3)));
        // a second offer of a file being written gets a name of its own
        let (busy, _) = destination(&dir, "f.bin", 10).unwrap();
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
        let (claim, _) = destination(&dir, "f.txt", 5).unwrap();
        let path = claim.path().to_path_buf();
        let offer = Offer {
            filename: "f.txt".into(),
            // a documentation address: nothing answers there
            ip: Ipv4Addr::new(192, 0, 2, 1),
            port,
            size: 5,
            host: Some("127.0.0.1".into()),
            token: None,
        };
        let control = spawn_receiver(1, offer, claim, 0, Sink::for_test(tx));
        bot.join().unwrap();
        assert!(done(&wait_finished(&control, &rx)));
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn passive_offer(name: &str, size: u64) -> Offer {
        Offer {
            filename: name.into(),
            ip: Ipv4Addr::new(10, 0, 0, 1),
            port: 0,
            size,
            host: None,
            token: Some("42".into()),
        }
    }

    #[test]
    fn a_passive_transfer_waits_for_the_bot_to_connect() {
        let dir = temp_dir("passive");
        // a port free just now, for the receiver to listen on
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let (tx, rx) = std::sync::mpsc::channel();
        let (claim, _) = destination(&dir, "f.txt", 5).unwrap();
        let path = claim.path().to_path_buf();
        let passive = Passive { port, upnp: false };
        // the address the IRC server sees us as
        let whereabouts = Whereabouts {
            irc_host: Some("1.2.3.4".into()),
            local_ip: None,
        };
        let offer = passive_offer("f.txt", 5);
        let sink = Sink::for_test(tx);
        let control = spawn_passive_receiver(1, offer, claim, 0, sink, passive, whereabouts);
        // the worker hears where to send the bot
        let deadline = Instant::now() + Duration::from_secs(10);
        let reply = loop {
            if let Some(reply) = control.take_reply() {
                break reply;
            }
            assert!(Instant::now() < deadline, "no reply for the bot");
            std::thread::sleep(Duration::from_millis(10));
        };
        // the port set, or one of the next few should it be taken meanwhile
        let port: u16 = reply
            .strip_prefix("DCC SEND f.txt 16909060 ")
            .and_then(|r| r.strip_suffix(" 5 42"))
            .and_then(|p| p.parse().ok())
            .filter(|p| (port..port.saturating_add(PASSIVE_PORTS)).contains(p))
            .unwrap_or_else(|| panic!("unexpected reply {reply}"));
        // and the bot connects there
        let mut bot = TcpStream::connect(("127.0.0.1", port)).unwrap();
        bot.write_all(b"hello").unwrap();
        let mut ack = [0u8; 4];
        bot.read_exact(&mut ack).unwrap();
        assert_eq!(u32::from_be_bytes(ack), 5);
        assert!(done(&wait_finished(&control, &rx)));
        assert!(!control.unanswered.load(Ordering::Relaxed));
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_passive_transfer_is_asked_for_again_when_irc_drops_while_waiting() {
        let dir = temp_dir("passive-drop");
        let (tx, rx) = std::sync::mpsc::channel();
        let (claim, _) = destination(&dir, "f.txt", 5).unwrap();
        let passive = Passive {
            port: free_port(),
            upnp: false,
        };
        let whereabouts = Whereabouts {
            irc_host: Some("1.2.3.4".into()),
            local_ip: None,
        };
        let offer = passive_offer("f.txt", 5);
        let sink = Sink::for_test(tx);
        let control = spawn_passive_receiver(1, offer, claim, 0, sink, passive, whereabouts);
        let deadline = Instant::now() + Duration::from_secs(10);
        while control.take_reply().is_none() {
            assert!(Instant::now() < deadline, "no reply for the bot");
            std::thread::sleep(Duration::from_millis(10));
        }
        // told, then the connection drops: asked for again, not failed
        control.irc_dropped();
        let events = wait_finished(&control, &rx);
        assert!(!failed(&events));
        assert!(control.take_retry().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_passive_transfer_whose_worker_is_gone_stops_without_a_report() {
        let dir = temp_dir("passive-orphaned");
        let (tx, rx) = std::sync::mpsc::channel();
        let (claim, _) = destination(&dir, "f.txt", 5).unwrap();
        let passive = Passive {
            port: free_port(),
            upnp: false,
        };
        let whereabouts = Whereabouts {
            irc_host: Some("1.2.3.4".into()),
            local_ip: None,
        };
        let sink = Sink::for_test(tx);
        let control = spawn_passive_receiver(
            1,
            passive_offer("f.txt", 5),
            claim,
            0,
            sink.clone(),
            passive,
            whereabouts,
        );
        // the engine fails it over itself: a report would fail that too
        control.give_up(1, &sink);
        let events = wait_finished(&control, &rx);
        assert!(!failed(&events));
        assert!(control.take_retry().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A port free just now.
    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn a_passive_transfer_without_a_reachable_port_fails_at_once() {
        let dir = temp_dir("passive-none");
        let (tx, rx) = std::sync::mpsc::channel();
        let (claim, _) = destination(&dir, "f.txt", 5).unwrap();
        // no port set, no UPnP: nothing the bot could reach
        let passive = Passive {
            port: 0,
            upnp: false,
        };
        let offer = passive_offer("f.txt", 5);
        let sink = Sink::for_test(tx);
        let control =
            spawn_passive_receiver(1, offer, claim, 0, sink, passive, Whereabouts::default());
        let events = wait_finished(&control, &rx);
        assert!(failed(&events), "final, not left to retry");
        assert!(control.take_retry().is_none());
        assert!(control.take_reply().is_none());
        // the bot's slot is to be freed
        assert!(control.unanswered.load(Ordering::Relaxed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_public_address_is_a_routable_one() {
        let at = |irc_host: Option<&str>, local: Option<[u8; 4]>| {
            public_ip(&Whereabouts {
                irc_host: irc_host.map(str::to_string),
                local_ip: local.map(IpAddr::from),
            })
        };
        assert_eq!(at(Some("1.2.3.4"), None), Some(Ipv4Addr::new(1, 2, 3, 4)));
        // a LAN address isn't one, but the connection's own may be
        assert_eq!(
            at(Some("192.168.1.5"), Some([5, 6, 7, 8])),
            Some(Ipv4Addr::new(5, 6, 7, 8))
        );
        assert_eq!(at(None, Some([192, 168, 1, 5])), None);
        // a cloaked host has no address
        assert_eq!(at(Some("user/cloaked"), None), None);
        // the connection's own public address before what the server says
        assert_eq!(
            at(Some("1.2.3.4"), Some([5, 6, 7, 8])),
            Some(Ipv4Addr::new(5, 6, 7, 8))
        );
    }

    #[test]
    fn only_the_bot_may_connect_for_a_passive_transfer() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let mut offer = passive_offer("f", 1);
        // a LAN address and no host: anyone, as nothing tells who the bot is
        assert!(bot_ips(&offer).is_empty());
        assert!(from_bot(ip("9.9.9.9"), &bot_ips(&offer)));
        // nor does a host name alone, which may resolve to another machine
        offer.host = Some("localhost.".into());
        assert!(bot_ips(&offer).is_empty());
        offer.ip = Ipv4Addr::new(1, 2, 3, 4);
        offer.host = Some("5.6.7.8".into());
        let bot = bot_ips(&offer);
        assert!(from_bot(ip("1.2.3.4"), &bot));
        assert!(from_bot(ip("5.6.7.8"), &bot));
        assert!(from_bot(ip("::ffff:1.2.3.4"), &bot));
        assert!(!from_bot(ip("9.9.9.9"), &bot));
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
        let (claim, _) = destination(&dir, "f.bin", 10).unwrap();
        let path = claim.path().to_path_buf();
        let offer = Offer {
            filename: "f.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: 10,
            host: None,
            token: None,
        };
        let control = spawn_receiver(1, offer, claim, 0, sink.clone());
        bot.join().unwrap();
        let events = wait_finished(&control, &rx);
        assert!(!failed(&events), "a retryable failure isn't final yet");
        // what arrived is kept, for the retry to resume
        assert_eq!(std::fs::read(part_path(&path)).unwrap(), b"half");
        // and the destination is free again for that retry
        let (again, resume) = destination(&dir, "f.bin", 10).unwrap();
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
        let (claim, _) = destination(&dir, "f.bin", 10).unwrap();
        let offer = Offer {
            filename: "f.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: 10,
            host: None,
            token: None,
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
        let (claim, _) = destination(&dir, "f.bin", 10).unwrap();
        let offer = Offer {
            filename: "f.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: 10,
            host: None,
            token: None,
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
        let (claim, _) = destination(&dir, "f.bin", 1).unwrap();
        let path = claim.path().to_path_buf();
        let offer = Offer {
            filename: "f.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: data.len() as u64,
            host: None,
            token: None,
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
        let (claim, _) = destination(&dir, "out.bin", 1).unwrap();
        let path = claim.path().to_path_buf();
        let offer = Offer {
            filename: "out.bin".into(),
            ip: Ipv4Addr::LOCALHOST,
            port,
            size: data.len() as u64,
            host: None,
            token: None,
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
