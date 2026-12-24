#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::string_slice
    )
)]

mod aur;
mod child;
mod day;
mod flatpak;
#[cfg(test)]
mod flow_tests;
mod host;
mod news;
mod package;
mod permissions;
mod rebuild;
mod recipe;
mod server_list;

use day::{DayDecision, Hold};
use flatpak::{Installation, Installed, Kind, ProgramDecision, Remotes, RuntimeEnd};
use host::{Call, Host, RealHost, SUDO};
use news::{NewsItem, ReadMark};
use server_list::ServerList;
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::panic;
use std::process::ExitCode;

/// The programs sysup runs as root besides flatpak: they put the new server list in place.
const INSTALL: &str = "/usr/bin/install";
const MV: &str = "/usr/bin/mv";

/// A fault: sysup stops and says why, in words for the owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    pub fn new(text: impl Into<String>) -> Error {
        Error(text.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Text from the network or another program, safe for a terminal: control characters other than
/// newline and tab are dropped, and so are the characters that turn text around or are invisible.
pub fn printable(text: &str) -> String {
    text.chars()
        .filter(|&c| (!c.is_control() || matches!(c, '\n' | '\t')) && !turns_or_hides(c))
        .collect()
}

/// Characters that change the direction of the text after them, or take no room on the screen.
pub(crate) fn turns_or_hides(c: char) -> bool {
    matches!(
        c,
        '\u{61c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

/// Done, nothing to do and held are all 0: a hold must not fail the update run. Ordered so that
/// the highest of several is the one a command ends with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Exit {
    Done = 0,
    Fault = 1,
    Usage = 2,
}

/// `Act` changes the machine; `Look` (for `status`) only says what `Act` would do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Act,
    Look,
}

fn main() -> ExitCode {
    if rustix::process::geteuid().is_root() {
        eprintln!("sysup does not run as root: run it as yourself, it calls sudo where it must");
        return ExitCode::from(Exit::Fault as u8);
    }
    panic::set_hook(Box::new(|info| {
        let place = info
            .location()
            .map(|at| format!(" ({}:{})", at.file(), at.line()))
            .unwrap_or_default();
        let what = printable(info.payload_as_str().unwrap_or("no message")).replace('\n', " ");
        let _ = writeln!(io::stdout().lock(), "sysup stopped on a bug: {what}{place}");
    }));
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().unwrap_or_default())
        .collect();
    ExitCode::from(guarded(|| run(&args, &RealHost::new())) as u8)
}

/// A bug that panics ends as a fault, after the panic hook has said it in one line.
fn guarded(work: impl FnOnce() -> Exit + panic::UnwindSafe) -> Exit {
    panic::catch_unwind(work).unwrap_or(Exit::Fault)
}

pub fn run(args: &[String], host: &impl Host) -> Exit {
    if let [command, rest @ ..] = args
        && command == "package"
    {
        return match package::Request::parse(rest) {
            Some(request) => package::update(host, &request),
            None => usage(host),
        };
    }
    if let [command, rest @ ..] = args
        && command == "aur"
    {
        return match aur::Request::parse(rest) {
            Some(request) => aur::run(host, &request),
            None => usage(host),
        };
    }
    if let [command, rest @ ..] = args
        && command == "rebuild"
    {
        return match rebuild::Request::parse(rest) {
            Some(request) => rebuild::update(host, &request),
            None => usage(host),
        };
    }
    let [command] = args else {
        return usage(host);
    };
    match command.as_str() {
        "day" => day(host),
        "flatpak" => flatpak(host, Mode::Act),
        "status" => status(host),
        "news" => ended(host, "news", news(host)),
        "ack" => ended(host, "news", ack(host)),
        _ => usage(host),
    }
}

fn usage(host: &impl Host) -> Exit {
    host.say(
        "usage: sysup day | flatpak | status | news | ack | package --repo URL --db NAME --keyring FILE PACKAGE… | aur [--latest] PACKAGE… | aur diff PACKAGE | aur accept PACKAGE COMMIT | rebuild --recipe NAME --from PREFIX --manifest FILE APP_ID",
    );
    host.say(
        "day moves the package snapshot day, flatpak updates the Flatpak programs, status shows what both would do, news shows unread Arch news, ack marks it read, package updates packages from a repository pacman does not list, aur updates packages built from an AUR recipe that changed only its version and checksums (seven days after the change, or at once with --latest), aur diff shows a held recipe's change, aur accept confirms a recipe, rebuild builds and installs a Flatpak program made here from its maker's .deb again when its AUR recipe names another .deb, whose address must start with PREFIX",
    );
    Exit::Usage
}

