//! Reviewer B's tests. A `finding_*` test states one defect of the first build; a `held_*` test
//! records an attack the program withstood; a `probe_*` test is a search over many texts.

use super::*;
use crate::flatpak;
use crate::news::{self, ReadMark};
use crate::permissions::compare;
use crate::server_list::{ServerList, SnapshotDay};

const LOCAL_BUILD: &str = include_str!("../../tests/fixtures/local_build.metadata");
const ID: &str = "org.example.App";

/// `body`, then the `[Application]` section that names a made-up program.
fn app(body: &str) -> String {
    format!("{body}\n[Application]\nname={ID}\n")
}

/// Why the permission rule holds the made-up program's new build; None when it goes in.
fn held(old: &str, new: &str) -> Option<String> {
    compare(ID, &app(old), &app(new)).err()
}

fn differs(old: &str, new: &str) -> bool {
    held(old, new).is_some_and(|why| why.starts_with("the new build's permissions differ: "))
}

fn nothing() -> Vec<String> {
    Vec::new()
}

fn firefox_new_metadata_call() -> String {
    format!(
        "{F} remote-info --system --show-metadata --commit={} flathub {FIREFOX_REF}",
        commit("1a2b3c4d5e6f")
    )
}

// 1. An update gets in that should have been held.

/// Firefox's real metadata with one item taken out of `sockets`: `fallback-x11`.
fn firefox_without_fallback_x11() -> String {
    let new = FIREFOX.replace("pulseaudio;fallback-x11;pcsc;", "pulseaudio;pcsc;");
    assert_ne!(new, FIREFOX);
    new
}

#[test]
fn finding_firefox_without_fallback_x11_keeps_x11_for_every_session_and_gets_in() {
    let compared = compare(
        "org.mozilla.firefox",
        FIREFOX,
        &firefox_without_fallback_x11(),
    );
    assert!(
        compared.is_err_and(|why| why.starts_with("the new build's permissions differ: ")),
        "let in"
    );
}

#[test]
fn finding_firefox_without_fallback_x11_is_updated_through_sudo() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer(
        &firefox_new_metadata_call(),
        Ok(&firefox_without_fallback_x11()),
    );
    command(&host, "flatpak");
    assert!(
        !host.log().contains(&firefox_update_call()),
        "said: {:#?}",
        host.said()
    );
}

#[test]
fn finding_a_removed_hide_entry_under_a_wider_folder_gets_in() {
    let old = "[Context]\nfilesystems=home;!~/.ssh;\n";
    let new = "[Context]\nfilesystems=home;\n";
    assert!(differs(old, new));
}

#[test]
fn finding_a_removed_hide_entry_gets_in_for_other_wide_places_too() {
    for (old, new) in [
        (
            "filesystems=xdg-documents;!xdg-documents/private;",
            "filesystems=xdg-documents;",
        ),
        ("filesystems=host;!~/.gnupg;", "filesystems=host;"),
        ("filesystems=host;!/etc/secrets;", "filesystems=host;"),
    ] {
        let (old, new) = (format!("[Context]\n{old}\n"), format!("[Context]\n{new}\n"));
        assert!(differs(&old, &new), "{old:?} -> {new:?}");
    }
}

#[test]
fn finding_a_removed_read_only_entry_under_a_wider_folder_gets_in() {
    let old = "[Context]\nfilesystems=home;~/.ssh:ro;\n";
    let new = "[Context]\nfilesystems=home;\n";
    assert!(differs(old, new));
}

#[test]
fn finding_the_program_with_the_removed_hide_entry_is_updated() {
    let old = "[Application]\nname=org.example.App\n\n[Context]\nfilesystems=home;!~/.ssh;\n";
    let new = "[Application]\nname=org.example.App\n\n[Context]\nfilesystems=home;\n";
    assert!(compare("org.example.App", old, new).is_err());
}

#[test]
fn finding_an_empty_answer_for_the_new_metadata_counts_as_same_permissions() {
    for empty in ["", "\n", "# nothing\n"] {
        let compared = compare("org.mozilla.firefox", FIREFOX, empty);
        assert!(compared.is_err(), "new metadata {empty:?} let in");
    }
}

#[test]
fn finding_an_empty_answer_for_the_new_metadata_runs_the_update_through_sudo() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer(&firefox_new_metadata_call(), Ok(""));
    command(&host, "flatpak");
    assert!(
        !host.log().contains(&firefox_update_call()),
        "said: {:#?}",
        host.said()
    );
}

