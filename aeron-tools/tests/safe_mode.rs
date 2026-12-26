//! Safe mode on the command line: what it refuses, what it leaves on, what it
//! says on standard error, and that nothing in the arguments or the
//! environment turns it off.
//!
//! The host name is never this machine's: `common::ergo_aeron_tools` clears the
//! patterns, and a test that wants a name match injects `NODE_NAME`.

#![cfg(feature = "cli")]

mod common;

use std::process::Output;
use std::time::{Duration, Instant};

use common::TestResult;
use common::driver::Fixture;

/// A throwaway command line with `env` set on top of the clean test
/// environment.
fn run(env: &[(&str, &str)], args: &[&str]) -> Result<Output, std::io::Error> {
    let mut command = common::ergo_aeron_tools();
    command.args(args);
    for (k, v) in env {
        command.env(k, v);
    }
    command.output()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Every way to ask for something that acts on the live system.
const ASKS: [(&[&str], &str); 7] = [
    (
        &["driver", "terminate", "--write", "--confirm", "1@1"],
        "driver terminate",
    ),
    (&["driver", "terminate"], "driver terminate"),
    (&["counters", "--write"], "--write"),
    (&["counters", "--embedded"], "--embedded"),
    (&["counters", "--control", "aeron:ipc"], "--control"),
    (&["recordings", "--control", "aeron:ipc"], "recordings"),
    (&["replay", "0"], "replay"),
];

#[test]
fn each_thing_that_acts_on_the_live_system_is_refused_in_safe_mode() -> TestResult {
    let fx = Fixture::start("safe-mode-refusals")?;
    let dir = fx.dir.display().to_string();
    for how in [
        ("env", "ERGO_AERON_SAFE", "1"),
        ("env", "ERGO_AERON_SAFE", "yes"),
    ] {
        for (ask, what) in ASKS {
            let mut args = vec!["--aeron-dir", dir.as_str()];
            args.extend(ask);
            let o = run(&[(how.1, how.2)], &args)?;
            let err = stderr(&o);
            assert_eq!(o.status.code(), Some(2), "{ask:?}: {err}");
            assert!(err.contains("safe mode is on"), "{ask:?}: {err}");
            assert!(err.contains(what), "{ask:?}: {err}");
            assert!(err.contains("ERGO_AERON_SAFE"), "{ask:?}: {err}");
            assert!(o.stdout.is_empty(), "{ask:?} printed");
        }
    }
    // The flag does the same, and the environment cannot take it back.
    for (ask, what) in ASKS {
        let mut args = vec!["--safe", "--aeron-dir", dir.as_str()];
        args.extend(ask);
        let o = run(&[("ERGO_AERON_SAFE", "0")], &args)?;
        let err = stderr(&o);
        assert_eq!(o.status.code(), Some(2), "{ask:?}: {err}");
        assert!(
            err.contains("safe mode is on") && err.contains(what),
            "{err}"
        );
        assert!(err.contains("--safe was given"), "{err}");
    }
    // The terminal UI's flags are refused before it asks for a terminal.
    for flag in ["--write", "--embedded", "--control=aeron:ipc"] {
        let o = run(
            &[("ERGO_AERON_SAFE", "1")],
            &["--aeron-dir", dir.as_str(), flag],
        )?;
        let err = stderr(&o);
        assert_eq!(o.status.code(), Some(2), "{flag}: {err}");
        assert!(err.contains("safe mode is on"), "{flag}: {err}");
    }
    // The driver was never touched.
    assert!(ergo_aeron_tools::read(&fx.dir, common::driver::now_ms())?.heartbeat_age_ms() < 2_000);
    Ok(())
}

#[test]
fn empty_and_zero_leave_safe_mode_off_and_reads_stay_on() -> TestResult {
    let fx = Fixture::start("safe-mode-off")?;
    let dir = fx.dir.display().to_string();
    for value in ["", "0"] {
        let o = run(
            &[("ERGO_AERON_SAFE", value)],
            &["--aeron-dir", &dir, "counters", "--write"],
        )?;
        assert!(o.status.success(), "{value:?}: {}", stderr(&o));
        assert!(!stderr(&o).contains("safe mode"), "{}", stderr(&o));
    }
    for ask in [
        vec!["counters"],
        vec!["streams"],
        vec!["driver"],
        vec!["health"],
        // The archive's driver's counters only: no session, no client.
        vec!["recording-lag"],
    ] {
        let mut args = vec!["--aeron-dir", dir.as_str()];
        args.extend(&ask);
        let o = run(&[("ERGO_AERON_SAFE", "1")], &args)?;
        assert!(
            o.status.code().is_some_and(|c| c <= 1),
            "{ask:?}: {}",
            stderr(&o)
        );
        assert!(
            !stderr(&o).contains("safe mode is on"),
            "{ask:?}: {}",
            stderr(&o)
        );
    }
    Ok(())
}

#[test]
fn messages_still_reads_in_safe_mode() -> TestResult {
    let fx = Fixture::start("safe-mode-messages")?;
    let (_ctx, aeron) = fx.client()?;
    let uri = c"aeron:ipc?term-length=65536";
    let sub = aeron.add_subscription(uri, 3501, Duration::from_secs(5))?;
    let p = aeron.add_publication(uri, 3501, Duration::from_secs(5))?;
    let until = Instant::now() + Duration::from_secs(5);
    while p.offer(b"hello safe mode").is_err() && Instant::now() < until {}
    fx.wait_for(|s| s.counters.iter().any(|c| c.type_id == 12 && c.value > 0))?;
    let dir = fx.dir.display().to_string();
    let o = run(
        &[("ERGO_AERON_SAFE", "1")],
        &[
            "messages",
            "--aeron-dir",
            &dir,
            "--stream",
            "3501",
            "--format",
            "raw",
        ],
    )?;
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("hello safe mode"),
        "nothing read"
    );
    drop(sub);
    Ok(())
}

