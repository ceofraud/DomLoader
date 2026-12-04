//! Unpacking finished downloads with the 7-Zip built into the app: which
//! files are archives (and which belong to one split into parts), where
//! their contents go, and a worker that runs one extraction at a time and
//! reports its progress as [`Event::Extract`]s.
//!
//! An archive is unpacked into a hidden folder beside it first, and moved
//! into place only once 7-Zip is done: a single top-level file or folder
//! as itself, more under a folder named after the archive. A failed or
//! cancelled extraction leaves nothing behind.
//!
//! Asked to, archives that come out of an archive are unpacked too, before
//! the move, layer by layer (a `.tar` of `.zip`s that each hold a part of
//! a split `.rar`, say): each into the folder it lies in, and deleted once
//! it came out intact. One that doesn't unpack is kept as it is.

mod sevenzip;

use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use sevenzip::{available, version};

use crate::engine::{Event, Extraction, Sink};

/// What an archive's name says about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Archive {
    /// The name of the file 7-Zip opens: the first part of a split archive,
    /// the file itself otherwise.
    pub first: String,
    /// The name without its archive extensions, for the folder it unpacks to.
    pub base: String,
    /// How its parts are named, when it is split into several.
    pub parts: Option<Parts>,
    /// A tar inside a compressed file (`.tar.gz`, `.tgz`, …): unpacked in one
    /// go, through both.
    pub tarball: bool,
    /// The ` (1)`, ` (2)`, … before the last extension of every part of a
    /// split archive downloaded again while the first copy was there (see
    /// `dcc::destination`): `x.part1 (1).rar`, `x.part2 (1).rar`, ….
    /// 7-Zip can't find such parts by itself, so they are linked under
    /// their plain names first (see [`with_plain_names`]).
    pub copy: Option<String>,
}

/// How the parts of a split archive are named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parts {
    /// `name.part1.rar`, `name.part2.rar`, … (or `part01`, …).
    Rar { prefix: String },
    /// `name.rar`, `name.r00`, `name.r01`, …
    OldRar { stem: String },
    /// `name.7z.001`, `name.7z.002`, … (or `name.zip.001`, `name.001`, …).
    Numbered { stem: String },
}

impl Archive {
    /// What `name` is, if it is an archive this app unpacks. Disc images,
    /// comic books and packages, which 7-Zip opens too, are left alone.
    pub fn parse(name: &str) -> Option<Archive> {
        // a numbered copy of a part of a split archive, its parts numbered
        // alike; a single archive's ` (N)` is just a part of its name
        if let Some((plain, copy)) = split_copy(name) {
            if let Some(mut a) = Self::parse_plain(&plain).filter(|a| a.parts.is_some()) {
                a.first = with_copy(&a.first, &copy);
                a.base = format!("{}{copy}", a.base);
                a.copy = Some(copy);
                return Some(a);
            }
        }
        Self::parse_plain(name)
    }

    fn parse_plain(name: &str) -> Option<Archive> {
        Self::parse_name(name).filter(|a| !a.base.is_empty() && !a.first.is_empty())
    }

