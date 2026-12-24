//! Everything that touches the machine: the clock, files, program calls, the network, the terminal.

use crate::recipe::Recipe;
use crate::{Error, child, printable};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use std::cell::OnceCell;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Found on the PATH: where sudo lives differs between sudo and sudo-rs.
pub const SUDO: &str = "sudo";
const NETWORK_TIME_LIMIT: Duration = Duration::from_secs(20);
/// The most of one answer sysup reads: Arch's news feed is some 30 kB.
const ANSWER_LIMIT: usize = 2 * 1024 * 1024;
const MARK_FILE: &str = "news_seen";
/// The folder, inside sysup's cache folder, that holds the files `sysup package` fetches.
const FETCHED_FOLDER: &str = "package";
/// The folder, inside sysup's state folder and inside its cache folder, that holds a folder per
/// AUR recipe: its clone and records in the state folder, its build folder in the cache folder.
const RECIPES_FOLDER: &str = "aur";
/// The clone of a recipe's repository, inside the recipe's folder.
const CLONE_FOLDER: &str = "recipe.git";
/// The folder, inside sysup's state folder and inside its cache folder, that holds a folder per
/// program `sysup rebuild` builds: the recipe's clone and the records in the state folder, the
/// build's folders in the cache folder.
const REBUILDS_FOLDER: &str = "rebuild";
/// The folder with the files a rebuild is made from, inside the program's cache folder.
pub const SOURCES_FOLDER: &str = "sources";
/// The most files a manifest's folder may hold.
const SOURCES_LIMIT: usize = 64;
/// The largest file a manifest's folder may hold.
const SOURCE_SIZE_LIMIT: u64 = 1024 * 1024;

/// What sysup records for an AUR recipe beside its clone, one file each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecipeRecord {
    /// The commit of the recipe last confirmed: by its own install, or by `sysup aur accept`.
    ConfirmedCommit,
    /// The line of the last run when the recipe was held or waited, for `sysup status`.
    HeldOrWaitingLine,
    /// The newest commit that `sysup aur diff` showed last: the one commit `accept` takes.
    ShownCommit,
    /// The AUR's version and the newest PKGBUILD's when they differed, and the day sysup first
    /// saw that pair.
    VersionDifference,
}

impl RecipeRecord {
    fn file_name(self) -> &'static str {
        match self {
            RecipeRecord::ConfirmedCommit => "confirmed_commit",
            RecipeRecord::HeldOrWaitingLine => "held_or_waiting_line",
            RecipeRecord::ShownCommit => "shown_commit",
            RecipeRecord::VersionDifference => "version_difference",
        }
    }
}

/// What sysup records for a program that `sysup rebuild` builds, one file each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebuildRecord {
    /// The release the last build was made from and the Flatpak commit it installed.
    LastBuild,
    /// The line of the last run when it did not end well, for `sysup status`.
    KeptLine,
}

impl RebuildRecord {
    fn file_name(self) -> &'static str {
        match self {
            RebuildRecord::LastBuild => "last_build",
            RebuildRecord::KeptLine => "kept_line",
        }
    }
}

/// One program call; `as_root` runs it through `sudo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub as_root: bool,
    pub program: &'static str,
    pub args: Vec<String>,
}

impl Call {
    pub fn new(program: &'static str, args: &[&str]) -> Call {
        Call {
            as_root: false,
            program,
            args: args.iter().map(ToString::to_string).collect(),
        }
    }

    pub fn with_sudo(self) -> Call {
        Call {
            as_root: true,
            ..self
        }
    }
}

impl fmt::Display for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.as_root {
            f.write_str("sudo ")?;
        }
        f.write_str(self.program)?;
        for arg in &self.args {
            write!(f, " {arg}")?;
        }
        Ok(())
    }
}

