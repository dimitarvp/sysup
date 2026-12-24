//! The commands from start to end, on a made-up machine.

/// The `Host` methods that only `sysup rebuild` calls, handed to the host in the field, for a test
/// host that wraps another one.
macro_rules! rebuild_methods_of {
    ($host:tt) => {
        fn rebuild_clone(&self, app: &str) -> Result<String, Error> {
            self.$host.rebuild_clone(app)
        }
        fn read_rebuild_record(
            &self,
            app: &str,
            record: RebuildRecord,
        ) -> Result<Option<String>, Error> {
            self.$host.read_rebuild_record(app, record)
        }
        fn write_rebuild_record(
            &self,
            app: &str,
            record: RebuildRecord,
            text: Option<&str>,
        ) -> Result<(), Error> {
            self.$host.write_rebuild_record(app, record, text)
        }
        fn recorded_rebuilds(&self) -> Result<Vec<String>, Error> {
            self.$host.recorded_rebuilds()
        }
        fn fresh_sources(
            &self,
            app: &str,
            manifest: &str,
            download: &str,
        ) -> Result<String, Error> {
            self.$host.fresh_sources(app, manifest, download)
        }
        fn remove_sources(&self, app: &str) -> Result<(), String> {
            self.$host.remove_sources(app)
        }
        fn fetch_to(
            &self,
            url: &str,
            path: &str,
            limit: u64,
            time: Duration,
        ) -> Result<u64, FetchFailure> {
            self.$host.fetch_to(url, path, limit, time)
        }
        fn run_logged(
            &self,
            call: &Call,
            folder: &str,
            log: &str,
            limit: Duration,
        ) -> Result<(), LoggedFailure> {
            self.$host.run_logged(call, folder, log, limit)
        }
    };
}

mod aur;
mod package;
mod rebuild;
mod review_a;
mod review_b;
mod review_c;
mod review_package;
mod review_r2;

use crate::host::{
    Call, FetchFailure, Fetched, Host, LoggedFailure, OutputFailure, RealHost, RebuildRecord,
    RecipeRecord,
};
use crate::recipe::Recipe;
use crate::server_list::{NEW_PATH, PATH};
use crate::{Error, Exit, printable, run};
use jiff::Timestamp;
use jiff::civil::{Date, date};
use jiff::tz::{Offset, TimeZone};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The tests that run a real program with a log and a time limit take turns: at its limit such a
/// run ends every child of the test process that is outside its own process group.
pub fn one_logged_program_at_a_time() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The made-up machine's folder for fetched files.
const FETCHED: &str = "/cache/sysup/package";
/// The made-up machine's folder for the AUR recipes' build folders.
const BUILDS: &str = "/cache/sysup/aur";
/// The one program the made-up machine runs for real: git, on recipes in the test's own folder.
const GIT: &str = "/usr/bin/git";

/// The arguments of a call of git, made directly or through `env` with one setting in front.
fn git_args(call: &Call) -> Option<&[String]> {
    match call.args.as_slice() {
        args if call.program == GIT => Some(args),
        [setting, program, args @ ..]
            if call.program == "/usr/bin/env" && setting.contains('=') && program == GIT =>
        {
            Some(args)
        }
        _ => None,
    }
}

/// Runs git for real with no configuration of the machine or the user, the AUR's address taken
/// to `remotes` in the test's folder, and `HOME` in that folder. Error text as the real host
/// gives it.
fn real_git(folder: &Path, args: &[String]) -> Result<String, String> {
    real_git_bytes(folder, args).and_then(|out| {
        String::from_utf8(out).map_err(|_| format!("{GIT} wrote text that is not UTF-8"))
    })
}

/// As `real_git`, with the output as git wrote it.
fn real_git_bytes(folder: &Path, args: &[String]) -> Result<Vec<u8>, String> {
    let out = std::process::Command::new(GIT)
        .args(args)
        .env("LC_ALL", "C")
        .env("HOME", folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_COUNT", "1")
        .env(
            "GIT_CONFIG_KEY_0",
            format!("url.file://{}/remotes/.insteadOf", folder.display()),
        )
        .env("GIT_CONFIG_VALUE_0", "https://aur.archlinux.org/")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.org")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.org")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    if out.status.success() {
        return Ok(out.stdout);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let last = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    Err(printable(&format!("{}: {}", out.status, last.trim())))
}

const SERVER_LIST: &str = include_str!("../tests/fixtures/server_list");
const FEED: &str = include_str!("../tests/fixtures/news_feed.xml");
const APPS: &str = include_str!("../tests/fixtures/flatpak_list_apps.tsv");
const RUNTIMES: &str = include_str!("../tests/fixtures/flatpak_list_runtimes.tsv");
const REMOTES_SYSTEM: &str = include_str!("../tests/fixtures/flatpak_remotes_system.tsv");
const REMOTES_USER: &str = include_str!("../tests/fixtures/flatpak_remotes_user.tsv");
const FIREFOX: &str = include_str!("../tests/fixtures/firefox.metadata");
const FIREFOX_INFO: &str = include_str!("../tests/fixtures/firefox.info");
const FIREFOX_REMOTE_INFO: &str = include_str!("../tests/fixtures/firefox.remote_info");
const TELEGRAM: &str = include_str!("../tests/fixtures/telegram.metadata");
const TELEGRAM_INFO: &str = include_str!("../tests/fixtures/telegram.info");
const TELEGRAM_REMOTE_INFO: &str = include_str!("../tests/fixtures/telegram.remote_info");
const CHROMIUM_REMOTE_INFO: &str = include_str!("../tests/fixtures/ungoogled_chromium.remote_info");
const PLATFORM_20_REMOTE_INFO: &str = include_str!("../tests/fixtures/platform_20.08.remote_info");
const PLATFORM_22_REMOTE_INFO: &str = include_str!("../tests/fixtures/platform_22.08.remote_info");

const READ: &str = "read /etc/pacman.d/mirrorlist";
const READ_NEW: &str = "read /etc/pacman.d/mirrorlist.sysup-new";
const INSTALL_CALL: &str =
    "sudo /usr/bin/install -m 644 /dev/stdin /etc/pacman.d/mirrorlist.sysup-new";
const MOVE_CALL: &str =
    "sudo /usr/bin/mv -f -T /etc/pacman.d/mirrorlist.sysup-new /etc/pacman.d/mirrorlist";

/// The guids of the saved feed's items, newest first, as its text writes them.
fn guids() -> Vec<&'static str> {
    FEED.split("<guid isPermaLink=\"false\">")
        .skip(1)
        .map(|rest| rest.split("</guid>").next().unwrap())
        .collect()
}

/// A mark file that names these items as read.
fn marks(ids: &[&str]) -> String {
    ids.iter().map(|id| format!("{id}\n")).collect()
}

/// Every item of the saved feed read.
fn all_read() -> String {
    marks(&guids())
}

/// Every item of the saved feed read but the newest `n`.
fn all_but_newest(n: usize) -> String {
    marks(&guids()[n..])
}

