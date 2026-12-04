//! The second review's tests from reviewer a. An `r2_finding_*` test states a defect that review
//! proved, now repaired; an `r2_held_*` test records an attack the code withstood.

use super::*;
use crate::host::RealHost;
use crate::news::{self, ReadMark};
use crate::permissions::compare;
use std::time::Instant;

fn rss(items: &[(&str, &str, &str)]) -> String {
    // (pubDate, title, link)
    let body: String = items
        .iter()
        .map(|(when, title, link)| {
            format!(
                "<item><title>{title}</title><link>{link}</link>\
                 <description>&lt;p&gt;text&lt;/p&gt;</description><pubDate>{when}</pubDate></item>"
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><rss version=\"2.0\"><channel><title>t</title>{body}</channel></rss>"
    )
}

fn control_free(lines: &[String]) -> bool {
    lines
        .iter()
        .all(|l| l.chars().all(|c| !c.is_control() || c == '\n' || c == '\t'))
}

// An item dated after the machine's clock stays read once `ack` marked it.

#[test]
fn r2_finding_a_future_dated_item_is_unread_again_after_ack() {
    let mut host = FakeHost::new();
    host.feed = Ok(rss(&[(
        "Wed, 30 Dec 2026 12:00:00 +0000",
        "Mis-dated item",
        "https://archlinux.org/news/x/",
    )]));
    assert_eq!(command(&host, "ack"), Exit::Done);
    host.today = date(2026, 12, 6);
    host.said.borrow_mut().clear();
    assert_eq!(command(&host, "news"), Exit::Done);
    assert_eq!(host.said(), ["news: no unread Arch news item"]);
}

// The last line of a failed program's error output reaches the owner's line cleaned.

#[test]
fn r2_finding_stderr_text_of_a_failed_flatpak_call_reaches_the_terminal_raw() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer(
        &format!("{F} remote-info --system --show-commit flathub {FIREFOX_REF}"),
        Err("exit status: 1: \u{1b}[2K\u{1b}[1Aflatpak: 5 programs: 5 updated"),
    );
    command(&host, "flatpak");
    assert!(control_free(&host.said()), "said: {:?}", host.said());
}

// The rule answers in bounded time for a big differing metadata text.

#[test]
fn r2_finding_a_big_differing_context_takes_quadratic_time() {
    let n = 60_000;
    let lines: Vec<String> = (0..n).map(|i| format!("k{i:06}=v")).collect();
    let old = format!(
        "[Application]\nname=org.example.App\n\n[Context]\n{}\n",
        lines.join("\n")
    );
    let mut reversed = lines.clone();
    reversed.reverse();
    let new = format!(
        "[Application]\nname=org.example.App\n\n[Context]\n{}\n",
        reversed.join("\n")
    );
    let start = Instant::now();
    let held = compare("org.example.App", &old, &new);
    let took = start.elapsed();
    println!("R2 compare of {n} reversed lines took {took:?}");
    assert!(held.is_err());
    assert!(took.as_secs() < 2, "took {took:?}");
}

// The typical attack shape: the same lines plus one more, in the same order.

#[test]
fn r2_finding_one_added_line_after_many_equal_ones_takes_quadratic_time() {
    let n = 150_000;
    let lines: Vec<String> = (0..n).map(|i| format!("k{i:06}=v")).collect();
    let old = format!(
        "[Application]\nname=org.example.App\n\n[Context]\n{}\n",
        lines.join("\n")
    );
    let new = format!("{old}devices=all;\n");
    let start = Instant::now();
    let held = compare("org.example.App", &old, &new);
    let took = start.elapsed();
    println!("R2 compare of {n} equal lines plus one took {took:?}");
    assert!(held.is_err());
    assert!(took.as_secs() < 2, "took {took:?}");
}

// The text of one feed item is rendered in bounded time.

#[test]
fn r2_finding_unclosed_quotes_in_tags_take_quadratic_time() {
    let html = "<a \"".repeat(60_000);
    let start = Instant::now();
    let text = news::plain_text(&html);
    let took = start.elapsed();
    println!(
        "R2 plain_text of {} bytes took {took:?} ({} chars out)",
        html.len(),
        text.len()
    );
    assert!(took.as_secs() < 2, "took {took:?}");
}

// Every line of the three real metadata files, one mutation at a time: a line of a compared
// section must hold the program, a line of a section that grants nothing must let it in.

#[test]
fn r2_held_every_line_mutation_of_the_real_metadata_goes_the_way_the_rule_says() {
    let mut wrong = Vec::new();
    for (id, text) in [
        ("org.mozilla.firefox", FIREFOX),
        ("org.telegram.desktop", TELEGRAM),
        (
            "com.slack.Slack",
            include_str!("../../tests/fixtures/slack.metadata"),
        ),
    ] {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut section = String::new();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim();
            if t.starts_with('[') {
                section = t.to_string();
                continue;
            }
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            let compared = !(section == "[Application]"
                || section == "[Runtime]"
                || section == "[Environment]"
                || section == "[Extra Data]"
                || section == "[Build]"
                || section.starts_with("[Extension "));
            let name_line = section == "[Application]" && t.starts_with("name=");
            let edit = |f: &dyn Fn(&mut Vec<String>)| {
                let mut v: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
                f(&mut v);
                v.join("\n")
            };
            let variants = [
                (
                    "delete",
                    edit(&|v| {
                        v.remove(i);
                    }),
                ),
                (
                    "duplicate",
                    edit(&|v| {
                        let l = v[i].clone();
                        v.insert(i, l);
                    }),
                ),
                ("append x", edit(&|v| v[i].push('x'))),
                ("prepend x", edit(&|v| v[i].insert(0, 'x'))),
                ("append nbsp", edit(&|v| v[i].push('\u{a0}'))),
            ];
            for (what, new) in variants {
                let went_in = compare(id, text, &new).is_ok();
                let should_go_in = !compared && !name_line;
                if went_in != should_go_in && !(name_line && went_in) {
                    wrong.push(format!(
                        "{id} {what} line {i} in {section}: went_in={went_in}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// Any control character but tab, anywhere in a line of the metadata, makes it
// "cannot compare", including in the lines of the sections that are not compared.

#[test]
fn r2_held_a_control_character_anywhere_in_the_metadata_is_not_compared() {
    let mut let_in = Vec::new();
    let lines: Vec<&str> = FIREFOX.split('\n').collect();
    let controls = (0u8..0x20)
        .filter(|b| *b != b'\t' && *b != b'\n')
        .chain([0x7f])
        .map(char::from);
    for c in controls {
        for (i, line) in lines.iter().enumerate() {
            for at in [0, line.len() / 2, line.len()] {
                if !line.is_char_boundary(at) {
                    continue;
                }
                let mut v: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
                v[i].insert(at, c);
                let new = v.join("\n");
                match compare("org.mozilla.firefox", FIREFOX, &new) {
                    Err(why) if why.starts_with("sysup cannot compare the permissions: ") => {}
                    other => let_in.push(format!("{c:?} line {i} at {at}: {other:?}")),
                }
            }
        }
    }
    assert!(let_in.is_empty(), "{let_in:#?}");
}

// Spaces inside code survive in the neighbouring shapes of code.

#[test]
fn r2_held_code_keeps_its_spaces_in_every_shape_of_nesting() {
    for html in [
        "<code>a  b</code>",
        "<p><code>a  b</code></p>",
        "<a href=\"https://x.org/\"><code>a  b</code></a>",
        "<ul><li><code>a  b</code></li></ul>",
        "<pre><code>a  b</code></pre>",
        "<pre>a  b</pre>",
        "<blockquote><code>a  b</code></blockquote>",
        "<code>a&nbsp;&nbsp;b</code>",
    ] {
        let text = news::plain_text(html);
        let wanted = if html.contains("nbsp") {
            "a\u{a0}\u{a0}b"
        } else {
            "a  b"
        };
        assert!(text.contains(wanted), "{html:?} -> {text:?}");
    }
}

// Extremes of times in the feed, and odd mark files: nothing panics. Rewritten to the mark of
// item identities, which holds no time.

#[test]
fn r2_held_extreme_times_do_not_panic() {
    for when in [
        "Fri, 31 Dec 9999 23:59:59 +0000",
        "Mon, 01 Jan 0001 00:00:00 +0000",
        "Sat, 01 Jan 0000 00:00:00 +0000",
        "Wed, 21 Oct 2026 13:58:42 +9959",
        "Wed, 21 Oct 2026 13:58:42 -9959",
        "Wed, 21 Oct 2026 23:59:60 +0000",
        "21 Oct 2026 13:58:42 GMT",
    ] {
        let feed = rss(&[(when, "T", "https://archlinux.org/news/a/")]);
        let items = news::parse_feed(&feed).unwrap();
        for item in &items {
            let _ = item.utc_date();
            let _ = item.date_words();
        }
        let _ = ReadMark::render(&items);
    }
    for text in [
        "",
        "\n",
        "0",
        "9999-12-31T23:59:59Z",
        "-009999-01-01T00:00:00Z",
        "+275760-09-13T00:00:00Z",
        "2026-02-30T00:00:00Z",
        "2026-10-21T13:58:42.123456789Z",
        "2026-10-21T13:58:42+99:00",
        "2026-10-21T13:58:42Z[Europe/Sofia]",
        "2026-10-21T13:58:42Z\r\n",
    ] {
        let _ = ReadMark::parse(text.as_bytes());
    }
}

// HTML tables and lists: text of neighbouring cells does not run together.

#[test]
fn r2_finding_neighbouring_table_cells_run_together() {
    let text = news::plain_text("<table><tr><td>1.2</td><td>3</td></tr></table>");
    assert_ne!(text, "1.23", "{text:?}");
}

#[test]
fn r2_finding_bidi_controls_pass_the_terminal_filter() {
    let text = news::plain_text("<pre>echo \u{202e}tpircs\u{202c}</pre>");
    assert!(!text.contains('\u{202e}'), "{text:?}");
}

// One item sysup cannot read in full hides nothing else: `ack` still works.

#[test]
fn r2_finding_one_odd_item_blinds_day_news_and_ack() {
    let mut host = FakeHost::new();
    host.mark.borrow_mut().take();
    host.feed = Ok(rss(&[
        (
            "Wed, 21 Oct 2026 13:58:42 +0000",
            "Fine item",
            "https://archlinux.org/news/a/",
        ),
        (
            "Tue, 21 Oct 2026 13:00:00 +0000",
            "Odd item",
            "https://archlinux.org/news/b/",
        ),
    ]));
    assert_eq!(command(&host, "ack"), Exit::Done, "said: {:?}", host.said());
}

// A date sysup cannot read carries none of the feed's characters to the terminal.

#[test]
fn r2_finding_a_date_error_carries_feed_text_to_the_terminal() {
    let mut host = FakeHost::new();
    *host.server_list.borrow_mut() = Some(SERVER_LIST.replace("2026/11/27", "2026/10/01"));
    host.feed = Ok(rss(&[(
        "Wed, 21 Oct\u{9b}[2K 2026 13:58:42 +0000",
        "Item",
        "https://archlinux.org/news/a/",
    )]));
    command(&host, "day");
    assert!(control_free(&host.said()), "said: {:?}", host.said());
}

// A mark file that is not UTF-8 is no fault in the real host.

#[test]
fn r2_finding_a_mark_file_that_is_not_utf8_is_a_fault() {
    if std::env::var_os("R2_CHILD").is_some() {
        let got = RealHost::new().read_mark();
        println!("R2_RESULT {}", if got.is_ok() { "ok" } else { "fault" });
        return;
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/r2_mark");
    std::fs::create_dir_all(dir.join("sysup")).unwrap();
    std::fs::write(dir.join("sysup/news_seen"), [0xffu8, 0xfe, b'\n']).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "flow_tests::review_r2::r2_finding_a_mark_file_that_is_not_utf8_is_a_fault",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("R2_CHILD", "1")
        .env("XDG_STATE_HOME", &dir)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("R2_RESULT ok"), "child said: {text}");
}
