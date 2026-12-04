//! Reviewer A's tests: the defects proven in the first build, the attacks it withstood, and
//! tables of odd inputs.

use super::*;
use crate::day;
use crate::flatpak::{Kind, parse_list};
use crate::news::{self, ReadMark};
use crate::permissions::compare;
use crate::server_list::{ServerList, SnapshotDay};

const ID: &str = "org.example.App";

/// A made-up program's metadata: `body`, then the `[Application]` section that names it.
fn app(body: &str) -> String {
    format!("{body}\n[Application]\nname={ID}\n")
}

/// What the permission rule does with an installed and a new build.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    LetIn,
    Differ,
    CannotCompare,
}

fn outcome(old: &str, new: &str) -> Outcome {
    match compare(ID, &app(old), &app(new)) {
        Ok(()) => Outcome::LetIn,
        Err(why) if why.starts_with("the new build's permissions differ: ") => Outcome::Differ,
        Err(why) if why.starts_with("sysup cannot compare the permissions: ") => {
            Outcome::CannotCompare
        }
        Err(why) => panic!("held with words of no known kind: {why}"),
    }
}

/// A machine with no Flatpak program and no runtime.
fn without_programs(host: &mut FakeHost) {
    let columns = "--columns=application,origin,installation,branch,arch,active";
    host.answer(&format!("/usr/bin/flatpak list --app {columns}"), Ok(""));
    host.answer(
        &format!("/usr/bin/flatpak list --runtime {columns}"),
        Ok(""),
    );
}

fn day_in(list: &str) -> String {
    let at = list.find("/repos/").unwrap() + "/repos/".len();
    list[at..at + 10].to_string()
}