struct FakeHost {
    today: Date,
    server_list: RefCell<Option<String>>,
    /// The second file beside the server list.
    second: RefCell<Option<String>>,
    /// Another hand writes this server list during sysup's first network request.
    meanwhile: RefCell<Option<String>>,
    mark: RefCell<Option<String>>,
    feed: Result<String, String>,
    snapshot: Result<u16, String>,
    /// Standard output of `output` calls, by the call's words, given in turn; the last one
    /// stays. A call not listed panics.
    answers: RefCell<HashMap<String, Vec<Result<String, String>>>>,
    /// `run` calls that fail, by the call's words.
    failing: Vec<String>,
    /// What the install call puts in the second file, when not the text on its input.
    install_writes: Option<String>,
    /// What the move puts in the server list, when not the second file's text.
    move_writes: Option<String>,
    /// Every read of a file, call, request and write, in order.
    log: RefCell<Vec<String>>,
    said: RefCell<Vec<String>>,
    /// The bodies of `fetch` answers, by URL; an error is no answer. A URL not listed panics.
    bodies: HashMap<String, Result<Vec<u8>, String>>,
    /// Why the folder for fetched files cannot take a file, when it cannot.
    store_fails: Option<String>,
    /// Why the repository's certificate is not accepted, when it is not.
    certificate_fails: Option<String>,
    /// The fetched files that cannot be removed, by name.
    remove_fails: Vec<String>,
    /// The files in the folder for fetched files, by name.
    fetched: RefCell<BTreeMap<String, Vec<u8>>>,
    /// The answers of `get` for addresses other than the feed's, by address.
    pages: HashMap<String, Result<String, String>>,
    /// The test's own folder: the recipes' clones and the stand-in for the AUR's repositories
    /// (`remotes`) live there, and git runs there for real. None: no git call is expected.
    recipes: Option<PathBuf>,
    /// What is recorded for each recipe.
    records: RefCell<BTreeMap<(String, RecipeRecord), String>>,
    /// The build folders and the files put into them, by recipe.
    builds: RefCell<BTreeMap<String, Recipe>>,
    /// The files of every build folder made, in order: they stay after the folder is removed.
    built: RefCell<Vec<Recipe>>,
    /// Why a build folder cannot be removed, when it cannot.
    build_folder_stays: Option<String>,
    /// The real host inside the test's own folder: `sysup rebuild`'s clones, records and source
    /// folders are real files. None: this test expects no `sysup rebuild` run.
    rebuilds: Option<RealHost>,
    /// The shell script that runs, with a real log, in place of flatpak-builder.
    builder: String,
    /// A time limit that takes the place of the one sysup gives flatpak-builder.
    builder_limit: Option<Duration>,
    /// The file `fetch_to` fetches is longer than its limit.
    fetched_past_limit: bool,
    /// Why the source folder of a rebuild cannot be removed, when it cannot.
    sources_stay: Option<String>,
}

impl FakeHost {
    /// Today 2026-12-05 (target 2026/11/28, a day after the saved server list) at +02:00, all news
    /// read, the snapshot there.
    fn new() -> FakeHost {
        FakeHost {
            today: date(2026, 12, 5),
            server_list: RefCell::new(Some(SERVER_LIST.to_string())),
            second: RefCell::new(None),
            meanwhile: RefCell::new(None),
            mark: RefCell::new(Some(all_read())),
            feed: Ok(FEED.to_string()),
            snapshot: Ok(200),
            answers: RefCell::new(HashMap::new()),
            failing: Vec::new(),
            install_writes: None,
            move_writes: None,
            log: RefCell::new(Vec::new()),
            said: RefCell::new(Vec::new()),
            bodies: HashMap::new(),
            store_fails: None,
            certificate_fails: None,
            remove_fails: Vec::new(),
            fetched: RefCell::new(BTreeMap::new()),
            pages: HashMap::new(),
            recipes: None,
            records: RefCell::new(BTreeMap::new()),
            builds: RefCell::new(BTreeMap::new()),
            built: RefCell::new(Vec::new()),
            build_folder_stays: None,
            rebuilds: None,
            builder: "echo 'Pruning cache'".to_string(),
            builder_limit: None,
            fetched_past_limit: false,
            sources_stay: None,
        }
    }

    fn rebuilds(&self) -> &RealHost {
        self.rebuilds
            .as_ref()
            .expect("this test made no folder for rebuilds, so it expects no rebuild")
    }

    /// The test's own folder for recipes.
    fn recipes(&self) -> &Path {
        self.recipes
            .as_deref()
            .expect("this test made no folder for recipes, so it expects no git call")
    }

    fn record(&self, name: &str, record: RecipeRecord) -> Option<String> {
        self.records
            .borrow()
            .get(&(name.to_string(), record))
            .cloned()
    }

    /// The call answers `out` from now on.
    fn answer(&mut self, call: &str, out: Result<&str, &str>) {
        self.answer_in_turn(call, &[out]);
    }

    /// The call answers each of `outs` in turn, then the last one again.
    fn answer_in_turn(&mut self, call: &str, outs: &[Result<&str, &str>]) {
        let outs = outs
            .iter()
            .map(|out| out.map(str::to_string).map_err(str::to_string))
            .collect();
        self.answers.borrow_mut().insert(call.to_string(), outs);
    }

    fn log(&self) -> Vec<String> {
        self.log.borrow().clone()
    }

    fn said(&self) -> Vec<String> {
        self.said.borrow().clone()
    }

    fn note(&self, what: String) {
        self.log.borrow_mut().push(what);
    }

    fn other_hand(&self) {
        if let Some(text) = self.meanwhile.borrow_mut().take() {
            *self.server_list.borrow_mut() = Some(text);
        }
    }
}

impl Host for FakeHost {
    fn today(&self) -> Date {
        self.today
    }

    /// Noon UTC of today: 14:00 at the made-up +02:00.
    fn now(&self) -> Timestamp {
        TimeZone::UTC
            .to_timestamp(self.today.at(12, 0, 0, 0))
            .unwrap()
    }

    fn say(&self, text: &str) {
        self.said.borrow_mut().push(text.to_string());
    }

    fn read_file(&self, path: &str) -> Result<String, Error> {
        self.note(format!("read {path}"));
        let file = match path {
            PATH => &self.server_list,
            NEW_PATH => &self.second,
            _ => panic!("sysup reads no file {path}"),
        };
        file.borrow()
            .clone()
            .ok_or_else(|| Error::new(format!("the file {path} is missing")))
    }

    fn read_mark(&self) -> Result<Vec<u8>, Error> {
        Ok(self.mark.borrow().clone().unwrap_or_default().into_bytes())
    }

    fn write_mark(&self, text: &str) -> Result<(), Error> {
        self.note(format!("write_mark {text:?}"));
        *self.mark.borrow_mut() = Some(text.to_string());
        Ok(())
    }

    fn get(&self, url: &str) -> Result<String, String> {
        self.note(format!("GET {url}"));
        if let Some(page) = self.pages.get(url) {
            return page.clone();
        }
        self.other_hand();
        self.feed.clone()
    }

    fn head(&self, url: &str) -> Result<u16, String> {
        self.note(format!("HEAD {url}"));
        self.other_hand();
        self.snapshot.clone()
    }

    /// Error text comes cleaned, as the real host gives it.
    fn output(&self, call: &Call) -> Result<String, String> {
        let words = call.to_string();
        self.note(words.clone());
        if let Some(args) = git_args(call) {
            return real_git(self.recipes(), args);
        }
        let mut answers = self.answers.borrow_mut();
        let Some(outs) = answers.get_mut(&words) else {
            panic!("no answer for: {words}");
        };
        let out = if outs.len() > 1 {
            outs.remove(0)
        } else {
            outs[0].clone()
        };
        out.map_err(|why| printable(&why))
    }

