//! T37: two busy-spinning CPUs stop at the same moments. A thread spins on
//! each for a second and notes every time it was not running; stops that make
//! up most of both CPUs' are reported. `/proc/stat`'s steal (T18) need not
//! show them.
//!
//! Unlike every other check it takes CPU time and starts two threads, so a
//! caller asks for it (`ergon-tune --shared-stops`), before the loops start.

use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

use crate::cpu::{SchedPolicy, Thread, thread_policy};
use crate::finding::{Finding, HotSet, Severity};
use crate::host::{Host, ReadError};

const ID: &str = "T37";
const T37_EVIDENCE: &str = "this run's probe and /proc/interrupts; Linux \
     admin-guide/kernel-parameters.txt (nohz_full, skew_tick)";
const NOT_CHECKED: &str = "stops shared between busy-spinning CPUs not checked";

const RUN: Duration = Duration::from_secs(1);
/// Shared stops below this are too few to judge.
const MIN_SHARED: usize = 10;

/// A time a spinning thread was not running, in ns from the probe's start.
#[derive(Clone, Copy, Debug, Default)]
struct Gap {
    start: u64,
    len: u64,
}

#[derive(Debug)]
struct Shared {
    gaps: (usize, usize),
    /// Times both were stopped at once, each gap counted once.
    count: usize,
    /// The spacing of the shared stops, when most of the intervals fit it.
    period_ns: Option<u64>,
    median_ns: u64,
    longest_ns: u64,
}

impl Shared {
    /// More than half of each CPU's gaps are shared. Gaps fill a small part of
    /// a probe thread's second, so independent ones do not overlap that often,
    /// however they bunch, unless they come at the same instants. No estimate
    /// of chance is needed, and a smaller share is not judged.
    const fn most_of_both(&self) -> bool {
        self.count * 2 > self.gaps.0 && self.count * 2 > self.gaps.1
    }
}

/// The times a gap of `a` and one of `b` overlap: where and for how long.
/// Each gap is in at most one, so a long one covering many short ones counts
/// once. Each series is in time order and does not overlap itself.
fn overlapping(a: &[Gap], b: &[Gap]) -> Vec<Gap> {
    let (mut ia, mut ib) = (0, 0);
    let mut both = Vec::new();
    while let (Some(one), Some(other)) = (a.get(ia), b.get(ib)) {
        let (end_one, end_other) = (one.start + one.len, other.start + other.len);
        let (from, to) = (one.start.max(other.start), end_one.min(end_other));
        if from < to {
            both.push(Gap {
                start: from,
                len: to - from,
            });
            ia += 1;
            ib += 1;
        } else if end_one <= end_other {
            ia += 1;
        } else {
            ib += 1;
        }
    }
    both
}

/// `a` and `b` are each CPU's gaps in time order.
fn compare(a: &[Gap], b: &[Gap]) -> Shared {
    let both = overlapping(a, b);
    let mut apart: Vec<u64> = both.windows(2).map(|w| w[1].start - w[0].start).collect();
    apart.sort_unstable();
    // Three in five: a missed stop now and then, not two series interleaved.
    let period_ns = apart.get(apart.len() / 2).copied().filter(|&p| {
        let agreeing = apart.iter().filter(|d| d.abs_diff(p) <= p / 10).count();
        agreeing * 5 >= apart.len() * 3
    });

    let mut lengths: Vec<u64> = both.iter().map(|g| g.len).collect();
    lengths.sort_unstable();
    Shared {
        gaps: (a.len(), b.len()),
        count: both.len(),
        period_ns,
        median_ns: lengths.get(lengths.len() / 2).copied().unwrap_or(0),
        longest_ns: lengths.last().copied().unwrap_or(0),
    }
}

