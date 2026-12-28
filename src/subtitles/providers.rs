//! Keyless and keyed English subtitle providers (YifySubtitles & OpenSubtitles).

use std::collections::HashSet;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::torrent::urlencoding_encode;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleResult {
    pub id: String,
    pub title: String,
    pub language: String,
    pub release: String,
    pub rating: f64,
    pub downloads: u64,
    pub provider: String,
    pub download_url: String,
    pub detail_url: String,
}

const YIFY_BASES: &[&str] = &["https://yifysubtitles.ch", "https://yifysubtitles.org"];

#[derive(Deserialize)]
struct YifyAjaxHit {
    #[serde(default)]
    movie: String,
    #[serde(default)]
    imdb: String,
}

/// YifySubtitles search.
///
/// The legacy server-rendered `/search?q=` page is gone (results now load via
/// JS), so the primary flow is:
/// 1. `GET {base}/ajax/search/?mov=<q>` → JSON `[{movie, imdb}]`
/// 2. `GET {base}/movie-imdb/<imdb>` → rows with `sub-lang">English` + `/subtitles/<slug>` links
/// 3. `GET {base}/subtitles/<slug>` → `/subtitle/<...>.zip` download link
///
/// The old two-step parse is kept as a fallback for mirrors that still
/// render results server-side.
pub async fn search_yify(
    client: &reqwest::Client,
    query: &str,
    limit: usize,
) -> Vec<SubtitleResult> {
    let q = urlencoding_encode(query);
    for &base in YIFY_BASES {
        let results = search_yify_ajax(client, base, &q, limit).await;
        if !results.is_empty() {
            return results;
        }
        let legacy = search_yify_legacy(client, base, &q, limit).await;
        if !legacy.is_empty() {
            return legacy;
        }
    }
    Vec::new()
}

async fn search_yify_ajax(
    client: &reqwest::Client,
    base: &str,
    encoded_query: &str,
    limit: usize,
) -> Vec<SubtitleResult> {
    let mut results = Vec::new();
    let ajax_url = format!("{}/ajax/search/?mov={}", base, encoded_query);
    let Ok(resp) = client
        .get(&ajax_url)
        .header("X-Requested-With", "XMLHttpRequest")
        .header("Referer", format!("{}/", base))
        .send()
        .await
    else {
        return results;
    };
    if !resp.status().is_success() {
        return results;
    }
    let Ok(text) = resp.text().await else {
        return results;
    };
    let hits: Vec<YifyAjaxHit> = serde_json::from_str(&text).unwrap_or_default();

    let mut seen_movies = HashSet::new();
    for hit in hits.iter().take(5) {
        if hit.imdb.is_empty() || !seen_movies.insert(hit.imdb.clone()) {
            continue;
        }
        let detail_url = format!("{}/movie-imdb/{}", base, hit.imdb);
        let Ok(page) = client.get(&detail_url).send().await else {
            continue;
        };
        if !page.status().is_success() {
            continue;
        }
        let Ok(p_html) = page.text().await else {
            continue;
        };
        let title = if hit.movie.trim().is_empty() {
            hit.imdb.clone()
        } else {
            hit.movie.trim().to_string()
        };
        for (sub_path, release) in parse_yify_movie_rows(&p_html) {
            let sub_page_url = format!("{}{}", base, sub_path);
            let Ok(sp_resp) = client.get(&sub_page_url).send().await else {
                continue;
            };
            if !sp_resp.status().is_success() {
                continue;
            }
            let Ok(sp_html) = sp_resp.text().await else {
                continue;
            };
            let Some(zip_path) = parse_yify_zip(&sp_html) else {
                continue;
            };
            let dl = format!("{}{}", base, zip_path);
            results.push(SubtitleResult {
                id: format!("yify:{}", urlencoding_encode(&dl)),
                title: title.clone(),
                language: "en".to_string(),
                release,
                rating: 0.0,
                downloads: 0,
                provider: "yify".to_string(),
                download_url: dl,
                detail_url: sub_page_url,
            });
            if results.len() >= limit {
                return results;
            }
        }
    }
    results
}

