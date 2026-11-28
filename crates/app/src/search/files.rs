//! Hits grouped by file: the engines list a pack once per bot that has it,
//! but the user wants the file, and whichever bot sends it will do.

use super::{Hit, PackKey};

/// One file, as offered by one or more packs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// The first hit's pack, which names the file for as long as the
    /// results last: hits only ever join a file after it.
    pub id: PackKey,
    /// The packs that offer it, in the order the engines answered.
    pub sources: Vec<Hit>,
    /// Its name and its sources' bots and networks, in lowercase: what
    /// [`File::matches`] looks in, built once rather than every frame.
    text: String,
}

impl File {
    fn new(hit: Hit) -> Self {
        Self {
            id: hit.key(),
            sources: vec![hit],
            text: String::new(),
        }
    }

    /// Whether every one of `terms` (in lowercase) is in its name or a
    /// source's bot or network.
    pub fn matches(&self, terms: &[String]) -> bool {
        terms.iter().all(|t| self.text.contains(t.as_str()))
    }

    fn index_text(&mut self) {
        let mut text = self.name().to_lowercase();
        for h in &self.sources {
            text.push(' ');
            text.push_str(&h.bot.to_lowercase());
            text.push(' ');
            text.push_str(&h.network);
        }
        self.text = text;
    }

    /// The hit that stands for the file in the list: its name and size.
    pub fn first(&self) -> &Hit {
        &self.sources[0]
    }

    pub fn name(&self) -> &str {
        &self.first().name
    }

    /// The largest size any source reports: the others may round down.
    pub fn size(&self) -> u64 {
        self.sources.iter().map(|h| h.size).max().unwrap_or(0)
    }

    /// The first size a source of it reported, 0 if none did: what a new
    /// hit is measured against. Not the largest, which would let each hit
    /// stretch the tolerance for the next.
    fn known_size(&self) -> u64 {
        self.sources
            .iter()
            .map(|h| h.size)
            .find(|&s| s > 0)
            .unwrap_or(0)
    }

    /// How the source with the largest size writes it, to show with
    /// [`File::size`], which the list sorts by.
    pub fn size_text(&self) -> &str {
        self.sources
            .iter()
            // reversed, so a tie goes to the first: max_by_key keeps the last
            .rev()
            .max_by_key(|h| h.size)
            .map_or("", |h| h.size_text.as_str())
    }

    /// Downloads of all its packs together.
    pub fn gets(&self) -> u32 {
        self.sources
            .iter()
            .fold(0_u32, |n, h| n.saturating_add(h.gets))
    }

    /// When any of its packs was last announced.
    pub fn posted(&self) -> Option<u64> {
        self.sources.iter().filter_map(|h| h.posted).max()
    }

    /// Whether `hit`'s pack is one of its sources.
    pub fn has(&self, hit: &Hit) -> bool {
        self.sources.iter().any(|h| h.same_pack(hit))
    }

    /// Its sources, the one to try first first: a bot on a network the
    /// app is already on, or has a registered nick for (`preferred`),
    /// then the most downloaded pack (bots that send), then the most
    /// recently announced (bots that are still there).
    pub fn ranked(&self, preferred: impl Fn(&str) -> bool) -> Vec<Hit> {
        let mut sources = self.sources.clone();
        sources.sort_by(|a, b| {
            preferred(&b.network)
                .cmp(&preferred(&a.network))
                .then(b.gets.cmp(&a.gets))
                .then(b.posted.unwrap_or(0).cmp(&a.posted.unwrap_or(0)))
        });
        sources
    }
}

/// `hits` as files: hits of the same name (in any case, with spaces,
/// underscores, hyphens and dots alike) and about the same size are one file.
pub fn group(hits: &[Hit]) -> Vec<File> {
    let mut files: Vec<File> = Vec::new();
    // files by name, as indices into `files`
    let mut by_name: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::new();
    for hit in hits {
        let name = normalize(&hit.name);
        let same = by_name.entry(name).or_default();
        match same
            .iter()
            .find(|&&i| same_size(files[i].known_size(), hit.size))
        {
            Some(&i) => files[i].sources.push(hit.clone()),
            None => {
                same.push(files.len());
                files.push(File::new(hit.clone()));
            }
        }
    }
    for file in &mut files {
        file.index_text();
    }
    files
}

