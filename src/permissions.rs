//! The permission rule: a new build goes in by itself only when the permission parts of its
//! metadata are the same text as the installed build's. Any difference holds the program.

use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The longest piece of metadata a line for the owner shows whole.
const SHOWN_CHARS: usize = 120;
/// Of two values that differ, the characters shown before and after the first difference.
const SHOWN_BEFORE: usize = 50;
const SHOWN_AFTER: usize = 70;
/// The most differing sections a line for the owner names.
const SHOWN_PIECES: usize = 3;
/// A longer metadata text is not compared: real ones are a few kB.
const TEXT_LIMIT: usize = 1024 * 1024;

/// Section name -> its lines, without empty and `#` lines, leading spaces and tabs trimmed.
type Sections = BTreeMap<String, Vec<String>>;

/// Ok when the new build's permission parts are the same text as the installed build's;
/// otherwise why the program is held, in words for the owner.
pub fn compare(id: &str, installed: &str, new: &str) -> Result<(), String> {
    let read = |text: &str, which: &str| {
        sections(text, id)
            .map(|mut all| {
                all.retain(|name, _| compared(name));
                all
            })
            .map_err(|why| {
                format!("sysup cannot compare the permissions: the {which} build's metadata {why}")
            })
    };
    let (old, new) = (read(installed, "installed")?, read(new, "new")?);
    let pieces = differences(&old, &new);
    if pieces.is_empty() {
        return Ok(());
    }
    let more = pieces.len().saturating_sub(SHOWN_PIECES);
    let mut words = pieces
        .into_iter()
        .take(SHOWN_PIECES)
        .collect::<Vec<_>>()
        .join(", ");
    if more > 0 {
        words.push_str(&format!(" and {more} more"));
    }
    Err(format!("the new build's permissions differ: {words}"))
}

/// These sections grant nothing outside the sandbox and change with ordinary releases.
fn compared(section: &str) -> bool {
    !matches!(
        section,
        "Application" | "Runtime" | "Environment" | "Extra Data" | "Build"
    ) && !section.starts_with("Extension ")
}

/// Splits metadata into its sections; an error names what makes the text unsafe to compare.
fn sections(text: &str, id: &str) -> Result<Sections, String> {
    if text.len() > TEXT_LIMIT {
        return Err(format!("is larger than 1 MiB ({} bytes)", text.len()));
    }
    if text.trim_matches([' ', '\t', '\n']).is_empty() {
        return Err("is empty".to_string());
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let control = |c: char| (c < ' ' && c != '\t') || c == '\u{7f}';
    if let Some(n) = lines.iter().position(|line| line.contains(control)) {
        return Err(format!("holds a control character on line {}", n + 1));
    }
    let mut all = Sections::new();
    let mut current: Option<String> = None;
    for (n, raw) in lines.iter().enumerate() {
        let line = raw.trim_start_matches([' ', '\t']);
        if line.trim_end_matches([' ', '\t']).is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            let name = section_name(line).ok_or_else(|| {
                format!(
                    "has a section line sysup cannot read on line {}: {}",
                    n + 1,
                    shown(line)
                )
            })?;
            if all.insert(name.to_string(), Vec::new()).is_some() {
                return Err(format!("names the section [{}] twice", shown(name)));
            }
            current = Some(name.to_string());
            continue;
        }
        let body = current
            .as_ref()
            .and_then(|name| all.get_mut(name))
            .ok_or_else(|| format!("has a line before its first section: {}", shown(line)))?;
        body.push(line.to_string());
    }
    let named = ["Application", "Runtime"]
        .into_iter()
        .filter_map(|section| all.get(section))
        .any(|body| names_once(body, id));
    if !named {
        return Err(format!(
            "has no [Application] or [Runtime] section with the one line name={}",
            shown(id)
        ));
    }
    Ok(all)
}

/// `[NAME]`, maybe followed by spaces and tabs, with no bracket inside NAME.
fn section_name(line: &str) -> Option<&str> {
    line.trim_end_matches([' ', '\t'])
        .strip_prefix('[')?
        .strip_suffix(']')
        .filter(|name| !name.contains(['[', ']']))
}

/// The section has one `name` key, and it is `name=ID`.
fn names_once(body: &[String], id: &str) -> bool {
    let mut names = body
        .iter()
        .filter(|line| key_value(line).is_some_and(|(key, _)| key == "name"));
    names
        .next()
        .is_some_and(|line| line.strip_prefix("name=") == Some(id))
        && names.next().is_none()
}

