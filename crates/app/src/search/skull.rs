//! skullxdcc.com: the JSON API its own search page calls.

use super::html::url_encode;
use super::{agent, get, parse_size, parse_utc_datetime, Hit, Source};

/// skullxdcc.com refuses more than this many results per page.
const PAGE_SIZE: usize = 250;
/// Result pages fetched from skullxdcc.com; past that a search should be narrowed.
const MAX_PAGES: usize = 2;

pub fn search(query: &str) -> Result<Vec<Hit>, String> {
    let agent = agent();
    let mut hits = Vec::new();
    for page in 0..MAX_PAGES {
        let url = format!(
            "https://skullxdcc.com/ws.php?sterm={}&limit_results={PAGE_SIZE}&page={page}",
            url_encode(query)
        );
        let page_result = get(&agent, &url).and_then(|body| parse(&body));
        let (mut found, pages) = match page_result {
            Ok(page) => page,
            // what the first page found is still worth showing
            Err(_) if page > 0 => break,
            Err(e) => return Err(e),
        };
        hits.append(&mut found);
        if page + 1 >= pages {
            break;
        }
    }
    Ok(hits)
}

/// Parse one page of skullxdcc.com's `ws.php` answer: the hits and the
/// number of pages the search has.
pub fn parse(json: &str) -> Result<(Vec<Hit>, usize), String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("unexpected answer: {e}"))?;
    if v["error"].as_bool() == Some(true) {
        return Err(v["msg"].as_str().unwrap_or("search failed").to_string());
    }
    let pages = v["pages"].as_u64().unwrap_or(1) as usize;
    let hits = v["data"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    let size_text = r["fsize"].as_str()?.trim().to_string();
                    Some(Hit {
                        name: r["fname"].as_str()?.trim().to_string(),
                        size: parse_size(&size_text).unwrap_or(0),
                        size_text,
                        gets: json_u64(&r["gets"]).unwrap_or(0) as u32,
                        posted: r["date"].as_str().and_then(parse_utc_datetime),
                        network: r["network"].as_str()?.trim().to_ascii_lowercase(),
                        channel: r["channel"].as_str()?.trim().to_string(),
                        bot: r["bot"].as_str()?.trim().to_string(),
                        pack: json_u64(&r["packnum"])? as u32,
                        source: Source::Skull,
                    })
                })
                .filter(|h| !h.name.is_empty() && !h.bot.is_empty() && !h.network.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok((hits, pages))
}

/// A number that may come as a JSON number or a numeric string.
fn json_u64(v: &serde_json::Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_skull_page() {
        let json = r##"{"error":false,"msg":"","data":[{"network":"irc.rizon.net","channel":"#ELITEWAREZ","fname":"Some.Linux.Ubuntu.x64.tar","fsize":"5.3M","packnum":747,"gets":"12","bot":"[EWG]k4rl","date":"2026-10-30 18:57:30","botinfo":{}}],"info":{},"total_results":1,"pages":3}"##;
        let (hits, pages) = parse(json).unwrap();
        assert_eq!(pages, 3);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].pack, 747);
        assert_eq!(hits[0].gets, 12);
        assert_eq!(hits[0].network, "irc.rizon.net");
        assert_eq!(hits[0].posted, Some(1_793_386_650));
    }

    #[test]
    fn a_skull_error_is_reported() {
        let json = r#"{"error":true,"msg":"The limit for results per page is 250.","data":[],"info":{},"total_results":"","pages":""}"#;
        assert_eq!(
            parse(json).unwrap_err(),
            "The limit for results per page is 250."
        );
    }
}
