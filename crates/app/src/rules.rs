//! Reading what a channel or bot asks of us in plain words: other channels
//! we must also be in (or get kicked/banned), how long to wait before
//! asking, whether a request was queued or refused.

use crate::proto::strip_mirc_codes;

/// Channels `text` says we must (also) join, e.g. a topic of "To download
/// you must also be in #mg-chat", or a kick reason of "Join #lobby first".
/// Nothing unless the text reads like a requirement: a channel merely
/// mentioned ("#help for questions") is not joined.
pub fn required_channels(text: &str) -> Vec<String> {
    let plain = strip_mirc_codes(text);
    let lower = plain.to_lowercase();
    const PHRASES: [&str; 12] = [
        "join",
        "must be in",
        "must be on",
        "need to be in",
        "need to be on",
        "have to be in",
        "have to be on",
        "must also be",
        "required",
        "requires",
        "idle in",
        "be present in",
    ];
    if !PHRASES.iter().any(|p| lower.contains(p)) {
        return Vec::new();
    }
    let mut found: Vec<String> = Vec::new();
    for word in plain.split(|c: char| c.is_whitespace() || ",;()[]{}<>\"'".contains(c)) {
        let Some(name) = word.strip_prefix('#') else {
            continue;
        };
        let name = name.trim_end_matches(['.', ':', '!', '?']);
        // `#42` is a pack number, not a channel
        if name.is_empty() || name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let channel = format!("#{name}");
        if !found.iter().any(|c| c.eq_ignore_ascii_case(&channel)) {
            found.push(channel);
        }
    }
    found.truncate(3);
    found
}

/// "Wait 30 seconds", "try again in 2 minutes": how long, in seconds.
pub fn wait_seconds(text: &str) -> Option<u64> {
    let lower = strip_mirc_codes(text).to_lowercase();
    if !["wait", "try again", "retry", "idle", "after"]
        .iter()
        .any(|w| lower.contains(w))
    {
        return None;
    }
    seconds_in(&lower)
}

/// The longest wait read from a message: a bot or NickServ asking for
/// more is waited for this long, and an absurd number can't overflow the
/// clock arithmetic that schedules the retry.
const MAX_WAIT: u64 = 6 * 60 * 60;

/// The first "N seconds" / "N minutes" in lowercase `text`, in seconds, at
/// most [`MAX_WAIT`].
fn seconds_in(lower: &str) -> Option<u64> {
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words.windows(2).find_map(|pair| {
        let n: u64 = pair[0].parse().ok()?;
        let unit = pair[1];
        if unit.starts_with("sec") || unit == "s" {
            Some(n.min(MAX_WAIT))
        } else if unit.starts_with("min") || unit == "m" {
            Some(n.saturating_mul(60).min(MAX_WAIT))
        } else {
            None
        }
    })
}

/// What a bot's notice says about our request.
#[derive(Debug, PartialEq, Eq)]
pub enum BotReply {
    Queued,
    /// The request was taken off the bot's queue.
    Dequeued,
    /// The pack can't be had; no point asking again.
    Refused,
    Other,
}

pub fn classify_bot_reply(text: &str) -> BotReply {
    let lower = strip_mirc_codes(text).to_lowercase();
    let refused = [
        "invalid pack",
        "pack number not found",
        "no such pack",
        "does not exist",
        "denied",
        "not allowed",
        "you are banned",
        "too many",
        "maximum",
        "closed",
    ];
    // iroffer's queue notice tells how to "Remove yourself": "removed"
    // only appears once it has been done
    let queue = lower.contains("queue");
    // a notice that adds us to a queue may still say the slots are full
    // ("All Slots Full, Added you to the main queue …"); one that only
    // says the queue is full doesn't add us
    let added = [
        "added you to",
        "in position",
        "you are queued",
        "queued for",
    ]
    .iter()
    .any(|w| lower.contains(w));
    if queue && lower.contains("removed") {
        BotReply::Dequeued
    } else if queue && (added || !lower.contains("full")) {
        BotReply::Queued
    } else if refused.iter().any(|r| lower.contains(r)) {
        BotReply::Refused
    } else {
        BotReply::Other
    }
}

/// Whether `text` (a kick reason, a bot's reply) says only registered or
/// identified nicks are let in.
pub fn needs_account(text: &str) -> bool {
    let lower = strip_mirc_codes(text).to_lowercase();
    let account = ["registered", "identified", "identify", "nickserv"]
        .iter()
        .any(|w| lower.contains(w));
    let demand = ["must", "need", "only", "require", "have to", "please"]
        .iter()
        .any(|w| lower.contains(w));
    account && demand
}

/// What a NickServ notice says about a registration or identification.
#[derive(Debug, PartialEq, Eq)]
pub enum NickServReply {
    Identified,
    Registered,
    /// A code was sent by email, to be confirmed before the nick counts.
    NeedsCode,
    /// Asks to wait this many seconds first (a nick must be used for a
    /// while before it can be registered, on some networks).
    Wait(u64),
    Failed,
    Other,
}