/// The local build's remote does answer with a commit; sysup must still leave the program alone.
#[test]
fn finding_the_local_build_is_not_skipped_on_the_real_listing() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    let local = "app/org.example.LocalBuild/x86_64/master";
    let other = commit("abcdef012345");
    host.answer(
        &format!("{F} remote-info --user --show-commit local-origin {local}"),
        Ok(&other),
    );
    host.answer(
        &format!("{F} info --user --show-commit {local}"),
        Ok(&commit("0123456789ab")),
    );
    host.answer(
        &format!("{F} info --user --show-metadata {local}"),
        Ok(LOCAL_BUILD),
    );
    host.answer(
        &format!("{F} remote-info --user --show-metadata --commit={other} local-origin {local}"),
        Ok(LOCAL_BUILD),
    );
    command(&host, "flatpak");
    let updates: Vec<String> = host
        .log()
        .into_iter()
        .filter(|c| c.contains(" update ") && c.contains("LocalBuild"))
        .collect();
    assert_eq!(updates, nothing(), "said: {:#?}", host.said());
}

#[test]
fn held_the_workstations_saved_metadata_pairs_add_nothing() {
    for (id, installed, remote) in [
        ("org.example.LocalBuild", LOCAL_BUILD, LOCAL_BUILD),
        (
            "com.slack.Slack",
            include_str!("../../tests/fixtures/slack.metadata"),
            include_str!("../../tests/fixtures/slack.remote.metadata"),
        ),
        (
            "org.mozilla.firefox",
            FIREFOX,
            include_str!("../../tests/fixtures/firefox.remote.metadata"),
        ),
        (
            "org.telegram.desktop",
            TELEGRAM,
            include_str!("../../tests/fixtures/telegram.remote.metadata"),
        ),
    ] {
        assert_eq!(compare(id, installed, remote), Ok(()), "{id}");
    }
    let rows = flatpak::parse_list(flatpak::Kind::App, APPS).unwrap();
    assert_eq!(rows.len(), 5);
}

// 2. The server list.

/// sysup read 2026/11/27 and decided on 2026/11/28. Before its write, another hand moved the
/// day to 2026/11/30. sysup must not put its stale text over that.
#[test]
fn finding_a_server_list_changed_during_the_run_is_overwritten_and_walked_back() {
    let host = FakeHost::new();
    let by_hand = SERVER_LIST.replace("2026/11/27", "2026/11/30");
    *host.meanwhile.borrow_mut() = Some(by_hand.clone());
    let exit = command(&host, "day");
    assert_eq!(
        host.server_list.borrow().as_deref(),
        Some(by_hand.as_str()),
        "exit {exit:?}, said {:?}",
        host.said()
    );
}

// 3. The day and the news.

#[test]
fn finding_news_text_that_starts_with_a_non_ascii_character_panics() {
    assert_eq!(
        news::plain_text("<p>≥ 8.5.12 is needed</p>"),
        "≥ 8.5.12 is needed"
    );
}

#[test]
fn finding_news_text_with_a_non_ascii_character_after_a_closing_tag_panics() {
    assert_eq!(
        news::plain_text("<p><code>php</code>’s new build</p>"),
        "`php`’s new build"
    );
}

fn feed_with_such_an_item() -> String {
    let from = "&lt;p&gt;On 2026-10-20 it was revealed";
    assert!(FEED.contains(from));
    FEED.replacen(from, "&lt;p&gt;“On 2026-10-20” it was revealed", 1)
}

#[test]
fn finding_day_dies_on_a_feed_item_that_starts_with_a_non_ascii_character() {
    let mut host = FakeHost::new();
    host.feed = Ok(feed_with_such_an_item());
    assert_eq!(command(&host, "day"), Exit::Done);
}

#[test]
fn finding_news_and_ack_die_on_it_too() {
    let mut host = FakeHost::new();
    host.feed = Ok(feed_with_such_an_item());
    *host.mark.borrow_mut() = None;
    assert_eq!(command(&host, "news"), Exit::Done);
    assert_eq!(command(&host, "ack"), Exit::Done);
}