    fn parse_name(name: &str) -> Option<Archive> {
        let lower = name.to_ascii_lowercase();
        // name.part<N>.rar
        if let Some(rest) = lower.strip_suffix(".rar") {
            if let Some(at) = rest.rfind(".part") {
                let digits = &rest[at + 5..];
                if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                    let prefix = &name[..at + 5];
                    let first = format!(
                        "{prefix}{:0width$}{}",
                        1,
                        &name[rest.len()..],
                        width = digits.len()
                    );
                    return Some(Archive {
                        first,
                        base: name[..at].to_string(),
                        parts: Some(Parts::Rar {
                            prefix: prefix.to_string(),
                        }),
                        tarball: false,
                        copy: None,
                    });
                }
            }
            let stem = &name[..rest.len()];
            return Some(Archive {
                first: name.to_string(),
                base: stem.to_string(),
                parts: Some(Parts::OldRar {
                    stem: stem.to_string(),
                }),
                tarball: false,
                copy: None,
            });
        }
        let (stem, ext) = name.rsplit_once('.')?;
        let ext_lower = ext.to_ascii_lowercase();
        // name.r00, name.r01, …: the parts after name.rar
        if ext_lower.len() == 3
            && ext_lower.starts_with('r')
            && ext_lower[1..].bytes().all(|b| b.is_ascii_digit())
        {
            return Some(Archive {
                first: format!(
                    "{stem}.{}",
                    if ext.starts_with('R') { "RAR" } else { "rar" }
                ),
                base: stem.to_string(),
                parts: Some(Parts::OldRar {
                    stem: stem.to_string(),
                }),
                tarball: false,
                copy: None,
            });
        }
        // name.7z.001, movie.mkv.001 (HJSplit), name.001: 7-Zip opens the
        // first and finds the rest. A later part needs an extension before
        // its number, so that `clip.264` (raw video) or `Show.2024.265`
        // isn't taken for one
        let numbered = |ext: &str| ext.len() == 3 && ext.bytes().all(|b| b.is_ascii_digit());
        let named_part = stem.rsplit_once('.').is_some_and(|(_, inner)| {
            !inner.is_empty() && !inner.bytes().all(|b| b.is_ascii_digit())
        });
        if numbered(ext) && ext != "000" && (ext == "001" || named_part) {
            let inner = Archive::parse(stem);
            let base = match &inner {
                Some(a) if a.parts.is_none() || matches!(a.parts, Some(Parts::OldRar { .. })) => {
                    a.base.clone()
                }
                _ => stem.to_string(),
            };
            return Some(Archive {
                first: format!("{stem}.001"),
                base,
                parts: Some(Parts::Numbered {
                    stem: stem.to_string(),
                }),
                tarball: false,
                copy: None,
            });
        }
        let tar_stem = || {
            stem.to_ascii_lowercase()
                .ends_with(".tar")
                .then(|| stem[..stem.len() - 4].to_string())
        };
        let (base, tarball) = match ext_lower.as_str() {
            "zip" | "7z" | "tar" => (stem.to_string(), false),
            "tgz" | "tbz" | "tbz2" | "txz" | "tzst" => (stem.to_string(), true),
            "gz" | "bz2" | "xz" | "zst" => match tar_stem() {
                Some(base) => (base, true),
                None => (stem.to_string(), false),
            },
            _ => return None,
        };
        Some(Archive {
            first: name.to_string(),
            base,
            parts: None,
            tarball,
            copy: None,
        })
    }

    /// Whether `name` is one of this archive's parts by its name alone
    /// (the first included). A later part of a numbered split without an
    /// extension before its number (`name.002`) isn't: only the parts
    /// beside it tell (see [`Archive::has_part_in`]).
    pub fn has_part(&self, name: &str) -> bool {
        Archive::parse(name).is_some_and(|a| a.first.eq_ignore_ascii_case(&self.first))
    }

    /// The number of `name` if it may be a later part of this numbered
    /// split without an extension before its number (`name.002`), which
    /// may as well be something else (`clip.264`, raw video): it is one
    /// only within the run of numbers from `.001` (see
    /// [`Archive::numbered_run`]).
    pub fn numbered_part(&self, name: &str) -> Option<u32> {
        if !matches!(self.parts, Some(Parts::Numbered { .. })) {
            return None;
        }
        numbered_first(name).filter(|f| f.eq_ignore_ascii_case(&self.first))?;
        name.rsplit_once('.')?.1.parse().ok()
    }

    /// How far the run of this numbered split's parts reaches from `.001`
    /// without a gap: those in `dir`, and `coming` (the names of parts
    /// still downloading there). 0 when `.001` is neither.
    pub fn numbered_run<'a>(&self, dir: &Path, coming: impl IntoIterator<Item = &'a str>) -> u32 {
        let number = |name: &str| {
            if self.has_part(name) {
                name.rsplit_once('.')?.1.parse::<u32>().ok()
            } else {
                self.numbered_part(name)
            }
        };
        let mut numbers = std::collections::HashSet::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            numbers.extend(
                entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                    .filter_map(|e| number(&e.file_name().to_string_lossy())),
            );
        }
        numbers.extend(coming.into_iter().filter_map(number));
        let mut run = 0;
        while numbers.contains(&(run + 1)) {
            run += 1;
        }
        run
    }

    /// Whether `name` in `dir` is one of this archive's parts: by its
    /// name, or as a numbered part (`name.002`) in the run of numbers
    /// from `.001` there.
    pub fn has_part_in(&self, dir: &Path, name: &str) -> bool {
        self.has_part(name)
            || self
                .numbered_part(name)
                .is_some_and(|n| n <= self.numbered_run(dir, []))
    }

    /// Whether it is split into parts, as far as the files in `dir` tell:
    /// `name.rar` is the first part only when `name.r00` is beside it.
    pub fn is_split(&self, dir: &Path) -> bool {
        match self.parts {
            None => false,
            Some(Parts::OldRar { .. }) => self.files_in(dir).len() > 1,
            Some(_) => true,
        }
    }

    /// The archive's files in `dir`: all of its parts there.
    pub fn files_in(&self, dir: &Path) -> Vec<PathBuf> {
        if self.parts.is_none() {
            return vec![dir.join(&self.first)];
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                self.has_part(&name) || self.numbered_part(&name).is_some()
            })
            .map(|e| e.path())
            .collect();
        files.sort();
        if matches!(self.parts, Some(Parts::Numbered { .. })) {
            // the run of numbers 7-Zip reads, from the lowest one here on
            // without a gap: a `name.264` (raw video) beside `name.001`
            // isn't a part, and mustn't go when the parts are deleted
            let number = |p: &PathBuf| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .and_then(|e| e.parse::<u32>().ok())
            };
            files.sort_by_key(|p| number(p));
            let mut next = None;
            files.retain(|p| {
                let Some(n) = number(p) else {
                    return false;
                };
                if next.is_some_and(|next| n != next) {
                    return false;
                }
                next = Some(n + 1);
                true
            });
        }
        files
    }
}

