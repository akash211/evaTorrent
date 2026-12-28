//! Agent API: lets an AI agent (or any script) holding an API token search for
//! a movie or series and start a download into the server's download folder.
//!
//! Tokens look like `eva_<40 hex>`. Only their SHA-256 hash is stored. A token
//! can call the `/api/agent/*` endpoints and nothing else: it cannot delete
//! torrents or files, change settings, or manage tokens.
//!
//! Token management (`/api/tokens`) needs the admin's signed-in browser session.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use axum::{
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
    Json, Router,
};
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tracing::info;

use crate::search::base::build_magnet;
use crate::web::app::{api_err, AppState};

pub const TOKEN_PREFIX: &str = "eva_";

type ApiResult = Result<Json<Value>, (StatusCode, Json<Value>)>;

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.trim().as_bytes()))
}

fn new_token() -> String {
    let mut bytes = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut bytes);
    format!("{}{}", TOKEN_PREFIX, hex::encode(bytes))
}

/// Magnets from recent agent searches, so the agent can download by
/// `info_hash` alone and the torrent keeps its proper name and trackers.
fn recent_magnets() -> &'static Arc<Mutex<HashMap<String, (String, String)>>> {
    static M: OnceLock<Arc<Mutex<HashMap<String, (String, String)>>>> = OnceLock::new();
    M.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

