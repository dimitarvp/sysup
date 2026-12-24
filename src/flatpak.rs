//! The installed Flatpak programs and the decision for each one.

use crate::Error;
use crate::host::{Call, Host};
use crate::permissions;
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet};

pub const FLATPAK: &str = "/usr/bin/flatpak";
const COLUMNS: &str = "--columns=application,origin,installation,branch,arch,active";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    Runtime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Installation {
    User,
    System,
}

impl Installation {
    pub fn flag(self) -> &'static str {
        match self {
            Installation::User => "--user",
            Installation::System => "--system",
        }
    }
}

/// One row of `flatpak list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub kind: Kind,
    pub id: String,
    pub origin: String,
    pub installation: Installation,
    pub branch: String,
    pub arch: String,
    /// The installed commit, shortened by flatpak.
    pub active: String,
}

impl Installed {
    /// The full ref, such as `app/org.mozilla.firefox/x86_64/stable`: one exact build line.
    pub fn full_ref(&self) -> String {
        let kind = match self.kind {
            Kind::App => "app",
            Kind::Runtime => "runtime",
        };
        format!("{kind}/{}/{}/{}", self.id, self.arch, self.branch)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgramDecision {
    UpToDate,
    Update {
        /// The installed commit the update replaces.
        installed: String,
        /// The remote commit that passed every check: the update installs exactly it.
        commit: String,
    },
    /// The program stays as it is until the owner looks; why, in words.
    Held(String),
    /// A local build, or the remote did not answer.
    Skipped(String),
}

/// The remotes of the installations in use: (installation, remote name) -> signed.
pub struct Remotes(BTreeMap<(Installation, String), bool>);

impl Remotes {
    /// Whether a remote checks signatures; None when flatpak does not list it.
    pub fn signed(&self, installation: Installation, origin: &str) -> Option<bool> {
        self.0.get(&(installation, origin.to_string())).copied()
    }
}

/// Reads the remotes of every installation that `items` come from.
pub fn read_remotes<'a>(
    host: &impl Host,
    items: impl IntoIterator<Item = &'a Installed>,
) -> Result<Remotes, Error> {
    let installations: BTreeSet<Installation> =
        items.into_iter().map(|item| item.installation).collect();
    let mut all = BTreeMap::new();
    for installation in installations {
        let call = Call::new(
            FLATPAK,
            &["remotes", installation.flag(), "--columns=name,options"],
        );
        let tsv = host
            .output(&call)
            .map_err(|why| Error::new(format!("flatpak remotes failed ({why})")))?;
        for (name, signed) in parse_remotes(&tsv)? {
            all.insert((installation, name), signed);
        }
    }
    Ok(Remotes(all))
}

/// Reads `flatpak remotes --columns=name,options`: a name, then a tab and options separated by
/// commas when there are any; `no-gpg-verify` among them means the remote is not signed.
fn parse_remotes(tsv: &str) -> Result<Vec<(String, bool)>, Error> {
    tsv.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let (name, options) = line.split_once('\t').unwrap_or((line, ""));
            if name.is_empty() || name.starts_with('-') || name.contains(char::is_whitespace) {
                return Err(Error::new(format!(
                    "flatpak remotes gave a line sysup cannot read: {line:?}"
                )));
            }
            let signed = !options
                .split(',')
                .any(|option| option.trim() == "no-gpg-verify");
            Ok((name.to_string(), signed))
        })
        .collect()
}

pub fn list_call(kind: Kind) -> Call {
    let kind = match kind {
        Kind::App => "--app",
        Kind::Runtime => "--runtime",
    };
    Call::new(FLATPAK, &["list", kind, COLUMNS])
}