    /// The answer of `output`, more than the limit when it is longer; git's output that is not
    /// UTF-8 text is told apart, as the real host does.
    fn output_up_to(&self, call: &Call, limit: u64) -> Result<String, OutputFailure> {
        let out = match git_args(call) {
            Some(args) => {
                self.note(call.to_string());
                real_git_bytes(self.recipes(), args).map_err(OutputFailure::ProgramFailed)?
            }
            None => self
                .output(call)
                .map_err(OutputFailure::ProgramFailed)?
                .into_bytes(),
        };
        if out.len() as u64 > limit {
            return Err(OutputFailure::MoreThanLimit);
        }
        String::from_utf8(out).map_err(|_| {
            OutputFailure::NotText(format!("{} wrote text that is not UTF-8", call.program))
        })
    }

    fn run(&self, call: &Call) -> Result<(), String> {
        let words = call.to_string();
        self.note(words.clone());
        if self.failing.contains(&words) {
            return Err("exit status: 1".to_string());
        }
        if words == MOVE_CALL {
            let moved = self.second.borrow_mut().take();
            *self.server_list.borrow_mut() = self.move_writes.clone().or(moved);
        }
        Ok(())
    }

    fn run_with_input(&self, call: &Call, input: &str) -> Result<(), String> {
        let words = call.to_string();
        self.note(format!("{words} <<< {input:?}"));
        if self.failing.contains(&words) {
            return Err("exit status: 1".to_string());
        }
        if words == INSTALL_CALL {
            let written = self.install_writes.as_deref().unwrap_or(input);
            *self.second.borrow_mut() = Some(written.to_string());
        }
        Ok(())
    }

    fn time_zone(&self) -> TimeZone {
        TimeZone::fixed(Offset::constant(2))
    }

    fn fetch(&self, url: &str, name: &str, limit: u64) -> Result<Fetched, FetchFailure> {
        self.note(format!("fetch {url} -> {name}"));
        if let Some(why) = &self.store_fails {
            return Err(FetchFailure::NotStored(why.clone()));
        }
        if let Some(why) = &self.certificate_fails {
            return Err(FetchFailure::CertificateNotAccepted(why.clone()));
        }
        let Some(body) = self.bodies.get(url) else {
            panic!("no answer for: {url}");
        };
        let body = body.clone().map_err(FetchFailure::NoAnswer)?;
        let kept: Vec<u8> = body.into_iter().take(limit as usize + 1).collect();
        let size = kept.len() as u64;
        self.fetched.borrow_mut().insert(name.to_string(), kept);
        Ok(Fetched {
            path: format!("{FETCHED}/{name}"),
            size,
        })
    }

    fn remove_fetched(&self, name: &str) -> Result<(), String> {
        self.note(format!("remove {name}"));
        if self.remove_fails.iter().any(|n| n == name) {
            return Err(format!(
                "could not remove {FETCHED}/{name} (Permission denied)"
            ));
        }
        self.fetched.borrow_mut().remove(name);
        Ok(())
    }

    fn recipe_clone(&self, name: &str) -> Result<String, Error> {
        let folder = self.recipes().join("state").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        Ok(folder.join("recipe.git").to_str().unwrap().to_string())
    }

    fn read_recipe_record(
        &self,
        name: &str,
        record: RecipeRecord,
    ) -> Result<Option<String>, Error> {
        Ok(self.record(name, record))
    }

    fn write_recipe_record(
        &self,
        name: &str,
        record: RecipeRecord,
        text: Option<&str>,
    ) -> Result<(), Error> {
        let key = (name.to_string(), record);
        let mut records = self.records.borrow_mut();
        match text {
            Some(text) => records.insert(key, text.to_string()),
            None => records.remove(&key),
        };
        Ok(())
    }

    fn recorded_recipes(&self) -> Result<Vec<String>, Error> {
        let mut names: Vec<String> = self
            .records
            .borrow()
            .keys()
            .map(|(name, _)| name.clone())
            .collect();
        names.dedup();
        Ok(names)
    }

    fn fresh_build_folder(&self, name: &str, files: &Recipe) -> Result<String, Error> {
        let names: Vec<&str> = files.keys().map(String::as_str).collect();
        self.note(format!("fresh build folder {name}: {}", names.join(" ")));
        self.builds
            .borrow_mut()
            .insert(name.to_string(), files.clone());
        self.built.borrow_mut().push(files.clone());
        Ok(format!("{BUILDS}/{name}"))
    }

    fn remove_build_folder(&self, name: &str) -> Result<(), String> {
        self.note(format!("remove build folder {name}"));
        if let Some(why) = &self.build_folder_stays {
            return Err(why.clone());
        }
        self.builds.borrow_mut().remove(name);
        Ok(())
    }

    fn rebuild_clone(&self, app: &str) -> Result<String, Error> {
        self.rebuilds().rebuild_clone(app)
    }

    fn read_rebuild_record(
        &self,
        app: &str,
        record: RebuildRecord,
    ) -> Result<Option<String>, Error> {
        self.rebuilds().read_rebuild_record(app, record)
    }

    fn write_rebuild_record(
        &self,
        app: &str,
        record: RebuildRecord,
        text: Option<&str>,
    ) -> Result<(), Error> {
        self.rebuilds().write_rebuild_record(app, record, text)
    }

    fn recorded_rebuilds(&self) -> Result<Vec<String>, Error> {
        match &self.rebuilds {
            Some(real) => real.recorded_rebuilds(),
            None => Ok(Vec::new()),
        }
    }

    fn fresh_sources(&self, app: &str, manifest: &str, download: &str) -> Result<String, Error> {
        self.note(format!("fresh sources {app} from {manifest}"));
        self.rebuilds().fresh_sources(app, manifest, download)
    }

    fn remove_sources(&self, app: &str) -> Result<(), String> {
        self.note(format!("remove sources {app}"));
        match &self.sources_stay {
            Some(why) => Err(why.clone()),
            None => self.rebuilds().remove_sources(app),
        }
    }

    /// The answers of `fetch`, stored in a real file.
    fn fetch_to(
        &self,
        url: &str,
        path: &str,
        limit: u64,
        time: Duration,
    ) -> Result<u64, FetchFailure> {
        self.note(format!(
            "fetch {url} -> {path}, at most {limit} bytes in {time:?}"
        ));
        if let Some(why) = &self.store_fails {
            return Err(FetchFailure::NotStored(why.clone()));
        }
        if let Some(why) = &self.certificate_fails {
            return Err(FetchFailure::CertificateNotAccepted(why.clone()));
        }
        let Some(body) = self.bodies.get(url) else {
            panic!("no answer for: {url}");
        };
        let body = body.clone().map_err(FetchFailure::NoAnswer)?;
        std::fs::write(path, &body).unwrap();
        Ok(if self.fetched_past_limit {
            limit + 1
        } else {
            body.len() as u64
        })
    }

    /// Runs the stand-in script for real, in the folder, with the log and the limit.
    fn run_logged(
        &self,
        call: &Call,
        folder: &str,
        log: &str,
        limit: Duration,
    ) -> Result<(), LoggedFailure> {
        self.note(format!("in {folder}: {call} >{log}, at most {limit:?}"));
        let _turn = one_logged_program_at_a_time();
        let script = Call::new("/bin/sh", &["-c", &self.builder]);
        let limit = self.builder_limit.unwrap_or(limit);
        self.rebuilds().run_logged(&script, folder, log, limit)
    }
}

fn command(host: &FakeHost, word: &str) -> Exit {
    run(&[word.to_string()], host)
}

