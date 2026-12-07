//! What the UI drives: the list of transfers and one IRC worker per network
//! (see [`crate::irc`]). Workers, DCC receivers and searches all report
//! back over one channel as [`Event`]s, which [`Engine::apply`] folds into
//! the transfer list.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::extract::{self, Archive, Extractor};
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
        let after = if matches!(
            event,
            Event::Progress { .. }
                | Event::Extract {
                    update: Extraction::Running(_),
                    ..
                }
        ) {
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
    /// How unpacking the downloaded archive goes.
    Extract {
        id: u64,
        update: Extraction,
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
    /// Transfer `id` finished downloading: the app decides whether to
    /// unpack it ([`Engine::extract`]). Raised by the engine itself, never
    /// sent.
    Downloaded {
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

/// Unpacking a downloaded archive, after its download is [`Status::Done`].
#[derive(Clone, Debug, PartialEq)]
pub enum Extraction {
    /// In line behind another archive.
    Queued,
    /// How far along, from 0 to 1.
    Running(f32),
    /// A split archive whose other parts are still downloading, or not
    /// downloaded yet: it is unpacked once they are.
    WaitingForParts,
    /// Unpacked: where to (a folder, or the one file that was in it).
    Done(PathBuf),
    Failed(String),
    Cancelled,
}

impl Extraction {
    /// Whether it is under way, or about to be.
    pub fn is_busy(&self) -> bool {
        matches!(self, Extraction::Queued | Extraction::Running(_))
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
    /// Unpacking the file, once downloaded, if it is an archive and that
    /// was asked for.
    pub extraction: Option<Extraction>,
    /// Stops the extraction under way.
    extract_cancel: Option<Arc<AtomicBool>>,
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
            extraction: None,
            extract_cancel: None,
        }
    }

    #[cfg(test)]
    pub fn for_test(hit: Hit, status: Status) -> Self {
        let mut t = Self::new(0, vec![hit]);
        t.status = status;
        t
    }

    /// Whether there is still something going on: the download, or
    /// unpacking it.
    pub fn is_active(&self) -> bool {
        !self.status.is_finished() || self.extraction.as_ref().is_some_and(Extraction::is_busy)
    }

    /// The name of the file it gets: the one it is saved as, once known.
    pub fn file_name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_name()).map_or_else(
            || self.hit.name.clone(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    /// What it gets, if that is an archive.
    pub fn archive(&self) -> Option<Archive> {
        let name = self.file_name();
        Archive::parse(&name).or_else(|| {
            // a later part of a numbered split (`name.002`): told by its
            // first part beside it
            let first = extract::numbered_first(&name)?;
            let dir = self.path.as_ref()?.parent()?;
            if !dir.join(&first).is_file() {
                return None;
            }
            Archive::parse(&first).filter(|a| a.has_part_in(dir, &name))
        })
    }

    /// Whether it is a downloaded archive that can be unpacked (again) now:
    /// not while a cancelled job of it hasn't ended yet, whose last reports
    /// would be taken for the new one's.
    pub fn can_extract(&self) -> bool {
        self.status == Status::Done
            && self.path.is_some()
            && extract::available()
            && self.extract_cancel.is_none()
            && !matches!(
                self.extraction,
                Some(Extraction::Queued | Extraction::Running(_) | Extraction::Done(_))
            )
            && self.archive().is_some()
    }

    /// What to show in the file manager: what it unpacked to, else the file.
    pub fn shown_path(&self) -> Option<&Path> {
        match &self.extraction {
            Some(Extraction::Done(dest)) => Some(dest),
            _ => self.path.as_deref(),
        }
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
    pub passive: crate::dcc::Passive,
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
    /// Events [`Engine::apply`] raised beyond the one it returns.
    raised: Vec<Event>,
    extractor: Extractor,
    /// The archive of each transfer whose extraction the worker has yet to
    /// report the end of: what it unpacked is told to the other parts of
    /// it even if that transfer was removed meanwhile (after a cancel);
    /// with the folder it is in.
    extract_jobs: HashMap<u64, (Archive, PathBuf)>,
}

/// The app quitting: the extractions under way and in line are cancelled,
/// and given a moment to stop 7-Zip and clear their hidden folders.
impl Drop for Engine {
    fn drop(&mut self) {
        for t in &self.transfers {
            if let Some(cancel) = &t.extract_cancel {
                cancel.store(true, Ordering::Relaxed);
            }
        }
        self.extractor.shutdown(Duration::from_secs(5));
    }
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
            raised: Vec::new(),
            extractor: Extractor::default(),
            extract_jobs: HashMap::new(),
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
            rest.append(&mut self.raised);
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
        // not while it is under way or being unpacked: replacing it would
        // drop the handle that cancels its extraction
        let Some(t) = self
            .transfers
            .iter_mut()
            .find(|t| t.id == id && !t.is_active())
        else {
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
            passive: profile.passive,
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

    /// Unpack transfer `id`'s download, an archive, into its folder;
    /// `delete` the archive afterwards; with `nested`, the archives that
    /// come out of it too. Waits instead while other parts of a split
    /// archive are still downloading or being unpacked.
    pub fn extract(&mut self, id: u64, delete: bool, nested: bool) {
        let Some(t) = self.transfers.iter().find(|t| t.id == id) else {
            return;
        };
        if !t.can_extract() {
            return;
        }
        let (Some(path), Some(archive)) = (t.path.clone(), t.archive()) else {
            return;
        };
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let sibling_busy = self.part_busy(id, &archive, &dir);
        let first = dir.join(&archive.first);
        // a split archive whose first part isn't here (yet), though others are
        let parts_missing =
            archive.parts.is_some() && !first.is_file() && !archive.files_in(&dir).is_empty();
        let update = if sibling_busy || parts_missing {
            Extraction::WaitingForParts
        } else if !first.is_file() {
            Extraction::Failed("the file is gone".into())
        } else {
            let cancel = Arc::new(AtomicBool::new(false));
            let job = extract::Job {
                id,
                path: first,
                archive,
                delete,
                nested,
                cancel: cancel.clone(),
            };
            self.extract_jobs
                .insert(id, (job.archive.clone(), dir.clone()));
            self.extractor.submit(job, &self.sink);
            if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
                t.extract_cancel = Some(cancel);
            }
            Extraction::Queued
        };
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            t.extraction = Some(update);
        }
    }

    /// Stop unpacking transfer `id`'s download; what came out so far goes.
    pub fn cancel_extract(&mut self, id: u64) {
        let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) else {
            return;
        };
        // the handle stays until the worker reports the job's end (see
        // `apply`): no new job is started before then
        if let Some(cancel) = &t.extract_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        if t.extraction.as_ref().is_some_and(Extraction::is_busy) {
            t.extraction = Some(Extraction::Cancelled);
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.transfers.retain(|t| t.id != id || t.is_active());
    }

    pub fn clear_finished(&mut self) {
        self.transfers.retain(Transfer::is_active);
    }

    /// Whether the app is connected to `network`, or connecting.
    pub fn is_connected(&self, network: &str) -> bool {
        self.workers.contains_key(network)
    }

    pub fn active_count(&self) -> usize {
        self.transfers.iter().filter(|t| t.is_active()).count()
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
                self.raised.extend(fallbacks);
                return None;
            }
            Event::Extract { id, update } => {
                self.extract_update(*id, update.clone());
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
                    if t.status == Status::Done {
                        return Some(Event::Downloaded { id });
                    }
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

    /// What the extraction worker reported for transfer `id`. Its end is
    /// told to the other parts of the same archive too: unpacked, they are
    /// as well; failed, those waiting for it won't come out either.
    fn extract_update(&mut self, id: u64, update: Extraction) {
        let archive = if update.is_busy() {
            None
        } else {
            // from when the job started: the transfer may be gone since
            self.extract_jobs.remove(&id).or_else(|| {
                let t = self.transfers.iter().find(|t| t.id == id)?;
                let dir = t.path.as_ref()?.parent()?.to_path_buf();
                Some((t.archive()?, dir))
            })
        };
        // missing parts with none of them still downloading: nothing will
        // come that this could wait for, so a part is damaged or was never
        // asked for (once it is downloaded, it unpacks them all)
        let update = match update {
            Extraction::WaitingForParts
                if !archive
                    .as_ref()
                    .is_some_and(|(a, dir)| self.part_busy(id, a, dir)) =>
            {
                Extraction::Failed("parts of it are missing or damaged".into())
            }
            update => update,
        };
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            // a cancelled extraction stays cancelled whatever the worker
            // reported before it saw the cancel
            let cancelled = t.extraction == Some(Extraction::Cancelled);
            if cancelled && update.is_busy() {
                return;
            }
            if !update.is_busy() {
                t.extract_cancel = None;
            }
            t.extraction = Some(update.clone());
        }
        let Some((archive, dir)) = archive else {
            return;
        };
        // the parts are in its folder: an archive of the same name in
        // another one wasn't unpacked by this. A numbered part
        // (`name.002`) is one in the run of numbers there, or one that is
        // gone, deleted with the rest
        let files = archive.files_in(&dir);
        let part = |o: &Transfer| {
            let Some(path) = o.path.as_deref() else {
                return false;
            };
            let name = o.file_name();
            path.parent() == Some(dir.as_path())
                && (archive.has_part(&name)
                    || (archive.numbered_part(&name).is_some()
                        && (!path.is_file() || files.iter().any(|f| f == path))))
        };
        for o in &mut self.transfers {
            if o.id == id || !part(o) {
                continue;
            }
            match (&update, &o.extraction) {
                (
                    Extraction::Done(dest),
                    Some(Extraction::WaitingForParts | Extraction::Failed(_)),
                ) => o.extraction = Some(Extraction::Done(dest.clone())),
                // one that waited for the cancelled extraction: not anymore
                (Extraction::Done(dest), Some(Extraction::Cancelled))
                    if o.extract_cancel.is_none() =>
                {
                    o.extraction = Some(Extraction::Done(dest.clone()));
                }
                // a later part of a numbered split (`name.002`) downloaded
                // before its first part, which nothing told it was a part
                // of then: unpacked with the rest, not to be unpacked again.
                // Only such a part: another archive of the same name wasn't
                // unpacked by this
                (Extraction::Done(dest), None)
                    if o.status == Status::Done
                        && matches!(archive.parts, Some(extract::Parts::Numbered { .. }))
                        && Archive::parse(&o.file_name()).is_none() =>
                {
                    o.extraction = Some(Extraction::Done(dest.clone()));
                }
                (Extraction::Failed(e), Some(Extraction::WaitingForParts)) => {
                    o.extraction = Some(Extraction::Failed(e.clone()));
                }
                // cancelled: those that waited for it would wait forever,
                // and can be extracted again like it
                (Extraction::Cancelled, Some(Extraction::WaitingForParts)) => {
                    o.extraction = Some(Extraction::Cancelled);
                }
                _ => {}
            }
        }
    }

    /// Whether a part of `archive` other than transfer `id`'s is still
    /// downloading or being unpacked. A single archive has no other parts:
    /// another download of the same name (saved as `x (1).zip` once it
    /// arrives) is another file, which it mustn't wait for. Nor is a part
    /// of the same name in another folder, whose end wouldn't free it.
    ///
    /// A numbered part without an extension before its number (`name.002`)
    /// is one only in `dir`, `archive`'s folder (or one not offered yet,
    /// whose folder isn't known), within the run of numbers from `.001`
    /// there, counting those still coming: `name.264` (raw video, say)
    /// isn't waited for.
    fn part_busy(&self, id: u64, archive: &Archive, dir: &Path) -> bool {
        if archive.parts.is_none() {
            return false;
        }
        // nor does a part (a `.rar` alone may be one) wait for another
        // download of its own name: another copy, not another part
        let own = self.transfer(id).map(Transfer::file_name);
        let in_dir = |o: &Transfer| o.path.as_deref().is_none_or(|p| p.parent() == Some(dir));
        let mut run = None;
        self.transfers.iter().any(|o| {
            if o.id == id || !o.is_active() {
                return false;
            }
            let name = o.file_name();
            if own
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(&name))
            {
                return false;
            }
            (in_dir(o) && archive.has_part(&name))
                || (in_dir(o)
                    && archive.numbered_part(&name).is_some_and(|n| {
                        let run = *run.get_or_insert_with(|| {
                            let names: Vec<String> = self
                                .transfers
                                .iter()
                                .filter(|o| in_dir(o))
                                .map(Transfer::file_name)
                                .collect();
                            archive.numbered_run(dir, names.iter().map(String::as_str))
                        });
                        n <= run
                    }))
        })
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

    /// A transfer `id` of file `name`, in `status`, saved in `dir`.
    fn file(id: u64, name: &str, status: Status, dir: &Path) -> Transfer {
        let mut t = transfer();
        t.id = id;
        t.hit.name = name.into();
        t.path = Some(dir.join(name));
        t.status = status;
        t
    }

    #[test]
    fn a_finished_download_is_handed_on_to_extract() {
        let mut engine = Engine::new(Arc::new(|_| {}));
        engine.transfers.push(transfer());
        let done = Event::Status {
            id: 1,
            status: Status::Done,
        };
        assert!(matches!(
            engine.apply(done),
            Some(Event::Downloaded { id: 1 })
        ));
        // only once
        let again = Event::Status {
            id: 1,
            status: Status::Done,
        };
        assert!(engine.apply(again).is_none());
    }

    // `extract` does nothing in a build without 7-Zip
    #[cfg(sevenzip)]
    #[test]
    fn the_parts_of_a_split_archive_wait_for_each_other() {
        let dir = std::env::temp_dir().join(format!("domloader-parts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // the parts downloaded so far; part 1 not (yet), nor other.zip
        std::fs::write(dir.join("x.part3.rar"), b"3").unwrap();
        std::fs::write(dir.join("y.rar"), b"y").unwrap();
        let mut engine = Engine::new(Arc::new(|_| {}));
        engine.transfers = vec![
            file(1, "x.part1.rar", Status::Done, &dir),
            file(2, "x.part2.rar", Status::Downloading, &dir),
            file(3, "other.zip", Status::Done, &dir),
            file(4, "x.part3.rar", Status::Done, &dir),
            file(5, "y.rar", Status::Done, &dir),
            file(6, "gone.rar", Status::Done, &dir),
        ];
        // part 2 still downloading: part 1 waits for it
        engine.extract(1, false, false);
        assert_eq!(
            engine.transfers[0].extraction,
            Some(Extraction::WaitingForParts)
        );
        // a part whose first part isn't there (yet) waits too
        engine.transfers[1].status = Status::Done;
        engine.extract(4, false, false);
        assert_eq!(
            engine.transfers[3].extraction,
            Some(Extraction::WaitingForParts)
        );
        // a single archive that is gone fails
        engine.extract(3, false, false);
        assert_eq!(
            engine.transfers[2].extraction,
            Some(Extraction::Failed("the file is gone".into()))
        );
        // and so does a lone .rar, which has no parts to wait for
        engine.extract(6, false, false);
        assert_eq!(
            engine.transfers[5].extraction,
            Some(Extraction::Failed("the file is gone".into()))
        );
        // one that is there is started, and remembered until it ends
        engine.extract(5, false, false);
        assert_eq!(engine.transfers[4].extraction, Some(Extraction::Queued));
        assert!(engine.extract_jobs.contains_key(&5));
        // one part unpacked: so are the parts that waited, not other files
        engine.transfers[1].extraction = Some(Extraction::Running(0.5));
        engine.sink.send(Event::Extract {
            id: 2,
            update: Extraction::Done(dir.join("x")),
        });
        engine.poll();
        for i in [0, 1, 3] {
            assert_eq!(
                engine.transfers[i].extraction,
                Some(Extraction::Done(dir.join("x")))
            );
        }
        assert!(matches!(
            engine.transfers[2].extraction,
            Some(Extraction::Failed(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_parts_with_nothing_to_wait_for_fail() {
        let dir = Path::new("/downloads");
        let mut engine = Engine::new(Arc::new(|_| {}));
        engine.transfers = vec![
            file(1, "x.part1.rar", Status::Done, dir),
            file(2, "x.part2.rar", Status::Downloading, dir),
        ];
        let missing = |engine: &mut Engine| {
            engine.transfers[0].extraction = Some(Extraction::Running(0.9));
            engine.apply(Event::Extract {
                id: 1,
                update: Extraction::WaitingForParts,
            });
            engine.transfers[0].extraction.clone()
        };
        // part 2 still coming: worth waiting for
        assert_eq!(missing(&mut engine), Some(Extraction::WaitingForParts));
        // every part there, yet 7-Zip misses one: damaged, not waiting
        engine.transfers[1].status = Status::Done;
        assert_eq!(
            missing(&mut engine),
            Some(Extraction::Failed(
                "parts of it are missing or damaged".into()
            ))
        );
    }

    #[test]
    fn a_single_archive_waits_for_no_download_of_the_same_name() {
        let dir = Path::new("/downloads");
        let mut engine = Engine::new(Arc::new(|_| {}));
        let mut pending = file(2, "x.zip", Status::Requested, dir);
        // not offered yet: known by the search result's name only
        pending.path = None;
        engine.transfers = vec![file(1, "x.zip", Status::Done, dir), pending];
        let archive = Archive::parse("x.zip").unwrap();
        assert!(!engine.part_busy(1, &archive, dir));
        // a split archive's part does wait for the others
        engine.transfers[1].hit.name = "y.part2.rar".into();
        assert!(engine.part_busy(1, &Archive::parse("y.part1.rar").unwrap(), dir));
        // nor does a `.rar` (maybe the first of `.r00`, …) wait for another
        // download of its own name
        engine.transfers[0].path = Some(dir.join("z.rar"));
        engine.transfers[1].hit.name = "z.rar".into();
        assert!(!engine.part_busy(1, &Archive::parse("z.rar").unwrap(), dir));
        // but a later part of a numbered split is waited for
        engine.transfers[0].path = Some(dir.join("Show.2024.001"));
        engine.transfers[1].hit.name = "Show.2024.002".into();
        let numbered = Archive::parse("Show.2024.001").unwrap();
        assert!(engine.part_busy(1, &numbered, dir));
        // not a file of that name past the run of numbers (raw video)
        engine.transfers[1].hit.name = "Show.2024.264".into();
        assert!(!engine.part_busy(1, &numbered, dir));
        // nor a part in another folder
        engine.transfers[1].hit.name = "Show.2024.002".into();
        engine.transfers[1].path = Some(Path::new("/elsewhere").join("Show.2024.002"));
        assert!(!engine.part_busy(1, &numbered, dir));
    }

    #[test]
    fn the_end_of_a_removed_transfers_extraction_reaches_its_other_parts() {
        let dir = Path::new("/downloads");
        let mut engine = Engine::new(Arc::new(|_| {}));
        let mut part3 = file(3, "x.part3.rar", Status::Done, dir);
        part3.extraction = Some(Extraction::Running(0.9));
        part3.extract_cancel = Some(Arc::new(AtomicBool::new(false)));
        engine.transfers = vec![
            file(1, "x.part1.rar", Status::Done, dir),
            file(2, "x.part2.rar", Status::Done, dir),
            part3,
        ];
        engine.transfers[0].extraction = Some(Extraction::WaitingForParts);
        engine.transfers[1].extraction = Some(Extraction::WaitingForParts);
        engine
            .extract_jobs
            .insert(3, (Archive::parse("x.part3.rar").unwrap(), dir.into()));
        // cancelled, and removed before the worker saw the cancel
        engine.cancel_extract(3);
        engine.remove(3);
        assert_eq!(engine.transfers.len(), 2);
        // which was too late: it finished
        engine.apply(Event::Extract {
            id: 3,
            update: Extraction::Done(dir.join("x")),
        });
        for t in &engine.transfers {
            assert_eq!(t.extraction, Some(Extraction::Done(dir.join("x"))));
        }
        assert!(engine.extract_jobs.is_empty());
    }

    #[test]
    fn a_numbered_part_done_before_its_first_is_unpacked_with_it() {
        let dir = Path::new("/downloads");
        let mut engine = Engine::new(Arc::new(|_| {}));
        // `.002` arrived first: no archive by its name, so never extracted
        engine.transfers = vec![
            file(1, "Show.2024.001", Status::Done, dir),
            file(2, "Show.2024.002", Status::Done, dir),
            file(3, "Show.2024.003", Status::Downloading, dir),
        ];
        engine
            .extract_jobs
            .insert(1, (Archive::parse("Show.2024.001").unwrap(), dir.into()));
        engine.apply(Event::Extract {
            id: 1,
            update: Extraction::Done(dir.join("Show.2024")),
        });
        // no Extract left on it for a set already unpacked
        assert_eq!(
            engine.transfers[1].extraction,
            Some(Extraction::Done(dir.join("Show.2024")))
        );
        // one still downloading isn't done
        assert_eq!(engine.transfers[2].extraction, None);
    }

    #[test]
    fn a_numbered_part_elsewhere_or_past_the_run_is_not_unpacked_with_it() {
        let dir = std::env::temp_dir().join(format!("domloader-e-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["Show.2024.001", "Show.2024.002", "Show.2024.264"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let mut engine = Engine::new(Arc::new(|_| {}));
        engine.transfers = vec![
            file(1, "Show.2024.001", Status::Done, &dir),
            file(2, "Show.2024.002", Status::Done, &dir),
            file(3, "Show.2024.264", Status::Done, &dir),
            file(4, "Show.2024.002", Status::Done, Path::new("/elsewhere")),
        ];
        // raw video beside the parts is no archive to unpack
        assert!(engine.transfers[1].archive().is_some());
        assert!(engine.transfers[2].archive().is_none());
        engine
            .extract_jobs
            .insert(1, (Archive::parse("Show.2024.001").unwrap(), dir.clone()));
        engine.apply(Event::Extract {
            id: 1,
            update: Extraction::Done(dir.join("Show.2024")),
        });
        assert_eq!(
            engine.transfers[1].extraction,
            Some(Extraction::Done(dir.join("Show.2024")))
        );
        assert_eq!(engine.transfers[2].extraction, None);
        assert_eq!(engine.transfers[3].extraction, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_parts_that_waited_are_freed_by_a_cancel() {
        let dir = Path::new("/downloads");
        let mut engine = Engine::new(Arc::new(|_| {}));
        engine.transfers = vec![
            file(1, "x.part1.rar", Status::Done, dir),
            file(2, "x.part2.rar", Status::Done, dir),
            file(3, "y.part1.rar", Status::Done, dir),
        ];
        engine.transfers[0].extraction = Some(Extraction::WaitingForParts);
        engine.transfers[1].extraction = Some(Extraction::Running(0.2));
        engine.transfers[2].extraction = Some(Extraction::WaitingForParts);
        engine.apply(Event::Extract {
            id: 2,
            update: Extraction::Cancelled,
        });
        // not waiting forever for a job that won't come: can be started again
        assert_eq!(engine.transfers[0].extraction, Some(Extraction::Cancelled));
        assert!(engine.transfers[0].extract_cancel.is_none());
        // another archive's part is left alone
        assert_eq!(
            engine.transfers[2].extraction,
            Some(Extraction::WaitingForParts)
        );
    }

    #[test]
    fn the_parts_that_waited_fail_with_the_one_that_failed() {
        let dir = Path::new("/downloads");
        let mut engine = Engine::new(Arc::new(|_| {}));
        engine.transfers = vec![
            file(1, "x.part1.rar", Status::Done, dir),
            file(2, "x.part2.rar", Status::Done, dir),
            file(3, "y.part1.rar", Status::Done, dir),
        ];
        engine.transfers[0].extraction = Some(Extraction::WaitingForParts);
        engine.transfers[1].extraction = Some(Extraction::Running(0.2));
        engine.transfers[2].extraction = Some(Extraction::WaitingForParts);
        let damaged = Extraction::Failed("the archive is damaged".into());
        engine.apply(Event::Extract {
            id: 2,
            update: damaged.clone(),
        });
        assert_eq!(engine.transfers[0].extraction, Some(damaged.clone()));
        assert_eq!(engine.transfers[1].extraction, Some(damaged));
        assert_eq!(
            engine.transfers[2].extraction,
            Some(Extraction::WaitingForParts)
        );
    }

    #[test]
    fn a_cancelled_extraction_stays_cancelled_unless_it_finished() {
        let mut engine = Engine::new(Arc::new(|_| {}));
        let mut t = transfer();
        t.status = Status::Done;
        t.extraction = Some(Extraction::Running(0.3));
        let cancel = Arc::new(AtomicBool::new(false));
        t.extract_cancel = Some(cancel.clone());
        engine.transfers.push(t);
        assert_eq!(engine.active_count(), 1);
        // busy: neither removed nor cleared
        engine.remove(1);
        engine.clear_finished();
        assert_eq!(engine.transfers.len(), 1);

        engine.cancel_extract(1);
        assert!(cancel.load(Ordering::Relaxed));
        assert_eq!(engine.transfers[0].extraction, Some(Extraction::Cancelled));
        assert_eq!(engine.active_count(), 0);
        let update = |update| Event::Extract { id: 1, update };
        engine.apply(update(Extraction::Running(0.4)));
        assert_eq!(engine.transfers[0].extraction, Some(Extraction::Cancelled));
        // not started again before the worker is done with it
        assert!(engine.transfers[0].extract_cancel.is_some());
        // too late to stop: what came out is there, and shown
        engine.apply(update(Extraction::Done("/x".into())));
        assert_eq!(
            engine.transfers[0].extraction,
            Some(Extraction::Done("/x".into()))
        );
        assert_eq!(engine.transfers[0].shown_path(), Some(Path::new("/x")));
        assert!(engine.transfers[0].extract_cancel.is_none());
        engine.clear_finished();
        assert!(engine.transfers.is_empty());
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
