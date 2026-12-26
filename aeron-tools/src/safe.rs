//! Safe mode: everything that acts on or attaches to the live system is off.
//!
//! It is on for [`SAFE_VAR`] or `--safe`, for [`PROD_VAR`], and when the
//! host name or `NODE_NAME` holds a production pattern. Once [`engage`]d it
//! stays on for the life of the process: nothing the tool reads, no flag and
//! no key turns it off. The calls that reach the live system (a driver of
//! the tool's own, a client, a viewer, a termination request) ask
//! [`allow`] first, so a new flag or key that reaches them is refused too.
//!
//! It guards against mistakes. It is not a security boundary: whoever can
//! run the tool can change its environment.

use std::ffi::{OsStr, OsString};
use std::sync::OnceLock;

use crate::tables::clean;

/// Any value but empty or `0` turns safe mode on.
pub const SAFE_VAR: &str = "ERGO_AERON_SAFE";
/// A reason: any non-empty value marks this as production.
pub const PROD_VAR: &str = "ERGO_AERON_PROD";
/// Parts of a production machine's name, separated by commas or lines
/// (default `prod`; empty: names are not looked at).
pub const PATTERNS_VAR: &str = "ERGO_AERON_PROD_PATTERNS";
/// The node's name, matched like the host name.
pub const NODE_VAR: &str = "NODE_NAME";

/// What safe mode turns off.
pub const OFF: &str = "driver terminate, --write, --embedded, --control, c / F12 and replay";

/// Longest reason shown in the mark, so it leaves room for the rest.
const MARKED: usize = 40;

static ENGAGED: OnceLock<Safe> = OnceLock::new();

/// Why safe mode is on: at least one of these.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Safe {
    /// [`PROD_VAR`]'s reason.
    marked: Option<String>,
    /// Which name held a pattern, and the pattern.
    matched: Option<(&'static str, String)>,
    /// A variable that says what production is (patterns, node name) could
    /// not be read as text.
    unreadable: Option<&'static str>,
    /// [`SAFE_VAR`] is on.
    env: bool,
    /// `--safe` was given.
    flag: bool,
}

/// Whether safe mode is on, and why: `flag` is `--safe`, `var` reads the
/// environment, `host` is this machine's name.
pub fn detect(flag: bool, var: impl Fn(&str) -> Option<OsString>, host: &str) -> Option<Safe> {
    let lossy = |name: &str| var(name).map(|v| v.to_string_lossy().into_owned());
    let marked = lossy(PROD_VAR)
        .filter(|reason| !reason.is_empty())
        .map(|reason| shorten(&clean(&reason)));
    let node = lossy(NODE_VAR);
    let names = [("host name", Some(host)), (NODE_VAR, node.as_deref())];
    let matched = production_match(
        var(PATTERNS_VAR).as_deref(),
        names
            .into_iter()
            .filter_map(|(source, name)| Some((source, name?))),
    );
    // What cannot be read cannot rule production out: fail closed.
    let unreadable = if matched.is_err() {
        Some(PATTERNS_VAR)
    } else {
        var(NODE_VAR)
            .is_some_and(|v| v.to_str().is_none())
            .then_some(NODE_VAR)
    };
    let matched = matched
        .ok()
        .flatten()
        .map(|(source, p)| (source, shorten(&clean(&p))));
    let env = var(SAFE_VAR).is_some_and(|v| !v.is_empty() && v.as_os_str() != "0");
    let safe = Safe {
        marked,
        matched,
        unreadable,
        env,
        flag,
    };
    (safe.flag
        || safe.env
        || safe.marked.is_some()
        || safe.matched.is_some()
        || safe.unreadable.is_some())
    .then_some(safe)
}

/// The production list ([`PATTERNS_VAR`]) is not text.
#[derive(Debug)]
pub(crate) struct NotText;

/// The first of `names`, each with its source, that holds a part of the
/// production `list` ([`PATTERNS_VAR`]'s value), with that part.
///
/// Parts end at a comma or a line end, case and surrounding space do not count,
/// unset is `prod` and empty holds nothing. `kubectl aeron` must read the list
/// the same way.
pub(crate) fn production_match<'a, S>(
    list: Option<&OsStr>,
    names: impl IntoIterator<Item = (S, &'a str)>,
) -> Result<Option<(S, String)>, NotText> {
    let list = list.map_or(Some("prod"), OsStr::to_str).ok_or(NotText)?;
    Ok(names.into_iter().find_map(|(source, name)| {
        let name = name.to_lowercase();
        list.split([',', '\n'])
            .map(|part| part.trim().to_lowercase())
            .find(|part| !part.is_empty() && name.contains(part.as_str()))
            .map(|part| (source, part))
    }))
}

/// `text` cut to what the mark has room for.
fn shorten(text: &str) -> String {
    if text.chars().count() <= MARKED {
        text.to_owned()
    } else {
        let head: String = text.chars().take(MARKED - 2).collect();
        format!("{head}..")
    }
}