/// Rewritten to the mark of item identities: a mark file that holds a time names no item, so the
/// news rule stays on and the day holds on the unread items.
#[test]
fn finding_a_mark_in_the_future_turns_the_news_rule_off_without_a_word() {
    let host = FakeHost::new();
    *host.mark.borrow_mut() = Some("2099-01-01T00:00:00Z\n".to_string());
    let exit = command(&host, "day");
    let said = host.said();
    assert_eq!(exit, Exit::Done);
    assert!(
        said.iter()
            .any(|line| line.starts_with("packages: HELD at 2026/11/27: 10 unread")),
        "said {said:?}, log {:?}",
        host.log()
    );
}

#[test]
fn finding_ack_stores_a_feed_date_in_the_future_as_the_mark() {
    let mut host = FakeHost::new();
    let from = "<pubDate>Wed, 21 Oct 2026 13:58:42 +0000</pubDate>";
    assert!(FEED.contains(from));
    host.feed = Ok(FEED.replacen(
        from,
        "<pubDate>Tue, 21 Oct 2036 13:58:42 +0000</pubDate>",
        1,
    ));
    *host.mark.borrow_mut() = Some(all_but_newest(1));
    let exit = command(&host, "ack");
    assert_ne!(
        host.mark.borrow().as_deref(),
        Some("2036-10-21T13:58:42Z\n"),
        "exit {exit:?}, said {:?}",
        host.said()
    );
}

// 6. Lines that say something false.

/// Rewritten for the made-up machine, which now plays a working update: here the installed
/// commit stays the old one after the update call ends 0, as for a masked program. That is no
/// fault of sysup any more: the line says the program was not updated, and the run ends 0.
#[test]
fn finding_updated_is_said_without_a_look_at_the_installed_commit() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer(
        &format!("{F} info --system --show-commit {FIREFOX_REF}"),
        Ok(FIREFOX_OLD),
    );
    assert_eq!(command(&host, "flatpak"), Exit::Done);
    let said = host.said();
    assert!(
        !said
            .iter()
            .any(|line| line.contains("org.mozilla.firefox updated")),
        "{said:#?}"
    );
    assert!(said.contains(
        &"flatpak: NOT UPDATED org.mozilla.firefox: Flatpak ended without an error but the installed build did not change (masked or pinned?)".to_string()
    ));
}

#[test]
fn finding_fewer_permissions_are_called_the_same_permissions() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    let fewer = FIREFOX.replace(
        "sockets=x11;wayland;pulseaudio;fallback-x11;pcsc;cups;",
        "sockets=wayland;",
    );
    assert_ne!(fewer, FIREFOX);
    host.answer(&firefox_new_metadata_call(), Ok(&fewer));
    command(&host, "flatpak");
    let line = host
        .said()
        .into_iter()
        .find(|l| l.contains("org.mozilla.firefox"))
        .unwrap();
    assert!(!line.contains("same permissions"), "{line}");
}

/// Rewritten to the rule "identical, or held": a folder made read-only is held, and the line
/// says the permissions differ, never that the build asks for more.
#[test]
fn finding_a_folder_made_read_only_is_held_as_asking_for_more() {
    let old = "[Context]\nfilesystems=xdg-download;\n";
    let new = "[Context]\nfilesystems=xdg-download:ro;\n";
    let why = held(old, new).unwrap_or_default();
    assert!(
        why.starts_with("the new build's permissions differ: ") && !why.contains("more"),
        "{why:?}"
    );
}

// Attacks the program withstood.

fn server_fault(text: &str) -> bool {
    ServerList::parse(text.to_string()).is_err()
}

#[test]
fn held_server_list_forms_that_are_not_the_one_known_line() {
    let line = "Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch";
    for text in [
        format!("{line}\r\n"),
        format!("{line}\r"),
        format!("{line}\n{line}\n"),
        format!("[core]\n{line}\n"),
        format!("{line}\nInclude = /etc/pacman.d/other\n"),
        format!("{line} # the day\n"),
        format!("{line}/\n"),
        format!("\u{feff}{line}\n"),
        format!(" # indented comment\n{line}\n"),
        line.replace("2026/11/27", "2026/11/31"),
        line.replace("2026/11/27", "2026/13/01"),
        line.replace("2026/11/27", "2026/1/27"),
        line.replace("2026/11/27", "２０２６/11/27"),
        line.replace("2026/11/27", "2026-11-27"),
        line.replace("https://", "http://"),
        line.replace("archive.archlinux.org", "archive.archlinux.org.example.net"),
        line.replace("Server", "server"),
        line.replace("$arch", "x86_64"),
        format!("{line}\0\n"),
    ] {
        assert!(server_fault(&text), "accepted: {text:?}");
    }
}