fn remember(results: &[Value]) {
    if let Ok(mut m) = recent_magnets().lock() {
        if m.len() > 2000 {
            m.clear();
        }
        for r in results {
            let (Some(h), Some(mag)) = (
                r.get("info_hash").and_then(|v| v.as_str()),
                r.get("magnet_uri").and_then(|v| v.as_str()),
            ) else {
                continue;
            };
            let title = r.get("title").and_then(|v| v.as_str()).unwrap_or("");
            m.insert(h.to_lowercase(), (mag.to_string(), title.to_string()));
        }
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/agent", get(agent_help))
        .route("/api/agent/search", get(agent_search))
        .route("/api/agent/discover", get(agent_discover))
        .route("/api/agent/download", post(agent_download))
        .route("/api/agent/torrents", get(agent_torrents))
        .route("/api/agent/torrents/:info_hash", get(agent_torrent))
        .route("/api/tokens", get(list_tokens).post(create_token))
        .route("/api/tokens/:id", delete(revoke_token))
}

// -----------------------------------------------------------------------------
// Self-describing help, so an agent can discover the API with one call.
// -----------------------------------------------------------------------------

async fn agent_help(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let _ = state.require_agent(&headers)?;
    Ok(Json(json!({
        "name": "evaTorrent agent API",
        "version": crate::VERSION,
        "auth": "Send 'Authorization: Bearer <token>' on every request.",
        "download_dir": state.engine_manager.download_dir.display().to_string(),
        "workflow": [
            "1. GET /api/agent/search?q=<title and year or SxxEyy>&category=movies|series|all  -> ranked results",
            "2. POST /api/agent/download {\"info_hash\": \"<from search>\"}  (or {\"query\": \"...\"} to auto-pick the best match, or {\"magnet\": \"magnet:?...\"})",
            "3. GET /api/agent/torrents/<info_hash>  -> progress, speed, ETA, status",
        ],
        "endpoints": {
            "GET /api/agent/search": {
                "q": "required. e.g. 'Mr Nobody 2009', 'The Bear S03E04', 'Law and Order SVU season 2'",
                "category": "optional: all (default), movies, series, software, games, books",
                "limit": "optional, default 10, max 50",
            },
            "GET /api/agent/discover": {
                "q": "required. Identify a title first: returns name, year, type, overview, IMDb link",
                "type": "optional: all, movie, tv, book, game",
                "year": "optional",
            },
            "POST /api/agent/download": {
                "info_hash": "40-char hash from /api/agent/search (preferred)",
                "magnet": "or a magnet link",
                "query": "or a free-text query: searches and downloads the best-ranked result with seeders",
                "category": "optional, used with query",
                "sequential": "optional bool: download in order so playback can start early",
            },
            "GET /api/agent/torrents": "status of all torrents",
            "GET /api/agent/torrents/{info_hash}": "status of one torrent",
        },
        "tips": [
            "Include the release year for movies and SxxEyy / 'season N' for series; it sharply improves the match.",
            "Prefer results with more seeders. 'size' tells you roughly the quality (1-3 GB is a typical 1080p movie).",
            "This token cannot delete anything; ask the owner to remove downloads in the web UI.",
        ],
    })))
}

// -----------------------------------------------------------------------------
// Search
// -----------------------------------------------------------------------------

#[derive(Deserialize)]
struct AgentSearchQuery {
    q: String,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

fn slim_result(r: &Value) -> Value {
    json!({
        "info_hash": r.get("info_hash"),
        "title": r.get("title"),
        "size": r.get("size_formatted"),
        "size_bytes": r.get("size_bytes"),
        "seeders": r.get("seeders"),
        "leechers": r.get("leechers"),
        "category": r.get("category"),
        "source": r.get("provider"),
        "added_date": r.get("added_date"),
    })
}

async fn run_search(state: &AppState, q: &str, category: &str) -> Value {
    state
        .search_service
        .search(q, category, true, 50, 25.0, false, false, false)
        .await
}

async fn agent_search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(sq): Query<AgentSearchQuery>,
) -> ApiResult {
    let who = state.require_agent(&headers)?;
    let q = sq.q.trim();
    if q.is_empty() {
        return Err(api_err(StatusCode::BAD_REQUEST, "q is required"));
    }
    let category = sq.category.as_deref().unwrap_or("all");
    let limit = sq.limit.unwrap_or(10).clamp(1, 50);
    info!("[AGENT] {} search q={:?} category={}", who, q, category);
    let res = run_search(&state, q, category).await;
    let results: Vec<Value> = res
        .get("results")
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();
    remember(&results);
    Ok(Json(json!({
        "query": q,
        "interpreted_as": res.get("interpreted_as"),
        "suggestion": res.get("suggestion"),
        "total_found": res.get("total_found"),
        "results": results.iter().take(limit).map(slim_result).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
struct AgentDiscoverQuery {
    q: String,
    #[serde(rename = "type", default)]
    media_type: Option<String>,
    year: Option<i64>,
}

async fn agent_discover(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(dq): Query<AgentDiscoverQuery>,
) -> ApiResult {
    let who = state.require_agent(&headers)?;
    info!("[AGENT] {} discover q={:?}", who, dq.q);
    let data = crate::metadata::lookup_media(
        &dq.q,
        dq.media_type.as_deref().unwrap_or("all"),
        6,
        20.0,
        dq.year,
    )
    .await;
    let slim: Vec<Value> = data
        .get("results")
        .and_then(|r| r.as_array())
        .map(|a| {
            a.iter()
                .map(|r| {
                    json!({
                        "type": r.get("type"),
                        "title": r.get("title"),
                        "year": r.get("year"),
                        "year_end": r.get("year_end"),
                        "overview": r.get("overview"),
                        "imdb_url": r.get("imdb_url"),
                        "rating": r.get("imdb_rating").filter(|v| !v.is_null()).or_else(|| r.get("tmdb_rating")),
                        "search_hint": match (r.get("type").and_then(|v| v.as_str()), r.get("year").and_then(|v| v.as_i64())) {
                            (Some("movie"), Some(y)) => format!("{} {}", r.get("title").and_then(|v| v.as_str()).unwrap_or(""), y),
                            _ => r.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Json(json!({
        "query": dq.q,
        "interpreted_as": data.get("interpreted_as"),
        "results": slim,
    })))
}

// -----------------------------------------------------------------------------
// Download
// -----------------------------------------------------------------------------

#[derive(Deserialize)]
struct AgentDownloadRequest {
    #[serde(default)]
    info_hash: Option<String>,
    #[serde(default)]
    magnet: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    sequential: bool,
}

fn is_hash(s: &str) -> bool {
    s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit())
}

async fn agent_download(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AgentDownloadRequest>,
) -> ApiResult {
    let who = state.require_agent(&headers)?;

    let mut picked: Option<Value> = None;
    let (magnet, label) = if let Some(m) = req
        .magnet
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        if !m.starts_with("magnet:?") {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "magnet must start with 'magnet:?'",
            ));
        }
        (m.to_string(), "magnet".to_string())
    } else if let Some(h) = req
        .info_hash
        .as_deref()
        .map(|h| h.trim().to_lowercase())
        .filter(|h| !h.is_empty())
    {
        if !is_hash(&h) {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "info_hash must be 40 hex characters",
            ));
        }
        let known = recent_magnets()
            .lock()
            .ok()
            .and_then(|m| m.get(&h).cloned());
        match known {
            Some((mag, title)) => (mag, title),
            None => (build_magnet(&h, &h), h.clone()),
        }
    } else if let Some(q) = req
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        let category = req.category.as_deref().unwrap_or("all");
        let res = run_search(&state, q, category).await;
        let results: Vec<Value> = res
            .get("results")
            .and_then(|r| r.as_array())
            .cloned()
            .unwrap_or_default();
        remember(&results);
        // Results are already ranked by title match, then health.
        let Some(best) = results
            .iter()
            .find(|r| r.get("seeders").and_then(|s| s.as_u64()).unwrap_or(0) > 0)
            .cloned()
        else {
            return Err(api_err(
                StatusCode::NOT_FOUND,
                format!("No torrent with seeders found for '{}'. Try adding the year, or check the title with /api/agent/discover.", q),
            ));
        };
        let mag = best
            .get("magnet_uri")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = best
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        picked = Some(slim_result(&best));
        (mag, title)
    } else {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "Send one of: info_hash, magnet, or query",
        ));
    };

    info!("[AGENT] {} download {:?}", who, label);
    let session = state
        .engine_manager
        .add_torrent_or_url(&magnet, None)
        .await
        .map_err(|e| api_err(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    if req.sequential {
        session.set_sequential(true);
    }
    Ok(Json(json!({
        "started": true,
        "info_hash": session.torrent.info_hash_hex,
        "name": session.torrent.name,
        "picked": picked,
        "download_dir": state.engine_manager.download_dir.display().to_string(),
        "status_url": format!("/api/agent/torrents/{}", session.torrent.info_hash_hex),
    })))
}

// -----------------------------------------------------------------------------
// Status
// -----------------------------------------------------------------------------

fn slim_status(t: &Value) -> Value {
    json!({
        "info_hash": t.get("info_hash"),
        "name": t.get("name"),
        "status": t.get("status"),
        "progress_percent": t.get("progress"),
        "total_size": t.get("total_size"),
        "downloaded": t.get("downloaded"),
        "download_speed_bps": t.get("download_speed"),
        "eta_seconds": t.get("eta"),
        "peers_connected": t.get("peers_connected"),
        "error": t.get("error_message"),
        "files_moved": t.get("files_moved").and_then(|v| v.as_bool()).unwrap_or(false),
    })
}

async fn agent_torrents(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let _ = state.require_agent(&headers)?;
    let list: Vec<Value> = state
        .engine_manager
        .get_swarm_snapshot()
        .iter()
        .map(slim_status)
        .collect();
    Ok(Json(json!({ "torrents": list })))
}

async fn agent_torrent(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(info_hash): AxumPath<String>,
) -> ApiResult {
    let _ = state.require_agent(&headers)?;
    let h = info_hash.trim().to_lowercase();
    state
        .engine_manager
        .get_swarm_snapshot()
        .iter()
        .find(|t| {
            t.get("info_hash")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case(&h))
                .unwrap_or(false)
        })
        .map(|t| Json(slim_status(t)))
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, "Torrent not found"))
}

// -----------------------------------------------------------------------------
// Token management (browser session of the admin only)
// -----------------------------------------------------------------------------

async fn list_tokens(State(state): State<AppState>, headers: HeaderMap) -> ApiResult {
    let _ = state.require_admin(&headers)?;
    Ok(Json(json!({
        "tokens": state.database.list_api_tokens(),
        "download_dir": state.engine_manager.download_dir.display().to_string(),
    })))
}

#[derive(Deserialize)]
struct CreateTokenRequest {
    name: String,
}

async fn create_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateTokenRequest>,
) -> ApiResult {
    let user = state.require_admin(&headers)?;
    let name: String = req.name.trim().chars().take(60).collect();
    if name.is_empty() {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "Give the token a name, e.g. 'Claude agent'",
        ));
    }
    let token = new_token();
    let prefix: String = token.chars().take(TOKEN_PREFIX.len() + 6).collect();
    let id = state
        .database
        .create_api_token(&name, &hash_token(&token), &prefix, &user)
        .ok_or_else(|| api_err(StatusCode::INTERNAL_SERVER_ERROR, "Could not save token"))?;
    info!(
        "[AUTH] user={} created API token id={} name={:?}",
        user, id, name
    );
    Ok(Json(json!({
        "id": id,
        "name": name,
        "token": token,
        "prefix": prefix,
        "note": "Copy this token now; it is not shown again.",
    })))
}

async fn revoke_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> ApiResult {
    let user = state.require_admin(&headers)?;
    if !state.database.revoke_api_token(id) {
        return Err(api_err(
            StatusCode::NOT_FOUND,
            "Token not found or already revoked",
        ));
    }
    info!("[AUTH] user={} revoked API token id={}", user, id);
    Ok(Json(json!({ "success": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_prefixed_random_and_hashed() {
        let a = new_token();
        let b = new_token();
        assert!(a.starts_with(TOKEN_PREFIX));
        assert_eq!(a.len(), TOKEN_PREFIX.len() + 40);
        assert_ne!(a, b);
        assert_eq!(hash_token(&a), hash_token(&format!(" {} ", a)));
        assert_ne!(hash_token(&a), hash_token(&b));
    }
}
