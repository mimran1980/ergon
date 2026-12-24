//! Colour and icons: the role and icon mapping, the tier precedence (flag,
//! then env, then detection) on injected environments, `--color`, the
//! command line's plain output staying byte-identical, and its coloured
//! output when forced. No test reads the real font list.

#![cfg(feature = "cli")]

mod common;

use std::cell::Cell;
use std::collections::HashMap;

use clap::Parser;
use common::{TestResult, healthy, three_streams};
use ergo_aeron_tools::cli::{Args, run_with};
use ergo_aeron_tools::style::{
    ColorWhen, Icon, IconChoice, IconSet, Look, Role, RowLook, cache_line, cached, cell_role,
    choose_icons, color_enabled, dir_has_nerd_font, health_text, names_nerd_font, render_table,
    row_look, utf8_locale,
};
use ergo_aeron_tools::{Snapshot, Source, Tab, health, table};
use ratatui::text::Span;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    let map: HashMap<&str, &str> = pairs.iter().copied().collect();
    move |k: &str| map.get(k).map(|v| (*v).to_owned())
}

fn escapes(text: &str) -> bool {
    text.contains('\u{1b}')
}

/// `text` with every ANSI colour run removed.
fn strip(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for n in chars.by_ref() {
                if n == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn each_role_is_one_of_the_sixteen_base_colours_or_a_modifier() {
    let sgr: Vec<_> = Role::ALL.iter().map(|r| (*r, r.sgr())).collect();
    assert_eq!(
        sgr,
        vec![
            (Role::Plain, ""),
            (Role::Ok, "32"),
            (Role::Warn, "33"),
            (Role::Error, "31"),
            (Role::Id, "36"),
            (Role::Dim, "2"),
            (Role::Header, "1"),
            (Role::Selected, "7"),
        ]
    );
}

#[test]
fn the_dim_role_is_the_dim_modifier_and_carries_no_colour() {
    // The command line: SGR 2 (faint), and no colour of its own.
    assert_eq!(Role::Dim.sgr(), "2");
    // The terminal UI: the same modifier, and the default foreground.
    #[cfg(feature = "tui")]
    {
        use ratatui::style::Modifier;
        let style = Role::Dim.tui();
        assert!(style.fg.is_none(), "no foreground colour");
        assert!(style.add_modifier.contains(Modifier::DIM), "dimmed");
    }
}

#[test]
fn paint_wraps_text_only_when_colour_is_on_and_there_is_something_to_colour() {
    let on = Look {
        color: true,
        icons: None,
    };
    assert_eq!(on.paint(Role::Error, "dead"), "\u{1b}[31mdead\u{1b}[0m");
    assert_eq!(on.paint(Role::Plain, "x"), "x");
    assert_eq!(on.paint(Role::Ok, ""), "");
    assert_eq!(Look::plain().paint(Role::Error, "dead"), "dead");
}

#[test]
fn every_icon_of_a_tier_has_the_same_display_width() {
    for set in IconSet::ALL {
        for icon in Icon::ALL {
            let glyph = set.glyph(icon);
            assert!(!glyph.is_empty(), "{set:?} {icon:?}");
            let cell = set.cell(icon);
            // ratatui measures with unicode-width, as it lays the screen out.
            assert_eq!(
                Span::raw(cell.clone()).width(),
                set.width(),
                "{set:?} {icon:?} {cell:?}"
            );
            if set != IconSet::Ascii {
                assert_eq!(Span::raw(glyph).width(), set.width(), "{set:?} {icon:?}");
            }
        }
    }
}

#[test]
fn the_ascii_tier_is_ascii_and_each_tier_tells_its_icons_apart() {
    for icon in Icon::ALL {
        assert!(IconSet::Ascii.glyph(icon).is_ascii(), "{icon:?}");
    }
    for set in IconSet::ALL {
        let mut glyphs: Vec<_> = Icon::ALL.iter().map(|i| set.glyph(*i)).collect();
        glyphs.sort_unstable();
        glyphs.dedup();
        assert_eq!(glyphs.len(), Icon::ALL.len(), "{set:?}");
    }
    assert_eq!(IconSet::Ascii.glyph(Icon::Ok), "OK");
    assert_eq!(IconSet::Ascii.glyph(Icon::Warning), "WARN");
    assert_eq!(IconSet::Ascii.glyph(Icon::Error), "ERR");
}

#[test]
fn the_flag_beats_the_env_which_beats_detection() {
    let utf8 = [("LANG", "en_US.UTF-8"), ("TERM", "xterm-256color")];
    let with_env = [
        ("ERGO_AERON_ICONS", "emoji"),
        ("LANG", "en_US.UTF-8"),
        ("TERM_PROGRAM", "iTerm.app"),
    ];
    // Flag over env.
    assert_eq!(
        choose_icons(IconChoice::Ascii, &env(&with_env), || true),
        IconSet::Ascii
    );
    // Env over detection (which would say Nerd).
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&with_env), || true),
        IconSet::Emoji
    );
    // Neither: detection.
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&utf8), || true),
        IconSet::Nerd
    );
    // An env value that is not a tier, or says auto, is ignored.
    for bad in ["bogus", "auto", ""] {
        let pairs = [("ERGO_AERON_ICONS", bad), ("LANG", "en_US.UTF-8")];
        assert_eq!(
            choose_icons(IconChoice::Auto, &env(&pairs), || false),
            IconSet::Unicode,
            "{bad:?}"
        );
    }
    // The env is read case-insensitively.
    let pairs = [("ERGO_AERON_ICONS", "NERD")];
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&pairs), || false),
        IconSet::Nerd
    );
}

