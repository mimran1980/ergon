//! Read-only Kubernetes snapshots for the local passive viewer.

use std::cell::Cell;
use std::fs::{self, DirBuilder};
use std::io::{self, BufRead as _, Read as _};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Deserialize;

mod process;
mod transfer;

use process::{Kubectl, System};
use transfer::{Discovery, Ranged, Tar};

const MAX_PODS: usize = 128;
const MAX_MOUNTS: usize = 12;
const API_BYTES: usize = 1 << 20;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_EXECS: u8 = 24;
const MIN_REFRESH_SECONDS: u64 = 30;
const EXEC_HINT: &str = "Use --container to name a non-driver container with a read-only Aeron mount, or --exec-in-pod to allow reads in the pod's container cgroup. For live monitoring use the read-only DaemonSet or sidecar viewer.";

/// Arguments specific to a Kubernetes snapshot.
#[derive(Clone, Debug, Default, clap::Args)]
pub struct Options {
    /// Pod to read. Omit to pick a running pod in the namespace.
    #[arg(conflicts_with_all = ["embedded", "write", "control", "aeron_dir", "archive_dir", "watch"])]
    pub pod: Option<String>,
    /// Kubernetes namespace (default: the context's namespace).
    #[arg(short, long)]
    pub namespace: Option<String>,
    /// Kubernetes context (default: kubectl's current context at startup).
    #[arg(long)]
    pub context: Option<String>,
    /// Allow exec in this non-driver container with a read-only Aeron mount.
    #[arg(short, long)]
    pub container: Option<String>,
    /// Allow exec without a read-only Aeron mount, including in latency-critical
    /// and production-named pods. Exec uses the container's CPU and memory.
    #[arg(long)]
    pub exec_in_pod: bool,
    /// Absolute path of the remote Aeron directory (default: discover it).
    #[arg(long, value_name = "DIR")]
    pub driver_dir: Option<String>,
    /// Allow a bounded whole-file tar transfer over 8 MiB.
    #[arg(long)]
    pub yes: bool,
    /// Repeat snapshots, waiting this many seconds between captures (30 to 3600).
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(MIN_REFRESH_SECONDS..=3600))]
    pub refresh: Option<u64>,
    /// Include up to 4 MiB of term data for this stream's log buffer. Prefer a local publication to an image of the same session.
    #[arg(long, value_name = "STREAM_ID", allow_negative_numbers = true)]
    pub log_stream: Option<i32>,
    /// Choose the log-buffer session when the stream has several.
    #[arg(
        long,
        requires = "log_stream",
        value_name = "SESSION_ID",
        allow_negative_numbers = true
    )]
    pub log_session: Option<i32>,
    /// Include bounded archive files from the same container.
    #[arg(long)]
    pub archive: bool,
    /// Absolute path of the remote archive directory (default: discover it).
    #[arg(long, requires = "archive", value_name = "DIR")]
    pub remote_archive_dir: Option<String>,
    /// Include one named recording segment, up to 16 MiB.
    #[arg(long, requires = "archive", value_name = "ID-BASE.rec")]
    pub recording_segment: Option<String>,
}

/// A complete capture that can be opened with the passive file readers.
#[derive(Debug)]
pub struct Captured {
    /// Directory holding the driver's files.
    pub dir: PathBuf,
    /// Directory holding the requested archive files, if any.
    pub archive: Option<PathBuf>,
    /// Capture start, as milliseconds since the Unix epoch.
    pub taken_ms: i64,
    /// Any limits reached while reading the files.
    pub notes: Vec<String>,
}

/// A selected pod and its pinned kubectl context.
pub struct Snapshotter {
    options: Options,
    cache: PathBuf,
}

impl Snapshotter {
    /// Select a pod and locate the snapshot cache. With no pod and several
    /// candidates, an interactive caller can pick from a numbered list.
    ///
    /// # Errors
    ///
    /// Invalid arguments, an unavailable cache or a failed kubectl lookup.
    pub fn new(options: Options, interactive: bool) -> Result<Self, String> {
        validate(&options)?;
        let cache = cache_path()?;
        Self::new_with(&System::default(), options, cache, interactive)
    }

    fn new_with(
        kubectl: &impl Kubectl,
        mut options: Options,
        cache: PathBuf,
        interactive: bool,
    ) -> Result<Self, String> {
        require_exec_opt_in(&options)?;
        options.context = Some(resolve_context(kubectl, options.context.as_deref())?);
        if options.pod.is_none() {
            let (name, ns) = pick_pod(kubectl, &options, interactive)?;
            options.pod = Some(name);
            options.namespace = Some(ns);
        }
        Ok(Self { options, cache })
    }

    /// Capture a fresh snapshot. Only the first call should be interactive.
    ///
    /// # Errors
    ///
    /// Discovery failed, the transfer was interrupted or exceeded a bound,
    /// a file changed during the transfer, or the local copy failed.
    pub fn take(
        &mut self,
        interactive: bool,
        mut notice: impl FnMut(&str),
    ) -> Result<Captured, String> {
        self.take_with(&System::default(), interactive, &mut notice)
    }

    fn take_with(
        &mut self,
        kubectl: &impl Kubectl,
        interactive: bool,
        notice: &mut dyn FnMut(&str),
    ) -> Result<Captured, String> {
        let (snapshot, target) = capture(kubectl, &self.cache, &self.options, interactive, notice)?;
        self.options.namespace = Some(target.namespace);
        self.options.container = Some(target.container);
        Ok(snapshot)
    }

    /// Capture again in the background, with one transfer in progress and
    /// one result waiting for the viewer at most. Retain `first` for the
    /// session and prune older snapshots once the viewer switches away.
    ///
    /// # Errors
    ///
    /// The worker thread could not be started.
    pub fn refresh(mut self, period: Duration, first: &Captured) -> io::Result<Refresh> {
        let period = period.max(Duration::from_secs(MIN_REFRESH_SECONDS));
        Refresh::spawn(period, first.dir.clone(), move |cancelled| {
            let mut output = Vec::new();
            match self.take_with(&System(cancelled), false, &mut |line| {
                output.push(line.to_owned());
            }) {
                Ok(mut snapshot) => {
                    snapshot.notes.splice(..0, output);
                    Ok(snapshot)
                }
                Err(why) => {
                    output.push(why);
                    Err(output.join(" "))
                }
            }
        })
    }
}