/// Every error text a `Host` gives is already cleaned for the terminal.
pub trait Host {
    /// Today's date in the machine's time zone.
    fn today(&self) -> Date;
    /// The time now.
    fn now(&self) -> Timestamp;
    /// One line (or several) for the owner.
    fn say(&self, text: &str);
    /// A file's text; an error when it is not a regular file (the server list, and the second
    /// file sysup writes beside it).
    fn read_file(&self, path: &str) -> Result<String, Error>;
    /// The mark file's bytes; empty when there is no such file.
    fn read_mark(&self) -> Result<Vec<u8>, Error>;
    /// Replaces the mark file: a temporary file, flushed to disk, then a rename.
    fn write_mark(&self, text: &str) -> Result<(), Error>;
    /// The body of an HTTP 200 answer of at most 2 MiB.
    fn get(&self, url: &str) -> Result<String, String>;
    /// The status of a HEAD request.
    fn head(&self, url: &str) -> Result<u16, String>;
    /// Runs a program whose output sysup reads, in the C locale so that its labels are not
    /// translated; its standard output, or the last line of its error output.
    fn output(&self, call: &Call) -> Result<String, String>;
    /// As `output`, but at most `limit` bytes of standard output are read: a program that writes
    /// more is ended there. Its error output never reaches the terminal.
    fn output_up_to(&self, call: &Call, limit: u64) -> Result<String, OutputFailure>;
    /// Runs a program on the owner's terminal (sudo may ask for a password there).
    fn run(&self, call: &Call) -> Result<(), String>;
    /// Runs a program on the owner's terminal with `input` on its standard input.
    fn run_with_input(&self, call: &Call, input: &str) -> Result<(), String>;
    /// The machine's time zone, in which a time becomes a calendar day.
    fn time_zone(&self) -> TimeZone;
    /// Writes the body of an HTTP 200 answer into the file `name` of sysup's folder for fetched
    /// files, which only the owner can enter and one run at a time uses; reading stops after
    /// `limit` + 1 bytes.
    fn fetch(&self, url: &str, name: &str, limit: u64) -> Result<Fetched, FetchFailure>;
    /// Removes the file `name` this run fetched from sysup's folder for fetched files; a missing
    /// file is no error.
    fn remove_fetched(&self, name: &str) -> Result<(), String>;
    /// The folder for the clone of the AUR recipe `name`, inside the recipe's folder in sysup's
    /// state folder, which is made (mode 700) when missing; git makes the clone itself.
    fn recipe_clone(&self, name: &str) -> Result<String, Error>;
    /// What is recorded for the recipe `name`; None when nothing is.
    fn read_recipe_record(&self, name: &str, record: RecipeRecord)
    -> Result<Option<String>, Error>;
    /// Replaces the record: a temporary file, flushed to disk, then a rename. None removes it.
    fn write_recipe_record(
        &self,
        name: &str,
        record: RecipeRecord,
        text: Option<&str>,
    ) -> Result<(), Error>;
    /// The names of the recipes that have a folder in sysup's state folder.
    fn recorded_recipes(&self) -> Result<Vec<String>, Error>;
    /// Writes the files into a fresh build folder for the recipe `name` (one left by an earlier
    /// run is removed first) and gives the folder's path.
    fn fresh_build_folder(&self, name: &str, files: &Recipe) -> Result<String, Error>;
    /// Removes the build folder of the recipe `name`; a missing one is no error.
    fn remove_build_folder(&self, name: &str) -> Result<(), String>;
    /// The folder for the clone of the recipe that the Flatpak program `app` is rebuilt from, apart
    /// from `sysup aur`'s clones; its parent is made (mode 700) when missing.
    fn rebuild_clone(&self, app: &str) -> Result<String, Error>;
    /// What is recorded for the rebuilt program `app`; None when nothing is.
    fn read_rebuild_record(
        &self,
        app: &str,
        record: RebuildRecord,
    ) -> Result<Option<String>, Error>;
    /// Replaces the record: a temporary file, flushed to disk, then a rename. None removes it.
    fn write_rebuild_record(
        &self,
        app: &str,
        record: RebuildRecord,
        text: Option<&str>,
    ) -> Result<(), Error>;
    /// The programs that have a folder of `sysup rebuild` in sysup's state folder.
    fn recorded_rebuilds(&self) -> Result<Vec<String>, Error>;
    /// Copies the regular files of the manifest's folder into the fresh folder `sources` of the
    /// program's cache folder (one left by an earlier run is removed first) and gives the cache
    /// folder's path. A folder that holds anything else, more than 64 files, a file above 1 MiB,
    /// a file named `download` or no manifest is an error.
    fn fresh_sources(&self, app: &str, manifest: &str, download: &str) -> Result<String, Error>;
    /// Removes the folder `sources` of the program's cache folder; a missing one is no error.
    fn remove_sources(&self, app: &str) -> Result<(), String>;
    /// Writes the body of an HTTP 200 answer into the file at `path`; reading stops after `limit` +
    /// 1 bytes, and the whole call ends within `time`. Gives the bytes written.
    fn fetch_to(
        &self,
        url: &str,
        path: &str,
        limit: u64,
        time: Duration,
    ) -> Result<u64, FetchFailure>;
    /// Runs a program in `folder` in the caller's environment, its whole output in the file `log`,
    /// which is replaced; at the limit it is ended with everything it started.
    fn run_logged(
        &self,
        call: &Call,
        folder: &str,
        log: &str,
        limit: Duration,
    ) -> Result<(), LoggedFailure>;
}

/// A file in sysup's folder for fetched files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    pub path: String,
    /// The bytes written: at most the limit + 1, so a size above the limit means a longer body.
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchFailure {
    /// No HTTP 200 answer, or the answer broke off.
    NoAnswer(String),
    /// The TLS connection failed: the repository's certificate was not accepted, or the
    /// handshake failed.
    CertificateNotAccepted(String),
    /// The folder or the file could not be made or written.
    NotStored(String),
}

/// How a program with a log did not end well; `last_line` is the log's last line that is not blank,
/// cleaned, and empty when there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoggedFailure {
    /// The log could not be made or the program could not be run: why, cleaned.
    NotRun(String),
    /// It ended with another status than 0.
    Failed { status: String, last_line: String },
    /// It ran past the limit and was ended.
    TimeLimit { last_line: String },
}

/// Why `output_up_to` gives no text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputFailure {
    /// The program wrote more than the limit and was ended.
    MoreThanLimit,
    /// The program did not start or failed: why, cleaned.
    ProgramFailed(String),
    /// The program ended 0, but its output is not UTF-8 text: which program wrote it.
    NotText(String),
}

pub struct RealHost {
    agent: ureq::Agent,
    /// `$XDG_CACHE_HOME/sysup/package`, or `~/.cache/sysup/package` when that is unset, empty or
    /// relative.
    fetched_dir: Result<PathBuf, Error>,
    /// The lock on that folder, taken at its first use and held until the process ends.
    fetched_lock: OnceCell<fs::File>,
    /// `$XDG_STATE_HOME/sysup/aur`, or `~/.local/state/sysup/aur`: a folder per AUR recipe.
    recipes_dir: Result<PathBuf, Error>,
    /// `$XDG_CACHE_HOME/sysup/aur`, or `~/.cache/sysup/aur`: the recipes' build folders.
    builds_dir: Result<PathBuf, Error>,
    /// `$XDG_STATE_HOME/sysup/rebuild`, or `~/.local/state/sysup/rebuild`: a folder per program.
    rebuild_state_dir: Result<PathBuf, Error>,
    /// `$XDG_CACHE_HOME/sysup/rebuild`, or `~/.cache/sysup/rebuild`: a folder per program.
    rebuild_cache_dir: Result<PathBuf, Error>,
}

