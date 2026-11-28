//! The pack search engines: xdcc.eu (an HTML table), skullxdcc.com (the
//! JSON API its own search page calls) and xdcc.ceofraud.io (a JSON API).
//! Each search runs on its own thread and reports back as one
//! [`Event::Search`].

mod ceofraud;
mod files;
mod html;
mod skull;
mod xdcc_eu;

use std::time::Duration;

use crate::engine::{Event, Sink};

pub use files::{group, File};

/// A pack one of the engines found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub name: String,
    /// As the engine wrote it (`1.4G`), for display.
    pub size_text: String,
    /// `size_text` in bytes, for sorting.
    pub size: u64,
    pub gets: u32,
    /// When the pack was last announced, in Unix seconds. xdcc.eu doesn't say.
    pub posted: Option<u64>,
    /// The IRC server's hostname, lowercase (`irc.rizon.net`).
    pub network: String,
    pub channel: String,
    pub bot: String,
    pub pack: u32,
    pub source: Source,
}

/// Which pack a hit is, whichever engine found it: network, bot (in
/// lowercase, since nicks are case-insensitive) and pack number.
pub type PackKey = (String, String, u32);

impl Hit {
    pub fn key(&self) -> PackKey {
        // the network is lowercase already
        (
            self.network.clone(),
            self.bot.to_ascii_lowercase(),
            self.pack,
        )
    }

    /// Whether it is the same pack as `other`: what comparing their
    /// [`Hit::key`]s says, without building them. The UI asks this for every
    /// row on screen against every download, every frame.
    pub fn same_pack(&self, other: &Hit) -> bool {
        self.pack == other.pack
            && self.network == other.network
            && self.bot.eq_ignore_ascii_case(&other.bot)
    }

    /// Whether its network, channel and bot can go into IRC commands as
    /// they are. The engines' listings are third-party text: a channel with
    /// a space or a comma would join other channels, a line break in any of
    /// them would send a command of its own.
    pub fn is_usable(&self) -> bool {
        let plain = |s: &str| {
            !s.is_empty()
                && !s
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || c == ',')
        };
        let host = !self.network.is_empty()
            && self
                .network
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
        let channel = self.channel.len() > 1
            && self.channel.starts_with(['#', '&', '+', '!'])
            && plain(&self.channel);
        let bot = plain(&self.bot) && !self.bot.contains([':', '!', '@']);
        host && channel && bot && self.pack > 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    XdccEu,
    Skull,
    Ceofraud,
}

impl Source {
    pub const ALL: [Source; 3] = [Source::XdccEu, Source::Skull, Source::Ceofraud];

    pub fn label(self) -> &'static str {
        match self {
            Source::XdccEu => "xdcc.eu",
            Source::Skull => "skullxdcc",
            Source::Ceofraud => "xdcc.ceofraud.io",
        }
    }
}

/// Not a browser user agent: skullxdcc.com puts browsers through a
/// proof-of-work page (Anubis) but lets plain clients reach its API.
const USER_AGENT: &str = concat!("DomLoader/", env!("CARGO_PKG_VERSION"));

/// Query every engine, each on its own thread. `generation` comes back with
/// the results so the UI can drop those of a search it has since replaced.
pub fn spawn(query: &str, generation: u64, sink: &Sink) {
    for source in Source::ALL {
        spawn_one(source, query, generation, sink);
    }
}

/// Query one engine on a thread of its own, as [`spawn`] does each.
pub fn spawn_one(source: Source, query: &str, generation: u64, sink: &Sink) {
    let query = query.to_string();
    let sink = sink.clone();
    std::thread::spawn(move || {
        let result = match source {
            Source::XdccEu => xdcc_eu::search(&query),
            Source::Skull => skull::search(&query),
            Source::Ceofraud => ceofraud::search(&query),
        }
        .map(|hits| hits.into_iter().filter(Hit::is_usable).collect());
        sink.send(Event::Search {
            generation,
            source,
            result,
        });
    });
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .user_agent(USER_AGENT)
        .build()
        .into()
}

fn get(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    agent
        .get(url)
        .call()
        .map_err(|e| e.to_string())?
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())
}