/// A line's key and value, as a key file reader splits them at the first `=`.
fn key_value(line: &str) -> Option<(&str, &str)> {
    line.split_once('=').map(|(key, value)| {
        (
            key.trim_end_matches([' ', '\t']),
            value.trim_start_matches([' ', '\t']),
        )
    })
}

/// One piece of words per section that differs, in the order of the section names.
fn differences(old: &Sections, new: &Sections) -> Vec<String> {
    let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    names
        .into_iter()
        .filter_map(|name| match (old.get(name), new.get(name)) {
            (Some(was), Some(now)) if was == now => None,
            (Some(was), Some(now)) => Some(format!("[{}] {}", shown(name), changed(was, now))),
            (None, _) => Some(format!("a new section [{}]", shown(name))),
            (Some(_), None) => Some(format!("the section [{}] is gone", shown(name))),
        })
        .collect()
}

/// The first difference inside one section, in words.
fn changed(was: &[String], now: &[String]) -> String {
    let (gone, added) = unmatched(was, now);
    if let Some(line) = added.first() {
        let pair = key_value(line).and_then(|(key, value)| {
            gone.iter()
                .filter_map(|old| key_value(old))
                .find(|(old_key, _)| *old_key == key)
                .map(|(_, old_value)| (key, old_value, value))
        });
        return match pair {
            Some((key, was, now)) => {
                let at = was
                    .chars()
                    .zip(now.chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                format!(
                    "{}: was \"{}\" now \"{}\"",
                    shown(key),
                    around(was, at),
                    around(now, at)
                )
            }
            None => format!("a new line: {}", shown(line)),
        };
    }
    match gone.first() {
        Some(line) => format!("a line is gone: {}", shown(line)),
        None => "the same lines in another order".to_string(),
    }
}

/// The lines of `was` that `now` lacks and the lines of `now` that `was` lacks, each counted as
/// often as written, in the order written; the work grows with the number of lines.
fn unmatched<'a>(was: &'a [String], now: &'a [String]) -> (Vec<&'a String>, Vec<&'a String>) {
    let mut left: HashMap<&str, usize> = HashMap::new();
    for line in was {
        *left.entry(line.as_str()).or_default() += 1;
    }
    let mut matched: HashMap<&str, usize> = HashMap::new();
    let mut added = Vec::new();
    for line in now {
        match left.get_mut(line.as_str()) {
            Some(n) if *n > 0 => {
                *n -= 1;
                *matched.entry(line.as_str()).or_default() += 1;
            }
            _ => added.push(line),
        }
    }
    // The first copies of a line in `was` are the ones `now` matched.
    let mut gone = Vec::new();
    for line in was {
        match matched.get_mut(line.as_str()) {
            Some(n) if *n > 0 => *n -= 1,
            _ => gone.push(line),
        }
    }
    (gone, added)
}

/// A value as the owner's line shows it: cleaned, and cut around the character at `at` (some 50
/// characters before it, 70 after), with `…` where text was cut.
fn around(value: &str, at: usize) -> String {
    let len = value.chars().count();
    let start = at.saturating_sub(SHOWN_BEFORE);
    let end = len.min(at + SHOWN_AFTER);
    let piece: String = value.chars().skip(start).take(end - start).collect();
    let before = if start > 0 { "…" } else { "" };
    let after = if end < len { "…" } else { "" };
    format!("{before}{}{after}", crate::printable(&piece))
}