/// Reads `flatpak list` output: six tab-separated columns per line; a word that could be read as
/// an option, split in two or that holds a control character is an error.
pub fn parse_list(kind: Kind, tsv: &str) -> Result<Vec<Installed>, Error> {
    let mut rows = Vec::new();
    for line in tsv.lines().filter(|l| !l.trim().is_empty()) {
        let not_known = || {
            Error::new(format!(
                "flatpak list gave a line sysup cannot read: {line:?}"
            ))
        };
        let fields: Vec<&str> = line.split('\t').collect();
        let [id, origin, installation, branch, arch, active] = fields.as_slice() else {
            return Err(not_known());
        };
        let installation = match *installation {
            "user" => Installation::User,
            "system" => Installation::System,
            _ => return Err(not_known()),
        };
        if [id, origin, branch, arch].iter().any(|f| {
            f.is_empty()
                || f.starts_with('-')
                || f.contains(|c: char| c.is_whitespace() || c.is_control())
        }) {
            return Err(not_known());
        }
        rows.push(Installed {
            kind,
            id: id.to_string(),
            origin: origin.to_string(),
            installation,
            branch: branch.to_string(),
            arch: arch.to_string(),
            active: active.to_string(),
        });
    }
    Ok(rows)
}

fn remote_commit_call(app: &Installed) -> Call {
    let r = app.full_ref();
    Call::new(
        FLATPAK,
        &[
            "remote-info",
            app.installation.flag(),
            "--show-commit",
            &app.origin,
            &r,
        ],
    )
}

fn installed_commit_call(app: &Installed) -> Call {
    Call::new(
        FLATPAK,
        &[
            "info",
            app.installation.flag(),
            "--show-commit",
            &app.full_ref(),
        ],
    )
}

/// What the remote says about exactly the compared commit, its date and an end of life among it.
fn remote_info_call(app: &Installed, commit: &str) -> Call {
    let (commit, r) = (format!("--commit={commit}"), app.full_ref());
    Call::new(
        FLATPAK,
        &[
            "remote-info",
            app.installation.flag(),
            &commit,
            &app.origin,
            &r,
        ],
    )
}

/// What flatpak says about the installed build, its date among it.
fn installed_info_call(app: &Installed) -> Call {
    Call::new(FLATPAK, &["info", app.installation.flag(), &app.full_ref()])
}

fn installed_metadata_call(app: &Installed) -> Call {
    Call::new(
        FLATPAK,
        &[
            "info",
            app.installation.flag(),
            "--show-metadata",
            &app.full_ref(),
        ],
    )
}

/// The metadata of exactly the commit that was compared, not of whatever is newest by then.
fn remote_metadata_call(app: &Installed, commit: &str) -> Call {
    let (commit, r) = (format!("--commit={commit}"), app.full_ref());
    Call::new(
        FLATPAK,
        &[
            "remote-info",
            app.installation.flag(),
            "--show-metadata",
            &commit,
            &app.origin,
            &r,
        ],
    )
}

/// Updates one program to exactly the compared commit; through sudo for a system-wide one.
pub fn update_call(app: &Installed, commit: &str) -> Call {
    let (commit, r) = (format!("--commit={commit}"), app.full_ref());
    let call = Call::new(
        FLATPAK,
        &[
            "update",
            "-y",
            "--noninteractive",
            app.installation.flag(),
            &commit,
            &r,
        ],
    );
    match app.installation {
        Installation::System => call.with_sudo(),
        Installation::User => call,
    }
}

/// What the remote says about the newest build of a runtime, an end of life among it.
pub fn runtime_info_call(runtime: &Installed) -> Call {
    Call::new(
        FLATPAK,
        &[
            "remote-info",
            runtime.installation.flag(),
            &runtime.origin,
            &runtime.full_ref(),
        ],
    )
}

/// What `flatpak remote-info` says about the end of a runtime or extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeEnd {
    Current,
    /// An `End-of-life:` line alone: the runtime gets no more fixes, its last builds are safe.
    Ended(String),
    /// An `End-of-life-rebase:` line: Flatpak would put the named replacement in its place.
    Replaced(String),
}

/// Reads the end-of-life lines of `flatpak remote-info`; each label stands after spaces.
pub fn runtime_end(text: &str) -> RuntimeEnd {
    let mut end = RuntimeEnd::Current;
    for line in text.lines().map(str::trim) {
        if line.starts_with("End-of-life-rebase") {
            return RuntimeEnd::Replaced(crate::printable(line));
        }
        if end == RuntimeEnd::Current && line.starts_with("End-of-life") {
            end = RuntimeEnd::Ended(crate::printable(line));
        }
    }
    end
}