fn ended(host: &impl Host, topic: &str, result: Result<(), Error>) -> Exit {
    match result {
        Ok(()) => Exit::Done,
        Err(e) => fault(host, topic, &e),
    }
}

fn fault(host: &impl Host, topic: &str, e: &Error) -> Exit {
    host.say(&format!("{topic}: error: {e}"));
    Exit::Fault
}

fn day(host: &impl Host) -> Exit {
    let (list, outcome) = match look_at_day(host) {
        Ok(found) => found,
        Err(e) => return fault(host, "packages", &e),
    };
    if let DayDecision::Move { to, .. } = outcome.decision
        && let Err(e) = write_server_list(host, list.text(), &list.with_day(to))
    {
        return fault(host, "packages", &e);
    }
    host.say(&day_line(&outcome.decision, Mode::Act));
    if let Some(note) = note_line(&outcome.waiting) {
        host.say(&note);
    }
    Exit::Done
}

fn status(host: &impl Host) -> Exit {
    let exit = match look_at_day(host) {
        Ok((_, outcome)) => {
            host.say(&day_line(&outcome.decision, Mode::Look));
            if let Some(note) = note_line(&outcome.waiting) {
                host.say(&note);
            }
            let exit = flatpak(host, Mode::Look);
            for line in aur::status_lines(host) {
                host.say(&line);
            }
            exit
        }
        Err(e) => fault(host, "packages", &e),
    };
    // Said whatever came before: a program that was not rebuilt stays in the run's last lines.
    for line in rebuild::status_lines(host) {
        host.say(&line);
    }
    exit
}

/// Reads the server list and the mark, then asks the feed and the archive as far as the rule needs.
fn look_at_day(host: &impl Host) -> Result<(ServerList, day::DayOutcome), Error> {
    let list = ServerList::parse(host.read_file(server_list::PATH)?)?;
    let mark = read_mark(host, "packages");
    let outcome = day::decide(
        list.day(),
        host.today(),
        &mark,
        || read_feed(host),
        |target| day::snapshot_found(host.head(&target.probe_url())),
    );
    Ok((list, outcome))
}

fn read_feed(host: &impl Host) -> Result<Vec<NewsItem>, String> {
    host.get(news::FEED_URL)
        .and_then(|xml| news::parse_feed(&xml))
}

/// What the owner has read. Any content of the mark file reads; a file that cannot be read at
/// all counts as nothing read, and a note says why.
fn read_mark(host: &impl Host, topic: &str) -> ReadMark {
    match host.read_mark() {
        Ok(bytes) => ReadMark::parse(&bytes),
        Err(e) => {
            host.say(&format!("{topic}: note: {e}; it counts as nothing read"));
            ReadMark::default()
        }
    }
}

/// `sudo -v` first, so a password is asked before the check; the file read again must be the text
/// the decision was made on. The new text goes into a second file beside the server list and is
/// read back; only then is it renamed over the server list, which is read back too. Each error
/// says the state of the files.
fn write_server_list(host: &impl Host, old: &str, new: &str) -> Result<(), Error> {
    let (path, second) = (server_list::PATH, server_list::NEW_PATH);
    host.run(&Call::new(SUDO, &["-v"])).map_err(|why| {
        Error::new(format!(
            "`sudo -v` failed ({why}); the server list was not changed"
        ))
    })?;
    let now = host
        .read_file(path)
        .map_err(|e| Error::new(format!("{e}; nothing was written")))?;
    if now != old {
        return Err(Error::new(
            "the server list changed while sysup worked; nothing was written",
        ));
    }
    let install = Call::new(INSTALL, &["-m", "644", "/dev/stdin", second]).with_sudo();
    host.run_with_input(&install, new).map_err(|why| {
        Error::new(format!(
            "`{install}` failed ({why}); {path} was not changed"
        ))
    })?;
    match host.read_file(second) {
        Ok(back) if back == new => {}
        Ok(_) => {
            return Err(Error::new(format!(
                "{second} read back is not what sysup wrote; it was not moved, and {path} was not changed"
            )));
        }
        Err(e) => {
            return Err(Error::new(format!(
                "{e}; nothing was moved, and {path} was not changed"
            )));
        }
    }
    let rename = Call::new(MV, &["-f", "-T", second, path]).with_sudo();
    host.run(&rename).map_err(|why| {
        Error::new(format!(
            "`{rename}` failed ({why}); look at {path} and {second} before pacman runs"
        ))
    })?;
    match host.read_file(path) {
        Ok(back) if back == new => Ok(()),
        Ok(_) => Err(Error::new(format!(
            "{path} read back after the move from {second} is not what sysup wrote; look at it before pacman runs"
        ))),
        Err(e) => Err(Error::new(format!(
            "{e} after the move from {second}; look at {path} before pacman runs"
        ))),
    }
}

