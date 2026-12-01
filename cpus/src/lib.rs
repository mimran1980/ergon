//! Pin threads by index in a pod that runs with the ergon-shared-cpus plugin.
//!
//! The plugin gives a container two CPU lists through its environment:
//!
//! | Variable | Meaning |
//! |---|---|
//! | `ERGON_ISOLATED_CPUS` | the exclusive CPUs, sorted, such as `1,5`; the plugin sets it only for a container with exclusive CPUs |
//! | `ERGON_SHARED_CPUS` | the shared CPUs; threads start on them when the plugin's start-affinity hook is injected |
//! | `ERGON_SHARED_MILLICPUS` | the millicpus asked for (optional here) |
//!
//! The app should not hard-code CPU numbers. It asks for "isolated index 0"
//! and this crate looks up the CPU. [`Assignments`] parses the lists (and
//! refuses a CPU that is in both), pins the calling thread, and
//! [`AffinityGuard`] lends another mask to the calling thread for a while.
//! That lets a pinned hot thread create the Aeron conductor or a logging
//! thread, which inherit the creator's mask, on the shared CPUs instead of on
//! the hot CPU.
//!
//! Only the variables listed above are read. A further optional variable would
//! be one more accessor and one more argument of [`Assignments::from_vars`].
//! The planned addition is `ERGON_SHARED_BURST_CPUS` (set only when a burst was
//! asked for: how many shared CPUs the container may spread over), from the
//! shared-burst work; this crate does not read it yet.
//!
//! # Limits
//!
//! - **Pods with the `cpu-partition` grant are not covered.** There the
//!   exclusive CPUs leave the container cgroup's cpuset and live in the child
//!   cgroup named by `ERGON_ISOLATED_CGROUP`. A thread must be moved into
//!   `$ERGON_ISOLATED_CGROUP/cgroup.threads` before it can pin to an isolated
//!   CPU, and from there [`AffinityGuard::to_shared`] fails with an
//!   [`PinError::Os`] (`EINVAL`), because the shared CPUs are outside that
//!   cpuset. Threads it creates stay in the child cgroup. Create helpers
//!   before moving the hot thread, or move them back through their
//!   `cgroup.threads` (see the latency-pods book page). Reasoned from kernel
//!   cpuset rules, not tested here.
//! - **Two isolated indices can be SMT siblings** of one physical core: the
//!   plugin refuses to split a core between pods, not to hand one pod both
//!   siblings. `ERGON_ISOLATED_CORES` is not read; check the host's thread
//!   siblings when two hot threads must not share a core.
//! - **More than 1024 CPUs:** the kernel returns `EINVAL` for the 1024-bit
//!   mask [`current_affinity`] and the [`AffinityGuard`] constructors use
//!   when it has more CPUs than that, so they fail with [`PinError::Os`]; the
//!   `pin_*` calls still work.
//!
//! Pinning needs Linux (`sched_setaffinity`, through `rustix`, with no
//! `unsafe`). On other platforms the lists still parse and every call that
//! would change or read the affinity returns [`PinError::Unsupported`].
//!
//! # Examples
//!
//! Reading the lists (here from strings, as the plugin would set them):
//!
//! ```rust
//! use ergo_cpus::Assignments;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let cpus = Assignments::from_vars(Some("2,3"), Some("0"), Some("250"))?;
//! assert_eq!(cpus.isolated(0)?, 2); // an index, not a CPU number
//! assert_eq!(cpus.shared(), [0]);
//! assert!(cpus.isolated(2).is_err()); // out of range is an error, never a panic
//! # Ok(())
//! # }
//! ```
//!
//! Pinning the hot thread, and starting a helper from it:
//!
//! ```rust,no_run
//! use ergo_cpus::{AffinityGuard, Assignments};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let cpus = Assignments::from_env()?;
//! cpus.pin_current_to_isolated(0)?;
//!
//! let shared = AffinityGuard::to_shared(&cpus)?;
//! let helper = std::thread::spawn(|| { /* starts on the shared CPUs */ });
//! shared.restore()?; // the hot thread is on isolated index 0 again
//! # helper.join().map_err(|_| "helper panicked")?;
//! # Ok(())
//! # }
//! ```