/// One archive to unpack, for the worker.
pub struct Job {
    /// The transfer that asked for it.
    pub id: u64,
    /// The archive's file (its first part, if split).
    pub path: PathBuf,
    pub archive: Archive,
    /// Delete the archive (all of its parts) once it is unpacked.
    pub delete: bool,
    /// Unpack the archives that come out of it too.
    pub nested: bool,
    /// Set to stop it, before or while it runs.
    pub cancel: Arc<AtomicBool>,
}

/// The extraction worker: one thread, started with the first job, that
/// unpacks one archive after the other, so that several finishing at once
/// don't fight over the disk.
#[derive(Default)]
pub struct Extractor {
    jobs: Option<Sender<Job>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Extractor {
    pub fn submit(&mut self, job: Job, sink: &Sink) {
        if self.jobs.is_none() {
            let (tx, rx) = std::sync::mpsc::channel::<Job>();
            let sink = sink.clone();
            self.worker = Some(std::thread::spawn(move || {
                for job in rx {
                    work(&job, &sink);
                }
            }));
            self.jobs = Some(tx);
        }
        let jobs = self.jobs.as_ref().expect("just started");
        if let Err(std::sync::mpsc::SendError(job)) = jobs.send(job) {
            // the worker is gone (it can't be, short of a bug): say so
            // rather than leave the download "waiting to extract"
            self.jobs = None;
            let update = Extraction::Failed("the extractor stopped unexpectedly".into());
            sink.send(Event::Extract { id: job.id, update });
        }
    }

    /// Take no more jobs and wait, `wait` at most, for the worker to be
    /// done with those it has, which the caller cancelled: so that quitting
    /// the app stops 7-Zip and clears its hidden folder rather than leave
    /// both behind.
    pub fn shutdown(&mut self, wait: Duration) {
        self.jobs = None;
        let Some(worker) = self.worker.take() else {
            return;
        };
        let until = std::time::Instant::now() + wait;
        while !worker.is_finished() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Run `job` and report how it went.
fn work(job: &Job, sink: &Sink) {
    let id = job.id;
    if job.cancel.load(Ordering::Relaxed) {
        sink.send(Event::Extract {
            id,
            update: Extraction::Cancelled,
        });
        return;
    }
    let report = |update| sink.send(Event::Extract { id, update });
    report(Extraction::Running(0.0));
    let exe = match sevenzip::install() {
        Ok(exe) => exe,
        Err(e) => {
            sink.log(id, format!("Can't extract: {e}"));
            report(Extraction::Failed(e));
            return;
        }
    };
    sink.log(
        id,
        format!(
            "Extracting {} with 7-Zip {}",
            job.path.display(),
            version().unwrap_or_default()
        ),
    );
    let update = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        extract(&exe, job, &|f| report(Extraction::Running(f)), &|line| {
            sink.log(id, line)
        })
    }))
    .unwrap_or_else(|_| {
        Err(Failure::Failed(
            "the extraction stopped unexpectedly".into(),
        ))
    });
    let update = match update {
        Ok(dest) => {
            sink.log(id, format!("Extracted to {}", dest.display()));
            Extraction::Done(dest)
        }
        Err(Failure::Cancelled) => {
            sink.log(id, "Extraction cancelled");
            Extraction::Cancelled
        }
        Err(Failure::MissingParts) => {
            sink.log(id, "Some parts of the archive aren't there yet");
            Extraction::WaitingForParts
        }
        Err(Failure::Failed(e)) => {
            sink.log(id, format!("Extraction failed: {e}"));
            Extraction::Failed(e)
        }
    };
    report(update);
}