/// This machine's name.
#[must_use]
pub fn host_name() -> String {
    #[cfg(unix)]
    {
        rustix::system::uname()
            .nodename()
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(not(unix))]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
}

/// Turn safe mode on for the rest of this process; there is no way back.
/// The first call's reasons stand.
pub fn engage(safe: Safe) -> &'static Safe {
    ENGAGED.get_or_init(|| safe)
}

/// Safe mode as engaged, if it is.
#[must_use]
pub fn engaged() -> Option<&'static Safe> {
    ENGAGED.get()
}

/// `Err` naming safe mode when it is engaged: every call that attaches to or
/// acts on the live system asks this first, and `what` says what it was.
///
/// # Errors
///
/// The refusal text, when safe mode is on.
pub fn allow(what: &str) -> Result<(), String> {
    engaged().map_or(Ok(()), |safe| Err(safe.refusal(what)))
}

impl Safe {
    /// Safe mode asked for with `--safe` and nothing else.
    #[must_use]
    pub fn forced() -> Self {
        Self {
            flag: true,
            ..Self::default()
        }
    }

    /// What marks this as production, if anything does.
    #[must_use]
    pub fn production(&self) -> Option<String> {
        self.marked
            .clone()
            .or_else(|| {
                self.matched
                    .as_ref()
                    .map(|(source, pattern)| format!("{source} matched '{pattern}'"))
            })
            .or_else(|| {
                self.unreadable
                    .map(|name| format!("{name} is not valid UTF-8"))
            })
    }

    /// The mark shown: `[PROD SAFE: why]` or `[SAFE]`.
    #[must_use]
    pub fn mark(&self) -> String {
        self.production()
            .map_or_else(|| "[SAFE]".to_owned(), |why| format!("[PROD SAFE: {why}]"))
    }

    /// Why it is on, and for each reason how to turn it off.
    #[must_use]
    pub fn why(&self) -> String {
        let mut parts = Vec::new();
        if let Some(reason) = &self.marked {
            parts.push(format!(
                "{PROD_VAR} is set ({reason}): restart without it (unset it where it is set). kubectl aeron sets it from the context, API server and node names, or passes on yours: {PATTERNS_VAR}= kubectl aeron ... ends name matching, and a context it cannot read stays safe."
            ));
        }
        if let Some((source, pattern)) = &self.matched {
            parts.push(format!(
                "On because the {source} matched '{pattern}'. Override: restart with {PATTERNS_VAR}= (with kubectl: {PATTERNS_VAR}= kubectl aeron ...)."
            ));
        }
        if let Some(name) = self.unreadable {
            parts.push(format!(
                "{name} is not valid UTF-8, so this machine cannot be told from production: set it to plain text (empty switches name matching off)."
            ));
        }
        if self.env {
            parts.push(format!(
                "{SAFE_VAR} is set in the environment: remove it there. kubectl aeron sets it when a production pattern matches or the context cannot be read ({PATTERNS_VAR}= kubectl aeron ... ends the first; the second needs a readable context), and the DaemonSet's env may set it too."
            ));
        }
        if self.flag {
            parts.push("--safe was given: restart without it.".to_owned());
        }
        parts.join(" ")
    }

    /// The error for `what` when it is off.
    #[must_use]
    pub fn refusal(&self, what: &str) -> String {
        format!("safe mode is on: {what} is off. {}", self.why())
    }
}

#[cfg(test)]
mod tests {
    use super::{NODE_VAR, PATTERNS_VAR, PROD_VAR, SAFE_VAR, Safe, detect};
    use std::ffi::OsString;