#[test]
fn detection_needs_utf8_and_a_real_terminal_for_anything_above_ascii() {
    for pairs in [
        vec![("LANG", "C")],
        vec![("LANG", "POSIX")],
        vec![],
        vec![("LC_ALL", "C"), ("LANG", "en_US.UTF-8")],
        vec![("LANG", "en_US.UTF-8"), ("TERM", "dumb")],
    ] {
        assert_eq!(
            choose_icons(
                IconChoice::Auto,
                &env(&[pairs.as_slice(), &[("NERD_FONT", "1")]].concat()),
                || true
            ),
            IconSet::Ascii,
            "{pairs:?}"
        );
    }
    assert!(utf8_locale(&env(&[("LC_ALL", "de_DE.utf8")])));
    assert!(utf8_locale(&env(&[("LC_CTYPE", "C.UTF-8")])));
    assert!(!utf8_locale(&env(&[("LC_ALL", "C"), ("LANG", "C.UTF-8")])));
}

#[test]
fn nerd_needs_an_installed_font_or_the_env_and_is_probed_only_when_asked() {
    let utf8 = [("LANG", "en_US.UTF-8")];
    let asked = Cell::new(0);
    let probe = |found: bool| {
        asked.set(asked.get() + 1);
        found
    };
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&utf8), || probe(true)),
        IconSet::Nerd
    );
    assert_eq!(asked.get(), 1);
    // NERD_FONT=1 says yes without the probe; NERD_FONT=0 does not.
    let forced = [("LANG", "en_US.UTF-8"), ("NERD_FONT", "1")];
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&forced), || probe(false)),
        IconSet::Nerd
    );
    let no = [("LANG", "en_US.UTF-8"), ("NERD_FONT", "0")];
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&no), || probe(false)),
        IconSet::Unicode
    );
    // A flag, an env tier and a non-UTF-8 locale never start the probe.
    let before = asked.get();
    assert_eq!(
        choose_icons(IconChoice::Emoji, &env(&utf8), || probe(true)),
        IconSet::Emoji
    );
    assert_eq!(
        choose_icons(
            IconChoice::Auto,
            &env(&[("ERGO_AERON_ICONS", "ascii")]),
            || { probe(true) }
        ),
        IconSet::Ascii
    );
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&[("LANG", "C")]), || probe(true)),
        IconSet::Ascii
    );
    assert_eq!(asked.get(), before, "none of the three asked");
    assert_eq!(before, 2, "only the first and the NERD_FONT=0 cases asked");
}