/// A feed of items given as (pubDate, title); each item's link is made from its title, so that
/// each one is an item of its own.
fn rss(items: &[(&str, &str)]) -> String {
    let body: String = items
        .iter()
        .map(|(when, title)| {
            let slug = title.replace(' ', "-");
            format!(
                "<item><title>{title}</title><link>https://archlinux.org/news/{slug}/</link>\
                 <description>&lt;p&gt;text&lt;/p&gt;</description><pubDate>{when}</pubDate></item>"
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><rss version=\"2.0\"><channel><title>t</title>{body}</channel></rss>"
    )
}

/// Every effect on the machine: a program run, a write.
fn effects(host: &FakeHost) -> Vec<String> {
    host.log()
        .into_iter()
        .filter(|l| l.starts_with("sudo") || l.starts_with("write_") || l.starts_with("remove_"))
        .collect()
}

// Removing a `!path` entry hands the app a directory it was shut out of.

#[test]
fn removing_a_hidden_path_next_to_a_wider_grant_must_not_be_let_in() {
    let old = "[Context]\nfilesystems=home;!~/.ssh;\n";
    let new = "[Context]\nfilesystems=home;\n";
    assert_eq!(outcome(old, new), Outcome::Differ);
}

#[test]
fn removing_a_hidden_xdg_subpath_must_not_be_let_in() {
    let old = "[Context]\nfilesystems=xdg-documents;!xdg-documents/private;\n";
    let new = "[Context]\nfilesystems=xdg-documents;\n";
    assert_eq!(outcome(old, new), Outcome::Differ);
}

// A repeated key written with a vertical tab.

#[test]
fn a_key_repeated_with_a_vertical_tab_must_not_be_let_in() {
    let old = "[Context]\nsockets\x0b=x11;wayland\nsockets=x11\n";
    let new = "[Context]\nsockets=x11\nsockets\x0b=x11;wayland\n";
    assert_eq!(outcome(old, new), Outcome::CannotCompare);
}

#[test]
fn a_bus_name_repeated_with_a_vertical_tab_must_not_be_let_in() {
    let old = "[Session Bus Policy]\norg.a.B\x0b=own\norg.a.B=see\n";
    let new = "[Session Bus Policy]\norg.a.B=see\norg.a.B\x0b=own\n";
    assert_eq!(outcome(old, new), Outcome::CannotCompare);
}

// No metadata at all from the remote.

#[test]
fn an_empty_answer_for_the_new_metadata_must_not_be_let_in() {
    for new in ["", "\n", "# nothing\n"] {
        let why = compare("org.mozilla.firefox", FIREFOX, new).unwrap_err();
        assert!(
            why.starts_with("sysup cannot compare the permissions: the new build's metadata "),
            "{new:?}: {why}"
        );
    }
}

// A move made by another hand meanwhile must not be walked back.

#[test]
fn a_server_list_moved_by_someone_else_meanwhile_is_not_walked_back() {
    let host = FakeHost::new();
    *host.meanwhile.borrow_mut() = Some(SERVER_LIST.replace("2026/11/27", "2026/11/30"));
    let exit = command(&host, "day");
    let now = day_in(host.server_list.borrow().as_deref().unwrap());
    assert!(
        now.as_str() >= "2026/11/30",
        "day went {now} after another actor set 2026/11/30 (exit {exit:?}, said {:?})",
        host.said()
    );
}

// An item dated ahead of now, once acked, must not make later items read.

#[test]
fn a_future_dated_item_acked_must_not_swallow_later_news() {
    let mut host = FakeHost::new();
    let ahead = ("Fri, 18 Dec 2026 10:00:00 +0000", "dated ahead");
    host.today = date(2026, 12, 9);
    *host.server_list.borrow_mut() = Some(SERVER_LIST.replace("2026/11/27", "2026/12/01"));
    *host.mark.borrow_mut() = None;
    host.feed = Ok(rss(&[ahead]));
    assert_eq!(command(&host, "ack"), Exit::Done);
    host.feed = Ok(rss(&[
        ahead,
        (
            "Thu, 10 Dec 2026 09:00:00 +0000",
            "manual intervention needed",
        ),
    ]));
    host.today = date(2026, 12, 15);
    assert_eq!(command(&host, "day"), Exit::Done);
    let said = host.said().join("\n");
    assert!(
        said.contains("HELD") && said.contains("manual intervention needed"),
        "the unread Dec 10 item was ignored; said:\n{said}"
    );
    assert_eq!(
        day_in(host.server_list.borrow().as_deref().unwrap()),
        "2026/12/01",
        "the day moved past unread news"
    );
}

// Item text must not carry control characters from character references.

#[test]
fn news_text_must_not_carry_terminal_control_characters() {
    let text = news::plain_text("<p>apply the fix&#27;[2K&#27;[1A&#27;[2K now</p>");
    assert!(
        !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t'),
        "control characters in {text:?}"
    );
}

// A text piece that starts with a non-ASCII character must not panic.

#[test]
fn plain_text_must_not_panic_on_a_piece_that_starts_with_a_non_ascii_character() {
    for html in [
        "<p>é</p>",
        "<ul><li>“quoted” word</li></ul>",
        "→ next",
        "<p>x</p><p>… and so on</p>",
    ] {
        let r = std::panic::catch_unwind(|| news::plain_text(html));
        assert!(r.is_ok(), "plain_text panicked on {html:?}");
    }
}

#[test]
fn one_such_item_in_the_feed_must_not_crash_day_and_status() {
    let feed = "<?xml version=\"1.0\" encoding=\"utf-8\"?><rss version=\"2.0\"><channel><title>t</title>\
        <item><title>t</title><link>https://archlinux.org/news/x/</link>\
        <description>&lt;p&gt;“Manual” step&lt;/p&gt;</description>\
        <pubDate>Wed, 21 Oct 2026 13:58:42 +0000</pubDate></item></channel></rss>";
    let mut host = FakeHost::new();
    without_programs(&mut host);
    *host.mark.borrow_mut() = None;
    host.feed = Ok(feed.to_string());
    for word in ["day", "status", "news", "ack"] {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| command(&host, word)));
        assert!(
            r.is_ok(),
            "`sysup {word}` panicked on a feed with one such item"
        );
    }
}

