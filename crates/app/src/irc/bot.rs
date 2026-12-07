//! The worker's dealings with the bots: asking for packs, reading their
//! replies, and taking up their DCC offers.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{
    ChanState, Phase, Task, Worker, BOT_RETURN_WAIT, DCC_RETRY_DELAY, QUEUED_TIMEOUT,
    REQUEST_TIMEOUT, RESUME_WAIT, SETTLE,
};
use crate::dcc::{self, Claim, Offer};
use crate::engine::{Event, Status};
use crate::format::format_size;
use crate::proto::strip_mirc_codes;
use crate::rules::{self, BotReply};

impl Worker {
    /// Move each download along: send requests that are due, ask again
    /// after silence, give up waiting for a resume, and notice finished
    /// receivers.
    pub(super) fn advance_tasks(&mut self, now: Instant) {
        // a join still in progress may come with rules to follow first
        let joins_pending = self
            .channels
            .values()
            .any(|c| matches!(c.state, ChanState::Joining(_) | ChanState::Rejoin(_)));
        for i in 0..self.tasks.len() {
            match &self.tasks[i].phase {
                Phase::Ready(at) if *at <= now && !joins_pending && self.registered => {
                    let job = &self.tasks[i].job;
                    let (id, bot, pack) = (job.id, job.bot.clone(), job.pack);
                    self.send(&format!("PRIVMSG {bot} :XDCC SEND #{pack}"));
                    self.sink
                        .log(id, format!("Sent to {bot}: XDCC SEND #{pack}"));
                    self.sink.status(id, Status::Requested);
                    self.tasks[i].phase = Phase::Requested {
                        at: now,
                        queued: false,
                    };
                }
                Phase::Requested { at, queued: false }
                    if now.duration_since(*at) >= REQUEST_TIMEOUT =>
                {
                    let id = self.tasks[i].job.id;
                    self.sink.log(id, "No answer from the bot");
                    self.retry(i, Phase::Ready(now), "the bot did not answer the request");
                }
                Phase::Requested { at, queued: true }
                    if now.duration_since(*at) >= QUEUED_TIMEOUT =>
                {
                    let hours = QUEUED_TIMEOUT.as_secs() / 3600;
                    self.fail(i, &format!("still in the bot's queue after {hours} hours"));
                }
                Phase::Resuming { until, .. } if now >= *until => {
                    if let Phase::Resuming { offer, claim, .. } =
                        std::mem::replace(&mut self.tasks[i].phase, Phase::Finished)
                    {
                        let id = self.tasks[i].job.id;
                        self.sink
                            .log(id, "The bot ignored the resume; downloading from the start");
                        self.receive(i, offer, claim, 0);
                    }
                }
                Phase::Receiving(control) if control.finished.load(Ordering::Acquire) => {
                    let control = control.clone();
                    // a passive transfer the bot never connected for: free
                    // the slot the bot may still hold for it
                    if control.unanswered.swap(false, Ordering::Relaxed) {
                        let (bot, id) = (self.tasks[i].job.bot.clone(), self.tasks[i].job.id);
                        self.cancel_at_bot(&bot, Some(id));
                    }
                    match control.take_retry() {
                        Some(why) => self.ask_again(i, now, &why),
                        None => self.tasks[i].phase = Phase::Finished,
                    }
                }
                // a passive transfer's port is open: tell the bot where,
                // once connected (a message sent now would be lost)
                Phase::Receiving(control) if self.registered => {
                    if let Some(reply) = control.take_reply() {
                        let bot = self.tasks[i].job.bot.clone();
                        self.send(&format!("PRIVMSG {bot} :\u{1}{reply}\u{1}"));
                    }
                }
                _ => {}
            }
        }
    }

    /// A transfer was cut off (or never got through to the bot): ask the
    /// bot again in a while, which resumes it from the partial file, until
    /// that has been tried too often.
    fn ask_again(&mut self, i: usize, now: Instant, why: &str) {
        let id = self.tasks[i].job.id;
        let in_channel = self
            .channels
            .get(&self.tasks[i].job.channel.to_lowercase())
            .is_some_and(|c| matches!(c.state, ChanState::Joined));
        let phase = if in_channel && self.registered {
            Phase::Ready(now + DCC_RETRY_DELAY)
        } else {
            Phase::WaitChannel
        };
        self.tasks[i].attempts += 1;
        if self.tasks[i].attempts >= super::MAX_ATTEMPTS {
            // its receiver has ended: not one `fail` must leave to report
            // itself, which it won't, having left the retry to us
            self.tasks[i].phase = Phase::Finished;
            self.fail(i, why);
            return;
        }
        self.sink.log(
            id,
            format!("Asking the bot again in {}s", DCC_RETRY_DELAY.as_secs()),
        );
        self.sink.status(id, Status::Joining);
        self.tasks[i].phase = phase;
    }

