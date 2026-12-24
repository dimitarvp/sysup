//! `sysup package`: updates programs installed as one package file from a repository that is not
//! on pacman's list, each new build checked against the repository's list and the maker's signature.

use crate::day::LAG_DAYS;
use crate::host::{Call, FetchFailure, Fetched, Host, OutputFailure};
use crate::{Exit, printable};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use std::cmp::Ordering;
use std::collections::BTreeMap;

pub(crate) const PACMAN: &str = "/usr/bin/pacman";
const VERCMP: &str = "/usr/bin/vercmp";
const BSDTAR: &str = "/usr/bin/bsdtar";
const SHA256SUM: &str = "/usr/bin/sha256sum";
const GPGV: &str = "/usr/bin/gpgv";
/// The most of a repository's list sysup reads.
const LIST_LIMIT: u64 = 16 * 1024 * 1024;
/// The most of the list's unpacked text sysup reads: the real list unpacks to under 1 MiB.
const UNPACKED_LIST_LIMIT: u64 = 4 * 1024 * 1024;
/// The largest package file sysup takes.
const PACKAGE_LIMIT: u64 = 512 * 1024 * 1024;
/// The most of a detached signature sysup reads.
const SIGNATURE_LIMIT: u64 = 16 * 1024;
/// pacman looks for `FILE.sig` beside a file it installs and checks it with its own keyring, which
/// does not hold the maker's key: the signature is stored under this ending instead.
const SIGNATURE_ENDING: &str = ".signature";
/// The longest file name sysup takes: with the signature's ending it stays under the file system's
/// 255 bytes.
const FILE_NAME_LIMIT: usize = 200;

/// The command line after `package`.
pub struct Request {
    /// The repository's address, without a trailing `/`.
    repo: String,
    /// The list's name: the repository serves it as `NAME.db`.
    db: String,
    /// An absolute path: gpgv looks for a bare name in its own home folder.
    keyring: String,
    packages: Vec<String>,
}

impl Request {
    /// `--repo URL --db NAME --keyring FILE PACKAGE…`, the options in any order. None for a bad
    /// call: an option missing, given twice or not known, a repository that is not `https://` and
    /// a host, a list or package name that is not one plain file name, a keyring that is not an
    /// absolute path, no package.
    pub fn parse(args: &[String]) -> Option<Request> {
        let (mut repo, mut db, mut keyring, mut packages) = (None, None, None, Vec::new());
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let option = match arg.as_str() {
                "--repo" => &mut repo,
                "--db" => &mut db,
                "--keyring" => &mut keyring,
                word if word.starts_with('-') => return None,
                package => {
                    packages.push(package.to_string());
                    continue;
                }
            };
            if option.replace(args.next()?.clone()).is_some() {
                return None;
            }
        }
        let (repo, db, keyring): (String, String, String) = (repo?, db?, keyring?);
        let fits = https_address(&repo)
            && plain_file_name(&db)
            && keyring.starts_with('/')
            && !packages.is_empty()
            && packages.iter().all(|name| plain_file_name(name));
        fits.then(|| Request {
            repo: repo.trim_end_matches('/').to_string(),
            db,
            keyring,
            packages,
        })
    }
}

/// How one package's turn ended: the words after `package NAME: ` and the exit code they carry.
#[derive(Clone, Debug)]
struct Ending {
    words: String,
    exit: Exit,
}

impl Ending {
    fn done(words: impl Into<String>) -> Ending {
        Ending {
            words: words.into(),
            exit: Exit::Done,
        }
    }

    fn not_updated(why: impl Into<String>) -> Ending {
        Ending {
            words: format!("NOT UPDATED: {}", why.into()),
            exit: Exit::Fault,
        }
    }

    /// The same ending with a fetched file that could not be removed, which is a fault.
    fn with_file_left(self, why: &str) -> Ending {
        Ending {
            words: format!("{}; {why}", self.words),
            exit: Exit::Fault,
        }
    }
}

/// Updates each package in turn, one line each; the exit code is the highest of theirs.
pub fn update(host: &impl Host, request: &Request) -> Exit {
    // The list is fetched for the first package that needs it, and only then.
    let mut list = None;
    let mut exit = Exit::Done;
    for name in &request.packages {
        let ending = match update_one(host, request, &mut list, name) {
            Ok(ending) | Err(ending) => ending,
        };
        host.say(&format!("package {name}: {}", ending.words));
        exit = exit.max(ending.exit);
    }
    exit
}

