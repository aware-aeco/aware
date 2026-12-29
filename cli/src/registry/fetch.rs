//! Fetch the registry index from HTTPS or a `file://` URL, with TTL-based caching.

use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::error::AwareError;
use crate::registry::catalog::Catalog;
use crate::registry::{Index, RegistryTrust};

/// Default location of the AWARE registry index. Override via `AWARE_REGISTRY`.
pub const DEFAULT_REGISTRY_URL: &str =
    "https://raw.githubusercontent.com/aware-aeco/aware/main/registry-index.json";

/// Default location of the AWARE agent catalog — the searchable sidecar to the
/// index (browse / search / capability-check). Override via `AWARE_CATALOG`.
pub const DEFAULT_CATALOG_URL: &str =
    "https://raw.githubusercontent.com/aware-aeco/aware/main/registry-catalog.json";

/// Cache TTL — 1 hour. Re-fetch happens after this expires. Shared with the
/// install tarball cache (`install::registry`) so the index, catalog, and the
/// rolling `main.tar.gz` all carry the same 1h freshness lever (#270).
pub(crate) const CACHE_TTL: Duration = Duration::from_secs(60 * 60);

pub fn registry_source() -> String {
    std::env::var("AWARE_REGISTRY").unwrap_or_else(|_| DEFAULT_REGISTRY_URL.to_string())
}

pub fn catalog_source() -> String {
    std::env::var("AWARE_CATALOG").unwrap_or_else(|_| DEFAULT_CATALOG_URL.to_string())
}

/// Retain legacy file://C:/... and literal path characters. Only strip the
/// extra URL slash when the remainder is an absolute Windows drive path.
pub(crate) fn file_path(source: &str) -> Option<&str> {
    let path = source.strip_prefix("file://")?;
    #[cfg(windows)]
    if let Some(drive) = path.strip_prefix('/')
        && matches!(drive.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic())
    {
        return Some(drive);
    }
    Some(path)
}

/// ureq 2.12 gives each socket half the remaining connect budget when
/// there are multiple addresses. Alternate families so an entire block of
/// unroutable AAAA records can't exhaust it before the first A record.
/// Prefer IPv4 for registry hosts with black-holed IPv6 routes (#950).
fn alternate_addresses(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut v4 = addresses.iter().filter(|a| a.is_ipv4());
    let mut v6 = addresses.iter().filter(|a| a.is_ipv6());
    let mut ordered = Vec::with_capacity(addresses.len());
    while ordered.len() < addresses.len() {
        ordered.extend(v4.next().copied());
        ordered.extend(v6.next().copied());
    }
    ordered
}

pub(crate) fn download(source: &str, timeout: Duration) -> Result<ureq::Response, AwareError> {
    fetch_http(source, timeout)?
        .ok_or_else(|| AwareError::Network(format!("GET {source}: HTTP 404")))
}

/// Resolve inside ureq, including on redirects, keeping the original hostname
/// for TLS and Host. A missing catalog is the only optional HTTP resource.
fn fetch_http(source: &str, timeout: Duration) -> Result<Option<ureq::Response>, AwareError> {
    let last = Arc::new(Mutex::new(String::new()));
    let resolved = Arc::clone(&last);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .resolver(move |host: &str| {
            let addresses = alternate_addresses(host.to_socket_addrs()?.collect());
            let families = match addresses.as_slice() {
                [first, second, ..] if first.is_ipv4() && second.is_ipv6() => "IPv4 and IPv6",
                [first, ..] if first.is_ipv4() => "IPv4",
                [_, ..] => "IPv6",
                [] => "no addresses",
            };
            if let Ok(mut info) = resolved.lock() {
                *info = format!("{host} ({families})");
            }
            Ok(addresses)
        })
        .build();
    match agent.get(source).timeout(timeout).call() {
        Ok(response) => Ok(Some(response)),
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(ureq::Error::Transport(e)) => {
            let target = last.lock().map(|s| s.clone()).unwrap_or_default();
            let detail = match e.kind() {
                ureq::ErrorKind::ConnectionFailed => format!("; tried {target}"),
                ureq::ErrorKind::Io if !target.is_empty() => format!("; resolved {target}"),
                _ => String::new(),
            };
            Err(AwareError::Network(format!(
                "GET {source}: {e}{detail}; for a local registry use AWARE_REGISTRY=<https-or-file-url> (catalog: AWARE_CATALOG)"
            )))
        }
        Err(e) => Err(AwareError::Network(format!("GET {source}: {e}"))),
    }
}