/// Parses the new-format movie page: `<tr>` rows whose `sub-lang` is English.
/// Returns `(subtitle page path, release text)` pairs.
fn parse_yify_movie_rows(html: &str) -> Vec<(String, String)> {
    let re_row = Regex::new(r"(?is)<tr[^>]*>(.*?)</tr>").unwrap();
    let re_sub_page = Regex::new(r#"href="(/subtitles/[^"]+)""#).unwrap();
    let re_tags = Regex::new(r"<[^>]+>").unwrap();
    let mut out = Vec::new();
    for row in re_row.captures_iter(html) {
        let body = &row[1];
        if !body.contains("sub-lang\">English") {
            continue;
        }
        let Some(sp) = re_sub_page.captures(body) else {
            continue;
        };
        let release: String = re_tags
            .replace_all(body, " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect();
        out.push((sp[1].to_string(), release));
    }
    out
}

/// Extracts the direct `/subtitle/<...>.zip` href from a subtitle page.
fn parse_yify_zip(html: &str) -> Option<String> {
    let re_zip = Regex::new(r#"href="(/subtitle/[^"]+\.zip)""#).unwrap();
    re_zip.captures(html).map(|cap| cap[1].to_string())
}

async fn search_yify_legacy(
    client: &reqwest::Client,
    base: &str,
    encoded_query: &str,
    limit: usize,
) -> Vec<SubtitleResult> {
    let re_movie = Regex::new(r#"(?is)href="(/movie-imdb/tt\d+)"[^>]*>(.*?)</a>"#).unwrap();
    let re_sub = Regex::new(r#"(?is)href="(/subtitle/[^"]+\.zip)"[^>]*>(.*?)</a>"#).unwrap();
    let re_tags = Regex::new(r"<[^>]+>").unwrap();

    let Ok(resp) = client
        .get(format!("{}/search?q={}", base, encoded_query))
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(html) = resp.text().await else {
        return Vec::new();
    };

    let mut movies = Vec::new();
    for cap in re_movie.captures_iter(&html) {
        let href = cap[1].to_string();
        let title = re_tags.replace_all(&cap[2], "").trim().to_string();
        if !movies.iter().any(|(h, _)| h == &href) {
            movies.push((
                href,
                if title.is_empty() {
                    encoded_query.to_string()
                } else {
                    title
                },
            ));
        }
        if movies.len() >= 5 {
            break;
        }
    }

    let mut results = Vec::new();
    for (href, title) in movies {
        let detail_url = format!("{}{}", base, href);
        let Ok(page) = client.get(&detail_url).send().await else {
            continue;
        };
        if !page.status().is_success() {
            continue;
        }
        let Ok(p_html) = page.text().await else {
            continue;
        };
        for sm in re_sub.captures_iter(&p_html) {
            let row_all = &sm[0];
            if !row_all.to_lowercase().contains("english") {
                continue;
            }
            let dl = format!("{}{}", base, &sm[1]);
            let cell = re_tags.replace_all(&sm[2], " ").trim().to_string();
            results.push(SubtitleResult {
                id: format!("yify:{}", urlencoding_encode(&dl)),
                title: title.clone(),
                language: "en".to_string(),
                release: cell.chars().take(120).collect(),
                rating: 0.0,
                downloads: 0,
                provider: "yify".to_string(),
                download_url: dl,
                detail_url: detail_url.clone(),
            });
            if results.len() >= limit {
                return results;
            }
        }
    }
    results
}

pub async fn search_opensubtitles_org(
    client: &reqwest::Client,
    query: &str,
    limit: usize,
) -> Vec<SubtitleResult> {
    let url = format!(
        "https://www.opensubtitles.org/en/search2/sublanguageid-eng/moviename-{}",
        urlencoding_encode(query)
    );
    let Ok(resp) = client
        .get(&url)
        .header("Accept-Language", "en")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(html) = resp.text().await else {
        return Vec::new();
    };

    let re_row = Regex::new(r#"(?is)href="(/en/subtitles/(\d+)/[^"]*)"[^>]*>(.*?)</a>"#).unwrap();
    let re_tags = Regex::new(r"<[^>]+>").unwrap();

    let mut results = Vec::new();
    for cap in re_row.captures_iter(&html) {
        let detail = format!("https://www.opensubtitles.org{}", &cap[1]);
        let sub_id = &cap[2];
        let title = re_tags.replace_all(&cap[3], "").trim().to_string();
        let dl = format!("https://dl.opensubtitles.org/en/download/sub/{}", sub_id);
        results.push(SubtitleResult {
            id: format!("osorg:{}", sub_id),
            title: if title.is_empty() {
                query.to_string()
            } else {
                title.clone()
            },
            language: "en".to_string(),
            release: title.chars().take(120).collect(),
            rating: 0.0,
            downloads: 0,
            provider: "opensubtitles_org".to_string(),
            download_url: dl,
            detail_url: detail,
        });
        if results.len() >= limit {
            break;
        }
    }
    results
}

/// Stands before the number of a file in our results, see `download_address`.
const OPENSUBTITLES_COM_FILE: &str = "https://api.opensubtitles.com/api/v1/download/";

/// The title names the film or episode. The release alone, "1080p.AMZN.WEB-DL" for example, does
/// not say which one a subtitle is for.
fn from_opensubtitles_com(item: &serde_json::Value) -> SubtitleResult {
    let attrs = &item["attributes"];
    let film = &attrs["feature_details"];
    let text = |value: &serde_json::Value| value.as_str().unwrap_or("").trim().to_string();
    let release = text(&attrs["release"]);
    let name = text(&film["title"]);
    let show = text(&film["parent_title"]);
    let numbers = (
        film["season_number"].as_u64(),
        film["episode_number"].as_u64(),
    );
    let title = match (numbers, film["year"].as_u64()) {
        _ if name.is_empty() => release.clone(),
        ((Some(season), Some(episode)), _) => {
            format!("{show} S{season:02}E{episode:02} {name}")
        }
        (_, Some(year)) => format!("{name} ({year})"),
        _ => name,
    };
    let detail_url = text(&attrs["url"]);
    SubtitleResult {
        id: format!("oscom:{}", text(&item["id"])),
        title,
        language: "en".to_string(),
        release: release.chars().take(120).collect(),
        rating: attrs["ratings"].as_f64().unwrap_or(0.0),
        downloads: attrs["download_count"].as_u64().unwrap_or(0),
        provider: "opensubtitles_com".to_string(),
        download_url: match attrs["files"][0]["file_id"].as_u64() {
            Some(id) => format!("{OPENSUBTITLES_COM_FILE}{id}"),
            None => detail_url.clone(),
        },
        detail_url,
    }
}

/// What to ask OpenSubtitles.com for a film or an episode. Sorted and in small letters, because
/// the site answers everything else with a detour.
fn opensubtitles_com_search(query: &str, episode: Option<(u32, u32)>) -> Vec<(&str, String)> {
    let mut wanted = vec![
        ("foreign_parts_only", "exclude".to_string()),
        ("languages", "en".to_string()),
        ("order_by", "download_count".to_string()),
        ("order_direction", "desc".to_string()),
        ("query", query.to_lowercase()),
    ];
    if let Some((season, episode)) = episode {
        wanted.push(("episode_number", episode.to_string()));
        wanted.push(("season_number", season.to_string()));
    }
    wanted.sort();
    wanted
}

/// The site wants the key, and the name and version of the app, with every request.
fn opensubtitles_com(request: reqwest::RequestBuilder, api_key: &str) -> reqwest::RequestBuilder {
    request
        .header("Api-Key", api_key)
        .header("Accept", "application/json")
        .header(
            "User-Agent",
            concat!("evaTorrent v", env!("CARGO_PKG_VERSION")),
        )
}

fn opensubtitles_com_key() -> String {
    let key = std::env::var("OPENSUBTITLES_API_KEY").unwrap_or_default();
    key.trim().to_string()
}

/// Search with the key of OpenSubtitles.com; without one this site is left out.
pub async fn search_opensubtitles_com(
    client: &reqwest::Client,
    query: &str,
    episode: Option<(u32, u32)>,
    limit: usize,
) -> Vec<SubtitleResult> {
    let api_key = opensubtitles_com_key();
    if api_key.is_empty() {
        return Vec::new();
    }
    let request = client
        .get("https://api.opensubtitles.com/api/v1/subtitles")
        .query(&opensubtitles_com_search(query, episode));
    let Ok(answer) = opensubtitles_com(request, &api_key).send().await else {
        return Vec::new();
    };
    let answer: serde_json::Value = answer.json().await.unwrap_or_default();
    let found = answer["data"].as_array().cloned().unwrap_or_default();
    found
        .iter()
        .take(limit)
        .map(from_opensubtitles_com)
        .collect()
}

/// Where a result can be fetched. OpenSubtitles.com makes a link for every single download, and
/// each one counts for the limit per day. The addresses of the other sites work as they are.
pub async fn download_address(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let file_id = url.strip_prefix(OPENSUBTITLES_COM_FILE);
    let Some(file_id) = file_id.and_then(|id| id.parse().ok()) else {
        return Ok(url.to_string());
    };
    let answer = opensubtitles_com_link(client, &opensubtitles_com_key(), file_id)
        .send()
        .await
        .map_err(|e| format!("OpenSubtitles.com does not answer: {e}"))?;
    link_in(&answer.json().await.unwrap_or_default())
}

fn opensubtitles_com_link(
    client: &reqwest::Client,
    api_key: &str,
    file_id: u64,
) -> reqwest::RequestBuilder {
    let request = client.post("https://api.opensubtitles.com/api/v1/download");
    opensubtitles_com(request, api_key)
        .json(&serde_json::json!({"file_id": file_id, "sub_format": "srt"}))
}

fn link_in(answer: &serde_json::Value) -> Result<String, String> {
    match (answer["link"].as_str(), answer["message"].as_str()) {
        (Some(link), _) if link.starts_with("https://") => Ok(link.to_string()),
        (_, Some(reason)) => Err(format!("OpenSubtitles.com: {}", reason.trim())),
        _ => Err("OpenSubtitles.com gave no link for this subtitle.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixtures captured from the live site (Oct 2026): the legacy
    // server-rendered `/search?q=` page is gone, results are AJAX + rows.
    const AJAX_JSON: &str = r#"[{"movie":"Knock Knock 2015","imdb":"tt3605418"}]"#;

    #[test]
    fn a_result_says_which_film_or_episode_it_is_for() {
        // As the site answered in December 2026. The release alone does not name the film.
        let film = serde_json::json!({"id": "7", "attributes": {
            "release": "1080p.AMZN.WEB-DL.DDP5.1.H.264-CMRG", "download_count": 149188, "ratings": 8.5,
            "url": "https://www.opensubtitles.com/en/subtitles/7", "files": [{"file_id": 42}],
            "feature_details": {"feature_type": "Movie", "title": "DC League of Super-Pets",
                "year": 2022, "parent_title": null, "season_number": null, "episode_number": null}}});
        let result = from_opensubtitles_com(&film);
        assert_eq!(result.title, "DC League of Super-Pets (2022)");
        assert_eq!(result.release, "1080p.AMZN.WEB-DL.DDP5.1.H.264-CMRG");
        assert_eq!(result.downloads, 149188);
        assert_eq!(
            result.download_url,
            "https://api.opensubtitles.com/api/v1/download/42"
        );
        let episode = serde_json::json!({"id": "8", "attributes": {
            "release": "The.Bear.S03E04.1080p", "files": [{"file_id": 43}],
            "feature_details": {"feature_type": "Episode", "title": "Violet", "year": 2024,
                "parent_title": "The Bear", "season_number": 3, "episode_number": 4}}});
        let result = from_opensubtitles_com(&episode);
        assert_eq!(result.title, "The Bear S03E04 Violet");
    }

    #[test]
    fn the_search_leaves_out_subtitles_for_a_few_foreign_lines_only() {
        // Such a file has three lines for a whole film, and it is often the most downloaded one.
        assert_eq!(
            opensubtitles_com_search("The Bear", Some((3, 4))),
            [
                // Sorted and in small letters: anything else is answered with a detour.
                ("episode_number", "4".to_string()),
                ("foreign_parts_only", "exclude".to_string()),
                ("languages", "en".to_string()),
                ("order_by", "download_count".to_string()),
                ("order_direction", "desc".to_string()),
                ("query", "the bear".to_string()),
                ("season_number", "3".to_string()),
            ]
        );
        let film = opensubtitles_com_search("Khufiya", None);
        assert!(!film.iter().any(|(name, _)| name.ends_with("_number")));
    }

    #[test]
    fn a_file_is_asked_for_at_the_address_that_the_site_has() {
        let request = opensubtitles_com_link(&reqwest::Client::new(), "the key", 8339632)
            .build()
            .unwrap();
        assert_eq!(request.method(), "POST");
        assert_eq!(
            request.url().as_str(),
            "https://api.opensubtitles.com/api/v1/download"
        );
        assert_eq!(request.headers()["Api-Key"], "the key");
        let body = request.body().unwrap().as_bytes().unwrap();
        let body: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"file_id": 8339632, "sub_format": "srt"})
        );
    }

    #[test]
    fn the_answer_has_the_link_or_says_why_not() {
        let link = "https://www.opensubtitles.com/download/ABC/subfile/film.srt";
        let answer = serde_json::json!({"link": link, "requests": 1, "remaining": 99});
        assert_eq!(link_in(&answer), Ok(link.to_string()));
        let answer = serde_json::json!({"requests": 101, "remaining": -1,
            "message": "You have downloaded your allowed 100 subtitles for 24h."});
        assert_eq!(
            link_in(&answer).unwrap_err(),
            "OpenSubtitles.com: You have downloaded your allowed 100 subtitles for 24h."
        );
        assert_eq!(
            link_in(&serde_json::Value::Null).unwrap_err(),
            "OpenSubtitles.com gave no link for this subtitle."
        );
    }

    const MOVIE_ROW: &str = r#"<tr data-id="242360">
        <td class="rating-cell"><span class="label label-success">1</span></td>
        <td class="flag-cell"><span class="flag flag-gb"></span><span class="sub-lang">English</span></td>
        <td><a href="/subtitles/knock-knock-2015-english-yify-242360"><span class="text-muted">subtitle</span> Knock Knock</a></td>
        </tr>
        <tr data-id="242361">
        <td class="flag-cell"><span class="flag flag-fr"></span><span class="sub-lang">French</span></td>
        <td><a href="/subtitles/knock-knock-2015-french-yify-242361">Knock Knock</a></td>
        </tr>"#;

    const SUB_PAGE: &str = r#"<a class="btn-icon download-subtitle" href="/subtitle/knock-knock-2015-english-yify-242360.zip"><span class="title">DOWNLOAD SUBTITLE</span></a>"#;

    #[test]
    fn ajax_hits_parse() {
        let hits: Vec<YifyAjaxHit> = serde_json::from_str(AJAX_JSON).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].imdb, "tt3605418");
        assert_eq!(hits[0].movie, "Knock Knock 2015");
    }

    #[test]
    fn movie_rows_keep_english_only() {
        let rows = parse_yify_movie_rows(MOVIE_ROW);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "/subtitles/knock-knock-2015-english-yify-242360");
        assert!(rows[0].1.contains("Knock Knock"));
    }

    #[test]
    fn subtitle_page_zip_extracts() {
        assert_eq!(
            parse_yify_zip(SUB_PAGE).as_deref(),
            Some("/subtitle/knock-knock-2015-english-yify-242360.zip")
        );
    }
}