/// One package from start to end; an `Err` is an ending reached before the last step.
fn update_one(
    host: &impl Host,
    request: &Request,
    list: &mut Option<Result<Vec<ListEntry>, Ending>>,
    name: &str,
) -> Result<Ending, Ending> {
    let Some(installed) = installed_version(host, name).map_err(Ending::not_updated)? else {
        return Ok(Ending::done("not installed, nothing to update"));
    };
    let entries = list
        .get_or_insert_with(|| read_list(host, request))
        .as_ref()
        .map_err(Ending::clone)?;
    let db = &request.db;
    let Some(entry) = find_entry(entries, name)
        .map_err(|why| Ending::not_updated(format!("the list {db}.db {why}")))?
    else {
        return Ok(Ending::done(format!("not in the list {db}.db")));
    };
    let listed = ListedBuild::from_entry(entry).map_err(Ending::not_updated)?;
    let version = &listed.version;
    match compare_versions(host, version, &installed).map_err(Ending::not_updated)? {
        Ordering::Equal => return Ok(Ending::done(format!("{installed} is up to date"))),
        Ordering::Less => {
            return Ok(Ending::done(format!(
                "the list holds {version}, older than the installed {installed}; nothing done"
            )));
        }
        Ordering::Greater => {}
    }
    let zone = host.time_zone();
    let from = taken_from(listed.built, &zone);
    if host.today() < from {
        return Ok(Ending::done(format!(
            "{version} is younger than a week (built {}); it is taken from {from}",
            built_day(listed.built, &zone)
        )));
    }
    let mut ending = match install_checked(host, request, name, &installed, &listed) {
        Ok(ending) | Err(ending) => ending,
    };
    let file = &listed.file_name;
    for fetched in [file.clone(), format!("{file}{SIGNATURE_ENDING}")] {
        if let Err(why) = host.remove_fetched(&fetched) {
            ending = ending.with_file_left(&why);
        }
    }
    Ok(ending)
}

/// Fetches the file and its signature, checks them against the list, the keyring and the file's
/// own `.PKGINFO`, installs the file and reads the installed version back.
fn install_checked(
    host: &impl Host,
    request: &Request,
    name: &str,
    installed: &str,
    listed: &ListedBuild,
) -> Result<Ending, Ending> {
    let (file, version, size) = (&listed.file_name, &listed.version, listed.size);
    let package = fetch_file(host, request, file, file, size)?;
    if package.size > size {
        return Err(Ending::not_updated(format!(
            "{file} is larger than the {size} bytes the list names; sysup reads no more"
        )));
    }
    if package.size < size {
        return Err(Ending::not_updated(format!(
            "{file} has {} bytes, the list names {size}",
            package.size
        )));
    }
    let remote = format!("{file}.sig");
    let stored = format!("{file}{SIGNATURE_ENDING}");
    let signature = fetch_file(host, request, &remote, &stored, SIGNATURE_LIMIT)?;
    if signature.size > SIGNATURE_LIMIT {
        return Err(Ending::not_updated(format!(
            "{remote} is larger than 16 KiB; sysup reads no more"
        )));
    }
    if checksum(host, &package.path).map_err(Ending::not_updated)? != listed.sha256 {
        return Err(Ending::not_updated(format!(
            "the checksum of {file} is not the list's"
        )));
    }
    let keyring = &request.keyring;
    let gpgv = Call::new(
        GPGV,
        &[
            "--keyring",
            keyring,
            "--status-fd",
            "1",
            &signature.path,
            &package.path,
        ],
    );
    host.output(&gpgv)
        .map_err(|why| format!("gpgv: {why}"))
        .and_then(|status| good_signature(&status))
        .map_err(|why| {
            Ending::not_updated(format!(
                "the signature of {file} does not verify with {keyring} ({why})"
            ))
        })?;
    let own = host
        .output(&Call::new(BSDTAR, &["-xOf", &package.path, ".PKGINFO"]))
        .map_err(|why| format!("cannot be read ({why})"))
        .and_then(|text| PackageInfo::parse(&text))
        .map_err(|why| Ending::not_updated(format!("the .PKGINFO of {file} {why}")))?;
    if own.name != name {
        return Err(Ending::not_updated(format!(
            "{file} names the package {}, not {name}",
            shown(&own.name)
        )));
    }
    if own.version != *version {
        return Err(Ending::not_updated(format!(
            "{file} holds the version {}, not the listed {version}",
            shown(&own.version)
        )));
    }
    let zone = host.time_zone();
    if host.today() < taken_from(own.built, &zone) {
        return Err(Ending::not_updated(format!(
            "{file} was built {} by its own .PKGINFO, less than a week ago",
            built_day(own.built, &zone)
        )));
    }
    let install = Call::new(PACMAN, &["-U", "--noconfirm", &package.path]).with_sudo();
    host.run(&install)
        .map_err(|why| Ending::not_updated(format!("`{install}` failed ({why})")))?;
    let read_back = |why: String| Ending::not_updated(format!("pacman -U ended 0, but {why}"));
    match installed_version(host, name).map_err(read_back)? {
        Some(now) if now == *version => {
            Ok(Ending::done(format!("{installed} -> {version} installed")))
        }
        Some(now) => Err(read_back(format!("pacman -Q gives {now}, not {version}"))),
        None => Err(read_back(format!("pacman -Q does not list {name}"))),
    }
}