use std::env::VarError;
use std::marker::PhantomData;

use thiserror::Error;

/// The highest CPU number this crate accepts, plus one.
///
/// It matches the 1024-bit `cpu_set_t` of glibc and musl, and bounds the
/// memory a hostile CPU list such as `0-4294967295` could claim. On a kernel
/// with more CPUs than this, `sched_getaffinity` with that mask fails with
/// `EINVAL`, so [`current_affinity`] and the guards fail there (see the crate
/// docs).
pub const MAX_CPU: usize = 1024;

/// The exclusive CPUs of the container, a sorted comma list.
pub const ENV_ISOLATED: &str = "ERGON_ISOLATED_CPUS";

/// The shared CPUs of the container, a sorted comma list.
pub const ENV_SHARED: &str = "ERGON_SHARED_CPUS";

/// The millicpus the container asked for.
pub const ENV_MILLICPUS: &str = "ERGON_SHARED_MILLICPUS";

/// Why a CPU list such as `0-3,8,10-11` did not parse.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ListError {
    /// An item between commas, or a side of a range, is empty (`1,,2`, `3-`).
    #[error("empty item in the CPU list")]
    EmptyItem,
    /// An item is not a decimal number (`a`, `+3`, `0x3`, `1-2-3`).
    #[error("{item:?} is not a CPU number")]
    NotANumber {
        /// The text that is not a number.
        item: String,
    },
    /// A range runs backwards (`3-1`).
    #[error("range {start}-{end} runs backwards")]
    Reversed {
        /// The first number of the range.
        start: usize,
        /// The last number of the range.
        end: usize,
    },
    /// A CPU number is `MAX_CPU` or more.
    #[error("CPU {cpu} is not below the limit of {MAX_CPU}")]
    TooLarge {
        /// The offending number (`usize::MAX` when it overflowed).
        cpu: usize,
    },
    /// A CPU is listed twice (`1,1`, `0-3,2`).
    #[error("CPU {cpu} is listed twice")]
    Duplicate {
        /// The repeated CPU.
        cpu: usize,
    },
}

/// Why the plugin's variables could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EnvError {
    /// A required variable is not set: the pod is not under the plugin.
    #[error("{var} is not set")]
    Missing {
        /// The variable's name.
        var: &'static str,
    },
    /// A variable is set but is not valid Unicode.
    #[error("{var} is not valid Unicode")]
    NotUnicode {
        /// The variable's name.
        var: &'static str,
    },
    /// A CPU list variable does not parse.
    #[error("{var}: {reason}")]
    InvalidList {
        /// The variable's name.
        var: &'static str,
        /// What is wrong with its value.
        #[source]
        reason: ListError,
    },
    /// A CPU is in both lists: the isolated and the shared CPUs must not
    /// overlap.
    #[error("CPU {cpu} is in both ERGON_ISOLATED_CPUS and ERGON_SHARED_CPUS")]
    Overlap {
        /// The CPU in both lists.
        cpu: usize,
    },
    /// The millicpus variable is not a whole number that fits `u32`.
    #[error("{var}: {value:?} is not a whole number of millicpus")]
    InvalidMillicpus {
        /// The variable's name.
        var: &'static str,
        /// Its value.
        value: String,
    },
}

/// An index past the end of a CPU list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("index {index} is out of range: the list has {len} CPUs")]
pub struct OutOfRange {
    /// The index asked for.
    pub index: usize,
    /// The length of the list.
    pub len: usize,
}

/// Why a thread could not be pinned, or its affinity read or restored.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PinError {
    /// The isolated index is out of range.
    #[error(transparent)]
    Index(#[from] OutOfRange),
    /// The CPU list to pin to is empty.
    #[error("the CPU list to pin to is empty")]
    NoCpus,
    /// This platform has no thread affinity support (anything but Linux).
    #[error("thread affinity is supported on Linux only")]
    Unsupported,
    /// The kernel refused the call.
    #[error("{call} failed: {}", std::io::Error::from_raw_os_error(*.errno))]
    Os {
        /// The system call.
        call: &'static str,
        /// Its `errno`.
        errno: i32,
    },
}