impl Refresh {
    fn spawn(
        period: Duration,
        first: PathBuf,
        mut capture: impl FnMut(&AtomicBool) -> Result<Captured, String> + Send + 'static,
    ) -> io::Result<Self> {
        let (applied, applying) = mpsc::channel();
        let (send, receive) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let worker = std::thread::Builder::new()
            .name("k8s-snapshot".into())
            .spawn(move || {
                let mut current = first.clone();
                let mut delay = period;
                let mut failures = 0;
                while applying.recv_timeout(delay) == Err(mpsc::RecvTimeoutError::Timeout) {
                    let snapshot = match capture(&worker_cancelled) {
                        Ok(snapshot) => snapshot,
                        Err(why) => {
                            failures += 1;
                            delay = delay
                                .saturating_mul(2)
                                .min(period.max(Duration::from_mins(5)));
                            let status = if failures == 3 {
                                "refresh stopped after three consecutive failures".into()
                            } else {
                                format!("retry in {delay:?}")
                            };
                            if send.send(Err(format!("{why}; {status}"))).is_err() || failures == 3
                            {
                                break;
                            }
                            continue;
                        }
                    };
                    let next = snapshot.dir.clone();
                    if send.send(Ok(snapshot)).is_err() || applying.recv().is_err() {
                        break;
                    }
                    let previous = std::mem::replace(&mut current, next);
                    if previous != first
                        && let Err(e) = fs::remove_dir_all(&previous)
                        && e.kind() != io::ErrorKind::NotFound
                    {
                        let _ = send.send(Err(format!(
                            "cannot prune {}: {e}; refresh stopped",
                            previous.display()
                        )));
                        break;
                    }
                    delay = period;
                    failures = 0;
                }
            })?;
        Ok(Self {
            receive: Some(receive),
            applied: Some(applied),
            cancelled,
            worker: Some(worker),
        })
    }
}

