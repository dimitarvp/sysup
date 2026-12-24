//! `sysup aur`: updates programs built from a recipe of the AUR (Arch's user repository) when the
//! newest recipe differs from the confirmed one only in its version and its checksums and has been
//! on the AUR for seven times 24 hours (`--latest` drops that wait); anything else is held with a
//! line, and `sysup aur diff` and `sysup aur accept` lead out of a hold.

use crate::host::{Call, Host, OutputFailure, RecipeRecord};
use crate::package::{
    PACMAN, compare_versions, installed_version, plain_file_name, plain_version, shown,
};
use crate::recipe::{
    Change, Hunk, PKGBUILD, Recipe, RecipeFile, SRCINFO, changes_beyond_version_and_checksums,
    line_changes, split_version,
};
use crate::{Exit, count, printable, turns_or_hides};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde_json::Value;
use std::cmp::Ordering;

pub(crate) const GIT: &str = "/usr/bin/git";
/// Runs git with a setting in its environment, and makepkg inside the build folder with its
/// folders set: makepkg builds in the folder it starts in.
const ENV: &str = "/usr/bin/env";
const MAKEPKG: &str = "/usr/bin/makepkg";
/// Every folder makepkg writes to, each set to the build folder in the call, so that neither the
/// caller's environment nor the user's makepkg settings send a file elsewhere.
const MAKEPKG_FOLDERS: [&str; 5] = ["PKGDEST", "SRCDEST", "BUILDDIR", "LOGDEST", "SRCPKGDEST"];
/// How long a recipe has been on the AUR, by the AUR's time of its last change, before it is
/// built.
const SEVEN_DAYS: SignedDuration = SignedDuration::from_hours(7 * 24);
/// The longest version vercmp can be given: Linux takes at most 131072 bytes for one program
/// argument, its closing zero byte among them.
const VERSION_LIMIT: usize = 131_071;
/// The AUR; the repository of the recipe NAME is `AUR/NAME.git`.
const AUR: &str = "https://aur.archlinux.org";
/// The one branch a recipe's repository on the AUR has.
const BRANCH: &str = "refs/heads/master";
/// The most sysup reads of a recipe's file list and of each of its files; the AUR takes no file
/// larger than 250 KiB.
pub(crate) const RECIPE_READ_LIMIT: u64 = 1024 * 1024;
/// The most runs of differing PKGBUILD lines a HELD line names.
const NAMED_HUNKS: usize = 5;

/// The command line after `aur`.
pub enum Request {
    /// `sysup aur [--latest] PACKAGE…`: the step of the update run; `latest` drops the seven days'
    /// wait for these packages and nothing else.
    Update { names: Vec<String>, latest: bool },
    /// `sysup aur diff PACKAGE`.
    Diff(String),
    /// `sysup aur accept PACKAGE COMMIT`.
    Accept { name: String, commit: String },
}

impl Request {
    /// None for a bad call: no package, a name that is not one plain file name, a commit that is
    /// not 40 hexadecimal digits, a `diff` or `accept` with other arguments, `--latest` anywhere
    /// but in front of the packages.
    pub fn parse(args: &[String]) -> Option<Request> {
        let (latest, words) = match args {
            [word, rest @ ..] if word == "--latest" => (true, rest),
            _ => (false, args),
        };
        match words {
            [word, name] if word == "diff" && !latest => {
                plain_file_name(name).then(|| Request::Diff(name.clone()))
            }
            [word, name, commit] if word == "accept" && !latest => {
                (plain_file_name(name) && full_commit(commit)).then(|| Request::Accept {
                    name: name.clone(),
                    commit: commit.to_ascii_lowercase(),
                })
            }
            [] => None,
            [word, ..] if word == "diff" || word == "accept" => None,
            names => names
                .iter()
                .all(|name| plain_file_name(name))
                .then(|| Request::Update {
                    names: names.to_vec(),
                    latest,
                }),
        }
    }
}

pub fn run(host: &impl Host, request: &Request) -> Exit {
    match request {
        Request::Update { names, latest } => update(host, names, *latest),
        Request::Diff(name) => diff(host, name),
        Request::Accept { name, commit } => accept(host, name, commit),
    }
}

/// How one package's turn ended: the words after `NAME: `, the newest commit when the line
/// offers `diff` and `accept` as the way out, the exit code, and whether `sysup status` repeats
/// the line.
struct PackageEnding {
    words: String,
    way_out: Option<String>,
    exit: Exit,
    pending: bool,
}

impl PackageEnding {
    fn done(words: impl Into<String>) -> PackageEnding {
        PackageEnding {
            words: words.into(),
            way_out: None,
            exit: Exit::Done,
            pending: false,
        }
    }

