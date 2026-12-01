//! Schemas fetched over HTTPS (`http` feature, spec 6.8).

use std::path::{Path, PathBuf};
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::catalogue::CatalogueBuilder;
use crate::error::CatalogueError;

/// Limits and cache for [`CatalogueBuilder::url`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetch {
    /// Allow `http://` URLs (and redirects to them). Off: HTTPS only.
    pub allow_http: bool,
    /// Largest schema accepted, in bytes.
    pub max_bytes: u64,
    /// Whole-request time limit, redirects included.
    pub timeout: Duration,
    /// Most redirects followed.
    pub max_redirects: u32,
    /// Where fetched schemas are kept, one file per URL hash; `None` keeps
    /// none.
    pub cache_dir: Option<PathBuf>,
    /// Read the cache only; never touch the network.
    pub offline: bool,
}

impl Default for Fetch {
    /// HTTPS only, 4 MiB, 10 s, 3 redirects, no cache, online.
    fn default() -> Self {
        Self {
            allow_http: false,
            max_bytes: 4 << 20,
            timeout: Duration::from_secs(10),
            max_redirects: 3,
            cache_dir: None,
            offline: false,
        }
    }
}

/// Why a schema could not be fetched.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// Not an `http://` or `https://` URL.
    #[error("only https:// URLs (and http:// when allowed) are fetched")]
    Scheme,
    /// A plain `http://` URL, or a redirect to one, without
    /// [`Fetch::allow_http`].
    #[error("plain HTTP is refused unless allowed")]
    PlainHttp,
    /// The body is larger than [`Fetch::max_bytes`].
    #[error("larger than {limit} bytes")]
    TooLarge {
        /// The limit.
        limit: u64,
    },
    /// The request took longer than [`Fetch::timeout`].
    #[error("timed out")]
    Timeout,
    /// More redirects than [`Fetch::max_redirects`].
    #[error("more than {limit} redirects")]
    TooManyRedirects {
        /// The limit.
        limit: u32,
    },
    /// The server answered with an error status.
    #[error("HTTP status {0}")]
    Status(u16),
    /// The schema includes other files; a fetched schema must be
    /// self-contained.
    #[error("the schema includes other files; a fetched schema must be self-contained")]
    Includes,
    /// The body is not UTF-8 text.
    #[error("not UTF-8 text")]
    NotUtf8,
    /// Offline, and the URL is not in the cache.
    #[error("not in the schema cache")]
    NotCached,
    /// The cache could not be read or written.
    #[error("schema cache {}: {source}", path.display())]
    Cache {
        /// The cache file.
        path: PathBuf,
        /// The I/O error.
        source: std::io::Error,
    },
    /// Any other failure: connection, TLS, protocol.
    #[error("{0}")]
    Transport(String),
}

impl CatalogueBuilder {
    /// Fetch a schema from `url` and load it, with the limits of `fetch`:
    /// HTTPS only unless plain HTTP is allowed, a size cap, a time limit and
    /// a redirect cap. A fetched schema must be self-contained: one that
    /// includes other files is refused, since inline XML would resolve them
    /// on this machine. With a cache directory, the schema is kept under a
    /// hash of the URL and can be read back offline; a cached copy is
    /// checked again when read.
    ///
    /// # Errors
    ///
    /// [`CatalogueError::Fetch`] when it cannot be fetched;
    /// [`CatalogueError::Schema`] or [`CatalogueError::Unsupported`] when it
    /// does not load.
    pub fn url(self, url: &str, fetch: &Fetch) -> Result<Self, CatalogueError> {
        let text = fetch_text(url, fetch).map_err(|source| CatalogueError::Fetch {
            url: url.to_string(),
            source,
        })?;
        self.xml(url, &text)
    }
}

