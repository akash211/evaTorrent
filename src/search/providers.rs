//! Torrent index providers.
//!
//! 1. The Pirate Bay (`apibay.org` JSON API)
//! 2. YTS (JSON API, several mirrors)
//! 3. Knaben (`api.knaben.org`, a meta-index covering 1337x, Nyaa, EZTV,
//!    RARBG archives, TorrentGalaxy and more — replaces the direct 1337x / EZTV /
//!    Nyaa scrapers, which are now behind Cloudflare challenges or IP blocks)
//! 4. Torrents-CSV (`torrents-csv.com` JSON API)
//! 5. BitSearch (`bitsearch.to` HTML)
//!
//! Every client resolves names over DNS-over-HTTPS (see `crate::net`) because
//! several ISPs hijack DNS for these domains.

use async_trait::async_trait;
use chrono::{NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

use crate::net::browser_client;
use crate::search::base::{
    build_magnet, format_bytes, parse_size_to_bytes, SearchCategory, SearchProvider, SearchResult,
};
use crate::torrent::urlencoding_encode;

fn http_client(timeout_secs: f64) -> Option<reqwest::Client> {
    browser_client(timeout_secs.min(15.0))
}

fn val_u64(v: Option<&Value>) -> u64 {
    v.and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
    })
    .unwrap_or(0)
}