    fn waits(words: String) -> PackageEnding {
        PackageEnding {
            pending: true,
            ..PackageEnding::done(words)
        }
    }

    /// Held, with `diff` and `accept` for the newest commit in the lines after it.
    fn held(why: impl Into<String>, newest: &str) -> PackageEnding {
        PackageEnding {
            way_out: Some(newest.to_string()),
            ..PackageEnding::held_without_way_out(why)
        }
    }

    /// Held for a recipe that sysup aur cannot build even once accepted.
    fn held_without_way_out(why: impl Into<String>) -> PackageEnding {
        PackageEnding {
            pending: true,
            ..PackageEnding::done(format!("HELD: {}", why.into()))
        }
    }

    /// Held for a recipe whose text sysup cannot read at all; it ends 0 like any hold, so that
    /// such a recipe does not fail every run.
    fn cannot_read(why: impl Into<String>) -> PackageEnding {
        PackageEnding::held_without_way_out(format!(
            "sysup cannot read this recipe ({}): update it by hand",
            why.into()
        ))
    }

    fn not_updated(why: impl Into<String>) -> PackageEnding {
        PackageEnding {
            exit: Exit::Fault,
            ..PackageEnding::done(format!("NOT UPDATED: {}", why.into()))
        }
    }

    /// The same ending with a build folder that could not be removed, which is a fault.
    fn with_folder_left(self, why: &str) -> PackageEnding {
        PackageEnding {
            words: format!("{}; {why}", self.words),
            exit: Exit::Fault,
            ..self
        }
    }
}

/// Updates each package in turn; the exit code is the highest of theirs. The lines of a package
/// that ended with exit code 1 are said again after the last package, so that a later package's
/// makepkg output cannot push them out of the run's last lines.
fn update(host: &impl Host, names: &[String], latest: bool) -> Exit {
    let mut exit = Exit::Done;
    let mut said_again = Vec::new();
    for (index, name) in names.iter().enumerate() {
        let ending = match update_one(host, name, latest) {
            Ok(ending) | Err(ending) => ending,
        };
        let mut faults = Vec::new();
        let line = format!("{name}: {}", ending.words);
        host.say(&line);
        if ending.exit == Exit::Fault {
            faults.push(line.clone());
        }
        if let Some(newest) = &ending.way_out {
            host.say(&format!("{name}: read it: sysup aur diff {name}"));
            host.say(&format!(
                "{name}: after a look, take it: sysup aur accept {name} {newest}"
            ));
        }
        let pending = ending.pending.then(|| match ending.way_out {
            Some(_) => format!("{line}; read it: sysup aur diff {name}\n"),
            None => format!("{line}\n"),
        });
        exit = exit.max(ending.exit);
        if let Err(e) =
            host.write_recipe_record(name, RecipeRecord::HeldOrWaitingLine, pending.as_deref())
        {
            let error =
                format!("{name}: error: the line for sysup status could not be stored ({e})");
            host.say(&error);
            faults.push(error);
            exit = Exit::Fault;
        }
        if index + 1 < names.len() {
            said_again.extend(faults);
        }
    }
    for line in &said_again {
        host.say(line);
    }
    exit
}

