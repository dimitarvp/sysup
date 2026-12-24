//! `sysup rebuild`: builds and installs a Flatpak program again that was built on this machine from
//! its maker's `.deb`, when the maker has published another one. The program's AUR recipe names the
//! newest release; it is read as text and never run.

use crate::aur::{AurFailure, GIT, RECIPE_READ_LIMIT, fetch_recipe, newest_commit};
use crate::flatpak::{commit_in, user_commit};
use crate::host::{
    Call, FetchFailure, Host, LoggedFailure, OutputFailure, RebuildRecord, SOURCES_FOLDER,
};
use crate::package::{checksum, https_address, plain_file_name, plain_version, sha256_hex, shown};
use crate::recipe::{PKGBUILD, split_version, unquoted};
use crate::{Exit, printable};
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

const FLATPAK_BUILDER: &str = "/usr/bin/flatpak-builder";
/// The largest `.deb` sysup takes.
const DEB_LIMIT: u64 = 1024 * 1024 * 1024;
/// The time limit for the whole download.
const DEB_TIME: Duration = Duration::from_secs(15 * 60);
/// The time limit for the build and the installation.
const BUILD_TIME: Duration = Duration::from_secs(30 * 60);
/// The longest address sysup takes from a recipe.
const ADDRESS_LIMIT: usize = 2000;
/// The longest program id: it names a folder.
const APP_ID_LIMIT: usize = 255;

/// The command line after `rebuild`.
pub struct Request {
    app: String,
    /// The recipe's name on the AUR; the build takes the `.deb` as `NAME.deb`.
    recipe: String,
    /// How the `.deb`'s address must start: `https://`, a host, `/`, then any path.
    from: String,
    /// The absolute path of the flatpak-builder manifest.
    manifest: String,
}

impl Request {
    /// `--recipe NAME --from PREFIX --manifest FILE APP_ID`, the options in any order. None for a
    /// wrong call.
    pub fn parse(args: &[String]) -> Option<Request> {
        let (app, options) = args.split_last()?;
        let (mut recipe, mut from, mut manifest) = (None, None, None);
        for pair in options.chunks(2) {
            let [option, value] = pair else { return None };
            let slot = match option.as_str() {
                "--recipe" => &mut recipe,
                "--from" => &mut from,
                "--manifest" => &mut manifest,
                _ => return None,
            };
            if slot.replace(value.clone()).is_some() {
                return None;
            }
        }
        let request = Request {
            app: app.clone(),
            recipe: recipe?,
            from: from?,
            manifest: manifest?,
        };
        let fits = plain_app_id(&request.app)
            && plain_file_name(&request.recipe)
            && https_address(&request.from)
            && request.from.matches('/').count() > 2
            && request.from.chars().all(in_an_address)
            && request.manifest.starts_with('/');
        fits.then_some(request)
    }

    /// The host of `--from`.
    fn server(&self) -> &str {
        self.from.split('/').nth(2).unwrap_or_default()
    }

    /// The `.deb`'s file name among the build's sources.
    fn deb(&self) -> String {
        format!("{}.deb", self.recipe)
    }

    /// The manifest's file name among the build's sources.
    fn manifest_name(&self) -> &str {
        let name = Path::new(&self.manifest).file_name();
        name.and_then(OsStr::to_str).unwrap_or_default()
    }
}

/// `A-Z a-z 0-9 . _ -`, not starting with `.` or `-`, at most 255 bytes.
fn plain_app_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= APP_ID_LIMIT
        && !text.starts_with(['.', '-'])
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// The characters an address may hold.
fn in_an_address(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._~+%/:-".contains(c)
}

/// How a run ended: the words after `rebuild APP_ID: `, the exit code, and whether `sysup status`
/// repeats the line.
struct Ending {
    words: String,
    exit: Exit,
    kept: bool,
}

impl Ending {
    fn done(words: impl Into<String>) -> Ending {
        Ending {
            words: words.into(),
            exit: Exit::Done,
            kept: false,
        }
    }

    fn no_answer(who: &str, why: &str) -> Ending {
        Ending {
            kept: true,
            ..Ending::done(format!("{who} ({why}); nothing changed"))
        }
    }

    fn not_updated(why: impl Into<String>) -> Ending {
        Ending {
            words: format!("NOT UPDATED: {}", why.into()),
            exit: Exit::Fault,
            kept: true,
        }
    }