/// Why an extraction didn't finish.
#[derive(Debug, PartialEq)]
pub enum Failure {
    Cancelled,
    /// A split archive is missing parts (not downloaded yet).
    MissingParts,
    Failed(String),
}

/// Unpack `job` with the 7-Zip program `exe`: into a hidden folder beside
/// it first, then into place. `progress` hears how far along it is (0 to
/// 1), `log` what 7-Zip had to say. Where it all went, on success.
pub fn extract(
    exe: &Path,
    job: &Job,
    progress: &dyn Fn(f32),
    log: &dyn Fn(String),
) -> Result<PathBuf, Failure> {
    let dir = job
        .path
        .parent()
        .ok_or_else(|| Failure::Failed("the archive is in no folder".into()))?;
    let staging = dir.join(format!(".{}.extracting", job.archive.base));
    if staging.exists() {
        // left by an earlier attempt the app didn't live to clean up
        let _ = std::fs::remove_dir_all(&staging);
    }
    std::fs::create_dir_all(&staging)
        .map_err(|e| Failure::Failed(format!("could not create {}: {e}", staging.display())))?;
    let result = with_plain_names(job, dir, |job| run(exe, job, &staging, progress, log)).and_then(
        |clean| {
            if job.nested {
                unpack_nested(exe, job, &staging, progress, log)?;
            }
            let dest = settle(&staging, dir, &job.archive.base)?;
            Ok((dest, clean))
        },
    );
    let _ = std::fs::remove_dir_all(&staging);
    let (dest, clean) = result?;
    // the archive goes only when every file came out intact
    if job.delete && clean {
        for file in job.archive.files_in(dir) {
            match std::fs::remove_file(&file) {
                Ok(()) => log(format!("Deleted {}", file.display())),
                Err(e) => log(format!("Could not delete {}: {e}", file.display())),
            }
        }
    }
    Ok(dest)
}

/// `x.part1.rar` and ` (1)` from `x.part1 (1).rar`: the number a download
/// gets before its last extension when its name is taken.
fn split_copy(name: &str) -> Option<(String, String)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let open = stem.rfind(" (")?;
    let digits = stem[open + 2..].strip_suffix(')')?;
    if open == 0 || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((format!("{}.{ext}", &stem[..open]), stem[open..].to_string()))
}

/// The first part's name, `name.001`, if `name` could be a later part of a
/// numbered split (`name.002`, …). [`Archive::parse`] doesn't take such a
/// name for an archive by itself (`clip.264` is raw video), but it is a
/// part of the one its first part beside it says.
pub fn numbered_first(name: &str) -> Option<String> {
    let (stem, ext) = name.rsplit_once('.')?;
    (!stem.is_empty() && ext.len() == 3 && ext.bytes().all(|b| b.is_ascii_digit()) && ext != "000")
        .then(|| format!("{stem}.001"))
}

