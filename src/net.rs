//! Shared outbound HTTP plumbing.
//!
//! Many ISPs (notably in India) block torrent indexes at the DNS layer: the
//! system resolver answers with a block-page IP, so every request fails even
//! though the site itself is reachable. All outbound clients therefore resolve
//! names through DNS-over-HTTPS (Cloudflare, then Google) and only fall back to
//! the system resolver when DoH is unavailable. Set `EVA_DOH=0` to disable.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde_json::Value;

pub const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// DoH endpoints addressed by IP so that resolving them needs no DNS at all.
const DOH_ENDPOINTS: &[&str] = &[
    "https://1.1.1.1/dns-query",
    "https://1.0.0.1/dns-query",
    "https://8.8.8.8/resolve",
];

type CacheMap = HashMap<String, (Vec<IpAddr>, Instant)>;

#[derive(Clone)]
pub struct DohResolver {
    client: reqwest::Client,
    cache: Arc<Mutex<CacheMap>>,
}

impl DohResolver {
    fn new() -> Option<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .connect_timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        Some(Self {
            client,
            cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    async fn query(&self, host: &str) -> Option<(Vec<IpAddr>, u64)> {
        for ep in DOH_ENDPOINTS {
            let mut ips = Vec::new();
            let mut ttl = 300u64;
            for rtype in ["A", "AAAA"] {
                let url = format!("{}?name={}&type={}", ep, host, rtype);
                let Ok(resp) = self
                    .client
                    .get(&url)
                    .header("accept", "application/dns-json")
                    .send()
                    .await
                else {
                    break;
                };
                let Ok(v) = resp.json::<Value>().await else {
                    break;
                };
                if let Some(answers) = v.get("Answer").and_then(|a| a.as_array()) {
                    for a in answers {
                        let t = a.get("type").and_then(|t| t.as_u64()).unwrap_or(0);
                        if t != 1 && t != 28 {
                            continue; // skip CNAME etc.
                        }
                        if let Some(ip) = a
                            .get("data")
                            .and_then(|d| d.as_str())
                            .and_then(|d| d.parse::<IpAddr>().ok())
                        {
                            ips.push(ip);
                            ttl = ttl.min(a.get("TTL").and_then(|t| t.as_u64()).unwrap_or(300));
                        }
                    }
                }
                if rtype == "A" && !ips.is_empty() {
                    break; // IPv4 is enough; skip the AAAA round trip
                }
            }
            if !ips.is_empty() {
                return Some((ips, ttl.clamp(60, 3600)));
            }
        }
        None
    }

    pub async fn lookup(&self, host: &str) -> Vec<IpAddr> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return vec![ip];
        }
        if let Ok(cache) = self.cache.lock() {
            if let Some((ips, exp)) = cache.get(host) {
                if *exp > Instant::now() {
                    return ips.clone();
                }
            }
        }
        if let Some((ips, ttl)) = self.query(host).await {
            if let Ok(mut cache) = self.cache.lock() {
                cache.insert(
                    host.to_string(),
                    (ips.clone(), Instant::now() + Duration::from_secs(ttl)),
                );
            }
            return ips;
        }
        Vec::new()
    }
}

impl Resolve for DohResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let this = self.clone();
        Box::pin(async move {
            let host = name.as_str().to_string();
            let mut ips = this.lookup(&host).await;
            if ips.is_empty() {
                // DoH unreachable: fall back to the system resolver.
                let sys = tokio::net::lookup_host((host.as_str(), 0)).await?;
                ips = sys.map(|s| s.ip()).collect();
            }
            let addrs: Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

fn doh_enabled() -> bool {
    !matches!(
        std::env::var("EVA_DOH").map(|v| v.trim().to_lowercase()),
        Ok(ref v) if v == "0" || v == "false" || v == "off"
    )
}

fn shared_resolver() -> Option<Arc<DohResolver>> {
    static R: OnceLock<Option<Arc<DohResolver>>> = OnceLock::new();
    R.get_or_init(|| {
        if doh_enabled() {
            DohResolver::new().map(Arc::new)
        } else {
            None
        }
    })
    .clone()
}

/// A `reqwest::ClientBuilder` preconfigured with the DoH resolver, a short
/// connect timeout (so blocked hosts fail fast) and the given total timeout.
pub fn client_builder(timeout_secs: f64) -> reqwest::ClientBuilder {
    let mut b = reqwest::Client::builder()
        .timeout(Duration::from_secs_f64(timeout_secs.max(1.0)))
        .connect_timeout(Duration::from_secs_f64(timeout_secs.clamp(1.0, 6.0)));
    if let Some(r) = shared_resolver() {
        b = b.dns_resolver(r);
    }
    b
}

/// Browser-like client used for scraping indexes.
pub fn browser_client(timeout_secs: f64) -> Option<reqwest::Client> {
    client_builder(timeout_secs)
        .user_agent(BROWSER_UA)
        .danger_accept_invalid_certs(true)
        .build()
        .ok()
}
