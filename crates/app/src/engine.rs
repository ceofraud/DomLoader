//! What the UI drives: the list of transfers and one IRC worker per network
//! (see [`crate::irc`]). Workers, DCC receivers and searches all report
//! back over one channel as [`Event`]s, which [`Engine::apply`] folds into
//! the transfer list.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::irc::{self, Account, Cmd, Job};
use crate::search::{Hit, Source};

/// Repaints the window within the given time; called after every event sent.
pub type Wake = Arc<dyn Fn(Duration) + Send + Sync>;

/// How soon the window shows a download's progress. Progress comes several
/// times a second from every download; repainting the whole window for each
/// would keep it busy for nothing, so it waits for a few to gather. Every
/// other event is shown at once.
const PROGRESS_REPAINT: Duration = Duration::from_millis(250);

/// The sending half of the event channel, plus the wake-up that makes the
/// UI look at it.
#[derive(Clone)]
pub struct Sink {
    tx: Sender<Event>,
    wake: Wake,
}

impl Sink {
    #[cfg(test)]
    pub fn for_test(tx: Sender<Event>) -> Self {
        Self {
            tx,
            wake: Arc::new(|_| {}),
        }
    }

    pub fn send(&self, event: Event) {
        let after = if matches!(event, Event::Progress { .. }) {
            PROGRESS_REPAINT
        } else {
            Duration::ZERO
        };
        let _ = self.tx.send(event);
        (self.wake)(after);
    }

    pub fn log(&self, id: u64, line: impl Into<String>) {
        self.send(Event::Log {
            id,
            line: line.into(),
        });
    }

    pub fn status(&self, id: u64, status: Status) {
        self.send(Event::Status { id, status });
    }
}