impl RealHost {
    pub fn new() -> RealHost {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(NETWORK_TIME_LIMIT))
            .http_status_as_error(false)
            .tls_config(tls)
            .build();
        let cache = sysup_dir("XDG_CACHE_HOME", ".cache");
        let state = sysup_dir("XDG_STATE_HOME", ".local/state");
        let inside = |dir: &Result<PathBuf, Error>, folder: &str| {
            dir.as_ref()
                .map(|dir| dir.join(folder))
                .map_err(Error::clone)
        };
        RealHost {
            agent: ureq::Agent::new_with_config(config),
            fetched_dir: inside(&cache, FETCHED_FOLDER),
            fetched_lock: OnceCell::new(),
            recipes_dir: inside(&state, RECIPES_FOLDER),
            builds_dir: inside(&cache, RECIPES_FOLDER),
            rebuild_state_dir: inside(&state, REBUILDS_FOLDER),
            rebuild_cache_dir: inside(&cache, REBUILDS_FOLDER),
        }
    }

    /// The real host with sysup's state and cache folders inside `folder`, for a test.
    #[cfg(test)]
    pub fn in_folder(folder: &Path) -> RealHost {
        RealHost {
            fetched_dir: Ok(folder.join("cache").join(FETCHED_FOLDER)),
            recipes_dir: Ok(folder.join("state").join(RECIPES_FOLDER)),
            builds_dir: Ok(folder.join("cache").join(RECIPES_FOLDER)),
            rebuild_state_dir: Ok(folder.join("state").join(REBUILDS_FOLDER)),
            rebuild_cache_dir: Ok(folder.join("cache").join(REBUILDS_FOLDER)),
            ..RealHost::new()
        }
    }

    /// Where the recipe `name` has its folder in the state folder.
    fn recipe_folder(&self, name: &str) -> Result<PathBuf, Error> {
        Ok(self.recipes_dir.clone()?.join(one_path_part(name)?))
    }

    /// Where the rebuilt program `app` has its folder in the state folder.
    fn rebuild_state(&self, app: &str) -> Result<PathBuf, Error> {
        Ok(self.rebuild_state_dir.clone()?.join(one_path_part(app)?))
    }

    /// Where the rebuilt program `app` has its folder in the cache folder.
    fn rebuild_cache(&self, app: &str) -> Result<PathBuf, Error> {
        Ok(self.rebuild_cache_dir.clone()?.join(one_path_part(app)?))
    }

    /// `$XDG_STATE_HOME/sysup`, or `~/.local/state/sysup` when that is unset, empty or relative.
    fn state_dir(&self) -> Result<PathBuf, Error> {
        sysup_dir("XDG_STATE_HOME", ".local/state")
    }

    fn ensure_state_dir(&self) -> Result<PathBuf, Error> {
        let dir = self.state_dir()?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| {
                Error::new(cleaned(format!(
                    "could not make the folder {} ({e})",
                    dir.display()
                )))
            })?;
        Ok(dir)
    }
}

impl Host for RealHost {
    fn today(&self) -> Date {
        jiff::ZonedDateTime::now().date()
    }

    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn say(&self, text: &str) {
        // A closed terminal must not stop sysup half way through a step.
        let _ = writeln!(io::stdout().lock(), "{text}");
    }

    fn read_file(&self, path: &str) -> Result<String, Error> {
        read_regular_file(path)
    }