/// Fetches `URL/REMOTE` into the file `name`. No answer ends the package's turn with nothing
/// changed; a certificate that is not accepted and a file that cannot be stored are faults.
fn fetch_file(
    host: &impl Host,
    request: &Request,
    remote: &str,
    name: &str,
    limit: u64,
) -> Result<Fetched, Ending> {
    let url = format!("{}/{remote}", request.repo);
    host.fetch(&url, name, limit)
        .map_err(|failed| match failed {
            FetchFailure::NoAnswer(why) => Ending::done(format!(
                "the repository did not answer for {remote} ({why}); nothing changed"
            )),
            FetchFailure::CertificateNotAccepted(why) => Ending::not_updated(format!(
                "the repository's certificate was not accepted for {remote} ({why})"
            )),
            FetchFailure::NotStored(why) => {
                Ending::not_updated(format!("{remote} could not be stored ({why})"))
            }
        })
}

/// Fetches the repository's list, reads its entries with bsdtar and removes the file again.
fn read_list(host: &impl Host, request: &Request) -> Result<Vec<ListEntry>, Ending> {
    let file = format!("{}.db", request.db);
    let entries = fetch_file(host, request, &file, &file, LIST_LIMIT).and_then(|list| {
        if list.size > LIST_LIMIT {
            return Err(Ending::not_updated(format!(
                "the list {file} is larger than 16 MiB; sysup reads no more"
            )));
        }
        let unpack = Call::new(BSDTAR, &["-xOf", &list.path]);
        let text = host
            .output_up_to(&unpack, UNPACKED_LIST_LIMIT)
            .map_err(|failed| {
                Ending::not_updated(match failed {
                    OutputFailure::MoreThanLimit => format!(
                        "the list {file} cannot be read: it unpacks to more than 4 MiB; sysup reads no more"
                    ),
                    OutputFailure::ProgramFailed(why) | OutputFailure::NotText(why) => {
                        format!("the list {file} cannot be read (bsdtar: {why})")
                    }
                })
            })?;
        parse_list(&text).map_err(|why| {
            Ending::not_updated(format!("the list {file} is not in the known form: {why}"))
        })
    });
    match (entries, host.remove_fetched(&file)) {
        (entries, Ok(())) => entries,
        (Ok(_), Err(why)) => Err(Ending::not_updated(why)),
        (Err(ending), Err(why)) => Err(ending.with_file_left(&why)),
    }
}

/// The installed version of `name` from `pacman -Q`, which lists every installed package as
/// `NAME VERSION`; None when it is not installed.
pub(crate) fn installed_version(host: &impl Host, name: &str) -> Result<Option<String>, String> {
    let all = host
        .output(&Call::new(PACMAN, &["-Q"]))
        .map_err(|why| format!("pacman -Q failed ({why})"))?;
    let mut found = all
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(each, _)| *each == name)
        .map(|(_, version)| version);
    match (found.next(), found.next()) {
        (None, _) => Ok(None),
        (Some(version), None) if plain_version(version) => Ok(Some(version.to_string())),
        _ => Err(format!(
            "pacman -Q gives a line for {name} that sysup cannot read"
        )),
    }
}

/// `vercmp LISTED INSTALLED`: whether the listed build is newer than the installed one.
pub(crate) fn compare_versions(
    host: &impl Host,
    listed: &str,
    installed: &str,
) -> Result<Ordering, String> {
    let answer = host
        .output(&Call::new(VERCMP, &[listed, installed]))
        .map_err(|why| format!("vercmp failed ({why})"))?;
    match answer.trim() {
        "1" => Ok(Ordering::Greater),
        "0" => Ok(Ordering::Equal),
        "-1" => Ok(Ordering::Less),
        other => Err(format!(
            "vercmp gave an answer sysup cannot read: {}",
            shown(other)
        )),
    }
}

