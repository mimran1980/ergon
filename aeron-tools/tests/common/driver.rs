//! An embedded C media driver in its own directory, for the reader and
//! command-line tests (attached mode reads its files from outside).

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ergo_aeron_tools::{Snapshot, read};
use rusteron_media_driver::{AeronDriver, AeronDriverContext, EmbeddedMediaDriver};

/// A running driver; stopped and its directory removed on drop.
pub struct Fixture {
    pub dir: PathBuf,
    pub cdir: CString,
    _driver: EmbeddedMediaDriver,
}

pub use ergo_aeron_tools::now_ms;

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
        let dir = driver_root().join(format!("aeron-tools-{name}-{}", std::process::id()));
        let cdir = CString::new(dir.display().to_string())?;
        let ctx = AeronDriverContext::new()?;
        ctx.set_dir(&cdir)?;
        ctx.set_dir_delete_on_start(true)?;
        ctx.set_dir_delete_on_shutdown(true)?;
        ctx.set_term_buffer_sparse_file(true)?;
        ctx.set_ipc_term_buffer_length(64 * 1024)?;
        configure(&ctx)?;
        let driver = AeronDriver::launch_embedded_guard(ctx, false);
        let fixture = Self {
            dir,
            cdir,
            _driver: driver,
        };
        fixture.wait_for(|_| true)?;
        Ok(fixture)
    }

    /// A copy of this driver's `cnc.dat` and loss report in a directory of
    /// its own (under the test scratch, named `name`): the values stop
    /// moving, and the copy can be damaged without touching the driver.
    pub fn frozen(&self, name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let to = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("aeron-tools-{name}"));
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
    ) -> Result<(rusteron_client::AeronContext, rusteron_client::Aeron), Box<dyn std::error::Error>>
    {
        let ctx = rusteron_client::AeronContext::new()?;
        ctx.set_dir(&self.cdir)?;
        let aeron = rusteron_client::Aeron::new(&ctx)?;
        aeron.start()?;
        Ok((ctx, aeron))
    }
}