    fn read_mark(&self) -> Result<Vec<u8>, Error> {
        let path = self.state_dir()?.join(MARK_FILE);
        match fs::read(&path) {
            Ok(bytes) => Ok(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(Error::new(cleaned(format!(
                "could not read {} ({e})",
                path.display()
            )))),
        }
    }

    fn write_mark(&self, text: &str) -> Result<(), Error> {
        let dir = self.ensure_state_dir()?;
        let (temp, path) = (dir.join(format!("{MARK_FILE}.new")), dir.join(MARK_FILE));
        fs::File::create(&temp)
            .and_then(|mut file| {
                file.write_all(text.as_bytes())?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&temp, &path))
            .map_err(|e| Error::new(cleaned(format!("could not write {} ({e})", path.display()))))
    }

    fn get(&self, url: &str) -> Result<String, String> {
        let mut answer = self.agent.get(url).call().map_err(cleaned)?;
        match answer.status().as_u16() {
            200 => read_limited(answer.body_mut().as_reader()),
            status => Err(format!("HTTP {status}")),
        }
    }

    fn head(&self, url: &str) -> Result<u16, String> {
        let answer = self.agent.head(url).call().map_err(cleaned)?;
        Ok(answer.status().as_u16())
    }

    fn output(&self, call: &Call) -> Result<String, String> {
        let out = command(call)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| cleaned(format!("{} did not start ({e})", call.program)))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let last = stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            return Err(cleaned(format!("{}: {}", out.status, last.trim())));
        }
        String::from_utf8(out.stdout)
            .map_err(|_| format!("{} wrote text that is not UTF-8", call.program))
    }

    fn output_up_to(&self, call: &Call, limit: u64) -> Result<String, OutputFailure> {
        let failed = |why: String| OutputFailure::ProgramFailed(cleaned(why));
        let program = call.program;
        let mut child = command(call)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| failed(format!("{program} did not start ({e})")))?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        // The error output is read beside the standard output, so that neither pipe fills up.
        let (read, last_error) = std::thread::scope(|scope| {
            let last_error = scope.spawn(|| stderr.map(last_line).unwrap_or_default());
            let mut out = Vec::new();
            let read = match stdout {
                Some(stdout) => stdout.take(limit.saturating_add(1)).read_to_end(&mut out),
                None => Err(io::Error::other("no pipe")),
            };
            if out.len() as u64 > limit {
                let _ = child.kill();
            }
            (read.map(|_| out), last_error.join().unwrap_or_default())
        });
        let status = child
            .wait()
            .map_err(|e| failed(format!("{program} could not be waited for ({e})")))?;
        let out = read.map_err(|e| failed(format!("the output of {program} broke off ({e})")))?;
        if out.len() as u64 > limit {
            return Err(OutputFailure::MoreThanLimit);
        }
        if !status.success() {
            return Err(failed(format!("{status}: {last_error}")));
        }
        String::from_utf8(out).map_err(|_| {
            OutputFailure::NotText(cleaned(format!("{program} wrote text that is not UTF-8")))
        })
    }

    fn run(&self, call: &Call) -> Result<(), String> {
        let status = command(call)
            .status()
            .map_err(|e| cleaned(format!("{} did not start ({e})", call.program)))?;
        if status.success() {
            Ok(())
        } else {
            Err(status.to_string())
        }
    }

    fn run_with_input(&self, call: &Call, input: &str) -> Result<(), String> {
        let mut child = command(call)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| cleaned(format!("{} did not start ({e})", call.program)))?;
        // Dropping the pipe at the end of this statement ends the program's input.
        let handed = match child.stdin.take() {
            Some(mut pipe) => pipe
                .write_all(input.as_bytes())
                .map_err(|e| cleaned(format!("its input could not be written ({e})"))),
            None => Err("its input could not be opened".to_string()),
        };
        let status = child
            .wait()
            .map_err(|e| cleaned(format!("{} could not be waited for ({e})", call.program)))?;
        handed?;
        if status.success() {
            Ok(())
        } else {
            Err(status.to_string())
        }
    }

    fn time_zone(&self) -> TimeZone {
        TimeZone::system()
    }

    fn fetch(&self, url: &str, name: &str, limit: u64) -> Result<Fetched, FetchFailure> {
        let not_stored = |e: Error| FetchFailure::NotStored(e.to_string());
        let dir = self.fetched_dir.clone().map_err(not_stored)?;
        make_private_folder(&dir).map_err(not_stored)?;
        if self.fetched_lock.get().is_none() {
            let lock = lock_folder(&dir).map_err(not_stored)?;
            let _ = self.fetched_lock.set(lock);
        }
        let path = path_text(&dir.join(name)).map_err(not_stored)?;
        let size = self.fetch_to(url, &path, limit, NETWORK_TIME_LIMIT)?;
        Ok(Fetched {
            path: cleaned(path),
            size,
        })
    }

    fn remove_fetched(&self, name: &str) -> Result<(), String> {
        // A run without the lock stored nothing; the files there are another run's.
        if self.fetched_lock.get().is_none() {
            return Ok(());
        }
        let path = self
            .fetched_dir
            .as_ref()
            .map_err(Error::to_string)?
            .join(name);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(cleaned(format!(
                "could not remove {} ({e})",
                path.display()
            ))),
        }
    }

    fn recipe_clone(&self, name: &str) -> Result<String, Error> {
        clone_in(&self.recipe_folder(name)?)
    }

    fn read_recipe_record(
        &self,
        name: &str,
        record: RecipeRecord,
    ) -> Result<Option<String>, Error> {
        read_record(&self.recipe_folder(name)?, record.file_name())
    }

    fn write_recipe_record(
        &self,
        name: &str,
        record: RecipeRecord,
        text: Option<&str>,
    ) -> Result<(), Error> {
        write_record(&self.recipe_folder(name)?, record.file_name(), text)
    }

    fn recorded_recipes(&self) -> Result<Vec<String>, Error> {
        folders_in(&self.recipes_dir.clone()?)
    }

    fn fresh_build_folder(&self, name: &str, files: &Recipe) -> Result<String, Error> {
        let builds = self.builds_dir.clone()?;
        make_private_folder(&builds)?;
        let folder = builds.join(one_path_part(name)?);
        make_fresh_folder(&folder, "build folder")?;
        for (file_name, file) in files {
            let path = folder.join(one_path_part(file_name)?);
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(if file.executable { 0o755 } else { 0o644 })
                .open(&path)
                .and_then(|mut out| out.write_all(file.text.as_bytes()))
                .map_err(|e| could_not("write", &path, &e))?;
        }
        path_text(&folder)
    }

    fn remove_build_folder(&self, name: &str) -> Result<(), String> {
        self.builds_dir
            .clone()
            .and_then(|dir| Ok(dir.join(one_path_part(name)?)))
            .and_then(|folder| remove_folder(&folder, "remove the build folder"))
            .map_err(|e| e.to_string())
    }

    fn rebuild_clone(&self, app: &str) -> Result<String, Error> {
        clone_in(&self.rebuild_state(app)?)
    }

    fn read_rebuild_record(
        &self,
        app: &str,
        record: RebuildRecord,
    ) -> Result<Option<String>, Error> {
        read_record(&self.rebuild_state(app)?, record.file_name())
    }

    fn write_rebuild_record(
        &self,
        app: &str,
        record: RebuildRecord,
        text: Option<&str>,
    ) -> Result<(), Error> {
        write_record(&self.rebuild_state(app)?, record.file_name(), text)
    }

    fn recorded_rebuilds(&self) -> Result<Vec<String>, Error> {
        folders_in(&self.rebuild_state_dir.clone()?)
    }

    fn fresh_sources(&self, app: &str, manifest: &str, download: &str) -> Result<String, Error> {
        let folder = self.rebuild_cache(app)?;
        make_private_folder(&folder)?;
        let sources = folder.join(SOURCES_FOLDER);
        make_fresh_folder(&sources, "source folder")?;
        copy_sources(Path::new(manifest), download, &sources)?;
        path_text(&folder)
    }

    fn remove_sources(&self, app: &str) -> Result<(), String> {
        self.rebuild_cache(app)
            .and_then(|folder| remove_folder(&folder.join(SOURCES_FOLDER), "remove"))
            .map_err(|e| e.to_string())
    }

    fn fetch_to(
        &self,
        url: &str,
        path: &str,
        limit: u64,
        time: Duration,
    ) -> Result<u64, FetchFailure> {
        // No redirect is followed: the server answers 200 itself, and a 3xx is no answer.
        let request = self.agent.get(url).config();
        let request = request.timeout_global(Some(time)).max_redirects(0).build();
        let mut answer = request.call().map_err(fetch_failure)?;
        match answer.status().as_u16() {
            200 => {}
            status => return Err(FetchFailure::NoAnswer(format!("HTTP {status}"))),
        }
        fs::File::create(path)
            .map_err(|e| FetchFailure::NotStored(cleaned(e)))
            .and_then(|mut file| store_limited(answer.body_mut().as_reader(), &mut file, limit))
            .map_err(|failed| match failed {
                FetchFailure::NotStored(e) => {
                    FetchFailure::NotStored(format!("could not write {} ({e})", cleaned(path)))
                }
                no_answer => no_answer,
            })
    }

    fn run_logged(
        &self,
        call: &Call,
        folder: &str,
        log: &str,
        limit: Duration,
    ) -> Result<(), LoggedFailure> {
        let file = fs::File::create(log).map_err(|e| {
            LoggedFailure::NotRun(could_not("write", Path::new(log), &e).to_string())
        })?;
        let ended = child::run_with_log(command(call).current_dir(folder), &file, limit)
            .map_err(|e| LoggedFailure::NotRun(cleaned(e)))?;
        let last_line = || {
            fs::File::open(log)
                .map(|log| cleaned(last_line(log)))
                .unwrap_or_default()
        };
        match ended {
            Some(status) if status.success() => Ok(()),
            Some(status) => Err(LoggedFailure::Failed {
                status: status.to_string(),
                last_line: last_line(),
            }),
            None => Err(LoggedFailure::TimeLimit {
                last_line: last_line(),
            }),
        }
    }
}