pub enum Event {
    Search {
        generation: u64,
        source: Source,
        result: Result<Vec<Hit>, String>,
    },
    Status {
        id: u64,
        status: Status,
    },
    /// A line for the transfer's details log.
    Log {
        id: u64,
        line: String,
    },
    /// The bot's offer arrived: what the file is called and where it goes.
    File {
        id: u64,
        path: PathBuf,
        size: u64,
    },
    Progress {
        id: u64,
        received: u64,
    },
    /// The worker for `network` has had nothing to do for a while and
    /// will quit once nothing can send it more work.
    WorkerIdle {
        network: String,
        generation: u64,
    },
    /// The worker for `network` stopped on a bug: the transfers it had
    /// fail (over to their next source).
    WorkerDied {
        network: String,
        generation: u64,
    },
    /// About a NickServ account on `network`: needed, or how registering
    /// or identifying went.
    Account {
        network: String,
        update: AccountUpdate,
    },
    /// Transfer `id` failed from its source but the file has others: the
    /// app hands it the profile for the next one ([`Engine::fall_back`]).
    /// Raised by the engine itself, never sent.
    Fallback {
        id: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum AccountUpdate {
    /// `channel` only admits registered (identified) nicks.
    Needed {
        channel: String,
    },
    /// A NickServ notice, for the user to read.
    Message(String),
    Registered,
    /// NickServ emailed a code that has to be confirmed.
    NeedsCode,
    /// Identified: the downloads waiting for it carry on.
    Identified(Account),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Connecting,
    Joining,
    /// `XDCC SEND` sent, waiting for the bot's offer.
    Requested,
    /// The bot put the request in its queue; its words.
    Queued(String),
    /// Waiting for a registered nick to join this channel.
    NeedsAccount(String),
    Downloading,
    Done,
    Failed(String),
    Cancelled,
}

impl Status {
    pub fn is_finished(&self) -> bool {
        matches!(self, Status::Done | Status::Failed(_) | Status::Cancelled)
    }
}

/// How much of a transfer's log is kept.
const LOG_LINES: usize = 500;

pub struct Transfer {
    pub id: u64,
    /// The pack it is getting now: `sources[source]`.
    pub hit: Hit,
    /// Every pack that has the file, the one to try first first. When one
    /// fails the transfer moves on to the next.
    pub sources: Vec<Hit>,
    pub source: usize,
    pub status: Status,
    pub path: Option<PathBuf>,
    pub size: u64,
    pub received: u64,
    /// Bytes per second, smoothed.
    pub rate: f64,
    rate_sample: Option<(Instant, u64)>,
    /// The last [`LOG_LINES`] lines of what happened.
    pub log: VecDeque<String>,
    /// The user asked to cancel it: a failure reported meanwhile ends it
    /// rather than moving on to the next source.
    cancelling: bool,
}

impl Transfer {
    /// For `sources`, which isn't empty, from its first.
    fn new(id: u64, sources: Vec<Hit>) -> Self {
        let hit = sources[0].clone();
        Self {
            id,
            size: hit.size,
            hit,
            sources,
            source: 0,
            status: Status::Connecting,
            path: None,
            received: 0,
            rate: 0.0,
            rate_sample: None,
            log: VecDeque::new(),
            cancelling: false,
        }
    }

    #[cfg(test)]
    pub fn for_test(hit: Hit, status: Status) -> Self {
        let mut t = Self::new(0, vec![hit]);
        t.status = status;
        t
    }

    /// Whether it gets `file`: any of its sources, not only the one it is
    /// on now, is one of the file's.
    pub fn is_of(&self, file: &crate::search::File) -> bool {
        self.sources.iter().any(|h| file.has(h))
    }

    /// The source it would move on to if this one failed.
    pub fn next_source(&self) -> Option<&Hit> {
        self.sources.get(self.source + 1)
    }

    /// Take a worker's report; true when it ended the transfer. A late
    /// report never revives a finished one.
    fn set_status(&mut self, status: Status) -> bool {
        if self.status.is_finished() {
            return false;
        }
        let finished = status.is_finished();
        // not receiving (any more, or for now: a cut off transfer is asked
        // for again): no speed to show, and none to carry over to the next
        if status != Status::Downloading {
            self.rate = 0.0;
            self.rate_sample = None;
        }
        if status == Status::Done {
            self.received = self.size;
        }
        self.status = status;
        finished
    }

    fn push_log(&mut self, line: String) {
        if self.log.len() >= LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    /// `received` bytes by `now`. The rate is sampled at most every half
    /// second and smoothed, so it doesn't jump with every read.
    fn progress(&mut self, received: u64, now: Instant) {
        match self.rate_sample {
            Some((at, bytes)) if now.duration_since(at).as_secs_f64() >= 0.5 => {
                let secs = now.duration_since(at).as_secs_f64();
                let instant = received.saturating_sub(bytes) as f64 / secs;
                self.rate = if self.rate == 0.0 {
                    instant
                } else {
                    self.rate * 0.7 + instant * 0.3
                };
                // a stalled sender decays towards zero but never gets
                // there: call it stopped rather than show days left
                if self.rate < 1.0 {
                    self.rate = 0.0;
                }
                self.rate_sample = Some((now, received));
            }
            Some(_) => {}
            None => self.rate_sample = Some((now, received)),
        }
        self.received = received;
    }

    pub fn fraction(&self) -> f32 {
        if self.size == 0 {
            0.0
        } else {
            (self.received as f64 / self.size as f64).clamp(0.0, 1.0) as f32
        }
    }
}

/// Where a download saves to, and who it connects as: `nick`, or the
/// `account` saved for its network.
pub struct Profile {
    pub dir: PathBuf,
    pub nick: String,
    pub account: Option<Account>,
}

pub struct Engine {
    sink: Sink,
    events: Receiver<Event>,
    /// The current worker of each network, with its generation.
    workers: HashMap<String, (u64, Sender<Cmd>)>,
    /// The worker each unfinished transfer runs on. Holding its sender
    /// keeps that worker alive until the transfer ends, even after it went
    /// idle and left `workers`.
    job_workers: HashMap<u64, (u64, Sender<Cmd>)>,
    next_id: u64,
    next_generation: u64,
    pub transfers: Vec<Transfer>,
    /// Fallbacks [`Engine::apply`] raised beyond the one it returns.
    fallbacks: Vec<Event>,
}

impl Engine {
    pub fn new(wake: Wake) -> Self {
        let (tx, events) = std::sync::mpsc::channel();
        Self {
            sink: Sink { tx, wake },
            events,
            workers: HashMap::new(),
            job_workers: HashMap::new(),
            next_id: 1,
            next_generation: 1,
            transfers: Vec::new(),
            fallbacks: Vec::new(),
        }
    }

    pub fn sink(&self) -> &Sink {
        &self.sink
    }

    /// The events that arrived since the last call; the transfer ones
    /// already applied, the search ones left for the caller.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut rest = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            if let Some(event) = self.apply(event) {
                rest.push(event);
            }
            rest.append(&mut self.fallbacks);
        }
        rest
    }

