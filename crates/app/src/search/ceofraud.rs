//! xdcc.ceofraud.io: its JSON API (`/api/v1/packs`).

use super::html::url_encode;
use super::{agent, parse_size, parse_utc_datetime, Hit, Source};

/// xdcc.ceofraud.io refuses more than this many results per page.
const PAGE_SIZE: usize = 250;
/// Result pages fetched from xdcc.ceofraud.io; past that a search should be
/// narrowed. Kept low: the API rate-limits each IP after a handful of calls.
const MAX_PAGES: usize = 2;

pub fn search(query: &str) -> Result<Vec<Hit>, String> {
    let agent = agent();
    let mut hits = Vec::new();
    // pages count from 1
    for page in 1..=MAX_PAGES {
        let url = format!(
            "https://xdcc.ceofraud.io/api/v1/packs?q={}&size={PAGE_SIZE}&page={page}",
            url_encode(query)
        );
        let (mut found, pages) = match get_json(&agent, &url).and_then(|body| parse(&body)) {
            Ok(page) => page,
            // what the first page found is still worth showing
            Err(_) if page > 1 => break,
            Err(e) => return Err(e),
        };
        hits.append(&mut found);
        if page >= pages {
            break;
        }
    }
    Ok(hits)
}

/// Like [`super::get`], but an error status whose body is the API's
/// `{"error": "…"}` reports that message instead of the bare status.
fn get_json(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut response = agent
        .get(url)
        .config()
        .http_status_as_error(false)
        .build()
        .call()
        .map_err(|e| e.to_string())?;
    let status = response.status();
    let body = response
        .body_mut()
        .with_config()
        .limit(32 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    if status.is_success() {
        return Ok(body);
    }
    Err(api_error(&body).unwrap_or_else(|| format!("http status: {}", status.as_u16())))
}

fn api_error(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    Some(v["error"].as_str()?.to_string())
}

/// Parse one page of the `/api/v1/packs` answer: the hits and the number of
/// pages the search has.
pub fn parse(json: &str) -> Result<(Vec<Hit>, usize), String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("unexpected answer: {e}"))?;
    if let Some(e) = v["error"].as_str() {
        return Err(e.to_string());
    }
    let pages = v["total_pages"].as_u64().unwrap_or(1) as usize;
    let hits = v["packs"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    let size_text = r["file_size"].as_str()?.trim().to_string();
                    Some(Hit {
                        name: r["file_name"].as_str()?.trim().to_string(),
                        size: r["file_size_bytes"]
                            .as_u64()
                            .or_else(|| parse_size(&size_text))
                            .unwrap_or(0),
                        size_text,
                        gets: r["downloads"].as_u64().unwrap_or(0) as u32,
                        posted: r["last_seen"].as_str().and_then(parse_utc_datetime),
                        network: r["server"].as_str()?.trim().to_ascii_lowercase(),
                        channel: r["channel"].as_str()?.trim().to_string(),
                        bot: r["nick"].as_str()?.trim().to_string(),
                        pack: r["pack_number"].as_u64()? as u32,
                        source: Source::Ceofraud,
                    })
                })
                .filter(|h| !h.name.is_empty() && !h.bot.is_empty() && !h.network.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok((hits, pages))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_ceofraud_page() {
        let json = r##"{"packs":[{"id":34035,"server_name":"terrachat-eu","server":"eu.terrachat.cl","channel":"#TRAFFIC","nick":"[TF]-D-2026","pack_number":476,"downloads":3,"file_size":"48M","file_size_bytes":50331648,"file_name":"Some.Linux.Ubuntu.x64.tar","first_seen":"2026-08-18T16:32:06Z","last_seen":"2026-10-30T18:57:30Z"}],"page":2,"size":2,"total":122,"total_pages":61}"##;
        let (hits, pages) = parse(json).unwrap();
        assert_eq!(pages, 61);
        assert_eq!(hits.len(), 1);
        let h = &hits[0];
        assert_eq!(h.network, "eu.terrachat.cl");
        assert_eq!(h.channel, "#TRAFFIC");
        assert_eq!(h.bot, "[TF]-D-2026");
        assert_eq!(h.pack, 476);
        assert_eq!(h.gets, 3);
        assert_eq!(h.size_text, "48M");
        assert_eq!(h.size, 50_331_648);
        assert_eq!(h.posted, Some(1_793_386_650));
    }

    #[test]
    fn a_ceofraud_error_is_reported() {
        let json = r#"{"error":"size must be an integer between 1 and 250"}"#;
        assert_eq!(
            parse(json).unwrap_err(),
            "size must be an integer between 1 and 250"
        );
        assert_eq!(
            api_error(r#"{"error":"rate limit exceeded"}"#).as_deref(),
            Some("rate limit exceeded")
        );
    }
}
