//! xdcc.eu: its search page, an HTML table.

use super::html::{attr, html_text, url_encode};
use super::{agent, get, parse_size, Hit, Source};

pub fn search(query: &str) -> Result<Vec<Hit>, String> {
    let url = format!(
        "https://www.xdcc.eu/search.php?searchkey={}",
        url_encode(query)
    );
    Ok(parse(&get(&agent(), &url)?))
}

/// Parse xdcc.eu's result table. Each row is
/// `network | channel (+ links) | bot | #pack | gets | size | name`, and the
/// channel cell's info link carries the server and channel as `data-s` and
/// `data-c` attributes.
pub fn parse(html: &str) -> Vec<Hit> {
    let Some(start) = html.find("<tbody>") else {
        return Vec::new();
    };
    let body = &html[start..];
    let body = &body[..body.find("</tbody>").unwrap_or(body.len())];
    body.split("<tr>").skip(1).filter_map(parse_row).collect()
}

fn parse_row(row: &str) -> Option<Hit> {
    let cells: Vec<String> = row
        .split("<td>")
        .skip(1)
        .map(|c| html_text(&c[..c.find("</td>").unwrap_or(c.len())]))
        .collect();
    if cells.len() < 7 {
        return None;
    }
    let network = attr(row, "data-s").unwrap_or_else(|| cells[0].clone());
    let channel = attr(row, "data-c").unwrap_or_else(|| {
        let c = cells[1].trim();
        if c.starts_with('#') {
            c.to_string()
        } else {
            format!("#{c}")
        }
    });
    let size_text = cells[5].trim().to_string();
    Some(Hit {
        name: cells[6].trim().to_string(),
        size: parse_size(&size_text).unwrap_or(0),
        size_text,
        gets: cells[4].trim().trim_end_matches('x').parse().unwrap_or(0),
        posted: None,
        network: network.trim().to_ascii_lowercase(),
        channel: channel.trim().to_string(),
        bot: cells[2].trim().to_string(),
        pack: cells[3].trim().trim_start_matches('#').parse().ok()?,
        source: Source::XdccEu,
    })
    .filter(|h| !h.name.is_empty() && !h.bot.is_empty() && !h.network.is_empty())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const EU_ROW: &str = r##"<table id="table"><thead><tr><th>Network</th></tr></thead><tbody><tr><td>CoreIRC</td><td>#ELITEWAREZ<br/><a href="irc://irc.coreirc.net/ELITEWAREZ" rel="nofollow" title="Connect to server and channel"><img src="https://cdn.xdcc.eu/img/connect.png"></a> <a href="#" title="Information on how to connect to server" onclick="ibox(this);return false;" data-s="irc.coreirc.net" data-c="#ELITEWAREZ" data-p="[EWG]MArchive xdcc send #6835"><img src="https://cdn.xdcc.eu/img/info.png"></a></td><td>[EWG]MArchive</td><td>#6835</td><td>27x</td><td>25.3M</td><td>Kirill_Guk-<span class="hit">Ubuntu</span>-(FREQ2542)-WEB-2025-PTC &amp; more.tar</td></tr><tr><td>broken</td></tr></tbody></table>"##;

    #[test]
    fn parses_an_xdcc_eu_row() {
        let hits = parse(EU_ROW);
        assert_eq!(hits.len(), 1);
        let h = &hits[0];
        assert_eq!(
            h.name,
            "Kirill_Guk-Ubuntu-(FREQ2542)-WEB-2025-PTC & more.tar"
        );
        assert_eq!(h.network, "irc.coreirc.net");
        assert_eq!(h.channel, "#ELITEWAREZ");
        assert_eq!(h.bot, "[EWG]MArchive");
        assert_eq!(h.pack, 6835);
        assert_eq!(h.gets, 27);
        assert_eq!(h.size_text, "25.3M");
        assert_eq!(h.size, (25.3 * 1024.0 * 1024.0) as u64);
        assert_eq!(h.posted, None);
    }

    #[test]
    fn a_page_without_results_has_no_hits() {
        assert!(parse("<html><body>No results</body></html>").is_empty());
    }
}