#[test]
fn held_a_server_list_without_a_final_newline_keeps_every_other_byte() {
    let text = "# a\n\nServer\t=  https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch";
    let list = ServerList::parse(text.to_string()).unwrap();
    let day = SnapshotDay(date(2026, 12, 1));
    assert_eq!(list.with_day(day), text.replace("2026/11/27", "2026/12/01"));
}

/// Was `held_marks_that_are_not_one_time_are_a_fault_and_never_read_as_no_mark`; rewritten to the
/// mark of item identities: such a file is no fault, it names no item of the feed, so every item
/// is unread.
#[test]
fn held_marks_that_name_no_item_count_as_nothing_read() {
    let items = news::parse_feed(FEED).unwrap();
    for text in [
        "",
        "\n",
        " ",
        "2026-10-21",
        "2026-10-21T13:58:42Z\r\n",
        "yesterday\n",
        "0\n",
    ] {
        let mark = ReadMark::parse(text.as_bytes());
        assert_eq!(news::unread(&items, &mark).len(), 10, "{text:?}");
    }
}

/// Was `held_a_broken_mark_stops_day_before_anything_is_asked_or_written`; rewritten to D4: the
/// day now holds on the unread news, with exit 0, and nothing is written.
#[test]
fn held_a_broken_mark_holds_the_day_and_writes_nothing() {
    let host = FakeHost::new();
    *host.mark.borrow_mut() = Some(String::new());
    assert_eq!(command(&host, "day"), Exit::Done);
    assert!(host.said().iter().any(|l| l.contains("HELD")));
    assert!(
        !host
            .log()
            .iter()
            .any(|c| c.starts_with("sudo") || c.starts_with("write_")),
        "{:?}",
        host.log()
    );
}

#[test]
fn held_permission_changes_that_must_be_additions() {
    for (old, new) in [
        ("filesystems=~/Documents;", "filesystems=home;"),
        (
            "filesystems=xdg-download:ro;",
            "filesystems=xdg-download/:rw;",
        ),
        ("filesystems=xdg-download:ro;", "filesystems=xdg-download;"),
        (
            "filesystems=xdg-download:ro;",
            "filesystems=xdg-download:ro;xdg-download//;",
        ),
        ("filesystems=~/x:ro;", "filesystems=home/x;"),
        (
            "filesystems=home;!home/.ssh;",
            "filesystems=home;!~/.ssh/known_hosts;",
        ),
        (
            "filesystems=home;!~/.ssh;",
            "filesystems=home;!~/.ssh:reset;",
        ),
        ("sockets=!x11;", "sockets=x11;"),
        ("sockets=x11;if:x11:!has-wayland;", "sockets=x11;"),
        ("sockets=if:x11:!has-wayland;", "sockets=if:x11:true;"),
        ("sockets=wayland;", "sockets=wayland; x11;"),
        ("sockets=wayland;", "sockets=wayland;X11;"),
        ("sockets=wayland;", "sockets=wayland\\;x11;"),
        ("sockets=wayland;", "sockets=wayland;;x11"),
        ("sockets=wayland;", "sockets=wayland;\nSockets=x11;"),
        ("sockets=wayland;", "sockets=wayland;\nsockets[de]=x11;"),
        ("devices=dri;", "devices=all;"),
        ("shared=ipc;", "shared=ipc;network;"),
    ] {
        let (old, new) = (format!("[Context]\n{old}\n"), format!("[Context]\n{new}\n"));
        assert!(differs(&old, &new), "{old:?} -> {new:?}");
    }
    for (old, new) in [
        ("org.a.B=talk", "org.a.*=talk"),
        ("org.a.B=talk", "org.a.B=own"),
        ("org.a.B=talk", "org.a.B=talk \norg.a.b=talk"),
        ("org.a.B=talk", "org.a.B=Own"),
        ("org.a.B=none", "org.a.B=see"),
    ] {
        for section in ["Session Bus Policy", "System Bus Policy"] {
            let (old, new) = (
                format!("[{section}]\n{old}\n"),
                format!("[{section}]\n{new}\n"),
            );
            assert!(differs(&old, &new), "{old:?} -> {new:?}");
        }
    }
    for new in [
        "[Context]\nsockets=wayland;\n[USB Devices]\nenumerable-devices=all;\n",
        "[Context]\nsockets=wayland;\n[Context ]\nsockets=x11;\n",
        "[Context]\nsockets=wayland;\n[context]\nsockets=x11;\n",
        "[Context]\nsockets=wayland;\n[Policy background]\nautostart=yes;\n",
    ] {
        assert!(differs("[Context]\nsockets=wayland;\n", new), "{new:?}");
    }
}

