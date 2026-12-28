//! Subtitle service: video scan, filename parser (`SxxExx` & year aware), English subtitle search,
//! and zip-slip-guarded `.srt`/`.vtt` extraction.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{Cursor, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::subtitles::providers::{
    download_address, search_opensubtitles_com, search_opensubtitles_org, search_yify,
    SubtitleResult,
};

pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "webm", "m4v", "ts", "mpg", "mpeg",
];
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "vtt", "sub", "ssa", "ass"];
pub const SKIP_DIRS: &[&str] = &[".torrent_cache", "cached_results", ".git", "__pycache__"];

pub const MAX_SUBTITLE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_ZIP_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoEntry {
    /// Begins with the name of the folder: `downloads/…` or, in the library, `movies_shows/…`.
    pub path: String,
    pub name: String,
    pub size: u64,
    pub has_subtitle: bool,
}

#[derive(Debug, Serialize)]
pub struct VideoList {
    pub videos: Vec<VideoEntry>,
    /// How many videos there are, and how many of them have no English subtitle file.
    pub total: usize,
    pub missing: usize,
}

pub fn clean_video_title(filename: &str) -> (String, Option<i64>, Option<u32>, Option<u32>) {
    let raw = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);

    let re_se = Regex::new(r"(?i)[Ss](\d{1,2})[Ee](\d{1,3})").unwrap();
    let re_year = Regex::new(r"\b(19\d{2}|20\d{2})\b").unwrap();
    let re_brackets = Regex::new(r"\[[^\]]*\]|\{[^}]*\}").unwrap();
    let re_tags = Regex::new(
        r"(?i)\b(2160p|1080p|720p|480p|4k|uhd|hd|web-?dl|webrip|bluray|brrip|bdrip|dvdrip|hdtv|amzn|netflix|hmax|dsnp|x264|x265|h\.?264|h\.?265|hevc|xvid|aac|ac3|dts|ddp|yify|yts|psa|evo|rartv|ettv|proper|repack|extended|remux|dual|multi|eng|hin|hindi|group)\b",
    )
    .unwrap();
    let re_sep = Regex::new(r"[._\-+]+").unwrap();
    let re_ws = Regex::new(r"\s+").unwrap();

    let mut season = None;
    let mut episode = None;
    if let Some(m) = re_se.captures(raw) {
        season = m[1].parse::<u32>().ok();
        episode = m[2].parse::<u32>().ok();
    }
    // "Blade Runner 2049 (2017)": the year of the film is the last one.
    let year = re_year.find_iter(raw).last().map(|m| m.as_str());

    let stem = re_brackets.replace_all(raw, " ");
    // Strip trailing "- GROUP" scene suffix (but never a trailing S01E01 or year).
    // Handles both " - Ozlem" and "x264-GROUP" (no-space dash) forms.
    let re_tail = Regex::new(r"[\s._-]+[-–—][\s._]*([A-Za-z0-9]+)\s*$").unwrap();
    let re_se_full = Regex::new(r"(?i)^[Ss]\d{1,2}[Ee]\d{1,3}$").unwrap();
    let re_year_full = Regex::new(r"^(19\d{2}|20\d{2})$").unwrap();
    let stem_owned: String = if let Some(m) = re_tail.captures(&stem) {
        let tok = m.get(1).map(|g| g.as_str()).unwrap_or("");
        if !re_se_full.is_match(tok) && !re_year_full.is_match(tok) {
            let cut = m.get(0).map(|g| g.start()).unwrap_or(stem.len());
            stem[..cut].trim_end().to_string()
        } else {
            stem.to_string()
        }
    } else {
        stem.to_string()
    };
    let text = re_sep.replace_all(&stem_owned, " ");
    let text = re_se.replace_all(&text, " ");
    let mut text = text.to_string();
    if let Some(at) = year.and_then(|year| text.rfind(year)) {
        text.replace_range(at..at + 4, " ");
    }
    let text = re_tags.replace_all(&text, " ");
    let clean = re_ws
        .replace_all(&text, " ")
        .trim_matches(|c: char| " -_().[]".contains(c))
        .to_string();

    (
        if clean.is_empty() {
            raw.to_string()
        } else {
            clean
        },
        year.and_then(|year| year.parse().ok()),
        season,
        episode,
    )
}