/// `Ubuntu-24.04_Desktop.ISO` → `ubuntu.24.04.desktop.iso`.
fn normalize(name: &str) -> String {
    name.trim()
        .chars()
        .map(|c| match c {
            ' ' | '_' | '-' => '.',
            c => c.to_ascii_lowercase(),
        })
        .collect()
}

/// Whether two reported sizes can be one file's: the engines round
/// (`5.8G` against `5.81 GB`), so within 3%. An unknown size matches any.
fn same_size(a: u64, b: u64) -> bool {
    if a == 0 || b == 0 {
        return true;
    }
    a.abs_diff(b) <= a.max(b) / 33
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Source;

    const GB: u64 = 1024 * 1024 * 1024;

    fn hit(name: &str, size: u64, bot: &str, gets: u32) -> Hit {
        Hit {
            name: name.into(),
            size_text: String::new(),
            size,
            gets,
            posted: None,
            network: "irc.net".into(),
            channel: "#c".into(),
            bot: bot.into(),
            pack: 1,
            source: Source::Skull,
        }
    }

    #[test]
    fn the_same_file_from_several_bots_is_one_file() {
        let hits = [
            hit("ubuntu-24.04.iso", 6 * GB, "a", 3),
            hit("Ubuntu_24.04.ISO", 6 * GB + GB / 100, "b", 9),
            hit("debian.iso", GB, "a", 0),
            hit("ubuntu-24.04.iso", 6 * GB, "c", 0),
        ];
        let files = group(&hits);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].sources.len(), 3);
        assert_eq!(files[0].name(), "ubuntu-24.04.iso");
        assert_eq!(files[0].gets(), 12);
        assert_eq!(files[0].size(), 6 * GB + GB / 100);
        assert_eq!(files[1].name(), "debian.iso");
    }

    #[test]
    fn a_name_with_another_size_is_another_file() {
        let hits = [
            hit("setup.exe", 100 * 1024 * 1024, "a", 0),
            hit("setup.exe", 300 * 1024 * 1024, "b", 0),
            hit("setup.exe", 0, "c", 0),
        ];
        let files = group(&hits);
        assert_eq!(files.len(), 2);
        // the unknown size went with the first
        assert_eq!(files[0].sources.len(), 2);
    }

    #[test]
    fn a_file_matches_words_in_its_name_bots_and_networks() {
        let files = group(&[hit("Ubuntu.ISO", GB, "SomeBot", 0)]);
        let terms = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert!(files[0].matches(&terms("ubuntu somebot irc.net")));
        assert!(files[0].matches(&[]));
        assert!(!files[0].matches(&terms("ubuntu debian")));
    }

    #[test]
    fn the_file_keeps_its_first_hit_as_id() {
        let a = hit("x.iso", GB, "a", 0);
        let files = group(&[a.clone(), hit("x.iso", GB, "b", 50)]);
        assert_eq!(files[0].id, a.key());
    }

    #[test]
    fn a_file_first_listed_without_a_size_still_tells_sizes_apart() {
        let mb = 1024 * 1024;
        let hits = [
            hit("setup.exe", 0, "a", 0),
            hit("setup.exe", 100 * mb, "b", 0),
            hit("setup.exe", 300 * mb, "c", 0),
        ];
        // the second gave the file its size, which the third doesn't have
        assert_eq!(group(&hits).len(), 2);
    }

    #[test]
    fn sizes_creeping_up_do_not_stretch_a_file() {
        // each within 3% of the one before, the last 6% off the first
        let hits = [
            hit("x.iso", 1000 * GB, "a", 0),
            hit("x.iso", 1030 * GB, "b", 0),
            hit("x.iso", 1060 * GB, "c", 0),
        ];
        assert_eq!(group(&hits).len(), 2);
    }

    #[test]
    fn sources_rank_known_networks_then_downloads() {
        let mut far = hit("x.iso", GB, "far", 100);
        far.network = "irc.far.net".into();
        let mut near = hit("x.iso", GB, "near", 1);
        near.network = "irc.near.net".into();
        let mut busy = hit("x.iso", GB, "busy", 50);
        busy.network = "irc.far.net".into();
        let files = group(&[far, near, busy]);
        let order: Vec<String> = files[0]
            .ranked(|n| n == "irc.near.net")
            .into_iter()
            .map(|h| h.bot)
            .collect();
        assert_eq!(order, ["near", "far", "busy"]);
    }
}