/// One package from start to end; an `Err` is an ending reached before the last step.
fn update_one(host: &impl Host, name: &str, latest: bool) -> Result<PackageEnding, PackageEnding> {
    let Some(installed) = installed_version(host, name).map_err(PackageEnding::not_updated)? else {
        return Ok(PackageEnding::done("not installed, nothing to update"));
    };
    let clone = host
        .recipe_clone(name)
        .map_err(|e| PackageEnding::not_updated(e.to_string()))?;
    fetch_recipe(host, &clone, name).map_err(|failed| failed.ending(name))?;
    // Asked after the fetch, so that the AUR's time of the last change covers every commit
    // fetched.
    let listed = listed_on_aur(host, name).map_err(|failed| failed.ending(name))?;
    let newest = newest_commit(host, &clone).map_err(PackageEnding::not_updated)?;
    let recipe = recipe_at(host, &clone, &newest).map_err(|failed| failed.ending("newest"))?;
    let version = match recipe.get(PKGBUILD).map(|file| split_version(&file.text)) {
        Some(Ok(split)) => split.version,
        Some(Err(why)) => {
            return Ok(PackageEnding::held_without_way_out(format!(
                "the newest PKGBUILD does not read by the rule ({why}); sysup aur cannot build it, update it by hand after a look"
            )));
        }
        None => {
            return Ok(PackageEnding::held_without_way_out(
                "the newest recipe has no PKGBUILD; update it by hand after a look",
            ));
        }
    };
    if version.len() > VERSION_LIMIT {
        return Ok(PackageEnding::cannot_read(format!(
            "its version is {} bytes long, more than the {VERSION_LIMIT} one program argument holds",
            version.len()
        )));
    }
    if version != listed.version {
        return Ok(versions_differ(host, name, &listed.version, &version));
    }
    host.write_recipe_record(name, RecipeRecord::VersionDifference, None)
        .map_err(|e| PackageEnding::not_updated(e.to_string()))?;
    match compare_versions(host, &version, &installed).map_err(PackageEnding::not_updated)? {
        Ordering::Equal => return Ok(PackageEnding::done(format!("{installed} is up to date"))),
        Ordering::Less => {
            return Ok(PackageEnding::done(format!(
                "the recipe holds {version}, older than the installed {installed}; nothing done"
            )));
        }
        Ordering::Greater => {}
    }
    // A change time so late that seven days more pass the last time jiff knows waits for ever.
    let taken = listed
        .changed
        .checked_add(SEVEN_DAYS)
        .unwrap_or(Timestamp::MAX);
    if !latest && host.now() < taken {
        let zone = host.time_zone();
        return Ok(PackageEnding::waits(format!(
            "{version} waits: the recipe changed at {}, less than seven days ago; it is taken from {}",
            local_time(listed.changed, &zone),
            local_time(taken, &zone)
        )));
    }
    let Some(confirmed) = confirmed_commit(host, name).map_err(PackageEnding::not_updated)? else {
        return Ok(PackageEnding::held(
            "no recipe of it is confirmed yet",
            &newest,
        ));
    };
    if confirmed != newest {
        let old =
            recipe_at(host, &clone, &confirmed).map_err(|failed| failed.ending("confirmed"))?;
        let changes = changes_beyond_version_and_checksums(&old, &recipe);
        if !changes.is_empty() {
            return Ok(PackageEnding::held(
                format!(
                    "the recipe changed beyond version and checksums: {}",
                    changes_words(&changes)
                ),
                &newest,
            ));
        }
    }
    Ok(build_and_install(
        host, name, &installed, &version, &newest, recipe,
    ))
}