fn day_line(decision: &DayDecision, mode: Mode) -> String {
    match decision {
        DayDecision::AlreadyThere { day, target } if day == target => {
            format!("packages: the snapshot day stays {day} (today minus seven)")
        }
        DayDecision::AlreadyThere { day, target } => {
            format!(
                "packages: the snapshot day stays {day} (newer than today minus seven, {target})"
            )
        }
        DayDecision::Move { from, to } => {
            let verb = match mode {
                Mode::Act => "moves",
                Mode::Look => "would move",
            };
            format!("packages: the snapshot day {verb} {from} -> {to}")
        }
        DayDecision::Held { at, why } => format!("packages: HELD at {at}: {}", hold_words(why)),
    }
}

fn hold_words(why: &Hold) -> String {
    match why {
        Hold::UnreadNews { target, items } => {
            let verb = if items.len() == 1 { "reaches" } else { "reach" };
            format!(
                "{} {verb} {target}: {}; read: sysup news; then: sysup ack",
                count(items.len(), "unread Arch news item"),
                item_list(items)
            )
        }
        Hold::FeedDown(why) => format!("Arch's news feed could not be read ({why}); no move today"),
        Hold::SnapshotMissing { day, why } => {
            format!("the archive gives no snapshot for {day} ({why})")
        }
    }
}

/// Unread items that will hold the day once the target reaches them, with the calendar day from
/// which the first one does.
fn note_line(waiting: &[NewsItem]) -> Option<String> {
    let from = waiting
        .iter()
        .filter_map(NewsItem::utc_date)
        .map(day::holds_from)
        .min()?;
    let them = if waiting.len() == 1 {
        "it is"
    } else {
        "they are"
    };
    Some(format!(
        "packages: note: {} ({}); from {from} on the day stops moving until {them} read: sysup news",
        count(waiting.len(), "unread Arch news item"),
        item_list(waiting)
    ))
}

fn item_list(items: &[NewsItem]) -> String {
    let each: Vec<String> = items
        .iter()
        .map(|item| format!("{} \"{}\"", item.date_words(), item.title))
        .collect();
    each.join(", ")
}

pub(crate) fn count(n: usize, noun: &str) -> String {
    match n {
        1 => format!("1 {noun}"),
        n => format!("{n} {noun}s"),
    }
}

#[derive(Default)]
struct Tally {
    updated: usize,
    not_updated: usize,
    up_to_date: usize,
    held: usize,
    skipped: usize,
    failed: usize,
}

fn flatpak(host: &impl Host, mode: Mode) -> Exit {
    let (apps, runtimes, remotes) = match listed(host) {
        Ok(listed) => listed,
        Err(e) => return fault(host, "flatpak", &e),
    };
    // Every runtime is looked at before any update call.
    let looked = (mode == Mode::Act).then(|| look_at_runtimes(host, &runtimes, &remotes));
    let mut tally = Tally::default();
    for app in &apps {
        match flatpak::check(host, app, &remotes) {
            Ok(decision) => program(host, mode, app, decision, &mut tally),
            Err(e) => {
                host.say(&format!("flatpak: error: {}: {e}", app.id));
                tally.failed += 1;
            }
        }
    }
    let (runtimes, runtimes_failed) = match looked {
        Some(looked) => {
            let done = update_runtimes(host, looked);
            (done.words(), done.failed > 0)
        }
        None => (
            format!(
                "{}, updated by: sysup flatpak",
                count(runtimes.len(), "runtime")
            ),
            false,
        ),
    };
    let updated = match mode {
        Mode::Act => "updated",
        Mode::Look => "would update",
    };
    let programs = with_counts(
        count(apps.len(), "program"),
        &[
            (tally.updated, updated),
            (tally.not_updated, "not updated"),
            (tally.up_to_date, "up to date"),
            (tally.held, "held"),
            (tally.skipped, "skipped"),
            (tally.failed, "failed"),
        ],
    );
    host.say(&format!("flatpak: {programs}; {runtimes}"));
    if tally.failed > 0 || runtimes_failed {
        Exit::Fault
    } else {
        Exit::Done
    }
}