/// Parses a kernel CPU list such as `0-3,8,10-11`.
///
/// Items keep the order they are written in. White space around items and
/// around the `-` of a range is ignored. An empty or blank list is the empty
/// set.
///
/// # Errors
///
/// [`ListError`] for an empty item, text that is not a decimal number, a
/// backwards range, a CPU number of [`MAX_CPU`] or more, or a CPU listed
/// twice.
///
/// # Examples
///
/// ```rust
/// # fn main() -> Result<(), ergo_cpus::ListError> {
/// assert_eq!(ergo_cpus::parse_cpu_list("0-3,8,10-11")?, [0, 1, 2, 3, 8, 10, 11]);
/// assert!(ergo_cpus::parse_cpu_list("3-1").is_err());
/// # Ok(())
/// # }
/// ```
pub fn parse_cpu_list(text: &str) -> Result<Vec<usize>, ListError> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen = [false; MAX_CPU];
    let mut cpus = Vec::new();
    for item in text.split(',') {
        let (start, end) = parse_item(item)?;
        // Size first, so an overflowed start is "too large", not "backwards".
        if let Some(&cpu) = [start, end].iter().find(|&&cpu| cpu >= MAX_CPU) {
            return Err(ListError::TooLarge { cpu });
        }
        if start > end {
            return Err(ListError::Reversed { start, end });
        }
        // `end < MAX_CPU` keeps the walk inside `seen`.
        for (cpu, slot) in seen
            .iter_mut()
            .enumerate()
            .skip(start)
            .take(end - start + 1)
        {
            if std::mem::replace(slot, true) {
                return Err(ListError::Duplicate { cpu });
            }
            cpus.push(cpu);
        }
    }
    Ok(cpus)
}

/// One list item as its first and last CPU: `7` is `(7, 7)`, `2-5` is `(2, 5)`.
fn parse_item(item: &str) -> Result<(usize, usize), ListError> {
    if let Some((first, last)) = item.split_once('-') {
        Ok((parse_number(first)?, parse_number(last)?))
    } else {
        let cpu = parse_number(item)?;
        Ok((cpu, cpu))
    }
}

fn parse_number(item: &str) -> Result<usize, ListError> {
    let item = item.trim();
    if item.is_empty() {
        return Err(ListError::EmptyItem);
    }
    if !item.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ListError::NotANumber {
            item: item.to_owned(),
        });
    }
    // Digits only: a parse failure can only be an overflow.
    Ok(item.parse().unwrap_or(usize::MAX))
}

/// The CPU lists the plugin gave this container.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Assignments {
    isolated: Vec<usize>,
    shared: Vec<usize>,
    millicpus: Option<u32>,
}

impl Assignments {
    /// Reads the lists from the process environment: [`ENV_ISOLATED`],
    /// [`ENV_SHARED`] and, if set, [`ENV_MILLICPUS`].
    ///
    /// # Errors
    ///
    /// [`EnvError`] naming the variable: unset (the pod is not under the
    /// plugin), not Unicode, or not valid.
    pub fn from_env() -> Result<Self, EnvError> {
        let isolated = read_var(ENV_ISOLATED)?;
        let shared = read_var(ENV_SHARED)?;
        let millicpus = read_var(ENV_MILLICPUS)?;
        Self::from_vars(isolated.as_deref(), shared.as_deref(), millicpus.as_deref())
    }

    /// Builds the lists from the values of the three variables, `None` for
    /// one that is not set. [`from_env`](Self::from_env) calls this.
    ///
    /// A set but empty list parses as no CPUs. The plugin never writes one
    /// (it sets the variables only for a container with exclusive CPUs), so
    /// this only helps hand-made environments.
    ///
    /// # Errors
    ///
    /// [`EnvError::Missing`] for an unset `isolated` or `shared`,
    /// [`EnvError::InvalidList`] for a list that does not parse,
    /// [`EnvError::Overlap`] for a CPU in both lists, and
    /// [`EnvError::InvalidMillicpus`] for a `millicpus` that is not a `u32`.
    pub fn from_vars(
        isolated: Option<&str>,
        shared: Option<&str>,
        millicpus: Option<&str>,
    ) -> Result<Self, EnvError> {
        let isolated = read_list(ENV_ISOLATED, isolated)?;
        let shared = read_list(ENV_SHARED, shared)?;
        if let Some(&cpu) = isolated.iter().find(|cpu| shared.contains(cpu)) {
            return Err(EnvError::Overlap { cpu });
        }
        Ok(Self {
            isolated,
            shared,
            millicpus: millicpus.map(parse_millicpus).transpose()?,
        })
    }