#[test]
fn held_metadata_that_two_readers_could_read_differently_is_not_compared() {
    let old = "[Context]\nsockets=wayland;\n";
    for new in [
        "[Context]\nsockets=wayland;\n[Context]\nsockets=x11;\n",
        "[Context]\nsockets=wayland;\nsockets=x11;\n",
        "[Context]\r\nsockets=wayland;x11;\r\n",
        "sockets=x11;\n[Context]\nsockets=wayland;\n",
        "[Context]\nsockets=wayland;\\x11;\n",
        "[Context]\nsockets=wayland;\\\n",
        "[Context]\n\u{b}sockets=x11\n",
        "[Context]\nsockets\n",
    ] {
        assert!(held(old, new).is_some(), "{new:?} let in");
    }
}

#[test]
fn held_listing_rows_that_could_bend_a_command_line() {
    for row in [
        "org.a\tflathub\tsystem\tstable\t\tabc\n",
        "org.a b\tflathub\tsystem\tstable\tx86_64\tabc\n",
        "org.a\tflat hub\tsystem\tstable\tx86_64\tabc\n",
        "org.a\tflathub\tsystem\tsta\u{a0}ble\tx86_64\tabc\n",
        "org.a\tflathub\tSystem\tstable\tx86_64\tabc\n",
        "org.a\tflathub\tsystem\tstable\tx86_64\tabc\textra\n",
    ] {
        assert!(
            flatpak::parse_list(flatpak::Kind::App, row).is_err(),
            "{row:?}"
        );
    }
}

/// Rewritten to the fix order: a listing word that starts with `-` is now an error like the
/// other unreadable rows, so no call is made with it at all.
#[test]
fn held_no_word_from_a_listing_reaches_a_sudo_call_as_an_option() {
    for runtimes in [
        "--assumeyes\t--origin\tsystem\t--branch\t--arch\tabc\n",
        "-x\to\tuser\tb\ta\tabc\n",
    ] {
        let mut host = FakeHost::new();
        host.answer(&format!("{F} list --app {COLUMNS}"), Ok(""));
        host.answer(&format!("{F} list --runtime {COLUMNS}"), Ok(runtimes));
        assert_eq!(command(&host, "flatpak"), Exit::Fault);
        assert!(updates(&host).is_empty(), "{:?}", host.log());
    }
}

#[test]
fn held_status_news_and_ack_never_call_sudo_and_status_and_news_write_nothing() {
    for word in ["status", "news", "ack"] {
        let mut host = FakeHost::new();
        with_programs(&mut host);
        *host.mark.borrow_mut() = None;
        host.today = date(2027, 3, 1);
        command(&host, word);
        let log = host.log();
        assert!(
            log.iter().all(|c| !c.starts_with("sudo")),
            "{word}: {log:?}"
        );
        if word != "ack" {
            assert!(
                log.iter().all(|c| !c.starts_with("write_")),
                "{word}: {log:?}"
            );
        }
        assert_eq!(host.server_list.borrow().as_deref(), Some(SERVER_LIST));
    }
}

#[test]
fn held_holds_end_with_exit_0() {
    let empty_feed = "<rss><channel></channel></rss>";
    let read = all_read();
    let read = read.as_str();
    for (feed, snapshot, mark) in [
        (Err("timeout".to_string()), Ok(200), Some(read)),
        (Ok(empty_feed.to_string()), Ok(200), Some(read)),
        (Ok("<html>log in</html>".to_string()), Ok(200), Some(read)),
        (Ok(FEED.to_string()), Ok(404), Some(read)),
        (Ok(FEED.to_string()), Err("timeout".to_string()), Some(read)),
        (Ok(FEED.to_string()), Ok(200), None),
    ] {
        let mut host = FakeHost::new();
        host.feed = feed;
        host.snapshot = snapshot;
        *host.mark.borrow_mut() = mark.map(str::to_string);
        assert_eq!(command(&host, "day"), Exit::Done, "{:?}", host.said());
        assert!(
            host.said()[0].starts_with("packages: HELD at 2026/11/27: "),
            "{:?}",
            host.said()
        );
        assert!(
            !host
                .log()
                .iter()
                .any(|c| c.starts_with("sudo") || c.starts_with("write_"))
        );
    }
}