/// `name` with `copy` before its last extension: `x.part1 (1).rar`.
fn with_copy(name: &str, copy: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) => format!("{stem}{copy}.{ext}"),
        None => format!("{name}{copy}"),
    }
}

/// `f` on `job`; or, if it is a numbered copy of a split archive, on its
/// parts under their plain names: hard links (copies where there can be
/// none) in a hidden folder beside them, since 7-Zip finds each next part
/// by the name of the one before.
fn with_plain_names<T>(
    job: &Job,
    dir: &Path,
    f: impl FnOnce(&Job) -> Result<T, Failure>,
) -> Result<T, Failure> {
    if job.archive.copy.is_none() || !job.archive.is_split(dir) {
        return f(job);
    }
    let links = dir.join(format!(".{}.parts", job.archive.base));
    let _ = std::fs::remove_dir_all(&links);
    let result = link_parts(job, dir, &links).and_then(|plain| f(&plain));
    let _ = std::fs::remove_dir_all(&links);
    result
}

/// `job`'s parts in `dir`, linked into `links` under their plain names;
/// the job for them.
fn link_parts(job: &Job, dir: &Path, links: &Path) -> Result<Job, Failure> {
    let failed = |e: std::io::Error| Failure::Failed(format!("could not link its parts: {e}"));
    std::fs::create_dir_all(links).map_err(failed)?;
    let plain = |name: &str| split_copy(name).map_or_else(|| name.to_string(), |(p, _)| p);
    for file in job.archive.files_in(dir) {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let to = links.join(plain(&name));
        if std::fs::hard_link(&file, &to).is_err() {
            std::fs::copy(&file, &to).map_err(failed)?;
        }
    }
    let archive = Archive::parse_plain(&plain(&job.archive.first))
        .ok_or_else(|| Failure::Failed("its parts' names make no sense".into()))?;
    Ok(Job {
        id: job.id,
        path: links.join(&archive.first),
        archive,
        delete: false,
        nested: false,
        cancel: job.cancel.clone(),
    })
}