/// The interrupts each of `pair` has taken, from `/proc/interrupts`; `None`
/// when a CPU has no column there.
fn interrupts(text: &str, pair: (u32, u32)) -> Option<(u64, u64)> {
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next()?.split_whitespace().collect();
    let column = |cpu: u32| {
        header
            .iter()
            .position(|h| h.strip_prefix("CPU").and_then(|n| n.parse().ok()) == Some(cpu))
    };
    let (first, second) = (column(pair.0)?, column(pair.1)?);
    Some(lines.fold((0, 0), |(a, b), line| {
        let counts: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .map_while(|f| f.parse().ok())
            .collect();
        // `Err:` and `MIS:` hold one total, not a count per CPU.
        if counts.len() < header.len() {
            return (a, b);
        }
        (a + counts[first], b + counts[second])
    }))
}

/// Nanoseconds as microseconds, one decimal.
fn us(ns: u64) -> String {
    format!("{}.{} µs", ns / 1000, ns % 1000 / 100)
}

/// The finding for what `who`'s gaps have in common; `taken` is the
/// interrupts each CPU took meanwhile.
fn report(who: &str, seen: &Shared, taken: Result<(u64, u64), ReadError>) -> Finding {
    let (gaps_a, gaps_b) = seen.gaps;
    let counted = format!(
        "{} of {gaps_a} and {gaps_b} gaps over 1 µs overlapped in {} s",
        seen.count,
        RUN.as_secs()
    );
    if seen.count < MIN_SHARED {
        return Finding::ok(
            ID,
            Severity::Info,
            T37_EVIDENCE,
            format!(
                "{who}: {counted}, too few to report (stops rarer than one in 100 ms are not seen)"
            ),
        );
    }
    if !seen.most_of_both() {
        return Finding::unknown(
            ID,
            Severity::Info,
            T37_EVIDENCE,
            NOT_CHECKED.to_owned(),
            format!(
                "{who}: {counted}, but on at least one most gaps are its own, too many to tell \
                 the shared ones from chance. Probe isolated, quiet CPUs"
            ),
        );
    }
    let period = seen.period_ns.map_or_else(
        || "with no steady spacing established".to_owned(),
        |p| {
            let tenths = (p + 50_000) / 100_000;
            format!("mostly about every {}.{} ms", tenths / 10, tenths % 10)
        },
    );
    let below = "from below the kernel (hypervisor, firmware or hardware), and no setting in it \
                 removes them, nohz_full included. On a virtual machine compare on bare metal of \
                 the same family, or accept them";
    let interrupts = match taken {
        // A kernel takes a CPU from a spinning thread only by an interrupt, and a shared stop
        // needs one on each CPU. Fewer than MIN_SHARED on either side are too few to judge.
        Ok((a, b)) => {
            let explained = a.min(b);
            let rest = (seen.count as u64).saturating_sub(explained);
            let ticking = explained >= MIN_SHARED as u64;
            if ticking && rest < MIN_SHARED as u64 {
                let these = if rest == 0 {
                    "these stops".to_owned()
                } else {
                    format!("all but {rest} of these stops")
                };
                format!(
                    "The CPUs took {a} and {b} interrupts meanwhile (/proc/interrupts), enough in \
                     number to be {these}, so the guest itself may cause them (its timer tick, \
                     for one, can fire on every CPU at once). Fix T1's findings (nohz_full) and \
                     probe CPUs that take few interrupts"
                )
            } else {
                let others = if ticking {
                    ". The others may be the guest's own interrupts (its timer tick, for one): \
                     fix T1's findings (nohz_full), then probe again"
                } else {
                    ""
                };
                format!(
                    "The CPUs took only {a} and {b} interrupts meanwhile (/proc/interrupts), so \
                     at least {rest} of the stops are not the kernel's own work, and not its \
                     timer tick. They come {below}{others}"
                )
            }
        }
        Err(e) => format!(
            "The CPUs' interrupt counts could not be read ({e}), so the kernel's own tick is not \
             ruled out. If it is not that, they come {below}"
        ),
    };
    Finding::found(
        ID,
        Severity::Info,
        T37_EVIDENCE,
        format!(
            "{who} stopped at the same moments {} times in {} s (of {gaps_a} and {gaps_b} gaps \
             over 1 µs seen by a thread spinning on each), {period}, both at once for a median \
             {} and at most {}. {interrupts}",
            seen.count,
            RUN.as_secs(),
            us(seen.median_ns),
            us(seen.longest_ns),
        ),
    )
}

