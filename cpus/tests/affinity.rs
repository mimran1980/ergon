//! Pinning and the affinity guard. The real-affinity tests run on Linux; the
//! other platforms assert the documented `Unsupported` error instead. The
//! Linux tests need a host (or `taskset`/cgroup) that lets the test thread run
//! on at least two CPUs, and fail loudly otherwise.
#![allow(missing_docs)]

use std::error::Error;

use ergo_cpus::{AffinityGuard, Assignments, OutOfRange, PinError};

#[test]
fn a_bad_index_is_reported_before_any_system_call() -> Result<(), Box<dyn Error>> {
    let cpus = Assignments::from_vars(Some("2"), Some("0"), None)?;

    assert_eq!(
        cpus.pin_current_to_isolated(1),
        Err(PinError::Index(OutOfRange { index: 1, len: 1 }))
    );
    assert!(matches!(
        AffinityGuard::to_isolated(&cpus, 7),
        Err(PinError::Index(OutOfRange { index: 7, len: 1 }))
    ));
    Ok(())
}

#[test]
fn an_empty_shared_list_cannot_be_pinned_to() -> Result<(), Box<dyn Error>> {
    let cpus = Assignments::from_vars(Some("2"), Some(""), None)?;

    assert_eq!(cpus.pin_current_to_shared(), Err(PinError::NoCpus));
    assert!(matches!(
        AffinityGuard::to_shared(&cpus),
        Err(PinError::NoCpus)
    ));
    Ok(())
}

#[cfg(not(target_os = "linux"))]
#[test]
fn pinning_is_unsupported_off_linux() -> Result<(), Box<dyn Error>> {
    let cpus = Assignments::from_vars(Some("2"), Some("0"), None)?;

    assert_eq!(cpus.pin_current_to_isolated(0), Err(PinError::Unsupported));
    assert_eq!(cpus.pin_current_to_shared(), Err(PinError::Unsupported));
    assert!(matches!(
        AffinityGuard::to_shared(&cpus),
        Err(PinError::Unsupported)
    ));
    assert_eq!(ergo_cpus::current_affinity(), Err(PinError::Unsupported));
    Ok(())
}

#[cfg(target_os = "linux")]
type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// Runs `body` on a fresh thread so the harness thread's mask never changes.
#[cfg(target_os = "linux")]
fn on_fresh_thread<F>(body: F) -> Result<(), Box<dyn Error>>
where
    F: FnOnce() -> TestResult + Send + 'static,
{
    std::thread::spawn(body)
        .join()
        .map_err(|_| "the test thread panicked")?
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The first and last CPU the thread may run on, as a pod's shared and hot CPU.
#[cfg(target_os = "linux")]
fn cpus_from_allowed() -> Result<(usize, usize, Assignments), Box<dyn Error>> {
    let allowed = ergo_cpus::current_affinity()?;
    let shared = *allowed.first().ok_or("empty affinity mask")?;
    let hot = *allowed.last().ok_or("empty affinity mask")?;
    // With one allowed CPU the masks cannot be told apart and the tests would
    // pass without proving anything: fail instead.
    if shared == hot {
        return Err("these tests need a host where the test thread may run on 2+ CPUs".into());
    }
    let cpus = Assignments::from_vars(Some(&hot.to_string()), Some(&shared.to_string()), None)?;
    Ok((shared, hot, cpus))
}

#[cfg(target_os = "linux")]
#[test]
fn pins_the_current_thread_to_an_isolated_index_and_to_the_shared_set() -> Result<(), Box<dyn Error>>
{
    let (shared, hot, cpus) = cpus_from_allowed()?;

    on_fresh_thread(move || {
        assert_eq!(cpus.pin_current_to_isolated(0)?, hot);
        assert_eq!(ergo_cpus::current_affinity()?, [hot]);

        cpus.pin_current_to_shared()?;
        assert_eq!(ergo_cpus::current_affinity()?, [shared]);
        Ok(())
    })
}

#[cfg(target_os = "linux")]
#[test]
fn the_guard_lends_the_shared_mask_to_children_and_restores_on_restore()
-> Result<(), Box<dyn Error>> {
    let (shared, hot, cpus) = cpus_from_allowed()?;

    on_fresh_thread(move || {
        cpus.pin_current_to_isolated(0)?;

        let guard = AffinityGuard::to_shared(&cpus)?;
        assert_eq!(ergo_cpus::current_affinity()?, [shared]);
        // A thread created now, as the Aeron conductor would be, starts on the
        // shared CPUs, not on the hot one.
        let child = std::thread::spawn(ergo_cpus::current_affinity)
            .join()
            .map_err(|_| "the child thread panicked")??;
        assert_eq!(child, [shared]);

        guard.restore()?;
        assert_eq!(ergo_cpus::current_affinity()?, [hot]);
        Ok(())
    })
}

#[cfg(target_os = "linux")]
#[test]
fn dropping_the_guard_restores_the_previous_mask_and_guards_nest() -> Result<(), Box<dyn Error>> {
    let (shared, hot, cpus) = cpus_from_allowed()?;

    on_fresh_thread(move || {
        cpus.pin_current_to_isolated(0)?;
        {
            let _outer = AffinityGuard::to_shared(&cpus)?;
            {
                let _inner = AffinityGuard::to_isolated(&cpus, 0)?;
                assert_eq!(ergo_cpus::current_affinity()?, [hot]);
            }
            assert_eq!(ergo_cpus::current_affinity()?, [shared]);
        }
        assert_eq!(ergo_cpus::current_affinity()?, [hot]);
        Ok(())
    })
}

#[cfg(target_os = "linux")]
#[test]
fn a_cpu_the_kernel_refuses_is_an_os_error() -> Result<(), Box<dyn Error>> {
    // CPU 1023 is within the list's limit but is not online on any test host.
    let cpus = Assignments::from_vars(Some("1023"), Some("0"), None)?;

    on_fresh_thread(move || {
        assert!(matches!(
            cpus.pin_current_to_isolated(0),
            Err(PinError::Os {
                call: "sched_setaffinity",
                ..
            })
        ));
        Ok(())
    })
}