    pub fn transfer(&self, id: u64) -> Option<&Transfer> {
        self.transfers.iter().find(|t| t.id == id)
    }

    /// Start downloading `hit` as `profile` says.
    pub fn download(&mut self, hit: &Hit, profile: Profile) -> u64 {
        self.download_any(vec![hit.clone()], profile)
    }

    /// Start downloading a file from the first of `sources`, as `profile`
    /// (for its network) says, moving on to the next whenever one fails.
    pub fn download_any(&mut self, sources: Vec<Hit>, profile: Profile) -> u64 {
        let id = self.take_id();
        let hit = sources[0].clone();
        self.transfers.push(Transfer::new(id, sources));
        self.start(id, &hit, profile);
        id
    }

    /// Start a finished transfer over, in place, from its first source.
    /// It gets a new id, so a late report about the old attempt can't
    /// touch the new one.
    pub fn retry(&mut self, id: u64, profile: Profile) {
        let new_id = self.take_id();
        let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) else {
            return;
        };
        *t = Transfer::new(new_id, std::mem::take(&mut t.sources));
        let hit = t.hit.clone();
        self.start(new_id, &hit, profile);
    }

    /// Move transfer `id`, whose source just failed, on to its next one
    /// with `profile` (for that one's network). A new id, as for a retry;
    /// the log carries on.
    pub fn fall_back(&mut self, id: u64, profile: Profile) {
        let new_id = self.take_id();
        let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let Some(next) = t.next_source().cloned() else {
            return;
        };
        let log = std::mem::take(&mut t.log);
        let source = t.source + 1;
        *t = Transfer::new(new_id, std::mem::take(&mut t.sources));
        t.source = source;
        t.hit = next.clone();
        t.size = next.size;
        t.log = log;
        t.push_log(format!(
            "Trying {} on {} (source {} of {})",
            next.bot,
            next.network,
            source + 1,
            t.sources.len()
        ));
        self.start(new_id, &next, profile);
    }

    fn take_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    /// Hand transfer `id` to the worker of its network, starting one
    /// unless already connected.
    fn start(&mut self, id: u64, hit: &Hit, profile: Profile) {
        let mut cmd = Cmd::Start(Job {
            id,
            channel: hit.channel.clone(),
            bot: hit.bot.clone(),
            pack: hit.pack,
            dir: profile.dir,
        });
        // a worker that quit since it was last used can't take it: start
        // a new one
        if let Some((generation, tx)) = self.workers.get(&hit.network) {
            match tx.send(cmd) {
                Ok(()) => {
                    self.job_workers.insert(id, (*generation, tx.clone()));
                    return;
                }
                Err(std::sync::mpsc::SendError(c)) => cmd = c,
            }
        }
        let generation = self.next_generation;
        self.next_generation += 1;
        let tx = irc::spawn(
            hit.network.clone(),
            generation,
            profile.nick,
            profile.account,
            self.sink.clone(),
        );
        let _ = tx.send(cmd);
        self.job_workers.insert(id, (generation, tx.clone()));
        self.workers.insert(hit.network.clone(), (generation, tx));
    }

    pub fn cancel(&mut self, id: u64) {
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            t.cancelling = true;
        }
        if let Some((_, tx)) = self.job_workers.get(&id) {
            let _ = tx.send(Cmd::Cancel(id));
        }
        // shown as cancelled at once, whether or not a worker is left to
        // tell: one busy connecting (which blocks it for up to half a
        // minute) would otherwise leave the button doing nothing until it
        // gets to the command. What it reports later can't revive it.
        self.apply(Event::Status {
            id,
            status: Status::Cancelled,
        });
    }

    /// Register (or identify) `account` with NickServ on `network`; false
    /// when the app isn't connected there to do it.
    pub fn register(&mut self, network: &str, account: Account, email: String, new: bool) -> bool {
        self.to_worker(
            network,
            Cmd::Register {
                account,
                email,
                new,
            },
        )
    }

    /// Send NickServ the code it emailed; false when the app isn't
    /// connected to `network` to do it.
    pub fn confirm(&mut self, network: &str, code: String) -> bool {
        self.to_worker(network, Cmd::Confirm(code))
    }

    /// Hand `cmd` to the worker of `network`, or of a transfer waiting on
    /// it; false when there is none (left).
    fn to_worker(&self, network: &str, cmd: Cmd) -> bool {
        let tx = self.workers.get(network).or_else(|| {
            self.transfers
                .iter()
                .filter(|t| t.hit.network == network)
                .find_map(|t| self.job_workers.get(&t.id))
        });
        tx.is_some_and(|(_, tx)| tx.send(cmd).is_ok())
    }

    pub fn remove(&mut self, id: u64) {
        self.transfers
            .retain(|t| t.id != id || !t.status.is_finished());
    }

    pub fn clear_finished(&mut self) {
        self.transfers.retain(|t| !t.status.is_finished());
    }

    /// Whether the app is connected to `network`, or connecting.
    pub fn is_connected(&self, network: &str) -> bool {
        self.workers.contains_key(network)
    }

    pub fn active_count(&self) -> usize {
        self.transfers
            .iter()
            .filter(|t| !t.status.is_finished())
            .count()
    }

    fn apply(&mut self, event: Event) -> Option<Event> {
        let id = match &event {
            Event::WorkerIdle {
                network,
                generation,
            } => {
                self.worker_idle(network, *generation);
                return None;
            }
            Event::WorkerDied {
                network,
                generation,
            } => {
                let fallbacks = self.worker_died(network, *generation);
                self.fallbacks.extend(fallbacks);
                return None;
            }
            Event::Status { id, .. }
            | Event::Log { id, .. }
            | Event::File { id, .. }
            | Event::Progress { id, .. } => *id,
            _ => return Some(event),
        };
        let t = self.transfers.iter_mut().find(|t| t.id == id)?;
        match event {
            // another source can still send it: that's not the end
            Event::Status {
                status: Status::Failed(e),
                ..
            } if !t.status.is_finished() && !t.cancelling && t.next_source().is_some() => {
                t.push_log(format!("{} failed: {e}", t.hit.bot));
                self.job_workers.remove(&id);
                return Some(Event::Fallback { id });
            }
            Event::Status { status, .. } => {
                if t.set_status(status) {
                    self.job_workers.remove(&id);
                }
            }
            Event::Log { line, .. } => t.push_log(line),
            Event::File { path, size, .. } => {
                t.path = Some(path);
                t.size = size;
            }
            Event::Progress { received, .. } => t.progress(received, Instant::now()),
            _ => {}
        }
        None
    }

    /// Forget the worker of `network` that died, and fail the transfers it
    /// had that still needed it: the fallbacks to their next sources, for
    /// the app.
    fn worker_died(&mut self, network: &str, generation: u64) -> Vec<Event> {
        if self
            .workers
            .get(network)
            .is_some_and(|(g, _)| *g == generation)
        {
            self.workers.remove(network);
        }
        // not the ones receiving: their DCC connection is a thread of its
        // own, which carries on and reports how it ends
        let receiving = |id: u64| {
            self.transfer(id)
                .is_some_and(|t| t.status == Status::Downloading)
        };
        let ids: Vec<u64> = self
            .job_workers
            .iter()
            .filter(|(id, (g, _))| *g == generation && !receiving(**id))
            .map(|(id, _)| *id)
            .collect();
        let mut fallbacks = Vec::new();
        for id in ids {
            let failed = Event::Status {
                id,
                status: Status::Failed(format!("the connection to {network} stopped unexpectedly")),
            };
            fallbacks.extend(self.apply(failed));
        }
        fallbacks
    }

    /// Forget the worker of `network` that went idle: only that worker, and
    /// only if no transfer was given to it since.
    fn worker_idle(&mut self, network: &str, generation: u64) {
        let current = self
            .workers
            .get(network)
            .is_some_and(|(g, _)| *g == generation);
        let busy = self.job_workers.values().any(|(g, _)| *g == generation);
        if current && !busy {
            self.workers.remove(network);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Source;

    fn transfer() -> Transfer {
        Transfer::new(
            1,
            vec![Hit {
                name: "f".into(),
                size_text: String::new(),
                size: 1000,
                gets: 0,
                posted: None,
                network: "net".into(),
                channel: "#c".into(),
                bot: "bot".into(),
                pack: 1,
                source: Source::Skull,
            }],
        )
    }

    #[test]
    fn the_rate_is_sampled_and_smoothed() {
        let mut t = transfer();
        let start = Instant::now();
        t.progress(0, start);
        // too soon after the first sample to count
        t.progress(100, start + Duration::from_millis(100));
        assert_eq!((t.received, t.rate), (100, 0.0));
        t.progress(500, start + Duration::from_secs(1));
        assert_eq!(t.rate, 500.0);
        t.progress(600, start + Duration::from_secs(2));
        assert_eq!(t.rate, 500.0 * 0.7 + 100.0 * 0.3);
    }

    #[test]
    fn a_failure_with_sources_left_falls_back() {
        let mut engine = Engine::new(Arc::new(|_| {}));
        let mut t = transfer();
        let mut other = t.hit.clone();
        other.bot = "other".into();
        t.sources.push(other);
        engine.transfers.push(t);
        let failed = |id| Event::Status {
            id,
            status: Status::Failed("gone".into()),
        };
        // the first source fails: the app is asked for the next
        assert!(matches!(
            engine.apply(failed(1)),
            Some(Event::Fallback { id: 1 })
        ));
        assert_eq!(engine.transfers[0].status, Status::Connecting);
        // the last one failing is the end
        engine.transfers[0].source = 1;
        assert!(engine.apply(failed(1)).is_none());
        assert_eq!(engine.transfers[0].status, Status::Failed("gone".into()));
    }

    #[test]
    fn a_failure_after_a_cancel_does_not_fall_back() {
        let mut engine = Engine::new(Arc::new(|_| {}));
        let mut t = transfer();
        let mut other = t.hit.clone();
        other.bot = "other".into();
        t.sources.push(other);
        engine.transfers.push(t);
        // no worker to tell: cancelled here and then
        engine.cancel(1);
        assert_eq!(engine.transfers[0].status, Status::Cancelled);
        // with a worker, the failure it reported before the cancel ends it
        let mut engine = Engine::new(Arc::new(|_| {}));
        let mut t = transfer();
        t.sources.push(t.hit.clone());
        t.cancelling = true;
        engine.transfers.push(t);
        let failed = Event::Status {
            id: 1,
            status: Status::Failed("gone".into()),
        };
        assert!(engine.apply(failed).is_none());
        assert!(engine.transfers[0].status.is_finished());
    }

    #[test]
    fn a_cancel_shows_at_once_and_reaches_the_worker() {
        let mut engine = Engine::new(Arc::new(|_| {}));
        let (tx, rx) = std::sync::mpsc::channel();
        engine.transfers.push(transfer());
        engine.job_workers.insert(1, (7, tx));
        // the worker may be stuck connecting: no waiting for its word
        engine.cancel(1);
        assert_eq!(engine.transfers[0].status, Status::Cancelled);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Cancel(1))));
        // nor does what it reports afterwards change it
        engine.sink.status(1, Status::Downloading);
        engine.poll();
        assert_eq!(engine.transfers[0].status, Status::Cancelled);
    }

    #[test]
    fn a_dead_worker_fails_its_transfers_over() {
        let mut engine = Engine::new(Arc::new(|_| {}));
        let (tx, _rx) = std::sync::mpsc::channel();
        for id in [1, 2] {
            let mut t = transfer();
            t.id = id;
            let mut other = t.hit.clone();
            other.bot = "other".into();
            t.sources.push(other);
            engine.transfers.push(t);
            engine.job_workers.insert(id, (7, tx.clone()));
        }
        engine.workers.insert("net".into(), (7, tx));
        engine.sink.send(Event::WorkerDied {
            network: "net".into(),
            generation: 7,
        });
        let mut ids: Vec<u64> = engine
            .poll()
            .into_iter()
            .filter_map(|e| match e {
                Event::Fallback { id } => Some(id),
                _ => None,
            })
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, [1, 2]);
        assert!(!engine.is_connected("net"));
    }

    #[test]
    fn a_finished_transfer_stays_finished() {
        let mut t = transfer();
        t.progress(400, Instant::now());
        assert!(t.set_status(Status::Done));
        assert_eq!(t.received, 1000);
        assert!(!t.set_status(Status::Downloading));
        assert_eq!(t.status, Status::Done);
    }
}