/// Spins on `cpu` for [`RUN`] from `start` and returns the gaps over 1 µs.
#[cfg(target_os = "linux")]
fn watch_cpu(cpu: u32, start: Instant) -> Result<Vec<Gap>, String> {
    use rustix::thread::{CpuSet, sched_setaffinity};
    use rustix::time::{ClockId, clock_gettime};

    const THRESHOLD: Duration = Duration::from_micros(1);
    const MAX_GAPS: usize = 1 << 16;
    let ns = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
    let cpu_time = || {
        let t = clock_gettime(ClockId::ThreadCPUTime);
        Duration::new(
            t.tv_sec.unsigned_abs(),
            u32::try_from(t.tv_nsec).unwrap_or(0),
        )
    };

    let mut set = CpuSet::new();
    let index = usize::try_from(cpu)
        .ok()
        .filter(|&i| i < CpuSet::MAX_CPU)
        .ok_or_else(|| format!("CPU {cpu} is beyond what an affinity mask holds"))?;
    set.set(index);
    sched_setaffinity(None, &set).map_err(|e| {
        format!("cannot run a thread on CPU {cpu} (outside this process's cpuset?): {e}")
    })?;
    // Written now, so recording a gap takes no page fault.
    let mut gaps = vec![Gap::default(); MAX_GAPS];
    let mut seen = 0;
    while Instant::now() < start {}
    let ran_before = cpu_time();
    let mut last = Instant::now();
    let (first, end) = (last, start + RUN);
    loop {
        let now = Instant::now();
        let len = now - last;
        if len > THRESHOLD
            && let Some(slot) = gaps.get_mut(seen)
        {
            *slot = Gap {
                start: ns(last - start),
                len: ns(len),
            };
            seen += 1;
        }
        last = now;
        if now >= end {
            break;
        }
    }
    usable(
        cpu,
        first - start,
        cpu_time().saturating_sub(ran_before),
        last - first,
    )?;
    if seen == MAX_GAPS {
        return Err(format!(
            "over {MAX_GAPS} gaps on CPU {cpu}: too noisy to tell which are shared"
        ));
    }
    gaps.truncate(seen);
    Ok(gaps)
}

/// Whether a run over `wall` of a thread that started `late` and ran `ran`
/// can be judged.
#[cfg(any(target_os = "linux", test))]
fn usable(cpu: u32, late: Duration, ran: Duration, wall: Duration) -> Result<(), String> {
    // A late thread saw only part of the second.
    if late > Duration::from_millis(10) {
        return Err(format!(
            "the probe thread started {} ms late on CPU {cpu}: something kept it from running",
            late.as_millis()
        ));
    }
    // With another task on the CPU the gaps are its time slices.
    if ran * 10 < wall * 9 {
        return Err(format!(
            "the probe got only {}% of CPU {cpu}: another task runs there (probe before the \
             loops start), or time is taken from the guest",
            ran.as_micros() * 100 / wall.as_micros().max(1)
        ));
    }
    Ok(())
}