/// The error "could not WHAT PATH (why)", cleaned.
fn could_not(what: &str, path: &Path, e: &dyn fmt::Display) -> Error {
    Error::new(cleaned(format!(
        "could not {what} {} ({e})",
        path.display()
    )))
}

/// The folder for a recipe's clone inside `folder`, which is made private when missing.
fn clone_in(folder: &Path) -> Result<String, Error> {
    make_private_folder(folder)?;
    path_text(&folder.join(CLONE_FOLDER))
}

/// The text of a record's file in `folder`; None when there is no such file.
fn read_record(folder: &Path, file_name: &str) -> Result<Option<String>, Error> {
    let path = folder.join(file_name);
    match fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(could_not("read", &path, &e)),
    }
}

/// Replaces a record's file in `folder`, which is made private when missing: a temporary file,
/// flushed to disk, then a rename. None removes the file; a missing one is no error.
fn write_record(folder: &Path, file_name: &str, text: Option<&str>) -> Result<(), Error> {
    let path = folder.join(file_name);
    let Some(text) = text else {
        return match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(could_not("remove", &path, &e)),
        };
    };
    make_private_folder(folder)?;
    let temp = folder.join(format!("{file_name}.new"));
    fs::File::create(&temp)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temp, &path))
        .map_err(|e| could_not("write", &path, &e))
}

/// The names of the folders in `dir`, in order; none when `dir` is missing.
fn folders_in(dir: &Path) -> Result<Vec<String>, Error> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(could_not("read the folder", dir, &e)),
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    names.sort();
    Ok(names)
}

/// Makes the folder (mode 700) empty: one left by an earlier run is removed first.
fn make_fresh_folder(folder: &Path, what: &str) -> Result<(), Error> {
    remove_folder(folder, &format!("remove the earlier {what}"))?;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(folder)
        .map_err(|e| could_not(&format!("make the {what}"), folder, &e))
}

/// Removes a folder with everything in it; a missing one is no error. The error starts with
/// "could not WHAT".
fn remove_folder(folder: &Path, what: &str) -> Result<(), Error> {
    match fs::remove_dir_all(folder) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(could_not(what, folder, &e)),
    }
}

/// Copies every entry of the manifest's folder, with its mode, into `to`; the first one that a
/// rebuild does not take, or a folder without the manifest, is an error.
fn copy_sources(manifest: &Path, download: &str, to: &Path) -> Result<(), Error> {
    let missing = || {
        Error::new(cleaned(format!(
            "there is no manifest {}",
            manifest.display()
        )))
    };
    let (folder, manifest_name) = manifest
        .parent()
        .zip(manifest.file_name())
        .ok_or_else(missing)?;
    let unread = |e: io::Error| could_not("read the manifest's folder", folder, &e);
    let mut manifest_found = false;
    for (index, entry) in fs::read_dir(folder).map_err(unread)?.enumerate() {
        let entry = entry.map_err(unread)?;
        if index >= SOURCES_LIMIT {
            return Err(Error::new(cleaned(format!(
                "the manifest's folder {} holds more than {SOURCES_LIMIT} files",
                folder.display()
            ))));
        }
        let (name, path) = (entry.file_name(), entry.path());
        // The metadata of a link is the link's own.
        let found = entry.metadata().map_err(unread)?;
        let why = if !found.is_file() {
            Some("is not a regular file")
        } else if found.len() > SOURCE_SIZE_LIMIT {
            Some("is larger than 1 MiB")
        } else if name == download {
            Some("has the name of the file to download")
        } else {
            None
        };
        if let Some(why) = why {
            return Err(Error::new(cleaned(format!(
                "{} in the manifest's folder {why}",
                path.display()
            ))));
        }
        fs::copy(&path, to.join(&name)).map_err(|e| could_not("copy", &path, &e))?;
        manifest_found |= name == manifest_name;
    }
    if manifest_found {
        Ok(())
    } else {
        Err(missing())
    }
}

/// A name that is one part of a path: not empty, not `.` or `..`, without `/`.
fn one_path_part(name: &str) -> Result<&str, Error> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(Error::new(format!(
            "{} is not one plain name",
            crate::package::shown(name)
        )));
    }
    Ok(name)
}

/// A path as the text a program's argument takes; one that is not UTF-8 is an error.
fn path_text(path: &Path) -> Result<String, Error> {
    path.to_str().map(str::to_string).ok_or_else(|| {
        Error::new(cleaned(format!(
            "the path {} is not UTF-8 text",
            path.display()
        )))
    })
}

/// `$VARIABLE/sysup`, or `~/FALLBACK/sysup` when the variable is unset, empty or relative.
fn sysup_dir(variable: &str, fallback: &str) -> Result<PathBuf, Error> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = match absolute(variable) {
        Some(base) => base,
        None => absolute("HOME")
            .ok_or_else(|| Error::new("HOME is not set to an absolute path"))?
            .join(fallback),
    };
    Ok(base.join("sysup"))
}

