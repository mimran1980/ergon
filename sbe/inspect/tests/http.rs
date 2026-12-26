//! T12: schemas from a URL (`http` feature). Every server is a local listener
//! the test starts; nothing reaches the internet.
#![cfg(feature = "http")]

mod common;

use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::{TestResult, car_sample, repo};
use ergo_sbe_inspect::{Catalogue, CatalogueError, Fetch, FetchError, Inspector};

/// How the local server answers each request.
#[derive(Clone)]
enum Answer {
    /// 200 with this body.
    Body(Vec<u8>),
    /// A redirect to the same path, for ever.
    RedirectLoop,
    /// Read the request, then say nothing for this long.
    Silence(Duration),
    /// Headers at once, then the body one byte at a time, this far apart.
    Drip(Vec<u8>, Duration),
    /// The body in chunks of this size, with no `Content-Length`.
    Chunked(Vec<u8>, usize),
}

/// A local HTTP/1.1 server on an ephemeral port; counts the requests it read.
struct Server {
    port: u16,
    requests: Arc<AtomicUsize>,
}

impl Server {
    fn start(answer: Answer) -> Result<Self, Box<dyn Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let requests = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let answer = answer.clone();
                let count = Arc::clone(&count);
                std::thread::spawn(move || serve(stream, &answer, &count));
            }
        });
        Ok(Self { port, requests })
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

fn serve(stream: TcpStream, answer: &Answer, count: &AtomicUsize) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut path = String::new();
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
        if path.is_empty() {
            path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
        }
        if line == "\r\n" {
            break;
        }
        line.clear();
    }
    count.fetch_add(1, Ordering::SeqCst);
    let response = match answer {
        Answer::Body(body) => {
            let mut r = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .into_bytes();
            r.extend(body);
            r
        }
        Answer::RedirectLoop => format!(
            "HTTP/1.1 302 Found\r\nLocation: {path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_bytes(),
        Answer::Silence(how_long) => {
            std::thread::sleep(*how_long);
            return;
        }
        Answer::Drip(body, gap) => {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            if writer.write_all(head.as_bytes()).is_err() {
                return;
            }
            for b in body {
                std::thread::sleep(*gap);
                if writer.write_all(&[*b]).and_then(|()| writer.flush()).is_err() {
                    return;
                }
            }
            return;
        }
        Answer::Chunked(body, size) => {
            let mut r = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
            for chunk in body.chunks((*size).max(1)) {
                r.extend(format!("{:x}\r\n", chunk.len()).bytes());
                r.extend(chunk);
                r.extend(b"\r\n");
            }
            r.extend(b"0\r\n\r\n");
            r
        }
    };
    let _ = writer.write_all(&response);
}

fn car_xml() -> PathBuf {
    repo().join("sbe/tests/fixtures/schemas/car.xml")
}

/// A fresh, empty directory under cargo's per-test scratch root.
fn scratch(name: &str) -> Result<PathBuf, Box<dyn Error>> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("http-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn plain(cache: Option<PathBuf>) -> Fetch {
    Fetch {
        allow_http: true,
        cache_dir: cache,
        ..Fetch::default()
    }
}

/// The fetch error inside a load error, or the load error as text.
fn fetch_error(
    result: Result<ergo_sbe_inspect::CatalogueBuilder, CatalogueError>,
) -> Result<FetchError, String> {
    match result {
        Err(CatalogueError::Fetch { source, .. }) => Ok(source),
        Err(other) => Err(format!("not a fetch error: {other}")),
        Ok(_) => Err("loaded".into()),
    }
}

#[test]
fn a_schema_is_fetched_cached_and_read_back_offline() -> TestResult {
    let server = Server::start(Answer::Body(std::fs::read(car_xml())?))?;
    let cache = scratch("cache")?;
    let url = server.url("/car.xml");
    let catalogue = Catalogue::builder()
        .url(&url, &plain(Some(cache.clone())))?
        .build()?;
    let car = car_sample()?.bytes;
    let reading = Inspector::new(&catalogue).inspect(&car);
    assert!(reading.compact().to_string().starts_with("Exact Car {"));
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
    // Offline: read from the cache, no request made.
    let offline = Fetch {
        offline: true,
        ..plain(Some(cache))
    };
    let catalogue = Catalogue::builder().url(&url, &offline)?.build()?;
    assert_eq!(catalogue.schemas().count(), 1);
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
    // Offline, another URL: not cached.
    let missing = fetch_error(Catalogue::builder().url(&server.url("/other.xml"), &offline))?;
    assert!(matches!(missing, FetchError::NotCached), "{missing}");
    Ok(())
}