fn extension(name: &str) -> String {
    let ext = Path::new(name).extension().and_then(|s| s.to_str());
    ext.unwrap_or("").to_lowercase()
}

/// `Film.srt`, `Film.en.srt` and `Film.eng.sdh.srt` belong to `Film.mkv`. `Film.de.srt` does not
/// count, because this is about English subtitles, nor does `Film 2.srt`.
fn is_english_subtitle(name: &str, video_stem: &str) -> bool {
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str());
    let Some(rest) = stem.and_then(|s| s.strip_prefix(video_stem)) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let tags = rest.to_lowercase();
    let is_language =
        |t: &str| (2..=3).contains(&t.len()) && t.chars().all(|c| c.is_ascii_alphabetic());
    rest.starts_with('.')
        && (tags
            .split('.')
            .any(|t| matches!(t, "en" | "eng" | "english"))
            || !tags.split('.').any(is_language))
}

/// Finds all videos below `dir`. `place` is what the page calls this folder. Links are not
/// followed, so this always comes to an end and never leaves the folder.
fn scan(dir: &Path, place: &str, found: &mut Vec<VideoEntry>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let (mut folders, mut videos, mut subtitles) = (Vec::new(), Vec::new(), Vec::new());
    for entry in entries.flatten() {
        let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
            continue;
        };
        let ext = extension(&name);
        if kind.is_dir() {
            if !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_str()) {
                folders.push(name);
            }
        } else if kind.is_file() && VIDEO_EXTENSIONS.contains(&ext.as_str()) {
            videos.push((name, entry.metadata().map_or(0, |m| m.len())));
        } else if kind.is_file() && SUBTITLE_EXTENSIONS.contains(&ext.as_str()) {
            subtitles.push(name);
        }
    }
    for (name, size) in videos {
        let stem = Path::new(&name).file_stem().and_then(|s| s.to_str());
        let has_subtitle =
            stem.is_some_and(|stem| subtitles.iter().any(|s| is_english_subtitle(s, stem)));
        found.push(VideoEntry {
            path: format!("{place}/{name}"),
            name,
            size,
            has_subtitle,
        });
    }
    for name in folders {
        scan(&dir.join(&name), &format!("{place}/{name}"), found);
    }
}

/// Saves a subtitle as `Film.en.srt`, or as `Film.en.2.srt` if that is there already: players
/// read the language from the name, and nothing is ever replaced. Returns the name.
fn save_beside(video: &Path, content: &[u8], ext: &str) -> std::io::Result<String> {
    let stem = video
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("subtitle");
    let mut number = 1;
    loop {
        let name = match number {
            1 => format!("{stem}.en{ext}"),
            _ => format!("{stem}.en.{number}{ext}"),
        };
        let new_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(video.with_file_name(&name));
        match new_file {
            Ok(mut file) => return file.write_all(content).map(|()| name),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => number += 1,
            Err(e) => return Err(e),
        }
    }
}

pub fn pick_zip_member(names: &[String]) -> Option<String> {
    let mut cands: Vec<String> = names
        .iter()
        .filter(|n| {
            let ext = Path::new(n)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            SUBTITLE_EXTENSIONS.contains(&ext.as_str())
        })
        .cloned()
        .collect();
    if cands.is_empty() {
        return None;
    }
    cands.sort_by_key(|n| {
        let low = n.to_lowercase();
        let is_en = if low.contains("eng") || low.contains(".en.") || low.ends_with(".en.srt") {
            0
        } else {
            1
        };
        let is_srt = if low.ends_with(".srt") { 0 } else { 1 };
        (is_en, is_srt, low)
    });
    cands.into_iter().next()
}