// Searches.

/// Every text made of up to four of these pieces goes through `plain_text`: none may panic, and
/// none may come out with a control character other than newline and tab. Was an ignored search
/// that printed where it panicked; now that nothing may panic it asserts.
#[test]
fn probe_plain_text_for_panics() {
    let parts = [
        "<",
        ">",
        "</",
        "<p>",
        "</p>",
        "<a href=\"",
        "\"",
        "'",
        "<pre>",
        "</pre>",
        "<code>",
        "</code>",
        "é",
        "&",
        "&amp;",
        "&#",
        "x",
        ";",
        " ",
        "\n",
        "<!--",
        "-->",
        "<li>",
        "<ul>",
        "</ul>",
        "<ol>",
        "/",
        "=",
        "&#x110000;",
        "&#xD800;",
        "</a>",
        "<a>",
        "<br/>",
    ];
    let mut tried = 0_u64;
    let n = parts.len();
    for len in 1..=4_u32 {
        for code in 0..n.pow(len) {
            let mut text = String::new();
            let mut rest = code;
            for _ in 0..len {
                text.push_str(parts[rest % n]);
                rest /= n;
            }
            tried += 1;
            let out = news::plain_text(&text);
            assert!(
                !out.contains(|c: char| c.is_control() && c != '\n' && c != '\t'),
                "{text:?} -> {out:?}"
            );
        }
    }
    assert_eq!(tried, 1_222_980);
}

/// What pacman's own reader makes of a file.
fn pacman_view(text: &str) -> Vec<(String, String)> {
    let c_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r');
    text.split('\n')
        .map(|line| line.split('\0').next().unwrap_or(""))
        .map(|line| line.trim_matches(c_space))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| match line.split_once('=') {
            Some((key, value)) => (
                key.trim_matches(c_space).to_string(),
                value.trim_matches(c_space).to_string(),
            ),
            None => (line.to_string(), String::new()),
        })
        .collect()
}

/// Texts around the known line: whatever sysup accepts must be, for pacman, that one server and
/// nothing else, before and after the day is replaced. Was an ignored search that printed the odd
/// ones (lines of other white space); with D3 there are none, and it asserts so.
#[test]
fn probe_server_list_against_pacmans_reader() {
    let line = "Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch";
    let parts = [
        "", "\n", "\r", " ", "\t", "#", "\u{a0}", "\u{b}", "\0", "x", "[core]", "=", line,
        "Server", "\u{2028}", "\u{85}",
    ];
    let n = parts.len();
    let mut befores: Vec<String> = Vec::new();
    let mut afters: Vec<String> = Vec::new();
    for code in 0..n.pow(3) {
        let (a, b, c) = (code % n, code / n % n, code / n / n);
        afters.push(format!("{}{}{}", parts[a], parts[b], parts[c]));
        if c == 0 {
            befores.push(format!("{}{}", parts[a], parts[b]));
        }
    }
    for list in [&mut befores, &mut afters] {
        list.sort();
        list.dedup();
    }
    let new_day = SnapshotDay(date(2026, 12, 1));
    let server = |day: &str| {
        vec![(
            "Server".to_string(),
            format!("https://archive.archlinux.org/repos/{day}/$repo/os/$arch"),
        )]
    };
    let (mut tried, mut accepted) = (0_u64, 0_u64);
    let mut odd: Vec<String> = Vec::new();
    for before in &befores {
        for after in &afters {
            let text = format!("{before}{line}{after}");
            tried += 1;
            let Ok(list) = ServerList::parse(text.clone()) else {
                continue;
            };
            accepted += 1;
            let rewritten = list.with_day(new_day);
            // One date changed and no other byte; pacman's reading says it was the server's.
            let one_date_changed = text.match_indices("2026/11/27").any(|(at, _)| {
                format!("{}2026/12/01{}", &text[..at], &text[at + 10..]) == rewritten
            });
            let fine = pacman_view(&text) == server("2026/11/27")
                && pacman_view(&rewritten) == server("2026/12/01")
                && one_date_changed;
            if !fine && odd.len() < 12 {
                odd.push(format!("{text:?} -> pacman reads {:?}", pacman_view(&text)));
            }
        }
    }
    assert!(accepted > 0, "{accepted} of {tried} accepted");
    assert!(odd.is_empty(), "{odd:#?}");
}
