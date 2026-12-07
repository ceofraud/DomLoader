//! The worker's dealings with NickServ: identifying with the saved
//! account after connecting, and registering or identifying when the user
//! asks to because a channel only admits registered nicks.

use std::time::{Duration, Instant};

use super::{Account, ChanState, Phase, Task, Worker};
use crate::engine::{AccountUpdate, Event, Status};
use crate::net::Stream;
use crate::proto::strip_mirc_codes;
use crate::rules::{self, NickServReply};

/// A registration or identification the user asked for, not yet done.
pub(super) struct Pending {
    pub(super) account: Account,
    pub(super) email: String,
    pub(super) new: bool,
    pub(super) nick_sent: bool,
    pub(super) sent: bool,
    /// When to send it (again): NickServ may ask to wait first.
    pub(super) at: Instant,
    pub(super) retries: u8,
}

impl Worker {
    pub(super) fn account_update(&self, update: AccountUpdate) {
        self.sink.send(Event::Account {
            network: self.network.clone(),
            update,
        });
    }

    /// Stop the downloads `which` selects until the user registers or
    /// identifies, and ask them to (once per channel). Nothing to ask when
    /// no download waits: a required channel refusing us once the request
    /// is out, or the download is done, holds nothing up.
    pub(super) fn ask_for_account(&mut self, channel: &str, which: impl Fn(&Task) -> bool) {
        // a download `which` selects that waits for the nick, whether it
        // stops here or already waits for one (for this channel or another:
        // the same registered nick admits it to both)
        let mut waiting = false;
        for t in &mut self.tasks {
            if !which(t) {
                continue;
            }
            if matches!(t.phase, Phase::NeedsAccount) {
                waiting = true;
            } else if t.needs_irc() {
                waiting = true;
                t.phase = Phase::NeedsAccount;
                self.sink.log(
                    t.job.id,
                    format!("{channel} only admits registered nicks; waiting for one"),
                );
                self.sink
                    .status(t.job.id, Status::NeedsAccount(channel.to_string()));
            }
        }
        if waiting && self.account_asked.insert(channel.to_lowercase()) {
            self.account_update(AccountUpdate::Needed {
                channel: channel.to_string(),
            });
        }
    }

    pub(super) fn nickserv(&mut self, text: &str) {
        let plain = strip_mirc_codes(text);
        self.log_all(&format!("<NickServ> {plain}"));
        let involved = self.pending.is_some()
            || self.identify_wait.is_some()
            || self
                .tasks
                .iter()
                .any(|t| matches!(t.phase, Phase::NeedsAccount));
        if involved {
            self.account_update(AccountUpdate::Message(plain.clone()));
        }
        match rules::classify_nickserv(text) {
            NickServReply::Identified => self.identified(),
            NickServReply::Registered => {
                if self.pending.as_ref().is_some_and(|p| p.new) {
                    self.account_update(AccountUpdate::Registered);
                    // unless NickServ wants an emailed code confirmed first
                    self.identify_at = Some(Instant::now() + Duration::from_secs(3));
                }
            }
            NickServReply::NeedsCode => {
                if self.pending.is_some() {
                    self.identify_at = None;
                    self.account_update(AccountUpdate::NeedsCode);
                }
            }
            NickServReply::Wait(secs) => {
                if let Some(p) = self.pending.as_mut().filter(|p| p.sent && p.retries < 3) {
                    p.sent = false;
                    p.retries += 1;
                    p.at = Instant::now() + Duration::from_secs(secs + 1);
                    self.account_update(AccountUpdate::Message(format!("Trying again in {secs}s")));
                }
            }
            NickServReply::Failed => {
                if self.pending.take().is_some() || self.identify_wait.take().is_some() {
                    self.identify_at = None;
                    self.account_update(AccountUpdate::Failed(plain));
                }
            }
            NickServReply::Other => {}
        }
    }

    pub(super) fn identified(&mut self) {
        self.identify_wait = None;
        self.identify_at = None;
        if let Some(p) = self.pending.take() {
            self.account = Some(p.account);
        }
        if let Some(account) = &self.account {
            self.base_nick.clone_from(&account.nick);
            self.account_update(AccountUpdate::Identified(account.clone()));
        }
        self.log_all(&format!("Identified to NickServ as {}", self.nick));
        self.account_asked.clear();
        let now = Instant::now();
        for chan in self.channels.values_mut() {
            if matches!(chan.state, ChanState::Failed) {
                chan.state = ChanState::Rejoin(now);
            }
        }
        for t in &mut self.tasks {
            if matches!(t.phase, Phase::NeedsAccount) {
                t.phase = Phase::WaitChannel;
                self.sink.status(t.job.id, Status::Joining);
            }
        }
    }

    /// Send IDENTIFY for the pending account, or else the saved one.
    /// Whether it was sent: a saved password isn't sent over a connection
    /// that isn't encrypted, or whose certificate isn't the one seen
    /// before (see `Stream::password_risk`). The user is asked for it when
    /// a channel needs it, and choosing to give it then is up to them.
    pub(super) fn identify(&mut self) -> bool {
        let Some(account) = self
            .pending
            .as_ref()
            .map(|p| &p.account)
            .or(self.account.as_ref())
            .cloned()
        else {
            return false;
        };
        let risk = self
            .stream
            .as_ref()
            .map_or(Some("is down"), Stream::password_risk);
        if let (None, Some(risk)) = (&self.pending, risk) {
            let why = format!(
                "Not sending the saved NickServ password: the connection to {} {risk}",
                self.network
            );
            self.log_all(&why);
            self.account_update(AccountUpdate::Message(why));
            return false;
        }
        // on another nick (the account's was taken), name the account:
        // Anope 2 and Atheme both take `IDENTIFY <account> <password>`
        let line = if self.is_me(&account.nick) {
            format!("IDENTIFY {}", account.password)
        } else {
            format!("IDENTIFY {} {}", account.nick, account.password)
        };
        self.send(&format!("PRIVMSG NickServ :{line}"));
        true
    }

    /// Send the pending registration (or identification) once we have its
    /// nick and NickServ's wait is over.
    pub(super) fn send_pending(&mut self, now: Instant) {
        let registered = self.registered;
        let nick = self.nick.clone();
        let Some(p) = self.pending.as_mut() else {
            return;
        };
        if p.sent || now < p.at || !registered {
            return;
        }
        // registering is done as the nick itself; identifying names the
        // account and works from any nick (see `identify`), so a nick still
        // held by an earlier connection doesn't get in the way
        if p.new && !p.account.nick.eq_ignore_ascii_case(&nick) {
            if !p.nick_sent {
                p.nick_sent = true;
                let wanted = p.account.nick.clone();
                self.send(&format!("NICK {wanted}"));
            }
            return;
        }
        p.sent = true;
        let verb = if p.new {
            let line = format!("REGISTER {} {}", p.account.password, p.email.trim());
            self.send(&format!("PRIVMSG NickServ :{}", line.trim_end()));
            "REGISTER"
        } else {
            let _ = self.identify();
            "IDENTIFY"
        };
        // never the password itself: this ends up on screen
        self.account_update(AccountUpdate::Message(format!(
            "Sent {verb} to NickServ as {nick}"
        )));
    }
}
