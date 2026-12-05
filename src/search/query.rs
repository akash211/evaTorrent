//! Query understanding shared by torrent Search and Discover.
//!
//! People type queries the way they would into Google: "mr nobody 2009 movie",
//! "Spider-Man: Brand New Day", "the dark knight full movie download". Torrent
//! indexes match literally, so a stray "movie" or "full" returns nothing. This
//! module splits a query into the title, an optional year, an optional
//! season/episode tag and a media hint, and scores how well a release title
//! matches it.

use regex::Regex;
use std::sync::OnceLock;

/// Words that describe the *intent* rather than the title ("watch ... online",
/// "... full movie download"). They are trimmed from the start and end of the
/// query only, so titles like "Free Guy" or "Full Metal Jacket" survive.
const EDGE_NOISE: &[&str] = &[
    "movie",
    "movies",
    "film",
    "films",
    "full",
    "torrent",
    "torrents",
    "download",
    "downloads",
    "free",
    "watch",
    "online",
    "magnet",
    "magnets",
    "link",
    "links",
    "hd",
    "streaming",
    "stream",
    "series",
    "complete",
    "episodes",
    "dubbed",
    "subtitles",
    "subs",
    "with",
    "english",
];

/// Intent words trimmed from the start of a query ("watch X", "download X").
const LEADING_NOISE: &[&str] = &[
    "watch",
    "download",
    "downloads",
    "torrent",
    "magnet",
    "stream",
    "streaming",
];

