//! The worker's channels: joining the ones downloads need and the ones
//! their rules require, and what to do when a join fails or we get kicked.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::{Phase, Worker, JOIN_TIMEOUT, MAX_EXTRA_CHANNELS, REJOIN_DELAY, SETTLE};
use crate::proto::strip_mirc_codes;
use crate::rules;

pub(super) enum ChanState {
    Joining(Instant),
    Joined,
    /// Kicked; join again at this time.
    Rejoin(Instant),
    Failed,
}

pub(super) struct Chan {
    pub(super) name: String,
    pub(super) state: ChanState,
    /// Nicks with a status prefix (`@`, `%`, …): their channel messages
    /// are read for rules, everyone else's chatter isn't.
    pub(super) ops: HashSet<String>,
}

impl Worker {
    /// Join the channels downloads wait for, rejoin after a kick, and
    /// give up on joins nobody answered.
    pub(super) fn manage_joins(&mut self, now: Instant) {
        let wanted: Vec<String> = self
            .tasks
            .iter()
            .filter(|t| matches!(t.phase, Phase::WaitChannel))
            .map(|t| t.job.channel.clone())
            .collect();
        for channel in wanted {
            match self.channels.get(&channel.to_lowercase()).map(|c| &c.state) {
                None => self.join(&channel),
                // another download got us in already
                Some(ChanState::Joined) => {
                    for t in &mut self.tasks {
                        if t.in_channel(&channel) && matches!(t.phase, Phase::WaitChannel) {
                            t.phase = Phase::Ready(now + Duration::from_secs(1));
                        }
                    }
                }
                // it refused an earlier download; ask again, and the
                // answer decides this one
                Some(ChanState::Failed) => self.join(&channel),
                Some(ChanState::Joining(_) | ChanState::Rejoin(_)) => {}
            }
        }
        // a receiving download's channel, lost with the connection: some
        // bots abort transfers to nicks no longer in their channel
        let lost: Vec<String> = self
            .tasks
            .iter()
            .filter(|t| matches!(t.phase, Phase::Receiving(_)))
            .map(|t| t.job.channel.clone())
            .filter(|c| !self.channels.contains_key(&c.to_lowercase()))
            .collect();
        for channel in lost {
            // two downloads from one channel: joined for the first already
            if !self.channels.contains_key(&channel.to_lowercase()) {
                self.join(&channel);
            }
        }
        let mut rejoin = Vec::new();
        let mut timed_out = Vec::new();
        for chan in self.channels.values() {
            match chan.state {
                ChanState::Rejoin(at) if now >= at => rejoin.push(chan.name.clone()),
                ChanState::Joining(at) if now.duration_since(at) >= JOIN_TIMEOUT => {
                    timed_out.push(chan.name.clone());
                }
                _ => {}
            }
        }
        for channel in rejoin {
            self.join(&channel);
        }
        for channel in timed_out {
            self.join_failed("", &channel, "no answer from the server");
        }
    }

    /// Join the channels `text` says are required. Returns how many joins
    /// that started.
    pub(super) fn follow_rules(&mut self, text: &str) -> usize {
        let mut started = 0;
        for channel in rules::required_channels(text) {
            let key = channel.to_lowercase();
            if self.channels.contains_key(&key) {
                continue;
            }
            if self.extra_channels >= MAX_EXTRA_CHANNELS {
                self.log_all(&format!(
                    "Not joining {channel}: joined enough extra channels"
                ));
                break;
            }
            self.extra_channels += 1;
            self.log_all(&format!(
                "Also joining {channel}, which the channel requires"
            ));
            self.join(&channel);
            started += 1;
        }
        started
    }

    pub(super) fn join(&mut self, channel: &str) {
        self.send(&format!("JOIN {channel}"));
        self.channels.insert(
            channel.to_lowercase(),
            Chan {
                name: channel.to_string(),
                state: ChanState::Joining(Instant::now()),
                ops: HashSet::new(),
            },
        );
    }

    pub(super) fn joined(&mut self, channel: &str) {
        let key = channel.to_lowercase();
        let chan = self.channels.entry(key).or_insert_with(|| Chan {
            name: channel.to_string(),
            state: ChanState::Joined,
            ops: HashSet::new(),
        });
        chan.state = ChanState::Joined;
        self.log_all(&format!("Joined {channel}"));
        let now = Instant::now();
        for t in &mut self.tasks {
            let here = t.in_channel(channel);
            match &mut t.phase {
                Phase::WaitChannel if here => t.phase = Phase::Ready(now + SETTLE),
                // a newly joined channel may have rules of its own to read
                Phase::Ready(at) => *at = (*at).max(now + Duration::from_secs(3)),
                _ => {}
            }
        }
    }

    pub(super) fn kicked(&mut self, channel: &str, by: &str, reason: &str) {
        self.log_all(&format!(
            "Kicked from {channel} by {by}: {}",
            strip_mirc_codes(reason)
        ));
        if let Some(chan) = self.channels.get_mut(&channel.to_lowercase()) {
            chan.state = ChanState::Rejoin(Instant::now() + REJOIN_DELAY);
        }
        if rules::needs_account(reason) {
            // rejoined once identified (see `identified`), not before
            if let Some(chan) = self.channels.get_mut(&channel.to_lowercase()) {
                chan.state = ChanState::Failed;
            }
            self.ask_for_account(channel, |t| t.in_channel(channel));
            return;
        }
        self.follow_rules(reason);
        let why = format!("kicked from {channel}: {}", strip_mirc_codes(reason));
        for i in 0..self.tasks.len() {
            if self.tasks[i].in_channel(channel) && self.tasks[i].needs_irc() {
                self.retry(i, Phase::WaitChannel, &why);
            }
        }
    }

    pub(super) fn join_failed(&mut self, code: &str, channel: &str, text: &str) {
        let Some(chan) = self.channels.get_mut(&channel.to_lowercase()) else {
            return;
        };
        chan.state = ChanState::Failed;
        let why = match code {
            "471" => format!("{channel} is full"),
            "473" => format!("{channel} is invite-only"),
            "474" => format!("banned from {channel}"),
            "475" => format!("{channel} needs a key"),
            "477" | "520" => format!("{channel} only admits registered nicks"),
            _ => format!("could not join {channel}: {text}"),
        };
        self.log_all(&format!("Could not join {channel}: {text}"));
        if matches!(code, "477" | "520") {
            // a channel some download needs, or one they all need (a
            // required extra channel)
            let own = self.tasks.iter().any(|t| t.in_channel(channel));
            self.ask_for_account(channel, |t| {
                t.in_channel(channel)
                    || (!own && matches!(t.phase, Phase::WaitChannel | Phase::Ready(_)))
            });
            return;
        }
        self.fail_tasks(|t| t.in_channel(channel) && t.needs_irc(), &why);
    }
}