/// Run 7-Zip on `job` into `staging`; whether it came out without a
/// warning.
fn run(
    exe: &Path,
    job: &Job,
    staging: &Path,
    progress: &dyn Fn(f32),
    log: &dyn Fn(String),
) -> Result<bool, Failure> {
    let out_dir = format!("-o{}", staging.display());
    // -p: no password, rather than 7-Zip asking for one on a console there
    // is none of; -bsp1/-bse1: progress and errors on stdout, where they
    // are read; -scc: in UTF-8 on every platform
    let common = ["-y", "-p", "-sccUTF-8", "-bb0"];
    let mut children: Vec<Child> = Vec::new();
    let spawn_err = |e: std::io::Error| Failure::Failed(format!("could not start 7-Zip: {e}"));
    // the process whose output tells how far along it is
    let mut first = if job.archive.tarball {
        // the compressed file into the tar reader: no .tar on disk between
        let mut outer = sevenzip::command(exe)
            .arg("x")
            .args(common)
            .args(["-so", "-bsp2", "-bse2"])
            .arg(&job.path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(spawn_err)?;
        let tar = outer.stdout.take().expect("piped");
        let inner = sevenzip::command(exe)
            .args(["x", "-si", "-ttar"])
            .args(common)
            .args(["-bso0", "-bsp0", "-bse1"])
            .arg(&out_dir)
            .stdin(Stdio::from(tar))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let inner = match inner {
            Ok(inner) => inner,
            Err(e) => {
                let _ = outer.kill();
                let _ = outer.wait();
                return Err(spawn_err(e));
            }
        };
        children.push(inner);
        outer
    } else {
        sevenzip::command(exe)
            .arg("x")
            .args(common)
            .args(["-bso0", "-bsp1", "-bse1"])
            .arg(&out_dir)
            .arg(&job.path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(spawn_err)?
    };
    // read on threads of their own: a full pipe would stall 7-Zip
    let output = Arc::new(Mutex::new(Output::default()));
    let progress_pipe: Box<dyn Read + Send> = match first.stderr.take() {
        Some(err) => Box::new(err),
        None => Box::new(first.stdout.take().expect("piped")),
    };
    let fraction = Arc::new(Mutex::new(None::<f32>));
    let mut readers = vec![read_output(
        progress_pipe,
        output.clone(),
        Some(fraction.clone()),
    )];
    for child in &mut children {
        if let Some(out) = child.stdout.take() {
            readers.push(read_output(Box::new(out), output.clone(), None));
        }
    }
    children.insert(0, first);

    let mut last = -1.0;
    let mut codes = Vec::new();
    let cancelled = loop {
        if let Some(f) = fraction.lock().map_or(None, |mut f| f.take()) {
            if f != last {
                last = f;
                progress(f);
            }
        }
        if job.cancel.load(Ordering::Relaxed) {
            for child in &mut children {
                let _ = child.kill();
                let _ = child.wait();
            }
            break true;
        }
        let mut all_done = true;
        for child in &mut children {
            match child.try_wait() {
                Ok(Some(_)) => {}
                Ok(None) => all_done = false,
                Err(_) => {}
            }
        }
        if all_done {
            for child in &mut children {
                codes.push(child.wait().ok().and_then(|s| s.code()));
            }
            break false;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    for reader in readers {
        let _ = reader.join();
    }
    if cancelled {
        return Err(Failure::Cancelled);
    }
    let lines = std::mem::take(
        &mut output
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .lines,
    );
    for line in lines.iter().take(LOGGED_LINES) {
        log(format!("7-Zip: {line}"));
    }
    // 0: all went well; 1: warnings, some files may not have come out
    // whole, but the rest did; anything else: a fatal error
    let worst = codes.iter().map(|c| c.unwrap_or(255)).max().unwrap_or(255);
    match worst {
        0 => {
            progress(1.0);
            Ok(true)
        }
        1 => {
            progress(1.0);
            Ok(false)
        }
        _ => {
            let dir = job.path.parent().unwrap_or(Path::new("."));
            Err(diagnose(&lines, job.archive.is_split(dir)))
        }
    }
}

/// How many layers of archives inside archives are unpacked, at most.
const NESTED_LAYERS: usize = 4;

/// Unpack the archives in `root` (what came out of `job`), and those that
/// come out of them, and so on, up to [`NESTED_LAYERS`] deep: each into the
/// folder it lies in, then deleted. One that fails is kept, and the rest
/// go on; only a cancel stops it all.
fn unpack_nested(
    exe: &Path,
    job: &Job,
    root: &Path,
    progress: &dyn Fn(f32),
    log: &dyn Fn(String),
) -> Result<(), Failure> {
    // the archives that are to stay as they are, not tried again
    let mut kept = HashSet::new();
    for _ in 0..NESTED_LAYERS {
        let found = inner_archives(root, &kept);
        if found.is_empty() {
            return Ok(());
        }
        for (dir, archive) in found {
            if job.cancel.load(Ordering::Relaxed) {
                return Err(Failure::Cancelled);
            }
            let path = dir.join(&archive.first);
            let name = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string();
            if !path.is_file() {
                log(format!("Not extracting {name}: its first part isn't there"));
                kept.insert(path);
                continue;
            }
            log(format!("Extracting {name}, found in the archive"));
            let inner = Job {
                id: job.id,
                path: path.clone(),
                archive,
                delete: false,
                nested: false,
                cancel: job.cancel.clone(),
            };
            let staging = dir.join(format!(".{}.extracting", inner.archive.base));
            let _ = std::fs::remove_dir_all(&staging);
            let result = std::fs::create_dir_all(&staging)
                .map_err(|e| Failure::Failed(format!("could not create a folder: {e}")))
                .and_then(|()| run(exe, &inner, &staging, progress, log))
                .and_then(|clean| {
                    merge(&staging, &dir)
                        .map_err(|e| Failure::Failed(format!("could not move its files: {e}")))?;
                    Ok(clean)
                });
            let _ = std::fs::remove_dir_all(&staging);
            match result {
                Ok(true) => {
                    for file in inner.archive.files_in(&dir) {
                        let _ = std::fs::remove_file(file);
                    }
                }
                Ok(false) => {
                    log(format!(
                        "{name} had errors: kept beside what came out of it"
                    ));
                    kept.insert(path);
                }
                Err(Failure::Cancelled) => return Err(Failure::Cancelled),
                Err(Failure::MissingParts) => {
                    log(format!("{name} is missing parts: kept as it is"));
                    kept.insert(path);
                }
                Err(Failure::Failed(e)) => {
                    log(format!("Could not extract {name} ({e}): kept as it is"));
                    kept.insert(path);
                }
            }
        }
    }
    Ok(())
}

/// The archives anywhere under `root`, each once (by its first part), as
/// the folder it is in and what it is; not those in `kept`, nor anything in
/// an extraction's hidden folder.
fn inner_archives(root: &Path, kept: &HashSet<PathBuf>) -> Vec<(PathBuf, Archive)> {
    let mut found = BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_dir() {
                if !(name.starts_with('.') && name.ends_with(".extracting")) {
                    dirs.push(entry.path());
                }
            } else if kind.is_file() {
                if let Some(archive) = Archive::parse(&name) {
                    if !kept.contains(&dir.join(&archive.first)) {
                        let key = (dir.clone(), archive.first.to_lowercase());
                        found.entry(key).or_insert(archive);
                    }
                }
            }
        }
    }
    found
        .into_iter()
        .map(|((dir, _), archive)| (dir, archive))
        .collect()
}

/// Move everything in `from` into `to`: folders that are in both merged,
/// a file the same as the one already there dropped (the `file_id.diz` in
/// every part's zip), and anything else whose name is taken moved in under
/// a free name, so that nothing there is lost.
fn merge(from: &Path, to: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let name = entry.file_name();
        let dst = to.join(&name);
        let kind = entry.file_type()?;
        let dst = match dst.symlink_metadata() {
            Ok(m) if kind.is_dir() && m.is_dir() => {
                merge(&src, &dst)?;
                continue;
            }
            Ok(m) if kind.is_file() && m.is_file() && same_contents(&src, &dst)? => continue,
            Ok(_) => free_name(to, &name.to_string_lossy(), kind.is_dir()),
            Err(_) => dst,
        };
        std::fs::rename(&src, &dst)?;
    }
    Ok(())
}

/// Whether files `a` and `b` hold the same bytes.
fn same_contents(a: &Path, b: &Path) -> std::io::Result<bool> {
    if std::fs::metadata(a)?.len() != std::fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut buf_a, mut buf_b) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = a.read(&mut buf_a)?;
        if n == 0 {
            return Ok(true);
        }
        b.read_exact(&mut buf_b[..n])?;
        if buf_a[..n] != buf_b[..n] {
            return Ok(false);
        }
    }
}

