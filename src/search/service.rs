//! Coordinating `SearchService` managing parallel indexer queries, Hindi/English audio filters,
//! spelling variation fallbacks, health score ranking, and persistent caching.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::{NaiveDate, NaiveDateTime, Utc};
use futures::future::join_all;
use regex::Regex;
use serde_json::{json, Value};

use crate::search::base::{SearchCategory, SearchProvider, SearchResult};
use crate::search::cache::SearchCacheManager;
use crate::search::health::compute_health_score;
use crate::search::providers::{
    BitSearchProvider, KnabenSearchProvider, PirateBaySearchProvider, TorrentsCsvSearchProvider,
    YtsSearchProvider,
};
use crate::search::query::{squash, ParsedQuery};

/// Adult releases leak in through general-category indexes; hide them.
pub fn is_adult(title: &str, category: &str) -> bool {
    static R: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = R.get_or_init(|| {
        Regex::new(r"(?i)\b(xxx|porn\w*|onlyfans|brazzers|bangbros|naughty ?america|realitykings|blacked|tushy|vixen\.com|pornhub|cock|pussy|anal sex|milf|hentai|jav)\b").unwrap()
    });
    let c = category.to_lowercase();
    c.contains("xxx") || c.contains("porn") || c.contains("adult") || re.is_match(title)
}

/// A result at or above this relevance is treated as a real match.
const RELEVANT: f64 = 0.75;

const HINDI_PATTERNS: &[&str] = &[
    "hindi",
    "hindi dubbed",
    "hindi-dubbed",
    "dual audio",
    "dual-audio",
    "hindi english",
    "hindi-english",
    "bollywood",
    "hindi hd",
    "hindi esub",
    "hindi-dd",
    "hindi cam",
    "hindi hdts",
];

pub fn is_hindi_title(title: &str) -> bool {
    let t = title.to_lowercase();
    HINDI_PATTERNS.iter().any(|p| t.contains(p))
}

pub fn is_dual_audio_title(title: &str) -> bool {
    let t = title.to_lowercase();
    t.contains("dual") && t.contains("audio")
}

pub fn apply_audio_language_filter(
    results: Vec<SearchResult>,
    hindi: bool,
    english: bool,
) -> (Vec<SearchResult>, bool) {
    if !hindi && !english {
        return (results, false);
    }
    if hindi && english {
        let mut dual = Vec::new();
        let mut hindi_only = Vec::new();
        let mut rest = Vec::new();
        for r in results {
            if is_dual_audio_title(&r.title) {
                dual.push(r);
            } else if is_hindi_title(&r.title) {
                hindi_only.push(r);
            } else {
                rest.push(r);
            }
        }
        dual.extend(hindi_only);
        dual.extend(rest);
        return (dual, false);
    }
    if hindi {
        let mut kept: Vec<SearchResult> = results
            .into_iter()
            .filter(|r| is_hindi_title(&r.title))
            .collect();
        kept.sort_by_key(|r| if is_dual_audio_title(&r.title) { 0 } else { 1 });
        return (kept, true);
    }
    let kept = results
        .into_iter()
        .filter(|r| !is_hindi_title(&r.title) || is_dual_audio_title(&r.title))
        .collect();
    (kept, true)
}