/// Updates the named runtimes of one installation in one call; naming them keeps the held programs out.
pub fn runtimes_update_call(installation: Installation, runtimes: &[&Installed]) -> Call {
    let refs: Vec<String> = runtimes.iter().map(|r| r.full_ref()).collect();
    let mut args = vec!["update", "-y", "--noninteractive", installation.flag()];
    args.extend(refs.iter().map(String::as_str));
    let call = Call::new(FLATPAK, &args);
    match installation {
        Installation::System => call.with_sudo(),
        Installation::User => call,
    }
}

/// Asks the remote and the installation about one program and decides; every check that can
/// hold the program comes before the update.
pub fn check(
    host: &impl Host,
    app: &Installed,
    remotes: &Remotes,
) -> Result<ProgramDecision, Error> {
    let remote = match host.output(&remote_commit_call(app)) {
        Ok(out) => match commit_in(&out) {
            Some(commit) => commit,
            None => {
                return Ok(ProgramDecision::Skipped(format!(
                    "the remote gave no commit sysup can read: {:?}",
                    out.trim()
                )));
            }
        },
        Err(why) => {
            return Ok(ProgramDecision::Skipped(format!(
                "no remote build to compare with ({why})"
            )));
        }
    };
    let installed = installed_commit(host, app)?;
    if installed == remote {
        return Ok(ProgramDecision::UpToDate);
    }
    match remotes.signed(app.installation, &app.origin) {
        Some(true) => {}
        Some(false) => {
            return Ok(ProgramDecision::Skipped(format!(
                "a local build: its remote {} is not signed",
                app.origin
            )));
        }
        None => {
            return Ok(ProgramDecision::Held(format!(
                "flatpak remotes does not list its remote {}",
                app.origin
            )));
        }
    }
    let remote_info = match host.output(&remote_info_call(app, &remote)) {
        Ok(text) => text,
        Err(why) => {
            return Ok(ProgramDecision::Skipped(format!(
                "the remote did not describe the new build ({why})"
            )));
        }
    };
    let installed_info = host
        .output(&installed_info_call(app))
        .map_err(|why| Error::new(format!("could not read flatpak info ({why})")))?;
    if let Some(line) = end_of_life(&remote_info) {
        // Flatpak would otherwise put the replacing program in without a look.
        return Ok(ProgramDecision::Held(format!(
            "the remote marks this program as ended: {line}"
        )));
    }
    // `--commit=` switches off Flatpak's own guard against going back to an older build.
    match (build_date(&remote_info), build_date(&installed_info)) {
        (Some(new), Some(old)) if new < old => {
            return Ok(ProgramDecision::Held(format!(
                "the remote's build is older than the installed one ({new} against {old})"
            )));
        }
        (Some(_), Some(_)) => {}
        _ => {
            return Ok(ProgramDecision::Held(
                "sysup cannot read the date of the remote's build or of the installed one"
                    .to_string(),
            ));
        }
    }
    let old = host
        .output(&installed_metadata_call(app))
        .map_err(|why| Error::new(format!("could not read its installed metadata ({why})")))?;
    let new = match host.output(&remote_metadata_call(app, &remote)) {
        Ok(new) => new,
        Err(why) => {
            return Ok(ProgramDecision::Skipped(format!(
                "the remote did not give the new build's metadata ({why})"
            )));
        }
    };
    Ok(match permissions::compare(&app.id, &old, &new) {
        Ok(()) => ProgramDecision::Update {
            installed,
            commit: remote,
        },
        Err(why) => ProgramDecision::Held(why),
    })
}

/// The installed build's commit, as flatpak says it now.
pub fn installed_commit(host: &impl Host, app: &Installed) -> Result<String, Error> {
    let out = host
        .output(&installed_commit_call(app))
        .map_err(|why| Error::new(format!("could not read its installed commit ({why})")))?;
    commit_in(&out).ok_or_else(|| {
        Error::new(format!(
            "flatpak info gave no commit sysup can read: {:?}",
            out.trim()
        ))
    })
}

