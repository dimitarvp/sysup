//! The second review's tests from reviewer b. `c*` tests state a defect that review proved, now
//! repaired; `held_*` tests are attacks the program withstood.

use super::*;
use crate::flatpak::{self, Kind};
use crate::host::RealHost;
use crate::server_list::ServerList;
use crate::{news, permissions};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Some(answer) takes the call over; None leaves it to the made-up machine.
type Answers<'a> = Box<dyn Fn(&Call) -> Option<Result<String, String>> + 'a>;

/// The made-up machine, with single `output` calls and the read of the mark taken over.
struct Over<'a> {
    fake: &'a FakeHost,
    output: Answers<'a>,
    /// The mark file is read by the real host (from `$XDG_STATE_HOME`).
    real_mark: bool,
}

impl Host for Over<'_> {
    fn today(&self) -> Date {
        self.fake.today()
    }
    fn now(&self) -> Timestamp {
        self.fake.now()
    }
    fn say(&self, text: &str) {
        self.fake.say(text)
    }
    fn read_file(&self, path: &str) -> Result<String, Error> {
        self.fake.read_file(path)
    }
    fn read_mark(&self) -> Result<Vec<u8>, Error> {
        if self.real_mark {
            RealHost::new().read_mark()
        } else {
            self.fake.read_mark()
        }
    }
    fn write_mark(&self, text: &str) -> Result<(), Error> {
        self.fake.write_mark(text)
    }
    fn get(&self, url: &str) -> Result<String, String> {
        self.fake.get(url)
    }
    fn head(&self, url: &str) -> Result<u16, String> {
        self.fake.head(url)
    }
    fn output(&self, call: &Call) -> Result<String, String> {
        match (self.output)(call) {
            Some(answer) => {
                self.fake.note(call.to_string());
                answer
            }
            None => self.fake.output(call),
        }
    }
    fn output_up_to(&self, call: &Call, limit: u64) -> Result<String, OutputFailure> {
        self.fake.output_up_to(call, limit)
    }
    fn run(&self, call: &Call) -> Result<(), String> {
        self.fake.run(call)
    }
    fn run_with_input(&self, call: &Call, input: &str) -> Result<(), String> {
        self.fake.run_with_input(call, input)
    }
    fn time_zone(&self) -> TimeZone {
        self.fake.time_zone()
    }
    fn fetch(&self, url: &str, name: &str, limit: u64) -> Result<Fetched, FetchFailure> {
        self.fake.fetch(url, name, limit)
    }
    fn remove_fetched(&self, name: &str) -> Result<(), String> {
        self.fake.remove_fetched(name)
    }
    fn recipe_clone(&self, name: &str) -> Result<String, Error> {
        self.fake.recipe_clone(name)
    }
    fn read_recipe_record(
        &self,
        name: &str,
        record: RecipeRecord,
    ) -> Result<Option<String>, Error> {
        self.fake.read_recipe_record(name, record)
    }
    fn write_recipe_record(
        &self,
        name: &str,
        record: RecipeRecord,
        text: Option<&str>,
    ) -> Result<(), Error> {
        self.fake.write_recipe_record(name, record, text)
    }
    fn recorded_recipes(&self) -> Result<Vec<String>, Error> {
        self.fake.recorded_recipes()
    }
    fn fresh_build_folder(&self, name: &str, files: &Recipe) -> Result<String, Error> {
        self.fake.fresh_build_folder(name, files)
    }
    fn remove_build_folder(&self, name: &str) -> Result<(), String> {
        self.fake.remove_build_folder(name)
    }
    rebuild_methods_of!(fake);
}