pub fn extract_subtitle_from_bytes(payload: &[u8], url: &str) -> Result<(Vec<u8>, String), String> {
    if payload.len() > MAX_ZIP_BYTES {
        return Err("Subtitle download exceeds 20 MB size limit.".to_string());
    }
    let clean_url = url.split('?').next().unwrap_or(url);
    let mut ext = Path::new(clean_url)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| format!(".{}", s.to_lowercase()))
        .unwrap_or_default();

    let data = if payload.starts_with(b"PK") || ext == ".zip" {
        let reader = Cursor::new(payload);
        let mut archive =
            zip::ZipArchive::new(reader).map_err(|e| format!("Invalid subtitle zip: {}", e))?;
        let mut names = Vec::new();
        for i in 0..archive.len() {
            if let Ok(file) = archive.by_index(i) {
                if !file.is_dir() {
                    names.push(file.name().to_string());
                }
            }
        }
        if names.is_empty() {
            return Err("Zip archive contains no files.".to_string());
        }
        let member = pick_zip_member(&names)
            .ok_or_else(|| "Zip archive contains no subtitle (.srt/.vtt/.sub) file.".to_string())?;

        // Zip-slip guard
        let member_path = Path::new(&member);
        if member_path.is_absolute()
            || member_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err("Unsafe path inside subtitle zip.".to_string());
        }

        let mut zfile = archive
            .by_name(&member)
            .map_err(|e| format!("Zip read error: {}", e))?;
        if zfile.size() as usize > MAX_SUBTITLE_BYTES {
            return Err("Subtitle inside zip exceeds 2 MB size limit.".to_string());
        }
        let mut buf = Vec::with_capacity(zfile.size() as usize);
        zfile
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed reading zip entry: {}", e))?;
        ext = member_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{}", s.to_lowercase()))
            .unwrap_or_else(|| ".srt".to_string());
        buf
    } else {
        payload.to_vec()
    };

    let bare_ext = ext.trim_start_matches('.');
    if !SUBTITLE_EXTENSIONS.contains(&bare_ext) {
        ext = ".srt".to_string();
    }
    if data.len() > MAX_SUBTITLE_BYTES {
        return Err("Subtitle exceeds 2 MB size limit.".to_string());
    }

    let text = match String::from_utf8(data.clone()) {
        Ok(s) => s,
        Err(_) => {
            // Latin-1 fallback converted to UTF-8
            data.iter().map(|&b| b as char).collect()
        }
    };
    if !text.contains("-->") {
        return Err(
            "Downloaded file does not look like subtitles (no timestamp '-->').".to_string(),
        );
    }

    Ok((text.into_bytes(), ext))
}

pub struct SubtitleService {
    /// The folders whose videos are offered, each with the name that the page uses for it.
    folders: Vec<(String, PathBuf)>,
    pub timeout_secs: f64,
}

impl SubtitleService {
    /// The download folder and, if `EVA_LIBRARY_DIR` is set, the folder of finished films.
    pub fn new(download_dir: impl AsRef<Path>, timeout_secs: f64) -> Self {
        let library = PathBuf::from(std::env::var("EVA_LIBRARY_DIR").unwrap_or_default().trim());
        let mut folders: Vec<(String, PathBuf)> = Vec::new();
        for dir in [download_dir.as_ref().to_path_buf(), library] {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let mut name = dir.file_name().map_or_else(
                || "downloads".to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            if folders.iter().any(|(other, _)| *other == name) {
                name.push_str(" (library)");
            }
            folders.push((name, dir));
        }
        Self {
            folders,
            timeout_secs,
        }
    }

    pub fn videos(&self, only_missing: bool, limit: usize) -> VideoList {
        let mut videos = Vec::new();
        for (name, dir) in &self.folders {
            scan(dir, name, &mut videos);
        }
        let total = videos.len();
        let missing = videos.iter().filter(|v| !v.has_subtitle).count();
        if only_missing {
            videos.retain(|v| !v.has_subtitle);
        }
        videos.sort_by_key(|v| v.name.to_lowercase());
        videos.truncate(limit);
        VideoList {
            videos,
            total,
            missing,
        }
    }

    /// The file behind a path from the page. Nothing outside the folders can be reached.
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        let (folder, rest) = path.split_once('/')?;
        let (_, dir) = self.folders.iter().find(|(name, _)| name == folder)?;
        let mut steps = Path::new(rest).components();
        let inside = steps.all(|step| matches!(step, Component::Normal(_)));
        (inside && !rest.is_empty()).then(|| dir.join(rest))
    }