fn rx(pat: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

/// Map a free-text category label from an index to one of ours.
pub fn category_matches(label: &str, wanted: SearchCategory) -> bool {
    let l = label.to_lowercase();
    match wanted {
        SearchCategory::All => true,
        SearchCategory::Movies => l.contains("movie") || l.contains("film") || l.contains("video"),
        SearchCategory::Series => {
            l.contains("tv") || l.contains("series") || l.contains("show") || l.contains("anime")
        }
        SearchCategory::Software => {
            l.contains("app") || l.contains("software") || l.contains("pc") && !l.contains("game")
        }
        SearchCategory::Games => l.contains("game"),
        SearchCategory::Books => l.contains("book") || l.contains("comic"),
    }
}

fn display_category(label: &str, fallback: SearchCategory) -> String {
    if label.trim().is_empty() {
        return match fallback {
            SearchCategory::Movies => "Movies",
            SearchCategory::Series => "TV / Series",
            SearchCategory::Software => "Software",
            SearchCategory::Games => "Games",
            SearchCategory::Books => "E-Books",
            SearchCategory::All => "General",
        }
        .to_string();
    }
    label.trim().to_string()
}

#[allow(clippy::too_many_arguments)]
fn make_result(
    provider: &str,
    title: String,
    info_hash: String,
    size_bytes: u64,
    seeders: u32,
    leechers: u32,
    category: String,
    added_date: String,
    source_url: String,
    torrent_url: String,
) -> SearchResult {
    let title = strip_site_prefix(&title);
    let magnet = build_magnet(&info_hash, &title);
    SearchResult {
        title,
        info_hash,
        magnet_uri: magnet,
        size_bytes,
        size_formatted: format_bytes(size_bytes),
        seeders,
        leechers,
        category,
        provider: provider.to_string(),
        added_date,
        source_url,
        torrent_url,
        health_score: 0.0,
        age_days: 0,
    }
}

/// Drop uploader-site prefixes such as "www.1TamilMV.io - " or "[ Torrent911.pw ] ".
pub fn strip_site_prefix(title: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = rx(
        r"(?i)^\s*[\[(]?\s*(?:www\.)?[a-z0-9-]+\.(?:com|org|net|io|to|pw|xyz|lol|in|me|cc|ws|se|re|si|eu|fun|app|club|info|ms|mx|nz|ch|tv)\s*[\])]?\s*[-–|:]*\s*",
        &R,
    );
    let out = re.replace(title, "").trim().to_string();
    if out.len() >= 3 {
        out
    } else {
        title.trim().to_string()
    }
}

/// Decode the handful of HTML entities that show up in scraped titles.
pub fn decode_entities(s: &str) -> String {
    static NUM: OnceLock<Regex> = OnceLock::new();
    let re = rx(r"&#(x[0-9a-fA-F]+|\d+);", &NUM);
    let out = re.replace_all(s, |c: &regex::Captures| {
        let v = &c[1];
        let n = if let Some(h) = v.strip_prefix('x') {
            u32::from_str_radix(h, 16).ok()
        } else {
            v.parse::<u32>().ok()
        };
        n.and_then(char::from_u32)
            .map(|ch| ch.to_string())
            .unwrap_or_default()
    });
    out.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

fn itorrents_url(hash: &str) -> String {
    format!(
        "https://itorrents.net/torrent/{}.torrent",
        hash.to_uppercase()
    )
}

// -----------------------------------------------------------------------------
// 1. The Pirate Bay (Apibay JSON API)
// -----------------------------------------------------------------------------

pub struct PirateBaySearchProvider;

#[async_trait]
impl SearchProvider for PirateBaySearchProvider {
    fn name(&self) -> &'static str {
        "The Pirate Bay"
    }

    async fn search(
        &self,
        query: &str,
        category: SearchCategory,
        timeout_secs: f64,
    ) -> Vec<SearchResult> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let cat_id = match category {
            SearchCategory::All => "0",
            SearchCategory::Movies => "200",
            SearchCategory::Series => "200",
            SearchCategory::Software => "300",
            SearchCategory::Games => "400",
            SearchCategory::Books => "601",
        };
        let Some(client) = http_client(timeout_secs) else {
            return Vec::new();
        };
        let url = format!(
            "https://apibay.org/q.php?q={}&cat={}",
            urlencoding_encode(q),
            cat_id
        );
        let Ok(resp) = client.get(&url).send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(items) = resp.json::<Vec<Value>>().await else {
            return Vec::new();
        };

        let mut results = Vec::new();
        for item in items {
            let item_id = item
                .get("id")
                .map(|v| v.to_string().trim_matches('"').to_string())
                .unwrap_or_default();
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let info_hash = item
                .get("info_hash")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if item_id == "0" || info_hash.len() != 40 || info_hash.chars().all(|c| c == '0') {
                continue;
            }
            // TPB category codes: 2xx video (205/208 = TV), 3xx apps, 4xx games, 601 e-books
            let code = val_u64(item.get("category"));
            let label = match code {
                205 | 208 => "TV / Series",
                200..=299 => "Movies",
                300..=399 => "Software",
                400..=499 => "Games",
                601 => "E-Books",
                100..=199 => "Audio",
                _ => "General",
            };
            if (500..=599).contains(&code) {
                continue; // adult
            }
            if category == SearchCategory::Series && !(code == 205 || code == 208) {
                continue;
            }
            if category == SearchCategory::Movies && (code == 205 || code == 208) {
                continue;
            }
            let added_ts = val_u64(item.get("added")) as i64;
            let added_date = if added_ts > 0 {
                Utc.timestamp_opt(added_ts, 0)
                    .single()
                    .map(|dt| dt.format("%Y-%m-%d").to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let source_url = format!("https://thepiratebay.org/description.php?id={}", item_id);
            let torrent_url = itorrents_url(&info_hash);
            results.push(make_result(
                self.name(),
                name,
                info_hash,
                val_u64(item.get("size")),
                val_u64(item.get("seeders")) as u32,
                val_u64(item.get("leechers")) as u32,
                label.to_string(),
                added_date,
                source_url,
                torrent_url,
            ));
        }
        results
    }
}

// -----------------------------------------------------------------------------
// 2. YTS (Movies JSON API)
// -----------------------------------------------------------------------------

/// YTS keeps moving its API; try the current base first, then mirrors.
pub const YTS_API_BASES: &[&str] = &[
    "https://movies-api.accel.li/api/v2",
    "https://yts.lt/api/v2",
    "https://yts.mx/api/v2",
];

pub async fn yts_list_movies(client: &reqwest::Client, params: &str) -> Option<Value> {
    for base in YTS_API_BASES {
        let url = format!("{}/list_movies.json?{}", base, params);
        let Ok(resp) = client.get(&url).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        if let Ok(v) = resp.json::<Value>().await {
            if v.get("status").and_then(|s| s.as_str()) == Some("ok") {
                return Some(v);
            }
        }
    }
    None
}

pub struct YtsSearchProvider;

#[async_trait]
impl SearchProvider for YtsSearchProvider {
    fn name(&self) -> &'static str {
        "YTS"
    }

    async fn search(
        &self,
        query: &str,
        category: SearchCategory,
        timeout_secs: f64,
    ) -> Vec<SearchResult> {
        let q = query.trim();
        if q.is_empty() || !matches!(category, SearchCategory::All | SearchCategory::Movies) {
            return Vec::new();
        }
        let Some(client) = http_client(timeout_secs) else {
            return Vec::new();
        };
        let params = format!(
            "query_term={}&sort_by=seeds&order_by=desc&limit=50",
            urlencoding_encode(q)
        );
        let Some(root) = yts_list_movies(&client, &params).await else {
            return Vec::new();
        };
        let Some(movies) = root
            .get("data")
            .and_then(|d| d.get("movies"))
            .and_then(|m| m.as_array())
        else {
            return Vec::new();
        };

        let mut results = Vec::new();
        for movie in movies {
            let movie_title = movie
                .get("title_long")
                .or_else(|| movie.get("title"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let movie_url = movie
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let added_date = movie
                .get("date_uploaded")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let Some(torrents) = movie.get("torrents").and_then(|v| v.as_array()) else {
                continue;
            };
            for t in torrents {
                let quality = t.get("quality").and_then(|v| v.as_str()).unwrap_or("");
                let type_str = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let codec = t.get("video_codec").and_then(|v| v.as_str()).unwrap_or("");
                let title = format!(
                    "{} [{}] [{}] [{}] YTS",
                    movie_title, quality, type_str, codec
                )
                .replace(" []", "");
                let info_hash = t
                    .get("hash")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                if info_hash.len() != 40 {
                    continue;
                }
                let torrent_url = t
                    .get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                results.push(make_result(
                    self.name(),
                    title,
                    info_hash,
                    val_u64(t.get("size_bytes")),
                    val_u64(t.get("seeds")) as u32,
                    val_u64(t.get("peers")) as u32,
                    "Movies".to_string(),
                    added_date.clone(),
                    movie_url.clone(),
                    torrent_url,
                ));
            }
        }
        results
    }
}

// -----------------------------------------------------------------------------
// 3. Knaben meta-index (JSON API)
// -----------------------------------------------------------------------------

pub struct KnabenSearchProvider;

#[async_trait]
impl SearchProvider for KnabenSearchProvider {
    fn name(&self) -> &'static str {
        "Knaben"
    }

    async fn search(
        &self,
        query: &str,
        category: SearchCategory,
        timeout_secs: f64,
    ) -> Vec<SearchResult> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let Some(client) = http_client(timeout_secs) else {
            return Vec::new();
        };
        let body = json!({
            "search_type": "100%",
            "search_field": "title",
            "query": q,
            "order_by": "seeders",
            "order_direction": "desc",
            "size": 100,
            "hide_unsafe": true,
            "hide_xxx": true,
        });
        let Ok(resp) = client
            .post("https://api.knaben.org/v1")
            .json(&body)
            .send()
            .await
        else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(root) = resp.json::<Value>().await else {
            return Vec::new();
        };
        let Some(hits) = root.get("hits").and_then(|h| h.as_array()) else {
            return Vec::new();
        };

        let mut results = Vec::new();
        for h in hits {
            let info_hash = h
                .get("hash")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if info_hash.len() != 40 {
                continue;
            }
            let label = h.get("category").and_then(|v| v.as_str()).unwrap_or("");
            if !category_matches(label, category) {
                continue;
            }
            let title = h
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if title.is_empty() {
                continue;
            }
            // Prefer the live-scraped swarm numbers when present.
            let seeders = val_u64(h.get("liveSeeders")).max(val_u64(h.get("seeders"))) as u32;
            let leechers = val_u64(h.get("livePeers")).max(val_u64(h.get("peers"))) as u32;
            let added_date = h
                .get("date")
                .and_then(|v| v.as_str())
                .and_then(|d| d.get(0..10))
                .unwrap_or("")
                .to_string();
            let tracker = h
                .get("tracker")
                .and_then(|v| v.as_str())
                .unwrap_or("Knaben");
            let source_url = h
                .get("details")
                .and_then(|v| v.as_str())
                .unwrap_or("https://knaben.org")
                .to_string();
            let mut r = make_result(
                self.name(),
                title,
                info_hash.clone(),
                val_u64(h.get("bytes")),
                seeders,
                leechers,
                display_category(label, category),
                added_date,
                source_url,
                itorrents_url(&info_hash),
            );
            r.provider = format!("{} (via Knaben)", tracker);
            results.push(r);
        }
        results
    }
}

// -----------------------------------------------------------------------------
// 4. Torrents-CSV (JSON API)
// -----------------------------------------------------------------------------

pub struct TorrentsCsvSearchProvider;

#[async_trait]
impl SearchProvider for TorrentsCsvSearchProvider {
    fn name(&self) -> &'static str {
        "Torrents-CSV"
    }

    async fn search(
        &self,
        query: &str,
        category: SearchCategory,
        timeout_secs: f64,
    ) -> Vec<SearchResult> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let Some(client) = http_client(timeout_secs) else {
            return Vec::new();
        };
        let url = format!(
            "https://torrents-csv.com/service/search?q={}&size=50",
            urlencoding_encode(q)
        );
        let Ok(resp) = client.get(&url).send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(root) = resp.json::<Value>().await else {
            return Vec::new();
        };
        let Some(items) = root.get("torrents").and_then(|t| t.as_array()) else {
            return Vec::new();
        };
        let mut results = Vec::new();
        for it in items {
            let info_hash = it
                .get("infohash")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_lowercase();
            if info_hash.len() != 40 {
                continue;
            }
            let raw_name = it.get("name").and_then(|v| v.as_str()).unwrap_or("");
            // Strip site-spam prefixes like "www.UIndex.org    -    "
            let title = match raw_name.find("    -    ") {
                Some(i) => raw_name[i + 9..].trim().to_string(),
                None => raw_name.trim().to_string(),
            };
            let created = val_u64(it.get("created_unix")) as i64;
            let added_date = Utc
                .timestamp_opt(created, 0)
                .single()
                .filter(|_| created > 0)
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            results.push(make_result(
                self.name(),
                title,
                info_hash.clone(),
                val_u64(it.get("size_bytes")),
                val_u64(it.get("seeders")) as u32,
                val_u64(it.get("leechers")) as u32,
                display_category("", category),
                added_date,
                format!(
                    "https://torrents-csv.com/search?q={}",
                    urlencoding_encode(q)
                ),
                itorrents_url(&info_hash),
            ));
        }
        results
    }
}