/// A feed of items given as (pubDate, title).
fn rss(items: &[(&str, &str)]) -> String {
    let items: String = items
        .iter()
        .map(|(date, title)| {
            format!(
                "<item><title>{title}</title><link>https://archlinux.org/news/x/</link><description>text</description><pubDate>{date}</pubDate></item>"
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><rss version=\"2.0\"><channel><title>Arch Linux: Recent news updates</title>{items}</channel></rss>"
    )
}

/// The control characters in `text` that a terminal would act on.
fn loud(text: &str) -> Vec<char> {
    text.chars()
        .filter(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        .collect()
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-scratch")
        .join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ---------------------------------------------------------------------------------------------
// Findings
// ---------------------------------------------------------------------------------------------

/// The last line a failed flatpak call wrote to its error output reaches sysup's line cleaned,
/// through the real host. Flatpak quotes text from the remote in its errors (a metadata line it
/// cannot read, a ref).
#[test]
fn c1_a_failed_programs_error_text_reaches_the_terminal_with_control_characters() {
    let mut fake = FakeHost::new();
    with_programs(&mut fake);
    let failing = format!("{F} remote-info --system --show-commit flathub {FIREFOX_REF}");
    // Clears the screen, then a carriage return and a line that looks like sysup's summary.
    let script = r"printf 'error: \033[2J\033[H\rflatpak: 5 programs: 5 up to date; 10 runtimes checked\n' >&2; exit 1";
    let host = Over {
        fake: &fake,
        output: Box::new(move |call| {
            (call.to_string() == failing)
                .then(|| RealHost::new().output(&Call::new("/bin/sh", &["-c", script])))
        }),
        real_mark: false,
    };
    assert_eq!(run(&["status".to_string()], &host), Exit::Done);
    let said = fake.said().join("\n");
    assert!(said.contains("SKIPPED org.mozilla.firefox"), "{said}");
    assert_eq!(
        loud(&said),
        Vec::<char>::new(),
        "control characters reached the terminal: {said:?}"
    );
}

/// An item whose time is later than this machine's clock, once `ack` marked it, stays read on
/// the next run.
#[test]
fn c2_an_item_ack_named_as_read_is_unread_again_on_the_next_run() {
    let mut host = FakeHost::new(); // 2026-12-05, 12:00 UTC by this machine's clock
    *host.mark.borrow_mut() = None;
    host.feed = Ok(rss(&[(
        "Sat, 05 Dec 2026 12:20:00 +0000",
        "manual intervention",
    )]));
    assert_eq!(command(&host, "ack"), Exit::Done);
    assert_eq!(
        host.said(),
        ["news: marked as read: 2026-12-05 \"manual intervention\""]
    );
    host.said.borrow_mut().clear();
    host.today = date(2026, 12, 6);
    assert_eq!(command(&host, "news"), Exit::Done);
    assert_eq!(host.said(), ["news: no unread Arch news item"]);
}

/// The same item, a week on: it does not hold the day, because the owner marked it as read.
#[test]
fn c2_the_day_is_held_by_an_item_the_owner_already_marked_as_read() {
    let mut host = FakeHost::new();
    *host.mark.borrow_mut() = None;
    host.feed = Ok(rss(&[(
        "Sat, 05 Dec 2026 12:20:00 +0000",
        "manual intervention",
    )]));
    assert_eq!(command(&host, "ack"), Exit::Done);
    host.said.borrow_mut().clear();
    host.today = date(2026, 12, 12); // the target 2026/12/05 is within the item's reach
    assert_eq!(command(&host, "day"), Exit::Done);
    assert_eq!(
        host.said(),
        ["packages: the snapshot day moves 2026/11/27 -> 2026/12/05"]
    );
}

/// Lines inside deeply nested lists stop being indented further, so the text for the terminal
/// grows only in proportion to the feed text.
#[test]
fn c3_news_text_must_not_grow_with_the_square_of_nested_lists() {
    let n = 3000;
    let html = format!("{}{}", "<ul>".repeat(n), "<li>a".repeat(n));
    let text = news::plain_text(&html);
    assert!(
        text.len() <= 100 * html.len(),
        "{} bytes of feed text became {} bytes for the terminal",
        html.len(),
        text.len()
    );
}

const C4: &str =
    "flow_tests::review_c::c4_a_mark_file_that_is_not_text_is_a_fault_that_ack_cannot_repair";

/// A mark file with a byte that is not UTF-8 is no fault: `day` holds on the unread news and
/// `ack` writes a good mark, both with exit 0, through the real host's read of the file.
#[test]
fn c4_a_mark_file_that_is_not_text_is_a_fault_that_ack_cannot_repair() {
    let state = scratch("c4_state");
    if std::env::var_os("SYSUP_C4_CHILD").is_some() {
        // The child process: only the mark file is read by the real host, from the scratch
        // folder the parent put into XDG_STATE_HOME; everything else is the made-up machine.
        assert_eq!(
            std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
            Some(state)
        );
        for word in ["day", "ack"] {
            let fake = FakeHost::new();
            let host = Over {
                fake: &fake,
                output: Box::new(|_| None),
                real_mark: true,
            };
            let exit = run(&[word.to_string()], &host);
            println!("C4 sysup {word}: {exit:?}: {:?}", fake.said());
            assert_eq!(exit, Exit::Done, "sysup {word}");
        }
        return;
    }
    std::fs::create_dir_all(state.join("sysup")).unwrap();
    std::fs::write(state.join("sysup/news_seen"), b"2026-10-21T13:58:42Z\xff\n").unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", C4, "--nocapture", "--test-threads=1"])
        .env("SYSUP_C4_CHILD", "1")
        .env("XDG_STATE_HOME", &state)
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success(), "{out}");
}

/// A runtime the remote marks as replaced by another stays out of the update call, as a program
/// does: Flatpak would otherwise put the replacement in without a look.
#[test]
fn c5_a_runtime_the_remote_marks_as_ended_is_updated_without_a_look() {
    let mut fake = FakeHost::new();
    let gl = "runtime/org.freedesktop.Platform.GL.default/x86_64/25.08";
    fake.answer(&format!("{F} list --app {COLUMNS}"), Ok(""));
    fake.answer(
        &format!("{F} list --runtime {COLUMNS}"),
        Ok("org.freedesktop.Platform.GL.default\tflathub\tsystem\t25.08\tx86_64\tfaea141e54b9\n"),
    );
    fake.answer(
        &format!("{F} remotes --system --columns=name,options"),
        Ok(REMOTES_SYSTEM),
    );
    let (old, new) = (commit("faea141e54b9"), commit("0a1b2c3d4e5f"));
    let ended = format!(
        "\n            ID: org.freedesktop.Platform.GL.default\n           Ref: {gl}\n          Arch: x86_64\n        Branch: 25.08\n\n        Commit: {new}\n        Parent: {old}\nEnd-of-life-rebase: app/org.example.Other/x86_64/stable\n       Subject: ended\n          Date: 2026-12-02 14:10:22 +0000\n"
    );
    let installed = format!(
        "            ID: org.freedesktop.Platform.GL.default\n           Ref: {gl}\n\n        Commit: {old}\n       Subject: before\n          Date: 2026-11-01 10:00:00 +0000\n"
    );
    // Whatever a repaired sysup asks about this runtime, the machine answers it.
    let host = Over {
        fake: &fake,
        real_mark: false,
        output: Box::new(move |call| {
            if !call.to_string().contains(gl) {
                return None;
            }
            let has = |arg: &str| call.args.iter().any(|a| a == arg);
            let remote = has("remote-info");
            Some(Ok(if has("--show-commit") {
                if remote { new.clone() } else { old.clone() }
            } else if has("--show-metadata") {
                "[Runtime]\nname=org.freedesktop.Platform.GL.default\n".to_string()
            } else if remote {
                ended.clone()
            } else {
                installed.clone()
            }))
        }),
    };
    run(&["flatpak".to_string()], &host);
    let updates = updates(&fake);
    assert!(
        !updates.iter().any(|call| call.contains(gl)),
        "the ended runtime went into an update call: {updates:?}"
    );
}

/// Both values of a changed key are shown around their first difference, even when it lies far
/// into the values.
#[test]
fn c6_the_hold_line_must_show_what_differs_when_it_lies_past_the_cut() {
    let long = "xdg-download;".repeat(10);
    let old = format!("[Application]\nname=org.example.App\n[Context]\nfilesystems={long}\n");
    let new = format!("[Application]\nname=org.example.App\n[Context]\nfilesystems={long}home;\n");
    let why = permissions::compare("org.example.App", &old, &new).unwrap_err();
    assert!(why.contains("home;"), "{why}");
}

// ---------------------------------------------------------------------------------------------
// Attacked and held
// ---------------------------------------------------------------------------------------------

#[test]
fn held_server_list_texts_that_are_not_the_one_known_line_are_faults() {
    let good = "Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch";
    assert!(ServerList::parse(format!("{good}\n")).is_ok());
    for text in [
        format!("{good}\r\n"),
        format!("{good}\r"),
        format!("{good}\n\r\n"),
        format!("{good}\n{good}\n"),
        format!("{good}\nInclude = /etc/pacman.d/other\n"),
        format!("{good}\n[options]\n"),
        format!("{good} # the day\n"),
        format!("{good}\t\n"),
        format!("\u{feff}{good}\n"),
        format!("\u{feff}# c\n{good}\n"),
        format!(" # c\n{good}\n"),
        format!("{good}\n\0\n"),
        format!("{good}\0\n"),
        good.replace("Server =", "Server\u{a0}="),
        good.replace("Server", "SERVER"),
        good.replace("Server", "#Server\rServer"),
        good.replace("https", "http"),
        good.replace("2026/11/27", "2026/13/01"),
        good.replace("2026/11/27", "2026/11/31"),
        good.replace("2026/11/27", "2026/00/10"),
        good.replace("2026/11/27", "+026/11/27"),
        good.replace("2026/11/27", "２０２６/11/27"),
        good.replace("2026/11/27", "2026/11/27/"),
        good.replace("2026/11/27", "2026/11/2"),
        good.replace("2026/11/27", "2026-11-27"),
        good.replace("$arch", "$arch/../x"),
        good.replace(
            "archive.archlinux.org",
            "archive.archlinux.org.evil.example",
        ),
        good.replace("/repos/", "/repos/../"),
    ] {
        assert!(ServerList::parse(text.clone()).is_err(), "{text:?}");
    }
}

#[test]
fn held_the_write_changes_the_live_lines_day_and_no_other_byte() {
    for text in [
        "Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch",
        "# Server = https://archive.archlinux.org/repos/2020/01/01/$repo/os/$arch\n\n\t \nServer\t =  https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch\n#Server = https://geo.pkgbuild.com/$repo/os/$arch\n# é ü\n",
    ] {
        let host = FakeHost::new();
        *host.server_list.borrow_mut() = Some(text.to_string());
        assert_eq!(command(&host, "day"), Exit::Done);
        assert_eq!(
            host.server_list.borrow().as_deref(),
            Some(text.replace("2026/11/27", "2026/11/28").as_str())
        );
    }
}

/// What `status` says about Firefox when the remote, the installation and the remotes listing
/// answer so; `status` ends with exit 0 for every hold.
fn firefox_line(remote_info: &str, installed_info: &str, remotes: &str) -> String {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer(&firefox_remote_info_call(), Ok(remote_info));
    host.answer(
        &format!("{F} info --system {FIREFOX_REF}"),
        Ok(installed_info),
    );
    host.answer(
        &format!("{F} remotes --system --columns=name,options"),
        Ok(remotes),
    );
    assert_eq!(command(&host, "status"), Exit::Done);
    assert!(host.log().iter().all(|call| !call.starts_with("sudo")));
    host.said()
        .into_iter()
        .find(|line| line.contains("org.mozilla.firefox"))
        .unwrap_or_default()
}

#[test]
fn held_every_hold_before_a_programs_update_fires_for_odd_texts() {
    let date = "          Date: 2026-12-02 14:10:22 +0000\n";
    let (r, i, s) = (FIREFOX_REMOTE_INFO, FIREFOX_INFO, REMOTES_SYSTEM);
    assert!(r.contains(date) && i.contains(date));
    assert_eq!(
        firefox_line(r, i, s),
        "flatpak: org.mozilla.firefox would update (d057114ba98d -> 1a2b3c4d5e6f), same permissions"
    );
    for line in [
        "   End-of-life: gone\n",
        "End-of-life-rebase: app/org.example.Other/x86_64/stable\n",
        "\t End-of-life-rebase:\n",
        "End-of-life\n",
    ] {
        let said = firefox_line(&r.replace(date, &format!("{line}{date}")), i, s);
        assert!(
            said.starts_with(
                "flatpak: HELD org.mozilla.firefox: the remote marks this program as ended: End-of-life"
            ),
            "{line:?}: {said}"
        );
    }
    for (remote_date, why) in [
        (
            "          Date: 2026-12-02 14:10:21 +0000\n",
            "the remote's build is older than the installed one",
        ),
        (
            "          Date: 2026-12-02 16:10:21 +0200\n",
            "the remote's build is older than the installed one",
        ),
        ("", "sysup cannot read the date"),
        (
            "          Date: 2026-12-02 14:10:22\n",
            "sysup cannot read the date",
        ),
        ("          Date: ?\n", "sysup cannot read the date"),
        (
            "          Date: 2026-12-02 14:10:21 +0000\n          Date: 2099-01-01 00:00:00 +0000\n",
            "sysup cannot read the date",
        ),
    ] {
        let said = firefox_line(&r.replace(date, remote_date), i, s);
        assert!(
            said.starts_with("flatpak: HELD org.mozilla.firefox: ") && said.contains(why),
            "{remote_date:?}: {said}"
        );
    }
    // A publisher's own text (the first line holds the program's name and summary) cannot put a
    // newer date in front of the build's older one.
    let older = r.replace(date, "          Date: 2026-12-02 14:10:21 +0000\n");
    let faked = format!("\nFirefox - fast\n          Date: 2099-01-01 00:00:00 +0000\n{older}");
    assert!(firefox_line(&faked, i, s).contains("sysup cannot read the date"));
    for (remotes, start) in [
        (
            "flathub\tno-gpg-verify\n",
            "flatpak: SKIPPED org.mozilla.firefox: a local build",
        ),
        (
            "flathub\tno-enumerate, no-gpg-verify ,filtered\n",
            "flatpak: SKIPPED org.mozilla.firefox: a local build",
        ),
        (
            "other\n",
            "flatpak: HELD org.mozilla.firefox: flatpak remotes does not list its remote flathub",
        ),
        (
            "",
            "flatpak: HELD org.mozilla.firefox: flatpak remotes does not list its remote flathub",
        ),
        ("flathub-beta\nFlathub\nflathub \tx\n", "flatpak: "),
    ] {
        let mut host = FakeHost::new();
        with_programs(&mut host);
        host.answer(
            &format!("{F} remotes --system --columns=name,options"),
            Ok(remotes),
        );
        let exit = command(&host, "status");
        let said = host.said().join("\n");
        assert!(!said.contains("org.mozilla.firefox would update"), "{said}");
        if start != "flatpak: " {
            assert_eq!(exit, Exit::Done);
            assert!(said.lines().any(|line| line.starts_with(start)), "{said}");
        }
    }
}

#[test]
fn held_permission_texts_a_key_file_reader_reads_differently_are_never_the_same() {
    let app = |body: &str| format!("[Application]\nname=org.example.App\n{body}");
    let base = "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n";
    for new in [
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\nfilesystems=home;\n",
        "[Context]\nsockets=x11;\n#filesystems=home;!~/.ssh;\nfilesystems=home;\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh; \n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\t\n",
        "[Context]\nsockets=x11;\nfilesystems =home;!~/.ssh;\n",
        "[Context]\nsockets=x11;\u{a0}\nfilesystems=home;!~/.ssh;\n",
        "[Context]\nsockets=x11;\u{2028}filesystems=home;!~/.ssh;\n",
        "[Context]\nsockets=x11;\u{85}\nfilesystems=home;!~/.ssh;\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Context ]\ndevices=all;\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Session Bus Policy]\norg.freedesktop.Flatpak=talk\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Extension]\nx=1\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[extension x]\nx=1\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Environment ]\nx=1\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Extra  Data]\nx=1\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[ExtensionOf]\nref=x\n",
        "[Context]\nsockets=x11;\n[Environment]\nfilesystems=home;!~/.ssh;\n",
        "[Context]\nsockets=x11;\n[Extension x]\nfilesystems=home;!~/.ssh;\n",
        "[context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Context]\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Context][Environment]\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Environment]]\nx=1\n",
        "[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Envi[ronment]\nx=1\n",
        "[Context]\nsockets=x11;\nfilesystems=home;\\\n!~/.ssh;\n",
    ] {
        let judged = permissions::compare("org.example.App", &app(base), &app(new));
        assert!(judged.is_err(), "{new:?}");
    }
    // The same for a key file reader: indentation, comments, empty lines, the order of the
    // sections, and changes in sections that grant nothing.
    for new in [
        app("\n# c\n  [Context]\t\n\t sockets=x11;\n\nfilesystems=home;!~/.ssh;"),
        app(
            "[Environment]\nA=b\n[Context]\nsockets=x11;\nfilesystems=home;!~/.ssh;\n[Extension org.example.App.Plugin]\ndirectory=x\n",
        ),
        format!("{base}[Application]\nname=org.example.App\nruntime=x\n"),
    ] {
        let judged = permissions::compare("org.example.App", &app(base), &new);
        assert_eq!(judged, Ok(()), "{new:?}");
    }
}

#[test]
fn held_feed_text_reaches_the_terminal_without_control_characters() {
    // C1 control characters and DEL are legal in XML 1.0.
    let title = "x\u{9b}2J\u{7f}\u{85}y";
    let feeds = [
        rss(&[("Sat, 05 Dec 2026 10:00:00 +0000", title)]),
        rss(&[(
            "Sat, 05\u{9b}2J\u{7f}\npackages: forged Dec 2026 10:00:00 +0000",
            title,
        )]),
        rss(&[("\u{9b}2J\npackages: forged", title)]),
        "<rss><channel><item><title>&x\u{9b};</title></item></channel></rss>".to_string(),
        "<rss><channel><a\u{b7}\u{9b}b></c\u{9b}></channel></rss>".to_string(),
        "<rss><channel><item a\u{9b}='1' a\u{9b}='2'/></channel></rss>".to_string(),
        "<rss xmlns:a='x'><channel><b\u{9b}:item/></channel></rss>".to_string(),
        "\u{9b}2J\npackages: forged".to_string(),
    ];
    for feed in feeds {
        let mut host = FakeHost::new();
        *host.mark.borrow_mut() = None;
        host.feed = Ok(feed.clone());
        for word in ["day", "news", "ack"] {
            command(&host, word);
        }
        let said = host.said().join("\n");
        assert_eq!(loud(&said), Vec::<char>::new(), "{feed:?}: {said:?}");
        assert!(
            !said
                .lines()
                .any(|line| line.starts_with("packages: forged")),
            "{said}"
        );
    }
}

#[test]
fn held_a_command_in_the_news_keeps_its_characters() {
    let html = "<p>Run <code>pacman -Syu  --overwrite &#x27;/usr/lib/*&#x27; &amp;&amp; reboot</code> then:</p><pre><code>mkinitcpio -P\n  bootctl   update &lt;esp&gt;\n</code></pre><p>See <a href=\"https://example.org/a?b=1&amp;c=2\">the wiki</a>.</p>";
    assert_eq!(
        news::plain_text(html),
        "Run `pacman -Syu  --overwrite '/usr/lib/*' && reboot` then:\n\nmkinitcpio -P\n  bootctl   update <esp>\n\nSee the wiki <https://example.org/a?b=1&c=2>."
    );
}

#[test]
fn held_listing_words_that_could_change_a_command_line_are_errors_or_stay_one_argument() {
    for row in [
        "org.a b\tflathub\tsystem\tstable\tx86_64\tabc",
        "org.a\tflat hub\tsystem\tstable\tx86_64\tabc",
        "org.a\tflathub\tsystem\t-y\tx86_64\tabc",
        "org.a\tflathub\tsystem\tstable\t--user\tabc",
        "--system\tflathub\tsystem\tstable\tx86_64\tabc",
        "\tflathub\tsystem\tstable\tx86_64\tabc",
        "org.a\tflathub\tsystem\tstable\tx86_64",
        "org.a\tflathub\tSystem\tstable\tx86_64\tabc",
        "org.a\tflathub\tsystem (extra)\tstable\tx86_64\tabc",
        "org.a\u{a0}b\tflathub\tsystem\tstable\tx86_64\tabc",
        "org.a\tflathub\tsystem\tstable\tx86_64\tabc\textra",
    ] {
        assert!(flatpak::parse_list(Kind::App, row).is_err(), "{row:?}");
    }
    // No shell runs: shell characters stay inside the one argument they came in.
    let rows = flatpak::parse_list(Kind::App, "org.a;reboot\t$(id)\tsystem\t`x`\t|sh\tabc\n");
    let call = flatpak::update_call(&rows.unwrap()[0], &commit("ab"));
    assert_eq!(
        (call.as_root, call.program, call.args.len()),
        (true, "/usr/bin/flatpak", 6)
    );
    assert_eq!(
        call.args.last().map(String::as_str),
        Some("app/org.a;reboot/|sh/`x`")
    );
}

#[test]
fn held_holds_end_with_exit_0_and_faults_with_exit_1() {
    let feed_down = |host: &mut FakeHost| host.feed = Err("HTTP 503".to_string());
    let no_snapshot = |host: &mut FakeHost| host.snapshot = Ok(404);
    let archive_down = |host: &mut FakeHost| host.snapshot = Err("timed out".to_string());
    let empty_feed = |host: &mut FakeHost| {
        host.feed = Ok("<rss><channel></channel></rss>".to_string());
    };
    let unread = |host: &mut FakeHost| *host.mark.borrow_mut() = None;
    let windows = |host: &mut FakeHost| {
        *host.server_list.borrow_mut() = Some(SERVER_LIST.replace('\n', "\r\n"));
    };
    let gone = |host: &mut FakeHost| *host.server_list.borrow_mut() = None;
    type Setting<'a> = &'a dyn Fn(&mut FakeHost);
    let cases: [(Setting, Exit); 7] = [
        (&feed_down, Exit::Done),
        (&no_snapshot, Exit::Done),
        (&archive_down, Exit::Done),
        (&empty_feed, Exit::Done),
        (&unread, Exit::Done),
        (&windows, Exit::Fault),
        (&gone, Exit::Fault),
    ];
    for (n, (set, exit)) in cases.iter().enumerate() {
        let mut host = FakeHost::new();
        set(&mut host);
        assert_eq!(command(&host, "day"), *exit, "case {n}");
        assert_eq!(
            host.server_list
                .borrow()
                .as_deref()
                .map(|t| t.contains("2026/11/27")),
            host.server_list.borrow().as_deref().map(|_| true),
            "case {n}: the day moved"
        );
        assert!(
            host.log().iter().all(|call| !call.starts_with("sudo")),
            "case {n}"
        );
    }
}