/// The background snapshot loop. Dropping it cancels any subprocess and waits
/// for an incomplete capture to be removed.
pub struct Refresh {
    receive: Option<Receiver<Result<Captured, String>>>,
    applied: Option<Sender<()>>,
    cancelled: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Refresh {
    /// Apply a ready result. After `apply` returns from a success, the worker
    /// may remove the previous snapshot, so switch readers inside `apply`.
    pub fn poll<T>(&self, apply: impl FnOnce(Result<Captured, String>) -> T) -> Option<T> {
        let next = self.receive.as_ref()?.try_recv().ok()?;
        let advanced = next.is_ok();
        let result = apply(next);
        if advanced && let Some(applied) = &self.applied {
            let _ = applied.send(());
        }
        Some(result)
    }

    /// Whether the worker has stopped. A result may still be waiting in `poll`.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Refresh {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        drop(self.applied.take());
        drop(self.receive.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn cache_path() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
        .ok_or("cannot locate the local cache; set XDG_CACHE_HOME to an absolute path")?;
    Ok(base.join("ergo-aeron").join("snapshots"))
}

fn validate(options: &Options) -> Result<(), String> {
    for name in [&options.pod, &options.namespace, &options.container]
        .into_iter()
        .flatten()
    {
        validate_name(name)?;
    }
    for path in [&options.driver_dir, &options.remote_archive_dir]
        .into_iter()
        .flatten()
    {
        validate_path(path)?;
    }
    if let Some(segment) = &options.recording_segment {
        let parsed = segment.strip_suffix(".rec").and_then(|s| s.split_once('-'));
        if !parsed.is_some_and(|parts| {
            <[&str; 2]>::from(parts)
                .iter()
                .all(|s| !s.is_empty() && s.len() <= 19 && s.bytes().all(|b| b.is_ascii_digit()))
        }) {
            return Err("a recording segment must be named ID-BASE.rec (both numbers)".into());
        }
    }
    Ok(())
}

fn require_exec_opt_in(options: &Options) -> Result<(), String> {
    crate::safe::allow("k8s snapshot exec")?;
    if options.container.is_none() && !options.exec_in_pod {
        return Err(format!(
            "Kubernetes snapshot requires opt-in to pod exec. {EXEC_HINT}"
        ));
    }
    Ok(())
}

fn resolve_context(kubectl: &impl Kubectl, explicit: Option<&str>) -> Result<String, String> {
    let current;
    let context = if let Some(name) = explicit {
        name
    } else {
        let args = ["config".into(), "current-context".into()];
        current = kubectl
            .run(&args, 4096, false, Duration::from_secs(5))
            .map_err(|e| {
                format!("cannot resolve kubectl current-context: {e}; supply --context")
            })?;
        let text = std::str::from_utf8(&current)
            .map_err(|_| "kubectl current-context is not valid UTF-8; supply --context")?;
        text.strip_suffix('\n').unwrap_or(text)
    };
    if context.trim().is_empty() || context.len() > 4096 || context.chars().any(char::is_control) {
        return Err("invalid Kubernetes context; supply --context with a nonempty name".into());
    }
    Ok(context.to_owned())
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.len() <= 253
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
    {
        Ok(())
    } else {
        Err(format!(
            "invalid Kubernetes name: {}",
            crate::tables::clean(name)
        ))
    }
}

fn validate_path(path: &str) -> Result<(), String> {
    if path.len() <= 1024
        && path.starts_with('/')
        && path.bytes().all(|b| !b.is_ascii_control())
        && path.split('/').all(|part| part != "." && part != "..")
    {
        Ok(())
    } else {
        Err("remote paths must be absolute, at most 1024 bytes, with no control characters or dot components".into())
    }
}

#[derive(Deserialize)]
struct Identity {
    name: String,
    namespace: String,
}

#[derive(Deserialize)]
struct Pod {
    metadata: PodMetadata,
    spec: PodSpec,
}

#[derive(Deserialize)]
struct PodMetadata {
    #[serde(flatten)]
    identity: Identity,
    #[serde(default)]
    labels: std::collections::HashMap<String, String>,
}

#[derive(Deserialize)]
struct PodSpec {
    containers: Vec<Container>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Container {
    name: String,
    #[serde(default)]
    volume_mounts: Vec<Mount>,
    #[serde(default)]
    env: Vec<Variable>,
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Mount {
    mount_path: String,
    #[serde(default)]
    read_only: bool,
}

#[derive(Deserialize)]
struct Variable {
    name: String,
    value: Option<String>,
}

fn kubectl_flags(args: &mut Vec<String>, context: &str, namespace: Option<&str>) {
    args.push(format!("--context={context}"));
    if let Some(namespace) = namespace {
        args.push(format!("--namespace={namespace}"));
    }
}

fn get(kubectl: &impl Kubectl, options: &Options, operands: &[&str]) -> io::Result<Vec<u8>> {
    let mut args = vec!["get".to_owned(), "--request-timeout=15s".to_owned()];
    kubectl_flags(
        &mut args,
        options
            .context
            .as_deref()
            .ok_or_else(|| io::Error::other("kubectl context was not resolved"))?,
        options.namespace.as_deref(),
    );
    args.extend(operands.iter().map(ToString::to_string));
    kubectl.run(&args, API_BYTES, false, Duration::from_secs(15))
}

fn pick_pod(
    kubectl: &impl Kubectl,
    options: &Options,
    interactive: bool,
) -> Result<(String, String), String> {
    let bytes = get(
        kubectl,
        options,
        &[
            "pods",
            "--field-selector=status.phase=Running",
            "--chunk-size=0",
            r#"-o=jsonpath={range .items[*]}{.metadata.name}{"\t"}{.metadata.namespace}{"\n"}{end}"#,
        ],
    )
    .map_err(|e| {
        if e.kind() == io::ErrorKind::FileTooLarge {
            "kubectl pod list exceeded the 1 MiB output limit; supply a pod name and namespace"
                .into()
        } else {
            format!("cannot list running pods: {e}")
        }
    })?;
    let list =
        std::str::from_utf8(&bytes).map_err(|e| format!("cannot read kubectl's pod list: {e}"))?;
    let count = list.lines().count();
    if count == 0 || count > MAX_PODS {
        return Err(format!(
            "found {count} running pods; supply a pod name and namespace"
        ));
    }
    let mut pods = Vec::with_capacity(count);
    for row in list.lines() {
        let (name, namespace) = row
            .split_once('\t')
            .ok_or("kubectl returned a malformed pod list")?;
        validate_name(name)?;
        validate_name(namespace)?;
        pods.push((name, namespace));
    }
    let index = pick("pod", pods.iter().map(|&(name, _)| name), interactive)?;
    pods.get(index)
        .map(|&(name, namespace)| (name.into(), namespace.into()))
        .ok_or_else(|| "pod selection is outside the list".into())
}

fn pick<'a>(
    what: &str,
    choices: impl Iterator<Item = &'a str>,
    interactive: bool,
) -> Result<usize, String> {
    let choices: Vec<_> = choices.collect();
    if choices.len() == 1 {
        return Ok(0);
    }
    let list = choices
        .iter()
        .enumerate()
        .map(|(i, name)| format!("{} {name}", i + 1))
        .collect::<Vec<_>>()
        .join("\n");
    if !interactive {
        return Err(format!("select a {what} explicitly:\n{list}"));
    }
    crate::cli::report(format_args!("Choose a {what}:\n{list}"));
    let mut input = String::new();
    io::stdin()
        .lock()
        .take(128)
        .read_line(&mut input)
        .map_err(|e| e.to_string())?;
    input
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|i| (1..=choices.len()).contains(i))
        .map(|i| i - 1)
        .ok_or_else(|| format!("choose a number from 1 to {}", choices.len()))
}

struct Target {
    namespace: String,
    pod: String,
    container: String,
    context: String,
    restricted_mounts: Option<Vec<Mount>>,
    deadline: Instant,
    execs: Cell<u8>,
    timed_out: Cell<bool>,
}

impl Target {
    fn source_allowed(&self, path: &str) -> Result<(), String> {
        validate_path(path)?;
        if let Some(mounts) = &self.restricted_mounts
            && !on_read_only_mount(mounts, path)
        {
            return Err(format!(
                "{path} is outside the container's read-only mounts. {EXEC_HINT}"
            ));
        }
        Ok(())
    }

    fn exec(
        &self,
        kubectl: &impl Kubectl,
        command: Vec<String>,
        limit: usize,
        prefix: bool,
    ) -> Result<Vec<u8>, String> {
        crate::safe::allow("k8s snapshot exec")?;
        let stage = match command.as_slice() {
            [sh, flag, _, name, ..] if sh == "sh" && flag == "-c" => name,
            _ => "tar transfer",
        };
        let timeout = time_left(self.deadline, stage)?;
        let execs = self.execs.get();
        if execs >= MAX_EXECS {
            return Err(format!(
                "{stage}: reached the {MAX_EXECS} exec limit for this capture"
            ));
        }
        self.execs.set(execs + 1);
        let action = format!("kubectl exec ({stage})");
        let mut args = vec!["exec".into(), "--pod-running-timeout=5s".into()];
        kubectl_flags(&mut args, &self.context, Some(&self.namespace));
        args.extend([
            self.pod.clone(),
            "--container".into(),
            self.container.clone(),
            "--".into(),
        ]);
        args.extend(command);
        kubectl.run(&args, limit, prefix, timeout).map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut {
                self.timed_out.set(true);
            }
            format!("{action}: {e}")
        })
    }
}

fn time_left(deadline: Instant, stage: &str) -> Result<Duration, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(format!("{stage}: the 60 s snapshot deadline expired"));
    }
    Ok(left)
}

fn hint_paths(container: &Container, explicit: Option<&str>, archive: bool) -> Vec<String> {
    if let Some(path) = explicit {
        return vec![path.to_owned()];
    }
    let (env, java, leaf, defaults) = if archive {
        (
            "AERON_ARCHIVE_DIR",
            "-Daeron.archive.dir=",
            "archive",
            ["/aeron/archive", "/archive", "/dev/shm/aeron/archive"],
        )
    } else {
        (
            "AERON_DIR",
            "-Daeron.dir=",
            "driver",
            ["/aeron/driver", "/dev/shm/aeron", "/tmp/aeron"],
        )
    };
    let mut paths = Vec::new();
    let mut add = |path: &str| {
        let path = path.trim_end_matches('/');
        let path = if path.is_empty() { "/" } else { path };
        if validate_path(path).is_ok() && !paths.iter().any(|p| p == path) {
            paths.push(path.to_owned());
        }
    };
    for path in container
        .env
        .iter()
        .filter(|v| v.name == env)
        .filter_map(|v| v.value.as_deref())
        .chain(
            container
                .command
                .iter()
                .chain(&container.args)
                .filter_map(|s| s.strip_prefix(java)),
        )
        .take(4)
    {
        add(path);
    }
    for mount in container.volume_mounts.iter().take(MAX_MOUNTS) {
        let mount = mount.mount_path.trim_end_matches('/');
        if ["/aeron", "/dev/shm/aeron", "/tmp/aeron", "/archive"]
            .iter()
            .any(|root| Path::new(mount).starts_with(root))
        {
            add(mount);
            add(&format!("{mount}/{leaf}"));
        }
    }
    for dir in defaults {
        add(dir);
    }
    paths
}