#[test]
fn emoji_only_on_a_terminal_known_to_draw_it() {
    for program in [
        "iTerm.app",
        "Apple_Terminal",
        "WezTerm",
        "vscode",
        "ghostty",
        "kitty",
    ] {
        let pairs = [("LANG", "en_US.UTF-8"), ("TERM_PROGRAM", program)];
        assert_eq!(
            choose_icons(IconChoice::Auto, &env(&pairs), || false),
            IconSet::Emoji,
            "{program}"
        );
    }
    let kitty = [("LANG", "en_US.UTF-8"), ("TERM", "xterm-kitty")];
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&kitty), || false),
        IconSet::Emoji
    );
    let other = [("LANG", "en_US.UTF-8"), ("TERM_PROGRAM", "xterm")];
    assert_eq!(
        choose_icons(IconChoice::Auto, &env(&other), || false),
        IconSet::Unicode
    );
}

#[test]
fn colour_follows_the_flag_then_no_color_then_clicolor_force_then_the_terminal() {
    let none = env(&[]);
    assert!(color_enabled(ColorWhen::Auto, true, &none));
    assert!(!color_enabled(ColorWhen::Auto, false, &none));
    assert!(color_enabled(ColorWhen::Always, false, &none));
    assert!(!color_enabled(ColorWhen::Never, true, &none));
    // NO_COLOR, any non-empty value, turns Auto off; empty does not.
    for v in ["1", "0", "false", "x"] {
        assert!(
            !color_enabled(ColorWhen::Auto, true, &env(&[("NO_COLOR", v)])),
            "{v}"
        );
    }
    assert!(color_enabled(
        ColorWhen::Auto,
        true,
        &env(&[("NO_COLOR", "")])
    ));
    // CLICOLOR_FORCE colours a pipe; 0 and empty do not.
    assert!(color_enabled(
        ColorWhen::Auto,
        false,
        &env(&[("CLICOLOR_FORCE", "1")])
    ));
    assert!(!color_enabled(
        ColorWhen::Auto,
        false,
        &env(&[("CLICOLOR_FORCE", "0")])
    ));
    assert!(!color_enabled(
        ColorWhen::Auto,
        false,
        &env(&[("CLICOLOR_FORCE", "")])
    ));
    // NO_COLOR wins over CLICOLOR_FORCE; the flag wins over both.
    let both = env(&[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")]);
    assert!(!color_enabled(ColorWhen::Auto, true, &both));
    assert!(color_enabled(ColorWhen::Always, true, &both));
    assert!(!color_enabled(
        ColorWhen::Auto,
        true,
        &env(&[("TERM", "dumb")])
    ));
    assert!(!color_enabled(
        ColorWhen::Auto,
        true,
        &env(&[("CLICOLOR", "0")])
    ));
}

#[test]
fn nerd_font_names_are_recognised_in_listings_and_file_names() {
    for yes in [
        "/usr/share/fonts/JetBrainsMonoNerdFont-Regular.ttf: JetBrainsMono Nerd Font:style=Regular",
        "FiraCodeNFM-Regular.ttf: FiraCode NFM,FiraCode NFM Reg",
        "Hack NFP:style=Bold",
        "SomeNerdFontMono.otf",
    ] {
        assert!(names_nerd_font(yes), "{yes}");
    }
    for no in [
        "DejaVu Sans:style=Book",
        "Menlo.ttc",
        "NFMA Display",
        "Inconsolata:style=Regular",
    ] {
        assert!(!names_nerd_font(no), "{no}");
    }
}

#[test]
fn the_probe_answer_is_cached_for_24_hours() {
    let t = 1_800_000_000;
    assert_eq!(cached(&cache_line(t, true), t), Some(true));
    assert_eq!(cached(&cache_line(t, false), t + 86_399), Some(false));
    assert_eq!(cached(&cache_line(t, true), t + 86_400), None, "a day old");
    assert_eq!(cached(&cache_line(t, true), t - 1), None, "from the future");
    for junk in ["", "x", "1 2", "abc 1", "1800000000 yes"] {
        assert_eq!(cached(junk, t), None, "{junk:?}");
    }
}

#[test]
fn a_font_directory_is_read_one_level_deep_and_no_further() -> TestResult {
    let root = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("fonts-{}", std::process::id()));
    let (plain, one, two) = (root.join("plain"), root.join("one"), root.join("two"));
    std::fs::create_dir_all(&plain)?;
    std::fs::write(plain.join("Menlo.ttc"), b"")?;
    std::fs::create_dir_all(one.join("family"))?;
    std::fs::write(one.join("family").join("HackNerdFont-Regular.ttf"), b"")?;
    std::fs::create_dir_all(two.join("a").join("b"))?;
    std::fs::write(
        two.join("a").join("b").join("HackNerdFont-Regular.ttf"),
        b"",
    )?;
    assert!(!dir_has_nerd_font(&plain));
    assert!(dir_has_nerd_font(&one), "one level down");
    assert!(!dir_has_nerd_font(&two), "two levels down is not read");
    assert!(!dir_has_nerd_font(&root.join("missing")));
    Ok(())
}

fn streams_snapshot() -> Snapshot {
    three_streams()
}

fn print(args: &[&str], snapshot: Snapshot) -> Result<String, Box<dyn std::error::Error>> {
    let args = Args::try_parse_from(args)?;
    let command = args.command.as_ref().ok_or("no command")?;
    let mut out = Vec::new();
    let status = run_with(&args, command, &mut out, true, move || Ok(snapshot.clone()))?;
    assert_eq!(status, 0);
    Ok(String::from_utf8(out)?)
}

#[test]
fn a_stream_is_healthy_lagging_or_dead_by_its_cells() {
    let s = streams_snapshot();
    let t = table(
        Tab::Streams,
        Source {
            now: &s,
            previous: None,
            mark: None,
        },
    );
    let look = |stream: &str| -> Option<RowLook> {
        let row = t.rows.iter().find(|r| r[0] == stream)?;
        row_look(Tab::Streams, &t.columns, row)
    };
    let want = |icon, role, whole_row| {
        Some(RowLook {
            icon,
            role,
            whole_row,
        })
    };
    assert_eq!(look("1"), want(Icon::Publication, Role::Ok, false));
    assert_eq!(look("2"), want(Icon::Lag, Role::Warn, true));
    assert_eq!(look("3"), want(Icon::Stopped, Role::Error, true));
    // A whole-row role colours every cell; a healthy row, only ids and dim text.
    assert_eq!(cell_role("pub pos", look("3")), Role::Error);
    assert_eq!(cell_role("stream", look("1")), Role::Id);
    assert_eq!(cell_role("channel", look("1")), Role::Dim);
    assert_eq!(cell_role("pub pos", look("1")), Role::Plain);
}

#[test]
fn other_tabs_say_what_a_row_means() {
    let look = |tab, pairs: &[(&str, &str)]| {
        let names: Vec<&str> = pairs.iter().map(|p| p.0).collect();
        let row: Vec<String> = pairs.iter().map(|p| p.1.to_owned()).collect();
        row_look(tab, &names, &row).map(|l| (l.icon, l.role))
    };
    // Counter 18 (flow-control limits) is watched.
    let flat = [("id", "18"), ("type", "0"), ("value", "0"), ("per s", "0")];
    let seen = [("id", "18"), ("type", "0"), ("value", "4"), ("per s", "0")];
    let rising = [("id", "18"), ("type", "0"), ("value", "9"), ("per s", "3")];
    let other = [("id", "40"), ("type", "0"), ("value", "9"), ("per s", "3")];
    assert_eq!(look(Tab::Counters, &flat), Some((Icon::Counter, Role::Dim)));
    assert_eq!(
        look(Tab::Counters, &seen),
        Some((Icon::Warning, Role::Warn))
    );
    assert_eq!(
        look(Tab::Counters, &rising),
        Some((Icon::Error, Role::Error))
    );
    assert_eq!(
        look(Tab::Counters, &other),
        Some((Icon::Counter, Role::Dim))
    );
    assert_eq!(look(Tab::Errors, &[]), Some((Icon::Error, Role::Error)));
    assert_eq!(look(Tab::Loss, &[]), Some((Icon::Warning, Role::Warn)));
    assert_eq!(look(Tab::Driver, &[]), Some((Icon::Driver, Role::Dim)));
    assert_eq!(look(Tab::Messages, &[]), None);
    let live = [("state", "VALID"), ("stop pos", "-"), ("lag", "0")];
    let behind = [("state", "VALID"), ("stop pos", "-"), ("lag", "9999999")];
    let done = [("state", "VALID"), ("stop pos", "4096")];
    let bad = [("state", "INVALID"), ("stop pos", "-")];
    let gone = [("state", "DELETED"), ("stop pos", "1")];
    let odd = [("state", "UNKNOWN(7)"), ("stop pos", "1")];
    assert_eq!(look(Tab::Recordings, &live), Some((Icon::Live, Role::Ok)));
    assert_eq!(
        look(Tab::Recordings, &behind),
        Some((Icon::Lag, Role::Warn))
    );
    assert_eq!(
        look(Tab::Recordings, &done),
        Some((Icon::Recording, Role::Ok))
    );
    assert_eq!(
        look(Tab::ArchiveDir, &done),
        Some((Icon::Archive, Role::Ok))
    );
    assert_eq!(
        look(Tab::Recordings, &bad),
        Some((Icon::Error, Role::Error))
    );
    assert_eq!(
        look(Tab::Recordings, &gone),
        Some((Icon::Stopped, Role::Dim))
    );
    assert_eq!(
        look(Tab::ArchiveDir, &odd),
        Some((Icon::Warning, Role::Warn))
    );
}

#[test]
fn a_plain_look_prints_exactly_the_tables_text() {
    let s = streams_snapshot();
    for tab in [
        Tab::Counters,
        Tab::Streams,
        Tab::Errors,
        Tab::Loss,
        Tab::Driver,
    ] {
        let t = table(
            tab,
            Source {
                now: &s,
                previous: None,
                mark: None,
            },
        );
        assert_eq!(render_table(&t, Some(tab), &Look::plain()), t.render());
        // Colour without icons on a tab with status still aligns the same.
        let colour = Look {
            color: true,
            icons: None,
        };
        assert_eq!(strip(&render_table(&t, Some(tab), &colour)), t.render());
    }
}

#[test]
fn an_icon_column_is_added_and_the_rest_stays_aligned() {
    let s = streams_snapshot();
    let t = table(
        Tab::Streams,
        Source {
            now: &s,
            previous: None,
            mark: None,
        },
    );
    for set in IconSet::ALL {
        let look = Look {
            color: false,
            icons: Some(set),
        };
        let text = render_table(&t, Some(Tab::Streams), &look);
        let plain = t.render();
        let gutter = set.width() + 2;
        for (dressed, bare) in text.lines().zip(plain.lines()) {
            assert_eq!(
                Span::raw(dressed).width(),
                Span::raw(bare).width() + gutter,
                "{set:?} {dressed:?}"
            );
            assert!(dressed.ends_with(bare), "{set:?} {dressed:?}");
        }
        assert!(
            text.lines()
                .nth(1)
                .is_some_and(|l| l.starts_with(&set.cell(Icon::Publication)))
        );
    }
}

#[test]
fn coloured_streams_use_one_colour_per_meaning() -> TestResult {
    let s = streams_snapshot();
    let t = table(
        Tab::Streams,
        Source {
            now: &s,
            previous: None,
            mark: None,
        },
    );
    let look = Look {
        color: true,
        icons: Some(IconSet::Ascii),
    };
    let text = render_table(&t, Some(Tab::Streams), &look);
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].contains("\u{1b}[1mstream"),
        "bold header: {}",
        lines[0]
    );
    let by = |stream: &str| {
        lines
            .iter()
            .skip(1)
            .find(|l| strip(l).split_whitespace().nth(1) == Some(stream))
    };
    let healthy_row = by("1").ok_or("healthy row")?;
    assert!(
        healthy_row.starts_with("\u{1b}[32mPUB\u{1b}[0m "),
        "{healthy_row}"
    );
    assert!(
        healthy_row.contains("\u{1b}[36m1\u{1b}[0m"),
        "cyan id: {healthy_row}"
    );
    // The channel is secondary text: dimmed (SGR 2), with no colour of its own.
    assert!(
        healthy_row.contains("\u{1b}[2maeron:ipc\u{1b}[0m"),
        "dim channel: {healthy_row}"
    );
    assert!(!healthy_row.contains("\u{1b}[90m"), "{healthy_row}");
    let lagging = by("2").ok_or("lagging row")?;
    assert!(lagging.starts_with("\u{1b}[33mLAG\u{1b}[0m "), "{lagging}");
    let dead = by("3").ok_or("dead row")?;
    assert!(dead.starts_with("\u{1b}[31mSTOP\u{1b}[0m"), "{dead}");
    assert!(dead.contains("\u{1b}[31m"), "{dead}");
    Ok(())
}