/// How many of 7-Zip's lines go to the transfer's log.
const LOGGED_LINES: usize = 20;

/// Read 7-Zip's output from `pipe` until it closes, into `output`; the
/// percentages into `fraction`, if given.
fn read_output(
    mut pipe: Box<dyn Read + Send>,
    output: Arc<Mutex<Output>>,
    fraction: Option<Arc<Mutex<Option<f32>>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            let n = match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let percent = output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .feed(&buf[..n]);
            if let (Some(p), Some(fraction)) = (percent, &fraction) {
                if let Ok(mut f) = fraction.lock() {
                    *f = Some(f32::from(p) / 100.0);
                }
            }
        }
    })
}

/// 7-Zip's console output, taken apart: the progress it redraws in place
/// (with backspaces) and the lines it writes.
#[derive(Default)]
pub struct Output {
    segment: Vec<u8>,
    pub lines: Vec<String>,
}

impl Output {
    /// Take some more of the output; the last percentage in it, if any.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<u8> {
        let mut percent = None;
        for &b in bytes {
            match b {
                b'\x08' | b'\r' | b'\n' => {
                    let segment = String::from_utf8_lossy(&self.segment).into_owned();
                    self.segment.clear();
                    if let Some(p) = parse_percent(&segment) {
                        percent = Some(p);
                    } else if b != b'\x08' {
                        // a line ends at \n, or at the \r of the \r\n
                        // 7-Zip writes on Windows
                        let line = segment.trim();
                        if !line.is_empty() && self.lines.len() < MAX_LINES {
                            self.lines.push(line.to_string());
                        }
                    }
                }
                _ => self.segment.push(b),
            }
        }
        percent
    }
}