/// Metadata text as the owner's line shows it: without control characters, at most 120 characters.
fn shown(text: &str) -> String {
    let clean = crate::printable(text);
    let mut chars = clean.chars();
    let head: String = chars.by_ref().take(SHOWN_CHARS).collect();
    match chars.next() {
        Some(_) => format!("{head}…"),
        None => head,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIREFOX: &str = include_str!("../tests/fixtures/firefox.metadata");
    const FIREFOX_REMOTE: &str = include_str!("../tests/fixtures/firefox.remote.metadata");
    const SLACK: &str = include_str!("../tests/fixtures/slack.metadata");
    const SLACK_REMOTE: &str = include_str!("../tests/fixtures/slack.remote.metadata");
    const TELEGRAM: &str = include_str!("../tests/fixtures/telegram.metadata");
    const TELEGRAM_REMOTE: &str = include_str!("../tests/fixtures/telegram.remote.metadata");
    const LOCAL_BUILD: &str = include_str!("../tests/fixtures/local_build.metadata");

    /// `text` with `from` replaced once; the test fails if `from` is not there.
    fn edit(text: &str, from: &str, to: &str) -> String {
        assert!(text.contains(from), "{from:?} is not in the metadata");
        text.replacen(from, to, 1)
    }

    /// Why the new build of a program with this metadata is held.
    fn held(id: &str, installed: &str, new: &str) -> String {
        match compare(id, installed, new) {
            Ok(()) => panic!("let in: {new:?}"),
            Err(why) => why,
        }
    }

    fn firefox_held(new: &str) -> String {
        held("org.mozilla.firefox", FIREFOX, new)
    }

    /// A made-up program: its `[Application]` section, then `body`.
    fn app(body: &str) -> String {
        format!("[Application]\nname=org.example.App\n\n{body}")
    }

    fn app_held(old: &str, new: &str) -> String {
        held("org.example.App", &app(old), &app(new))
    }

    #[test]
    fn the_workstations_saved_pairs_are_the_same_and_go_in() {
        for (id, installed, remote) in [
            ("org.mozilla.firefox", FIREFOX, FIREFOX_REMOTE),
            ("com.slack.Slack", SLACK, SLACK_REMOTE),
            ("org.telegram.desktop", TELEGRAM, TELEGRAM_REMOTE),
            ("org.example.LocalBuild", LOCAL_BUILD, LOCAL_BUILD),
        ] {
            assert_eq!(compare(id, installed, remote), Ok(()), "{id}");
        }
    }

    #[test]
    fn a_missing_final_newline_changes_nothing() {
        let compared = compare(
            "org.mozilla.firefox",
            FIREFOX,
            FIREFOX.trim_end_matches('\n'),
        );
        assert_eq!(compared, Ok(()));
    }

    #[test]
    fn dropping_fallback_x11_next_to_x11_is_held() {
        // While both are listed, Flatpak gives x11 only in a session without Wayland.
        let new = edit(FIREFOX, "pulseaudio;fallback-x11;pcsc;", "pulseaudio;pcsc;");
        assert_eq!(
            firefox_held(&new),
            "the new build's permissions differ: [Context] sockets: was \"x11;wayland;pulseaudio;fallback-x11;pcsc;cups;\" now \"x11;wayland;pulseaudio;pcsc;cups;\""
        );
    }

    #[test]
    fn dropping_a_hidden_folder_under_home_is_held() {
        // `!~/.ssh` puts an empty folder over ~/.ssh; without it the new build reads the keys.
        assert_eq!(
            app_held(
                "[Context]\nfilesystems=home;!~/.ssh;\n",
                "[Context]\nfilesystems=home;\n"
            ),
            "the new build's permissions differ: [Context] filesystems: was \"home;!~/.ssh;\" now \"home;\""
        );
    }

    #[test]
    fn dropping_a_read_only_folder_under_home_is_held() {
        // `~/.ssh:ro` is mounted read-only over the home folder; without it the new build may write there.
        assert_eq!(
            app_held(
                "[Context]\nfilesystems=home;~/.ssh:ro;\n",
                "[Context]\nfilesystems=home;\n"
            ),
            "the new build's permissions differ: [Context] filesystems: was \"home;~/.ssh:ro;\" now \"home;\""
        );
    }

    #[test]
    fn a_pure_reorder_is_held() {
        let new = edit(
            FIREFOX,
            "org.gtk.vfs.*=talk\norg.mpris.MediaPlayer2.firefox.*=own\n",
            "org.mpris.MediaPlayer2.firefox.*=own\norg.gtk.vfs.*=talk\n",
        );
        assert_eq!(
            firefox_held(&new),
            "the new build's permissions differ: [Session Bus Policy] the same lines in another order"
        );
        let new = edit(FIREFOX, "shared=network;ipc;", "shared=ipc;network;");
        assert_eq!(
            firefox_held(&new),
            "the new build's permissions differ: [Context] shared: was \"network;ipc;\" now \"ipc;network;\""
        );
    }

    #[test]
    fn a_new_line_a_gone_line_a_new_section_and_a_gone_section_are_named() {
        let new = edit(
            SLACK,
            "filesystems=xdg-download;\n",
            "filesystems=xdg-download;\npersistent=.slack;\n",
        );
        assert_eq!(
            held("com.slack.Slack", SLACK, &new),
            "the new build's permissions differ: [Context] a new line: persistent=.slack;"
        );
        let new = edit(FIREFOX, "persistent=.mozilla;\n", "");
        assert_eq!(
            firefox_held(&new),
            "the new build's permissions differ: [Context] a line is gone: persistent=.mozilla;"
        );
        let usb = format!("{FIREFOX}\n[USB Devices]\nenumerable-devices=all;\n");
        assert_eq!(
            firefox_held(&usb),
            "the new build's permissions differ: a new section [USB Devices]"
        );
        assert_eq!(
            held("org.mozilla.firefox", &usb, FIREFOX),
            "the new build's permissions differ: the section [USB Devices] is gone"
        );
    }

    #[test]
    fn more_than_three_differing_sections_end_with_and_n_more() {
        let new = format!(
            "{}\n[A]\nx=1\n[B]\nx=1\n[C]\nx=1\n",
            edit(FIREFOX, "devices=all;", "devices=all;kvm;")
        );
        assert_eq!(
            firefox_held(&new),
            "the new build's permissions differ: a new section [A], a new section [B], a new section [C] and 1 more"
        );
    }

    #[test]
    fn each_addition_the_first_build_counted_is_held() {
        let telegram_x11 = edit(
            TELEGRAM,
            "sockets=fallback-x11;",
            "sockets=x11;fallback-x11;",
        );
        assert_eq!(
            held("org.telegram.desktop", TELEGRAM, &telegram_x11),
            "the new build's permissions differ: [Context] sockets: was \"fallback-x11;pulseaudio;wayland;\" now \"x11;fallback-x11;pulseaudio;wayland;\""
        );
        for new in [
            edit(FIREFOX, "devices=all;", "devices=all;kvm;"),
            edit(FIREFOX, "filesystems=", "filesystems=home;"),
            edit(FIREFOX, ";xdg-download;", ";xdg-download:ro;"),
            edit(FIREFOX, "org.gtk.vfs.*=talk", "org.gtk.vfs.*=own"),
            edit(
                FIREFOX,
                "[System Bus Policy]\n",
                "[System Bus Policy]\norg.freedesktop.systemd1=talk\n",
            ),
            format!("{FIREFOX}\n[Policy Tracker3]\ndbus=org.freedesktop.Tracker3.Miner.Files;\n"),
        ] {
            assert!(firefox_held(&new).starts_with("the new build's permissions differ: "));
        }
    }

    #[test]
    fn what_the_first_build_let_in_as_fewer_is_held_too() {
        for new in [
            edit(FIREFOX, "devices=all;", "devices=;"),
            edit(FIREFOX, "/run/udev:ro;", ""),
            edit(FIREFOX, "org.mozilla.firefox.*=own\n", ""),
            edit(FIREFOX, "xdg-download;", "xdg-download:ro;"),
        ] {
            assert!(firefox_held(&new).starts_with("the new build's permissions differ: "));
        }
    }

    #[test]
    fn sections_that_grant_nothing_are_not_compared() {
        let new = edit(SLACK, "_271.snap", "_272.snap");
        let new = edit(&new, "size=233066496", "size=233066497");
        assert_eq!(compare("com.slack.Slack", SLACK, &new), Ok(()));
        let new = edit(
            TELEGRAM,
            "runtime=org.gnome.Platform/x86_64/51",
            "runtime=org.gnome.Platform/x86_64/52",
        );
        let new = edit(&new, "no-autodownload=true", "no-autodownload=false");
        let new = edit(&new, "built-extensions=", "built-extensions=x;");
        assert_eq!(compare("org.telegram.desktop", TELEGRAM, &new), Ok(()));
        let new = edit(
            FIREFOX,
            "DICPATH=/usr/share/hunspell",
            "DICPATH=/usr/share/hunspell\nLD_PRELOAD=x.so",
        );
        assert_eq!(compare("org.mozilla.firefox", FIREFOX, &new), Ok(()));
    }

    #[test]
    fn metadata_sysup_cannot_compare_is_held() {
        let cannot = |new: &str| {
            let why = firefox_held(new);
            assert!(
                why.starts_with("sysup cannot compare the permissions: the new build's metadata "),
                "{why}"
            );
            why
        };
        assert!(cannot("").ends_with(" is empty"));
        assert!(cannot(" \n\t\n").ends_with(" is empty"));
        let vt = edit(FIREFOX, "sockets=", "sockets\u{b}=");
        assert!(cannot(&vt).ends_with(" holds a control character on line 20"));
        assert!(
            cannot(&FIREFOX.replace('\n', "\r\n"))
                .ends_with(" holds a control character on line 1")
        );
        let del = edit(FIREFOX, "persistent=", "persistent\u{7f}=");
        assert!(cannot(&del).ends_with(" holds a control character on line 24"));
        let bad = edit(FIREFOX, "[Context]", "[Context] # the sandbox");
        assert!(cannot(&bad).ends_with(
            " has a section line sysup cannot read on line 18: [Context] # the sandbox"
        ));
        let twice = format!("{FIREFOX}[Context]\nsockets=x11;\n");
        assert!(cannot(&twice).ends_with(" names the section [Context] twice"));
        let before = format!("sockets=x11;\n{FIREFOX}");
        assert!(cannot(&before).ends_with(" has a line before its first section: sockets=x11;"));
        for wrong in [
            edit(FIREFOX, "name=org.mozilla.firefox\n", ""),
            edit(
                FIREFOX,
                "name=org.mozilla.firefox",
                "name=org.mozilla.firefox.Beta",
            ),
            edit(
                FIREFOX,
                "name=org.mozilla.firefox",
                "name=org.mozilla.firefox ",
            ),
            edit(
                FIREFOX,
                "name=org.mozilla.firefox",
                "name=org.mozilla.firefox\nname = other",
            ),
            "# nothing\n".to_string(),
        ] {
            assert!(
                cannot(&wrong).ends_with(" has no [Application] or [Runtime] section with the one line name=org.mozilla.firefox"),
                "{wrong:?}"
            );
        }
        let why = held("org.mozilla.firefox", "", FIREFOX);
        assert_eq!(
            why,
            "sysup cannot compare the permissions: the installed build's metadata is empty"
        );
    }

    #[test]
    fn a_value_with_trailing_spaces_differs() {
        // A key file reader keeps a value's trailing spaces: `x11 ` is not `x11`.
        assert_eq!(
            app_held("[Context]\nsockets=x11 \n", "[Context]\nsockets=x11\n"),
            "the new build's permissions differ: [Context] sockets: was \"x11 \" now \"x11\""
        );
        assert_eq!(
            compare(
                "org.example.App",
                &app("[Context]\nsockets=x11\n"),
                &app("  [Context]  \n\t sockets=x11\n# a comment\n\n")
            ),
            Ok(())
        );
    }

    #[test]
    fn metadata_text_is_shown_without_control_characters_and_cut() {
        let long = "a".repeat(130);
        let why = app_held(
            "[Context]\nsockets=x11;\n",
            &format!("[Context]\nsockets=x11;\u{9b}2J{long}\n"),
        );
        assert_eq!(
            why,
            format!(
                "the new build's permissions differ: [Context] sockets: was \"x11;\" now \"x11;2J{}…\"",
                "a".repeat(67)
            )
        );
        let line = format!("devices={long}");
        assert_eq!(
            app_held("[Context]\n", &format!("[Context]\n{line}\n")),
            format!(
                "the new build's permissions differ: [Context] a new line: devices={}…",
                "a".repeat(112)
            )
        );
    }

    #[test]
    fn two_long_values_are_shown_around_their_first_difference() {
        let (head, tail) = ("h".repeat(200), "t".repeat(200));
        let why = app_held(
            &format!("[Context]\nfilesystems={head}xdg-download;{tail}\n"),
            &format!("[Context]\nfilesystems={head}home;{tail}\n"),
        );
        let before = "h".repeat(50);
        assert_eq!(
            why,
            format!(
                "the new build's permissions differ: [Context] filesystems: was \"…{before}xdg-download;{}…\" now \"…{before}home;{}…\"",
                "t".repeat(57),
                "t".repeat(65)
            )
        );
    }

    #[test]
    fn unmatched_lines_keep_their_count_and_order() {
        let lines = |text: &str| -> Vec<String> { text.split(' ').map(str::to_string).collect() };
        let (was, now) = (lines("a b a c"), lines("c a d a a"));
        let (gone, added) = unmatched(&was, &now);
        assert_eq!(gone, ["b"]);
        assert_eq!(added, ["d", "a"]);
        let (was, now) = (lines("a b a"), lines("a"));
        assert_eq!(unmatched(&was, &now), (vec![&was[1], &was[2]], vec![]));
    }

    #[test]
    fn metadata_larger_than_1_mib_is_not_compared() {
        let big = app(&format!("[Context]\nsockets={}\n", "x".repeat(1024 * 1024)));
        assert_eq!(
            held("org.example.App", &app("[Context]\n"), &big),
            format!(
                "sysup cannot compare the permissions: the new build's metadata is larger than 1 MiB ({} bytes)",
                big.len()
            )
        );
    }
}