/// Every way of writing the production list reads the same, for the host name
/// and for `NODE_NAME`, and `ERGO_AERON_PROD` marks production whatever the
/// list says. `kubectl aeron` is held to the same table.
#[cfg(unix)]
#[test]
fn the_production_list_reads_as_the_table_says() -> TestResult {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    use ergo_aeron_tools::safe::{self, NODE_VAR, PATTERNS_VAR, PROD_VAR};

    let bytes = |text: &str| {
        let text = text.replace("\\n", "\n").replace("\\r", "\r");
        let parts: Vec<&[u8]> = text.split("\\xff").map(str::as_bytes).collect();
        OsString::from_vec(parts.join(&0xff))
    };
    let mut wrong = Vec::new();
    for row in include_str!("fixtures/production-names.tsv")
        .lines()
        .filter(|row| !row.starts_with('#'))
    {
        let mut cells = row.split('\t');
        let (Some(list), Some(name), Some(want)) = (cells.next(), cells.next(), cells.next())
        else {
            return Err(format!("not three columns: {row:?}").into());
        };
        let list = match list {
            "-" => None,
            "\"\"" => Some(OsString::new()),
            text => Some(bytes(text)),
        };
        let mark = cells.next().map(|text| text.trim_matches('"'));
        for (node, host) in [(None, name), (Some(name), "box")] {
            let var = |var: &str| match var {
                PATTERNS_VAR => list.clone(),
                NODE_VAR => node.map(OsString::from),
                PROD_VAR => mark.map(OsString::from),
                _ => None,
            };
            let is = safe::detect(false, var, host).is_some_and(|s| s.production().is_some());
            if is != (want == "yes") {
                wrong.push(format!("{row:?} (NODE_NAME {node:?}): production is {is}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

#[test]
fn a_production_name_says_so_on_standard_error_only() -> TestResult {
    let fx = Fixture::start("safe-mode-prod")?;
    let dir = fx.dir.display().to_string();
    // NODE_NAME is the injected name; the pattern is one nobody has.
    let env = [
        ("NODE_NAME", "node-injected-prod-marker-3"),
        ("ERGO_AERON_PROD_PATTERNS", "Injected-Prod-Marker"),
    ];
    let o = run(&env, &["--aeron-dir", &dir, "counters", "--format", "json"])?;
    let err = stderr(&o);
    assert!(o.status.success(), "{err}");
    let want = "[PROD SAFE: NODE_NAME matched 'injected-prod-marker']";
    assert!(err.contains(want), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(!err.contains('\u{1b}'), "colour with no terminal: {err:?}");
    let out = String::from_utf8(o.stdout)?;
    assert!(!out.contains("PROD SAFE"), "{out}");
    for line in out.lines() {
        serde_json::from_str::<serde_json::Value>(line)?;
    }
    // Red when colour is asked for, plain when it is refused.
    let mut forced = env.to_vec();
    forced.push(("CLICOLOR_FORCE", "1"));
    let red = stderr(&run(&forced, &["--aeron-dir", &dir, "counters"])?);
    assert!(
        red.contains("\u{1b}[1;31m") && red.contains(want),
        "{red:?}"
    );
    forced.push(("NO_COLOR", "1"));
    let plain = stderr(&run(&forced, &["--aeron-dir", &dir, "counters"])?);
    assert!(
        !plain.contains('\u{1b}') && plain.contains(want),
        "{plain:?}"
    );
    // The patterns turn it off for a name, ERGO_AERON_SAFE=1 does not name it.
    let o = run(
        &[
            ("NODE_NAME", "node-injected-prod-marker-3"),
            ("ERGO_AERON_SAFE", "1"),
        ],
        &["--aeron-dir", &dir, "counters"],
    )?;
    assert!(!stderr(&o).contains("PROD SAFE"), "{}", stderr(&o));
    Ok(())
}

#[test]
fn the_production_variable_marks_a_run_whatever_the_patterns_say() -> TestResult {
    let fx = Fixture::start("safe-mode-marked")?;
    let dir = fx.dir.display().to_string();
    let env = [
        ("ERGO_AERON_PROD", "context eu-1"),
        ("ERGO_AERON_PROD_PATTERNS", ""),
    ];
    let o = run(&env, &["--aeron-dir", &dir, "counters"])?;
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("[PROD SAFE: context eu-1]"),
        "{}",
        stderr(&o)
    );
    // It is safe mode: the refusals hold.
    let o = run(&env, &["--aeron-dir", &dir, "counters", "--write"])?;
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert!(
        stderr(&o).contains("ERGO_AERON_PROD is set"),
        "{}",
        stderr(&o)
    );
    Ok(())
}

#[test]
fn a_command_that_reads_the_live_log_files_warns_on_standard_error() -> TestResult {
    let fx = Fixture::start("safe-mode-warn")?;
    let dir = fx.dir.display().to_string();
    let env = [("ERGO_AERON_PROD", "eu-1")];
    let counters = stderr(&run(&env, &["--aeron-dir", &dir, "counters"])?);
    assert!(!counters.contains("live log files"), "{counters}");
    for ask in [
        vec!["messages", "--stream", "1"],
        vec!["log", "--stream", "1"],
    ] {
        let mut args = vec!["--aeron-dir", dir.as_str()];
        args.extend(&ask);
        let err = stderr(&run(&env, &args)?);
        assert!(err.contains("reads the live log files"), "{ask:?}: {err}");
        assert!(err.contains("no client, no subscription"), "{ask:?}: {err}");
    }
    Ok(())
}
