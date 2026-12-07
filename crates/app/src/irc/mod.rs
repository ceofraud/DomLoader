//! One worker thread per IRC network: it connects, joins the channels its
//! downloads need, asks each bot for its pack and hands the bot's DCC offer
//! to a receiver (see [`crate::dcc`]).
//!
//! Before asking, it waits a few seconds in the channel and reads what the
//! channel tells it (the topic, notices from services and operators, kick
//! reasons, the bot's replies). Where that says another channel must be
//! joined too, it joins that one first, so the bot doesn't refuse the
//! request or the channel kick and ban us for it.

mod bot;
mod channels;
mod nickserv;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::dcc::{Claim, Control, Offer, Passive, Whereabouts};
use crate::engine::{AccountUpdate, Event, Sink, Status};
use crate::net::{self, Stream};
use crate::proto::{parse_ctcp, strip_mirc_codes, IrcMessage};
use channels::{Chan, ChanState};
use nickserv::Pending;

/// Time in a channel, reading its topic and notices, before requesting.
const SETTLE: Duration = Duration::from_secs(5);
/// How long a bot gets to answer a request (unless it queued it).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);
/// How long a request may wait in a bot's queue before it is given up:
/// long, as busy bots have long queues, but not forever, in case the bot
/// lost it without saying so.
const QUEUED_TIMEOUT: Duration = Duration::from_secs(12 * 60 * 60);
/// After the bot quits while a request waits for it, how long before the
/// request is made again (a bot that is gone by then fails it at once).
const BOT_RETURN_WAIT: Duration = Duration::from_secs(60);
/// How long a bot gets to answer `DCC RESUME` before the file is fetched whole.
const RESUME_WAIT: Duration = Duration::from_secs(15);
/// After a transfer is cut off, the bot gets this long to notice before it
/// is asked again (and resumes where it stopped).
const DCC_RETRY_DELAY: Duration = Duration::from_secs(10);
const JOIN_TIMEOUT: Duration = Duration::from_secs(30);
const REJOIN_DELAY: Duration = Duration::from_secs(5);
const REGISTER_TIMEOUT: Duration = Duration::from_secs(60);
/// The connection is kept this long after the last download, for the next one.
const IDLE_QUIT: Duration = Duration::from_secs(60);
/// Requests, re-requests and rejoins per download before giving up.
const MAX_ATTEMPTS: u8 = 4;
/// Channels joined because some text required it, per connection.
const MAX_EXTRA_CHANNELS: usize = 6;
const MAX_CONNECT_FAILURES: u8 = 3;
/// How long joins wait for NickServ to accept a saved password.
const IDENTIFY_WAIT: Duration = Duration::from_secs(10);

/// One pack to fetch.
pub struct Job {
    pub id: u64,
    pub channel: String,
    pub bot: String,
    pub pack: u32,
    pub dir: PathBuf,
    /// How a passive DCC offer gets a port the bot can reach.
    pub passive: Passive,
}

/// A nick registered with a network's NickServ.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Account {
    pub nick: String,
    pub password: String,
}

pub enum Cmd {
    Start(Job),
    Cancel(u64),
    /// Register `account` with NickServ (`new`), or identify to it.
    Register {
        account: Account,
        email: String,
        new: bool,
    },
    /// The code NickServ emailed after a registration.
    Confirm(String),
}

/// Start the worker for `network`, connecting as `account` when there is
/// one. It quits once it has been idle for a while and every sender of the
/// returned channel is gone.
pub fn spawn(
    network: String,
    generation: u64,
    nick: String,
    account: Option<Account>,
    sink: Sink,
) -> Sender<Cmd> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let died = sink.clone();
        let name = network.clone();
        let run = std::panic::AssertUnwindSafe(move || {
            let mut worker = Worker::new(network, nick, account, sink, rx);
            worker.generation = generation;
            worker.run();
        });
        // a bug here must not leave its downloads waiting forever: the
        // engine fails them over to their next source
        if std::panic::catch_unwind(run).is_err() {
            died.send(Event::WorkerDied {
                network: name,
                generation,
            });
        }
    });
    tx
}