const F: &str = "/usr/bin/flatpak";
const COLUMNS: &str = "--columns=application,origin,installation,branch,arch,active";
const FIREFOX_REF: &str = "app/org.mozilla.firefox/x86_64/stable";
const FIREFOX_OLD: &str = "d057114ba98de1ba7b319e014134e7b732ba75986589a1c96a882f00b791d172";
const TELEGRAM_OLD: &str = "fb5b53c756006d991e343322553e9f58b8bc1dbdd2cd67ff69acef4aa4e7d651";
const SLACK: &str = "68a211b985adcf958a4763e3110349ab373c53dd641d944cd77728f36a8a3961";
const ELECTRON: &str = "cd83a25d32aef701b5cb2f546350598fdd08540f0f884717f6f4baa476d292f1";

fn commit(start: &str) -> String {
    format!("{start}{}", "0".repeat(64 - start.len()))
}

fn firefox_remote_info_call() -> String {
    format!(
        "{F} remote-info --system --commit={} flathub {FIREFOX_REF}",
        commit("1a2b3c4d5e6f")
    )
}

/// The full refs of the saved runtime listing, in its order.
fn runtime_refs() -> Vec<String> {
    RUNTIMES
        .lines()
        .map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            format!("runtime/{}/{}/{}", f[0], f[4], f[3])
        })
        .collect()
}

/// The call that asks the remote about one system-wide runtime from flathub.
fn runtime_info_call(r: &str) -> String {
    format!("{F} remote-info --system flathub {r}")
}

/// A real remote description of a runtime that has not ended: Flathub's text of an ended one
/// without its end-of-life line.
fn current_runtime_info() -> String {
    PLATFORM_22_REMOTE_INFO
        .lines()
        .filter(|line| !line.contains("End-of-life"))
        .map(|line| format!("{line}\n"))
        .collect()
}

/// Firefox: a new build, same permissions; Telegram: one that adds x11; Slack, Electron: up to
/// date; the local build: a new build from a remote that is not signed; every runtime current.
fn with_programs(host: &mut FakeHost) {
    let firefox_new = commit("1a2b3c4d5e6f");
    let telegram_new = commit("9f8e7d6c5b4a");
    let telegram_more = TELEGRAM.replace("sockets=fallback-x11;", "sockets=x11;fallback-x11;");
    let firefox = format!("flathub {FIREFOX_REF}");
    let telegram_ref = "app/org.telegram.desktop/x86_64/stable";
    let telegram = format!("flathub {telegram_ref}");
    let local = "app/org.example.LocalBuild/x86_64/master";
    host.answer(&format!("{F} list --app {COLUMNS}"), Ok(APPS));
    host.answer(&format!("{F} list --runtime {COLUMNS}"), Ok(RUNTIMES));
    host.answer(
        &format!("{F} remotes --user --columns=name,options"),
        Ok(REMOTES_USER),
    );
    host.answer(
        &format!("{F} remotes --system --columns=name,options"),
        Ok(REMOTES_SYSTEM),
    );
    let current = current_runtime_info();
    for r in runtime_refs() {
        host.answer(&runtime_info_call(&r), Ok(&current));
    }
    host.answer(
        &format!("{F} remote-info --user --show-commit local-origin {local}"),
        Ok(&commit("abcdef012345")),
    );
    host.answer(
        &format!("{F} info --user --show-commit {local}"),
        Ok(&commit("0123456789ab")),
    );
    for (name, commit) in [
        ("com.slack.Slack/x86_64/stable", SLACK),
        ("org.electronjs.Electron2.BaseApp/x86_64/25.08", ELECTRON),
    ] {
        host.answer(
            &format!("{F} remote-info --system --show-commit flathub app/{name}"),
            Ok(commit),
        );
        host.answer(
            &format!("{F} info --system --show-commit app/{name}"),
            Ok(commit),
        );
    }
    host.answer(
        &format!("{F} remote-info --system --show-commit {firefox}"),
        Ok(&firefox_new),
    );
    host.answer_in_turn(
        &format!("{F} info --system --show-commit {FIREFOX_REF}"),
        &[Ok(FIREFOX_OLD), Ok(&firefox_new)],
    );
    host.answer(&firefox_remote_info_call(), Ok(FIREFOX_REMOTE_INFO));
    host.answer(
        &format!("{F} info --system {FIREFOX_REF}"),
        Ok(FIREFOX_INFO),
    );
    host.answer(
        &format!("{F} info --system --show-metadata {FIREFOX_REF}"),
        Ok(FIREFOX),
    );
    host.answer(
        &format!("{F} remote-info --system --show-metadata --commit={firefox_new} {firefox}"),
        Ok(FIREFOX),
    );
    host.answer(
        &format!("{F} remote-info --system --show-commit {telegram}"),
        Ok(&telegram_new),
    );
    host.answer(
        &format!("{F} info --system --show-commit {telegram_ref}"),
        Ok(TELEGRAM_OLD),
    );
    host.answer(
        &format!("{F} remote-info --system --commit={telegram_new} {telegram}"),
        Ok(TELEGRAM_REMOTE_INFO),
    );
    host.answer(
        &format!("{F} info --system {telegram_ref}"),
        Ok(TELEGRAM_INFO),
    );
    host.answer(
        &format!("{F} info --system --show-metadata {telegram_ref}"),
        Ok(TELEGRAM),
    );
    host.answer(
        &format!("{F} remote-info --system --show-metadata --commit={telegram_new} {telegram}"),
        Ok(&telegram_more),
    );
}

const LOCAL_SKIPPED: &str =
    "flatpak: SKIPPED org.example.LocalBuild: a local build: its remote local-origin is not signed";
const TELEGRAM_HELD: &str = "flatpak: HELD org.telegram.desktop: the new build's permissions differ: [Context] sockets: was \"fallback-x11;pulseaudio;wayland;\" now \"x11;fallback-x11;pulseaudio;wayland;\"; after a look: flatpak update org.telegram.desktop";

fn firefox_update_call() -> String {
    format!(
        "sudo /usr/bin/flatpak update -y --noninteractive --system --commit={} {FIREFOX_REF}",
        commit("1a2b3c4d5e6f")
    )
}

/// The one update call for the saved runtimes, without those in `left_out`.
fn runtimes_update_call_without(left_out: &[&str]) -> String {
    let refs: Vec<String> = runtime_refs()
        .into_iter()
        .filter(|r| !left_out.contains(&r.as_str()))
        .collect();
    format!(
        "sudo /usr/bin/flatpak update -y --noninteractive --system {}",
        refs.join(" ")
    )
}

fn runtimes_update_call() -> String {
    runtimes_update_call_without(&[])
}

/// The update calls the run made, in order.
fn updates(host: &FakeHost) -> Vec<String> {
    host.log()
        .into_iter()
        .filter(|c| c.contains(" update "))
        .collect()
}

#[test]
fn day_writes_a_second_file_reads_it_back_then_moves_it_over_the_server_list() {
    let host = FakeHost::new();
    assert_eq!(command(&host, "day"), Exit::Done);
    let new = SERVER_LIST.replace("/2026/11/27/", "/2026/11/28/");
    assert_eq!(
        host.log(),
        [
            READ.to_string(),
            "GET https://archlinux.org/feeds/news/".to_string(),
            "HEAD https://archive.archlinux.org/repos/2026/11/28/core/os/x86_64/core.db"
                .to_string(),
            "sudo -v".to_string(),
            READ.to_string(),
            format!("{INSTALL_CALL} <<< {new:?}"),
            READ_NEW.to_string(),
            MOVE_CALL.to_string(),
            READ.to_string(),
        ]
    );
    assert_eq!(host.server_list.borrow().as_deref(), Some(new.as_str()));
    assert_eq!(*host.second.borrow(), None);
    assert_eq!(
        host.said(),
        ["packages: the snapshot day moves 2026/11/27 -> 2026/11/28"]
    );
}