/// The SHA-256 sum of a file by `sha256sum`, in lower case.
pub(crate) fn checksum(host: &impl Host, path: &str) -> Result<String, String> {
    let answer = host
        .output(&Call::new(SHA256SUM, &[path]))
        .map_err(|why| format!("sha256sum failed ({why})"))?;
    // sha256sum starts the line with `\` when the path holds a backslash or a newline.
    let sum = answer
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_start_matches('\\');
    if sha256_hex(sum) {
        Ok(sum.to_ascii_lowercase())
    } else {
        Err(format!(
            "sha256sum gave an answer sysup cannot read: {}",
            shown(sum)
        ))
    }
}

/// One package's `desc` text in the repository's list: each `%KEY%` with its value lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ListEntry(BTreeMap<String, Vec<String>>);

/// Reads the `desc` texts that `bsdtar -xO` prints one after another. Each is a run of blocks,
/// a `%KEY%` line and its value lines ended by an empty line; an entry starts with `%FILENAME%`,
/// as repo-add writes it.
fn parse_list(text: &str) -> Result<Vec<ListEntry>, String> {
    let mut entries: Vec<ListEntry> = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    for line in text.lines().chain([""]) {
        if !line.is_empty() {
            block.push(line);
            continue;
        }
        let Some((first, values)) = block.split_first() else {
            continue;
        };
        let key = first
            .strip_prefix('%')
            .and_then(|key| key.strip_suffix('%'))
            .filter(|key| {
                !key.is_empty()
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            })
            .ok_or_else(|| {
                format!(
                    "a block starts with {}, not with a %KEY% line",
                    shown(first)
                )
            })?;
        if key == "FILENAME" {
            entries.push(ListEntry::default());
        }
        let entry = entries
            .last_mut()
            .ok_or("its first entry does not start with %FILENAME%")?;
        let values = values.iter().map(ToString::to_string).collect();
        if entry.0.insert(key.to_string(), values).is_some() {
            return Err(format!("an entry has %{key}% twice"));
        }
        block.clear();
    }
    Ok(entries)
}

/// The entry whose `%NAME%` is exactly `name`, None when there is none; two are an error.
fn find_entry<'a>(entries: &'a [ListEntry], name: &str) -> Result<Option<&'a ListEntry>, String> {
    let mut found = entries
        .iter()
        .filter(|entry| entry.0.get("NAME").is_some_and(|names| *names == [name]));
    match (found.next(), found.next()) {
        (entry, None) => Ok(entry),
        (_, Some(_)) => Err(format!("names {name} twice")),
    }
}

/// The fields of a list entry that sysup uses, each checked: the list is not signed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ListedBuild {
    version: String,
    file_name: String,
    size: u64,
    /// In lower case.
    sha256: String,
    built: Timestamp,
}

impl ListedBuild {
    /// A field missing, written on more than one line or out of its form is named in the error.
    fn from_entry(entry: &ListEntry) -> Result<ListedBuild, String> {
        let field = |key: &str| match entry.0.get(key).map(Vec::as_slice) {
            Some([value]) => Ok(value.as_str()),
            _ => Err(format!("the list's entry has no single %{key}% line")),
        };
        let bad = |key: &str, form: &str, value: &str| {
            format!("the list's %{key}% {form}: {}", shown(value))
        };
        let version = field("VERSION")?;
        if !plain_version(version) {
            return Err(bad("VERSION", "is not a version sysup takes", version));
        }
        let file_name = field("FILENAME")?;
        if !plain_file_name(file_name) {
            return Err(bad("FILENAME", "is not one plain file name", file_name));
        }
        let size = field("CSIZE")?;
        let size = plain_number(size)
            .filter(|n| *n <= PACKAGE_LIMIT)
            .ok_or_else(|| bad("CSIZE", "is not a number of at most 512 MiB", size))?;
        let sha256 = field("SHA256SUM")?;
        if !sha256_hex(sha256) {
            return Err(bad("SHA256SUM", "is not 64 hex digits", sha256));
        }
        let built = field("BUILDDATE")?;
        let built = build_time(built)
            .ok_or_else(|| bad("BUILDDATE", "is not a time in seconds since 1970", built))?;
        Ok(ListedBuild {
            version: version.to_string(),
            file_name: file_name.to_string(),
            size,
            sha256: sha256.to_ascii_lowercase(),
            built,
        })
    }
}