    fn on(flag: bool, env: &[(&str, &str)], host: &str) -> Option<Safe> {
        detect(
            flag,
            |name| {
                env.iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| OsString::from(v))
            },
            host,
        )
    }

    fn mark(env: &[(&str, &str)], host: &str) -> Option<String> {
        on(false, env, host).map(|s| s.mark())
    }

    #[test]
    fn only_unset_empty_and_zero_leave_it_off() {
        assert_eq!(mark(&[], "box-1"), None);
        for off in ["", "0"] {
            assert_eq!(mark(&[(SAFE_VAR, off)], "box-1"), None, "{off:?}");
        }
        for value in ["1", "00", "false", "no", " "] {
            let got = mark(&[(SAFE_VAR, value)], "box-1");
            assert_eq!(got.as_deref(), Some("[SAFE]"), "{value:?}");
        }
        assert_eq!(
            on(true, &[(SAFE_VAR, "0")], "box-1")
                .map(|s| s.mark())
                .as_deref(),
            Some("[SAFE]")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_value_that_is_not_text_is_on() {
        use std::os::unix::ffi::OsStringExt;
        let got = detect(
            false,
            |name| (name == SAFE_VAR).then(|| OsString::from_vec(vec![0xff])),
            "box-1",
        );
        assert!(got.is_some());
    }

    /// Patterns (or a node name) that cannot be read are no reason to turn
    /// the check off: safe mode stays on, says why, and counts as production.
    #[cfg(unix)]
    #[test]
    fn patterns_and_names_that_are_not_text_fail_closed() {
        use std::os::unix::ffi::OsStringExt;
        for var in [PATTERNS_VAR, NODE_VAR] {
            let bad = OsString::from_vec(vec![b'p', 0xff, b'r']);
            let safe = detect(false, |name| (name == var).then(|| bad.clone()), "box-1")
                .unwrap_or_default();
            assert!(
                safe.why().contains("not valid UTF-8"),
                "{var}: {}",
                safe.why()
            );
            assert!(safe.why().contains(var), "{var}: {}", safe.why());
            assert!(safe.production().is_some(), "{var}: {}", safe.mark());
        }
    }

    #[test]
    fn a_production_name_turns_it_on() {
        assert_eq!(
            mark(&[], "eu-PROD-7").as_deref(),
            Some("[PROD SAFE: host name matched 'prod']")
        );
        assert_eq!(
            mark(&[("NODE_NAME", "node-prod-3")], "pod-abc").as_deref(),
            Some("[PROD SAFE: NODE_NAME matched 'prod']")
        );
        let live = [(PATTERNS_VAR, "uat, Live ,")];
        assert_eq!(
            mark(&live, "ny-live-1").as_deref(),
            Some("[PROD SAFE: host name matched 'live']")
        );
        assert_eq!(mark(&live, "eu-prod-7"), None);
        assert_eq!(mark(&[(PATTERNS_VAR, "")], "eu-prod-7"), None);
        // Forcing it does not need a pattern, and a match still shows.
        let forced = [(PATTERNS_VAR, ""), (SAFE_VAR, "1")];
        assert_eq!(mark(&forced, "eu-prod-7").as_deref(), Some("[SAFE]"));
        assert_eq!(
            mark(&[(SAFE_VAR, "1")], "eu-prod-7").as_deref(),
            Some("[PROD SAFE: host name matched 'prod']")
        );
    }

    #[test]
    fn the_production_variable_marks_it_whatever_the_patterns_say() {
        for value in ["context eu-1", "0"] {
            let env = [(PROD_VAR, value), (PATTERNS_VAR, ""), (SAFE_VAR, "0")];
            assert_eq!(
                mark(&env, "box-1"),
                Some(format!("[PROD SAFE: {value}]")),
                "{value:?}"
            );
        }
        assert_eq!(mark(&[(PROD_VAR, "")], "box-1"), None);
        // Nothing in it reaches a terminal as a control sequence, and a long
        // one does not push the other marks off the line.
        let hostile = format!("a\u{1b}[2J{}", "x".repeat(200));
        let got = mark(&[(PROD_VAR, &hostile)], "box-1").unwrap_or_default();
        assert!(!got.contains('\u{1b}') && got.len() < 80, "{got:?}");
    }

    #[test]
    fn it_says_why_and_how_to_turn_it_off() {
        let why =
            |env: &[(&str, &str)], host| on(false, env, host).map(|s| s.why()).unwrap_or_default();
        let name = why(&[], "eu-prod-7");
        assert!(name.contains("host name matched 'prod'"), "{name}");
        assert!(
            name.contains("restart with ERGO_AERON_PROD_PATTERNS="),
            "{name}"
        );
        assert!(
            name.contains("ERGO_AERON_PROD_PATTERNS= kubectl aeron"),
            "{name}"
        );
        let env = why(&[(SAFE_VAR, "1")], "box-1");
        assert!(
            env.contains("ERGO_AERON_SAFE is set in the environment"),
            "{env}"
        );
        assert!(env.contains("remove it there"), "{env}");
        assert!(env.contains("kubectl aeron"), "{env}");
        // The other reason kubectl aeron has to set it, and what ends it.
        assert!(env.contains("the context cannot be read"), "{env}");
        assert!(env.contains("a readable context"), "{env}");
        let marked = why(&[(PROD_VAR, "context eu-1")], "box-1");
        assert!(marked.contains("ERGO_AERON_PROD is set"), "{marked}");
        assert!(marked.contains("unset it"), "{marked}");
        // kubectl aeron sets it from the names it judged, and says so.
        assert!(
            marked.contains("kubectl aeron sets it from the context, API server and node names"),
            "{marked}"
        );
        assert!(
            marked.contains("ERGO_AERON_PROD_PATTERNS= kubectl aeron"),
            "{marked}"
        );
        assert!(marked.contains("stays safe"), "{marked}");
        let flag = on(true, &[], "box-1").map(|s| s.why()).unwrap_or_default();
        assert!(flag.contains("--safe"), "{flag}");
    }
}