#[test]
fn a_second_file_left_by_an_earlier_run_is_overwritten() {
    let host = FakeHost::new();
    *host.second.borrow_mut() = Some("Server = https://archive.archlinux.org/re".to_string());
    assert_eq!(command(&host, "day"), Exit::Done);
    let new = SERVER_LIST.replace("/2026/11/27/", "/2026/11/28/");
    assert_eq!(host.server_list.borrow().as_deref(), Some(new.as_str()));
}

#[test]
fn a_server_list_changed_meanwhile_ends_with_exit_1_and_nothing_written() {
    let host = FakeHost::new();
    let by_hand = SERVER_LIST.replace("2026/11/27", "2026/11/30");
    *host.meanwhile.borrow_mut() = Some(by_hand.clone());
    assert_eq!(command(&host, "day"), Exit::Fault);
    assert_eq!(
        host.said(),
        ["packages: error: the server list changed while sysup worked; nothing was written"]
    );
    assert_eq!(host.server_list.borrow().as_deref(), Some(by_hand.as_str()));
    assert_eq!(host.log().last().map(String::as_str), Some(READ));
}

#[test]
fn day_without_sudo_writes_nothing_and_ends_with_exit_1() {
    let mut host = FakeHost::new();
    host.failing.push("sudo -v".to_string());
    assert_eq!(command(&host, "day"), Exit::Fault);
    assert_eq!(
        host.said(),
        ["packages: error: `sudo -v` failed (exit status: 1); the server list was not changed"]
    );
    assert_eq!(host.log().last().map(String::as_str), Some("sudo -v"));
    assert_eq!(host.server_list.borrow().as_deref(), Some(SERVER_LIST));
}

#[test]
fn day_stops_with_exit_1_when_the_install_call_fails() {
    let mut host = FakeHost::new();
    host.failing.push(INSTALL_CALL.to_string());
    assert_eq!(command(&host, "day"), Exit::Fault);
    assert_eq!(host.server_list.borrow().as_deref(), Some(SERVER_LIST));
    assert_eq!(
        host.said(),
        [format!(
            "packages: error: `{INSTALL_CALL}` failed (exit status: 1); /etc/pacman.d/mirrorlist was not changed"
        )]
    );
    assert!(!host.log().contains(&MOVE_CALL.to_string()));
}

#[test]
fn a_second_file_that_reads_back_wrong_is_not_moved() {
    let mut host = FakeHost::new();
    host.install_writes = Some("Server = https://archive.archlinux.org/re".to_string());
    assert_eq!(command(&host, "day"), Exit::Fault);
    assert_eq!(
        host.said(),
        [
            "packages: error: /etc/pacman.d/mirrorlist.sysup-new read back is not what sysup wrote; it was not moved, and /etc/pacman.d/mirrorlist was not changed"
        ]
    );
    assert_eq!(host.server_list.borrow().as_deref(), Some(SERVER_LIST));
    assert_eq!(host.log().last().map(String::as_str), Some(READ_NEW));
}

#[test]
fn a_failed_move_names_both_files() {
    let mut host = FakeHost::new();
    host.failing.push(MOVE_CALL.to_string());
    assert_eq!(command(&host, "day"), Exit::Fault);
    assert_eq!(
        host.said(),
        [format!(
            "packages: error: `{MOVE_CALL}` failed (exit status: 1); look at /etc/pacman.d/mirrorlist and /etc/pacman.d/mirrorlist.sysup-new before pacman runs"
        )]
    );
}

#[test]
fn day_stops_with_exit_1_when_the_read_back_after_the_move_differs() {
    let mut host = FakeHost::new();
    host.move_writes = Some("Server = https://archive.archlinux.org/re".to_string());
    assert_eq!(command(&host, "day"), Exit::Fault);
    assert_eq!(
        host.said(),
        [
            "packages: error: /etc/pacman.d/mirrorlist read back after the move from /etc/pacman.d/mirrorlist.sysup-new is not what sysup wrote; look at it before pacman runs"
        ]
    );
}

#[test]
fn a_held_day_writes_nothing_and_ends_with_exit_0() {
    let host = FakeHost::new();
    *host.mark.borrow_mut() = Some(all_but_newest(1));
    assert_eq!(command(&host, "day"), Exit::Done);
    assert_eq!(
        host.said(),
        [
            "packages: HELD at 2026/11/27: 1 unread Arch news item reaches 2026/11/28: 2026-10-21 \"Update to php ≥ 8.5.12 and/or php-legacy ≥ 8.3.36 to prevent remote code execution\"; read: sysup news; then: sysup ack"
        ]
    );
    assert_eq!(host.log(), [READ, "GET https://archlinux.org/feeds/news/"]);
    assert_eq!(host.server_list.borrow().as_deref(), Some(SERVER_LIST));
}

#[test]
fn a_day_an_item_does_not_reach_yet_moves_and_names_the_first_day_it_holds() {
    let mut host = FakeHost::new();
    host.today = date(2026, 10, 25);
    *host.server_list.borrow_mut() = Some(SERVER_LIST.replace("2026/11/27", "2026/10/17"));
    *host.mark.borrow_mut() = Some(all_but_newest(1));
    assert_eq!(command(&host, "day"), Exit::Done);
    assert_eq!(
        host.said(),
        [
            "packages: the snapshot day moves 2026/10/17 -> 2026/10/18",
            "packages: note: 1 unread Arch news item (2026-10-21 \"Update to php ≥ 8.5.12 and/or php-legacy ≥ 8.3.36 to prevent remote code execution\"); from 2026-10-26 on the day stops moving until it is read: sysup news"
        ]
    );
}

#[test]
fn a_mark_file_with_nothing_usable_counts_as_nothing_read_and_holds_the_day() {
    for mark in [
        "",
        "2026-10-21T13:58:42Z\n",
        "2099-01-01T00:00:00Z\n",
        "\n\n",
    ] {
        let host = FakeHost::new();
        *host.mark.borrow_mut() = Some(mark.to_string());
        assert_eq!(command(&host, "day"), Exit::Done);
        let said = host.said();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].starts_with(
                "packages: HELD at 2026/11/27: 10 unread Arch news items reach 2026/11/28: "
            ),
            "{said:?}"
        );
        assert_eq!(host.server_list.borrow().as_deref(), Some(SERVER_LIST));
    }
}

#[test]
fn ack_after_a_mark_file_with_nothing_usable_names_every_item() {
    let host = FakeHost::new();
    *host.mark.borrow_mut() = Some("2099-01-01T00:00:00Z\n".to_string());
    assert_eq!(command(&host, "ack"), Exit::Done);
    assert_eq!(host.mark.borrow().as_deref(), Some(all_read().as_str()));
    assert_eq!(host.said().len(), 10);
}