fn on_read_only_mount(mounts: &[Mount], path: &str) -> bool {
    mounts
        .iter()
        .filter(|mount| Path::new(path).starts_with(&mount.mount_path))
        .max_by_key(|mount| Path::new(&mount.mount_path).components().count())
        .is_some_and(|mount| mount.read_only)
}

fn production_name(names: [&str; 3]) -> bool {
    let list = std::env::var_os(crate::safe::PATTERNS_VAR);
    !matches!(
        crate::safe::production_match(list.as_deref(), names.map(|name| ((), name))),
        Ok(None)
    )
}

fn select_container<'a>(
    pod: &'a Pod,
    options: &Options,
    context: &str,
    interactive: bool,
) -> Result<&'a Container, String> {
    let identity = &pod.metadata.identity;
    validate_name(&identity.namespace)?;
    if options.pod.as_deref() != Some(identity.name.as_str()) {
        return Err("kubectl returned a different pod".into());
    }
    if options
        .namespace
        .as_ref()
        .is_some_and(|ns| ns != &identity.namespace)
    {
        return Err("kubectl returned a different namespace".into());
    }
    let label = format!("{}/{}", identity.namespace, identity.name);
    if !options.exec_in_pod {
        let refusal = if pod
            .metadata
            .labels
            .get("ergon.io/latency")
            .is_some_and(|value| value == "hot")
        {
            Some("the pod is marked ergon.io/latency=hot")
        } else if production_name([context, &identity.namespace, &identity.name]) {
            Some("the context, namespace or pod name matches a production pattern")
        } else {
            None
        };
        if let Some(why) = refusal {
            return Err(format!(
                "Refusing exec in {label} (context {context}): {why}. {EXEC_HINT}"
            ));
        }
    }
    let container = if let Some(name) = &options.container {
        pod.spec
            .containers
            .iter()
            .find(|c| &c.name == name)
            .ok_or_else(|| format!("container {name} was not found in {label}"))?
    } else {
        let index = pick(
            "container",
            pod.spec.containers.iter().map(|c| c.name.as_str()),
            interactive,
        )?;
        pod.spec
            .containers
            .get(index)
            .ok_or("container selection is outside the list")?
    };
    validate_name(&container.name)?;
    if !options.exec_in_pod
        && container.command.iter().chain(&container.args).any(|arg| {
            arg.split(|c: char| c == '/' || c.is_ascii_whitespace())
                .any(|word| {
                    matches!(word, "aeronmd" | "aeron-driver")
                        || word.ends_with(".MediaDriver")
                        || word.ends_with(".ArchivingMediaDriver")
                })
        })
    {
        return Err(format!(
            "container {} runs a media driver. {EXEC_HINT}",
            container.name
        ));
    }
    Ok(container)
}

fn capture(
    kubectl: &impl Kubectl,
    cache: &Path,
    options: &Options,
    interactive: bool,
    notice: &mut dyn FnMut(&str),
) -> Result<(Captured, Target), String> {
    require_exec_opt_in(options)?;
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    let context = options
        .context
        .as_deref()
        .ok_or("kubectl context was not resolved")?;
    let pod_name = options.pod.as_deref().ok_or("select a pod first")?;
    let bytes = get(kubectl, options, &["pod", pod_name, "-o", "json"])
        .map_err(|e| format!("cannot read pod metadata: {e}"))?;
    let pod: Pod = serde_json::from_slice(&bytes)
        .map_err(|e| format!("cannot read kubectl's pod metadata: {e}"))?;
    let container = select_container(&pod, options, context, interactive)?;
    let mut paths = hint_paths(container, options.driver_dir.as_deref(), false);
    if !options.exec_in_pod {
        paths.retain(|path| {
            ["cnc.dat", "loss-report.dat"].into_iter().all(|name| {
                let path = format!("{path}/{name}");
                validate_path(&path).is_ok() && on_read_only_mount(&container.volume_mounts, &path)
            })
        });
        if paths.is_empty() {
            return Err(format!(
                "container {} has no read-only mount covering a candidate Aeron directory. Name the mounted path with --driver-dir. {EXEC_HINT}",
                container.name
            ));
        }
    }
    let target = Target {
        namespace: pod.metadata.identity.namespace.clone(),
        pod: pod.metadata.identity.name.clone(),
        container: container.name.clone(),
        context: context.to_owned(),
        restricted_mounts: (!options.exec_in_pod).then(|| container.volume_mounts.clone()),
        deadline,
        execs: Cell::new(0),
        timed_out: Cell::new(false),
    };
    let taken_ms = crate::now_ms();
    let opt_in = if options.exec_in_pod {
        "--exec-in-pod"
    } else {
        "--container"
    };
    notice(&format!(
        "Context {context}, pod {}/{}, container {}. {opt_in} enables read-only exec. Remote processes use the container's CPU and memory and can contend with a media driver there.",
        target.namespace, target.pod, target.container
    ));
    let only_paths = options.driver_dir.is_some() || !options.exec_in_pod;
    let source = discover(kubectl, &target, &paths, only_paths)?;
    target.source_allowed(&format!("{}/cnc.dat", source.dir()))?;
    notice(&format!("Reading {}.", source.dir()));
    if let Some(stream) = options.log_stream {
        notice(&format!(
            "Including the log tail for stream {stream} (up to 4 MiB)."
        ));
    }
    if options.archive {
        notice("Including archive files (up to 16 MiB per named file).");
    }
    let mut dest = Destination::new(cache)?;
    let mut notes = Vec::new();
    let archive_hints = hint_paths(container, options.remote_archive_dir.as_deref(), true);
    let archive = match source {
        Source::Ranges(ranged) => ranged.copy(
            kubectl,
            &target,
            options,
            &dest.path,
            &archive_hints,
            &mut notes,
        )?,
        Source::Tar(tar) => {
            if options.archive || options.log_stream.is_some() {
                return Err("archive and stream log capture need a container with ranged readers; tar fallback is for driver statistics files".into());
            }
            if !tar.copy(kubectl, &target, options.yes, &dest.path, notice)? {
                notes.push("Tar fallback captured cnc.dat; loss-report.dat was absent.".into());
            }
            None
        }
    };
    crate::read(&dest.path, taken_ms).map_err(|e| e.to_string())?;
    time_left(deadline, "local snapshot validation")?;
    dest.keep = true;
    Ok((
        Captured {
            dir: dest.path.clone(),
            archive,
            taken_ms,
            notes,
        },
        target,
    ))
}