#[test]
fn health_text_dresses_the_verdict_and_keeps_the_plain_form() {
    let h = health::Health {
        verdict: health::Verdict::Alarm,
        reasons: vec!["driver gone".into()],
    };
    assert_eq!(health_text(&h, &Look::plain()), h.to_string());
    let look = Look {
        color: true,
        icons: Some(IconSet::Ascii),
    };
    let text = health_text(&h, &look);
    assert_eq!(
        text,
        "\u{1b}[31mERR\u{1b}[0m  \u{1b}[31mALARM\u{1b}[0m\n  driver gone"
    );
    let ok = health::Health::default();
    assert_eq!(
        health_text(&ok, &look),
        "\u{1b}[32mOK\u{1b}[0m   \u{1b}[32mOK\u{1b}[0m"
    );
}

#[test]
fn the_command_line_is_plain_unless_colour_is_forced() -> TestResult {
    let plain = print(&["ergo-aeron-tools", "streams"], streams_snapshot())?;
    assert!(!escapes(&plain));
    for flags in [
        vec!["ergo-aeron-tools", "--color", "never", "streams"],
        vec!["ergo-aeron-tools", "--color", "auto", "streams"],
        vec![
            "ergo-aeron-tools",
            "--color",
            "never",
            "--icons",
            "emoji",
            "streams",
        ],
    ] {
        assert_eq!(print(&flags, streams_snapshot())?, plain, "{flags:?}");
    }
    let s = streams_snapshot();
    let t = table(
        Tab::Streams,
        Source {
            now: &s,
            previous: None,
            mark: None,
        },
    );
    assert_eq!(plain, t.render());
    Ok(())
}