enum Phase {
    /// Waiting for its channel.
    WaitChannel,
    /// In the channel; request at this time, once no join is pending.
    Ready(Instant),
    Requested {
        at: Instant,
        queued: bool,
    },
    /// `DCC RESUME` sent; waiting for the bot's `DCC ACCEPT`.
    Resuming {
        offer: Offer,
        claim: Claim,
        /// What we have, and asked to resume from.
        position: u64,
        until: Instant,
    },
    /// Its channel only admits registered nicks; waiting for the user to
    /// register or identify.
    NeedsAccount,
    Receiving(Arc<Control>),
    Finished,
}

struct Task {
    job: Job,
    phase: Phase,
    attempts: u8,
}

impl Task {
    /// Still needs the IRC connection (it has no DCC connection of its own yet).
    fn needs_irc(&self) -> bool {
        !matches!(self.phase, Phase::Receiving(_) | Phase::Finished)
    }

    /// Keeps the IRC connection, and its channel, wanted: many bots abort
    /// a transfer to a nick that quits or leaves their channel, and a cut
    /// off one is asked for again over IRC.
    fn wants_irc(&self) -> bool {
        !matches!(self.phase, Phase::Finished)
    }

    /// A passive transfer waiting for its bot to connect: the bot may still
    /// say over IRC that it won't (or be gone).
    fn awaits_bot(&self) -> bool {
        matches!(&self.phase, Phase::Receiving(c) if c.listening.load(Ordering::Acquire))
    }

    /// What its bot says over IRC concerns it: it has no DCC connection yet.
    fn hears_bot(&self) -> bool {
        self.needs_irc() || self.awaits_bot()
    }

    fn is_bot(&self, nick: &str) -> bool {
        self.job.bot.eq_ignore_ascii_case(nick)
    }

    fn in_channel(&self, channel: &str) -> bool {
        self.job.channel.eq_ignore_ascii_case(channel)
    }
}

struct Worker {
    network: String,
    /// Tells this worker's idle report apart from a later worker's.
    generation: u64,
    base_nick: String,
    nick: String,
    sink: Sink,
    cmds: Receiver<Cmd>,
    cmds_closed: bool,
    stream: Option<Stream>,
    buf: Vec<u8>,
    connected_at: Option<Instant>,
    registered: bool,
    /// The MOTD is over: channels can be joined.
    ready: bool,
    next_connect: Instant,
    connect_failures: u8,
    /// The last connection's TLS handshake stalled: the next may fall
    /// back to plain 6667 (see `net::connect`).
    tls_stalled: bool,
    /// Keyed by lowercase name.
    channels: HashMap<String, Chan>,
    extra_channels: usize,
    tasks: Vec<Task>,
    idle_since: Option<Instant>,
    idle_reported: bool,
    /// The saved NickServ account, identified to after connecting.
    account: Option<Account>,
    pending: Option<Pending>,
    /// Joins wait until NickServ accepts the saved password, or this time.
    identify_wait: Option<Instant>,
    /// Send IDENTIFY at this time (after a registration).
    identify_at: Option<Instant>,
    /// Channels the user was already told need a registered nick.
    account_asked: HashSet<String>,
    /// Where this computer is reachable, for passive DCC.
    whereabouts: Whereabouts,
    /// Bots to send `XDCC CANCEL` once registered again: their passive
    /// transfers ended while the connection was down.
    owed_cancels: Vec<String>,
    /// Per bot (lowercase): `XDCC REMOVE`s sent for cancelled downloads
    /// whose "removed from the queue" answer is still to come, and is
    /// about none of the downloads left.
    removals: HashMap<String, u32>,
}