/// Both CPUs' gaps over the same second. It returns in a few seconds whatever
/// else runs on those CPUs.
#[cfg(target_os = "linux")]
fn probe(pair: (u32, u32)) -> Result<(Vec<Gap>, Vec<Gap>), String> {
    use rustix::thread::{CpuSet, gettid, sched_setaffinity};
    use std::sync::mpsc;

    // Late enough for both threads to be on their CPUs.
    let start = Instant::now() + Duration::from_millis(20);
    let until = start + RUN + Duration::from_secs(2);
    std::thread::scope(|s| {
        let spawn = |cpu| {
            let (tid, tids) = mpsc::channel();
            let (done, gaps) = mpsc::channel();
            std::thread::Builder::new()
                .spawn_scoped(s, move || {
                    let _ = tid.send(gettid());
                    let _ = done.send(watch_cpu(cpu, start));
                })
                .map(|_| (cpu, tids, gaps))
                .map_err(|e| format!("cannot start a probe thread: {e}"))
        };
        // Each thread that started is waited for, even when the other did not:
        // a return before that would leave the scope to wait for it for good.
        let workers = [spawn(pair.0), spawn(pair.1)];
        let [a, b] = workers.map(|worker| {
            let (cpu, tids, gaps) = worker?;
            gaps.recv_timeout(until.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    // Starved, by a real-time thread that never yields, say:
                    // allowed on every CPU but that one (within its cpuset) it
                    // ends at once, and the scope can.
                    if let Ok(tid) = tids.try_recv() {
                        let mut elsewhere = CpuSet::new();
                        for i in (0..CpuSet::MAX_CPU).filter(|&i| i != cpu as usize) {
                            elsewhere.set(i);
                        }
                        let _ = sched_setaffinity(Some(tid), &elsewhere);
                    }
                    Err(format!(
                        "the probe thread could not run on CPU {cpu} (a real-time thread there \
                         that never yields?)"
                    ))
                })
        });
        Ok((a?, b?))
    })
}

#[cfg(not(target_os = "linux"))]
fn probe(_pair: (u32, u32)) -> Result<(Vec<Gap>, Vec<Gap>), String> {
    Err("not Linux".to_owned())
}

/// Whether the probe's threads, which take the caller's policy, would keep
/// their CPUs from everything else.
fn never_yields(policy: Option<SchedPolicy>, rt_runtime_us: Option<i64>) -> bool {
    matches!(policy, Some(SchedPolicy::Fifo | SchedPolicy::RoundRobin))
        && rt_runtime_us.is_none_or(|us| us < 0)
}