#[test]
fn forced_colour_prints_the_escapes_and_the_icon_tier_asked_for() -> TestResult {
    let coloured = print(
        &[
            "ergo-aeron-tools",
            "--color",
            "always",
            "--icons",
            "unicode",
            "streams",
        ],
        streams_snapshot(),
    )?;
    assert!(escapes(&coloured));
    assert!(
        coloured.contains("\u{1b}[32m\u{25b8}\u{1b}[0m"),
        "{coloured}"
    );
    assert!(
        coloured.contains("\u{1b}[33m\u{2193}\u{1b}[0m"),
        "{coloured}"
    );
    assert!(
        coloured.contains("\u{1b}[31m\u{25a0}\u{1b}[0m"),
        "{coloured}"
    );
    // Without --icons the library falls back to ASCII tags.
    let ascii = print(
        &["ergo-aeron-tools", "--color", "always", "streams"],
        streams_snapshot(),
    )?;
    assert!(
        ascii.contains("PUB") && ascii.contains("LAG") && ascii.contains("STOP"),
        "{ascii}"
    );
    // The same text without the escapes and the icon column is the plain table.
    let bare = print(&["ergo-aeron-tools", "streams"], streams_snapshot())?;
    let stripped: Vec<String> = strip(&ascii).lines().map(str::to_owned).collect();
    for (dressed, plain) in stripped.iter().zip(bare.lines()) {
        assert!(dressed.ends_with(plain), "{dressed:?} vs {plain:?}");
    }
    Ok(())
}