/// gpgv's status lines show a good signature: a GOODSIG and a VALIDSIG line, and no line that
/// marks a bad, unchecked, expired or revoked one.
fn good_signature(status: &str) -> Result<(), String> {
    let keywords: Vec<&str> = status
        .lines()
        .filter_map(|line| line.strip_prefix("[GNUPG:] "))
        .filter_map(|rest| rest.split_whitespace().next())
        .collect();
    let bad = ["BADSIG", "ERRSIG", "EXPSIG", "EXPKEYSIG", "REVKEYSIG"];
    if let Some(bad) = bad.into_iter().find(|bad| keywords.contains(bad)) {
        return Err(format!("gpgv's status holds {bad}"));
    }
    match ["GOODSIG", "VALIDSIG"]
        .into_iter()
        .find(|needed| !keywords.contains(needed))
    {
        Some(missing) => Err(format!("gpgv's status has no {missing}")),
        None => Ok(()),
    }
}

/// What the package file says of itself in its `.PKGINFO`; the signature covers it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PackageInfo {
    name: String,
    version: String,
    built: Timestamp,
}

impl PackageInfo {
    /// Reads the lines `pkgname = `, `pkgver = ` and `builddate = `, each exactly once.
    fn parse(text: &str) -> Result<PackageInfo, String> {
        let one = |key: &str| {
            let mut values = text
                .lines()
                .filter_map(|line| line.split_once(" = "))
                .filter(|(each, _)| *each == key)
                .map(|(_, value)| value);
            match (values.next(), values.next()) {
                (Some(value), None) => Ok(value),
                _ => Err(format!("has no single {key} line")),
            }
        };
        let built = one("builddate")?;
        Ok(PackageInfo {
            name: one("pkgname")?.to_string(),
            version: one("pkgver")?.to_string(),
            built: build_time(built)
                .ok_or_else(|| format!("has a builddate sysup cannot read: {}", shown(built)))?,
        })
    }
}

/// The calendar day of a build time in the machine's time zone.
pub(crate) fn built_day(built: Timestamp, zone: &TimeZone) -> Date {
    zone.to_datetime(built).date()
}

/// The first calendar day on which a build is taken: its day plus the lag of `sysup day`.
pub(crate) fn taken_from(built: Timestamp, zone: &TimeZone) -> Date {
    built_day(built, zone).saturating_add(LAG_DAYS.days())
}

/// Seconds since 1970, written in digits only.
fn build_time(text: &str) -> Option<Timestamp> {
    Timestamp::from_second(i64::try_from(plain_number(text)?).ok()?).ok()
}

/// A number written in digits only, without a sign.
fn plain_number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A version as pacman writes one: `A-Z a-z 0-9 . _ + : ~ -`, not starting with `-`.
pub(crate) fn plain_version(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+:~-".contains(c))
}

/// One part of a path of at most 200 bytes: `A-Z a-z 0-9 . _ + : @ -`, not starting with `-` or
/// `.`.
pub(crate) fn plain_file_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= FILE_NAME_LIMIT
        && !text.starts_with(['-', '.'])
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+:@-".contains(c))
}

pub(crate) fn sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `https://` and a host (a name or address, a port after `:`), then any path.
pub(crate) fn https_address(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or_default();
    host.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '[')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
}