/// The programs, the runtimes, and the remotes they come from.
fn listed(host: &impl Host) -> Result<(Vec<Installed>, Vec<Installed>, Remotes), Error> {
    let list = |kind| {
        host.output(&flatpak::list_call(kind))
            .map_err(|why| Error::new(format!("flatpak list failed ({why})")))
            .and_then(|tsv| flatpak::parse_list(kind, &tsv))
    };
    let (apps, runtimes) = (list(Kind::App)?, list(Kind::Runtime)?);
    let remotes = flatpak::read_remotes(host, apps.iter().chain(&runtimes))?;
    Ok((apps, runtimes, remotes))
}

/// `what`, then the counts that are not zero: "5 programs: 1 updated, 2 up to date".
fn with_counts(what: String, counts: &[(usize, &str)]) -> String {
    let parts: Vec<String> = counts
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, words)| format!("{n} {words}"))
        .collect();
    if parts.is_empty() {
        what
    } else {
        format!("{what}: {}", parts.join(", "))
    }
}

fn program(
    host: &impl Host,
    mode: Mode,
    app: &Installed,
    decision: ProgramDecision,
    tally: &mut Tally,
) {
    let id = &app.id;
    match decision {
        ProgramDecision::UpToDate => tally.up_to_date += 1,
        ProgramDecision::Update { installed, commit } => {
            let change = format!("({} -> {})", short(&app.active), short(&commit));
            match mode {
                Mode::Look => {
                    host.say(&format!(
                        "flatpak: {id} would update {change}, same permissions"
                    ));
                    tally.updated += 1;
                }
                Mode::Act => match update(host, app, &installed, &commit) {
                    Ok(AfterUpdate::Updated) => {
                        host.say(&format!("flatpak: {id} updated {change}, same permissions"));
                        tally.updated += 1;
                    }
                    Ok(AfterUpdate::Unchanged) => {
                        host.say(&format!(
                            "flatpak: NOT UPDATED {id}: Flatpak ended without an error but the installed build did not change (masked or pinned?)"
                        ));
                        tally.not_updated += 1;
                    }
                    Err(why) => {
                        host.say(&format!(
                            "flatpak: error: the update of {id} {change} {why}"
                        ));
                        tally.failed += 1;
                    }
                },
            }
        }
        ProgramDecision::Held(why) => {
            host.say(&held_line(app, &why));
            tally.held += 1;
        }
        ProgramDecision::Skipped(why) => {
            host.say(&format!("flatpak: SKIPPED {id}: {why}"));
            tally.skipped += 1;
        }
    }
}

enum AfterUpdate {
    Updated,
    /// Flatpak ended 0 and the installed build is still the one before the call.
    Unchanged,
}

/// Runs the update, then reads the installed commit again: flatpak can end 0 and change nothing.
fn update(
    host: &impl Host,
    app: &Installed,
    installed: &str,
    commit: &str,
) -> Result<AfterUpdate, String> {
    host.run(&flatpak::update_call(app, commit))
        .map_err(|why| format!("failed ({why})"))?;
    let now = flatpak::installed_commit(host, app).map_err(|e| format!("ended 0, but {e}"))?;
    if now == commit {
        Ok(AfterUpdate::Updated)
    } else if now == installed {
        Ok(AfterUpdate::Unchanged)
    } else {
        Err(format!(
            "ended 0, but the installed build is {}, not {}",
            short(&now),
            short(commit)
        ))
    }
}

fn held_line(app: &Installed, why: &str) -> String {
    format!(
        "flatpak: HELD {}: {why}; after a look: {}",
        app.id,
        by_hand(app.installation, &app.id)
    )
}

/// The command the owner runs to take a held update after a look.
fn by_hand(installation: Installation, what: &str) -> String {
    let user = match installation {
        Installation::User => " --user",
        Installation::System => "",
    };
    format!("flatpak update{user} {what}")
}

/// What became of the runtimes, by count.
#[derive(Default)]
struct RuntimesTally {
    total: usize,
    checked: usize,
    left_alone: usize,
    held: usize,
    skipped: usize,
    failed: usize,
}

impl RuntimesTally {
    fn words(&self) -> String {
        let words = count(self.total, "runtime");
        if self.checked == self.total {
            return format!("{words} checked");
        }
        with_counts(
            words,
            &[
                (self.checked, "checked"),
                (self.left_alone, "left alone"),
                (self.held, "held"),
                (self.skipped, "skipped"),
                (self.failed, "failed"),
            ],
        )
    }
}

/// The runtimes that passed their look, in one group per installation and remote.
struct LookedRuntimes<'a> {
    groups: Vec<(Installation, &'a str, Vec<&'a Installed>)>,
    tally: RuntimesTally,
}