    pub async fn search(&self, wanted: &Wanted, limit: usize) -> Result<Value, String> {
        let q = wanted.title.trim();
        if q.is_empty() {
            return Err("Search query is required.".to_string());
        }
        let client = crate::net::client_builder(30.0)
            .timeout(Duration::from_secs_f64(self.timeout_secs.max(5.0)))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) evaTorrent/1.0")
            .build()
            .map_err(|e| e.to_string())?;

        let mut results: Vec<SubtitleResult> = Vec::new();
        if wanted.episode.is_none() {
            results.extend(search_yify(&client, q, limit).await); // films only
        }
        let oscom_keyed = !std::env::var("OPENSUBTITLES_API_KEY")
            .unwrap_or_default()
            .trim()
            .is_empty();
        if oscom_keyed {
            for numbers in wanted.questions() {
                results.extend(search_opensubtitles_com(&client, q, &numbers).await);
            }
        }
        if results.len() < limit {
            results.extend(search_opensubtitles_org(&client, &wanted.to_string(), limit).await);
        }

        // The sites also send films that only sound alike: the best match first, then the
        // most downloaded, then the best rated.
        results.sort_by(|a, b| {
            wanted
                .match_of(&b.title)
                .total_cmp(&wanted.match_of(&a.title))
                .then(b.downloads.cmp(&a.downloads))
                .then(b.rating.total_cmp(&a.rating))
        });
        let mut seen = HashSet::new();
        let mut ranked = Vec::new();
        for r in results {
            if seen.insert(r.download_url.clone()) {
                ranked.push(r);
                if ranked.len() >= limit {
                    break;
                }
            }
        }

        let mut providers = vec!["yify", "opensubtitles_org"];
        if oscom_keyed {
            providers.push("opensubtitles_com");
        }
        Ok(json!({
            "query": wanted.to_string(),
            "language": "en",
            "results": ranked,
            "providers_queried": providers,
            "errors": [],
        }))
    }

    pub async fn download_for_video(
        &self,
        video: &str,
        download_url: &str,
        provider: &str,
        detail_url: &str,
    ) -> Result<Value, String> {
        let target_video = self
            .resolve(video)
            .filter(|path| path.is_file())
            .ok_or("Selected video not found.")?;
        if !VIDEO_EXTENSIONS.contains(&extension(video).as_str()) {
            return Err("Selected file is not a video.".to_string());
        }
        if !download_url.starts_with("http://") && !download_url.starts_with("https://") {
            return Err("Invalid subtitle download URL.".to_string());
        }

        let client = crate::net::client_builder(30.0)
            .timeout(Duration::from_secs_f64(self.timeout_secs.max(5.0)))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) evaTorrent/1.0")
            .build()
            .map_err(|e| e.to_string())?;

        let effective_url = download_address(&client, download_url).await?;
        let mut req = client.get(effective_url.clone());
        if detail_url.starts_with("http://") || detail_url.starts_with("https://") {
            req = req.header("Referer", detail_url);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Subtitle download failed: {}", e))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Subtitle download failed (HTTP {}).",
                resp.status()
            ));
        }
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        let (content, ext) = extract_subtitle_from_bytes(&bytes, &effective_url)?;

        let name = save_beside(&target_video, &content, &ext).map_err(|e| e.to_string())?;
        let folder = video.rsplit_once('/').map_or("", |(folder, _)| folder);

        Ok(json!({
            "success": true,
            "provider": provider,
            "video": video,
            "saved_as": format!("{folder}/{name}"),
            "size_bytes": content.len(),
            "format": ext.trim_start_matches('.'),
        }))
    }
}

/// What to look for: the title for the sites, for an episode its numbers, and all words that are
/// known about the video, to put the best match first.
#[derive(Debug)]
pub struct Wanted {
    pub title: String,
    pub episode: Option<(u32, u32)>,
    year: Option<u32>,
    words: HashSet<String>,
}