#[test]
fn json_is_never_dressed() -> TestResult {
    let json = print(
        &[
            "ergo-aeron-tools",
            "--color",
            "always",
            "--format",
            "json",
            "streams",
        ],
        streams_snapshot(),
    )?;
    assert!(!escapes(&json));
    assert_eq!(
        json,
        print(
            &["ergo-aeron-tools", "--format", "json", "streams"],
            streams_snapshot()
        )?
    );
    Ok(())
}

#[test]
fn the_health_command_is_dressed_when_forced() -> TestResult {
    let plain = print(&["ergo-aeron-tools", "health"], healthy(10_000))?;
    assert!(
        plain.starts_with("OK\n") || plain.trim() == "OK",
        "{plain:?}"
    );
    let coloured = print(
        &["ergo-aeron-tools", "--color", "always", "health"],
        healthy(10_000),
    )?;
    assert!(coloured.contains("\u{1b}[32mOK\u{1b}[0m"), "{coloured:?}");
    Ok(())
}

#[test]
fn the_help_documents_both_flags() {
    use clap::CommandFactory;
    let help = Args::command().render_help().to_string();
    assert!(help.contains("--color <COLOR>"), "{help}");
    assert!(help.contains("--icons <ICONS>"), "{help}");
    assert!(
        help.contains("NO_COLOR") && help.contains("ERGO_AERON_ICONS"),
        "{help}"
    );
}

