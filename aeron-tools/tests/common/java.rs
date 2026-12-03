//! A throwaway Java Aeron Archive for the java lane: an
//! `ArchivingMediaDriver` started in a fresh directory under the test
//! scratch, with a small heap and sleeping idle strategies, stopped by its
//! own pid. Never any other Java process.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use ergo_aeron_tools::archive_dir::Mark;
use rusteron_archive::{
    Aeron, AeronArchive, AeronArchiveAsyncConnect, AeronArchiveContext, AeronContext,
    SOURCE_LOCATION_LOCAL,
};

/// The Aeron jar: `AERON_ALL_JAR`, else the pinned release's `aeron-all`
/// jar (`just fetch-aeron-jars`). Missing is a failure.
pub fn jar() -> Result<PathBuf, Box<dyn Error>> {
    if let Some(j) = std::env::var_os("AERON_ALL_JAR") {
        return Ok(PathBuf::from(j));
    }
    pinned_jar("")
}

/// `target/aeron-jars/<v>/aeron-all-<v><classifier>.jar`, `<v>` being the
/// `aeron=` release in `.upstream-pins`.
pub fn pinned_jar(classifier: &str) -> Result<PathBuf, Box<dyn Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let pins = std::fs::read_to_string(root.join(".upstream-pins"))?;
    let version = pins
        .lines()
        .find_map(|line| line.strip_prefix("aeron="))
        .ok_or("no aeron= line in .upstream-pins")?
        .trim();
    let jar = root.join(format!(
        "target/aeron-jars/{version}/aeron-all-{version}{classifier}.jar"
    ));
    if !jar.is_file() {
        return Err(format!("no {}: run `just fetch-aeron-jars`", jar.display()).into());
    }
    Ok(jar)
}

/// `$JAVA_HOME/bin/java`, else `java` on `PATH`.
pub fn java() -> PathBuf {
    std::env::var_os("JAVA_HOME")
        .map_or_else(|| PathBuf::from("java"), |h| Path::new(&h).join("bin/java"))
}

fn java_command(jar: &Path) -> Command {
    let mut c = Command::new(java());
    c.args([
        "-Xmx128m",
        "-XX:+UseSerialGC",
        "--add-exports",
        "java.base/jdk.internal.misc=ALL-UNNAMED",
        "-cp",
    ])
    .arg(jar)
    .stdin(Stdio::null());
    c
}

/// `ArchiveTool <dir> <args>` run in `cwd`, as Aeron ships it.
pub fn archive_tool(cwd: &Path, dir: &str, args: &[&str]) -> Result<Output, Box<dyn Error>> {
    Ok(java_command(&jar()?)
        .current_dir(cwd)
        .arg("io.aeron.archive.ArchiveTool")
        .arg(dir)
        .args(args)
        .output()?)
}

/// A running `ArchivingMediaDriver`: its driver in `root/aeron`, its archive
/// in `root/archive`, both named relatively (the mark file keeps no absolute
/// path), local control only (`aeron:ipc` stream 10), no UDP port bound but
/// the replication channel's ephemeral one.
pub struct JavaArchive {
    /// The directory holding `aeron/` and `archive/`.
    pub root: PathBuf,
    child: Option<Child>,
}

impl JavaArchive {
    /// Start one in `root`, which must not exist, and wait until its mark
    /// file says it is up.
    pub fn start(root: &Path) -> Result<Self, Box<dyn Error>> {
        Self::start_with(root, &[])
    }