#[test]
fn plain_http_is_refused_without_the_flag_and_never_connects() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = format!("http://127.0.0.1:{}/car.xml", listener.local_addr()?.port());
    let error = fetch_error(Catalogue::builder().url(&url, &Fetch::default()))?;
    assert!(matches!(error, FetchError::PlainHttp), "{error}");
    let accepted = listener.accept();
    assert!(
        matches!(&accepted, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "a connection was made: {accepted:?}"
    );
    for url in ["ftp://127.0.0.1/car.xml", "file:///etc/hosts"] {
        let error = fetch_error(Catalogue::builder().url(url, &plain(None)))?;
        assert!(matches!(error, FetchError::Scheme), "{url}: {error}");
    }
    Ok(())
}

#[test]
fn a_body_over_the_size_cap_is_refused() -> TestResult {
    let server = Server::start(Answer::Body(vec![b' '; 5000]))?;
    let fetch = Fetch {
        max_bytes: 1000,
        ..plain(None)
    };
    let error = fetch_error(Catalogue::builder().url(&server.url("/big.xml"), &fetch))?;
    assert!(
        matches!(error, FetchError::TooLarge { limit: 1000 }),
        "{error}"
    );
    Ok(())
}

#[test]
fn a_server_that_never_answers_times_out() -> TestResult {
    let server = Server::start(Answer::Silence(Duration::from_secs(30)))?;
    let fetch = Fetch {
        timeout: Duration::from_millis(300),
        ..plain(None)
    };
    let started = Instant::now();
    let error = fetch_error(Catalogue::builder().url(&server.url("/slow.xml"), &fetch))?;
    assert!(matches!(error, FetchError::Timeout), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
    Ok(())
}

/// The time limit covers the whole request: a body that keeps arriving,
/// slowly, is cut off too.
#[test]
fn a_body_that_drips_in_times_out() -> TestResult {
    let server = Server::start(Answer::Drip(vec![b' '; 100], Duration::from_millis(100)))?;
    let fetch = Fetch {
        timeout: Duration::from_millis(500),
        ..plain(None)
    };
    let started = Instant::now();
    let error = fetch_error(Catalogue::builder().url(&server.url("/drip.xml"), &fetch))?;
    assert!(matches!(error, FetchError::Timeout), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    Ok(())
}

/// The size cap holds with no `Content-Length` to warn of it.
#[test]
fn a_chunked_body_over_the_size_cap_is_refused() -> TestResult {
    let server = Server::start(Answer::Chunked(vec![b' '; 5000], 256))?;
    let fetch = Fetch {
        max_bytes: 1000,
        ..plain(None)
    };
    let error = fetch_error(Catalogue::builder().url(&server.url("/big.xml"), &fetch))?;
    assert!(
        matches!(error, FetchError::TooLarge { limit: 1000 }),
        "{error}"
    );
    Ok(())
}

/// A cache entry grown past the size cap on disk is refused when read.
#[test]
fn a_cached_file_over_the_size_cap_is_refused() -> TestResult {
    let server = Server::start(Answer::Body(std::fs::read(car_xml())?))?;
    let cache = scratch("oversize")?;
    let url = server.url("/car.xml");
    Catalogue::builder().url(&url, &plain(Some(cache.clone())))?;
    for entry in std::fs::read_dir(&cache)? {
        let path = entry?.path();
        if path.extension().is_some_and(|x| x == "xml") {
            let mut text = std::fs::read_to_string(&path)?;
            text.push_str(&" ".repeat(100_000));
            std::fs::write(&path, text)?;
        }
    }
    let offline = Fetch {
        offline: true,
        max_bytes: 50_000,
        ..plain(Some(cache))
    };
    let error = fetch_error(Catalogue::builder().url(&url, &offline))?;
    assert!(
        matches!(error, FetchError::TooLarge { limit: 50_000 }),
        "{error}"
    );
    Ok(())
}

// No test here for a redirect from `https://` to `http://`: the first hop
// must be HTTPS that the platform verifier trusts, so a local test server
// needs its root certificate installed in the system's trust store, a change
// to the machine a test may not make. The refusal is ureq's: `fetch.rs` sets
// `https_only` unless `--allow-http`, and ureq 3.5.2 checks it on every hop
// (`run.rs`, `call_run` per redirect, refusing a URI that is not HTTPS).

#[test]
fn a_redirect_loop_stops_at_the_cap() -> TestResult {
    let server = Server::start(Answer::RedirectLoop)?;
    let fetch = Fetch {
        max_redirects: 2,
        ..plain(None)
    };
    let error = fetch_error(Catalogue::builder().url(&server.url("/loop.xml"), &fetch))?;
    assert!(
        matches!(error, FetchError::TooManyRedirects { limit: 2 }),
        "{error}"
    );
    assert_eq!(
        server.requests.load(Ordering::SeqCst),
        3,
        "the first request and two redirects"
    );
    Ok(())
}

#[test]
fn a_dtd_bomb_fails_cleanly() -> TestResult {
    let bomb = r#"<?xml version="1.0"?>
<!DOCTYPE lolz [
  <!ENTITY lol "lol">
  <!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">
  <!ENTITY lol3 "&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;">
  <!ENTITY lol4 "&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;&lol3;">
]>
<messageSchema package="&lol4;" id="1" version="0"/>"#;
    let server = Server::start(Answer::Body(bomb.as_bytes().to_vec()))?;
    match Catalogue::builder().url(&server.url("/bomb.xml"), &plain(None)) {
        Err(CatalogueError::Schema { source, .. }) => {
            assert!(source.to_string().contains("DTD"), "{source}");
        }
        Err(other) => return Err(format!("not a schema error: {other}").into()),
        Ok(_) => return Err("the bomb loaded".into()),
    }
    Ok(())
}

#[test]
fn a_fetched_schema_with_an_include_is_refused() -> TestResult {
    let xml = std::fs::read_to_string(car_xml())?.replacen(
        "<types>",
        r#"<xi:include xmlns:xi="http://www.w3.org/2001/XInclude" href="/etc/hosts"/><types>"#,
        1,
    );
    let server = Server::start(Answer::Body(xml.into_bytes()))?;
    let error = fetch_error(Catalogue::builder().url(&server.url("/inc.xml"), &plain(None)))?;
    assert!(matches!(error, FetchError::Includes), "{error}");
    Ok(())
}

#[test]
fn a_cached_file_is_checked_again_when_read() -> TestResult {
    // A cache entry changed on disk to hold an include is refused offline.
    let server = Server::start(Answer::Body(std::fs::read(car_xml())?))?;
    let cache = scratch("recheck")?;
    let url = server.url("/car.xml");
    Catalogue::builder().url(&url, &plain(Some(cache.clone())))?;
    let entries: Vec<PathBuf> = std::fs::read_dir(&cache)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "xml"))
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    for path in &entries {
        let text = std::fs::read_to_string(path)?.replacen(
            "<types>",
            r#"<include href="x.xml"/><types>"#,
            1,
        );
        std::fs::write(path, text)?;
    }
    let offline = Fetch {
        offline: true,
        ..plain(Some(cache))
    };
    let error = fetch_error(Catalogue::builder().url(&url, &offline))?;
    assert!(matches!(error, FetchError::Includes), "{error}");
    Ok(())
}