#[test]
fn the_binary_honours_the_flag_no_color_and_clicolor_force() -> TestResult {
    let run =
        |args: &[&str], envs: &[(&str, &str)]| -> Result<String, Box<dyn std::error::Error>> {
            let mut cmd = common::ergo_aeron_tools();
            // The ASCII set from the environment: no run scans the fonts.
            cmd.env("ERGO_AERON_ICONS", "ascii");
            for (k, v) in envs {
                cmd.env(k, v);
            }
            let out = cmd.args(args).output()?;
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            Ok(String::from_utf8(out.stdout)?)
        };
    // The archive directory fixture is read as files: no driver is needed.
    let fixture = format!("{ROOT}/tests/archive/fixture");
    let with = |extra: &[&'static str]| -> Vec<String> {
        let mut a = vec!["--archive-dir".to_owned(), fixture.clone()];
        a.extend(extra.iter().map(|s| (*s).to_owned()));
        // A pipe prints JSON unless the table is asked for.
        a.extend(["--format", "table", "archive-dir", "describe-all"].map(str::to_owned));
        a
    };
    let go = |extra: &[&'static str], envs: &[(&str, &str)]| {
        let args = with(extra);
        run(&args.iter().map(String::as_str).collect::<Vec<_>>(), envs)
    };
    let plain = go(&[], &[])?;
    assert!(!escapes(&plain), "a pipe is plain");
    assert_ne!(plain, "");
    let forced = go(&["--color", "always", "--icons", "ascii"], &[])?;
    assert!(escapes(&forced));
    let header = forced.lines().next().ok_or("header")?;
    assert!(
        header.starts_with("    ") && header.contains("\u{1b}[1m"),
        "bold header: {header}"
    );
    assert!(
        forced.contains("\u{1b}[32m"),
        "a valid entry is green: {forced}"
    );
    assert_eq!(strip(&forced).lines().count(), plain.lines().count());
    assert!(escapes(&go(&[], &[("CLICOLOR_FORCE", "1")])?));
    // NO_COLOR beats CLICOLOR_FORCE, and a pipe then gets no icon column either.
    assert_eq!(
        go(&[], &[("CLICOLOR_FORCE", "1"), ("NO_COLOR", "1")])?,
        plain
    );
    assert_eq!(
        go(&["--color", "never"], &[("CLICOLOR_FORCE", "1")])?,
        plain
    );
    assert!(escapes(&go(&["--color", "always"], &[("NO_COLOR", "1")])?));
    Ok(())
}