    pub(super) fn dcc(&mut self, sender: &str, host: Option<&str>, args: &str) {
        if let Some(mut offer) = dcc::parse_send(args) {
            offer.host = host.map(str::to_string);
            self.offer(sender, offer);
        } else if dcc::is_accept(args) {
            self.accept(sender, args);
        }
    }

    /// A bot's `DCC SEND`: receive the file, or first ask to resume it.
    fn offer(&mut self, sender: &str, offer: Offer) {
        // the oldest request to this bot, or one waiting to ask again
        // (the bot may send after all)
        let waiting = |t: &Task| {
            matches!(
                t.phase,
                Phase::Ready(_) | Phase::WaitChannel | Phase::NeedsAccount
            )
        };
        let Some(i) = self.task_of(sender, waiting) else {
            self.log_all(&format!("Ignored an offer nobody asked for from {sender}"));
            return;
        };
        let id = self.tasks[i].job.id;
        self.sink.log(
            id,
            format!(
                "{sender} offers {} ({}) from {}:{}",
                offer.filename,
                format_size(offer.size),
                offer.ip,
                offer.port
            ),
        );
        if offer.is_passive() {
            self.sink.log(
                id,
                "A passive (reverse) DCC offer: the bot will connect to this computer",
            );
        }
        let Some((claim, resume)) =
            dcc::destination(&self.tasks[i].job.dir, &offer.filename, offer.size)
        else {
            self.fail(
                i,
                &format!(
                    "no free name left for {} in the download folder",
                    offer.filename
                ),
            );
            return;
        };
        self.sink.send(Event::File {
            id,
            path: claim.path().to_path_buf(),
            size: offer.size,
        });
        match resume {
            Some(position) => {
                self.sink.log(
                    id,
                    format!("Resuming the partial download at {}", format_size(position)),
                );
                // a passive offer's token goes along
                let token = offer
                    .token
                    .as_ref()
                    .map_or_else(String::new, |t| format!(" {t}"));
                self.send(&format!(
                    "PRIVMSG {sender} :\u{1}DCC RESUME {} {} {position}{token}\u{1}",
                    offer.quoted_name(),
                    offer.port
                ));
                self.tasks[i].phase = Phase::Resuming {
                    offer,
                    claim,
                    position,
                    until: Instant::now() + RESUME_WAIT,
                };
            }
            None => self.receive(i, offer, claim, 0),
        }
    }

    /// A bot's `DCC ACCEPT` (its arguments `args`) of our resume: receive
    /// from where it says. Read as the answer to each resume to that bot in
    /// turn, passive or not, since the message alone doesn't tell.
    fn accept(&mut self, sender: &str, args: &str) {
        let mut found = None;
        for (i, t) in self.tasks.iter().enumerate() {
            let Phase::Resuming { offer, .. } = &t.phase else {
                continue;
            };
            if !t.is_bot(sender) {
                continue;
            }
            let token = offer.token.as_deref().filter(|_| offer.is_passive());
            let Some(answer) = dcc::parse_accept(args, token) else {
                continue;
            };
            if answer.port != offer.port {
                continue;
            }
            // passive offers all have port 0: the token tells which one it
            // answers, else the name (a bot that leaves the token out still
            // means it); the first one, should the name not match either
            let sure = !offer.is_passive()
                || answer.token.is_some()
                || answer.filename.eq_ignore_ascii_case(&offer.filename);
            if sure {
                found = Some((i, answer.position));
                break;
            }
            found.get_or_insert((i, answer.position));
        }
        if let Some((i, position)) = found {
            if let Phase::Resuming {
                offer,
                claim,
                position: have,
                ..
            } = std::mem::replace(&mut self.tasks[i].phase, Phase::Finished)
            {
                // past what we have, the gap would be zeros in the file
                if position > have {
                    self.fail(
                        i,
                        &format!(
                            "the bot offered to resume at {position} bytes, but only {have} are here"
                        ),
                    );
                    return;
                }
                self.receive(i, offer, claim, position);
            }
        }
    }

