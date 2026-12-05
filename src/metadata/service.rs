//! Free metadata providers for Discover (movies, TV, books, games) via YTS, TVMaze,
//! OpenLibrary, Steam, Wikipedia, and optional TMDB / OMDb API keys.

use std::time::Duration;

use futures::future::join_all;
use regex::Regex;
use serde_json::{json, Value};

use crate::torrent::urlencoding_encode;

pub fn keys_configured() -> Value {
    let tmdb = std::env::var("TMDB_API_KEY")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let omdb = std::env::var("OMDB_API_KEY")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    json!({
        "tmdb": tmdb,
        "omdb": omdb,
    })
}

fn norm(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

pub fn title_similarity(query: &str, title: &str) -> f64 {
    let nq = norm(query);
    let nt = norm(title);
    if nq.is_empty() || nt.is_empty() {
        return 0.0;
    }
    if nq == nt {
        return 1.0;
    }
    if nq.contains(&nt) || nt.contains(&nq) {
        return 0.9;
    }
    let common = nq.chars().filter(|c| nt.contains(*c)).count();
    (common as f64) / (nq.len().max(nt.len()) as f64)
}

fn clean_html(text: &str) -> String {
    let re = Regex::new(r"<[^>]+>").unwrap();
    let re_ws = Regex::new(r"\s+").unwrap();
    re_ws
        .replace_all(&re.replace_all(text, " "), " ")
        .trim()
        .to_string()
}

fn youtube_links(title: &str, year: Option<i64>, trailer_code: Option<&str>) -> (String, String) {
    if let Some(code) = trailer_code.filter(|s| !s.is_empty()) {
        return (
            format!("https://www.youtube.com/watch?v={}", code),
            format!("https://www.youtube.com/embed/{}", code),
        );
    }
    let q = match year {
        Some(y) => format!("{} {} official trailer", title, y),
        None => format!("{} official trailer", title),
    };
    let enc = urlencoding_encode(&q);
    (
        format!("https://www.youtube.com/results?search_query={}", enc),
        format!("https://www.youtube.com/embed?listType=search&list={}", enc),
    )
}

fn justwatch_url(title: &str) -> String {
    format!(
        "https://www.justwatch.com/in/search?q={}",
        urlencoding_encode(title)
    )
}

async fn get_json(client: &reqwest::Client, url: &str) -> Option<Value> {
    let resp = client.get(url).send().await.ok()?;
    if resp.status().is_success() {
        resp.json::<Value>().await.ok()
    } else {
        None
    }
}

async fn search_yts(client: &reqwest::Client, query: &str, limit: usize) -> Vec<Value> {
    let params = format!(
        "query_term={}&limit={}&sort_by=like_count&order_by=desc",
        urlencoding_encode(query),
        limit.min(20)
    );
    let Some(data) = crate::search::providers::yts_list_movies(client, &params).await else {
        return Vec::new();
    };
    let Some(movies) = data
        .get("data")
        .and_then(|d| d.get("movies"))
        .and_then(|m| m.as_array())
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for m in movies.iter().take(limit) {
        let title = m
            .get("title_english")
            .or_else(|| m.get("title"))
            .and_then(|v| v.as_str())
            .unwrap_or(query);
        let year = m.get("year").and_then(|v| v.as_i64());
        let imdb_code = m.get("imdb_code").and_then(|v| v.as_str()).unwrap_or("");
        let yt_code = m.get("yt_trailer_code").and_then(|v| v.as_str());
        let (yt_url, yt_embed) = youtube_links(title, year, yt_code);
        let runtime = m.get("runtime").and_then(|v| v.as_i64());

        out.push(json!({
            "type": "movie",
            "title": title,
            "year": year,
            "release_date": year.map(|y| y.to_string()),
            "runtime_mins": runtime,
            "runtime": runtime.map(|r| format!("{} min", r)),
            "genres": m.get("genres").cloned().unwrap_or_else(|| json!([])),
            "languages": ["English"],
            "overview": m.get("summary").or_else(|| m.get("description_full")).and_then(|v| v.as_str()).unwrap_or(""),
            "poster_url": m.get("large_cover_image").or_else(|| m.get("medium_cover_image")),
            "imdb_id": imdb_code,
            "imdb_url": if !imdb_code.is_empty() {
                format!("https://www.imdb.com/title/{}/", imdb_code)
            } else {
                format!("https://www.imdb.com/find?q={}", urlencoding_encode(title))
            },
            "imdb_rating": m.get("rating"),
            "rotten_tomatoes": null,
            "rotten_tomatoes_url": format!("https://www.rottentomatoes.com/search?search={}", urlencoding_encode(title)),
            "wiki_url": format!("https://en.wikipedia.org/wiki/Special:Search?search={}", urlencoding_encode(title)),
            "budget": null,
            "revenue_box_office": null,
            "ott_india": [],
            "justwatch_in_url": justwatch_url(title),
            "youtube_trailer_url": yt_url,
            "youtube_trailer_embed": yt_embed,
            "provider": "YTS",
            "source_url": m.get("url").and_then(|v| v.as_str()).unwrap_or(""),
        }));
    }
    out
}

async fn search_tvmaze(client: &reqwest::Client, query: &str, limit: usize) -> Vec<Value> {
    let url = format!(
        "https://api.tvmaze.com/search/shows?q={}",
        urlencoding_encode(query)
    );
    let Some(data) = get_json(client, &url).await else {
        return Vec::new();
    };
    let Some(entries) = data.as_array() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.iter().take(limit) {
        let Some(s) = entry.get("show") else { continue };
        let title = s.get("name").and_then(|v| v.as_str()).unwrap_or(query);
        let premiered = s.get("premiered").and_then(|v| v.as_str());
        let year = premiered
            .and_then(|p| p.get(0..4))
            .and_then(|y| y.parse::<i64>().ok());
        let ended = s.get("ended").and_then(|v| v.as_str());
        let year_end = ended
            .and_then(|p| p.get(0..4))
            .and_then(|y| y.parse::<i64>().ok());
        let runtime = s.get("runtime").and_then(|v| v.as_i64());
        let rating = s
            .get("rating")
            .and_then(|r| r.get("average"))
            .and_then(|v| v.as_f64());
        let network = s
            .get("network")
            .and_then(|n| n.get("name"))
            .or_else(|| s.get("webChannel").and_then(|w| w.get("name")))
            .and_then(|v| v.as_str());
        let imdb_id = s
            .get("externals")
            .and_then(|e| e.get("imdb"))
            .and_then(|v| v.as_str());
        let (yt_url, yt_embed) = youtube_links(title, year, None);

        out.push(json!({
            "type": "tv",
            "title": title,
            "year": year,
            "year_end": year_end,
            "release_date": premiered,
            "runtime_mins": runtime,
            "runtime": runtime.map(|r| format!("{} min/ep", r)),
            "genres": s.get("genres").cloned().unwrap_or_else(|| json!([])),
            "languages": s.get("language").and_then(|v| v.as_str()).map(|l| vec![l]).unwrap_or_default(),
            "overview": clean_html(s.get("summary").and_then(|v| v.as_str()).unwrap_or("")),
            "poster_url": s.get("image").and_then(|i| i.get("medium").or_else(|| i.get("original"))),
            "imdb_id": imdb_id,
            "imdb_url": match imdb_id {
                Some(id) if !id.is_empty() => format!("https://www.imdb.com/title/{}/", id),
                _ => format!("https://www.imdb.com/find?q={}", urlencoding_encode(title)),
            },
            "imdb_rating": rating,
            "rotten_tomatoes": null,
            "rotten_tomatoes_url": format!("https://www.rottentomatoes.com/search?search={}", urlencoding_encode(title)),
            "wiki_url": format!("https://en.wikipedia.org/wiki/Special:Search?search={}", urlencoding_encode(title)),
            "budget": null,
            "revenue_box_office": null,
            "ott_india": network.map(|n| vec![n]).unwrap_or_default(),
            "network": network,
            "justwatch_in_url": justwatch_url(title),
            "youtube_trailer_url": yt_url,
            "youtube_trailer_embed": yt_embed,
            "provider": "TVMaze",
            "source_url": s.get("url").and_then(|v| v.as_str()).unwrap_or("https://www.tvmaze.com"),
        }));
    }
    out
}

async fn search_openlibrary(client: &reqwest::Client, query: &str, limit: usize) -> Vec<Value> {
    let url = format!(
        "https://openlibrary.org/search.json?q={}&limit={}",
        urlencoding_encode(query),
        limit
    );
    let Some(data) = get_json(client, &url).await else {
        return Vec::new();
    };
    let Some(docs) = data.get("docs").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for d in docs.iter().take(limit) {
        let title = d.get("title").and_then(|v| v.as_str()).unwrap_or(query);
        let year = d.get("first_publish_year").and_then(|v| v.as_i64());
        let cover_id = d.get("cover_i").and_then(|v| v.as_i64());
        let pages = d.get("number_of_pages_median").and_then(|v| v.as_i64());
        let key = d.get("key").and_then(|v| v.as_str()).unwrap_or("");
        let (yt_url, yt_embed) = youtube_links(title, year, None);

        out.push(json!({
            "type": "book",
            "title": title,
            "year": year,
            "release_date": year.map(|y| y.to_string()),
            "runtime_mins": null,
            "runtime": pages.map(|p| format!("{} pages", p)),
            "genres": [],
            "languages": d.get("language").cloned().unwrap_or_else(|| json!([])),
            "overview": "",
            "poster_url": cover_id.map(|id| format!("https://covers.openlibrary.org/b/id/{}-L.jpg", id)),
            "imdb_id": null,
            "imdb_url": null,
            "imdb_rating": null,
            "rotten_tomatoes": null,
            "rotten_tomatoes_url": null,
            "wiki_url": format!("https://en.wikipedia.org/wiki/Special:Search?search={}", urlencoding_encode(title)),
            "budget": null,
            "revenue_box_office": null,
            "ott_india": [],
            "youtube_trailer_url": yt_url,
            "youtube_trailer_embed": yt_embed,
            "provider": "OpenLibrary",
            "source_url": format!("https://openlibrary.org{}", key),
        }));
    }
    out
}

async fn search_steam(client: &reqwest::Client, query: &str, limit: usize) -> Vec<Value> {
    let url = format!(
        "https://store.steampowered.com/api/storesearch/?term={}&l=english&cc=IN",
        urlencoding_encode(query)
    );
    let Some(data) = get_json(client, &url).await else {
        return Vec::new();
    };
    let Some(items) = data.get("items").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for it in items.iter().take(limit) {
        let appid = it.get("id").and_then(|v| v.as_i64());
        let name = it.get("name").and_then(|v| v.as_str()).unwrap_or(query);
        let (yt_url, yt_embed) = youtube_links(&format!("{} gameplay", name), None, None);

        out.push(json!({
            "type": "game",
            "title": name,
            "year": null,
            "release_date": null,
            "runtime_mins": null,
            "runtime": null,
            "genres": [],
            "languages": [],
            "overview": "",
            "poster_url": it.get("tiny_image"),
            "imdb_id": null,
            "imdb_url": null,
            "imdb_rating": it.get("metascore"),
            "metascore": it.get("metascore"),
            "rotten_tomatoes": null,
            "rotten_tomatoes_url": null,
            "wiki_url": format!("https://en.wikipedia.org/wiki/Special:Search?search={}", urlencoding_encode(name)),
            "budget": null,
            "revenue_box_office": null,
            "ott_india": [],
            "steam_appid": appid,
            "youtube_trailer_url": yt_url,
            "youtube_trailer_embed": yt_embed,
            "provider": "Steam",
            "source_url": appid.map(|id| format!("https://store.steampowered.com/app/{}/", id)).unwrap_or_else(|| "https://store.steampowered.com".to_string()),
        }));
    }
    out
}

fn imdb_kind(qid: &str) -> Option<&'static str> {
    match qid {
        "movie" | "tvMovie" | "short" | "video" | "tvSpecial" => Some("movie"),
        "tvSeries" | "tvMiniSeries" => Some("tv"),
        "videoGame" => Some("game"),
        _ => None,
    }
}