#[test]
fn an_item_whose_date_cannot_be_read_holds_every_day_and_is_shown_and_marked() {
    let mut host = FakeHost::new();
    let odd = FEED.replacen(
        "Wed, 21 Oct 2026 13:58:42 +0000",
        "Tue, 21 Oct 2026 13:58:42 +0000",
        1,
    );
    assert_ne!(odd, FEED);
    host.feed = Ok(odd);
    *host.mark.borrow_mut() = Some(all_but_newest(1));
    host.today = date(2026, 1, 1);
    *host.server_list.borrow_mut() = Some(SERVER_LIST.replace("2026/11/27", "2025/01/01"));
    let php =
        "\"Update to php ≥ 8.5.12 and/or php-legacy ≥ 8.3.36 to prevent remote code execution\"";
    assert_eq!(command(&host, "day"), Exit::Done);
    assert_eq!(
        host.said(),
        [format!(
            "packages: HELD at 2025/01/01: 1 unread Arch news item reaches 2025/12/25: date not readable {php}; read: sysup news; then: sysup ack"
        )]
    );
    host.said.borrow_mut().clear();
    assert_eq!(command(&host, "news"), Exit::Done);
    assert!(
        host.said()[0].starts_with("== date not readable  Update to php"),
        "{:?}",
        host.said()
    );
    host.said.borrow_mut().clear();
    assert_eq!(command(&host, "ack"), Exit::Done);
    assert_eq!(
        host.said(),
        [format!("news: marked as read: date not readable {php}")]
    );
    assert_eq!(host.mark.borrow().as_deref(), Some(all_read().as_str()));
}

#[test]
fn an_item_without_guid_and_link_cannot_be_marked_and_ack_says_so() {
    let mut host = FakeHost::new();
    *host.mark.borrow_mut() = None;
    host.feed = Ok("<rss><channel>\
        <item><title>a</title><link>https://archlinux.org/news/a/</link><pubDate>Wed, 21 Oct 2026 13:58:42 +0000</pubDate></item>\
        <item><title>b</title><pubDate>Wed, 21 Oct 2026 13:00:00 +0000</pubDate></item>\
        </channel></rss>"
        .to_string());
    assert_eq!(command(&host, "ack"), Exit::Done);
    assert_eq!(
        host.said(),
        [
            "news: cannot be marked as read, it has neither guid nor link: 2026-10-21 \"b\"",
            "news: marked as read: 2026-10-21 \"a\"",
        ]
    );
    assert_eq!(
        host.mark.borrow().as_deref(),
        Some("https://archlinux.org/news/a/\n")
    );
}

#[test]
fn a_mark_file_that_cannot_be_read_counts_as_nothing_read_with_a_note() {
    struct Unreadable(FakeHost);
    impl Host for Unreadable {
        fn today(&self) -> Date {
            self.0.today()
        }
        fn now(&self) -> Timestamp {
            self.0.now()
        }
        fn say(&self, text: &str) {
            self.0.say(text)
        }
        fn read_file(&self, path: &str) -> Result<String, Error> {
            self.0.read_file(path)
        }
        fn read_mark(&self) -> Result<Vec<u8>, Error> {
            Err(Error::new(
                "could not read /state/sysup/news_seen (Is a directory (os error 21))",
            ))
        }
        fn write_mark(&self, text: &str) -> Result<(), Error> {
            self.0.write_mark(text)
        }
        fn get(&self, url: &str) -> Result<String, String> {
            self.0.get(url)
        }
        fn head(&self, url: &str) -> Result<u16, String> {
            self.0.head(url)
        }
        fn output(&self, call: &Call) -> Result<String, String> {
            self.0.output(call)
        }
        fn output_up_to(&self, call: &Call, limit: u64) -> Result<String, OutputFailure> {
            self.0.output_up_to(call, limit)
        }
        fn run(&self, call: &Call) -> Result<(), String> {
            self.0.run(call)
        }
        fn run_with_input(&self, call: &Call, input: &str) -> Result<(), String> {
            self.0.run_with_input(call, input)
        }
        fn time_zone(&self) -> TimeZone {
            self.0.time_zone()
        }
        fn fetch(&self, url: &str, name: &str, limit: u64) -> Result<Fetched, FetchFailure> {
            self.0.fetch(url, name, limit)
        }
        fn remove_fetched(&self, name: &str) -> Result<(), String> {
            self.0.remove_fetched(name)
        }
        fn recipe_clone(&self, name: &str) -> Result<String, Error> {
            self.0.recipe_clone(name)
        }
        fn read_recipe_record(
            &self,
            name: &str,
            record: RecipeRecord,
        ) -> Result<Option<String>, Error> {
            self.0.read_recipe_record(name, record)
        }
        fn write_recipe_record(
            &self,
            name: &str,
            record: RecipeRecord,
            text: Option<&str>,
        ) -> Result<(), Error> {
            self.0.write_recipe_record(name, record, text)
        }
        fn recorded_recipes(&self) -> Result<Vec<String>, Error> {
            self.0.recorded_recipes()
        }
        fn fresh_build_folder(&self, name: &str, files: &Recipe) -> Result<String, Error> {
            self.0.fresh_build_folder(name, files)
        }
        fn remove_build_folder(&self, name: &str) -> Result<(), String> {
            self.0.remove_build_folder(name)
        }
        rebuild_methods_of!(0);
    }
    let host = Unreadable(FakeHost::new());
    assert_eq!(run(&["day".to_string()], &host), Exit::Done);
    let said = host.0.said();
    assert_eq!(
        said[0],
        "packages: note: could not read /state/sysup/news_seen (Is a directory (os error 21)); it counts as nothing read"
    );
    assert!(said[1].starts_with("packages: HELD at 2026/11/27: 10 unread"));
}

#[test]
fn a_feed_larger_than_2_mib_holds_the_day_and_the_line_names_the_size() {
    let mut host = FakeHost::new();
    host.feed =
        Err("its answer is larger than 2 MiB (2097152 bytes); sysup reads no more".to_string());
    assert_eq!(command(&host, "day"), Exit::Done);
    assert_eq!(
        host.said(),
        [
            "packages: HELD at 2026/11/27: Arch's news feed could not be read (its answer is larger than 2 MiB (2097152 bytes); sysup reads no more); no move today"
        ]
    );
}

#[test]
fn a_panic_ends_as_a_fault() {
    assert_eq!(crate::guarded(|| panic!("a bug")), Exit::Fault);
    assert_eq!(crate::guarded(|| Exit::Done), Exit::Done);
}

#[test]
fn a_server_list_of_another_form_changes_nothing_and_ends_with_exit_1() {
    let host = FakeHost::new();
    *host.server_list.borrow_mut() = Some(format!("{SERVER_LIST}{SERVER_LIST}"));
    assert_eq!(command(&host, "day"), Exit::Fault);
    assert_eq!(host.log(), [READ]);
}

#[test]
fn flatpak_updates_holds_skips_and_names_every_runtime_in_one_call() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    assert_eq!(command(&host, "flatpak"), Exit::Done);
    assert_eq!(
        host.said(),
        [
            LOCAL_SKIPPED,
            "flatpak: org.mozilla.firefox updated (d057114ba98d -> 1a2b3c4d5e6f), same permissions",
            TELEGRAM_HELD,
            "flatpak: 5 programs: 1 updated, 2 up to date, 1 held, 1 skipped; 10 runtimes checked",
        ]
    );
    assert_eq!(
        updates(&host),
        [firefox_update_call(), runtimes_update_call()]
    );
}

#[test]
fn every_runtime_is_looked_at_before_any_update_call() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    assert_eq!(command(&host, "flatpak"), Exit::Done);
    let log = host.log();
    let first_update = log.iter().position(|c| c.contains(" update ")).unwrap();
    for r in runtime_refs() {
        let look = log.iter().position(|c| *c == runtime_info_call(&r));
        assert!(look.is_some_and(|at| at < first_update), "{r}: {log:#?}");
    }
}