    fn receive(&mut self, i: usize, offer: Offer, claim: Claim, start: u64) {
        let job = &self.tasks[i].job;
        let (id, sink) = (job.id, self.sink.clone());
        let control = if offer.is_passive() {
            let place = self.whereabouts.clone();
            dcc::spawn_passive_receiver(id, offer, claim, start, sink, job.passive, place)
        } else {
            dcc::spawn_receiver(id, offer, claim, start, sink)
        };
        self.tasks[i].phase = Phase::Receiving(control);
    }

    pub(super) fn bot_reply(&mut self, bot: &str, text: &str) {
        let plain = strip_mirc_codes(text);
        let reply = rules::classify_bot_reply(text);
        // the answer to an `XDCC REMOVE` sent for a cancelled download:
        // about none of those left
        if reply == BotReply::Dequeued {
            if let Some(n) = self
                .removals
                .get_mut(&bot.to_lowercase())
                .filter(|n| **n > 0)
            {
                *n -= 1;
                return;
            }
        }
        let Some(i) = self.task_of(bot, Task::hears_bot) else {
            return;
        };
        let id = self.tasks[i].job.id;
        self.sink.log(id, format!("<{bot}> {plain}"));
        // a passive transfer the bot was told where to connect for: only
        // a refusal changes anything (it ends it at once, rather than
        // after a wait for a bot that won't come). Nothing does once the
        // bot has connected, which it may have since `task_of`
        if matches!(self.tasks[i].phase, Phase::Receiving(_)) {
            if self.tasks[i].awaits_bot() && rules::classify_bot_reply(text) == BotReply::Refused {
                self.fail(i, &format!("{bot}: {plain}"));
            }
            return;
        }
        let requested = matches!(self.tasks[i].phase, Phase::Requested { .. });
        if rules::needs_account(text) {
            let channel = self.tasks[i].job.channel.clone();
            self.ask_for_account(&channel, |t| t.job.id == id);
            return;
        }

        if self.follow_rules(text) > 0 {
            // asked again once the channels are joined (see `joined`)
            self.retry(i, Phase::Ready(Instant::now() + SETTLE), &plain);
            return;
        }
        // the bot dropped the request from its queue: ask again
        if requested && reply == BotReply::Dequeued {
            self.sink
                .log(id, "Asking again: the bot took it off its queue");
            self.retry(i, Phase::Ready(Instant::now() + SETTLE), &plain);
            return;
        }
        // queued first: a queue notice may mention a time too, and asking
        // again while queued would only annoy the bot
        if reply == BotReply::Queued {
            self.tasks[i].phase = Phase::Requested {
                at: Instant::now(),
                queued: true,
            };
            self.sink.status(id, Status::Queued(plain));
            return;
        }
        if let (true, Some(secs)) = (requested, rules::wait_seconds(text)) {
            self.sink.log(id, format!("Asking again in {secs}s"));
            let at = Instant::now() + Duration::from_secs(secs + 2);
            self.retry(i, Phase::Ready(at), &plain);
            return;
        }
        if reply == BotReply::Refused {
            self.fail(i, &format!("{bot}: {plain}"));
        }
    }

    /// Someone quit IRC. If it was a bot that has our requests (queued or
    /// not), or an offer awaiting a resume, those are gone with it: ask
    /// again in a while. A bot that is still gone then fails them (the
    /// server says it isn't online).
    pub(super) fn bot_quit(&mut self, nick: &str) {
        self.removals.remove(&nick.to_lowercase());
        let at = Instant::now() + BOT_RETURN_WAIT;
        for i in 0..self.tasks.len() {
            let t = &self.tasks[i];
            if !t.is_bot(nick)
                || !matches!(t.phase, Phase::Requested { .. } | Phase::Resuming { .. })
            {
                continue;
            }
            self.sink.log(
                t.job.id,
                format!(
                    "{nick} left IRC; asking again in {}s",
                    BOT_RETURN_WAIT.as_secs()
                ),
            );
            self.sink.status(t.job.id, Status::Joining);
            self.retry(i, Phase::Ready(at), &format!("{nick} left IRC"));
        }
    }

    /// The task a bot's message most likely concerns: the oldest request
    /// to it, or else the oldest of its tasks that `fallback` accepts.
    fn task_of(&self, bot: &str, fallback: impl Fn(&Task) -> bool) -> Option<usize> {
        self.tasks
            .iter()
            .position(|t| t.is_bot(bot) && matches!(t.phase, Phase::Requested { .. }))
            .or_else(|| self.tasks.iter().position(|t| t.is_bot(bot) && fallback(t)))
    }
}