// A command in inline <code> survives exactly.

#[test]
fn a_command_in_inline_code_keeps_its_spaces() {
    let text = news::plain_text("<p>Run <code>sed -i 's/a  b/c/' f</code> now</p>");
    assert!(text.contains("`sed -i 's/a  b/c/' f`"), "{text:?}");
}

// Attacks the first build withstood.

#[test]
fn status_and_news_write_nothing_and_call_no_sudo() {
    for word in ["status", "news"] {
        let mut host = FakeHost::new();
        without_programs(&mut host);
        let exit = command(&host, word);
        assert_eq!(exit, Exit::Done, "{word}: {:?}", host.log());
        assert_eq!(effects(&host), Vec::<String>::new(), "{word}");
    }
}

#[test]
fn a_hold_ends_with_exit_zero_and_writes_nothing() {
    let host = FakeHost::new();
    *host.mark.borrow_mut() = None;
    assert_eq!(command(&host, "day"), Exit::Done);
    assert_eq!(effects(&host), Vec::<String>::new());
    assert!(host.said().iter().any(|l| l.contains("HELD")));
}

#[test]
fn the_boundary_uses_the_utc_date_of_an_item_with_an_offset() {
    // 23:30 at UTC-5 on Dec 3 is Dec 4 04:30 UTC: UTC date Dec 4, first hold day Dec 2.
    let feed = "<rss><channel><item><title>t</title><link>l</link><description>d</description>\
        <pubDate>Thu, 03 Dec 2026 23:30:00 -0500</pubDate></item></channel></rss>";
    let items = news::parse_feed(feed).unwrap();
    let at = |t: Date| {
        day::decide(
            SnapshotDay(date(2026, 11, 1)),
            t,
            &ReadMark::default(),
            || Ok(items.clone()),
            |_| Ok(()),
        )
        .decision
    };
    assert!(matches!(
        at(date(2026, 12, 9)),
        day::DayDecision::Held { .. }
    ));
    assert!(matches!(
        at(date(2026, 12, 8)),
        day::DayDecision::Move { .. }
    ));
}

/// How the server list parser sees odd files. Was a printed table; it now asserts which are
/// accepted, and that an accepted one changes only its day.
#[test]
fn server_list_table() {
    let good = "Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch";
    let cases: Vec<(&str, String)> = vec![
        ("crlf", format!("{good}\r\n")),
        ("no final newline", good.to_string()),
        ("bom", format!("\u{feff}{good}\n")),
        ("nbsp-only extra line", format!("\u{a0}\n{good}\n")),
        ("U+2028 extra line", format!("\u{2028}\n{good}\n")),
        ("indented comment", format!("  # Server = x\n{good}\n")),
        ("tab after Server", format!("Server\t=\t{}\n", &good[9..])),
        ("lowercase key", format!("server = {}\n", &good[9..])),
        ("two lines same", format!("{good}\n{good}\n")),
        ("date 0000", good.replace("2026/11/27", "0000/01/01")),
        ("junk comment first", format!("#!/bin/sh\n{good}\n")),
    ];
    let accepted = [
        "no final newline",
        "tab after Server",
        "date 0000",
        "junk comment first",
    ];
    for (name, text) in cases {
        match ServerList::parse(text.clone()) {
            Ok(list) => {
                assert!(accepted.contains(&name), "{name} accepted");
                let old = list.day().to_string();
                let moved = list.with_day(SnapshotDay(date(2026, 11, 28)));
                assert_eq!(moved, text.replacen(&old, "2026/11/28", 1), "{name}");
            }
            Err(_) => assert!(!accepted.contains(&name), "{name} rejected"),
        }
    }
}