/// Fetch the agent catalog. Honors `AWARE_CATALOG`. Caches at
/// `<cache_dir>/registry-catalog.json` for `CACHE_TTL`, falls back to a stale
/// cache on network error. Returns `Ok(None)` when the source is **absent**
/// (HTTP 404 / missing file) — i.e. this registry has no catalog yet — so
/// callers can print clean guidance instead of treating it as a hard error.
pub fn fetch_catalog(cache_dir: &Path) -> Result<Option<Catalog>, AwareError> {
    std::fs::create_dir_all(cache_dir)?;
    let cache_path = cache_dir.join("registry-catalog.json");
    let source = catalog_source();

    if let Ok(meta) = std::fs::metadata(&cache_path)
        && let Ok(modified) = meta.modified()
        && let Ok(age) = SystemTime::now().duration_since(modified)
        && age < CACHE_TTL
    {
        return Ok(Some(Catalog::parse(std::fs::File::open(&cache_path)?)?));
    }

    match fetch_catalog_body(&source) {
        Ok(Some(body)) => {
            let catalog = Catalog::parse(body.as_bytes())?;
            std::fs::write(&cache_path, &body)?;
            Ok(Some(catalog))
        }
        Ok(None) => Ok(None), // 404 / missing — no catalog published for this registry
        Err(net_err) => {
            if cache_path.is_file() {
                eprintln!("warning: catalog fetch failed, using stale cache: {net_err}");
                Ok(Some(Catalog::parse(std::fs::File::open(&cache_path)?)?))
            } else {
                Err(net_err)
            }
        }
    }
}

/// `Ok(Some(body))` on 200, `Ok(None)` on a 404 / missing file (absent catalog),
/// `Err` on any other transport failure.
fn fetch_catalog_body(source: &str) -> Result<Option<String>, AwareError> {
    if let Some(path) = file_path(source) {
        return match std::fs::read_to_string(path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(AwareError::Io(e)),
        };
    }
    fetch_http(source, Duration::from_secs(20))?
        .map(|response| {
            response
                .into_string()
                .map_err(|e| AwareError::Network(format!("read body: {e}")))
        })
        .transpose()
}

/// Fetch the index. Honors `AWARE_REGISTRY` for the source. Caches at
/// `<cache_dir>/registry-index.json` for `CACHE_TTL`. Falls back to the
/// cached copy on network error.
pub fn fetch_index(cache_dir: &Path) -> Result<Index, AwareError> {
    std::fs::create_dir_all(cache_dir)?;
    let cache_path = cache_dir.join("registry-index.json");
    let source = registry_source();

    // Cache hit within TTL?
    if let Ok(meta) = std::fs::metadata(&cache_path)
        && let Ok(modified) = meta.modified()
        && let Ok(age) = SystemTime::now().duration_since(modified)
        && age < CACHE_TTL
    {
        return Index::parse(std::fs::File::open(&cache_path)?);
    }

    // Fetch fresh.
    let body = match fetch_body(&source) {
        Ok(b) => b,
        Err(net_err) => {
            if cache_path.is_file() {
                eprintln!("warning: registry fetch failed, using stale cache: {net_err}");
                return Index::parse(std::fs::File::open(&cache_path)?);
            }
            return Err(net_err);
        }
    };

    let mut index = Index::parse(body.as_bytes())?;
    // Only a fresh response from the exact built-in HTTPS endpoint crosses the
    // registry trust boundary. Overrides, file registries and cache fallbacks
    // remain useful distribution mechanisms, but are not AWARE attestations.
    if source == DEFAULT_REGISTRY_URL && std::env::var_os("AWARE_REGISTRY").is_none() {
        index.trust = RegistryTrust::FreshOfficial;
    }
    std::fs::write(&cache_path, &body)?;
    Ok(index)
}