/// The runtimes of the saved listing, the remote describing two of them with `text`.
fn runtimes_with_two_described_as(text: Result<&str, &str>) -> (FakeHost, [String; 2]) {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    let refs = runtime_refs();
    let two = [refs[0].clone(), refs[8].clone()];
    for r in &two {
        host.answer(&runtime_info_call(r), text);
    }
    (host, two)
}

#[test]
fn a_runtime_the_remote_marks_as_replaced_is_held_out_of_the_update() {
    let (host, [platform, gnome]) = runtimes_with_two_described_as(Ok(CHROMIUM_REMOTE_INFO));
    assert_eq!(command(&host, "flatpak"), Exit::Done);
    let rebase = "End-of-life-rebase: app/io.github.ungoogled_software.ungoogled_chromium/x86_64/…";
    let said = host.said();
    assert_eq!(
        &said[..2],
        [
            format!(
                "flatpak: HELD {platform}: the remote marks it as ended and names a replacement ({rebase}); after a look: flatpak update {platform}"
            ),
            format!(
                "flatpak: HELD {gnome}: the remote marks it as ended and names a replacement ({rebase}); after a look: flatpak update {gnome}"
            ),
        ]
    );
    assert_eq!(
        said.last().map(String::as_str),
        Some(
            "flatpak: 5 programs: 1 updated, 2 up to date, 1 held, 1 skipped; 10 runtimes: 8 checked, 2 held"
        )
    );
    assert_eq!(
        updates(&host),
        [
            firefox_update_call(),
            runtimes_update_call_without(&[&platform, &gnome])
        ]
    );
}

#[test]
fn a_runtime_the_remote_marks_as_ended_without_a_replacement_is_updated_with_a_note() {
    let (host, [platform, gnome]) = runtimes_with_two_described_as(Ok(PLATFORM_20_REMOTE_INFO));
    assert_eq!(command(&host, "flatpak"), Exit::Done);
    let ended = "End-of-life: org.freedesktop.Platform 20.08 is no longer receiving fixes and…";
    let said = host.said();
    assert_eq!(
        &said[..2],
        [
            format!(
                "flatpak: note: the remote marks {platform} as ended ({ended}); it is updated as usual"
            ),
            format!(
                "flatpak: note: the remote marks {gnome} as ended ({ended}); it is updated as usual"
            ),
        ]
    );
    assert!(said.last().unwrap().ends_with("; 10 runtimes checked"));
    assert_eq!(
        updates(&host),
        [firefox_update_call(), runtimes_update_call()]
    );
}

#[test]
fn a_runtime_the_remote_does_not_describe_is_skipped() {
    let (host, [platform, gnome]) =
        runtimes_with_two_described_as(Err("exit status: 1: error: \u{1b}[2Jno such ref"));
    assert_eq!(command(&host, "flatpak"), Exit::Done);
    let said = host.said();
    assert_eq!(
        &said[..2],
        [
            format!(
                "flatpak: SKIPPED {platform}: the remote did not describe it (exit status: 1: error: [2Jno such ref)"
            ),
            format!(
                "flatpak: SKIPPED {gnome}: the remote did not describe it (exit status: 1: error: [2Jno such ref)"
            ),
        ]
    );
    assert!(
        said.last()
            .unwrap()
            .ends_with("; 10 runtimes: 8 checked, 2 skipped")
    );
    assert_eq!(
        updates(&host),
        [
            firefox_update_call(),
            runtimes_update_call_without(&[&platform, &gnome])
        ]
    );
}

#[test]
fn a_failed_update_lets_the_others_have_their_turn_and_ends_with_exit_1() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.failing.push(firefox_update_call());
    assert_eq!(command(&host, "flatpak"), Exit::Fault);
    let said = host.said();
    assert!(said.contains(
        &"flatpak: error: the update of org.mozilla.firefox (d057114ba98d -> 1a2b3c4d5e6f) failed (exit status: 1)".to_string()
    ));
    assert!(said.contains(&TELEGRAM_HELD.to_string()));
    assert_eq!(
        said.last().map(String::as_str),
        Some("flatpak: 5 programs: 2 up to date, 1 held, 1 skipped, 1 failed; 10 runtimes checked")
    );
    assert!(host.log().contains(&runtimes_update_call()));
}

#[test]
fn an_update_that_ends_0_and_changes_nothing_is_not_updated_and_no_fault() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer(
        &format!("{F} info --system --show-commit {FIREFOX_REF}"),
        Ok(FIREFOX_OLD),
    );
    assert_eq!(command(&host, "flatpak"), Exit::Done);
    let said = host.said();
    assert_eq!(
        said[1],
        "flatpak: NOT UPDATED org.mozilla.firefox: Flatpak ended without an error but the installed build did not change (masked or pinned?)"
    );
    assert_eq!(
        said.last().map(String::as_str),
        Some(
            "flatpak: 5 programs: 1 not updated, 2 up to date, 1 held, 1 skipped; 10 runtimes checked"
        )
    );
}

#[test]
fn an_update_that_ends_0_with_a_third_build_installed_is_a_fault() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer_in_turn(
        &format!("{F} info --system --show-commit {FIREFOX_REF}"),
        &[Ok(FIREFOX_OLD), Ok(&commit("77777777"))],
    );
    assert_eq!(command(&host, "flatpak"), Exit::Fault);
    assert!(host.said().contains(
        &"flatpak: error: the update of org.mozilla.firefox (d057114ba98d -> 1a2b3c4d5e6f) ended 0, but the installed build is 777777770000, not 1a2b3c4d5e6f".to_string()
    ));
}

/// The real remote description of Firefox's build with one line changed by `edit`.
fn firefox_held_by_its_description(edit: impl Fn(&str) -> String) -> Vec<String> {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer(&firefox_remote_info_call(), Ok(&edit(FIREFOX_REMOTE_INFO)));
    assert_eq!(command(&host, "flatpak"), Exit::Done);
    assert_eq!(updates(&host), [runtimes_update_call()]);
    host.said()
        .into_iter()
        .filter(|line| line.contains("org.mozilla.firefox"))
        .collect()
}

#[test]
fn a_program_the_remote_marks_as_ended_is_held() {
    // The two end-of-life lines of a real Flathub program that was renamed.
    let ended: String = CHROMIUM_REMOTE_INFO
        .lines()
        .filter(|line| line.contains("End-of-life"))
        .map(|line| format!("{line}\n"))
        .collect();
    let said = firefox_held_by_its_description(|text| {
        text.replace("       Subject:", &format!("{ended}       Subject:"))
    });
    assert_eq!(
        said,
        [
            "flatpak: HELD org.mozilla.firefox: the remote marks this program as ended: End-of-life: The application has been renamed to io.github.ungoogled_sof…; after a look: flatpak update org.mozilla.firefox"
        ]
    );
}

#[test]
fn a_remote_build_older_than_the_installed_one_is_held() {
    let said = firefox_held_by_its_description(|text| {
        text.replace("2026-12-02 14:10:22 +0000", "2026-11-25 16:03:53 +0000")
    });
    assert_eq!(
        said,
        [
            "flatpak: HELD org.mozilla.firefox: the remote's build is older than the installed one (2026-11-25T16:03:53Z against 2026-12-02T14:10:22Z); after a look: flatpak update org.mozilla.firefox"
        ]
    );
}