/// Words that carry no matching signal on their own.
const STOP_WORDS: &[&str] = &["the", "a", "an", "of", "and", "to", "in", "on", "at", "for"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaHint {
    Movie,
    Tv,
    Game,
    Book,
}

#[derive(Debug, Clone)]
pub struct ParsedQuery {
    /// The query as typed, trimmed.
    pub raw: String,
    /// Title words only (no year, noise or SxxEyy), punctuation normalised.
    pub title: String,
    pub year: Option<i64>,
    /// e.g. "S02E05" or "S02".
    pub episode: Option<String>,
    /// Quality / release tokens the user asked for (1080p, x265, hindi...).
    pub extras: Vec<String>,
    pub hint: Option<MediaHint>,
}

fn re(pat: &'static str, cell: &'static OnceLock<Regex>) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

/// Lower-case, turn punctuation into spaces, squeeze whitespace.
pub fn normalize(text: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let lowered = text.to_lowercase().replace(['\'', '’'], "");
    let r = re(r"[^\p{L}\p{N}]+", &R);
    r.replace_all(&lowered, " ").trim().to_string()
}

/// Normalised and with all spaces removed ("Spider-Man" == "spiderman").
pub fn squash(text: &str) -> String {
    normalize(text).replace(' ', "")
}

pub fn tokens(text: &str) -> Vec<String> {
    normalize(text)
        .split(' ')
        .filter(|t| !t.is_empty())
        .map(|t| t.to_string())
        .collect()
}

fn is_year(tok: &str) -> Option<i64> {
    if tok.len() == 4 {
        if let Ok(y) = tok.parse::<i64>() {
            if (1900..=2099).contains(&y) {
                return Some(y);
            }
        }
    }
    None
}

fn is_quality_token(tok: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(
        r"^(\d{3,4}p|4k|uhd|x264|x265|h264|h265|hevc|av1|bluray|brrip|bdrip|webrip|webdl|hdrip|dvdrip|remux|hdr|10bit|yify|yts|rarbg|hindi|dual|tamil|telugu|multi)$",
        &R,
    );
    r.is_match(tok)
}

impl ParsedQuery {
    pub fn parse(query: &str) -> Self {
        static SE: OnceLock<Regex> = OnceLock::new();
        let raw = query.trim().to_string();
        let toks = tokens(&raw);
        let se_re = re(r"^s(\d{1,2})(e(\d{1,3}))?$", &SE);

        let mut hint = None;
        let mut year = None;
        let mut episode = None;
        let mut extras = Vec::new();
        let mut title_toks: Vec<String> = Vec::new();

        let n = toks.len();
        let mut i = 0;
        while i < n {
            let t = toks[i].as_str();
            // "season 2" / "episode 5"
            if (t == "season" || t == "s") && i + 1 < n && toks[i + 1].parse::<u32>().is_ok() {
                let s: u32 = toks[i + 1].parse().unwrap();
                episode = Some(format!("S{:02}", s));
                hint = Some(MediaHint::Tv);
                i += 2;
                continue;
            }
            if let Some(c) = se_re.captures(t) {
                let s: u32 = c[1].parse().unwrap_or(0);
                episode = Some(match c.get(3) {
                    Some(e) => format!("S{:02}E{:02}", s, e.as_str().parse::<u32>().unwrap_or(0)),
                    None => format!("S{:02}", s),
                });
                hint = Some(MediaHint::Tv);
                i += 1;
                continue;
            }
            // A year anywhere except as the very first word ("2012", "1917" are titles).
            if let Some(y) = is_year(t) {
                if i > 0 && year.is_none() {
                    year = Some(y);
                    i += 1;
                    continue;
                }
            }
            match t {
                "movie" | "movies" | "film" | "films" => hint = hint.or(Some(MediaHint::Movie)),
                "series" | "episodes" => hint = hint.or(Some(MediaHint::Tv)),
                _ => {}
            }
            if is_quality_token(t) {
                extras.push(t.to_string());
            } else {
                title_toks.push(t.to_string());
            }
            i += 1;
        }

        // Trim intent words from both ends ("watch X online", "X full movie").
        let original_title_toks = title_toks.clone();
        while title_toks.len() > 1 && LEADING_NOISE.contains(&title_toks[0].as_str()) {
            title_toks.remove(0);
        }
        while title_toks.len() > 1
            && EDGE_NOISE.contains(&title_toks[title_toks.len() - 1].as_str())
        {
            title_toks.pop();
        }
        if title_toks.len() == 1 && EDGE_NOISE.contains(&title_toks[0].as_str()) {
            title_toks.clear();
        }
        if title_toks.iter().all(|t| STOP_WORDS.contains(&t.as_str())) {
            title_toks = original_title_toks;
        }

        // Never strip a query down to nothing ("The Movie", "Free Guy" stays intact
        // because "guy" survives; "watch" alone stays "watch").
        if title_toks.is_empty() {
            title_toks = toks
                .iter()
                .filter(|t| is_year(t).is_none() || year.is_none())
                .cloned()
                .collect();
            if title_toks.is_empty() {
                title_toks = toks.clone();
                year = None;
            }
        }

        Self {
            raw,
            title: title_toks.join(" "),
            year,
            episode,
            extras,
            hint,
        }
    }

    /// The query to send to indexes: title + SxxEyy + year + extras.
    pub fn index_query(&self) -> String {
        let mut parts = vec![self.title.clone()];
        if let Some(ep) = &self.episode {
            parts.push(ep.clone());
        }
        if let Some(y) = self.year {
            if self.episode.is_none() {
                parts.push(y.to_string());
            }
        }
        parts.extend(self.extras.iter().cloned());
        parts.join(" ")
    }

    /// Distinct index queries from most to least specific.
    pub fn index_queries(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut push = |q: String| {
            let q = q.trim().to_string();
            if !q.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&q)) {
                out.push(q);
            }
        };
        push(self.index_query());
        // Title + episode (no year / extras): indexes often omit the year.
        let mut base = self.title.clone();
        if let Some(ep) = &self.episode {
            base = format!("{} {}", base, ep);
        }
        push(base);
        out
    }

    fn significant_title_tokens(&self) -> Vec<String> {
        let t = tokens(&self.title);
        let sig: Vec<String> = t
            .iter()
            .filter(|w| !STOP_WORDS.contains(&w.as_str()))
            .cloned()
            .collect();
        if sig.is_empty() {
            t
        } else {
            sig
        }
    }

    /// Relevance of a release title to this query in [0, 1].
    ///
    /// 1.0 = every title word present, the year (if asked) matches and the
    /// episode tag (if asked) matches. Words may be glued together in the
    /// release ("Spiderman" for "spider man").
    pub fn relevance(&self, release_title: &str) -> f64 {
        let words = self.significant_title_tokens();
        if words.is_empty() {
            return 0.0;
        }
        let rel_norm = format!(" {} ", normalize(release_title));
        let rel_squash = squash(release_title);
        let title_norm = normalize(&self.title);
        let title_squash = squash(&self.title);

        let mut hit = 0usize;
        for w in &words {
            if rel_norm.contains(&format!(" {} ", w)) {
                hit += 1;
            } else if w.len() >= 6 && rel_squash.contains(w.as_str()) {
                // "spiderman" vs "Spider-Man"
                hit += 1;
            }
        }
        // Words present but not as the exact phrase ("The Roses" vs "Guns N' Roses")
        // rank just below an exact phrase match.
        let mut score = 0.9 * hit as f64 / words.len() as f64;
        let phrase = !title_norm.is_empty()
            && (rel_norm.contains(&format!(" {} ", title_norm))
                || (title_squash.len() >= 6 && rel_squash.contains(&title_squash)));
        if phrase {
            score = 1.0;
        }

        if let Some(y) = self.year {
            let years = release_years(release_title);
            if years.iter().any(|ry| (ry - y).abs() <= 1) {
                // matches (±1 for festival vs. theatrical release years)
            } else if !years.is_empty() {
                score *= 0.55;
            } else {
                score *= 0.85;
            }
        }
        if let Some(ep) = &self.episode {
            let up = release_title.to_uppercase();
            let season_only = ep.len() == 3;
            if !up.contains(ep.as_str()) {
                // "S02" also matches season packs written as "Season 2"
                let season_num = ep[1..3].trim_start_matches('0').to_string();
                let alt = format!("SEASON {}", season_num);
                if !(season_only && up.contains(&alt)) {
                    score *= 0.5;
                }
            }
        }
        score.clamp(0.0, 1.0)
    }
}