/// Add `new` hits to `all`, skipping packs already listed (the engines
/// index many of the same bots), but taking what the listed one lacks:
/// its age (xdcc.eu has none) and a higher download count.
pub fn merge(all: &mut Vec<Hit>, new: Vec<Hit>) {
    let mut seen: std::collections::HashMap<PackKey, usize> =
        all.iter().enumerate().map(|(i, h)| (h.key(), i)).collect();
    for hit in new {
        match seen.get(&hit.key()) {
            Some(&i) => {
                let listed = &mut all[i];
                listed.posted = listed.posted.or(hit.posted);
                listed.gets = listed.gets.max(hit.gets);
            }
            None => {
                seen.insert(hit.key(), all.len());
                all.push(hit);
            }
        }
    }
}

/// `1.4G` / `700M` / `3478.09GB` / `900K` / `512` → bytes.
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let number: f64 = s[..split].parse().ok()?;
    let unit = s[split..].trim().to_ascii_uppercase();
    let factor: f64 = match unit.trim_end_matches('B').trim_end_matches('I') {
        "" => 1.0,
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => 1024.0 * 1024.0 * 1024.0,
        "T" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number * factor) as u64)
}

/// `2026-10-30 18:57:30` or `2026-10-30T18:57:30Z` (UTC) → Unix seconds.
pub fn parse_utc_datetime(s: &str) -> Option<u64> {
    let (date, time) = s.trim().trim_end_matches('Z').split_once([' ', 'T'])?;
    let mut d = date.split('-').map(|p| p.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let mut t = time.split(':').map(|p| p.parse::<i64>());
    let (hh, mm, ss) = (t.next()?.ok()?, t.next()?.ok()?, t.next()?.ok()?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    // days from civil, Howard Hinnant's algorithm
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_parse_across_units() {
        assert_eq!(parse_size("512"), Some(512));
        assert_eq!(parse_size("900K"), Some(900 * 1024));
        assert_eq!(parse_size("10M"), Some(10 * 1024 * 1024));
        assert_eq!(parse_size("1.5G"), Some(1024 * 1024 * 1536));
        assert_eq!(parse_size("2GB"), Some(2 * 1024 * 1024 * 1024));
        assert_eq!(parse_size("1.0 GiB"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_size("huge"), None);
    }

    #[test]
    fn hits_that_would_break_an_irc_command_are_unusable() {
        let ok = xdcc_eu::parse(xdcc_eu::tests::EU_ROW).remove(0);
        assert!(ok.is_usable());
        let with = |f: fn(&mut Hit)| {
            let mut h = ok.clone();
            f(&mut h);
            h.is_usable()
        };
        assert!(!with(|h| h.channel = "#a\r\nQUIT".into()));
        assert!(!with(|h| h.channel = "#a,#b".into()));
        assert!(!with(|h| h.channel = "nochan".into()));
        assert!(!with(|h| h.bot = "bot :x".into()));
        assert!(!with(|h| h.network = "irc.x.net\n".into()));
        assert!(!with(|h| h.pack = 0));
    }

    #[test]
    fn merge_drops_packs_both_engines_found() {
        let mut all = xdcc_eu::parse(xdcc_eu::tests::EU_ROW);
        let mut dup = all[0].clone();
        dup.bot = dup.bot.to_uppercase();
        dup.source = Source::Skull;
        dup.posted = Some(1_700_000_000);
        dup.gets = all[0].gets + 5;
        let mut other = dup.clone();
        other.pack = 1;
        merge(&mut all, vec![dup.clone(), other]);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].source, Source::XdccEu);
        // but it took the age and the count xdcc.eu lacked
        assert_eq!((all[0].posted, all[0].gets), (dup.posted, dup.gets));
    }

    #[test]
    #[ignore = "queries the live search engines"]
    fn live_search_finds_packs_on_every_engine() {
        for (source, hits) in [
            (Source::XdccEu, xdcc_eu::search("ubuntu")),
            (Source::Skull, skull::search("ubuntu")),
            (Source::Ceofraud, ceofraud::search("ubuntu")),
        ] {
            let hits = hits.unwrap_or_else(|e| panic!("{}: {e}", source.label()));
            assert!(!hits.is_empty(), "{} found nothing", source.label());
            let h = &hits[0];
            println!("{}: {} hits, e.g. {h:?}", source.label(), hits.len());
            assert!(h.pack > 0 && h.size > 0 && h.channel.starts_with('#'));
        }
    }
}