impl Worker {
    fn new(
        network: String,
        nick: String,
        account: Option<Account>,
        sink: Sink,
        cmds: Receiver<Cmd>,
    ) -> Self {
        let nick = account.as_ref().map_or(nick, |a| a.nick.clone());
        Self {
            network,
            generation: 0,
            base_nick: nick.clone(),
            nick,
            sink,
            cmds,
            cmds_closed: false,
            stream: None,
            buf: Vec::new(),
            connected_at: None,
            registered: false,
            ready: false,
            next_connect: Instant::now(),
            connect_failures: 0,
            tls_stalled: false,
            channels: HashMap::new(),
            extra_channels: 0,
            tasks: Vec::new(),
            idle_since: None,
            idle_reported: false,
            account,
            pending: None,
            identify_wait: None,
            identify_at: None,
            account_asked: HashSet::new(),
            whereabouts: Whereabouts::default(),
            owed_cancels: Vec::new(),
            removals: HashMap::new(),
        }
    }

    fn run(mut self) {
        loop {
            self.take_commands();
            let now = Instant::now();
            let wants_irc = self.tasks.iter().any(Task::wants_irc);
            if self
                .tasks
                .iter()
                .all(|t| matches!(t.phase, Phase::Finished))
            {
                self.tasks.clear();
                if self.cmds_closed {
                    self.send("QUIT :bye");
                    return;
                }
                let since = *self.idle_since.get_or_insert(now);
                if !self.idle_reported && now.duration_since(since) >= IDLE_QUIT {
                    self.idle_reported = true;
                    self.sink.send(Event::WorkerIdle {
                        network: self.network.clone(),
                        generation: self.generation,
                    });
                }
            } else {
                self.idle_since = None;
            }

            if self.stream.is_none() {
                if wants_irc && now >= self.next_connect {
                    self.connect();
                } else {
                    // nothing to read: wait for a command instead of spinning
                    match self.cmds.recv_timeout(Duration::from_millis(200)) {
                        Ok(cmd) => self.command(cmd),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => self.cmds_closed = true,
                    }
                }
            } else {
                self.read();
            }
            self.tick(Instant::now());
        }
    }