/// A time in the machine's time zone, to the second.
fn local_time(time: Timestamp, zone: &TimeZone) -> String {
    zone.to_datetime(time)
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// The AUR's version, which it reads from the recipe's `.SRCINFO`, and the newest PKGBUILD's
/// differ. The first time the recipe may have moved while sysup read it; the same pair on a
/// later run is a lasting difference, and the line says since which day. Either way the package
/// waits, and `sysup status` repeats the line.
fn versions_differ(host: &impl Host, name: &str, named: &str, newest: &str) -> PackageEnding {
    let pair = format!("{named} {newest} ");
    let seen = match host.read_recipe_record(name, RecipeRecord::VersionDifference) {
        Ok(seen) => seen,
        Err(e) => return PackageEnding::not_updated(e.to_string()),
    };
    if let Some(day) = seen.as_deref().and_then(|seen| seen.strip_prefix(&pair)) {
        return PackageEnding::waits(format!(
            "the version the AUR names, {named}, still differs since {} from the newest PKGBUILD's, {newest}; nothing is built until they match",
            printable(day.trim())
        ));
    }
    let first_seen = format!("{pair}{}\n", host.today());
    let stored = host.write_recipe_record(name, RecipeRecord::VersionDifference, Some(&first_seen));
    if let Err(e) = stored {
        return PackageEnding::not_updated(e.to_string());
    }
    PackageEnding::waits(format!(
        "the recipe moved while sysup read it (the AUR names {named}, the newest PKGBUILD {newest}); nothing done, the next run reads it again"
    ))
}

/// Why the AUR gave no recipe, or no entry for one.
pub(crate) enum AurFailure {
    /// git could not make the clone, or the AUR's answer cannot be read.
    Fault(String),
    /// The AUR's query did not answer.
    NoAnswer(String),
    /// The AUR lists the recipe, but git could not fetch it.
    NotFetched(String),
    /// The AUR lists no such package.
    NotListed,
}

impl AurFailure {
    /// The end of the package's turn: only a fault is more than "nothing changed".
    fn ending(self, name: &str) -> PackageEnding {
        match self {
            AurFailure::Fault(why) => PackageEnding::not_updated(why),
            AurFailure::NoAnswer(why) => {
                PackageEnding::done(format!("the AUR did not answer ({why}); nothing changed"))
            }
            AurFailure::NotFetched(why) => PackageEnding::done(format!(
                "the AUR did not answer for the recipe ({why}); nothing changed"
            )),
            AurFailure::NotListed => PackageEnding::done(format!(
                "the AUR has no package {name} any more; nothing changed"
            )),
        }
    }
}

/// Makes the clone when it is missing and fetches the AUR's branch into it. git asks nothing on
/// the terminal and gives up on a transfer slower than 1000 bytes a second for 30 seconds (on a
/// TLS handshake that never ends, after its HTTP library's own 300 seconds). After a fetch that
/// failed, the AUR's query tells a package the AUR no longer has (its repository has no branch)
/// from a fetch that did not get through.
pub(crate) fn fetch_recipe(host: &impl Host, clone: &str, name: &str) -> Result<(), AurFailure> {
    host.output(&Call::new(GIT, &["init", "--bare", "--quiet", clone]))
        .map_err(|why| AurFailure::Fault(format!("git init failed for {clone} ({why})")))?;
    let url = format!("{AUR}/{name}.git");
    let branch = format!("+{BRANCH}:{BRANCH}");
    let fetch = Call::new(
        ENV,
        &[
            "GIT_TERMINAL_PROMPT=0",
            GIT,
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=30",
            "-C",
            clone,
            "fetch",
            "--quiet",
            "--no-tags",
            &url,
            &branch,
        ],
    );
    let Err(why) = host.output(&fetch) else {
        return Ok(());
    };
    listed_on_aur(host, name)?;
    Err(AurFailure::NotFetched(why))
}

/// What the AUR's query says of a package.
struct AurEntry {
    version: String,
    /// The AUR's own time of the recipe's last change.
    changed: Timestamp,
}

/// Asks the AUR about the package.
fn listed_on_aur(host: &impl Host, name: &str) -> Result<AurEntry, AurFailure> {
    let url = format!("{AUR}/rpc/v5/info?arg%5B%5D={}", query_escaped(name));
    let answer = host.get(&url).map_err(AurFailure::NoAnswer)?;
    match listed_in_answer(&answer, name) {
        Ok(Some(listed)) => Ok(listed),
        Ok(None) => Err(AurFailure::NotListed),
        Err(why) => Err(AurFailure::Fault(format!(
            "the AUR's answer cannot be read: {why}"
        ))),
    }
}

/// Every byte but a letter, a digit and `-._~` as `%XX`, for the query's address.
fn query_escaped(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The package's entry in the AUR's answer (JSON, `results` with `Name`, `PackageBase`,
/// `Version` and `LastModified` in seconds since 1970); None when the AUR lists no such package.
fn listed_in_answer(answer: &str, name: &str) -> Result<Option<AurEntry>, String> {
    let answer: Value =
        serde_json::from_str(answer).map_err(|e| format!("it is not JSON ({e})"))?;
    if let Some(error) = answer.get("error").and_then(Value::as_str) {
        return Err(format!("the AUR answered with the error {}", shown(error)));
    }
    let results = answer
        .get("results")
        .and_then(Value::as_array)
        .ok_or("it has no results list")?;
    let mut found = results
        .iter()
        .filter(|entry| entry.get("Name").and_then(Value::as_str) == Some(name));
    let entry = match (found.next(), found.next()) {
        (None, _) => return Ok(None),
        (Some(entry), None) => entry,
        (Some(_), Some(_)) => return Err(format!("it names {name} twice")),
    };
    let field = |key: &str| {
        entry
            .get(key)
            .ok_or_else(|| format!("its entry for {name} has no {key}"))
    };
    let base = field("PackageBase")?.as_str().unwrap_or_default();
    if base != name {
        return Err(format!(
            "{name} is built from the recipe {}; sysup aur takes only a recipe of the package's own name",
            shown(base)
        ));
    }
    let version = field("Version")?.as_str().unwrap_or_default();
    if !plain_version(version) {
        return Err(format!(
            "its Version is not a version sysup takes: {}",
            shown(version)
        ));
    }
    let changed = field("LastModified")?
        .as_i64()
        .and_then(|second| Timestamp::from_second(second).ok())
        .ok_or("its LastModified is not a time in seconds since 1970")?;
    Ok(Some(AurEntry {
        version: version.to_string(),
        changed,
    }))
}

/// The commit the clone's branch points to.
pub(crate) fn newest_commit(host: &impl Host, clone: &str) -> Result<String, String> {
    let commit = format!("{BRANCH}^{{commit}}");
    let answer = host
        .output(&Call::new(
            GIT,
            &["-C", clone, "rev-parse", "--verify", "--quiet", &commit],
        ))
        .map_err(|why| format!("the recipe's newest commit cannot be read ({why})"))?;
    let hash = answer.trim();
    if full_commit(hash) {
        Ok(hash.to_ascii_lowercase())
    } else {
        Err(format!("git gives {} as the newest commit", shown(hash)))
    }
}

/// Why a commit's files could not be read.
enum ReadFailure {
    /// git failed.
    Git(String),
    /// The recipe holds something other than plain files of at most 1 MiB with plain names.
    Form(String),
    /// A file or a file name of the recipe is not UTF-8 text: which.
    NotText(String),
}

impl ReadFailure {
    /// A failed git call is a fault; a recipe of another form, or one sysup cannot read, is held.
    fn ending(self, which: &str) -> PackageEnding {
        match self {
            ReadFailure::Git(why) => PackageEnding::not_updated(why),
            ReadFailure::Form(why) => PackageEnding::held_without_way_out(format!(
                "the {which} recipe is not in a form sysup reads: {why}; update it by hand after a look"
            )),
            ReadFailure::NotText(why) => {
                PackageEnding::cannot_read(format!("{why} in the {which} commit"))
            }
        }
    }

    /// What failed, for `diff`'s error line.
    fn diff_error(self, which: &str) -> String {
        match self {
            ReadFailure::Git(why) | ReadFailure::Form(why) => why,
            ReadFailure::NotText(why) => {
                format!("sysup cannot read this recipe ({why} in the {which} commit)")
            }
        }
    }
}

/// The files of a commit of the clone.
fn recipe_at(host: &impl Host, clone: &str, commit: &str) -> Result<Recipe, ReadFailure> {
    let list = host
        .output_up_to(
            &Call::new(GIT, &["-C", clone, "ls-tree", "-z", commit]),
            RECIPE_READ_LIMIT,
        )
        .map_err(|why| match why {
            OutputFailure::MoreThanLimit => {
                ReadFailure::Git(format!("git ls-tree wrote more than 1 MiB for {commit}"))
            }
            OutputFailure::ProgramFailed(why) => {
                ReadFailure::Git(format!("git ls-tree failed for {commit} ({why})"))
            }
            OutputFailure::NotText(_) => {
                ReadFailure::NotText("a file name is not UTF-8 text".to_string())
            }
        })?;
    let mut recipe = Recipe::new();
    for entry in list.split('\0').filter(|entry| !entry.is_empty()) {
        let unread = || ReadFailure::Git(format!("git ls-tree gives {}", shown(entry)));
        let (head, file_name) = entry.split_once('\t').ok_or_else(unread)?;
        let mut head = head.split(' ');
        let (mode, kind, object) = (head.next(), head.next(), head.next());
        let executable = match (mode, kind) {
            (Some("100644"), Some("blob")) => false,
            (Some("100755"), Some("blob")) => true,
            _ => {
                return Err(ReadFailure::Form(format!(
                    "{} is not a plain file (git mode {})",
                    shown(file_name),
                    mode.unwrap_or_default()
                )));
            }
        };
        if !plain_recipe_file_name(file_name) {
            return Err(ReadFailure::Form(format!(
                "the file name {} is not one plain name",
                shown(file_name)
            )));
        }
        let object = object
            .filter(|object| full_commit(object))
            .ok_or_else(unread)?;
        let text = host
            .output_up_to(
                &Call::new(GIT, &["-C", clone, "cat-file", "blob", object]),
                RECIPE_READ_LIMIT,
            )
            .map_err(|why| match why {
                OutputFailure::MoreThanLimit => {
                    ReadFailure::Form(format!("{} is larger than 1 MiB", shown(file_name)))
                }
                OutputFailure::ProgramFailed(why) => ReadFailure::Git(format!(
                    "git cat-file of {file_name} failed for {commit} ({why})"
                )),
                OutputFailure::NotText(_) => {
                    ReadFailure::NotText(format!("the file {file_name} is not UTF-8 text"))
                }
            })?;
        recipe.insert(file_name.to_string(), RecipeFile { executable, text });
    }
    Ok(recipe)
}

/// A recipe's file name: not empty, not `.` or `..`, no `/` and nothing a terminal would not
/// show as it is.
fn plain_recipe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.chars().any(|c| c.is_control() || turns_or_hides(c))
}

/// 40 hexadecimal digits, as git names a commit and a file's content.
fn full_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The confirmed commit, None when none is stored.
fn confirmed_commit(host: &impl Host, name: &str) -> Result<Option<String>, String> {
    let Some(text) = host
        .read_recipe_record(name, RecipeRecord::ConfirmedCommit)
        .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let hash = text.trim();
    if full_commit(hash) {
        Ok(Some(hash.to_ascii_lowercase()))
    } else {
        Err(format!(
            "the stored confirmed commit {} is not a commit",
            shown(hash)
        ))
    }
}

/// Builds the newest recipe in a fresh folder, installs the built package and stores the commit
/// as confirmed; the build folder is removed whatever the outcome.
fn build_and_install(
    host: &impl Host,
    name: &str,
    installed: &str,
    version: &str,
    newest: &str,
    mut recipe: Recipe,
) -> PackageEnding {
    recipe.remove(SRCINFO);
    let folder = match host.fresh_build_folder(name, &recipe) {
        Ok(folder) => folder,
        Err(e) => return PackageEnding::not_updated(format!("{e}; nothing was installed")),
    };
    let mut ending = match built_and_installed(host, name, installed, version, newest, &folder) {
        Ok(ending) | Err(ending) => ending,
    };
    if let Err(why) = host.remove_build_folder(name) {
        ending = ending.with_folder_left(&why);
    }
    ending
}

/// makepkg with `options`, started in the build folder with every folder it writes to set to it.
fn makepkg_call(folder: &str, options: &[&str]) -> Call {
    let settings: Vec<String> = MAKEPKG_FOLDERS
        .iter()
        .map(|setting| format!("{setting}={folder}"))
        .collect();
    let mut args = vec!["-C", folder];
    args.extend(settings.iter().map(String::as_str));
    args.push(MAKEPKG);
    args.extend(options);
    Call::new(ENV, &args)
}

fn built_and_installed(
    host: &impl Host,
    name: &str,
    installed: &str,
    version: &str,
    newest: &str,
    folder: &str,
) -> Result<PackageEnding, PackageEnding> {
    host.run(&makepkg_call(folder, &[])).map_err(|why| {
        PackageEnding::not_updated(format!("makepkg failed ({why}); nothing was installed"))
    })?;
    let list = host
        .output(&makepkg_call(folder, &["--packagelist"]))
        .map_err(|why| {
            PackageEnding::not_updated(format!(
                "makepkg --packagelist failed ({why}); nothing was installed"
            ))
        })?;
    let file = built_file(&list, name, version).ok_or_else(|| {
        PackageEnding::not_updated(format!(
            "makepkg --packagelist names no single file of {name} {version}; nothing was installed"
        ))
    })?;
    let install = Call::new(PACMAN, &["-U", "--noconfirm", &file]).with_sudo();
    host.run(&install)
        .map_err(|why| PackageEnding::not_updated(format!("`{install}` failed ({why})")))?;
    let read_back =
        |why: String| PackageEnding::not_updated(format!("pacman -U ended 0, but {why}"));
    match installed_version(host, name).map_err(read_back)? {
        Some(now) if now == version => {}
        Some(now) => return Err(read_back(format!("pacman -Q gives {now}, not {version}"))),
        None => return Err(read_back(format!("pacman -Q does not list {name}"))),
    }
    let stored = host.write_recipe_record(
        name,
        RecipeRecord::ConfirmedCommit,
        Some(&format!("{newest}\n")),
    );
    match stored {
        Ok(()) => Ok(PackageEnding::done(format!("{installed} -> {version}"))),
        Err(e) => Err(PackageEnding {
            exit: Exit::Fault,
            ..PackageEnding::done(format!(
                "{installed} -> {version}, but the confirmed commit could not be stored ({e})"
            ))
        }),
    }
}

/// The one path `makepkg --packagelist` names for the package itself, `…/NAME-VERSION-ARCH.EXT`;
/// a debug package and the other packages of the recipe are named otherwise.
fn built_file(list: &str, name: &str, version: &str) -> Option<String> {
    let start = format!("{name}-{version}-");
    let mut found = list.lines().filter(|line| {
        line.starts_with('/')
            && line
                .rsplit('/')
                .next()
                .and_then(|file| file.strip_prefix(&start))
                .is_some_and(|rest| !rest.is_empty() && !rest.contains('-'))
    });
    match (found.next(), found.next()) {
        (Some(path), None) => Some(path.to_string()),
        _ => None,
    }
}

/// The changes for a HELD line: each file, and for the PKGBUILD the newer one's lines. A file's
/// name is plain: `recipe_at` read no other.
fn changes_words(changes: &[Change]) -> String {
    let words: Vec<String> = changes
        .iter()
        .map(|change| match change {
            Change::Added(file) => format!("{file} (new)"),
            Change::Removed(file) => format!("{file} (removed)"),
            Change::Changed(file) => format!("{file} (changed)"),
            Change::ModeChanged(file) => format!("{file} (its executable mark changed)"),
            Change::PkgbuildLines(hunks) => format!("PKGBUILD ({})", hunks_words(hunks)),
            Change::PkgbuildNotReadable(why) => {
                format!("PKGBUILD (it does not read by the rule: {why})")
            }
        })
        .collect();
    words.join(", ")
}

/// The runs of differing lines by the newer PKGBUILD's line numbers, at most five.
fn hunks_words(hunks: &[Hunk]) -> String {
    let mut words: Vec<String> = hunks
        .iter()
        .take(NAMED_HUNKS)
        .map(|hunk| match hunk.new_lines {
            0 if hunk.new_start <= 1 => {
                format!("{} removed at the start", count(hunk.old_lines, "line"))
            }
            0 => format!(
                "{} removed after line {}",
                count(hunk.old_lines, "line"),
                hunk.new_start - 1
            ),
            1 => format!("line {}", hunk.new_start),
            n => format!("lines {} to {}", hunk.new_start, hunk.new_start + n - 1),
        })
        .collect();
    if hunks.len() > NAMED_HUNKS {
        words.push(format!("and {} more", hunks.len() - NAMED_HUNKS));
    }
    words.join(", ")
}

/// Prints what differs between the confirmed recipe and the newest one as last fetched, file by
/// file, and the newest commit with the command that accepts it. It stores that commit as the
/// one `accept` takes, and changes nothing else.
fn diff(host: &impl Host, name: &str) -> Exit {
    let failed = |why: String| {
        host.say(&format!("{name}: error: {why}"));
        Exit::Fault
    };
    let clone = match host.recipe_clone(name) {
        Ok(clone) => clone,
        Err(e) => return failed(e.to_string()),
    };
    let newest = match newest_commit(host, &clone) {
        Ok(newest) => newest,
        Err(why) => return failed(format!("{why}; run sysup aur {name} first")),
    };
    let new = match recipe_at(host, &clone, &newest) {
        Ok(recipe) => recipe,
        Err(failure) => return failed(failure.diff_error("newest")),
    };
    let confirmed = match confirmed_commit(host, name) {
        Ok(confirmed) => confirmed,
        Err(why) => return failed(why),
    };
    let old = match &confirmed {
        Some(confirmed) => {
            host.say(&format!("{name}: the confirmed recipe: {confirmed}"));
            match recipe_at(host, &clone, confirmed) {
                Ok(recipe) => recipe,
                Err(failure) => return failed(failure.diff_error("confirmed")),
            }
        }
        None => {
            host.say(&format!(
                "{name}: no recipe of it is confirmed yet: every file of the newest one is shown whole"
            ));
            Recipe::new()
        }
    };
    host.say(&format!("{name}: the newest recipe: {newest}"));
    let names: std::collections::BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let listed: Vec<String> = names
        .iter()
        .map(|file| {
            let state = match (old.get(*file), new.get(*file)) {
                (Some(a), Some(b)) if a == b => "the same",
                (Some(_), Some(_)) => "changed",
                (None, _) => "new",
                (_, None) => "removed",
            };
            let not_compared = if *file == SRCINFO {
                "; not compared and not used"
            } else {
                ""
            };
            format!("{file} ({state}{not_compared})")
        })
        .collect();
    host.say(&format!("{name}: files: {}", listed.join(", ")));
    for file in names.into_iter().filter(|file| *file != SRCINFO) {
        let (old_file, new_file) = (old.get(file), new.get(file));
        if old_file == new_file {
            continue;
        }
        if let (Some(a), Some(b)) = (old_file, new_file)
            && a.executable != b.executable
        {
            host.say(&format!(
                "--- {file}: executable before: {}, now: {}",
                a.executable, b.executable
            ));
        }
        for hunk in line_changes(file_text(old_file), file_text(new_file)) {
            host.say(&hunk_text(
                file,
                &hunk,
                file_text(old_file),
                file_text(new_file),
            ));
        }
    }
    let shown = host.write_recipe_record(
        name,
        RecipeRecord::ShownCommit,
        Some(&format!("{newest}\n")),
    );
    if let Err(e) = shown {
        return failed(format!(
            "the commit shown could not be stored for accept ({e})"
        ));
    }
    host.say(&format!(
        "{name}: after a look, take it: sysup aur accept {name} {newest}"
    ));
    Exit::Done
}

/// A file's text; none for a side that does not have the file.
fn file_text(side: Option<&RecipeFile>) -> &str {
    side.map(|file| file.text.as_str()).unwrap_or_default()
}

/// One run of differing lines: a head with the lines on each side, then the confirmed lines with
/// `-` and the newest with `+`, every character a terminal would hide shown as `<U+XXXX>`.
fn hunk_text(file: &str, hunk: &Hunk, old: &str, new: &str) -> String {
    let lines = |text: &str, start: usize, n: usize, mark: char| -> Vec<String> {
        text.split_inclusive('\n')
            .skip(start.saturating_sub(1))
            .take(n)
            .map(|line| match line.strip_suffix('\n') {
                Some(line) => format!("{mark}{}", revealed(line)),
                None => format!("{mark}{} <no line end>", revealed(line)),
            })
            .collect()
    };
    let side = |start: usize, n: usize| match n {
        0 => format!("none after line {}", start.saturating_sub(1)),
        1 => format!("line {start}"),
        n => format!("lines {start} to {}", start + n - 1),
    };
    let mut text = vec![format!(
        "--- {file}: confirmed {}, newest {}",
        side(hunk.old_start, hunk.old_lines),
        side(hunk.new_start, hunk.new_lines)
    )];
    text.extend(lines(old, hunk.old_start, hunk.old_lines, '-'));
    text.extend(lines(new, hunk.new_start, hunk.new_lines, '+'));
    text.join("\n")
}

/// Text with every control character but the tab, and every character that turns text around or
/// takes no room, written as `<U+XXXX>`, so that a reader sees what the recipe holds.
fn revealed(text: &str) -> String {
    text.chars()
        .map(|c| {
            if (c.is_control() && c != '\t') || turns_or_hides(c) {
                format!("<U+{:04X}>", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// Stores the commit as confirmed when it is one of the recipe's commits as last fetched and the
/// one `sysup aur diff` showed last, so that a commit fetched after that `diff` is never taken
/// unread. Nothing is built: the next `sysup aur NAME` builds from it, under the same wait.
fn accept(host: &impl Host, name: &str, commit: &str) -> Exit {
    let failed = |why: String| {
        host.say(&format!("{name}: NOT CONFIRMED: {why}; nothing stored"));
        Exit::Fault
    };
    let clone = match host.recipe_clone(name) {
        Ok(clone) => clone,
        Err(e) => return failed(e.to_string()),
    };
    let history = match host.output(&Call::new(GIT, &["-C", &clone, "rev-list", BRANCH])) {
        Ok(history) => history,
        Err(why) => {
            return failed(format!(
                "the recipe's history cannot be read ({why}); run sysup aur {name} first"
            ));
        }
    };
    if !history.lines().any(|line| line == commit) {
        return failed(format!(
            "{commit} is not a commit of the recipe as last fetched"
        ));
    }
    match host.read_recipe_record(name, RecipeRecord::ShownCommit) {
        Ok(Some(shown)) if shown.trim() == commit => {}
        Ok(Some(shown)) => {
            return failed(format!(
                "sysup aur diff {name} showed {} last, not {commit}; run sysup aur diff {name} again and read it",
                printable(shown.trim())
            ));
        }
        Ok(None) => {
            return failed(format!(
                "sysup aur diff {name} has shown no commit yet; run it and read it first"
            ));
        }
        Err(e) => return failed(e.to_string()),
    }
    let stored = host.write_recipe_record(
        name,
        RecipeRecord::ConfirmedCommit,
        Some(&format!("{commit}\n")),
    );
    if let Err(e) = stored {
        return failed(e.to_string());
    }
    host.say(&format!(
        "{name}: {commit} is the confirmed recipe now; nothing is built now: the next sysup aur run builds from it once the recipe is a week old"
    ));
    if let Err(e) = host.write_recipe_record(name, RecipeRecord::HeldOrWaitingLine, None) {
        host.say(&format!(
            "{name}: note: the last run's line for sysup status could not be removed ({e})"
        ));
    }
    Exit::Done
}

/// The held and waiting lines of the last `sysup aur` run, one for each recipe that has a
/// confirmed commit; read from what that run stored, without the network.
pub fn status_lines(host: &impl Host) -> Vec<String> {
    let names = match host.recorded_recipes() {
        Ok(names) => names,
        Err(e) => return vec![format!("aur: note: {e}; no held or waiting line shown")],
    };
    let mut lines = Vec::new();
    for name in names {
        let read = |record| host.read_recipe_record(&name, record);
        match (
            read(RecipeRecord::ConfirmedCommit),
            read(RecipeRecord::HeldOrWaitingLine),
        ) {
            (Ok(Some(_)), Ok(Some(line))) => lines.push(printable(line.trim_end())),
            (Err(e), _) | (_, Err(e)) => lines.push(format!("aur: note: {e}")),
            _ => {}
        }
    }
    lines
}