    /// The same ending with one more thing that failed after it, which is a fault.
    fn and_failed(self, what: &str) -> Ending {
        Ending {
            words: format!("{}; {what}", self.words),
            exit: Exit::Fault,
            ..self
        }
    }
}

/// Rebuilds the program when the recipe names another release than the installed build's, and
/// says how that ended in one line.
pub fn update(host: &impl Host, request: &Request) -> Exit {
    let app = &request.app;
    let mut ending = match update_one(host, request) {
        Ok(ending) | Err(ending) => ending,
    };
    let kept = ending
        .kept
        .then(|| format!("rebuild {app}: {}\n", ending.words));
    if let Err(e) = host.write_rebuild_record(app, RebuildRecord::KeptLine, kept.as_deref()) {
        ending = ending.and_failed(&format!(
            "the line for sysup status could not be stored or removed ({e})"
        ));
    }
    host.say(&format!("rebuild {app}: {}", ending.words));
    ending.exit
}

/// The run from start to end; an `Err` is an ending reached before the last step.
fn update_one(host: &impl Host, request: &Request) -> Result<Ending, Ending> {
    let (app, recipe) = (&request.app, &request.recipe);
    let Some(installed) = user_commit(host, app).map_err(Ending::not_updated)? else {
        return Ok(Ending::done("not installed, nothing to update"));
    };
    let clone = host
        .rebuild_clone(app)
        .map_err(|e| Ending::not_updated(e.to_string()))?;
    fetch_recipe(host, &clone, recipe).map_err(|failed| match failed {
        AurFailure::NoAnswer(why) | AurFailure::NotFetched(why) => {
            Ending::no_answer("the AUR did not answer", &why)
        }
        AurFailure::NotListed => {
            Ending::not_updated(format!("the AUR has no recipe {recipe} any more"))
        }
        AurFailure::Fault(why) => Ending::not_updated(why),
    })?;
    let pkgbuild = newest_pkgbuild(host, &clone).map_err(|why| {
        Ending::not_updated(format!("the PKGBUILD of {recipe} cannot be read ({why})"))
    })?;
    let release = Release::parse(&pkgbuild, &request.from)
        .map_err(|why| Ending::not_updated(format!("the recipe {recipe} does not read: {why}")))?;
    let last = host
        .read_rebuild_record(app, RebuildRecord::LastBuild)
        .map_err(|e| Ending::not_updated(e.to_string()))?
        .and_then(|text| LastBuild::parse(&text));
    if let Some(last) = &last
        && last.sha256 == release.sha256
        && last.commit == installed
    {
        return Ok(Ending::done(format!("{} is up to date", release.version)));
    }
    let mut ending = match build_and_install(host, request, &release, &installed, last.as_ref()) {
        Ok(ending) | Err(ending) => ending,
    };
    if let Err(why) = host.remove_sources(app) {
        ending = ending.and_failed(&why);
    }
    Ok(ending)
}

/// The text of the PKGBUILD in the clone's newest commit; no other file of the recipe is read.
fn newest_pkgbuild(host: &impl Host, clone: &str) -> Result<String, String> {
    let file = format!("{}:{PKGBUILD}", newest_commit(host, clone)?);
    let read = Call::new(GIT, &["-C", clone, "cat-file", "blob", &file]);
    host.output_up_to(&read, RECIPE_READ_LIMIT)
        .map_err(|failed| match failed {
            OutputFailure::MoreThanLimit => "it is larger than 1 MiB".to_string(),
            OutputFailure::ProgramFailed(why) | OutputFailure::NotText(why) => why,
        })
}

/// What a PKGBUILD says of the maker's newest release.
struct Release {
    version: String,
    /// Where the `.deb` lies.
    address: String,
    /// The `.deb`'s checksum, in lower case.
    sha256: String,
}

