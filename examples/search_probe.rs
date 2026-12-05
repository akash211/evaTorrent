//! Live smoke test for Search and Discover against the real indexes.
//!
//! cargo run --example search_probe -- "mr nobody 2009 movie" "hostel 2005"
//! cargo run --example search_probe -- --discover "Mr nobody" --year 2009
//!
//! With no queries it runs a built-in list of real past searches.

use evatorrent::metadata::service::lookup_media;
use evatorrent::search::service::SearchService;

const PAST_SEARCHES: &[&str] = &[
    "mr nobody 2009 movie",
    "Mr nobody 2009",
    "Art of self defense",
    "Hostel 2005",
    "Spider-Man: Brand New Day",
    "Spiderman",
    "The Twilight Zone",
    "The Roses",
    "the 4oses 2025",
    "My Cousin Vinny",
    "only you 1994",
    "only you",
    "Perfume the story of a murderer",
    "Shutter 2004",
    "just like heaven",
    "avengers",
    "one night only",
    "boss level",
    "law and order svu season 2",
    "idiocracy",
    "Gifted 2017",
    "cold mountain 2003",
];

const PAST_DISCOVER: &[(&str, &str, Option<i64>)] = &[
    ("Mr nobody", "all", Some(2009)),
    ("Mr nobody", "all", None),
    ("mr nobody 2009 movie", "all", None),
    ("Art of self defence", "movie", Some(2019)),
    ("Hostel", "movie", Some(2005)),
    ("Gifted", "all", Some(2017)),
    ("The Gifted", "all", None),
    ("law and order SVU", "tv", None),
    ("the roses", "all", Some(2025)),
    ("the 4oses", "all", Some(2025)),
    ("cold mountain", "all", Some(2003)),
    ("idiocracy", "movie", None),
    ("the dark tower", "all", None),
    ("age of empire", "game", None),
];

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a == "--discover").unwrap_or(false) {
        let q = args.get(1).cloned().unwrap_or_default();
        let year = args
            .iter()
            .position(|a| a == "--year")
            .and_then(|i| args.get(i + 1))
            .and_then(|y| y.parse().ok());
        discover(&q, "all", year).await;
        return;
    }
    let svc = SearchService::new(None);
    let only_discover = args
        .first()
        .map(|a| a == "--past-discover")
        .unwrap_or(false);
    let queries: Vec<String> = if args.is_empty() || only_discover {
        PAST_SEARCHES.iter().map(|s| s.to_string()).collect()
    } else {
        args.clone()
    };
    if !only_discover {
        for q in &queries {
            let t0 = std::time::Instant::now();
            let res = svc
                .search(q, "all", true, 100, 20.0, true, false, false)
                .await;
            let results = res["results"].as_array().cloned().unwrap_or_default();
            println!(
                "\n=== SEARCH {:?} -> as {:?} suggestion={} total={} shown={} in {:.1}s",
                q,
                res["interpreted_as"].as_str().unwrap_or(""),
                res["suggestion"],
                res["total_found"],
                results.len(),
                t0.elapsed().as_secs_f64()
            );
            for r in results.iter().take(4) {
                println!(
                    "   {:>5} seeds | {:>10} | {:<26} | {}",
                    r["seeders"],
                    r["size_formatted"].as_str().unwrap_or(""),
                    r["provider"].as_str().unwrap_or(""),
                    r["title"].as_str().unwrap_or("")
                );
            }
        }
    }
    if args.is_empty() || only_discover {
        for (q, t, y) in PAST_DISCOVER {
            discover(q, t, *y).await;
        }
    }
}

async fn discover(q: &str, t: &str, year: Option<i64>) {
    let t0 = std::time::Instant::now();
    let res = lookup_media(q, t, 6, 20.0, year).await;
    let results = res["results"].as_array().cloned().unwrap_or_default();
    println!(
        "\n=== DISCOVER {:?} type={} year={:?} -> as {:?} total={} in {:.1}s",
        q,
        t,
        year,
        res["interpreted_as"].as_str().unwrap_or(""),
        res["total_found"],
        t0.elapsed().as_secs_f64()
    );
    for r in results.iter().take(4) {
        println!(
            "   {:<6} {:<6} {:<40} {}",
            r["type"].as_str().unwrap_or(""),
            r["year"].to_string(),
            r["title"].as_str().unwrap_or(""),
            r["sources"]
        );
    }
}