    /// [`Self::start`] with `extra` system properties; a repeated property
    /// takes the last value.
    pub fn start_with(root: &Path, extra: &[String]) -> Result<Self, Box<dyn Error>> {
        std::fs::create_dir_all(root.parent().ok_or("no parent")?)?;
        std::fs::create_dir(root)?;
        let log = std::fs::File::create(root.join("java.log"))?;
        let child = java_command(&jar()?)
            .current_dir(root)
            .args([
                "-Daeron.dir=aeron",
                "-Daeron.dir.delete.on.start=true",
                "-Daeron.dir.delete.on.shutdown=true",
                "-Daeron.archive.dir=archive",
                "-Daeron.archive.control.channel.enabled=false",
                "-Daeron.archive.control.response.channel=aeron:ipc",
                "-Daeron.archive.replication.channel=aeron:udp?endpoint=localhost:0",
                "-Daeron.archive.catalog.capacity=65536",
                "-Daeron.archive.segment.file.length=65536",
                "-Daeron.term.buffer.length=65536",
                "-Daeron.ipc.term.buffer.length=65536",
                "-Daeron.threading.mode=SHARED",
                "-Daeron.archive.threading.mode=SHARED",
                "-Daeron.shared.idle.strategy=org.agrona.concurrent.SleepingMillisIdleStrategy",
                "-Daeron.archive.idle.strategy=org.agrona.concurrent.SleepingMillisIdleStrategy",
                "-Daeron.archive.id=42",
            ])
            .args(extra)
            .arg("io.aeron.archive.ArchivingMediaDriver")
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?;
        let mut me = Self {
            root: root.to_path_buf(),
            child: Some(child),
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let up = Mark::open(&me.archive_dir()).is_ok_and(|m| m.version != 0)
                && me.aeron_dir().join("cnc.dat").exists();
            if up {
                // The archive's conductor opens its control subscription just after.
                std::thread::sleep(Duration::from_millis(300));
                return Ok(me);
            }
            if let Some(status) = me.child.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
                let log = std::fs::read_to_string(root.join("java.log")).unwrap_or_default();
                return Err(format!("the archive exited at start ({status}): {log}").into());
            }
            if Instant::now() > deadline {
                return Err("the archive did not start in 30 s".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Its driver's aeron directory.
    pub fn aeron_dir(&self) -> PathBuf {
        self.root.join("aeron")
    }

    /// Its archive directory.
    pub fn archive_dir(&self) -> PathBuf {
        self.root.join("archive")
    }

    /// SIGKILL it: a driver and archive that die.
    pub fn kill(&mut self) -> Result<(), Box<dyn Error>> {
        if let Some(mut child) = self.child.take() {
            child.kill()?;
            child.wait()?;
        }
        Ok(())
    }

    /// Stop it with SIGTERM (its shutdown barrier closes archive and driver
    /// cleanly), SIGKILL after 15 s.
    pub fn stop(&mut self) -> Result<(), Box<dyn Error>> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        Command::new("kill")
            .arg("-TERM")
            .arg(child.id().to_string())
            .status()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        while child.try_wait()?.is_none() {
            if Instant::now() > deadline {
                child.kill()?;
                child.wait()?;
                return Err("the archive did not stop on SIGTERM in 15 s".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

impl Drop for JavaArchive {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// A client of the throwaway archive that records: the tests' fixture maker,
/// so the tool itself never needs a write call.
pub struct Recorder {
    /// The control session.
    pub archive: AeronArchive,
    /// The client.
    pub aeron: Aeron,
    _context: AeronContext,
}

impl Recorder {
    /// Connect to `java`'s archive through its driver (local control).
    pub fn connect(java: &JavaArchive) -> Result<Self, Box<dyn Error>> {
        let context = AeronContext::new()?;
        let dir = std::ffi::CString::new(java.aeron_dir().as_os_str().as_encoded_bytes())?;
        context.set_dir(&dir)?;
        context.set_error_handler(Some(|_code: i32, message: &str| {
            eprintln!("test recorder: {message}");
        }))?;
        let aeron = Aeron::new(&context)?;
        aeron.start()?;
        let ctx = AeronArchiveContext::new()?;
        ctx.set_aeron(&aeron)?;
        ctx.set_control_request_channel(c"aeron:ipc")?;
        ctx.set_control_response_channel(c"aeron:ipc")?;
        let archive = AeronArchiveAsyncConnect::new_with_aeron(&ctx, &aeron)?
            .poll_blocking(Duration::from_secs(10))?;
        Ok(Self {
            archive,
            aeron,
            _context: context,
        })
    }

    /// Record `messages` on `aeron:ipc` stream `stream`, wait until the
    /// archive has them all, and stop the recording when `stop` is set.
    /// Returns the recording id and the publication (kept open while it
    /// records).
    pub fn record(
        &self,
        stream: i32,
        messages: &[Vec<u8>],
        stop: bool,
    ) -> Result<(i64, rusteron_archive::AeronPublication), Box<dyn Error>> {
        let channel = c"aeron:ipc";
        let subscription =
            self.archive
                .start_recording(channel, stream, SOURCE_LOCATION_LOCAL, false)?;
        let publication = self
            .aeron
            .async_add_publication(channel, stream)?
            .poll_blocking(Duration::from_secs(10))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        for m in messages {
            while publication.offer(m).is_err() {
                if Instant::now() > deadline {
                    return Err("offer kept failing".into());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let id = loop {
            let mut found = None;
            let mut n = 0;
            self.archive
                .list_recordings_for_uri_fn(&mut n, 0, 1000, channel, stream, |d| {
                    if d.session_id() == publication.session_id() {
                        found = Some(d.recording_id());
                    }
                })?;
            if let Some(id) = found {
                break id;
            }
            if Instant::now() > deadline {
                return Err("no recording appeared".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        while self.archive.get_recording_position(id)? < publication.position() {
            if Instant::now() > deadline {
                return Err("the recording did not catch up".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if stop {
            self.archive.stop_recording_subscription(subscription)?;
            while self.archive.get_stop_position(id)? == -1 {
                if Instant::now() > deadline {
                    return Err("the recording did not stop".into());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok((id, publication))
    }
}