    /// The CPU at `index` (counting from 0) of the exclusive CPU list: a
    /// position, not a CPU number. With `2,3`, index 0 is CPU 2.
    ///
    /// # Errors
    ///
    /// [`OutOfRange`] when `index` is not below the list's length.
    pub fn isolated(&self, index: usize) -> Result<usize, OutOfRange> {
        self.isolated.get(index).copied().ok_or(OutOfRange {
            index,
            len: self.isolated.len(),
        })
    }

    /// All the exclusive CPUs, in list order.
    #[must_use]
    pub fn isolated_cpus(&self) -> &[usize] {
        &self.isolated
    }

    /// The shared CPUs, in list order.
    #[must_use]
    pub fn shared(&self) -> &[usize] {
        &self.shared
    }

    /// The millicpus the container asked for, when the variable is set.
    #[must_use]
    pub const fn millicpus(&self) -> Option<u32> {
        self.millicpus
    }

    /// Pins the calling thread to the CPU at `index` of the exclusive list and
    /// returns that CPU. Threads it creates afterwards start on that CPU too.
    ///
    /// # Errors
    ///
    /// [`PinError::Index`] when `index` is out of range, [`PinError::Os`] when
    /// the kernel refuses, [`PinError::Unsupported`] off Linux.
    pub fn pin_current_to_isolated(&self, index: usize) -> Result<usize, PinError> {
        let cpu = self.isolated(index)?;
        set_affinity(&[cpu])?;
        Ok(cpu)
    }

    /// Pins the calling thread to all the shared CPUs.
    ///
    /// # Errors
    ///
    /// [`PinError::NoCpus`] when the shared list is empty, [`PinError::Os`]
    /// when the kernel refuses, [`PinError::Unsupported`] off Linux.
    pub fn pin_current_to_shared(&self) -> Result<(), PinError> {
        set_affinity(&self.shared)
    }
}

fn read_var(var: &'static str) -> Result<Option<String>, EnvError> {
    match std::env::var(var) {
        Ok(value) => Ok(Some(value)),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => Err(EnvError::NotUnicode { var }),
    }
}

fn read_list(var: &'static str, text: Option<&str>) -> Result<Vec<usize>, EnvError> {
    let text = text.ok_or(EnvError::Missing { var })?;
    parse_cpu_list(text).map_err(|reason| EnvError::InvalidList { var, reason })
}

fn parse_millicpus(text: &str) -> Result<u32, EnvError> {
    let invalid = || EnvError::InvalidMillicpus {
        var: ENV_MILLICPUS,
        value: text.to_owned(),
    };
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    text.parse().map_err(|_| invalid())
}

// The system call is not `const` on Linux; off Linux the stub is.
#[allow(clippy::missing_const_for_fn)]
fn set_affinity(cpus: &[usize]) -> Result<(), PinError> {
    if cpus.is_empty() {
        return Err(PinError::NoCpus);
    }
    sys::set(cpus)
}

/// The CPUs the calling thread may run on, ascending.
///
/// # Errors
///
/// [`PinError::Os`] when the kernel refuses, [`PinError::Unsupported`] off
/// Linux.
#[allow(clippy::missing_const_for_fn)] // not `const` on Linux, where it makes a system call
pub fn current_affinity() -> Result<Vec<usize>, PinError> {
    sys::get()
}