/// Fetch an index for an operation that will write registry provenance.
///
/// The default official source is always fetched live: a warm TTL cache is useful
/// for browsing, but cannot prove what the official registry says at install/update
/// time. If that fetch is unavailable, an existing cache may still support an
/// offline install/update, explicitly as unverified. Custom overrides retain the
/// ordinary cache behavior and can never confer official trust.
pub fn fetch_index_for_install(cache_dir: &Path) -> Result<Index, AwareError> {
    if std::env::var_os("AWARE_REGISTRY").is_some() {
        return fetch_index(cache_dir);
    }
    fetch_default_index_for_install(cache_dir, || fetch_body(DEFAULT_REGISTRY_URL))
}

fn fetch_default_index_for_install<F>(cache_dir: &Path, fetch: F) -> Result<Index, AwareError>
where
    F: FnOnce() -> Result<String, AwareError>,
{
    std::fs::create_dir_all(cache_dir)?;
    let cache_path = cache_dir.join("registry-index.json");
    match fetch() {
        Ok(body) => {
            let mut index = Index::parse(body.as_bytes())?;
            index.trust = RegistryTrust::FreshOfficial;
            std::fs::write(cache_path, body)?;
            Ok(index)
        }
        Err(fetch_error) if cache_path.is_file() => {
            eprintln!(
                "warning: fresh official registry fetch failed, using unverified cache: {fetch_error}"
            );
            Index::parse(std::fs::File::open(cache_path)?)
        }
        Err(fetch_error) => Err(fetch_error),
    }
}

/// Fetch the built-in official index without consulting or writing cache.
/// Overrides are intentionally refused: callers use this only as an online
/// trust oracle immediately before reporting or enforcing verification.
pub fn fetch_fresh_official_index() -> Result<Index, AwareError> {
    if std::env::var_os("AWARE_REGISTRY").is_some() {
        return Err(AwareError::Validation(
            "AWARE_REGISTRY override cannot confer official provenance".into(),
        ));
    }
    let body = fetch_body(DEFAULT_REGISTRY_URL)?;
    let mut index = Index::parse(body.as_bytes())?;
    index.trust = RegistryTrust::FreshOfficial;
    Ok(index)
}