/// The commit of the program `id` in the user's installation; None when flatpak says it is not
/// installed there: its error line ends in these words, any other error is a fault.
pub fn user_commit(host: &impl Host, id: &str) -> Result<Option<String>, String> {
    let call = Call::new(FLATPAK, &["info", "--user", "--show-commit", id]);
    match host.output(&call) {
        Ok(out) => commit_in(&out).map(Some).ok_or_else(|| {
            format!(
                "flatpak info gave no commit sysup can read: {}",
                crate::package::shown(out.trim())
            )
        }),
        Err(why) if why.trim_end().ends_with("not installed") => Ok(None),
        Err(why) => Err(format!("flatpak info failed ({why})")),
    }
}

/// A line of `flatpak remote-info` that marks the build as ended (`End-of-life:`, `End-of-life-rebase:`).
fn end_of_life(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| line.starts_with("End-of-life"))
        .map(crate::printable)
}

/// The one `Date:` line of `flatpak info` or `flatpak remote-info`: when the build was made.
fn build_date(text: &str) -> Option<Timestamp> {
    let mut dates = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Date:"));
    let date = dates.next()?;
    if dates.next().is_some() {
        return None;
    }
    Timestamp::strptime("%Y-%m-%d %H:%M:%S %z", date.trim()).ok()
}