#[test]
fn https_to_a_plain_listener_is_a_typed_error() -> TestResult {
    let server = Server::start(Answer::Body(b"not TLS".to_vec()))?;
    let url = format!("https://127.0.0.1:{}/car.xml", server.port);
    let fetch = Fetch {
        timeout: Duration::from_secs(5),
        ..Fetch::default()
    };
    let error = fetch_error(Catalogue::builder().url(&url, &fetch))?;
    assert!(matches!(error, FetchError::Transport(_)), "{error}");
    Ok(())
}

#[test]
fn the_filter_fetches_a_schema_url() -> TestResult {
    let server = Server::start(Answer::Body(std::fs::read(car_xml())?))?;
    let url = server.url("/car.xml");
    let cache = scratch("cli")?;
    let run = |args: &[&str]| -> Result<std::process::Output, Box<dyn Error>> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sbe-inspect"))
            .args(args)
            .env("XDG_CACHE_HOME", &cache)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().ok_or("no stdin")?;
        // A run that refuses its arguments can end before it reads its input.
        match stdin.write_all(&car_sample()?.bytes) {
            Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => return Err(e.into()),
            _ => drop(stdin),
        }
        Ok(child.wait_with_output()?)
    };
    let refused = run(&[&url])?;
    assert_eq!(refused.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("--allow-http"), "{stderr}");
    assert_eq!(server.requests.load(Ordering::SeqCst), 0);
    let fetched = run(&[&url, "--allow-http", "--format", "compact"])?;
    assert_eq!(
        fetched.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&fetched.stderr)
    );
    let mut want = String::new();
    std::fs::File::open(repo().join("sbe/inspect/tests/book/car.compact.txt"))?
        .read_to_string(&mut want)?;
    assert_eq!(String::from_utf8(fetched.stdout)?, want);
    // A plain-HTTP URL needs the flag even from the cache.
    let refused = run(&[&url, "--offline"])?;
    assert_eq!(refused.status.code(), Some(2));
    let offline = run(&[&url, "--allow-http", "--offline", "--format", "compact"])?;
    assert_eq!(
        offline.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&offline.stderr)
    );
    assert_eq!(String::from_utf8(offline.stdout)?, want);
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
    Ok(())
}