/// Gives the calling thread another CPU mask until the guard goes away.
///
/// Make one with [`to_shared`](Self::to_shared) or
/// [`to_isolated`](Self::to_isolated). Threads created while it lives inherit
/// the borrowed mask. When it ends, the mask the thread had before is set
/// again. Guards nest: each restores what was there when it was made, so they
/// must end in reverse order of creation. Scoped bindings do that by
/// themselves (the inner block ends first); dropping or restoring an outer
/// guard before an inner one leaves the thread on the outer guard's old mask,
/// silently. Keep each guard in a `{ }` block as in the example, with no
/// explicit `drop` of one guard while another is live.
///
/// Dropping the guard restores the mask on a best effort basis and reports
/// nothing, because a destructor cannot return an error and this crate has no
/// logging. Call [`restore`](Self::restore) where a failure matters.
///
/// The guard is not `Send`: the mask belongs to the thread that made it.
///
/// # Examples
///
/// ```rust,no_run
/// use ergo_cpus::{AffinityGuard, Assignments};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let cpus = Assignments::from_env()?;
/// cpus.pin_current_to_isolated(0)?;
/// {
///     let _shared = AffinityGuard::to_shared(&cpus)?;
///     // threads created here start on the shared CPUs
/// } // dropped: the thread is on its isolated CPU again
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "the previous mask comes back as soon as the guard is dropped"]
pub struct AffinityGuard {
    previous: Option<Vec<usize>>,
    _not_send: PhantomData<*const ()>,
}

impl AffinityGuard {
    /// Moves the calling thread to all the shared CPUs.
    ///
    /// # Errors
    ///
    /// As [`Assignments::pin_current_to_shared`]; the affinity is unchanged.
    pub fn to_shared(cpus: &Assignments) -> Result<Self, PinError> {
        Self::enter(cpus.shared())
    }

    /// Moves the calling thread to the CPU at `index` of the exclusive list.
    ///
    /// # Errors
    ///
    /// As [`Assignments::pin_current_to_isolated`]; the affinity is
    /// unchanged.
    pub fn to_isolated(cpus: &Assignments, index: usize) -> Result<Self, PinError> {
        let cpu = cpus.isolated(index)?;
        Self::enter(&[cpu])
    }

    fn enter(cpus: &[usize]) -> Result<Self, PinError> {
        if cpus.is_empty() {
            return Err(PinError::NoCpus);
        }
        let previous = sys::get()?;
        sys::set(cpus)?;
        Ok(Self {
            previous: Some(previous),
            _not_send: PhantomData,
        })
    }

    /// Sets the previous mask now and reports a failure.
    ///
    /// # Errors
    ///
    /// [`PinError::Os`] when the kernel refuses; the thread then keeps the
    /// borrowed mask.
    pub fn restore(mut self) -> Result<(), PinError> {
        self.previous
            .take()
            .map_or(Ok(()), |previous| sys::set(&previous))
    }
}

impl Drop for AffinityGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            // Best effort: see the type's documentation.
            let _ = sys::set(&previous);
        }
    }
}

#[cfg(target_os = "linux")]
mod sys {
    use rustix::io::Errno;
    use rustix::thread::{CpuSet, sched_getaffinity, sched_setaffinity};

    use super::{MAX_CPU, PinError};

    const _: () = assert!(CpuSet::MAX_CPU >= MAX_CPU);

    const fn os(call: &'static str, errno: Errno) -> PinError {
        PinError::Os {
            call,
            errno: errno.raw_os_error(),
        }
    }

    pub fn get() -> Result<Vec<usize>, PinError> {
        let set = sched_getaffinity(None).map_err(|e| os("sched_getaffinity", e))?;
        Ok((0..CpuSet::MAX_CPU)
            .filter(|&cpu| set.is_set(cpu))
            .collect())
    }

    pub fn set(cpus: &[usize]) -> Result<(), PinError> {
        let mut set = CpuSet::new();
        for &cpu in cpus {
            if cpu >= CpuSet::MAX_CPU {
                return Err(os("sched_setaffinity", Errno::INVAL));
            }
            set.set(cpu);
        }
        sched_setaffinity(None, &set).map_err(|e| os("sched_setaffinity", e))
    }
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use super::PinError;

    pub const fn get() -> Result<Vec<usize>, PinError> {
        Err(PinError::Unsupported)
    }

    pub const fn set(_cpus: &[usize]) -> Result<(), PinError> {
        Err(PinError::Unsupported)
    }
}