impl Release {
    /// Reads the version as `sysup aur` does, and the one value of `source_x86_64` and of
    /// `sha256sums_x86_64`; the address must start with `from`. The error says what did not read.
    fn parse(pkgbuild: &str, from: &str) -> Result<Release, String> {
        let version = split_version(pkgbuild)?.version;
        let address = one_value(pkgbuild, "source_x86_64")?;
        if address.len() > ADDRESS_LIMIT {
            return Err(format!("its address is longer than {ADDRESS_LIMIT} bytes"));
        }
        let wrong = if !address.chars().all(in_an_address) {
            Some("holds more than letters, digits and . _ ~ + % / : -".to_string())
        } else if !address.starts_with(from) {
            Some(format!("does not start with {from}"))
        } else if steps_up(address) {
            Some("steps up out of a folder (..)".to_string())
        } else if !address.ends_with(".deb") {
            Some("does not end in .deb".to_string())
        } else {
            None
        };
        if let Some(wrong) = wrong {
            return Err(format!("its address {} {wrong}", shown(address)));
        }
        let sha256 = one_value(pkgbuild, "sha256sums_x86_64")?;
        if !sha256_hex(sha256) {
            return Err(format!(
                "its checksum {} is not one of 64 hexadecimal digits",
                shown(sha256)
            ));
        }
        Ok(Release {
            version,
            address: address.to_string(),
            sha256: sha256.to_ascii_lowercase(),
        })
    }
}

/// The text between the parentheses of the one top-level line `KEY=(VALUE)`, without its matching
/// quotes. Any other line that starts with the key, such as `KEY+=(…)`, counts as a second one.
fn one_value<'a>(pkgbuild: &'a str, key: &str) -> Result<&'a str, String> {
    let mut lines = (1..).zip(pkgbuild.lines()).filter_map(|(number, line)| {
        let rest = line.strip_prefix(key)?;
        let same_key = !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        same_key.then_some((number, line, rest))
    });
    let (number, line, rest) = lines
        .next()
        .ok_or_else(|| format!("it has no {key}= line"))?;
    if let Some((second, _, _)) = lines.next() {
        return Err(format!("line {second}: a second {key} line"));
    }
    rest.strip_prefix("=(")
        .and_then(|rest| rest.strip_suffix(')'))
        .map(|value| unquoted(value).1)
        .ok_or_else(|| format!("line {number}, {}, is not {key}=(VALUE)", shown(line)))
}

/// Whether a part of the address is `..`, also with its `.` or the `/` beside it written as `%XX`:
/// a server would leave the folder that `--from` names.
fn steps_up(address: &str) -> bool {
    let plain = address.to_ascii_lowercase();
    let plain = plain.replace("%2e", ".").replace("%2f", "/");
    plain.split('/').any(|part| part == "..")
}

/// The last build sysup made of a program.
struct LastBuild {
    /// The checksum of the `.deb` it was made from.
    sha256: String,
    /// That release's version.
    version: String,
    /// The Flatpak commit it installed.
    commit: String,
}

impl LastBuild {
    /// Reads the three lines `text` writes. None for any other text: the program is then built
    /// again, as if sysup had never built it.
    fn parse(text: &str) -> Option<LastBuild> {
        let lines: Vec<&str> = text.lines().collect();
        let [sha256, version, commit] = lines.as_slice() else {
            return None;
        };
        let commit = commit_in(commit)?;
        (sha256_hex(sha256) && plain_version(version)).then(|| LastBuild {
            sha256: sha256.to_string(),
            version: version.to_string(),
            commit,
        })
    }

    fn text(&self) -> String {
        format!("{}\n{}\n{}\n", self.sha256, self.version, self.commit)
    }
}

/// Gathers the sources, downloads the `.deb` and checks it, builds and installs the program, reads
/// the installed commit back and records the build.
fn build_and_install(
    host: &impl Host,
    request: &Request,
    release: &Release,
    installed: &str,
    last: Option<&LastBuild>,
) -> Result<Ending, Ending> {
    let (app, deb, version) = (&request.app, request.deb(), &release.version);
    // The manifest's folder is read first: one that cannot be built from costs no download.
    let folder = host
        .fresh_sources(app, &request.manifest, &deb)
        .map_err(|e| Ending::not_updated(e.to_string()))?;
    let sources = format!("{folder}/{SOURCES_FOLDER}");
    download(host, request, release, &format!("{sources}/{deb}"))?;
    build(host, request, &folder, &sources)?;
    let ended = "flatpak-builder ended without an error, but";
    let commit = match user_commit(host, app) {
        Ok(Some(now)) if now != installed => now,
        Ok(Some(_)) => {
            return Err(Ending::not_updated(format!(
                "{ended} the installed build of {app} is the one from before (does the manifest build another program?)"
            )));
        }
        Ok(None) => {
            return Err(Ending::not_updated(format!(
                "{ended} {app} is not installed any more"
            )));
        }
        Err(why) => return Err(Ending::not_updated(format!("{ended} {why}"))),
    };
    let build = LastBuild {
        sha256: release.sha256.clone(),
        version: version.clone(),
        commit,
    };
    host.write_rebuild_record(app, RebuildRecord::LastBuild, Some(&build.text()))
        .map_err(|e| {
            Ending::not_updated(format!(
                "{version} is installed, but that could not be recorded ({e}); the next run builds it again"
            ))
        })?;
    let what = match last.filter(|last| last.sha256 != release.sha256) {
        Some(last) => format!("{} -> {version} installed", last.version),
        None => format!("{version} installed (the build before was not made by sysup)"),
    };
    Ok(Ending::done(format!(
        "{what}; a running {app} keeps its old build until it is started again"
    )))
}