/// A full commit: 64 lowercase hex digits, and nothing else on the output.
pub fn commit_in(out: &str) -> Option<String> {
    let commit = out.trim();
    let valid = commit.len() == 64
        && commit
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    valid.then(|| commit.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPS: &str = include_str!("../tests/fixtures/flatpak_list_apps.tsv");
    const RUNTIMES: &str = include_str!("../tests/fixtures/flatpak_list_runtimes.tsv");

    #[test]
    fn the_saved_listings_give_their_rows_and_full_refs() {
        let apps = parse_list(Kind::App, APPS).unwrap();
        assert_eq!(apps.len(), 5);
        assert_eq!(apps[0].installation, Installation::User);
        assert_eq!(apps[3].full_ref(), "app/org.mozilla.firefox/x86_64/stable");
        assert_eq!(apps[3].active, "d057114ba98d");
        let runtimes = parse_list(Kind::Runtime, RUNTIMES).unwrap();
        assert_eq!(runtimes.len(), 10);
        assert_eq!(
            runtimes[2].full_ref(),
            "runtime/org.freedesktop.Platform.GL.default/x86_64/25.08-extra"
        );
    }

    #[test]
    fn a_listing_line_of_another_shape_is_an_error() {
        assert!(parse_list(Kind::App, "org.a\tflathub\tsystem\tstable\tx86_64\n").is_err());
        assert!(parse_list(Kind::App, "org.a\tflathub\textra\tstable\tx86_64\tabc\n").is_err());
    }

    #[test]
    fn a_listing_word_that_starts_with_a_dash_is_an_error() {
        for row in [
            "-x\tflathub\tsystem\tstable\tx86_64\tabc\n",
            "org.a\t--origin\tsystem\tstable\tx86_64\tabc\n",
            "org.a\tflathub\tsystem\t--branch\tx86_64\tabc\n",
            "org.a\tflathub\tsystem\tstable\t-a\tabc\n",
        ] {
            assert!(parse_list(Kind::App, row).is_err(), "{row:?}");
        }
    }

    #[test]
    fn a_remotes_listing_says_which_are_signed() {
        let system = parse_remotes(include_str!("../tests/fixtures/flatpak_remotes_system.tsv"));
        assert_eq!(system.unwrap(), [("flathub".to_string(), true)]);
        let user = parse_remotes(include_str!("../tests/fixtures/flatpak_remotes_user.tsv"));
        assert_eq!(
            user.unwrap(),
            [
                ("debug-origin".to_string(), false),
                ("local-origin".to_string(), false)
            ]
        );
        assert!(parse_remotes("-x\n").is_err());
    }

    #[test]
    fn the_saved_info_texts_give_their_build_dates() {
        let installed = include_str!("../tests/fixtures/firefox.info");
        let remote = include_str!("../tests/fixtures/firefox.remote_info");
        let date: Timestamp = "2026-12-02T14:10:22Z".parse().unwrap();
        assert_eq!(build_date(installed), Some(date));
        assert_eq!(build_date(remote), Some(date));
        assert_eq!(end_of_life(remote), None);
        let twice = format!("{remote}          Date: 2026-12-01 10:00:00 +0000\n");
        assert_eq!(build_date(&twice), None);
        assert_eq!(build_date(&remote.replace(" +0000", "")), None);
    }

    const CHROMIUM: &str = include_str!("../tests/fixtures/ungoogled_chromium.remote_info");
    const PLATFORM_20: &str = include_str!("../tests/fixtures/platform_20.08.remote_info");
    const PLATFORM_22: &str = include_str!("../tests/fixtures/platform_22.08.remote_info");
    const TOTEM: &str = include_str!("../tests/fixtures/totem.remote_info");

    #[test]
    fn an_end_of_life_line_is_found_after_its_padding() {
        assert_eq!(
            end_of_life(CHROMIUM).as_deref(),
            Some("End-of-life: The application has been renamed to io.github.ungoogled_sof…")
        );
        assert_eq!(end_of_life(TOTEM), None);
        let remote = include_str!("../tests/fixtures/firefox.remote_info").replace(
            "       Subject:",
            "   End-of-life: use org.example.Other\u{1b}[2K\n       Subject:",
        );
        assert_eq!(
            end_of_life(&remote).as_deref(),
            Some("End-of-life: use org.example.Other[2K")
        );
    }

    #[test]
    fn the_real_end_of_life_texts_say_ended_or_replaced() {
        assert_eq!(
            runtime_end(PLATFORM_20),
            RuntimeEnd::Ended(
                "End-of-life: org.freedesktop.Platform 20.08 is no longer receiving fixes and…"
                    .to_string()
            )
        );
        assert_eq!(
            runtime_end(PLATFORM_22),
            RuntimeEnd::Ended(
                "End-of-life: org.freedesktop.Platform 22.08 is no longer receiving fixes and…"
                    .to_string()
            )
        );
        assert_eq!(
            runtime_end(CHROMIUM),
            RuntimeEnd::Replaced(
                "End-of-life-rebase: app/io.github.ungoogled_software.ungoogled_chromium/x86_64/…"
                    .to_string()
            )
        );
        assert_eq!(runtime_end(TOTEM), RuntimeEnd::Current);
        assert_eq!(
            runtime_end(include_str!("../tests/fixtures/firefox.remote_info")),
            RuntimeEnd::Current
        );
        assert_eq!(
            runtime_end(&format!(
                "{TOTEM}\tEnd-of-life-rebase: x\u{1b}[2J\u{202e}y\n"
            )),
            RuntimeEnd::Replaced("End-of-life-rebase: x[2Jy".to_string())
        );
    }

    #[test]
    fn a_listing_word_with_a_control_character_or_a_space_is_an_error() {
        for row in [
            "org.a\u{1b}[2J\tflathub\tsystem\tstable\tx86_64\tabc\n",
            "org.a\tflat\u{7}hub\tsystem\tstable\tx86_64\tabc\n",
            "org.a\tflathub\tsystem\tsta\u{0}ble\tx86_64\tabc\n",
            "org.a\tflathub\tsystem\tsta\u{9b}ble\tx86_64\tabc\n",
            "org.a b\tflathub\tsystem\tstable\tx86_64\tabc\n",
            "org.a\tflat hub\tsystem\tstable\tx86_64\tabc\n",
            "org.a\tflathub\tsystem\tsta ble\tx86_64\tabc\n",
        ] {
            assert!(parse_list(Kind::App, row).is_err(), "{row:?}");
        }
        assert!(parse_list(Kind::App, "org.a\tflathub\tsystem\tstable\tx86_64\tabc\n").is_ok());
    }

    #[test]
    fn only_a_full_commit_counts() {
        let full = "d057114ba98de1ba7b319e014134e7b732ba75986589a1c96a882f00b791d172";
        assert_eq!(commit_in(&format!("{full}\n")).as_deref(), Some(full));
        assert_eq!(commit_in("d057114ba98d\n"), None);
        assert_eq!(commit_in(&format!("{full}\n{full}\n")), None);
    }
}