enum Source {
    Ranges(Ranged),
    Tar(Tar),
}

impl Source {
    fn dir(&self) -> &str {
        match self {
            Self::Ranges(ranged) => &ranged.dir,
            Self::Tar(tar) => &tar.dir,
        }
    }
}

fn discover(
    kubectl: &impl Kubectl,
    target: &Target,
    paths: &[String],
    only_paths: bool,
) -> Result<Source, String> {
    let mut attempts = Vec::new();
    let tar_dir;
    let fallback = match transfer::probe(kubectl, target, paths, only_paths) {
        Ok(Discovery::Ranges(ranged)) => return Ok(Source::Ranges(ranged)),
        Ok(Discovery::Tar(dir)) => {
            tar_dir = [dir];
            &tar_dir
        }
        Err(why) => {
            if target.timed_out.get() {
                return Err(why);
            }
            attempts.push(format!("{}: {why}", paths.join(", ")));
            paths
        }
    };
    for dir in fallback.iter().take(4) {
        match Tar::probe(kubectl, target, dir.clone()) {
            Ok(Some(tar)) => return Ok(Source::Tar(tar)),
            Ok(None) => attempts.push(format!("tar found no cnc.dat in {dir}")),
            Err(why) => {
                attempts.push(format!("tar in {dir}: {why}"));
                break;
            }
        }
    }
    Err(format!(
        "cannot find a readable cnc.dat in {}: {}. Use --driver-dir to name the driver's mounted path.",
        target.container,
        attempts.join("; ")
    ))
}

struct Destination {
    path: PathBuf,
    keep: bool,
}

impl Destination {
    fn new(cache: &Path) -> Result<Self, String> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(cache)
            .map_err(|e| format!("cannot create snapshot cache {}: {e}", cache.display()))?;
        for _ in 0..8 {
            let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = cache.join(format!("{}-{}-{id}", crate::now_ms(), std::process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self { path, keep: false }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => {
                    return Err(format!(
                        "cannot create snapshot directory {}: {e}",
                        path.display()
                    ));
                }
            }
        }
        Err("could not allocate a new snapshot directory".into())
    }
}

impl Drop for Destination {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::io;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use clap::Parser as _;
    use serde_json::json;

    use super::{Kubectl, Options};

    fn capture(
        kubectl: &impl Kubectl,
        cache: &std::path::Path,
        yes: bool,
        notice: &mut dyn FnMut(&str),
    ) -> Result<PathBuf, String> {
        let options = Options {
            pod: Some("driver-0".into()),
            container: Some("tools".into()),
            context: Some("lab-east".into()),
            yes,
            ..Options::default()
        };
        super::capture(kubectl, cache, &options, false, notice).map(|(snapshot, _)| snapshot.dir)
    }