/// Downloads the release's `.deb` to `path` and checks it against the recipe's checksum.
fn download(
    host: &impl Host,
    request: &Request,
    release: &Release,
    path: &str,
) -> Result<(), Ending> {
    let server = request.server();
    let size = host
        .fetch_to(&release.address, path, DEB_LIMIT, DEB_TIME)
        .map_err(|failed| match failed {
            FetchFailure::NoAnswer(why) => {
                Ending::no_answer(&format!("{server} did not answer for the .deb"), &why)
            }
            FetchFailure::CertificateNotAccepted(why) => {
                Ending::not_updated(format!("the TLS connection to {server} failed ({why})"))
            }
            FetchFailure::NotStored(why) => {
                Ending::not_updated(format!("the .deb could not be stored ({why})"))
            }
        })?;
    if size > DEB_LIMIT {
        return Err(Ending::not_updated(
            "the .deb is larger than 1 GiB; sysup reads no more",
        ));
    }
    let sha256 = checksum(host, path).map_err(Ending::not_updated)?;
    if sha256 != release.sha256 {
        return Err(Ending::not_updated(format!(
            "the sha256 of {} is {sha256}, the recipe names {}",
            request.deb(),
            release.sha256
        )));
    }
    Ok(())
}

/// Runs flatpak-builder on the sources. Its state and the build's folder stay in the program's
/// cache folder: Flatpak's record of where the program came from points into the state.
fn build(host: &impl Host, request: &Request, folder: &str, sources: &str) -> Result<(), Ending> {
    let call = Call::new(
        FLATPAK_BUILDER,
        &[
            "--user",
            "--install",
            "--force-clean",
            &format!("--state-dir={folder}/state"),
            &format!("{folder}/build"),
            &format!("{sources}/{}", request.manifest_name()),
        ],
    );
    let log = format!("{folder}/build.log");
    let (how, last_line) = match host.run_logged(&call, folder, &log, BUILD_TIME) {
        Ok(()) => return Ok(()),
        Err(LoggedFailure::NotRun(why)) => {
            return Err(Ending::not_updated(format!(
                "flatpak-builder could not be run ({why})"
            )));
        }
        Err(LoggedFailure::Failed { status, last_line }) => {
            (format!("failed ({status})"), last_line)
        }
        Err(LoggedFailure::TimeLimit { last_line }) => (
            format!(
                "ran longer than {} minutes and was ended with everything it started",
                BUILD_TIME.as_secs() / 60
            ),
            last_line,
        ),
    };
    let log = if last_line.is_empty() {
        format!("its log is empty: {log}")
    } else {
        format!("the last line of its log: {last_line}; the log: {log}")
    };
    Err(Ending::not_updated(format!("flatpak-builder {how}; {log}")))
}

/// The line of each program whose last `sysup rebuild` run did not end well; read from what that
/// run stored, without the network.
pub fn status_lines(host: &impl Host) -> Vec<String> {
    let apps = match host.recorded_rebuilds() {
        Ok(apps) => apps,
        Err(e) => return vec![format!("rebuild: note: {e}; no kept line shown")],
    };
    apps.iter()
        .filter_map(
            |app| match host.read_rebuild_record(app, RebuildRecord::KeptLine) {
                Ok(line) => line.map(|line| printable(line.trim_end())),
                Err(e) => Some(format!("rebuild: note: {e}")),
            },
        )
        .collect()
}