/// Foreign text for a line: cleaned for the terminal, cut after 100 characters, in quotes.
pub(crate) fn shown(text: &str) -> String {
    let cleaned = printable(text);
    let mut cut: String = cleaned.chars().take(100).collect();
    if cut.len() < cleaned.len() {
        cut.push('…');
    }
    format!("\"{cut}\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use jiff::tz::Offset;

    const DESC: &str = include_str!("../tests/fixtures/omaview.desc");
    const GOOD: &str = include_str!("../tests/fixtures/gpgv_good.status");
    const BAD: &str = include_str!("../tests/fixtures/gpgv_bad.status");
    const NO_KEY: &str = include_str!("../tests/fixtures/gpgv_nokey.status");

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(second).unwrap()
    }

    #[test]
    fn the_real_omaview_entry_reads_with_every_field_sysup_uses() {
        let entries = parse_list(DESC).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0["DEPENDS"].len(), 12);
        assert_eq!(
            ListedBuild::from_entry(&entries[0]),
            Ok(ListedBuild {
                version: "0.1.2-1".to_string(),
                file_name: "omaview-0.1.2-1-x86_64.pkg.tar.zst".to_string(),
                size: 446_840,
                sha256: "9ff978e23288ffa381ca4b4cef9f2bf48509449e2e9f9aa3a2955c42d44b70c7"
                    .to_string(),
                built: at(1_795_509_875),
            })
        );
    }

    #[test]
    fn entries_one_after_another_each_start_at_their_filename() {
        let two = format!("{DESC}{}", DESC.replace("omaview", "omacut"));
        let names: Vec<Vec<String>> = parse_list(&two)
            .unwrap()
            .into_iter()
            .map(|entry| entry.0["NAME"].clone())
            .collect();
        assert_eq!(names, [["omaview"], ["omacut"]]);
    }

    #[test]
    fn a_list_out_of_the_known_form_is_not_read() {
        let twice = format!("{DESC}%NAME%\nother\n\n");
        for (text, why) in [
            (
                "%NAME%\nomaview\n\n",
                "its first entry does not start with %FILENAME%",
            ),
            (twice.as_str(), "an entry has %NAME% twice"),
            (
                "%FILENAME%\nx\n\nNAME\nomaview\n\n",
                "a block starts with \"NAME\", not with a %KEY% line",
            ),
        ] {
            assert_eq!(parse_list(text), Err(why.to_string()));
        }
    }

    #[test]
    fn the_recorded_gpgv_answers_read_as_good_bad_and_unchecked() {
        assert_eq!(good_signature(GOOD), Ok(()));
        assert_eq!(
            good_signature(BAD),
            Err("gpgv's status holds BADSIG".to_string())
        );
        assert_eq!(
            good_signature(NO_KEY),
            Err("gpgv's status holds ERRSIG".to_string())
        );
    }

    #[test]
    fn a_build_is_taken_from_its_local_day_plus_the_lag_of_sysup_day() {
        let plus_two = TimeZone::fixed(Offset::constant(2));
        // 2026-11-28 23:30 and 2026-11-29 00:30 at +02:00; both are 2026-11-28 in UTC.
        assert_eq!(taken_from(at(1_795_901_400), &plus_two), date(2026, 12, 5));
        assert_eq!(taken_from(at(1_795_905_000), &plus_two), date(2026, 12, 6));
        assert_eq!(
            taken_from(at(1_795_905_000), &TimeZone::UTC),
            date(2026, 12, 5)
        );
    }

    #[test]
    fn the_package_files_own_name_version_and_build_time_are_read_once_each() {
        let text = "# Generated by makepkg 7.1.0\npkgname = omaview\npkgver = 0.1.2-1\nbuilddate = 1795509875\ndepend = ffmpeg\ndepend = qt6-base\n";
        assert_eq!(
            PackageInfo::parse(text),
            Ok(PackageInfo {
                name: "omaview".to_string(),
                version: "0.1.2-1".to_string(),
                built: at(1_795_509_875),
            })
        );
        assert_eq!(
            PackageInfo::parse(&format!("{text}pkgver = 9-1\n")),
            Err("has no single pkgver line".to_string())
        );
        assert_eq!(
            PackageInfo::parse(&text.replace("1795509875", "soon")),
            Err("has a builddate sysup cannot read: \"soon\"".to_string())
        );
    }

    #[test]
    fn a_repository_is_https_and_a_host_then_any_path() {
        for good in [
            "https://pkgs.omarchy.org/stable/x86_64",
            "https://pkgs.omarchy.org",
            "https://127.0.0.1:8443/x",
            "https://[::1]:8443/x",
        ] {
            assert!(https_address(good), "{good}");
        }
        for bad in [
            "http://pkgs.omarchy.org/stable/x86_64",
            "https://:8443/x",
            "https:///x",
            "https://-x/y",
            "https://user@pkgs.omarchy.org/x",
            "https://pkgs.omarchy.org?x",
            "https:// pkgs.omarchy.org",
        ] {
            assert!(!https_address(bad), "{bad}");
        }
    }

    #[test]
    fn a_file_name_takes_at_most_200_bytes_so_the_stored_signature_name_stays_under_255() {
        let longest = format!("{}.pkg.tar.zst", "a".repeat(188));
        assert_eq!(longest.len(), 200);
        assert!(plain_file_name(&longest));
        assert!(format!("{longest}{SIGNATURE_ENDING}").len() < 255);
        assert!(!plain_file_name(&format!("a{longest}")));
    }
}