/// "DC League of Super-Pets (2022)" becomes dc, league, of, super, pets, 2022.
fn words(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

impl Wanted {
    fn new(title: &str, episode: Option<(u32, u32)>, year: Option<u32>, all_we_know: &str) -> Self {
        let mut wanted = Self {
            title: title.trim().to_string(),
            episode,
            year,
            words: words(all_we_know),
        };
        wanted.words.extend(words(&wanted.to_string()));
        wanted
    }

    /// `movies_shows/The Bear (2022)/Season 03/The Bear Violet S03E04.mkv` is "The Bear", 3x04.
    pub fn from_video(path: &str) -> Self {
        let steps: Vec<&str> = path.split('/').collect();
        let name = steps[steps.len() - 1];
        let (title, year, season, episode) = clean_video_title(name);
        let (Some(season), Some(episode)) = (season, episode) else {
            let year = year.and_then(|year| year.try_into().ok());
            return Self::new(&title, None, year, name);
        };
        // The show is the folder above "Season 03", else what the file name has before the number.
        let show = match steps[..] {
            [_, .., show, folder, _] if folder.to_lowercase().starts_with("season") => show,
            _ => episode_mark().find(name).map_or("", |m| &name[..m.start()]),
        };
        let show = match show {
            "" => title,
            _ => clean_video_title(&format!("{show}.x")).0,
        };
        Self::new(&show, Some((season, episode)), None, name)
    }

    /// Words that somebody typed, for example "the bear s03e04" or "crash 1996".
    pub fn from_text(text: &str) -> Self {
        let number = |digits: &str| digits.parse::<u32>().unwrap_or(0);
        if let Some(mark) = episode_mark().captures(text) {
            let episode = (number(&mark[1]), number(&mark[2]));
            return Self::new(&text.replace(&mark[0], " "), Some(episode), None, text);
        }
        let year = Regex::new(r"^\s*(\S.*?)[\s(]+((?:19|20)\d\d)[\s)]*$").unwrap();
        match year.captures(text) {
            Some(found) => Self::new(&found[1], None, Some(number(&found[2])), text),
            None => Self::new(text, None, None, text),
        }
    }

    /// What to ask OpenSubtitles.com besides the title: an episode by its numbers, a film with its
    /// year and, because that can be wrong, without it.
    fn questions(&self) -> Vec<Vec<(&'static str, u32)>> {
        match (self.episode, self.year) {
            (Some((season, episode)), _) => {
                vec![vec![("season_number", season), ("episode_number", episode)]]
            }
            (None, Some(year)) => vec![vec![("year", year)], vec![]],
            (None, None) => vec![vec![]],
        }
    }

    /// How much of a result's title is known about the video, from 0 to 1.
    fn match_of(&self, title: &str) -> f64 {
        let theirs = words(title);
        theirs.intersection(&self.words).count() as f64 / theirs.len().max(1) as f64
    }
}

impl std::fmt::Display for Wanted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.title)?;
        match self.episode {
            Some((season, episode)) => write!(f, " S{season:02}E{episode:02}"),
            None => Ok(()),
        }
    }
}