#[test]
fn a_build_date_sysup_cannot_read_is_held() {
    let said = firefox_held_by_its_description(|text| {
        text.replace("2026-12-02 14:10:22 +0000", "yesterday")
    });
    assert_eq!(
        said,
        [
            "flatpak: HELD org.mozilla.firefox: sysup cannot read the date of the remote's build or of the installed one; after a look: flatpak update org.mozilla.firefox"
        ]
    );
}

#[test]
fn runtimes_go_in_one_call_per_installation_and_remote_and_an_unsigned_remote_is_left_alone() {
    let mut host = FakeHost::new();
    host.answer(&format!("{F} list --app {COLUMNS}"), Ok(""));
    host.answer(
        &format!("{F} list --runtime {COLUMNS}"),
        Ok("org.a.Platform\tflathub\tsystem\t1\tx86_64\tabc\n\
            org.b.Platform\tflathub\tuser\t1\tx86_64\tabc\n\
            org.c.Debug\tdebug-origin\tuser\t1\tx86_64\tabc\n"),
    );
    host.answer(
        &format!("{F} remotes --user --columns=name,options"),
        Ok("flathub\ndebug-origin\tno-enumerate,no-gpg-verify\n"),
    );
    host.answer(
        &format!("{F} remotes --system --columns=name,options"),
        Ok(REMOTES_SYSTEM),
    );
    let current = current_runtime_info();
    host.answer(
        &format!("{F} remote-info --system flathub runtime/org.a.Platform/x86_64/1"),
        Ok(&current),
    );
    host.answer(
        &format!("{F} remote-info --user flathub runtime/org.b.Platform/x86_64/1"),
        Ok(&current),
    );
    let user_call =
        "/usr/bin/flatpak update -y --noninteractive --user runtime/org.b.Platform/x86_64/1";
    host.failing.push(user_call.to_string());
    assert_eq!(command(&host, "flatpak"), Exit::Fault);
    assert_eq!(
        updates(&host),
        [
            user_call,
            "sudo /usr/bin/flatpak update -y --noninteractive --system runtime/org.a.Platform/x86_64/1"
        ]
    );
    assert_eq!(
        host.said(),
        [
            "flatpak: 1 runtime from debug-origin left alone: its remote is not signed",
            "flatpak: error: the update of the user runtimes from flathub failed (exit status: 1)",
            "flatpak: 0 programs; 3 runtimes: 1 checked, 1 left alone, 1 failed",
        ]
    );
}

#[test]
fn flatpak_remotes_that_cannot_be_read_stop_the_run_before_any_update() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    host.answer(
        &format!("{F} remotes --system --columns=name,options"),
        Err("exit status: 1: error: no such installation"),
    );
    assert_eq!(command(&host, "flatpak"), Exit::Fault);
    assert_eq!(
        host.said(),
        ["flatpak: error: flatpak remotes failed (exit status: 1: error: no such installation)"]
    );
    assert!(updates(&host).is_empty());
}

#[test]
fn status_makes_no_write_and_no_sudo_call() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    assert_eq!(command(&host, "status"), Exit::Done);
    let log = host.log();
    assert!(
        log.iter()
            .all(|c| !c.starts_with("sudo") && !c.starts_with("write_")),
        "{log:?}"
    );
    assert_eq!(host.server_list.borrow().as_deref(), Some(SERVER_LIST));
    assert_eq!(
        host.said(),
        [
            "packages: the snapshot day would move 2026/11/27 -> 2026/11/28",
            LOCAL_SKIPPED,
            "flatpak: org.mozilla.firefox would update (d057114ba98d -> 1a2b3c4d5e6f), same permissions",
            TELEGRAM_HELD,
            "flatpak: 5 programs: 1 would update, 2 up to date, 1 held, 1 skipped; 10 runtimes, updated by: sysup flatpak",
        ]
    );
}

#[test]
fn status_without_a_server_list_ends_with_that_fault() {
    let mut host = FakeHost::new();
    with_programs(&mut host);
    *host.server_list.borrow_mut() = None;
    assert_eq!(command(&host, "status"), Exit::Fault);
    assert_eq!(
        host.said(),
        ["packages: error: the file /etc/pacman.d/mirrorlist is missing"]
    );
    assert_eq!(host.log(), [READ]);
}

#[test]
fn news_prints_the_unread_items_oldest_first() {
    let host = FakeHost::new();
    *host.mark.borrow_mut() = Some(all_but_newest(2));
    assert_eq!(command(&host, "news"), Exit::Done);
    let said = host.said();
    assert_eq!(said.len(), 2);
    assert!(said[0].starts_with(
        "== 2026-10-21  Update to ca-certificates-mozilla ≥ 3.131.1-1 to prevent man-in-the-middle attacks\nhttps://archlinux.org/news/update-to-ca-certificates-mozilla-31311-1-to-prevent-man-in-the-middle-attacks/\n\nOn 2026-10-20 it was revealed"
    ));
    assert!(said[1].starts_with("== 2026-10-21  Update to php"));
}

#[test]
fn news_with_nothing_unread_says_so() {
    let host = FakeHost::new();
    assert_eq!(command(&host, "news"), Exit::Done);
    assert_eq!(host.said(), ["news: no unread Arch news item"]);
}

#[test]
fn ack_marks_every_item_and_names_each_item_it_newly_marks() {
    let host = FakeHost::new();
    *host.mark.borrow_mut() = Some(all_but_newest(3));
    assert_eq!(command(&host, "ack"), Exit::Done);
    assert_eq!(host.mark.borrow().as_deref(), Some(all_read().as_str()));
    assert_eq!(
        host.said(),
        [
            "news: marked as read: 2026-09-22 \"Mkinitcpio >=42 requires manual intervention for TPM2-based unlocking of LUKS devices\"",
            "news: marked as read: 2026-10-21 \"Update to ca-certificates-mozilla ≥ 3.131.1-1 to prevent man-in-the-middle attacks\"",
            "news: marked as read: 2026-10-21 \"Update to php ≥ 8.5.12 and/or php-legacy ≥ 8.3.36 to prevent remote code execution\"",
        ]
    );
    host.said.borrow_mut().clear();
    assert_eq!(command(&host, "ack"), Exit::Done);
    assert_eq!(host.said(), ["news: nothing new to mark"]);
}

#[test]
fn the_mark_file_never_holds_more_lines_than_the_feed_has_items() {
    let mut host = FakeHost::new();
    *host.mark.borrow_mut() = Some(format!("{}old-item\n", all_but_newest(1)));
    host.feed = Ok(FEED.to_string());
    assert_eq!(command(&host, "ack"), Exit::Done);
    assert_eq!(host.mark.borrow().as_deref(), Some(all_read().as_str()));
    assert_eq!(all_read().lines().count(), 10);
}

#[test]
fn ack_without_the_feed_marks_nothing_and_ends_with_exit_1() {
    let mut host = FakeHost::new();
    host.feed = Err("timeout".to_string());
    *host.mark.borrow_mut() = None;
    assert_eq!(command(&host, "ack"), Exit::Fault);
    assert_eq!(*host.mark.borrow(), None);
    assert_eq!(
        host.said(),
        ["news: error: Arch's news feed could not be read (timeout); nothing was marked"]
    );
}

#[test]
fn anything_else_on_the_command_line_is_a_two_line_usage() {
    let host = FakeHost::new();
    assert_eq!(run(&[], &host), Exit::Usage);
    assert_eq!(
        run(&["day".to_string(), "now".to_string()], &host),
        Exit::Usage
    );
    assert_eq!(command(&host, "help"), Exit::Usage);
    assert_eq!(host.said().len(), 6);
    assert!(host.log().is_empty());
}