/// Groups the runtimes by installation and remote and asks the remote about each one that would
/// be updated. A remote that is not signed is left alone; a runtime the remote marks as replaced
/// by another, or does not describe, stays out of the update.
fn look_at_runtimes<'a>(
    host: &impl Host,
    runtimes: &'a [Installed],
    remotes: &Remotes,
) -> LookedRuntimes<'a> {
    let mut by_remote: BTreeMap<(Installation, &str), Vec<&Installed>> = BTreeMap::new();
    for runtime in runtimes {
        by_remote
            .entry((runtime.installation, runtime.origin.as_str()))
            .or_default()
            .push(runtime);
    }
    let mut looked = LookedRuntimes {
        groups: Vec::new(),
        tally: RuntimesTally {
            total: runtimes.len(),
            ..RuntimesTally::default()
        },
    };
    for ((installation, origin), these) in by_remote {
        let why = match remotes.signed(installation, origin) {
            Some(true) => None,
            Some(false) => Some("its remote is not signed"),
            None => Some("flatpak remotes does not list its remote"),
        };
        if let Some(why) = why {
            host.say(&format!(
                "flatpak: {} from {origin} left alone: {why}",
                count(these.len(), "runtime")
            ));
            looked.tally.left_alone += these.len();
            continue;
        }
        let mut go = Vec::new();
        for runtime in these {
            let r = runtime.full_ref();
            match host.output(&flatpak::runtime_info_call(runtime)) {
                Ok(text) => match flatpak::runtime_end(&text) {
                    RuntimeEnd::Current => go.push(runtime),
                    RuntimeEnd::Ended(line) => {
                        host.say(&format!(
                            "flatpak: note: the remote marks {r} as ended ({line}); it is updated as usual"
                        ));
                        go.push(runtime);
                    }
                    RuntimeEnd::Replaced(line) => {
                        host.say(&format!(
                            "flatpak: HELD {r}: the remote marks it as ended and names a replacement ({line}); after a look: {}",
                            by_hand(installation, &r)
                        ));
                        looked.tally.held += 1;
                    }
                },
                Err(why) => {
                    host.say(&format!(
                        "flatpak: SKIPPED {r}: the remote did not describe it ({why})"
                    ));
                    looked.tally.skipped += 1;
                }
            }
        }
        if !go.is_empty() {
            looked.groups.push((installation, origin, go));
        }
    }
    looked
}

/// Updates the runtimes in one call per installation and remote, so one remote that does not
/// answer fails only its own.
fn update_runtimes(host: &impl Host, looked: LookedRuntimes) -> RuntimesTally {
    let mut tally = looked.tally;
    for (installation, origin, these) in looked.groups {
        match host.run(&flatpak::runtimes_update_call(installation, &these)) {
            Ok(()) => tally.checked += these.len(),
            Err(why) => {
                let which = match installation {
                    Installation::User => "user",
                    Installation::System => "system-wide",
                };
                host.say(&format!(
                    "flatpak: error: the update of the {which} runtimes from {origin} failed ({why})"
                ));
                tally.failed += these.len();
            }
        }
    }
    tally
}

fn short(commit: &str) -> String {
    commit.chars().take(12).collect()
}

/// Prints the unread items, oldest first.
fn news(host: &impl Host) -> Result<(), Error> {
    let mark = read_mark(host, "news");
    let items = read_feed(host)
        .map_err(|why| Error::new(format!("Arch's news feed could not be read ({why})")))?;
    let unread = news::unread(&items, &mark);
    if unread.is_empty() {
        host.say("news: no unread Arch news item");
        return Ok(());
    }
    for item in &unread {
        host.say(&format!(
            "== {}  {}\n{}\n\n{}\n",
            item.date_words(),
            item.title,
            item.link,
            news::plain_text(&item.description)
        ));
    }
    Ok(())
}

/// Marks every item of the feed as read and names each item it newly marks, so nothing is
/// marked unseen.
fn ack(host: &impl Host) -> Result<(), Error> {
    let mark = read_mark(host, "news");
    let items = read_feed(host).map_err(|why| {
        Error::new(format!(
            "Arch's news feed could not be read ({why}); nothing was marked"
        ))
    })?;
    let unread = news::unread(&items, &mark);
    if unread.is_empty() {
        host.say("news: nothing new to mark");
        return Ok(());
    }
    host.write_mark(&ReadMark::render(&items))?;
    for item in &unread {
        let what = format!("{} \"{}\"", item.date_words(), item.title);
        host.say(&if item.id.is_empty() {
            format!("news: cannot be marked as read, it has neither guid nor link: {what}")
        } else {
            format!("news: marked as read: {what}")
        });
    }
    Ok(())
}