/// Makes the folder with mode 700 when it is missing. A link, or a folder that is not the user's
/// own or that others may enter, is an error: the files in it go to `sudo pacman`.
fn make_private_folder(dir: &Path) -> Result<(), Error> {
    let failed = |e: io::Error| {
        Error::new(cleaned(format!(
            "could not make the folder {} ({e})",
            dir.display()
        )))
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(failed)?;
    let found = fs::symlink_metadata(dir).map_err(failed)?;
    let own = found.uid() == rustix::process::geteuid().as_raw();
    if !found.is_dir() || !own || found.mode() & 0o077 != 0 {
        return Err(Error::new(cleaned(format!(
            "{} is not a folder of the user's own that only the user can enter (mode 700)",
            dir.display()
        ))));
    }
    Ok(())
}

/// What a request that failed means for a fetch: a failed TLS connection is no "did not answer".
fn fetch_failure(e: ureq::Error) -> FetchFailure {
    let tls = match &e {
        // rustls gives a certificate it does not accept and a failed handshake as this kind.
        ureq::Error::Io(io) => io.kind() == io::ErrorKind::InvalidData,
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => true,
        _ => false,
    };
    if tls {
        FetchFailure::CertificateNotAccepted(cleaned(e))
    } else {
        FetchFailure::NoAnswer(cleaned(e))
    }
}

/// Takes the exclusive lock on the folder without waiting for it; the lock lasts while the file it
/// gives stays open.
fn lock_folder(dir: &Path) -> Result<fs::File, Error> {
    let failed = |what: &str, e: &dyn fmt::Display| {
        Error::new(cleaned(format!(
            "could not {what} the folder {} ({e})",
            dir.display()
        )))
    };
    let folder = fs::File::open(dir).map_err(|e| failed("open", &e))?;
    match folder.try_lock() {
        Ok(()) => Ok(folder),
        Err(fs::TryLockError::WouldBlock) => Err(Error::new(cleaned(format!(
            "another `sysup package` run is using the folder {}",
            dir.display()
        )))),
        Err(fs::TryLockError::Error(e)) => Err(failed("lock", &e)),
    }
}

/// Copies an answer's body into a file, but never more than `limit` + 1 bytes; gives the bytes
/// written.
fn store_limited(body: impl Read, file: &mut impl Write, limit: u64) -> Result<u64, FetchFailure> {
    let mut body = body.take(limit.saturating_add(1));
    let mut chunk = vec![0; 64 * 1024];
    let mut size: u64 = 0;
    loop {
        let n = match body.read(&mut chunk) {
            Ok(0) => return Ok(size),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(FetchFailure::NoAnswer(cleaned(e))),
        };
        file.write_all(chunk.get(..n).unwrap_or_default())
            .map_err(|e| FetchFailure::NotStored(cleaned(e)))?;
        size = size.saturating_add(n as u64);
    }
}

/// Error text from another program, the network or the system, made safe for the terminal.
fn cleaned(text: impl fmt::Display) -> String {
    printable(&text.to_string())
}

/// The last line that is not blank of a program's error output, read to its end; only the last
/// 64 KiB are kept.
fn last_line(mut errors: impl Read) -> String {
    const KEPT: usize = 64 * 1024;
    let mut tail = Vec::new();
    let mut chunk = vec![0; 8 * 1024];
    loop {
        match errors.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => tail.extend_from_slice(chunk.get(..n).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        tail.drain(..tail.len().saturating_sub(KEPT));
    }
    let text = String::from_utf8_lossy(&tail);
    let last = text.lines().rev().find(|l| !l.trim().is_empty());
    last.unwrap_or_default().trim().to_string()
}

/// Reads an answer's body, but never more than 2 MiB: a longer one is an error that says so.
fn read_limited(body: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    body.take(ANSWER_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(cleaned)?;
    if bytes.len() > ANSWER_LIMIT {
        return Err(format!(
            "its answer is larger than 2 MiB ({ANSWER_LIMIT} bytes); sysup reads no more"
        ));
    }
    String::from_utf8(bytes).map_err(|_| "its answer is not UTF-8 text".to_string())
}

/// Reads the file at `path`; a link, or anything else that is not a regular file, is an error,
/// because the write would replace it with a regular file.
fn read_regular_file(path: &str) -> Result<String, Error> {
    let failed = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => Error::new(format!("the file {path} is missing")),
        _ => Error::new(cleaned(format!("could not read the file {path} ({e})"))),
    };
    if !fs::symlink_metadata(path).map_err(failed)?.is_file() {
        return Err(Error::new(format!(
            "the file {path} is not a regular file (a link, say); sysup changes only a regular file"
        )));
    }
    fs::read_to_string(path).map_err(failed)
}

fn command(call: &Call) -> Command {
    let mut command = if call.as_root {
        let mut sudo = Command::new(SUDO);
        sudo.arg(call.program);
        sudo
    } else {
        Command::new(call.program)
    };
    command.args(&call.args);
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A folder for this test's files, inside the crate's build folder.
    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch")
            .join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The real host, with its folder for fetched files inside this test's scratch folder.
    fn host_in(name: &str) -> RealHost {
        RealHost {
            fetched_dir: Ok(scratch(name).join("package")),
            ..RealHost::new()
        }
    }

    /// A server on 127.0.0.1 that sends `answer` to every connection and keeps the first line each
    /// one sent, until `asked` stops it.
    struct LocalServer {
        port: u16,
        thread: std::thread::JoinHandle<Vec<String>>,
    }

    impl LocalServer {
        fn start(answer: &'static [u8]) -> LocalServer {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let thread = std::thread::spawn(move || {
                let mut asked = Vec::new();
                for stream in listener.incoming() {
                    let mut stream = stream.unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut first = [0; 4096];
                    let n = stream.read(&mut first).unwrap_or(0);
                    let text = String::from_utf8_lossy(&first[..n]).to_string();
                    let line = text.lines().next().unwrap_or_default().to_string();
                    if line == "STOP" {
                        return asked;
                    }
                    asked.push(line);
                    let _ = stream.write_all(answer);
                    // The client reads the answer to its end before the connection closes.
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    let _ = io::copy(&mut stream, &mut io::sink());
                }
                asked
            });
            LocalServer { port, thread }
        }

        /// Stops the server; the first line of each connection it had.
        fn asked(self) -> Vec<String> {
            let mut stop = std::net::TcpStream::connect(("127.0.0.1", self.port)).unwrap();
            stop.write_all(b"STOP\r\n").unwrap();
            self.thread.join().unwrap()
        }
    }

    #[test]
    fn a_failed_tls_connection_is_told_apart_from_a_missing_answer() {
        let invalid =
            |text: &str| ureq::Error::Io(io::Error::new(io::ErrorKind::InvalidData, text));
        assert_eq!(
            fetch_failure(invalid("invalid peer certificate: UnknownIssuer")),
            FetchFailure::CertificateNotAccepted(
                "io: invalid peer certificate: UnknownIssuer".to_string()
            )
        );
        assert_eq!(
            fetch_failure(ureq::Error::Tls("Rustls invalid dns name error")),
            FetchFailure::CertificateNotAccepted("Rustls invalid dns name error".to_string())
        );
        for missing in [
            ureq::Error::HostNotFound,
            ureq::Error::Timeout(ureq::Timeout::Global),
            ureq::Error::Io(io::ErrorKind::ConnectionRefused.into()),
            ureq::Error::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "tls handshake eof",
            )),
        ] {
            let failure = fetch_failure(missing);
            assert!(matches!(failure, FetchFailure::NoAnswer(_)), "{failure:?}");
        }
    }

    #[test]
    fn a_server_that_does_not_speak_tls_at_an_https_address_fails_the_tls_connection() {
        let server = LocalServer::start(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        let url = format!("https://127.0.0.1:{}/omarchy.db", server.port);
        let fetched = host_in("not_tls").fetch(&url, "omarchy.db", 100);
        assert!(
            matches!(&fetched, Err(FetchFailure::CertificateNotAccepted(_))),
            "{fetched:?}"
        );
        assert_eq!(server.asked().len(), 1);
    }

    #[test]
    fn a_fetch_follows_no_redirect_and_a_3xx_answer_is_no_answer() {
        let server = LocalServer::start(
            b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let url = format!("http://127.0.0.1:{}/omarchy.db", server.port);
        assert_eq!(
            host_in("redirect").fetch(&url, "omarchy.db", 100),
            Err(FetchFailure::NoAnswer("HTTP 302".to_string()))
        );
        assert_eq!(server.asked(), ["GET /omarchy.db HTTP/1.1"]);
    }

    #[test]
    fn a_download_to_a_path_is_stored_up_to_one_byte_past_its_limit_and_follows_no_redirect() {
        let path = scratch("fetch_to").join("meet.deb");
        let path = path.to_str().unwrap();
        let get = |answer: &'static [u8], limit| {
            let server = LocalServer::start(answer);
            let url = format!("http://127.0.0.1:{}/meet.deb", server.port);
            let size = RealHost::new().fetch_to(&url, path, limit, Duration::from_secs(20));
            assert_eq!(server.asked(), ["GET /meet.deb HTTP/1.1"]);
            size
        };
        let whole = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n12345";
        assert_eq!(get(whole, 5), Ok(5));
        assert_eq!(fs::read(path).unwrap(), b"12345");
        assert_eq!(get(whole, 3), Ok(4));
        assert_eq!(fs::read(path).unwrap(), b"1234");
        let moved = b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        assert_eq!(
            get(moved, 5),
            Err(FetchFailure::NoAnswer("HTTP 302".to_string()))
        );
        // The server ends the connection before the whole file is there.
        let cut = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\n12345";
        let failed = get(cut, 9);
        assert!(
            matches!(failed, Err(FetchFailure::NoAnswer(_))),
            "{failed:?}"
        );
    }

    #[test]
    fn a_download_that_stalls_is_given_up_at_its_own_time_limit() {
        let path = scratch("fetch_stalls").join("meet.deb");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/meet.deb", listener.local_addr().unwrap());
        // It sends the start of the file and then nothing, until the client goes away.
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let start = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n123";
            stream.write_all(start).unwrap();
            let _ = io::copy(&mut stream, &mut io::sink());
        });
        let started = std::time::Instant::now();
        let limit = Duration::from_millis(500);
        let failed = RealHost::new().fetch_to(&url, path.to_str().unwrap(), 9, limit);
        assert!(
            matches!(failed, Err(FetchFailure::NoAnswer(_))),
            "{failed:?}"
        );
        assert!(started.elapsed() < NETWORK_TIME_LIMIT / 2);
        server.join().unwrap();
    }

    #[test]
    fn a_server_list_that_is_a_link_is_rejected_and_a_regular_one_is_read() {
        let dir = scratch("server_list_link");
        let (file, link) = (dir.join("server_list.real"), dir.join("server_list"));
        fs::write(&file, "Server = x\n").unwrap();
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let file = file.to_str().unwrap();
        let link = link.to_str().unwrap();
        assert_eq!(read_regular_file(file), Ok("Server = x\n".to_string()));
        assert_eq!(
            read_regular_file(link).unwrap_err().to_string(),
            format!(
                "the file {link} is not a regular file (a link, say); sysup changes only a regular file"
            )
        );
        let missing = dir.join("none");
        let missing = missing.to_str().unwrap();
        assert_eq!(
            read_regular_file(missing).unwrap_err().to_string(),
            format!("the file {missing} is missing")
        );
    }

    #[test]
    fn an_answer_larger_than_2_mib_is_not_read() {
        let limit = 2 * 1024 * 1024;
        let whole = "a".repeat(limit);
        assert_eq!(read_limited(whole.as_bytes()), Ok(whole.clone()));
        assert_eq!(
            read_limited(format!("{whole}a").as_bytes()),
            Err("its answer is larger than 2 MiB (2097152 bytes); sysup reads no more".to_string())
        );
    }

    #[test]
    fn a_body_longer_than_the_limit_is_stored_up_to_one_byte_past_it() {
        let mut file = Vec::new();
        assert_eq!(store_limited(&b"12345"[..], &mut file, 5), Ok(5));
        assert_eq!(file, b"12345");
        let mut file = Vec::new();
        assert_eq!(store_limited(&b"123456789"[..], &mut file, 5), Ok(6));
        assert_eq!(file, b"123456");
    }

    #[test]
    fn the_folder_for_fetched_files_is_made_private_and_an_open_one_or_a_link_is_rejected() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("fetched_folder");
        let _ = fs::remove_dir_all(dir.join("fresh"));
        let fresh = dir.join("fresh/package");
        assert_eq!(make_private_folder(&fresh), Ok(()));
        assert_eq!(fs::metadata(&fresh).unwrap().mode() & 0o777, 0o700);
        let open = dir.join("open");
        fs::create_dir_all(&open).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            make_private_folder(&open).unwrap_err().to_string(),
            format!(
                "{} is not a folder of the user's own that only the user can enter (mode 700)",
                open.display()
            )
        );
        let link = dir.join("link");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&fresh, &link).unwrap();
        assert!(make_private_folder(&link).is_err());
    }

    #[test]
    fn a_second_holder_of_the_folder_is_turned_away_until_the_first_lets_go() {
        let dir = scratch("folder_lock");
        let first = lock_folder(&dir).unwrap();
        assert_eq!(
            lock_folder(&dir).unwrap_err().to_string(),
            format!(
                "another `sysup package` run is using the folder {}",
                dir.display()
            )
        );
        drop(first);
        // A program another test starts at this moment holds a copy of the open folder until it
        // runs, and the lock lasts until the last copy is closed.
        let again = (0..100).any(|_| {
            lock_folder(&dir).is_ok() || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }
        });
        assert!(again, "the folder stays locked after its holder let go");
    }

    #[test]
    fn a_run_that_finds_the_folder_in_use_stores_nothing_there_and_removes_nothing() {
        let dir = scratch("folder_in_use").join("package");
        let _ = fs::remove_dir_all(&dir);
        make_private_folder(&dir).unwrap();
        let other_run = lock_folder(&dir).unwrap();
        fs::write(dir.join("omarchy.db"), "the other run's list").unwrap();
        let host = RealHost {
            fetched_dir: Ok(dir.clone()),
            ..RealHost::new()
        };
        // The address is never asked: the lock comes first.
        assert_eq!(
            host.fetch("http://127.0.0.1:9/omarchy.db", "omarchy.db", 100),
            Err(FetchFailure::NotStored(format!(
                "another `sysup package` run is using the folder {}",
                dir.display()
            )))
        );
        assert_eq!(host.remove_fetched("omarchy.db"), Ok(()));
        assert_eq!(
            fs::read_to_string(dir.join("omarchy.db")).unwrap(),
            "the other run's list"
        );
        drop(other_run);
    }

    #[test]
    fn the_error_text_of_a_program_is_cleaned_where_it_enters() {
        let script = r"printf 'no \033[2J\342\200\256such\n' >&2; exit 3";
        let failed = RealHost::new().output(&Call::new("/bin/sh", &["-c", script]));
        assert_eq!(failed, Err("exit status: 3: no [2Jsuch".to_string()));
    }

    #[test]
    fn a_program_gets_the_text_on_its_standard_input() {
        let host = RealHost::new();
        let wants =
            |text: &str| Call::new("/bin/sh", &["-c", &format!("test \"$(cat)\" = '{text}'")]);
        assert_eq!(
            host.run_with_input(&wants("two\nlines"), "two\nlines\n"),
            Ok(())
        );
        assert!(
            host.run_with_input(&wants("other"), "two\nlines\n")
                .is_err()
        );
    }

    #[test]
    fn output_that_is_not_utf8_text_is_told_apart_from_a_failed_program() {
        let not_text = Call::new("/usr/bin/printf", &["\\377\\376"]);
        assert_eq!(
            RealHost::new().output_up_to(&not_text, 1024),
            Err(OutputFailure::NotText(
                "/usr/bin/printf wrote text that is not UTF-8".to_string()
            ))
        );
    }

    #[test]
    fn a_program_whose_output_sysup_reads_runs_in_the_c_locale() {
        let env = RealHost::new()
            .output(&Call::new("/usr/bin/env", &[]))
            .unwrap();
        assert!(env.lines().any(|line| line == "LC_ALL=C"), "{env}");
    }

    #[test]
    fn a_program_that_writes_more_than_the_limit_is_ended_there_and_none_of_its_text_kept() {
        let host = RealHost::new();
        let sh = |script: &str| Call::new("/bin/sh", &["-c", script]);
        assert_eq!(
            host.output_up_to(&sh("printf 12345"), 5),
            Ok("12345".to_string())
        );
        assert_eq!(
            host.output_up_to(&sh("printf 123456"), 5),
            Err(OutputFailure::MoreThanLimit)
        );
        // Neither program ends by itself in time: both calls return because the program is ended
        // at the limit.
        assert_eq!(
            host.output_up_to(&sh("while :; do echo endless; done"), 1000),
            Err(OutputFailure::MoreThanLimit)
        );
        let started = std::time::Instant::now();
        assert_eq!(
            host.output_up_to(&sh("printf 123456; exec sleep 30"), 5),
            Err(OutputFailure::MoreThanLimit)
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            host.output_up_to(&sh(r"printf 'one\ntwo \033[2J\n' >&2; exit 3"), 5),
            Err(OutputFailure::ProgramFailed(
                "exit status: 3: two [2J".to_string()
            ))
        );
    }
}