// -----------------------------------------------------------------------------
// 5. BitSearch (HTML)
// -----------------------------------------------------------------------------

pub struct BitSearchProvider;

pub fn parse_bitsearch_html(html: &str, base: &str, category: SearchCategory) -> Vec<SearchResult> {
    static TITLE: OnceLock<Regex> = OnceLock::new();
    static CAT: OnceLock<Regex> = OnceLock::new();
    static SIZE: OnceLock<Regex> = OnceLock::new();
    static DATE: OnceLock<Regex> = OnceLock::new();
    static SEED: OnceLock<Regex> = OnceLock::new();
    static LEECH: OnceLock<Regex> = OnceLock::new();
    static HASH: OnceLock<Regex> = OnceLock::new();
    static TAGS: OnceLock<Regex> = OnceLock::new();
    let re_title = rx(
        r#"(?s)<a href="(/torrent/[^"]+)"[^>]*data-listed-torrent[^>]*>(.*?)</a>"#,
        &TITLE,
    );
    let re_cat = rx(r#"(?s)fa-file[^"]*"></i>\s*<span>([^<]*)</span>"#, &CAT);
    let re_size = rx(
        r#"(?s)fa-download"></i>\s*<span>([\d.,]+\s*[KMGT]?i?B)</span>"#,
        &SIZE,
    );
    let re_date = rx(
        r#"(?s)fa-calendar"></i>\s*<span>(\d{1,2})/(\d{1,2})/(\d{4})</span>"#,
        &DATE,
    );
    let re_seed = rx(r#"data-swarm-field="seeders">(\d+)"#, &SEED);
    let re_leech = rx(r#"data-swarm-field="leechers">(\d+)"#, &LEECH);
    let re_hash = rx(r"(?i)/download/torrent/([a-f0-9]{40})", &HASH);
    let re_tags = rx(r"<[^>]+>", &TAGS);

    let mut results = Vec::new();
    for block in html.split("torrent-result-card").skip(1) {
        let Some(tm) = re_title.captures(block) else {
            continue;
        };
        let Some(hm) = re_hash.captures(block) else {
            continue;
        };
        let title = decode_entities(&re_tags.replace_all(&tm[2], ""))
            .trim()
            .to_string();
        let info_hash = hm[1].to_lowercase();
        let label = re_cat
            .captures(block)
            .map(|c| c[1].trim().to_string())
            .unwrap_or_default();
        if !category_matches(&label, category) && !label.is_empty() {
            continue;
        }
        let size = re_size
            .captures(block)
            .map(|c| parse_size_to_bytes(&c[1].replace(',', "")))
            .unwrap_or(0);
        let added_date = re_date
            .captures(block)
            .and_then(|c| {
                NaiveDate::from_ymd_opt(c[3].parse().ok()?, c[1].parse().ok()?, c[2].parse().ok()?)
            })
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        let seeders = re_seed
            .captures(block)
            .and_then(|c| c[1].parse().ok())
            .unwrap_or(0);
        let leechers = re_leech
            .captures(block)
            .and_then(|c| c[1].parse().ok())
            .unwrap_or(0);
        results.push(make_result(
            "BitSearch",
            title,
            info_hash.clone(),
            size,
            seeders,
            leechers,
            display_category(&label, category),
            added_date,
            format!("{}{}", base, &tm[1]),
            itorrents_url(&info_hash),
        ));
    }
    results
}

#[async_trait]
impl SearchProvider for BitSearchProvider {
    fn name(&self) -> &'static str {
        "BitSearch"
    }

    async fn search(
        &self,
        query: &str,
        category: SearchCategory,
        timeout_secs: f64,
    ) -> Vec<SearchResult> {
        let q = query.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let Some(client) = http_client(timeout_secs) else {
            return Vec::new();
        };
        let url = format!(
            "https://bitsearch.to/search?q={}&sort=seeders",
            urlencoding_encode(q)
        );
        let Ok(resp) = client.get(&url).send().await else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let final_url = resp.url().clone();
        let base = format!(
            "{}://{}",
            final_url.scheme(),
            final_url.host_str().unwrap_or("bitsearch.to")
        );
        let Ok(html) = resp.text().await else {
            return Vec::new();
        };
        parse_bitsearch_html(&html, &base, category)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_prefixes_and_entities() {
        assert_eq!(
            strip_site_prefix("www.1TamilMV.io - Avengers Endgame (2026)"),
            "Avengers Endgame (2026)"
        );
        assert_eq!(
            strip_site_prefix("[ Torrent911.pw ] Gifted.2017.mkv"),
            "Gifted.2017.mkv"
        );
        assert_eq!(strip_site_prefix("Mr. Nobody (2009)"), "Mr. Nobody (2009)");
        assert_eq!(
            decode_entities("Director&#x27;s Cut &amp; more"),
            "Director's Cut & more"
        );
    }
}