/// IMDb's public type-ahead endpoint: keyless, fast and forgiving about
/// punctuation, which makes it a good "what did the user mean" oracle.
async fn imdb_suggest_raw(client: &reqwest::Client, query: &str) -> Vec<Value> {
    let q = crate::search::query::normalize(query);
    if q.is_empty() {
        return Vec::new();
    }
    let first = q.chars().next().unwrap_or('x');
    let url = format!(
        "https://v3.sg.media-imdb.com/suggestion/{}/{}.json?includeVideos=0",
        first,
        urlencoding_encode(&q)
    );
    get_json(client, &url)
        .await
        .and_then(|v| v.get("d").and_then(|d| d.as_array()).cloned())
        .unwrap_or_default()
}

async fn search_imdb(client: &reqwest::Client, query: &str, mt: &str, limit: usize) -> Vec<Value> {
    let mut out = Vec::new();
    for d in imdb_suggest_raw(client, query).await {
        let Some(kind) = d.get("qid").and_then(|v| v.as_str()).and_then(imdb_kind) else {
            continue;
        };
        if mt != "all" && mt != kind {
            continue;
        }
        let Some(title) = d.get("l").and_then(|v| v.as_str()) else {
            continue;
        };
        let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let year = d.get("y").and_then(|v| v.as_i64());
        let year_end = d
            .get("yr")
            .and_then(|v| v.as_str())
            .and_then(|yr| yr.split('-').nth(1))
            .and_then(|y| y.trim().parse::<i64>().ok());
        let (yt_url, yt_embed) = youtube_links(title, year, None);
        out.push(json!({
            "type": kind,
            "title": title,
            "year": year,
            "year_end": if kind == "tv" { json!(year_end) } else { Value::Null },
            "release_date": year.map(|y| y.to_string()),
            "runtime_mins": null,
            "runtime": null,
            "genres": [],
            "languages": [],
            "overview": d.get("s").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(|s| format!("Starring {}", s)).unwrap_or_default(),
            "poster_url": d.get("i").and_then(|i| i.get("imageUrl")).and_then(|u| u.as_str())
                .map(|u| u.replace("._V1_.", "._V1_QL75_UX380_.")),
            "imdb_id": id,
            "imdb_url": format!("https://www.imdb.com/title/{}/", id),
            "imdb_rating": null,
            "rotten_tomatoes": null,
            "rotten_tomatoes_url": format!("https://www.rottentomatoes.com/search?search={}", urlencoding_encode(title)),
            "wiki_url": format!("https://en.wikipedia.org/wiki/Special:Search?search={}", urlencoding_encode(title)),
            "budget": null,
            "revenue_box_office": null,
            "ott_india": [],
            "justwatch_in_url": justwatch_url(title),
            "youtube_trailer_url": yt_url,
            "youtube_trailer_embed": yt_embed,
            "provider": "IMDb",
            "source_url": format!("https://www.imdb.com/title/{}/", id),
            "popularity_rank": d.get("rank"),
        }));
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Best-guess canonical title (and year) for a free-text query, used by torrent
/// Search to recover from typos and partial titles.
pub async fn imdb_best_title(
    query: &str,
    year: Option<i64>,
    timeout_secs: f64,
) -> Option<(String, Option<i64>)> {
    let client = crate::net::client_builder(timeout_secs.max(3.0))
        .user_agent(crate::net::BROWSER_UA)
        .build()
        .ok()?;
    let items = imdb_suggest_raw(&client, query).await;
    let mut best: Option<(String, Option<i64>)> = None;
    for d in items {
        if d.get("qid")
            .and_then(|v| v.as_str())
            .and_then(imdb_kind)
            .is_none()
        {
            continue;
        }
        let Some(title) = d.get("l").and_then(|v| v.as_str()) else {
            continue;
        };
        let y = d.get("y").and_then(|v| v.as_i64());
        if let Some(want) = year {
            if y.map(|y| (y - want).abs() > 1).unwrap_or(true) {
                continue;
            }
        }
        best = Some((title.to_string(), y));
        break;
    }
    best
}

async fn search_tmdb(
    client: &reqwest::Client,
    query: &str,
    mt: &str,
    year: Option<i64>,
    limit: usize,
) -> Vec<Value> {
    let Ok(key) = std::env::var("TMDB_API_KEY") else {
        return Vec::new();
    };
    let key = key.trim().to_string();
    if key.is_empty() {
        return Vec::new();
    }
    let endpoint = match mt {
        "movie" => "movie",
        "tv" => "tv",
        _ => "multi",
    };
    let mut url = format!(
        "https://api.themoviedb.org/3/search/{}?api_key={}&query={}&include_adult=false&language=en-US",
        endpoint,
        key,
        urlencoding_encode(query)
    );
    if let Some(y) = year {
        match endpoint {
            "movie" => url.push_str(&format!("&year={}", y)),
            "tv" => url.push_str(&format!("&first_air_date_year={}", y)),
            _ => {}
        }
    }
    let Some(data) = get_json(client, &url).await else {
        return Vec::new();
    };
    let Some(items) = data.get("results").and_then(|r| r.as_array()) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for it in items {
        let kind = match it
            .get("media_type")
            .and_then(|v| v.as_str())
            .unwrap_or(endpoint)
        {
            "movie" => "movie",
            "tv" => "tv",
            _ => continue,
        };
        let title = it
            .get("title")
            .or_else(|| it.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if title.is_empty() {
            continue;
        }
        let date = it
            .get("release_date")
            .or_else(|| it.get("first_air_date"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let y = date
            .and_then(|d| d.get(0..4))
            .and_then(|d| d.parse::<i64>().ok());
        let id = it.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let (yt_url, yt_embed) = youtube_links(title, y, None);
        let lang = it
            .get("original_language")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        out.push(json!({
            "type": kind,
            "title": title,
            "original_title": it.get("original_title").or_else(|| it.get("original_name")),
            "year": y,
            "release_date": date,
            "runtime_mins": null,
            "runtime": null,
            "genres": [],
            "languages": if lang.is_empty() { json!([]) } else { json!([lang]) },
            "overview": it.get("overview").and_then(|v| v.as_str()).unwrap_or(""),
            "poster_url": it.get("poster_path").and_then(|p| p.as_str()).map(|p| format!("https://image.tmdb.org/t/p/w500{}", p)),
            "imdb_id": null,
            "imdb_url": format!("https://www.imdb.com/find/?q={}", urlencoding_encode(&match y { Some(y) => format!("{} {}", title, y), None => title.to_string() })),
            "imdb_rating": null,
            "tmdb_rating": it.get("vote_average"),
            "tmdb_votes": it.get("vote_count"),
            "rotten_tomatoes": null,
            "rotten_tomatoes_url": format!("https://www.rottentomatoes.com/search?search={}", urlencoding_encode(title)),
            "wiki_url": format!("https://en.wikipedia.org/wiki/Special:Search?search={}", urlencoding_encode(title)),
            "budget": null,
            "revenue_box_office": null,
            "ott_india": [],
            "justwatch_in_url": justwatch_url(title),
            "youtube_trailer_url": yt_url,
            "youtube_trailer_embed": yt_embed,
            "provider": "TMDB",
            "source_url": format!("https://www.themoviedb.org/{}/{}", kind, id),
            "popularity": it.get("popularity"),
        }));
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Fill nulls / empties in `base` from `other` (same title, different source).
fn merge_into(base: &mut Value, other: &Value) {
    let (Some(b), Some(o)) = (base.as_object_mut(), other.as_object()) else {
        return;
    };
    for (k, v) in o {
        let empty = match b.get(k) {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.is_empty(),
            Some(Value::Array(a)) => a.is_empty(),
            _ => false,
        };
        let v_empty = matches!(v, Value::Null)
            || v.as_str() == Some("")
            || v.as_array().map(|a| a.is_empty()).unwrap_or(false);
        if empty && !v_empty {
            b.insert(k.clone(), v.clone());
        }
    }
    // A real IMDb id beats a search link.
    if let Some(id) = o
        .get("imdb_id")
        .and_then(|v| v.as_str())
        .filter(|s| s.starts_with("tt"))
    {
        if !b
            .get("imdb_id")
            .and_then(|v| v.as_str())
            .map(|s| s.starts_with("tt"))
            .unwrap_or(false)
        {
            b.insert("imdb_id".into(), json!(id));
            b.insert(
                "imdb_url".into(),
                json!(format!("https://www.imdb.com/title/{}/", id)),
            );
        }
    }
    let mut sources: Vec<String> = b
        .get("sources")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_else(|| {
            b.get("provider")
                .and_then(|p| p.as_str())
                .map(|p| vec![p.to_string()])
                .unwrap_or_default()
        });
    if let Some(p) = o.get("provider").and_then(|p| p.as_str()) {
        if !sources.iter().any(|s| s == p) {
            sources.push(p.to_string());
        }
    }
    b.insert("sources".into(), json!(sources));
}

pub fn apply_year_filter(results: Vec<Value>, year: Option<i64>) -> (Vec<Value>, bool) {
    let Some(target_year) = year else {
        return (results, false);
    };
    let mut kept = Vec::new();
    for r in results {
        let Some(y) = r.get("year").and_then(|v| v.as_i64()) else {
            continue;
        };
        if r.get("type").and_then(|v| v.as_str()) == Some("tv") {
            let y_end = r.get("year_end").and_then(|v| v.as_i64());
            match y_end {
                None if target_year >= y => kept.push(r),
                Some(end) if target_year >= y && target_year <= end => kept.push(r),
                _ => {}
            }
        } else if y == target_year {
            kept.push(r);
        }
    }
    (kept, true)
}

pub async fn lookup_media(
    query: &str,
    media_type: &str,
    limit: usize,
    timeout_secs: f64,
    year: Option<i64>,
) -> Value {
    use crate::search::query::{squash, MediaHint, ParsedQuery};

    let q = query.trim();
    let keys = keys_configured();
    let mut mt = media_type.trim().to_lowercase();
    if mt == "series" || mt == "show" || mt == "shows" {
        mt = "tv".to_string();
    }
    if !["movie", "tv", "book", "game", "all"].contains(&mt.as_str()) {
        mt = "all".to_string();
    }

    let empty = |mt: &str| {
        json!({
            "query": q,
            "type": mt,
            "total_found": 0,
            "results": [],
            "keys_configured": keys_configured(),
        })
    };
    if q.is_empty() {
        return empty(&mt);
    }

    // "mr nobody 2009 movie" -> title "mr nobody", year 2009, type movie.
    let parsed = ParsedQuery::parse(q);
    let year = year.or(parsed.year);
    if mt == "all" {
        match parsed.hint {
            Some(MediaHint::Movie) => mt = "movie".to_string(),
            Some(MediaHint::Tv) => mt = "tv".to_string(),
            _ => {}
        }
    }
    let title_q = parsed.title.clone();

    let Ok(client) = crate::net::client_builder(timeout_secs.max(5.0))
        .user_agent("evaTorrent/1.1 (Discover metadata lookup)")
        .build()
    else {
        return empty(&mt);
    };

    let per = 8usize;
    let mut futs: Vec<futures::future::BoxFuture<'_, Vec<Value>>> = Vec::new();
    // Order matters: earlier sources win when the same title is merged.
    if mt == "movie" || mt == "tv" || mt == "all" {
        futs.push(Box::pin(search_tmdb(&client, &title_q, &mt, year, per)));
    }
    if mt == "movie" || mt == "all" {
        futs.push(Box::pin(search_yts(&client, &title_q, 6)));
    }
    if mt == "tv" || mt == "all" {
        futs.push(Box::pin(search_tvmaze(&client, &title_q, 6)));
    }
    if mt == "movie" || mt == "tv" || mt == "all" || mt == "game" {
        let imdb_q = match year {
            Some(y) => format!("{} {}", title_q, y),
            None => title_q.clone(),
        };
        let mt_c = mt.clone();
        let c = &client;
        let tq = title_q.clone();
        futs.push(Box::pin(async move {
            let mut v = search_imdb(c, &imdb_q, &mt_c, per).await;
            if v.is_empty() && imdb_q != tq {
                v = search_imdb(c, &tq, &mt_c, per).await;
            }
            v
        }));
    }
    if mt == "book" || mt == "all" {
        futs.push(Box::pin(search_openlibrary(&client, &title_q, 6)));
    }
    if mt == "game" || mt == "all" {
        futs.push(Box::pin(search_steam(&client, &title_q, 6)));
    }

    let deadline = Duration::from_secs_f64(timeout_secs.clamp(5.0, 30.0));
    let lists = join_all(
        futs.into_iter()
            .map(|f| async move { tokio::time::timeout(deadline, f).await.unwrap_or_default() }),
    )
    .await;

    // Merge the same title from different sources (same type, same squashed
    // title, years within one of each other).
    let mut merged: Vec<Value> = Vec::new();
    for list in lists {
        for item in list {
            let t = item
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let sq = squash(item.get("title").and_then(|v| v.as_str()).unwrap_or(""));
            let y = item.get("year").and_then(|v| v.as_i64());
            let existing = merged.iter_mut().find(|m| {
                m.get("type").and_then(|v| v.as_str()) == Some(t.as_str())
                    && squash(m.get("title").and_then(|v| v.as_str()).unwrap_or("")) == sq
                    && match (m.get("year").and_then(|v| v.as_i64()), y) {
                        (Some(a), Some(b)) => (a - b).abs() <= 1,
                        _ => true,
                    }
            });
            match existing {
                Some(m) => merge_into(m, &item),
                None => {
                    let mut item = item;
                    if let Some(p) = item.get("provider").cloned() {
                        item["sources"] = json!([p]);
                    }
                    merged.push(item);
                }
            }
        }
    }

    let (mut filtered, year_applied) = apply_year_filter(merged.clone(), year);
    if year_applied && filtered.is_empty() {
        // Release years differ between sources (festival vs. theatrical); allow ±1.
        filtered = merged
            .into_iter()
            .filter(|r| {
                r.get("year")
                    .and_then(|v| v.as_i64())
                    .zip(year)
                    .map(|(a, b)| (a - b).abs() <= 1)
                    .unwrap_or(false)
            })
            .collect();
    }

    // Rank: title match, then movies/TV before games/books, then popularity.
    let title_parsed = ParsedQuery::parse(&title_q);
    let q_sq = squash(&title_q);
    let score = |v: &Value| -> f64 {
        let t = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
        let mut s = if squash(t) == q_sq {
            1.0
        } else {
            let rel = title_parsed.relevance(t);
            // Penalise long titles that merely contain the query words.
            let extra = crate::search::query::tokens(t).len() as f64
                - crate::search::query::tokens(&title_q).len() as f64;
            rel * 0.9 - (extra.max(0.0) * 0.03).min(0.2)
        };
        if let (Some(want), Some(y)) = (year, v.get("year").and_then(|x| x.as_i64())) {
            if want == y {
                s += 0.05;
            }
        }
        s += match v.get("type").and_then(|x| x.as_str()) {
            Some("movie") | Some("tv") => 0.1,
            Some("game") => 0.05,
            _ => 0.0,
        };
        let n_sources = v
            .get("sources")
            .and_then(|x| x.as_array())
            .map(|a| a.len())
            .unwrap_or(1);
        s += 0.02 * (n_sources.saturating_sub(1)) as f64;
        s
    };
    // When something matches the title well, drop loosely related extras
    // ("Nobody", "Nobody Knows" for "mr nobody"). Typos keep everything.
    let rel_of =
        |v: &Value| title_parsed.relevance(v.get("title").and_then(|x| x.as_str()).unwrap_or(""));
    if filtered.iter().any(|v| rel_of(v) >= 0.85) {
        filtered.retain(|v| rel_of(v) >= 0.6);
    }
    filtered.sort_by(|a, b| {
        score(b)
            .partial_cmp(&score(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let total_found = filtered.len();
    let results: Vec<Value> = filtered.into_iter().take(limit).collect();

    json!({
        "query": q,
        "interpreted_as": match year { Some(y) => format!("{} ({})", title_q, y), None => title_q.clone() },
        "type": mt,
        "year": year,
        "year_filter_applied": year_applied,
        "total_found": total_found,
        "returned": results.len(),
        "keys_configured": keys,
        "results": results,
    })
}