    fn remote(args: &[String]) -> Option<&[String]> {
        let sep = args.iter().position(|arg| arg == "--")?;
        args.get(sep + 1..)
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> std::io::Result<Self> {
            static ID: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ergo-k8s-test-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct Fake {
        calls: RefCell<Vec<Vec<String>>>,
        timeouts: RefCell<Vec<Duration>>,
        cnc: Vec<u8>,
        scenario: &'static str,
    }

    impl Fake {
        fn new(scenario: &'static str) -> Self {
            let driver = 8192 + 768;
            let clients = 4096;
            // "crowded" has more counters in use than a read scans.
            let crowded = scenario == "crowded";
            let metadata = if crowded { 5 } else { 1 } * 1024 * 1024;
            let values = metadata / 4;
            let errors = 512 * 1024;
            let mut cnc = vec![0; 128 + driver + clients + metadata + values + errors];
            cnc[..4].copy_from_slice(&512_i32.to_le_bytes());
            for (field, length) in [driver, clients, metadata, values, errors]
                .into_iter()
                .enumerate()
            {
                cnc[4 + field * 4..8 + field * 4]
                    .copy_from_slice(&u32::try_from(length).unwrap_or_default().to_le_bytes());
            }
            cnc[24..32].copy_from_slice(&10_000_000_000_i64.to_le_bytes());
            cnc[driver..driver + 8].copy_from_slice(&1234_i64.to_le_bytes());
            let record = 128 + driver + clients + 512;
            // Counter 0 is reclaimed. Counter 1 still needs its value.
            cnc[record - 512..record - 508].copy_from_slice(&(-1_i32).to_le_bytes());
            cnc[record..record + 4].copy_from_slice(&1_i32.to_le_bytes());
            let value = 128 + driver + clients + metadata + 128;
            cnc[value..value + 8].copy_from_slice(&42_i64.to_le_bytes());
            if crowded {
                for slot in cnc[record - 512..record - 512 + metadata].chunks_mut(512) {
                    slot[..4].copy_from_slice(&1_i32.to_le_bytes());
                }
            }
            Self {
                calls: RefCell::default(),
                timeouts: RefCell::default(),
                cnc,
                scenario,
            }
        }
    }

    impl Kubectl for Fake {
        fn run(
            &self,
            args: &[String],
            limit: usize,
            prefix: bool,
            timeout: Duration,
        ) -> io::Result<Vec<u8>> {
            self.timeouts.borrow_mut().push(timeout);
            if args[0] == "get" && self.scenario == "large-list" {
                self.calls.borrow_mut().push(args.to_vec());
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "subprocess exceeded the 1048576 byte output limit",
                ));
            }
            if args[0] == "exec" && self.scenario == "hung" {
                self.calls.borrow_mut().push(args.to_vec());
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "subprocess timed out",
                ));
            }
            self.reply(args, limit, prefix).map_err(io::Error::other)
        }
    }

    impl Fake {
        fn pod_reply(&self) -> Result<Vec<u8>, String> {
            let labels = if self.scenario == "hot" {
                json!({"ergon.io/latency": "hot"})
            } else {
                json!({})
            };
            let mut mounts = vec![json!({"mountPath": "/shared", "readOnly": true})];
            if self.scenario == "writable" {
                mounts.push(json!({"mountPath": "/shared/driver"}));
            }
            serde_json::to_vec(&json!({
                "metadata": {"name": "driver-0", "namespace": "lab", "labels": labels},
                "spec": {"containers": [
                    {"name": "distroless"},
                    {"name": "no-driver"},
                    {"name": "tools", "volumeMounts": mounts,
                     "env": [{"name": "AERON_DIR", "value": "/shared/driver"}]}
                ]}
            }))
            .map_err(|e| e.to_string())
        }

        fn reply(&self, args: &[String], limit: usize, prefix: bool) -> Result<Vec<u8>, String> {
            self.calls.borrow_mut().push(args.to_vec());
            let verb = args.first().map(String::as_str);
            if verb == Some("config") {
                let context = if self
                    .calls
                    .borrow()
                    .iter()
                    .filter(|a| a[0] == "config")
                    .count()
                    == 1
                {
                    "lab-east"
                } else {
                    "prod-west"
                };
                return Ok(format!("{context}\n").into_bytes());
            }
            if verb == Some("get") {
                if args.iter().any(|arg| arg == "pods") {
                    return Ok(b"driver-0\tlab\n".to_vec());
                }
                return self.pod_reply();
            }
            assert_eq!(verb, Some("exec"));
            let remote = remote(args).ok_or("exec separator absent")?;
            match remote {
                [sh, flag, _, name, ..] if sh == "sh" && flag == "-c" && name == "probe" => {
                    if args.iter().any(|arg| arg == "distroless")
                        || self.scenario == "tar"
                        || self.scenario == "large-tar"
                    {
                        return Err("sh: executable file not found".into());
                    }
                    if args.iter().any(|arg| arg == "no-driver") || self.scenario == "missing" {
                        return Ok(b"dd head tail stat\n".to_vec());
                    }
                    Ok(format!(
                        "dd head tail stat\n/shared/driver\n{}\n0\nranges\n",
                        self.cnc.len()
                    )
                    .into_bytes())
                }
                [sh, flag, _, name, ranges @ ..]
                    if sh == "sh" && flag == "-c" && name == "ranges" =>
                {
                    if self.scenario == "short" && limit != 4096 {
                        return Ok(vec![0]);
                    }
                    let mut out = Vec::new();
                    let (ranges, remainder) = ranges.as_chunks::<3>();
                    assert_eq!(remainder, &[] as &[String]);
                    for range in ranges {
                        let offset: usize = range[1].parse().map_err(|_| "bad offset")?;
                        let len: usize = range[2].parse().map_err(|_| "bad length")?;
                        let data = self
                            .cnc
                            .get(offset..offset + len)
                            .ok_or("range outside fixture")?;
                        out.extend_from_slice(data);
                    }
                    assert!(out.len() <= limit);
                    Ok(out)
                }
                [tar, ..] if tar == "tar" && matches!(self.scenario, "tar" | "large-tar") => {
                    let size = if self.scenario == "tar" {
                        9 << 20
                    } else {
                        65 << 20
                    };
                    let mut head = vec![0_u8; 512];
                    head[..7].copy_from_slice(b"cnc.dat");
                    head[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
                    head[156] = b'0';
                    head[257..263].copy_from_slice(b"ustar\0");
                    head[148..156].fill(b' ');
                    let checksum = head.iter().copied().map(u32::from).sum::<u32>();
                    head[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
                    assert!(prefix, "full tar attempted without consent or over cap");
                    head.resize(limit, 0);
                    Ok(head)
                }
                [tar, ..] if tar == "tar" => Err("tar: executable file not found".into()),
                _ => Err(format!("unexpected read command {remote:?}")),
            }
        }
    }

    #[test]
    fn k8s_default_does_not_exec() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let fake = Fake::new("ranged");
        let options = Options {
            pod: Some("driver-0".into()),
            context: Some("lab-east".into()),
            ..Options::default()
        };
        let result = super::capture(&fake, &scratch.0, &options, false, &mut |_| {});
        assert!(fake.calls.borrow().iter().all(|args| args[0] != "exec"));
        assert!(result.is_err_and(|why| why.contains("--container")));
        Ok(())
    }

    #[test]
    fn k8s_hot_pod_refuses_even_a_named_sidecar() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let fake = Fake::new("hot");
        let options = Options {
            pod: Some("driver-0".into()),
            container: Some("tools".into()),
            context: Some("lab-east".into()),
            ..Options::default()
        };
        let result = super::capture(&fake, &scratch.0, &options, false, &mut |_| {});
        assert!(fake.calls.borrow().iter().all(|args| args[0] != "exec"));
        assert!(result.is_err_and(|why| why.contains("ergon.io/latency=hot")));
        let forced = Options {
            exec_in_pod: true,
            ..options
        };
        let mut notices = Vec::new();
        super::capture(&fake, &scratch.0, &forced, false, &mut |line| {
            notices.push(line.to_owned());
        })?;
        assert!(
            notices.first().is_some_and(
                |line| line.contains("--exec-in-pod") && line.contains("CPU and memory")
            )
        );
        assert!(
            fake.calls
                .borrow()
                .iter()
                .filter(|args| args[0] == "exec")
                .all(|args| args.windows(2).any(|pair| pair == ["--container", "tools"]))
        );
        Ok(())
    }

    #[test]
    fn k8s_refresh_floor_is_thirty_seconds() {
        assert!(
            crate::cli::Args::try_parse_from(["ergo-aeron-tools", "k8s", "--refresh", "29"])
                .is_err()
        );
        assert!(
            crate::cli::Args::try_parse_from(["ergo-aeron-tools", "k8s", "--refresh", "30"])
                .is_ok()
        );
    }

    #[test]
    fn f13_a_named_driver_container_requires_the_explicit_in_pod_opt_in()
    -> Result<(), Box<dyn std::error::Error>> {
        let pod = serde_json::from_value(json!({
            "metadata": {"name": "demo", "namespace": "lab"},
            "spec": {"containers": [{
                "name": "driver",
                "command": ["/usr/bin/aeronmd"],
                "volumeMounts": [{"mountPath": "/shared", "readOnly": true}]
            }]}
        }))?;
        let options = Options {
            pod: Some("demo".into()),
            container: Some("driver".into()),
            ..Options::default()
        };
        assert!(
            super::select_container(&pod, &options, "lab-east", false)
                .is_err_and(|why| why.contains("--exec-in-pod"))
        );
        Ok(())
    }

    #[test]
    fn k8s_named_container_cannot_use_a_writable_mount() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let fake = Fake::new("writable");
        let result = capture(&fake, &scratch.0, false, &mut |_| {});
        assert!(fake.calls.borrow().iter().all(|args| args[0] != "exec"));
        assert!(result.is_err_and(|why| why.contains("read-only mount")));
        Ok(())
    }

    #[test]
    fn k8s_safe_mode_refuses_exec() -> Result<(), Box<dyn std::error::Error>> {
        let args = crate::cli::Args::try_parse_from(["ergo-aeron-tools", "k8s", "-c", "tools"])?;
        assert!(crate::cli::off_in_safe_mode(&args, args.command.as_ref()).is_some());
        Ok(())
    }

    #[test]
    fn k8s_pins_the_context_across_captures() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let fake = Fake::new("ranged");
        let options = Options {
            container: Some("tools".into()),
            ..Options::default()
        };
        let mut snapshotter =
            super::Snapshotter::new_with(&fake, options, scratch.0.clone(), false)?;
        let mut notices = Vec::new();
        for _ in 0..2 {
            snapshotter.take_with(&fake, false, &mut |line| notices.push(line.to_owned()))?;
        }
        let calls = fake.calls.borrow();
        assert_eq!(calls.iter().filter(|args| args[0] == "config").count(), 1);
        assert!(
            calls
                .iter()
                .skip(1)
                .all(|args| args.iter().any(|arg| arg == "--context=lab-east"))
        );
        assert!(
            notices
                .first()
                .is_some_and(|line| line.contains("lab-east"))
        );
        Ok(())
    }

    #[test]
    fn k8s_refresh_prunes_only_its_own_old_snapshots() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let first = super::Destination::new(&scratch.0)?;
        fs::create_dir(scratch.0.join("other-session"))?;
        let cache = scratch.0.clone();
        let refresh =
            super::Refresh::spawn(Duration::from_millis(5), first.path.clone(), move |_| {
                let mut dest = super::Destination::new(&cache)?;
                dest.keep = true;
                Ok(super::Captured {
                    dir: dest.path.clone(),
                    archive: None,
                    taken_ms: 0,
                    notes: vec![],
                })
            })?;
        let mut current = first.path.clone();
        let deadline = Instant::now() + Duration::from_secs(5);
        for _ in 0..5 {
            loop {
                if let Some(result) = refresh.poll(|result| {
                    let next = result?;
                    assert!(current.is_dir());
                    assert!(next.dir.is_dir());
                    assert!(fs::read_dir(&scratch.0).map_err(|e| e.to_string())?.count() <= 4);
                    current = next.dir;
                    Ok::<_, String>(())
                }) {
                    result?;
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "refresh never delivered a snapshot"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        drop(refresh);
        assert!(first.path.is_dir());
        assert!(current.is_dir());
        assert!(scratch.0.join("other-session").is_dir());
        assert!(fs::read_dir(&scratch.0)?.count() <= 4);
        Ok(())
    }

    #[test]
    fn k8s_pod_list_limit_suggests_an_explicit_pod() {
        let options = Options {
            context: Some("lab-east".into()),
            ..Options::default()
        };
        let result = super::pick_pod(&Fake::new("large-list"), &options, false);
        assert!(result.is_err_and(|why| why.contains("1 MiB") && why.contains("pod name")));
    }

    #[test]
    fn k8s_a_hung_probe_stops_the_capture_before_tar() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let fake = Fake::new("hung");
        let result = capture(&fake, &scratch.0, false, &mut |_| {});
        assert!(result.is_err_and(|why| why.contains("probe") && why.contains("timed out")));
        assert_eq!(
            fake.calls
                .borrow()
                .iter()
                .filter(|args| args[0] == "exec")
                .count(),
            1
        );
        Ok(())
    }

    #[test]
    fn k8s_execs_share_one_capture_deadline() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let fake = Fake::new("ranged");
        capture(&fake, &scratch.0, false, &mut |_| {})?;
        let timeouts = fake.timeouts.borrow();
        let execs = &timeouts[1..];
        assert!(execs.len() >= 3);
        assert!(execs[0] <= Duration::from_secs(60));
        assert!(execs.windows(2).all(|pair| pair[1] < pair[0]));
        Ok(())
    }

    #[test]
    fn k8s_failed_refreshes_back_off_and_stop() -> Result<(), Box<dyn std::error::Error>> {
        let (send, attempts) = std::sync::mpsc::channel();
        let refresh = super::Refresh::spawn(Duration::from_millis(5), PathBuf::new(), move |_| {
            send.send(Instant::now()).map_err(|e| e.to_string())?;
            Err("probe timed out".into())
        })?;
        let deadline = Instant::now() + Duration::from_secs(5);
        for notice in ["retry in 10ms", "retry in 20ms", "refresh stopped"] {
            let failure = loop {
                if let Some(result) = refresh.poll(std::convert::identity) {
                    break result.err().ok_or("expected refresh failure")?;
                }
                assert!(
                    Instant::now() < deadline,
                    "refresh never reported a failure"
                );
                std::thread::sleep(Duration::from_millis(1));
            };
            assert!(failure.contains(notice), "{failure}");
        }
        let times: Vec<_> = attempts.try_iter().collect();
        assert_eq!(times.len(), 3);
        assert!(times[1] - times[0] >= Duration::from_millis(10));
        assert!(times[2] - times[1] >= Duration::from_millis(20));
        assert_eq!(
            attempts.recv_timeout(Duration::from_secs(1)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        );
        Ok(())
    }

    #[test]
    fn k8s_reads_only_the_named_container_and_rebuilds_sparse_cnc()
    -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let fake = Fake::new("ranged");
        let path = capture(&fake, &scratch.0, false, &mut |_| {})?;
        let snapshot = crate::read(&path, 1500)?;
        assert_eq!(snapshot.driver.heartbeat_ms, 1234);
        assert_eq!(snapshot.counters.len(), 1);
        assert_eq!(
            (snapshot.counters[0].id, snapshot.counters[0].value),
            (1, 42)
        );
        let calls = fake.calls.borrow();
        assert!(
            calls
                .iter()
                .filter(|args| args[0] == "exec")
                .all(|args| args.windows(2).any(|pair| pair == ["--container", "tools"]))
        );
        let ranges: Vec<_> = calls
            .iter()
            .filter_map(|args| {
                let remote = remote(args)?;
                (remote.get(3)?.as_str() == "ranges").then(|| &remote[4..])
            })
            .collect();
        assert!((2..=4).contains(&ranges.len()));
        assert_eq!(ranges[0], ["/shared/driver/cnc.dat", "0", "4096"]);
        let bytes: usize = ranges
            .iter()
            .flat_map(|args| args.as_chunks::<3>().0)
            .map(|range| range[2].parse::<usize>())
            .sum::<Result<_, _>>()?;
        assert!(bytes < fake.cnc.len() / 4, "sent {bytes} bytes");
        Ok(())
    }

    /// A driver with more counters than a read scans is a cut read on its copy
    /// too: a copy of fewer would look complete, and streams could be hidden on
    /// half the counters.
    #[test]
    fn k8s_a_cut_counter_read_says_so_on_the_copy() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let path = capture(&Fake::new("crowded"), &scratch.0, false, &mut |_| {})?;
        let snapshot = crate::read(&path, 1500)?;
        assert!(snapshot.counters_cut, "{:?}", snapshot.notes);
        assert_eq!(snapshot.counters.len(), 8192);
        Ok(())
    }

    #[test]
    fn k8s_explains_missing_tools_and_driver() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let fake = Fake::new("missing");
        let result = capture(&fake, &scratch.0, false, &mut |_| {});
        assert!(result.is_err_and(|why| why.contains("cnc.dat")
            && why.contains("tools")
            && why.contains("tar")));
        assert_eq!(fs::read_dir(&scratch.0)?.count(), 0);
        Ok(())
    }

    #[test]
    fn k8s_removes_incomplete_snapshot() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let result = capture(&Fake::new("short"), &scratch.0, false, &mut |_| {});
        assert!(result.is_err_and(|why| why.contains("short")));
        assert_eq!(fs::read_dir(&scratch.0)?.count(), 0);
        Ok(())
    }

    #[test]
    fn k8s_snapshot_health_uses_heartbeat_at_capture_time() -> Result<(), Box<dyn std::error::Error>>
    {
        let scratch = Scratch::new()?;
        let path = capture(&Fake::new("ranged"), &scratch.0, false, &mut |_| {})?;
        let mut monitor = crate::Monitor::new(crate::Built::linked());
        monitor.set_snapshot(1500);
        monitor.poll(&path);
        let screen = monitor.screen();
        assert!(
            screen.status.contains("heartbeat 266 ms"),
            "{}",
            screen.status
        );
        assert!(screen.snapshot_age.is_some_and(|age| age > 0));
        Ok(())
    }

    #[test]
    fn k8s_tar_estimates_before_requiring_consent() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let mut printed = Vec::new();
        let result = capture(&Fake::new("tar"), &scratch.0, false, &mut |line| {
            printed.push(line.to_owned());
        });
        assert!(result.is_err_and(|why| why.contains("--yes")));
        assert!(
            printed
                .iter()
                .any(|line| line.contains("9 MiB") && line.contains("estimated"))
        );
        assert_eq!(fs::read_dir(&scratch.0)?.count(), 0);
        Ok(())
    }

    #[test]
    fn k8s_snapshot_names_an_unloaded_schema() -> Result<(), Box<dyn std::error::Error>> {
        let mut monitor = crate::Monitor::new(crate::Built::linked())
            .with_builtin_schemas(std::sync::Arc::new(crate::builtin::catalogue()?));
        monitor.set_snapshot(1500);
        monitor.tapped("stream 55".into());
        monitor.take(
            crate::tap::Batch {
                messages: vec![crate::tap::Captured {
                    position: 64,
                    session_id: 33,
                    stream_id: 55,
                    bytes: [0_u16, 233, 4242, 0]
                        .into_iter()
                        .flat_map(u16::to_le_bytes)
                        .collect(),
                }],
                ..crate::tap::Batch::default()
            },
            1500,
        );
        let decoded = monitor.messages().ring.front().ok_or("message missing")?;
        assert_eq!(decoded.class.as_str(), "Unknown");
        assert!(
            decoded.line.contains("unknown message (schema id 4242)"),
            "{}",
            decoded.line
        );
        Ok(())
    }

    #[test]
    fn k8s_tar_refuses_oversize_even_with_consent() -> Result<(), Box<dyn std::error::Error>> {
        let scratch = Scratch::new()?;
        let result = capture(&Fake::new("large-tar"), &scratch.0, true, &mut |_| {});
        assert!(result.is_err_and(|why| why.contains("limit")));
        assert_eq!(fs::read_dir(&scratch.0)?.count(), 0);
        Ok(())
    }

    #[test]
    fn k8s_accepts_pod_and_local_schema() -> Result<(), Box<dyn std::error::Error>> {
        let args = crate::cli::Args::try_parse_from([
            "ergo-aeron-tools",
            "k8s",
            "driver-0",
            "-n",
            "lab",
            "-c",
            "sidecar",
            "--schema",
            "feed.xml",
        ])?;
        assert_eq!(args.schema, ["feed.xml"]);
        let help = crate::cli::Args::try_parse_from(["ergo-aeron-tools", "k8s", "--help"])
            .err()
            .ok_or("expected help text")?
            .to_string();
        assert!(help.contains("ephemeral containers"));
        assert!(!help.contains("--live"));
        Ok(())
    }

    #[test]
    fn k8s_rejects_attached_actions() {
        for flag in ["--embedded", "--write", "--control"] {
            let mut argv = vec!["ergo-aeron-tools", "k8s", "driver-0", flag];
            if flag == "--control" {
                argv.push("aeron:ipc");
            }
            let result = crate::cli::Args::try_parse_from(argv);
            assert_eq!(
                result.err().map(|e| e.kind()),
                Some(clap::error::ErrorKind::ArgumentConflict)
            );
        }
    }
}