    fn take_commands(&mut self) {
        loop {
            match self.cmds.try_recv() {
                Ok(cmd) => self.command(cmd),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.cmds_closed = true;
                    return;
                }
            }
        }
    }

    fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Start(job) => {
                let id = job.id;
                self.sink.log(
                    id,
                    format!(
                        "Requesting pack #{} from {} in {} on {}",
                        job.pack, job.bot, job.channel, self.network
                    ),
                );
                if self.registered {
                    self.sink.status(id, Status::Joining);
                }
                // busy again: report the next idle spell too
                self.idle_reported = false;
                self.tasks.push(Task {
                    job,
                    phase: Phase::WaitChannel,
                    attempts: 0,
                });
            }
            Cmd::Cancel(id) => {
                let Some(i) = self.tasks.iter().position(|t| t.job.id == id) else {
                    return;
                };
                let (bot, pack) = (self.tasks[i].job.bot.clone(), self.tasks[i].job.pack);
                match &self.tasks[i].phase {
                    Phase::Requested { .. } | Phase::Resuming { .. } => {
                        // drop this pack from the bot's queue: a bare
                        // `XDCC REMOVE` drops all of ours. The bot's answer
                        // is about this one, not another still queued
                        let queued =
                            matches!(self.tasks[i].phase, Phase::Requested { queued: true, .. });
                        if self.registered && self.stream.is_some() {
                            self.send(&format!("PRIVMSG {bot} :XDCC REMOVE {pack}"));
                            // only a request the bot said it queued is
                            // sure to get a "removed" answer
                            if queued {
                                *self.removals.entry(bot.to_lowercase()).or_default() += 1;
                            }
                        }
                        // and stop the transfer it is about to start,
                        // unless that could be another of ours
                        self.cancel_at_bot(&bot, Some(id));
                    }
                    Phase::Receiving(control) => {
                        // a passive transfer the bot hasn't connected for
                        // yet: free the slot the bot holds for it
                        // (or one that just ended so, which the tick would
                        // have freed but now won't see)
                        let listening = control.listening.load(Ordering::Acquire)
                            | control.unanswered.swap(false, Ordering::Relaxed);
                        control.cancel.store(true, Ordering::Relaxed);
                        if listening {
                            self.cancel_at_bot(&bot, Some(id));
                        }
                    }
                    _ => {}
                }
                self.tasks[i].phase = Phase::Finished;
                self.sink.log(id, "Cancelled");
                self.sink.status(id, Status::Cancelled);
            }
            Cmd::Register {
                account,
                email,
                new,
            } => {
                self.pending = Some(Pending {
                    account,
                    email,
                    new,
                    nick_sent: false,
                    sent: false,
                    at: Instant::now(),
                    retries: 0,
                });
            }
            Cmd::Confirm(code) => {
                let code = code.trim().to_string();
                let nick = self.nick.clone();
                // Anope's and Atheme's spellings; the other one is an
                // unknown command, which is harmless
                self.send(&format!("PRIVMSG NickServ :CONFIRM {code}"));
                self.send(&format!("PRIVMSG NickServ :VERIFY REGISTER {nick} {code}"));
                self.account_update(AccountUpdate::Message("Sent the code to NickServ".into()));
                self.identify_at = Some(Instant::now() + Duration::from_secs(3));
            }
        }
    }

    fn connect(&mut self) {
        let ids: Vec<u64> = self.waiting_ids();
        for &id in &ids {
            self.sink.status(id, Status::Connecting);
        }
        let mut lines = Vec::new();
        let after_stall = self.tls_stalled;
        let result = net::connect(&self.network, after_stall, &mut |line| lines.push(line));
        for line in lines {
            self.log_all(&line);
        }
        match result {
            Ok(stream) => {
                self.tls_stalled = false;
                self.whereabouts = Whereabouts {
                    irc_host: None,
                    local_ip: stream.local_ip(),
                };
                self.stream = Some(stream);
                self.buf.clear();
                self.connected_at = Some(Instant::now());
                self.registered = false;
                self.ready = false;
                self.nick.clone_from(&self.base_nick);
                self.send(&format!("NICK {}", self.nick));
                self.send(&format!("USER {} 0 * :{}", self.nick, self.nick));
            }
            Err(e) => {
                self.connect_failures += 1;
                self.tls_stalled = e.retry_after.is_some();
                self.log_all(&e.message);
                let wait = if self.connect_failures >= MAX_CONNECT_FAILURES {
                    self.connect_failures = 0;
                    self.fail_waiting(&format!(
                        "could not connect to {}: {}",
                        self.network, e.message
                    ));
                    // downloads still receiving keep it trying, but slowly
                    Duration::from_secs(30)
                } else {
                    Duration::from_secs(5)
                };
                self.next_connect = Instant::now() + wait.max(e.retry_after.unwrap_or_default());
            }
        }
    }

    /// Connection lost: everything not yet receiving starts over on the
    /// next connection. Receivers have their own connection and carry on.
    fn disconnected(&mut self, why: &str) {
        self.stream = None;
        self.registered = false;
        self.ready = false;
        self.identify_wait = None;
        self.identify_at = None;
        if self.pending.take().is_some() {
            self.account_update(AccountUpdate::Failed(format!(
                "disconnected from {}",
                self.network
            )));
        }
        self.channels.clear();
        self.extra_channels = 0;
        // answers to removals sent on that connection won't come now
        self.removals.clear();
        self.next_connect = Instant::now() + Duration::from_secs(5);
        self.connect_failures += 1;
        self.log_all(&format!("Disconnected from {}: {why}", self.network));
        // a passive transfer whose bot was told where to connect on the
        // connection now lost is asked for again once back
        for t in &self.tasks {
            if let Phase::Receiving(control) = &t.phase {
                control.irc_dropped();
            }
        }
        if self.connect_failures >= MAX_CONNECT_FAILURES {
            self.connect_failures = 0;
            self.fail_waiting(&format!("lost the connection to {}: {why}", self.network));
            return;
        }
        for t in &mut self.tasks {
            if t.needs_irc() {
                t.phase = Phase::WaitChannel;
            }
        }
    }

    fn read(&mut self) {
        let mut tmp = [0u8; 8192];
        let Some(stream) = self.stream.as_mut() else {
            return;
        };
        match stream.read(&mut tmp) {
            Ok(0) => self.disconnected("the server closed the connection"),
            Ok(n) => {
                self.buf.extend_from_slice(&tmp[..n]);
                while let Some(end) = self.buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = self.buf.drain(..=end).collect();
                    let line = crate::proto::decode_line(&line);
                    if let Some(msg) = IrcMessage::parse(&line) {
                        self.handle(&msg);
                    }
                    if self.stream.is_none() {
                        return;
                    }
                }
                if self.buf.len() > 64 * 1024 {
                    self.buf.clear();
                }
            }
            Err(e) if net::is_timeout(&e) => {}
            Err(e) => self.disconnected(&e.to_string()),
        }
    }

    fn send(&mut self, line: &str) {
        if let Some(stream) = self.stream.as_mut() {
            // a failed write shows up as a failed read next
            let _ = stream.write_all(wire_line(line).as_bytes());
            let _ = stream.flush();
        }
    }

    /// Tell `bot` to drop the send slot it holds for a passive transfer
    /// that ended before it connected; once registered again if the
    /// connection is down (it is lost if this worker quits before that,
    /// and the bot's own timeout frees the slot).
    fn cancel_at_bot(&mut self, bot: &str, except: Option<u64>) {
        // `XDCC CANCEL` names no transfer: one the bot is about to start
        // for another download of ours could go with it. The slot is left
        // to the bot's own timeout then.
        let other_pending = self.tasks.iter().any(|t| {
            Some(t.job.id) != except
                && t.is_bot(bot)
                && match &t.phase {
                    Phase::Requested { .. } | Phase::Resuming { .. } => true,
                    Phase::Receiving(c) => c.listening.load(Ordering::Relaxed),
                    _ => false,
                }
        });
        if other_pending {
            return;
        }
        if self.registered && self.stream.is_some() {
            self.send(&format!("PRIVMSG {bot} :XDCC CANCEL"));
        } else if !self
            .owed_cancels
            .iter()
            .any(|b| b.eq_ignore_ascii_case(bot))
        {
            self.owed_cancels.push(bot.to_string());
        }
    }

    fn is_me(&self, nick: &str) -> bool {
        nick.eq_ignore_ascii_case(&self.nick)
    }

    fn handle(&mut self, msg: &IrcMessage) {
        let sender = msg
            .prefix
            .as_deref()
            .map_or("", |p| p.split('!').next().unwrap_or(p));
        let param = |i: usize| msg.params.get(i).map_or("", String::as_str);
        match msg.command.as_str() {
            "PING" => self.send(&format!("PONG :{}", param(0))),
            "ERROR" => self.disconnected(param(0)),
            "001" => {
                self.registered = true;
                self.nick = param(0).to_string();
                self.connect_failures = 0;
                self.log_all(&format!("Registered as {}", self.nick));
                // the host the server sees us as: our address, for passive DCC
                self.send(&format!("USERHOST {}", self.nick));
                // the requests asked again once back come after these
                for bot in std::mem::take(&mut self.owed_cancels) {
                    self.cancel_at_bot(&bot, None);
                }
                if self.account.is_some() && self.identify() {
                    self.identify_wait = Some(Instant::now() + IDENTIFY_WAIT);
                }
                for id in self.waiting_ids() {
                    self.sink.status(id, Status::Joining);
                }
            }
            // USERHOST: `nick=+user@host`, `nick*=…` for an operator
            "302" => {
                for reply in param(1).split_whitespace() {
                    if let Some((nick, rest)) = reply.split_once('=') {
                        if self.is_me(nick.trim_end_matches('*')) {
                            let host = rest.rsplit_once('@').map(|(_, h)| h.to_string());
                            self.whereabouts.irc_host = host;
                        }
                    }
                }
            }
            // end of MOTD, or no MOTD
            "376" | "422" => self.ready = true,
            // nickname in use / erroneous / collision
            "432" | "433" | "436" if !self.registered => {
                self.nick = crate::nick::variant(&self.base_nick);
                self.send(&format!("NICK {}", self.nick));
            }
            "NICK" if self.is_me(sender) => self.nick = param(0).to_string(),
            // the nick to register is taken
            "432" | "433" | "436" if self.pending.is_some() => {
                self.pending = None;
                self.account_update(AccountUpdate::Failed(format!(
                    "the nick {} can't be used: {}",
                    param(1),
                    param(2)
                )));
            }
            "JOIN" if self.is_me(sender) => self.joined(param(0)),
            "332" => {
                let (channel, topic) = (param(1).to_string(), param(2).to_string());
                self.log_all(&format!("Topic of {channel}: {}", strip_mirc_codes(&topic)));
                self.follow_rules(&topic);
            }
            "353" => {
                if let Some(chan) = self.channels.get_mut(&param(2).to_lowercase()) {
                    for name in param(3).split_whitespace() {
                        if name.starts_with(['~', '&', '@', '%']) {
                            let nick = name.trim_start_matches(['~', '&', '@', '%', '+']);
                            chan.ops.insert(nick.to_lowercase());
                        }
                    }
                }
            }
            "KICK" if self.is_me(param(1)) => self.kicked(param(0), sender, param(2)),
            "QUIT" if !self.is_me(sender) => self.bot_quit(sender),
            // channel forward: #old is redirected to #new
            "470" => {
                let (old, new) = (param(1).to_string(), param(2).to_string());
                self.log_all(&format!("{old} forwards to {new}"));
                self.channels.remove(&old.to_lowercase());
                for t in &mut self.tasks {
                    if t.in_channel(&old) {
                        t.job.channel.clone_from(&new);
                    }
                }
            }
            "403" | "405" | "471" | "473" | "474" | "475" | "477" | "489" | "520" => {
                self.join_failed(&msg.command, param(1), param(2));
            }
            "401" if param(1).eq_ignore_ascii_case("NickServ") => {
                self.identify_wait = None;
                if self.pending.take().is_some() {
                    self.account_update(AccountUpdate::Failed(
                        "this network has no NickServ to register with".into(),
                    ));
                }
            }
            "401" => {
                let nick = param(1).to_string();
                self.fail_tasks(
                    |t| t.is_bot(&nick) && t.hears_bot(),
                    &format!("the bot {nick} is not online"),
                );
            }
            "PRIVMSG" | "NOTICE" => self.message(msg, sender, param(0), param(1)),
            _ => {}
        }
    }

    fn message(&mut self, msg: &IrcMessage, sender: &str, target: &str, text: &str) {
        if let Some((ctcp, args)) = parse_ctcp(text) {
            if msg.command == "PRIVMSG" {
                let host = msg
                    .prefix
                    .as_deref()
                    .and_then(|p| p.split_once('@'))
                    .map(|(_, host)| host);
                self.ctcp(sender, host, ctcp, args);
            }
            return;
        }
        let to_me = self.is_me(target);
        if to_me && sender.eq_ignore_ascii_case("NickServ") {
            self.nickserv(text);
            return;
        }
        if to_me && self.tasks.iter().any(|t| t.is_bot(sender) && t.hears_bot()) {
            self.bot_reply(sender, text);
            return;
        }
        let from_server = !msg.prefix.as_deref().unwrap_or("").contains('!');
        if from_server {
            return;
        }
        let is_service = sender.to_lowercase().ends_with("serv");
        let is_op = self
            .channels
            .get(&target.to_lowercase())
            .is_some_and(|c| c.ops.contains(&sender.to_lowercase()));
        if to_me || is_service || is_op {
            self.log_all(&format!("<{sender}> {}", strip_mirc_codes(text)));
            self.follow_rules(text);
        }
    }

    fn ctcp(&mut self, sender: &str, host: Option<&str>, ctcp: &str, args: &str) {
        match ctcp.to_ascii_uppercase().as_str() {
            // some networks check the client version on join and kick
            // clients that don't answer
            "VERSION" => self.send(&format!(
                "NOTICE {sender} :\u{1}VERSION DomLoader {}\u{1}",
                env!("CARGO_PKG_VERSION")
            )),
            "PING" => self.send(&format!("NOTICE {sender} :\u{1}PING {args}\u{1}")),
            "TIME" => {
                let secs = crate::format::unix_now();
                self.send(&format!("NOTICE {sender} :\u{1}TIME {secs}\u{1}"));
            }
            "DCC" => self.dcc(sender, host, args),
            _ => {}
        }
    }

    /// Go back to `phase` to try again, unless that has been done too
    /// often already.
    fn retry(&mut self, i: usize, phase: Phase, why: &str) {
        self.tasks[i].attempts += 1;
        if self.tasks[i].attempts >= MAX_ATTEMPTS {
            self.fail(i, why);
        } else {
            self.tasks[i].phase = phase;
        }
    }

    fn tick(&mut self, now: Instant) {
        if self.stream.is_some() && !self.registered {
            if self
                .connected_at
                .is_some_and(|at| now.duration_since(at) >= REGISTER_TIMEOUT)
            {
                self.disconnected("the server did not let us in");
            }
            return;
        }
        if self.stream.is_some() && !self.ready {
            // some servers send no end-of-MOTD
            if self
                .connected_at
                .is_some_and(|at| now.duration_since(at) >= Duration::from_secs(20))
            {
                self.ready = true;
            }
        }

        self.send_pending(now);
        if self.identify_at.is_some_and(|at| now >= at) {
            self.identify_at = None;
            let _ = self.identify();
        }
        // a saved account is identified to before joining: channels that
        // admit only registered nicks check on join
        let identifying = self.identify_wait.is_some_and(|until| now < until);

        if self.ready && !identifying {
            self.manage_joins(now);
        }

        self.advance_tasks(now);
    }

    fn waiting_ids(&self) -> Vec<u64> {
        self.tasks
            .iter()
            .filter(|t| t.needs_irc())
            .map(|t| t.job.id)
            .collect()
    }

    /// A network-wide event: every download still using IRC hears of it.
    fn log_all(&self, line: &str) {
        for id in self.waiting_ids() {
            self.sink.log(id, line);
        }
    }

    fn fail(&mut self, i: usize, why: &str) {
        let id = self.tasks[i].job.id;
        // a passive receiver still waiting for the bot stops listening,
        // keeping what an earlier attempt left for a resume (a cancel
        // would delete it). One that no longer waits (checked under the
        // lock the receiver takes as the bot connects) isn't failed: the
        // bot connected after all, and it receives, or it ended and
        // reports that itself
        if let Phase::Receiving(control) = &self.tasks[i].phase {
            if !control.abandon() {
                return;
            }
        }
        self.tasks[i].phase = Phase::Finished;
        self.sink.log(id, format!("Failed: {why}"));
        self.sink.status(id, Status::Failed(why.to_string()));
    }

    fn fail_tasks(&mut self, which: impl Fn(&Task) -> bool, why: &str) {
        for i in 0..self.tasks.len() {
            if which(&self.tasks[i]) {
                self.fail(i, why);
            }
        }
    }

    fn fail_waiting(&mut self, why: &str) {
        self.fail_tasks(Task::needs_irc, why);
    }
}

impl Drop for Worker {
    /// Gone (on a bug): a transfer cut off now or later can't be asked
    /// for again, so it fails instead of waiting for this worker.
    fn drop(&mut self) {
        for t in &self.tasks {
            if let Phase::Receiving(control) = &t.phase {
                control.give_up(t.job.id, &self.sink);
            }
        }
    }
}

/// `line` as sent: CR, LF and NUL dropped, so text from a search engine,
/// a channel topic or the user (a bot's name, a channel, an email) can
/// never end the line early and smuggle in a command of its own; cut to
/// IRC's 512 bytes; then CRLF.
fn wire_line(line: &str) -> String {
    let mut out: String = line
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect();
    if out.len() > 510 {
        let mut end = 510;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out.push_str("\r\n");
    out
}