fn episode_mark() -> Regex {
    Regex::new(r"(?i)s(\d{1,2})[ ._]?e(\d{1,3})").unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(path: &str) -> (String, Option<(u32, u32)>) {
        let w = Wanted::from_video(path);
        (w.title, w.episode)
    }

    #[test]
    fn an_episode_is_searched_by_its_show_and_number() {
        for (path, title, episode) in [
            // In the library the show is a folder; the file name also has the episode's title.
            (
                "movies_shows/The Bear (2022)/Season 03/The Bear Violet S03E04.mkv",
                "The Bear",
                Some((3, 4)),
            ),
            // In the download folder it is what comes before the number.
            (
                "downloads/The.Bear.S03E04.Violet.1080p.WEB.h264-ETHEL.mkv",
                "The Bear",
                Some((3, 4)),
            ),
            ("downloads/x/Season 1/S01E02.mkv", "x", Some((1, 2))),
            ("downloads/S01E02.mkv", "S01E02", Some((1, 2))),
            (
                "movies_shows/Mulholland Drive (2001).mp4",
                "Mulholland Drive",
                None,
            ),
            (
                "movies_shows/Dune Part Two (2024)/Dune Part Two (2024).mp4",
                "Dune Part Two",
                None,
            ),
        ] {
            assert_eq!(wanted(path), (title.to_string(), episode), "{path}");
        }
        let typed = Wanted::from_text(" the bear s03e04 ");
        assert_eq!(
            (typed.title.as_str(), typed.episode),
            ("the bear", Some((3, 4)))
        );
        let typed = Wanted::from_text("Mr. Nobody");
        assert_eq!((typed.title.as_str(), typed.episode), ("Mr. Nobody", None));
    }

    #[test]
    fn a_film_is_asked_for_with_its_year() {
        let video = |path: &str| Wanted::from_video(path).questions();
        // Of the 50 most downloaded for "crash", the first of 1996 is number 42. The year can be
        // wrong, so the site is asked without it, too.
        assert_eq!(
            video("movies_shows/Crash (1996).mkv"),
            [vec![("year", 1996)], vec![]]
        );
        assert_eq!(
            video("downloads/Big Buck Bunny.mp4"),
            [Vec::<(&str, u32)>::new()]
        );
        // A title can have a year in it. The one of the film is the last one.
        for (path, title, year) in [
            (
                "movies_shows/Blade Runner 2049 (2017).mkv",
                "Blade Runner 2049",
                2017,
            ),
            ("downloads/1917.2019.1080p.BluRay.mkv", "1917", 2019),
        ] {
            assert_eq!(wanted(path), (title.to_string(), None));
            assert_eq!(video(path)[0], [("year", year)]);
        }
        // The year of an episode is that of its show or of its season: it does not help.
        assert_eq!(
            video("movies_shows/The Twilight Zone (1959)/Season 03/The Twilight Zone To Serve Man S03E24 (1959).mkv"),
            [vec![("season_number", 3), ("episode_number", 24)]]
        );
        let typed = |text: &str| {
            let wanted = Wanted::from_text(text);
            (wanted.title.clone(), wanted.questions())
        };
        for text in ["crash 1996", " crash (1996) "] {
            let with_year = vec![vec![("year", 1996)], vec![]];
            assert_eq!(typed(text), ("crash".to_string(), with_year), "{text}");
        }
        assert_eq!(typed("1917"), ("1917".to_string(), vec![vec![]]));
        assert_eq!(
            typed("Mr. Nobody"),
            ("Mr. Nobody".to_string(), vec![vec![]])
        );
    }

    #[test]
    fn the_right_film_comes_first() {
        let first = |video: &str, titles: &[&str]| {
            let w = Wanted::from_video(video);
            let mut sorted = titles.to_vec();
            sorted.sort_by(|a, b| w.match_of(b).total_cmp(&w.match_of(a)));
            sorted[0].to_string()
        };
        assert_eq!(
            first(
                "movies_shows/Dc League Of Super Pets Msubs MoviezVerse org (2022).mkv",
                &[
                    "LEGO DC Comics Super Heroes: Justice League vs. Bizarro League (2015)",
                    "League of Gods (2016)",
                    "DC League of Super-Pets (2022)",
                ],
            ),
            "DC League of Super-Pets (2022)"
        );
        assert_eq!(
            Wanted::from_text("blade runner 2049").match_of("Blade Runner 2049 (2017)"),
            0.75
        );
        assert_eq!(
            first(
                "movies_shows/life is beautiful/Life Is Beautiful Full Movie (1997).mp4",
                &["Life Is Beautiful (2022)", "Life Is Beautiful (1997)"],
            ),
            "Life Is Beautiful (1997)"
        );
        // Two shows of the same name: the title of the episode decides.
        assert_eq!(
            first(
                "movies_shows/The Twilight Zone (1959)/Season 01/The Twilight Zone Where Is Everybody S01E01 (1959).mkv",
                &[
                    "The Twilight Zone S01E01 Shatterday / A Little Peace and Quiet",
                    "The Twilight Zone S01E01 Where Is Everybody?",
                ],
            ),
            "The Twilight Zone S01E01 Where Is Everybody?"
        );
    }
}