fn fetch_body(source: &str) -> Result<String, AwareError> {
    if let Some(path) = file_path(source) {
        return std::fs::read_to_string(path).map_err(AwareError::Io);
    }
    let resp = download(source, Duration::from_secs(20))?;
    resp.into_string()
        .map_err(|e| AwareError::Network(format!("read body: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::EnvVarGuard;

    #[test]
    fn registry_connect_alternates_and_keeps_all_candidates() {
        let v6: SocketAddr = "[::1]:443".parse().unwrap();
        let other_v6 = "[::2]:443".parse().unwrap();
        let v4 = "127.0.0.1:443".parse().unwrap();
        let other_v4 = "127.0.0.2:443".parse().unwrap();
        assert_eq!(
            alternate_addresses(vec![v6, other_v6, v4, other_v4]),
            [v4, v6, other_v4, other_v6]
        );
        assert_eq!(alternate_addresses(vec![v6, other_v6]), [v6, other_v6]);
        assert_eq!(alternate_addresses(vec![v4]), [v4]);
        assert!(alternate_addresses(vec![]).is_empty());
    }

    #[test]
    fn failed_registry_connect_names_family_and_offline_route() {
        // Port zero is reserved and never serves a registry.
        let error = fetch_body("http://127.0.0.1:0/index")
            .unwrap_err()
            .to_string();
        for hint in ["127.0.0.1", "IPv4", "AWARE_REGISTRY=<https-or-file-url>"] {
            assert!(error.contains(hint), "{error}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_registry_file_urls_accept_both_drive_forms() {
        assert_eq!(
            file_path("file:///C:/test/index.json"),
            Some("C:/test/index.json")
        );
        assert_eq!(
            file_path("file://C:/test/index.json"),
            Some("C:/test/index.json")
        );
        assert_eq!(
            file_path("file:///folder/index.json"),
            Some("/folder/index.json")
        );
    }

    #[test]
    fn fetches_from_file_url() {
        let tmp = tempfile::tempdir().unwrap();
        let idx = tmp.path().join("idx.json");
        std::fs::write(
            &idx,
            r#"{"version":"1.0","updated-at":"x","agents":{},"bundles":{}}"#,
        )
        .unwrap();

        let url = format!("file://{}", idx.display());
        let body = fetch_body(&url).unwrap();
        assert!(body.contains("\"version\""));
    }

    #[test]
    fn caches_after_first_fetch() {
        let tmp = tempfile::tempdir().unwrap();
        let idx = tmp.path().join("idx.json");
        std::fs::write(
            &idx,
            r#"{"version":"1.0","updated-at":"x","agents":{},"bundles":{}}"#,
        )
        .unwrap();
        let url = format!("file://{}", idx.display());
        let _registry = EnvVarGuard::set("AWARE_REGISTRY", &url);

        let cache = tmp.path().join("cache");
        let idx1 = fetch_index(&cache).unwrap();
        assert!(cache.join("registry-index.json").is_file());
        assert_eq!(idx1.version, "1.0");

        // Delete source — second call should still succeed from cache.
        std::fs::remove_file(&idx).unwrap();
        let idx2 = fetch_index(&cache).unwrap();
        assert_eq!(idx2.version, "1.0");
    }

    #[test]
    fn install_and_update_fetches_ignore_warm_cache_when_official_is_available() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(
            cache.join("registry-index.json"),
            r#"{"version":"1.0","updated-at":"cached","agents":{},"bundles":{}}"#,
        )
        .unwrap();

        let installed_with = fetch_default_index_for_install(&cache, || {
            Ok(r#"{"version":"1.0","updated-at":"install-fresh","agents":{},"bundles":{}}"#.into())
        })
        .unwrap();

        assert_eq!(installed_with.updated_at, "install-fresh");
        assert_eq!(installed_with.trust, RegistryTrust::FreshOfficial);

        // The successful install just warmed the cache. An update must still use
        // another fresh response rather than downgrading its replacement receipt.
        let updated_with = fetch_default_index_for_install(&cache, || {
            Ok(r#"{"version":"1.0","updated-at":"update-fresh","agents":{},"bundles":{}}"#.into())
        })
        .unwrap();
        assert_eq!(updated_with.updated_at, "update-fresh");
        assert_eq!(updated_with.trust, RegistryTrust::FreshOfficial);
        assert!(
            std::fs::read_to_string(cache.join("registry-index.json"))
                .unwrap()
                .contains("update-fresh")
        );
    }

    #[test]
    fn offline_install_cache_remains_unverified() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(
            cache.join("registry-index.json"),
            r#"{"version":"1.0","updated-at":"cached","agents":{},"bundles":{}}"#,
        )
        .unwrap();

        let index =
            fetch_default_index_for_install(&cache, || Err(AwareError::Network("offline".into())))
                .unwrap();

        assert_eq!(index.updated_at, "cached");
        assert_eq!(index.trust, RegistryTrust::Unverified);
    }

    #[test]
    fn custom_install_registry_remains_unverified() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("custom-index.json");
        std::fs::write(
            &source,
            r#"{"version":"1.0","updated-at":"custom","agents":{},"bundles":{}}"#,
        )
        .unwrap();
        let _registry = EnvVarGuard::set("AWARE_REGISTRY", format!("file://{}", source.display()));

        let index = fetch_index_for_install(&tmp.path().join("cache")).unwrap();

        assert_eq!(index.updated_at, "custom");
        assert_eq!(index.trust, RegistryTrust::Unverified);
    }

    #[test]
    fn fetch_catalog_some_then_absent() {
        let tmp = tempfile::tempdir().unwrap();
        // Present source → Ok(Some) + cached.
        let cat = tmp.path().join("registry-catalog.json");
        std::fs::write(&cat, r#"{"version":"1.0","updated-at":"x","agents":{}}"#).unwrap();
        let mut catalog = EnvVarGuard::set("AWARE_CATALOG", format!("file://{}", cat.display()));
        let cache = tmp.path().join("cache");
        let got = fetch_catalog(&cache).unwrap();
        assert!(got.is_some(), "present source → Some");
        assert!(cache.join("registry-catalog.json").is_file(), "cached");

        // Absent source (missing file) → Ok(None), not an error.
        let missing = tmp.path().join("nope.json");
        catalog.replace(format!("file://{}", missing.display()));
        let none = fetch_catalog(&tmp.path().join("cache2")).unwrap();
        assert!(none.is_none(), "absent source → None");
    }
}
