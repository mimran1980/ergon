//! An embedded C media driver in its own directory, for the reader and
//! command-line tests (attached mode reads its files from outside).

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ergo_aeron::{
    AeronDriver, AeronDriverContext, AeronThreadingMode, DriverIdleStrategies, EmbeddedMediaDriver,
    IdleStrategyRole,
};
use ergo_aeron_tools::embedded::IDLE_STRATEGY;
use ergo_aeron_tools::{Snapshot, read};

/// A running driver; stopped and its directory removed on drop.
pub struct Fixture {
    pub dir: PathBuf,
    pub cdir: CString,
    _driver: EmbeddedMediaDriver,
}

pub use ergo_aeron_tools::now_ms;

/// The counters values buffer a test driver maps: Aeron's own default is
/// 8 MiB, and the driver msyncs the whole `CnC` mapping (four times that,
/// in the metadata buffer) when it starts: 48 MiB against 11 MiB here.
/// Ten drivers starting at once put a driver's first cycle at 140 ms (one
/// alone: 17 ms), past the 100 ms a driver's cycle may take.
const COUNTERS_BUFFER_LENGTH: usize = 1024 * 1024;

/// One driver starts at a time. A driver's start-up is charged to its
/// first cycle (the conductor, the sender and the receiver all measure
/// it), so ten starts at once put every driver's first cycle past the
/// 100 ms the health test allows. The lock is held for the start only:
/// the drivers themselves run on, in parallel.
static START: Mutex<()> = Mutex::new(());

/// Where a test driver's directory goes. On Linux that is memory, `/dev/shm`,
/// where a real driver keeps its files: on a disk, a busy machine stalled all
/// three driver agents for 406 ms at once and failed the health test. Where
/// there is no `/dev/shm` (macOS), the test scratch.
pub fn driver_root() -> PathBuf {
    let shm = Path::new("/dev/shm");
    if cfg!(target_os = "linux") && shm.is_dir() {
        shm.to_path_buf()
    } else {
        PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
    }
}

impl Fixture {
    /// Start a driver in a fresh directory named after `name` and wait
    /// until its `CnC` file reads.
    pub fn start(name: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Self::start_with(name, |_| Ok(()))
    }

    /// [`Self::start`], with `configure` run on the driver's context last.
    pub fn start_with(
        name: &str,
        configure: impl FnOnce(&AeronDriverContext) -> Result<(), Box<dyn std::error::Error>>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        // One start at a time: the start-up is charged to the driver's first
        // cycle. A lock poisoned by a test that panicked inside still lets
        // the next driver start.
        let _start = START
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = driver_root().join(format!("aeron-tools-{name}-{}", std::process::id()));
        let cdir = CString::new(dir.display().to_string())?;
        // The tool's own embedded driver runs this way (shared threading, a
        // sleeping idle strategy), so the tests read the kind of driver the
        // tool starts, and the driver's three agents become one, which
        // leaves the machine quiet enough for the health test.
        let ctx = AeronDriverContext::with_idle_strategies(
            DriverIdleStrategies::default().with(IdleStrategyRole::Shared, IDLE_STRATEGY),
        )?;
        ctx.set_dir(&cdir)?;
        ctx.set_dir_delete_on_start(true)?;
        ctx.set_dir_delete_on_shutdown(true)?;
        ctx.set_term_buffer_sparse_file(true)?;
        ctx.set_ipc_term_buffer_length(64 * 1024)?;
        ctx.set_threading_mode(AeronThreadingMode::Shared)?;
        ctx.set_counters_buffer_length(COUNTERS_BUFFER_LENGTH)?;
        configure(&ctx)?;
        let driver = AeronDriver::launch_embedded(ctx)?;
        let fixture = Self {
            dir,
            cdir,
            _driver: driver,
        };
        fixture.wait_for(|_| true)?;
        Ok(fixture)
    }

    /// Where [`Fixture::frozen`] puts the copy called `name`, so a caller can own the
    /// directory before the copy is made.
    pub fn frozen_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aeron-tools-{name}"))
    }

    /// A copy of this driver's `cnc.dat` and loss report in a directory of
    /// its own (under the test scratch, named `name`): the values stop
    /// moving, and the copy can be damaged without touching the driver.
    pub fn frozen(&self, name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let to = Self::frozen_path(name);
        std::fs::create_dir_all(&to)?;
        for file in ["cnc.dat", "loss-report.dat"] {
            let from = self.dir.join(file);
            if from.exists() {
                std::fs::copy(&from, to.join(file))?;
            }
        }
        Ok(to)
    }

    /// Read until `ok` holds, for up to five seconds.
    pub fn wait_for(
        &self,
        ok: impl Fn(&Snapshot) -> bool,
    ) -> Result<Snapshot, Box<dyn std::error::Error>> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match read(&self.dir, now_ms()) {
                Ok(s) if ok(&s) => return Ok(s),
                Ok(_) | Err(_) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(_) => return Err("condition not met within 5 s".into()),
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// A client on this driver, with the context it must outlive.
    pub fn client(
        &self,
    ) -> Result<(ergo_aeron::AeronContext, ergo_aeron::Aeron), Box<dyn std::error::Error>> {
        let ctx = ergo_aeron::AeronContext::new()?;
        ctx.set_dir(&self.cdir)?;
        let aeron = ergo_aeron::Aeron::new(&ctx)?;
        aeron.start()?;
        Ok((ctx, aeron))
    }
}