fn fetch_text(url: &str, fetch: &Fetch) -> Result<String, FetchError> {
    let scheme = url.split_once("://").map(|(s, _)| s.to_ascii_lowercase());
    match scheme.as_deref() {
        Some("https") => {}
        Some("http") if fetch.allow_http => {}
        Some("http") => return Err(FetchError::PlainHttp),
        _ => return Err(FetchError::Scheme),
    }
    let cached = fetch
        .cache_dir
        .as_ref()
        .map(|dir| dir.join(format!("{:016x}", fnv1a(url.as_bytes()))));
    if fetch.offline {
        let path = cached.ok_or(FetchError::NotCached)?;
        return read_cached(&path, url, fetch.max_bytes);
    }
    let text = download(url, fetch)?;
    refuse_includes(&text)?;
    if let Some(path) = cached {
        // The `.url` file last: an entry is read back only once it names the
        // URL, so a first write cut short leaves a miss. Each file is written
        // aside and renamed into place, so a refresh cut short (or read
        // meanwhile) leaves the old entry whole, never a half schema.
        for (file, contents) in [("xml", text.as_str()), ("url", url)] {
            let path = path.with_extension(file);
            let aside = path.with_extension(format!("{file}.{}.tmp", std::process::id()));
            std::fs::write(&aside, contents)
                .and_then(|()| std::fs::rename(&aside, &path))
                .map_err(|source| FetchError::Cache { path, source })?;
        }
    }
    Ok(text)
}

/// The cached schema for `url`; its `.url` file must name the same URL (a
/// hash collision is a miss) and its text passes the same checks again.
fn read_cached(path: &Path, url: &str, max_bytes: u64) -> Result<String, FetchError> {
    let named = std::fs::read_to_string(path.with_extension("url"));
    if !named.is_ok_and(|named| named == url) {
        return Err(FetchError::NotCached);
    }
    let xml = path.with_extension("xml");
    let cache = |source| FetchError::Cache {
        path: xml.clone(),
        source,
    };
    let size = std::fs::metadata(&xml).map_err(cache)?.len();
    if size > max_bytes {
        return Err(FetchError::TooLarge { limit: max_bytes });
    }
    let bytes = std::fs::read(&xml).map_err(cache)?;
    let text = String::from_utf8(bytes).map_err(|_| FetchError::NotUtf8)?;
    refuse_includes(&text)?;
    Ok(text)
}

fn download(url: &str, fetch: &Fetch) -> Result<String, FetchError> {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(!fetch.allow_http)
        .max_redirects(fetch.max_redirects)
        .max_redirects_will_error(true)
        .timeout_global(Some(fetch.timeout))
        .tls_config(tls)
        .build()
        .into();
    let error = |e: ureq::Error| match e {
        ureq::Error::Timeout(_) => FetchError::Timeout,
        ureq::Error::TooManyRedirects => FetchError::TooManyRedirects {
            limit: fetch.max_redirects,
        },
        ureq::Error::BodyExceedsLimit(_) => FetchError::TooLarge {
            limit: fetch.max_bytes,
        },
        ureq::Error::StatusCode(code) => FetchError::Status(code),
        ureq::Error::RequireHttpsOnly(_) => FetchError::PlainHttp,
        other => FetchError::Transport(other.to_string()),
    };
    let mut response = agent.get(url).call().map_err(error)?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(fetch.max_bytes)
        .read_to_vec()
        .map_err(error)?;
    String::from_utf8(bytes).map_err(|_| FetchError::NotUtf8)
}

/// Any element named `include`, in any namespace. A document that does not
/// parse is left to the schema parser, which uses the same XML parser with
/// the same options and so fails too.
fn refuse_includes(text: &str) -> Result<(), FetchError> {
    let includes = roxmltree::Document::parse(text).is_ok_and(|doc| {
        doc.descendants()
            .any(|n| n.is_element() && n.tag_name().name() == "include")
    });
    if includes {
        return Err(FetchError::Includes);
    }
    Ok(())
}

/// FNV-1a, 64 bits: a stable cache file name for a URL.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}
