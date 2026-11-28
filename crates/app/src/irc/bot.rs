//! The worker's dealings with the bots: asking for packs, reading their
//! replies, and taking up their DCC offers.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{
    ChanState, Phase, Task, Worker, DCC_RETRY_DELAY, REQUEST_TIMEOUT, RESUME_WAIT, SETTLE,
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
                Phase::Receiving(control) if control.finished.load(Ordering::Relaxed) => {
                    match control.take_retry() {
                        Some(why) => self.ask_again(i, now, &why),
                        None => self.tasks[i].phase = Phase::Finished,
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
        } else if let Some((port, position)) = dcc::parse_accept(args) {
            self.accept(sender, port, position);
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
        if offer.port == 0 {
            self.fail(
                i,
                "the bot offered a passive (reverse) DCC transfer, which needs an open port here",
            );
            return;
        }
        let (claim, resume) = dcc::destination(&self.tasks[i].job.dir, &offer.filename, offer.size);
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
                let name = if offer.filename.contains(' ') {
                    format!("\"{}\"", offer.filename)
                } else {
                    offer.filename.clone()
                };
                self.send(&format!(
                    "PRIVMSG {sender} :\u{1}DCC RESUME {name} {} {position}\u{1}",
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

    /// A bot's `DCC ACCEPT` of our resume: receive from where it says.
    fn accept(&mut self, sender: &str, port: u16, position: u64) {
        let found = self.tasks.iter().position(|t| {
            t.is_bot(sender)
                && matches!(&t.phase, Phase::Resuming { offer, .. } if offer.port == port)
        });
        if let Some(i) = found {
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
        let id = self.tasks[i].job.id;
        let control = dcc::spawn_receiver(id, offer, claim, start, self.sink.clone());
        self.tasks[i].phase = Phase::Receiving(control);
    }

    pub(super) fn bot_reply(&mut self, bot: &str, text: &str) {
        let plain = strip_mirc_codes(text);
        let Some(i) = self.task_of(bot, Task::needs_irc) else {
            return;
        };
        let id = self.tasks[i].job.id;
        self.sink.log(id, format!("<{bot}> {plain}"));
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
        // queued first: a queue notice may mention a time too, and asking
        // again while queued would only annoy the bot
        let reply = rules::classify_bot_reply(text);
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

    /// The task a bot's message most likely concerns: the oldest request
    /// to it, or else the oldest of its tasks that `fallback` accepts.
    fn task_of(&self, bot: &str, fallback: impl Fn(&Task) -> bool) -> Option<usize> {
        self.tasks
            .iter()
            .position(|t| t.is_bot(bot) && matches!(t.phase, Phase::Requested { .. }))
            .or_else(|| self.tasks.iter().position(|t| t.is_bot(bot) && fallback(t)))
    }
}