pub fn classify_nickserv(text: &str) -> NickServReply {
    let lower = strip_mirc_codes(text).to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&[
        "now identified",
        "already identified",
        "password accepted",
        "now logged in",
        "now recognized",
        "you are now recognised",
    ]) {
        return NickServReply::Identified;
    }
    // the other half of CONFIRM / VERIFY REGISTER, sent to both kinds of NickServ
    if has(&["unknown command", "invalid command"]) {
        return NickServReply::Other;
    }
    if has(&["wait", "must have been using", "too soon", "try again"]) {
        if let Some(secs) = seconds_in(&lower) {
            return NickServReply::Wait(secs);
        }
    }
    if has(&[
        "invalid password",
        "password incorrect",
        "incorrect password",
        "already registered",
        "invalid email",
        "not a valid",
        "isn't registered",
        "is not registered",
        "not registered",
        "access denied",
        "denied",
        "too many",
        "insecure",
        "too weak",
        "not confirmed",
        "syntax:",
    ]) {
        return NickServReply::Failed;
    }
    // a confirmed registration counts as registered: identify next
    if has(&[
        "has been confirmed",
        "has been activated",
        "has been verified",
        "successfully verified",
        "now confirmed",
        "now activated",
    ]) {
        return NickServReply::Registered;
    }
    if has(&["activat", "confirm", "verif", "code"]) {
        return NickServReply::NeedsCode;
    }
    // "Nickname x registered." (Anope), "x is now registered to …" (Atheme),
    // but not "This nickname is registered. Please choose…"
    let trimmed = lower.trim_end();
    if lower.contains("is now registered")
        || lower.contains("registered under")
        || (trimmed.ends_with(" registered.") && !lower.contains(" is registered"))
    {
        return NickServReply::Registered;
    }
    NickServReply::Other
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_required_channels() {
        assert_eq!(
            required_channels("Welcome! To download you must also be in #MG-Chat."),
            ["#MG-Chat"]
        );
        assert_eq!(
            required_channels("\u{2}\u{3}04Join #lobby and #news\u{f} or get banned"),
            ["#lobby", "#news"]
        );
        assert_eq!(
            required_channels("** You must be on #elite-chat to request packs, see #42"),
            ["#elite-chat"]
        );
    }

    #[test]
    fn a_mentioned_channel_is_not_a_requirement() {
        assert!(required_channels("Questions? Ask in #help").is_empty());
        assert!(required_channels("Please join us!").is_empty());
    }

    #[test]
    fn reads_wait_times() {
        assert_eq!(
            wait_seconds("Please wait 30 seconds before requesting"),
            Some(30)
        );
        assert_eq!(wait_seconds("You must idle 2 min in channel"), Some(120));
        assert_eq!(wait_seconds("Pack 30 sent"), None);
        // a hostile number can't overflow the retry's time
        assert_eq!(
            wait_seconds("wait 18446744073709551610 minutes"),
            Some(MAX_WAIT)
        );
        assert_eq!(
            classify_nickserv("Please wait 18446744073709551615 seconds"),
            NickServReply::Wait(MAX_WAIT)
        );
    }

    #[test]
    fn recognises_registered_nick_requirements() {
        assert!(needs_account("You must be identified to request packs"));
        assert!(needs_account(
            "Only registered nicks may download, see /msg NickServ HELP"
        ));
        assert!(!needs_account("Sending you pack #5"));
        assert!(!needs_account("Welcome, registered users get more slots"));
    }

    #[test]
    fn classifies_nickserv_replies() {
        use NickServReply::*;
        // Anope (Rizon)
        assert_eq!(
            classify_nickserv("Nickname nova123 registered."),
            Registered
        );
        assert_eq!(
            classify_nickserv(
                "An email containing nickname activation instructions has been sent to a@b.c."
            ),
            NeedsCode
        );
        assert_eq!(
            classify_nickserv("Password accepted - you are now recognized."),
            Identified
        );
        assert_eq!(
            classify_nickserv(
                "You must have been using this nick for at least 30 seconds to register."
            ),
            Wait(30)
        );
        assert_eq!(classify_nickserv("Password incorrect."), Failed);
        assert_eq!(
            classify_nickserv("Your account has been confirmed."),
            Registered
        );
        assert_eq!(
            classify_nickserv("Nickname nova123 is already registered!"),
            Failed
        );
        // Atheme
        assert_eq!(
            classify_nickserv("nova123 is now registered to a@b.c, with the password secret."),
            Registered
        );
        assert_eq!(
            classify_nickserv("You are now identified for nova123."),
            Identified
        );
        assert_eq!(classify_nickserv("You are already identified."), Identified);
        assert_eq!(
            classify_nickserv("Unknown command VERIFY. \"/msg NickServ HELP\" for help."),
            Other
        );
        assert_eq!(classify_nickserv("This nickname is registered. Please choose a different nickname, or identify via /msg NickServ IDENTIFY <password>."), Other);
    }

    #[test]
    fn a_queue_notice_with_a_time_is_still_a_queue() {
        // the worker checks for a queue before a wait for exactly this case
        let text = "Added you to the main queue for pack 5, sent after 2 minutes";
        assert_eq!(classify_bot_reply(text), BotReply::Queued);
        assert_eq!(wait_seconds(text), Some(120));
    }

    #[test]
    fn classifies_bot_replies() {
        assert_eq!(
            classify_bot_reply("Added you to the main queue for pack 5 in position 3."),
            BotReply::Queued
        );
        assert_eq!(
            classify_bot_reply("Invalid Pack Number, Try Again"),
            BotReply::Refused
        );
        assert_eq!(
            classify_bot_reply("Main queue of size 20 is full"),
            BotReply::Other
        );
        assert_eq!(classify_bot_reply("Sending you pack #5"), BotReply::Other);
    }

    #[test]
    fn classifies_iroffer_queue_notices() {
        assert_eq!(
            classify_bot_reply(
                "** All Slots Full, Added you to the main queue for pack 5 (\"x.rar\") in position 2. \
                 To Remove yourself at a later time type \"/MSG Bot XDCC REMOVE 5\"."
            ),
            BotReply::Queued
        );
        assert_eq!(
            classify_bot_reply("Removed you from the queue for \"x.rar\", you waited 3 minutes."),
            BotReply::Dequeued
        );
        assert_eq!(
            classify_bot_reply("** All Slots Full, Main queue of size 20 is Full, Try Again Later"),
            BotReply::Other
        );
    }
}