/// Four-digit years in a release title, including ranges like "2005-2011".
pub fn release_years(title: &str) -> Vec<i64> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(
        r"(?:^|[^\d])((?:19|20)\d{2})(?:\s*-\s*((?:19|20)\d{2}))?(?:[^\d]|$)",
        &R,
    );
    let mut out = Vec::new();
    for c in r.captures_iter(title) {
        let a: i64 = c[1].parse().unwrap_or(0);
        out.push(a);
        if let Some(b) = c.get(2) {
            let b: i64 = b.as_str().parse().unwrap_or(a);
            if b > a && b - a <= 30 {
                out.extend(a + 1..=b);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_noise_and_extracts_year() {
        let p = ParsedQuery::parse("mr nobody 2009 movie");
        assert_eq!(p.title, "mr nobody");
        assert_eq!(p.year, Some(2009));
        assert_eq!(p.hint, Some(MediaHint::Movie));
        assert_eq!(p.index_query(), "mr nobody 2009");
    }

    #[test]
    fn keeps_numeric_titles() {
        let p = ParsedQuery::parse("2012");
        assert_eq!(p.title, "2012");
        assert_eq!(p.year, None);
        let p = ParsedQuery::parse("1917 film");
        assert_eq!(p.title, "1917");
    }

    #[test]
    fn handles_punctuation() {
        let p = ParsedQuery::parse("Spider-Man: Brand New Day");
        assert_eq!(p.title, "spider man brand new day");
        assert!(p.relevance("Spider-Man.Brand.New.Day.2026.1080p.WEB") > 0.99);
        let p = ParsedQuery::parse("Spiderman");
        assert!(p.relevance("Spider-Man No Way Home 2021") > 0.99);
    }

    #[test]
    fn episodes() {
        let p = ParsedQuery::parse("law and order svu season 2");
        assert_eq!(p.episode.as_deref(), Some("S02"));
        assert_eq!(p.title, "law and order svu");
        let p = ParsedQuery::parse("the bear s03e04");
        assert_eq!(p.episode.as_deref(), Some("S03E04"));
        assert!(p.relevance("The.Bear.S03E04.1080p") > 0.99);
        assert!(p.relevance("The.Bear.S02E01.1080p") < 0.6);
    }

    #[test]
    fn year_ranges_and_penalty() {
        let p = ParsedQuery::parse("hostel 2005");
        assert!(p.relevance("Hostel Trilogy 2005-2011 REMASTERED 1080p") > 0.99);
        assert!(p.relevance("Hostel Part II 2007 1080p") < 0.6);
        assert!(p.relevance("Mr. Nobody (2009)") < 0.1);
    }

    #[test]
    fn edge_noise_only() {
        assert_eq!(ParsedQuery::parse("Free Guy").title, "free guy");
        assert_eq!(
            ParsedQuery::parse("Full Metal Jacket").title,
            "full metal jacket"
        );
        assert_eq!(
            ParsedQuery::parse("watch inception online free").title,
            "inception"
        );
        assert_eq!(ParsedQuery::parse("squid game").title, "squid game");
        assert_eq!(ParsedQuery::parse("the movie").title, "the movie");
        assert_eq!(
            ParsedQuery::parse("Charlotte's Web").title,
            "charlottes web"
        );
    }

    #[test]
    fn phrase_beats_scattered_words() {
        let p = ParsedQuery::parse("The Roses");
        assert!(p.relevance("The Roses 2025 1080p WEB-DL") > 0.99);
        assert!(p.relevance("Guns N' Roses - Use Your Illusion") < 0.99);
        let p = ParsedQuery::parse("only you");
        assert!(p.relevance("You.Can.See.Everything.2026.CAM-OnlyFlix") < 0.75);
    }

    #[test]
    fn mr_dot() {
        let p = ParsedQuery::parse("Mr. Nobody 2009");
        assert!(p.relevance("Mr Nobody 2009 DC Hybrid 1080p") > 0.99);
        assert!(p.relevance("Mr. Nobody (2009) [Extended] 1080p BrRip") > 0.99);
    }
}