/// T37: the first two busy-spinning CPUs of `cpus` do not stop at the same
/// moments.
///
/// Two threads spin, one on each, for a second, and note each gap over 1 µs.
/// When at least ten gaps overlap, and more than half of each CPU's, they are
/// reported with their spacing and length, and with how many of them the
/// interrupts taken meanwhile cannot explain: those are not the kernel's own
/// work. Information. With fewer than two such CPUs, for a tree, when a thread
/// started late, got less than 90% of its CPU or could not run at all, when the
/// caller is a real-time thread with RT throttling off, or when ten or more gaps
/// overlap but most on one CPU are its own, the result is unknown.
///
/// **It takes CPU time**: call it before the loops start, never beside them.
/// It returns within a few seconds.
#[must_use]
pub fn t37_shared_stops(host: &Host, cpus: &HotSet) -> Finding {
    let not_checked = |why: String| {
        Finding::unknown(
            ID,
            Severity::Info,
            T37_EVIDENCE,
            NOT_CHECKED.to_owned(),
            why,
        )
    };
    let spinning = cpus.spinning();
    let mut two = spinning.iter();
    let (Some(a), Some(b)) = (two.next(), two.next()) else {
        return not_checked("it needs two busy-spinning CPUs".to_owned());
    };
    if !host.is_live() {
        return not_checked(
            "it spins on this machine's CPUs, so it cannot check a tree (--root)".to_owned(),
        );
    }
    if never_yields(
        thread_policy(host, Thread::Current).ok(),
        host.read_i64("/proc/sys/kernel/sched_rt_runtime_us").ok(),
    ) {
        return not_checked(
            "this is a real-time thread and RT throttling is off (sched_rt_runtime_us -1), so \
             the probe's threads would not let anything else run on their CPUs"
                .to_owned(),
        );
    }
    let taken = || {
        const PATH: &str = "/proc/interrupts";
        interrupts(&host.read(PATH)?, (a, b)).ok_or_else(|| ReadError::Malformed {
            path: PATH.to_owned(),
            detail: "no column for a probed CPU",
        })
    };
    let before = taken();
    let (gaps_a, gaps_b) = match probe((a, b)) {
        Ok(gaps) => gaps,
        Err(why) => return not_checked(why),
    };
    let meanwhile = before.and_then(|(x, y)| {
        let (later_x, later_y) = taken()?;
        Ok((later_x.saturating_sub(x), later_y.saturating_sub(y)))
    });
    let who = format!("{} and {}", cpus.describe(a), cpus.describe(b));
    report(&who, &compare(&gaps_a, &gaps_b), meanwhile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostCheckPolicy, Role, Status};

    const SECOND: u64 = 1_000_000_000;

    /// `n` gaps of `len` ns over a second, one at a pseudo-random place in
    /// each of `n` equal slots.
    fn noise(seed: u64, n: u64, len: u64) -> Vec<Gap> {
        burst(SECOND, seed, n, len)
    }

    /// The same, all inside the first `over` ns.
    fn burst(over: u64, seed: u64, n: u64, len: u64) -> Vec<Gap> {
        let slot = over / n;
        let mut x = seed;
        (0..n)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                Gap {
                    start: i * slot + x % (slot - len),
                    len,
                }
            })
            .collect()
    }

    /// A 3 µs stop every 4 ms (a shade under, as measured periods are),
    /// `late` ns after the CPU it is compared with.
    fn every_4_ms(late: u64) -> Vec<Gap> {
        (0..250)
            .map(|i| Gap {
                start: i * 3_999_900 + 1_000 + late,
                len: 3_000,
            })
            .collect()
    }

    /// `stops` among `n` other gaps; one CPU's gaps never overlap.
    fn with_noise(seed: u64, n: u64, stops: Vec<Gap>) -> Vec<Gap> {
        let mut all = stops;
        all.extend(noise(seed, n, 1_500));
        all.sort_unstable_by_key(|g| g.start);
        all.dedup_by(|next, kept| next.start < kept.start + kept.len);
        all
    }

    /// What the check says about two CPUs' gaps, with no interrupts counted.
    fn verdict(a: &[Gap], b: &[Gap]) -> Finding {
        report("CPU 2 and CPU 3", &compare(a, b), Ok((0, 0)))
    }

    fn not_checked(a: &[Gap], b: &[Gap]) {
        let f = verdict(a, b);
        assert!(f.is_unknown(), "{:?}: {f}", compare(a, b));
    }

    #[test]
    fn periodic_shared_stops_are_found_with_their_period_and_length() {
        let a = with_noise(0x1234_5678, 100, every_4_ms(0));
        let b = with_noise(0x9e37_79b9, 100, every_4_ms(200));
        let seen = compare(&a, &b);
        assert!(verdict(&a, &b).is_finding(), "{seen:?}");
        assert!((248..260).contains(&seen.count), "{seen:?}");
        assert!(
            seen.period_ns
                .is_some_and(|p| p.abs_diff(4_000_000) < 40_000),
            "{seen:?}"
        );
        // The time both were stopped: the 3 µs less the 200 ns skew.
        assert_eq!(seen.median_ns, 2_800, "{seen:?}");
    }

    /// Stops both share, lost among each CPU's own.
    #[test]
    fn shared_stops_among_many_private_ones_are_not_checked() {
        not_checked(
            &with_noise(0x1234_5678, 10_000, every_4_ms(0)),
            &with_noise(0x9e37_79b9, 10_000, every_4_ms(200)),
        );
    }

    /// Both CPUs busy in the same tenth of a second, each at its own times.
    #[test]
    fn independent_bursts_at_the_same_time_are_not_checked() {
        not_checked(
            &burst(SECOND / 10, 0x1234_5678, 1_000, 2_000),
            &burst(SECOND / 10, 0x9e37_79b9, 1_000, 2_000),
        );
    }

    /// Two queues each interrupting once, at its own time, in the same 100 µs
    /// of every millisecond: about 40 overlaps by chance.
    #[test]
    fn short_bursts_every_millisecond_are_not_checked() {
        let queue = |seed| -> Vec<Gap> {
            burst(SECOND / 10, seed, 1_000, 2_000)
                .into_iter()
                .zip(0..)
                .map(|(g, i)| Gap {
                    start: i * 1_000_000 + g.start % 100_000,
                    len: g.len,
                })
                .collect()
        };
        not_checked(&queue(0x1234_5678), &queue(0x9e37_79b9));
    }

    /// One CPU descheduled for 3 ms every 33 ms, the other interrupted every
    /// 4 ms: most of the long gaps cover an interrupt by chance.
    #[test]
    fn long_gaps_over_another_series_are_not_checked() {
        let descheduled: Vec<Gap> = (0..30)
            .map(|i| Gap {
                start: 500_000 + i * 33_000_000,
                len: 3_000_000,
            })
            .collect();
        let interrupted: Vec<Gap> = (0..250)
            .map(|i| Gap {
                start: 1_250_000 + i * 4_000_000,
                len: 2_000,
            })
            .collect();
        not_checked(&descheduled, &interrupted);
        not_checked(&interrupted, &descheduled);
    }

    #[test]
    fn one_long_gap_counts_once() {
        let long = [Gap {
            start: 1_000,
            len: 1_000_000,
        }];
        let short: Vec<Gap> = (0..12)
            .map(|i| Gap {
                start: 2_000 + i * 50_000,
                len: 2_000,
            })
            .collect();
        for (a, b) in [(&long[..], &short[..]), (&short[..], &long[..])] {
            let seen = compare(a, b);
            assert_eq!(seen.count, 1, "{seen:?}");
            assert_eq!(seen.longest_ns, 2_000, "{seen:?}");
        }
    }

    #[test]
    fn a_missed_stop_does_not_hide_the_spacing() {
        let missed: Vec<Gap> = every_4_ms(0)
            .into_iter()
            .enumerate()
            .filter_map(|(i, g)| (i % 4 != 3).then_some(g))
            .collect();
        let seen = compare(&missed, &missed);
        assert_eq!(seen.period_ns, Some(3_999_900), "{seen:?}");
    }

    #[test]
    fn a_late_or_starved_probe_thread_is_not_checked() {
        let second = Duration::from_secs(1);
        assert_eq!(usable(3, Duration::ZERO, second, second), Ok(()));
        let (late, ran) = (Duration::from_millis(300), Duration::from_millis(700));
        let why = usable(3, late, ran, ran);
        assert!(why.as_ref().is_err_and(|e| e.contains("late")), "{why:?}");
        let why = usable(3, Duration::ZERO, second / 2, second);
        assert!(
            why.as_ref().is_err_and(|e| e.contains("only 50%")),
            "{why:?}"
        );
    }

    #[test]
    fn a_real_time_caller_with_throttling_off_is_refused() {
        use SchedPolicy::{Fifo, Other, RoundRobin};
        assert!(never_yields(Some(Fifo), Some(-1)));
        assert!(never_yields(Some(RoundRobin), Some(-1)));
        assert!(!never_yields(Some(Fifo), Some(950_000)));
        assert!(!never_yields(Some(Other), Some(-1)));
    }

    #[test]
    fn unshared_noise_is_not_reported() {
        let (a, b) = (
            noise(0x1234_5678, 300, 2_000),
            noise(0x9e37_79b9, 300, 2_000),
        );
        let f = verdict(&a, &b);
        assert!(!f.is_finding() && !f.is_unknown(), "{f}");
        assert_eq!(compare(&a, &b).gaps, (300, 300));
    }

    /// Two noisy CPUs overlap often without stopping together.
    #[test]
    fn overlap_that_chance_explains_is_not_checked() {
        let (a, b) = (
            noise(0x1234_5678, 20_000, 2_000),
            noise(0x9e37_79b9, 20_000, 2_000),
        );
        assert!(compare(&a, &b).count > 100);
        not_checked(&a, &b);
    }

    #[test]
    fn too_few_shared_stops_are_not_reported() {
        let few: Vec<Gap> = every_4_ms(0).into_iter().take(5).collect();
        let f = verdict(&few, &few);
        assert_eq!(compare(&few, &few).count, 5);
        assert!(!f.is_finding() && !f.is_unknown(), "{f}");
    }

    #[test]
    fn shared_stops_at_irregular_times_have_no_period() {
        let stops = noise(0x1234_5678, 200, 3_000);
        let seen = compare(&stops, &stops);
        assert!(verdict(&stops, &stops).is_finding(), "{seen:?}");
        assert_eq!(seen.period_ns, None, "{seen:?}");
    }

    /// Two 4 ms series 1.8 ms apart: no one period describes the gaps.
    #[test]
    fn two_interleaved_series_have_no_period() {
        let mut both = every_4_ms(0);
        both.extend(every_4_ms(1_800_000));
        both.sort_unstable_by_key(|g| g.start);
        let seen = compare(&both, &both);
        assert!(verdict(&both, &both).is_finding(), "{seen:?}");
        assert_eq!(seen.period_ns, None, "{seen:?}");
    }

    #[test]
    fn one_hot_cpu_is_not_checked_and_does_not_stop_a_require_start() {
        let one = HotSet::new()
            .with(3, Role::Loop)
            .with(4, Role::Housekeeping);
        let f = t37_shared_stops(&Host::system(), &one);
        assert!(
            matches!(&f.status, Status::Unknown(why) if why.contains("two")),
            "{f}"
        );
        assert_eq!(HostCheckPolicy::Require.refusal(&[f]), None);
    }

    /// A guest stops a spinning thread only by an interrupt, so the shared
    /// stops beyond the interrupts of the CPU that took fewer are not its own.
    #[test]
    fn the_message_follows_the_interrupt_counts() {
        let seen = compare(&every_4_ms(0), &every_4_ms(200));
        let below = report("CPU 2 and CPU 3", &seen, Ok((3, 2)));
        assert!(below.is_finding() && !below.is_warning(), "{below}");
        for part in [
            "250 times",
            "mostly about every 4.0 ms",
            "2.8 µs",
            "at least 248 of the stops are not the kernel's own",
            "not its timer tick",
            "nohz_full",
            "bare metal",
        ] {
            assert!(below.message.contains(part), "{part}: {below}");
        }
        // One CPU ticks and the other does not: the quieter one decides.
        let one_ticks = report("CPU 2 and CPU 3", &seen, Ok((1_000, 6)));
        assert!(one_ticks.message.contains("at least 244"), "{one_ticks}");
        let own = report("CPU 2 and CPU 3", &seen, Ok((260, 251)));
        assert!(own.message.contains("Fix T1"), "{own}");
        assert!(!own.message.contains("bare metal"), "{own}");
    }

    /// A ticking guest with other stops as well is told both, and a handful
    /// the interrupts cannot explain does not outweigh the rest.
    #[test]
    fn a_ticking_guest_is_still_told_to_fix_its_tick() {
        let seen = compare(&every_4_ms(0), &every_4_ms(200));
        let mixed = report("CPU 2 and CPU 3", &seen, Ok((200, 210)));
        for part in ["at least 50 of the stops", "bare metal", "fix T1"] {
            assert!(mixed.message.contains(part), "{part}: {mixed}");
        }
        let nearly_all = report("CPU 2 and CPU 3", &seen, Ok((247, 260)));
        for part in ["all but 3 of these stops", "Fix T1"] {
            assert!(nearly_all.message.contains(part), "{part}: {nearly_all}");
        }
        assert!(!nearly_all.message.contains("bare metal"), "{nearly_all}");
    }

    #[test]
    fn interrupts_are_summed_per_cpu() {
        let text = "           CPU0       CPU1       CPU3
 10:          5          6          7     GICv3  27 Level     arch_timer
IPI0:         1          2          3       Rescheduling interrupts
Err:          9
";
        assert_eq!(interrupts(text, (1, 3)), Some((8, 10)));
        assert_eq!(interrupts(text, (1, 2)), None);
    }
}