/// How many of 7-Zip's lines are kept: enough for a few errors, not a
/// list of every file of a broken archive.
const MAX_LINES: usize = 200;

/// `42` from 7-Zip's ` 42% 3 - name`.
fn parse_percent(segment: &str) -> Option<u8> {
    let s = segment.trim_start();
    let end = s.find('%')?;
    let digits = &s[..end];
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u8>().ok().filter(|p| *p <= 100)
}

/// What went wrong, in a few words, from 7-Zip's output.
pub fn diagnose(lines: &[String], split: bool) -> Failure {
    let has = |what: &str| {
        lines
            .iter()
            .any(|l| l.to_ascii_lowercase().contains(&what.to_ascii_lowercase()))
    };
    if split && (has("Missing volume") || has("Unexpected end of archive")) {
        return Failure::MissingParts;
    }
    // 7-Zip's own words ("Cannot open encrypted archive", "Data Error in
    // encrypted file"), not just "encrypted", which a file's name can hold
    let why = if has("Wrong password") || has("encrypted archive") || has("in encrypted file") {
        "it is password-protected".to_string()
    } else if has("Unexpected end of archive") || has("Missing volume") {
        "the archive is incomplete".to_string()
    } else if has("Cannot open the file as") || has("Can not open the file as") {
        "7-Zip can't open it as an archive".to_string()
    } else if has("CRC Failed") || has("Data Error") || has("Headers Error") {
        "the archive is damaged".to_string()
    } else if has("No space left") || has("not enough space") {
        "the disk is full".to_string()
    } else if has("Unsupported Method") {
        "7-Zip can't unpack it (unsupported method, or password-protected)".to_string()
    } else {
        // the last thing it said, without its ERROR: label
        lines
            .iter()
            .rev()
            .map(|l| l.trim_start_matches("ERROR:").trim())
            .find(|l| !l.is_empty() && *l != "ERRORS:")
            .map_or_else(|| "7-Zip failed".to_string(), ToString::to_string)
    };
    Failure::Failed(why)
}

/// Move what came out into `staging` to `dir`: a lone file or folder as
/// itself, more than one under a folder named `base`; under a name not
/// taken yet, either way. Where it went.
fn settle(staging: &Path, dir: &Path, base: &str) -> Result<PathBuf, Failure> {
    let entries: Vec<PathBuf> = std::fs::read_dir(staging)
        .map_err(|e| Failure::Failed(format!("could not read {}: {e}", staging.display())))?
        .flatten()
        .map(|e| e.path())
        .collect();
    let (from, name) = match entries.as_slice() {
        [] => return Err(Failure::Failed("the archive is empty".into())),
        [only] => {
            let name = only
                .file_name()
                .map_or_else(|| base.to_string(), |n| n.to_string_lossy().into_owned());
            (only.clone(), name)
        }
        _ => (staging.to_path_buf(), base.to_string()),
    };
    let dest = free_name(dir, &name, from.is_dir());
    std::fs::rename(&from, &dest)
        .map_err(|e| Failure::Failed(format!("could not move it to {}: {e}", dest.display())))?;
    Ok(dest)
}

/// `dir/name`, or `dir/name (1)`, `name (2).ext`, … when that is taken; a
/// `folder`'s name has no extension (`Show.S01 (1)`, not `Show (1).S01`).
/// A name a download is being written to (`name.part`) is taken too: that
/// download would fail to save under it.
pub fn free_name(dir: &Path, name: &str, folder: bool) -> PathBuf {
    let taken = |p: &Path| {
        p.symlink_metadata().is_ok() || crate::dcc::part_path(p).symlink_metadata().is_ok()
    };
    let path = dir.join(name);
    if !taken(&path) {
        return path;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext))
            if !folder && !stem.is_empty() && !ext.contains(' ') && ext.len() <= 5 =>
        {
            (stem, format!(".{ext}"))
        }
        _ => (name, String::new()),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !taken(p))
        .expect("an unbounded range ends at a free name")
}

#[cfg(test)]
mod tests;