/// Was a printed table; it now asserts which rows are read.
#[test]
fn listing_table() {
    let rows = [
        ("empty origin", "a.b\t\tuser\tmaster\tx86_64\tabc\n"),
        ("dash origin", "a.b\t-x\tuser\tmaster\tx86_64\tabc\n"),
        (
            "extra installation",
            "a.b\tflathub\textra\tstable\tx86_64\tabc\n",
        ),
        ("crlf", "a.b\tflathub\tuser\tmaster\tx86_64\tabc\r\n"),
    ];
    for (name, tsv) in rows {
        let refs = parse_list(Kind::App, tsv).map(|r| r.iter().map(|i| i.full_ref()).collect());
        let wanted: Result<Vec<String>, ()> = match name {
            "crlf" => Ok(vec!["app/a.b/x86_64/master".to_string()]),
            _ => Err(()),
        };
        assert_eq!(refs.map_err(|_| ()), wanted, "{name}");
    }
}

/// Reviewer A's table of metadata pairs: only the same text goes in.
#[test]
fn explore() {
    use Outcome::{CannotCompare, Differ, LetIn};
    let c = |b: &str| format!("[Context]\n{b}\n");
    let pairs: Vec<(&str, String, String, Outcome)> = vec![
        ("same", c("sockets=x11;"), c("sockets=x11;"), LetIn),
        (
            "hide removed",
            c("filesystems=home;!~/.ssh;"),
            c("filesystems=home;"),
            Differ,
        ),
        (
            "hide removed xdg",
            c("filesystems=xdg-documents;!xdg-documents/priv;"),
            c("filesystems=xdg-documents;"),
            Differ,
        ),
        (
            "hide removed host",
            c("filesystems=host;!/var/keys;"),
            c("filesystems=host;"),
            Differ,
        ),
        (
            "hide removed via ~ spelled",
            c("filesystems=home;!home/.ssh;"),
            c("filesystems=home;"),
            Differ,
        ),
        (
            "VT dup key bypass",
            "[Context]\nsockets\x0b=x11;wayland\nsockets=x11\n".into(),
            "[Context]\nsockets=x11\nsockets\x0b=x11;wayland\n".into(),
            CannotCompare,
        ),
        (
            "VT leading dup key bypass",
            "[Context]\n\x0bsockets=x11;wayland\nsockets=x11\n".into(),
            "[Context]\nsockets=x11\n\x0bsockets=x11;wayland\n".into(),
            CannotCompare,
        ),
        (
            "plain dup key",
            "[Context]\nsockets=x11\n".into(),
            "[Context]\nsockets=x11\nsockets=x11;wayland\n".into(),
            Differ,
        ),
        (
            "space dup key",
            "[Context]\nsockets=x11\n".into(),
            "[Context]\nsockets=x11\nsockets =x11;wayland\n".into(),
            Differ,
        ),
        (
            "new x11",
            c("sockets=wayland;"),
            c("sockets=wayland;x11;"),
            Differ,
        ),
        (
            "neg flip",
            c("sockets=x11;!x11;"),
            c("sockets=!x11;x11;"),
            Differ,
        ),
        (
            "neg removed",
            c("sockets=wayland;!x11;"),
            c("sockets=wayland;"),
            Differ,
        ),
        (
            "cond",
            c("sockets=x11;"),
            c("sockets=if:x11:!has-wayland;"),
            Differ,
        ),
        (
            "cond added plain",
            c("sockets=if:x11:!has-wayland;"),
            c("sockets=x11;"),
            Differ,
        ),
        ("empty item", c("sockets=x11;"), c("sockets=x11;;"), Differ),
        ("case", c("sockets=x11;"), c("sockets=x11;X11;"), Differ),
        (
            "escape \\s",
            c("sockets=x11;"),
            c("sockets=x11;\\s;"),
            Differ,
        ),
        (
            "ro dropped",
            c("filesystems=xdg-download:ro;"),
            c("filesystems=xdg-download;"),
            Differ,
        ),
        (
            "home over docs",
            c("filesystems=~/Documents;"),
            c("filesystems=home;"),
            Differ,
        ),
        (
            "same place two ways",
            c("filesystems=~/Documents:ro;"),
            c("filesystems=home/Documents;"),
            Differ,
        ),
        (
            "bus wildcard new",
            "[Session Bus Policy]\norg.a.B=talk\n".into(),
            "[Session Bus Policy]\norg.a.B=talk\norg.a.*=talk\n".into(),
            Differ,
        ),
        (
            "bus up",
            "[Session Bus Policy]\norg.a.B=talk\n".into(),
            "[Session Bus Policy]\norg.a.B=own\n".into(),
            Differ,
        ),
        (
            "bus VT dup",
            "[Session Bus Policy]\norg.a.B\x0b=own\norg.a.B=see\n".into(),
            "[Session Bus Policy]\norg.a.B=see\norg.a.B\x0b=own\n".into(),
            CannotCompare,
        ),
        (
            "bus removed",
            "[Session Bus Policy]\norg.a.B=talk\n".into(),
            "[Session Bus Policy]\n".into(),
            Differ,
        ),
        (
            "unknown section new",
            c("sockets=x11;"),
            format!("{}[Foo]\na=b\n", c("sockets=x11;")),
            Differ,
        ),
        (
            "USB section",
            "[Context]\n".into(),
            "[Context]\n[USB Devices]\nenumerable-devices=all\n".into(),
            Differ,
        ),
        (
            "lowercase section",
            "[context]\nsockets=x11\n".into(),
            "[context]\nsockets=x11;wayland\n".into(),
            Differ,
        ),
        (
            "[Context ] section",
            "[Context ]\nsockets=x11\n".into(),
            "[Context ]\nsockets=x11;wayland\n".into(),
            Differ,
        ),
        (
            "Extra Data changed",
            "[Extra Data]\nuri=a\n".into(),
            "[Extra Data]\nuri=b\n".into(),
            LetIn,
        ),
        (
            "Environment",
            "[Environment]\nA=b\n".into(),
            "[Environment]\nLD_PRELOAD=/x\n".into(),
            LetIn,
        ),
        (
            "persistent new",
            c("persistent=.a;"),
            c("persistent=.a;.ssh;"),
            Differ,
        ),
        (
            "features devel",
            c("features=multiarch;"),
            c("features=multiarch;devel;"),
            Differ,
        ),
        ("shares", c("shared=ipc;"), c("shared=ipc;network;"), Differ),
        ("devices all", c("devices=dri;"), c("devices=all;"), Differ),
        (
            "CRLF both",
            "[Context]\r\nsockets=x11\r\n".into(),
            "[Context]\r\nsockets=x11\r\n".into(),
            CannotCompare,
        ),
        (
            "key before section",
            "a=b\n[Context]\n".into(),
            "[Context]\n".into(),
            CannotCompare,
        ),
        (
            "Policy new value",
            "[Policy Tracker3]\ndbus:org.x=tracker:Documents/;\n".into(),
            "[Policy Tracker3]\ndbus:org.x=tracker:Documents/;tracker:Photos/;\n".into(),
            Differ,
        ),
        (
            "Policy negation removed",
            "[Policy Tracker3]\ndbus:org.x=tracker:Documents/;!tracker:Photos/;\n".into(),
            "[Policy Tracker3]\ndbus:org.x=tracker:Documents/;\n".into(),
            Differ,
        ),
        (
            "key-value with spaces",
            c("sockets = x11"),
            c("sockets=x11"),
            Differ,
        ),
        (
            "value trailing ws",
            c("sockets=x11 "),
            c("sockets=x11"),
            Differ,
        ),
        (
            "x11 conditional to fallback",
            c("sockets=x11;"),
            c("sockets=fallback-x11;"),
            Differ,
        ),
        ("sockets key removed", c("sockets=x11;"), c(""), Differ),
        ("new key", c(""), c("sockets=;"), Differ),
        (
            "section dup",
            "[Context]\n".into(),
            "[Context]\n[Context]\n".into(),
            CannotCompare,
        ),
    ];
    for (label, old, new, wanted) in pairs {
        assert_eq!(outcome(&old, &new), wanted, "{label}");
    }
}
