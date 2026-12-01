# ergo-cpus

Reads the CPU lists a pod gets from the ergon-shared-cpus NRI plugin and pins
threads to them by index. The app never needs real CPU numbers.

| Variable | Meaning |
|---|---|
| `ERGON_ISOLATED_CPUS` | the pod's exclusive CPUs, sorted (set only for a container with exclusive CPUs): pin hot threads by index into this list |
| `ERGON_SHARED_CPUS` | the shared CPUs (threads start on them when the plugin's start-affinity hook is injected): helpers, the Aeron conductor, logging |
| `ERGON_SHARED_MILLICPUS` | the millicpus asked for (optional) |

```rust,no_run
use ergo_cpus::{Assignments, AffinityGuard};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cpus = Assignments::from_env()?;

    // A thread that is still on the shared CPUs may create helpers freely.
    // Pin the hot thread, then borrow the shared mask for anything it spawns:
    let hot = cpus.pin_current_to_isolated(0)?;
    {
        let _shared = AffinityGuard::to_shared(&cpus)?;
        // spawn the Aeron conductor or a logging thread here: it inherits the shared CPUs
    }
    // the hot thread is on isolated index 0 again
    println!("hot thread on cpu {hot}");
    Ok(())
}
```

Pinning needs Linux. Elsewhere the lists still parse and the pinning calls
return `PinError::Unsupported`.

Limits:

- Pods with the `cpu-partition` grant are not covered. The exclusive CPUs
  then live in the child cgroup `$ERGON_ISOLATED_CGROUP`: a thread must be
  moved into its `cgroup.threads` before it can pin, and from there
  `AffinityGuard::to_shared` fails with `EINVAL` (the shared CPUs are outside
  that cpuset). Create helpers before moving the hot thread, or move them back
  through `cgroup.threads` (see the latency-pods book page). Reasoned from
  cpuset rules, not tested.
- Guards must end in reverse order of creation. Keep each in a `{ }` block;
  do not `drop` an outer guard while an inner one is live.
- `ERGON_ISOLATED_CPUS` and `ERGON_SHARED_CPUS` must not overlap (a typed
  error). Two isolated indices can still be SMT siblings of one core: check the
  host's thread siblings if two hot threads must not share a core.
- More than 1024 CPUs: `current_affinity` and the guards fail with `EINVAL`.
- `ERGON_SHARED_BURST_CPUS` (shared-burst) is the planned next variable; it
  is not read yet.
- The Linux tests need a host that lets the test thread run on 2+ CPUs.