pub fn get_query_variations(query: &str) -> Vec<String> {
    let mut variations = Vec::new();
    let q_clean = query.trim();

    let swaps = [
        (r"(?i)\btraveller\b", "traveler"),
        (r"(?i)\btravellers\b", "travelers"),
        (r"(?i)\btravelling\b", "traveling"),
        (r"(?i)\btheatre\b", "theater"),
        (r"(?i)\btheatres\b", "theaters"),
        (r"(?i)\bcolour\b", "color"),
        (r"(?i)\bcolours\b", "colors"),
        (r"(?i)\bneighbour\b", "neighbor"),
        (r"(?i)\bneighbours\b", "neighbors"),
        (r"(?i)\bgrey\b", "gray"),
    ];

    let mut cur = q_clean.to_string();
    for (pat, rep) in swaps {
        if let Ok(re) = Regex::new(pat) {
            if re.is_match(&cur) {
                cur = re.replace_all(&cur, rep).into_owned();
                if !cur.eq_ignore_ascii_case(q_clean) && !variations.contains(&cur) {
                    variations.push(cur.clone());
                }
            }
        }
    }

    let re_punct = Regex::new(r#"['":,\-!?_]"#).unwrap();
    let re_ws = Regex::new(r"\s+").unwrap();
    let no_punct = re_ws
        .replace_all(&re_punct.replace_all(q_clean, " "), " ")
        .trim()
        .to_string();
    if !no_punct.eq_ignore_ascii_case(q_clean) && !variations.contains(&no_punct) {
        variations.push(no_punct);
    }

    if q_clean.to_lowercase().starts_with("the ") {
        let without = q_clean[4..].trim().to_string();
        if !without.is_empty() && !variations.contains(&without) {
            variations.push(without);
        }
    } else {
        let with_the = format!("the {}", q_clean);
        if !variations.contains(&with_the) {
            variations.push(with_the);
        }
    }
    variations
}

#[derive(Clone)]
pub struct SearchService {
    providers: Vec<Arc<dyn SearchProvider>>,
    pub cache_manager: Option<SearchCacheManager>,
}

impl SearchService {
    pub fn new(cache_manager: Option<SearchCacheManager>) -> Self {
        let providers: Vec<Arc<dyn SearchProvider>> = vec![
            Arc::new(PirateBaySearchProvider),
            Arc::new(YtsSearchProvider),
            Arc::new(KnabenSearchProvider),
            Arc::new(TorrentsCsvSearchProvider),
            Arc::new(BitSearchProvider),
        ];
        Self {
            providers,
            cache_manager,
        }
    }

    async fn query_providers(
        &self,
        term: &str,
        cat: SearchCategory,
        timeout_secs: f64,
    ) -> Vec<SearchResult> {
        self.query_many(&[term.to_string()], cat, timeout_secs)
            .await
    }

    /// Query every provider with every term in parallel. A slow or blocked
    /// provider is cut off at `timeout_secs` instead of stalling the search.
    async fn query_many(
        &self,
        terms: &[String],
        cat: SearchCategory,
        timeout_secs: f64,
    ) -> Vec<SearchResult> {
        let deadline = std::time::Duration::from_secs_f64(timeout_secs.clamp(3.0, 25.0));
        let mut futs = Vec::new();
        for term in terms {
            for p in &self.providers {
                let prov = Arc::clone(p);
                let q = term.clone();
                futs.push(async move {
                    let t0 = std::time::Instant::now();
                    let res = tokio::time::timeout(
                        deadline,
                        prov.search(&q, cat, deadline.as_secs_f64()),
                    )
                    .await
                    .unwrap_or_default();
                    tracing::debug!(
                        "[SEARCH] provider={} q={:?} results={} in {:.1}s",
                        prov.name(),
                        q,
                        res.len(),
                        t0.elapsed().as_secs_f64()
                    );
                    res
                });
            }
        }
        let lists = join_all(futs).await;
        let mut out: Vec<SearchResult> = Vec::new();
        let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for list in lists {
            for item in list {
                let h = item.info_hash.to_lowercase();
                match index.get(&h) {
                    Some(&i) => {
                        // Same torrent from several indexes: keep the freshest swarm numbers.
                        let cur = &mut out[i];
                        if item.seeders > cur.seeders {
                            cur.seeders = item.seeders;
                            cur.leechers = item.leechers;
                        }
                        if cur.size_bytes == 0 && item.size_bytes > 0 {
                            cur.size_bytes = item.size_bytes;
                            cur.size_formatted = item.size_formatted.clone();
                        }
                        if cur.added_date.is_empty() {
                            cur.added_date = item.added_date.clone();
                        }
                    }
                    None => {
                        index.insert(h, out.len());
                        out.push(item);
                    }
                }
            }
        }
        out
    }

    fn count_relevant(parsed: &ParsedQuery, results: &[SearchResult]) -> usize {
        results
            .iter()
            .filter(|r| parsed.relevance(&r.title) >= RELEVANT)
            .count()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn search(
        &self,
        query: &str,
        category: &str,
        hide_dead: bool,
        limit: usize,
        timeout_secs: f64,
        refresh: bool,
        hindi: bool,
        english: bool,
    ) -> Value {
        let q = query.trim();
        let cat_enum = SearchCategory::from_str(category);

        if q.is_empty() {
            return json!({
                "query": q,
                "category": cat_enum.as_str(),
                "total_found": 0,
                "returned": 0,
                "fallback_applied": false,
                "suggestion": null,
                "is_cached": false,
                "audio_filter": {"hindi": hindi, "english": english, "applied": false},
                "results": [],
            });
        }

        if !refresh && !(hindi || english) {
            if let Some(ref cm) = self.cache_manager {
                if let Some(cached) = cm.get(q, cat_enum.as_str()) {
                    return cached;
                }
            }
        }

        // Understand the query the way a search engine would: drop intent words
        // ("movie", "download"), pull out the year / SxxEyy, then search both the
        // specific and the plain-title form so indexes that omit years still match.
        let mut parsed = ParsedQuery::parse(q);
        let terms = parsed.index_queries();
        let mut all_results = self.query_many(&terms, cat_enum, timeout_secs).await;
        let mut suggestion_used: Option<String> = None;

        // Few real matches? Ask IMDb what the user probably meant ("the 4oses"
        // -> "The Roses (2025)") and search for that too.
        if Self::count_relevant(&parsed, &all_results) < 3 {
            let lookup = match parsed.year {
                Some(y) => format!("{} {}", parsed.title, y),
                None => parsed.title.clone(),
            };
            if let Some((title, year)) = crate::metadata::service::imdb_best_title(
                &lookup,
                parsed.year,
                timeout_secs.min(8.0),
            )
            .await
            {
                if squash(&title) != squash(&parsed.title)
                    || parsed.year.is_none() && year.is_some()
                {
                    let mut alt_q = title.clone();
                    if let Some(y) = parsed.year.or(year) {
                        alt_q = format!("{} {}", alt_q, y);
                    }
                    if let Some(ep) = &parsed.episode {
                        alt_q = format!("{} {}", title, ep);
                    }
                    let alt = ParsedQuery::parse(&alt_q);
                    let extra = self
                        .query_many(&alt.index_queries(), cat_enum, timeout_secs)
                        .await;
                    let alt_rel = Self::count_relevant(&alt, &extra);
                    if alt_rel > Self::count_relevant(&parsed, &all_results) {
                        if squash(&title) != squash(&parsed.title) {
                            suggestion_used = Some(alt_q.clone());
                            parsed = alt;
                        }
                        let mut seen: HashSet<String> =
                            all_results.iter().map(|r| r.info_hash.clone()).collect();
                        for r in extra {
                            if seen.insert(r.info_hash.clone()) {
                                all_results.push(r);
                            }
                        }
                    }
                }
            }
        }

        if hindi {
            let mut seen_hashes: HashSet<String> = all_results
                .iter()
                .map(|r| r.info_hash.to_lowercase())
                .collect();
            let base = parsed.index_query();
            let extra_terms = vec![format!("{} hindi", base), format!("{} dual audio", base)];
            let extra = self.query_many(&extra_terms, cat_enum, timeout_secs).await;
            for r in extra {
                if seen_hashes.insert(r.info_hash.to_lowercase()) {
                    all_results.push(r);
                }
            }
        }

        if all_results.is_empty() {
            for alt in get_query_variations(&parsed.index_query()) {
                let alt_res = self.query_providers(&alt, cat_enum, timeout_secs).await;
                if !alt_res.is_empty() {
                    all_results = alt_res;
                    suggestion_used = Some(alt);
                    break;
                }
            }
        }

        let today = Utc::now().date_naive();
        for r in &mut all_results {
            if !r.added_date.is_empty() && r.age_days == 0 {
                let d_str = r.added_date.trim();
                let parsed_date = if d_str.len() == 10 {
                    NaiveDate::parse_from_str(d_str, "%Y-%m-%d").ok()
                } else if d_str.len() >= 19 {
                    NaiveDateTime::parse_from_str(&d_str[..19], "%Y-%m-%d %H:%M:%S")
                        .ok()
                        .map(|dt| dt.date())
                } else {
                    None
                };
                if let Some(d) = parsed_date {
                    let days = (today - d).num_days().max(0) as u32;
                    r.age_days = days;
                }
            }
            r.health_score = compute_health_score(r.seeders, r.leechers, r.age_days, r.size_bytes);
        }

        // Rank: how well the title matches first (in coarse tiers so a dead exact
        // match never beats a healthy one by a hair), then swarm health.
        let rel: std::collections::HashMap<String, f64> = all_results
            .iter()
            .map(|r| (r.info_hash.clone(), parsed.relevance(&r.title)))
            .collect();
        let tier = |r: &SearchResult| -> i32 {
            let v = rel.get(&r.info_hash).copied().unwrap_or(0.0);
            if v >= 0.99 {
                3
            } else if v >= 0.85 {
                2
            } else if v >= 0.5 {
                1
            } else {
                0
            }
        };
        all_results.retain(|r| !is_adult(&r.title, &r.category));
        let has_relevant = all_results.iter().any(|r| tier(r) >= 2);
        if has_relevant {
            // Drop clearly unrelated hits (the indexes do loose word matching).
            all_results.retain(|r| tier(r) >= 1);
        }
        all_results.sort_by(|a, b| {
            tier(b)
                .cmp(&tier(a))
                .then_with(|| {
                    b.health_score
                        .partial_cmp(&a.health_score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.seeders.cmp(&a.seeders))
                .then_with(|| b.leechers.cmp(&a.leechers))
        });

        let total_found = all_results.len();
        let mut fallback_applied = false;

        let mut final_results = if hide_dead {
            let healthy: Vec<SearchResult> = all_results
                .iter()
                .filter(|r| r.health_score >= 0.05)
                .cloned()
                .collect();
            if !healthy.is_empty() {
                healthy
            } else {
                fallback_applied = true;
                all_results
            }
        } else {
            all_results
        };

        let mut audio_applied = false;
        if hindi || english {
            let (filtered, applied) = apply_audio_language_filter(final_results, hindi, english);
            final_results = filtered;
            audio_applied = applied;
        }

        final_results.truncate(limit);
        let results_json: Vec<Value> = final_results.iter().map(|r| r.to_dict()).collect();

        if total_found > 0 && !(hindi || english) {
            if let Some(ref cm) = self.cache_manager {
                cm.set(
                    q,
                    cat_enum.as_str(),
                    &results_json,
                    suggestion_used.as_deref(),
                    total_found,
                    fallback_applied,
                );
            }
        }

        json!({
            "query": q,
            "interpreted_as": parsed.index_query(),
            "category": cat_enum.as_str(),
            "total_found": total_found,
            "returned": results_json.len(),
            "fallback_applied": fallback_applied,
            "suggestion": suggestion_used,
            "is_cached": false,
            "audio_filter": {"hindi": hindi, "english": english, "applied": audio_applied},
            "results": results_json,
        })
    }
}
