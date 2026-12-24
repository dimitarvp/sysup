//! `sysup rebuild` from start to end, on the made-up machine: the Flatpak program org.example.Meet
//! is installed, built by sysup from an older release, and its recipe lives in a git repository in
//! the test's own folder that stands in for the AUR's. git runs for real there, and the folders,
//! the records and the log are real files; the AUR's query, the download, sha256sum and flatpak
//! are stand-ins, and a shell script runs in place of flatpak-builder.

use super::*;

const APP: &str = "org.example.Meet";
const RECIPE: &str = "example-meet";
const FROM: &str = "https://download.example.org/";
const PKGBUILD: &str = include_str!("../../tests/fixtures/example_meet.PKGBUILD");
/// The address, the checksum and the version that PKGBUILD names.
const ADDRESS: &str = "https://download.example.org/Meet/0123456789abcdef0123456789abcdef/linux/debian/binary/245.0.0-beta001-meet_245.0.0-beta001_amd64.deb";
const SUM: &str = "aaaa0000bbbb1111cccc2222dddd3333eeee4444ffff5555aaaa6666bbbb7777";
const VERSION: &str = "245.0.0.beta001-1";
/// The release the installed build was made from.
const OLD_SUM: &str = "9999000088881111777722226666333355554444444455553333666622227777";
const OLD_VERSION: &str = "244.0.0.beta003-1";
const DEB: &[u8] = b"a made-up .deb";
const INFO: &str = "/usr/bin/flatpak info --user --show-commit org.example.Meet";
const QUERY: &str = "https://aur.archlinux.org/rpc/v5/info?arg%5B%5D=example-meet";
const STAYS_OLD: &str = "a running org.example.Meet keeps its old build until it is started again";

struct Machine {
    host: FakeHost,
    folder: PathBuf,
}

/// The installed commit before the build and after it.
fn before() -> String {
    commit("0a0a")
}

fn after() -> String {
    commit("0b0b")
}

fn record_text(sha256: &str, version: &str, commit: &str) -> String {
    format!("{sha256}\n{version}\n{commit}\n")
}

/// Every answer as for a good build of the recipe's release over the older one sysup built.
fn machine(test: &str) -> Machine {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-scratch/rebuild")
        .join(test);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(folder.join("manifest")).unwrap();
    let mut m = Machine {
        host: FakeHost::new(),
        folder: folder.clone(),
    };
    m.source(&format!("{APP}.yml"), "app-id: org.example.Meet\n");
    m.source(&format!("{APP}.desktop"), "[Desktop Entry]\n");
    m.source("meet.sh", "#!/bin/sh\nexec /app/meet/meet \"$@\"\n");
    m.commit_recipe(PKGBUILD);
    m.host.recipes = Some(folder.clone());
    m.host.rebuilds = Some(RealHost::in_folder(&folder));
    m.record(Some(&record_text(OLD_SUM, OLD_VERSION, &before())));
    m.host.answer_in_turn(INFO, &[Ok(&before()), Ok(&after())]);
    m.host.bodies.insert(ADDRESS.to_string(), Ok(DEB.to_vec()));
    m.answer_sum(SUM);
    m
}

impl Machine {
    fn manifest(&self) -> String {
        self.path(&format!("manifest/{APP}.yml"))
    }

    fn path(&self, inside: &str) -> String {
        self.folder.join(inside).to_str().unwrap().to_string()
    }

    /// The program's folder in sysup's cache folder.
    fn cache(&self) -> String {
        self.path(&format!("cache/rebuild/{APP}"))
    }

    fn deb(&self) -> String {
        format!("{}/sources/{RECIPE}.deb", self.cache())
    }

    /// Puts a file into the manifest's folder.
    fn source(&self, name: &str, text: &str) {
        std::fs::write(self.folder.join("manifest").join(name), text).unwrap();
    }

    fn answer_sum(&mut self, sum: &str) {
        let (call, line) = (
            format!("/usr/bin/sha256sum {}", self.deb()),
            format!("{sum}  {}\n", self.deb()),
        );
        self.host.answer(&call, Ok(&line));
    }

    /// The recipe's newest commit in the stand-in for the AUR holds this PKGBUILD and an icon.
    fn commit_recipe(&self, pkgbuild: &str) {
        let work = self.path(&format!("remotes/{RECIPE}.git"));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(Path::new(&work).join("PKGBUILD"), pkgbuild).unwrap();
        std::fs::write(Path::new(&work).join("icon.png"), b"\x89PNG\xff\xfe").unwrap();
        for args in [
            &["init", "--quiet", "-b", "master"][..],
            &["add", "-A"],
            &["commit", "--quiet", "--allow-empty", "-m", "a release"],
        ] {
            let mut all = vec!["-C".to_string(), work.clone()];
            all.extend(args.iter().map(ToString::to_string));
            real_git(&self.folder, &all).unwrap();
        }
    }

    fn record(&self, text: Option<&str>) {
        self.host
            .rebuilds()
            .write_rebuild_record(APP, RebuildRecord::LastBuild, text)
            .unwrap();
    }

    fn recorded(&self) -> Option<String> {
        self.host
            .rebuilds()
            .read_rebuild_record(APP, RebuildRecord::LastBuild)
            .unwrap()
    }

    fn run(&self) -> Exit {
        rebuild(
            &self.host,
            &[
                "--recipe",
                RECIPE,
                "--from",
                FROM,
                "--manifest",
                &self.manifest(),
                APP,
            ],
        )
    }

    /// Runs the command once more; the one line it says.
    fn run_says(&self, exit: Exit) -> String {
        self.host.said.borrow_mut().clear();
        self.host.log.borrow_mut().clear();
        assert_eq!(self.run(), exit, "{:?}", self.host.said());
        let said = self.host.said();
        assert_eq!(said.len(), 1, "{said:?}");
        said[0].clone()
    }

    /// The run ends with exit 1 and `rebuild APP: NOT UPDATED: WHY`; the record is as it was and
    /// no source folder is left.
    fn not_updated(&self, why: &str) {
        let record = self.recorded();
        assert_eq!(
            self.run_says(Exit::Fault),
            format!("rebuild {APP}: NOT UPDATED: {why}")
        );
        assert_eq!(self.recorded(), record);
        self.no_sources_left();
    }

    fn no_sources_left(&self) {
        assert!(!Path::new(&self.cache()).join("sources").exists());
    }

    fn started(&self, what: &str) -> bool {
        self.host.log().iter().any(|call| call.contains(what))
    }

    fn nothing_built(&self) {
        assert!(!self.started("flatpak-builder"), "{:?}", self.host.log());
    }

    fn nothing_downloaded(&self) {
        assert!(!self.started("https://download"), "{:?}", self.host.log());
        self.nothing_built();
    }

    /// The lines of `sysup status` that name the program.
    fn status(&mut self) -> Vec<String> {
        with_programs(&mut self.host);
        self.host.said.borrow_mut().clear();
        self.host.log.borrow_mut().clear();
        assert_eq!(command(&self.host, "status"), Exit::Done);
        self.nothing_downloaded();
        assert!(!self.started("aur.archlinux.org"), "{:?}", self.host.log());
        let said = self.host.said().into_iter();
        said.filter(|line| line.contains(APP)).collect()
    }
}

fn rebuild(host: &impl Host, args: &[&str]) -> Exit {
    let mut call = vec!["rebuild".to_string()];
    call.extend(args.iter().map(ToString::to_string));
    run(&call, host)
}

#[test]
fn a_program_that_is_not_installed_is_left_alone_and_nothing_is_fetched() {
    let mut m = machine("not_installed");
    m.host.answer(
        INFO,
        Err("exit status: 1: error: org.example.Meet/*unspecified*/*unspecified* not installed"),
    );
    assert_eq!(
        m.run_says(Exit::Done),
        "rebuild org.example.Meet: not installed, nothing to update"
    );
    assert_eq!(m.host.log(), [INFO]);
}

#[test]
fn a_flatpak_that_fails_otherwise_is_not_taken_for_a_program_that_is_not_installed() {
    let mut m = machine("flatpak_fails");
    m.host.answer(
        INFO,
        Err("exit status: 1: error: Unable to open the installation"),
    );
    m.not_updated("flatpak info failed (exit status: 1: error: Unable to open the installation)");
    m.host.answer(INFO, Ok("0a0a\n"));
    m.not_updated("flatpak info gave no commit sysup can read: \"0a0a\"");
    assert_eq!(m.host.log(), [INFO]);
}

#[test]
fn the_release_the_installed_build_was_made_from_is_up_to_date() {
    let mut m = machine("up_to_date");
    m.host.answer(INFO, Ok(&before()));
    m.record(Some(&record_text(SUM, VERSION, &before())));
    assert_eq!(
        m.run_says(Exit::Done),
        "rebuild org.example.Meet: 245.0.0.beta001-1 is up to date"
    );
    m.nothing_downloaded();
    // A checksum the recipe writes in capitals is the same checksum.
    m.commit_recipe(&PKGBUILD.replace(SUM, &SUM.to_uppercase()));
    assert_eq!(
        m.run_says(Exit::Done),
        "rebuild org.example.Meet: 245.0.0.beta001-1 is up to date"
    );
    m.nothing_downloaded();
}

#[test]
fn a_new_release_is_downloaded_checked_built_installed_and_recorded() {
    let mut m = machine("new_release");
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(m.path("manifest/meet.sh"), mode).unwrap();
    // What the build finds in its folder of sources.
    m.host.builder =
        "ls sources >seen; cat sources/*.deb >>seen; test -x sources/meet.sh && echo ' x' >>seen"
            .to_string();
    assert_eq!(
        m.run_says(Exit::Done),
        format!("rebuild {APP}: {OLD_VERSION} -> {VERSION} installed; {STAYS_OLD}")
    );
    let (cache, manifest) = (m.cache(), m.manifest());
    let log = m.host.log();
    let (git, others): (Vec<String>, Vec<String>) = log
        .into_iter()
        .partition(|call| call.split(' ').any(|word| word == GIT));
    assert_eq!(
        others,
        [
            INFO.to_string(),
            format!("fresh sources {APP} from {manifest}"),
            format!(
                "fetch {ADDRESS} -> {cache}/sources/{RECIPE}.deb, at most 1073741824 bytes in 900s"
            ),
            format!("/usr/bin/sha256sum {cache}/sources/{RECIPE}.deb"),
            format!(
                "in {cache}: /usr/bin/flatpak-builder --user --install --force-clean --state-dir={cache}/state {cache}/build {cache}/sources/{APP}.yml >{cache}/build.log, at most 1800s"
            ),
            INFO.to_string(),
            format!("remove sources {APP}"),
        ]
    );
    // The recipe is fetched under the limits of `sysup aur`, into a clone of rebuild's own.
    let clone = m.path(&format!("state/rebuild/{APP}/recipe.git"));
    assert_eq!(
        git[1],
        format!(
            "/usr/bin/env GIT_TERMINAL_PROMPT=0 /usr/bin/git -c http.lowSpeedLimit=1000 -c http.lowSpeedTime=30 -C {clone} fetch --quiet --no-tags https://aur.archlinux.org/{RECIPE}.git +refs/heads/master:refs/heads/master"
        )
    );
    assert_eq!(
        std::fs::read_to_string(m.path(&format!("cache/rebuild/{APP}/seen"))).unwrap(),
        format!("{RECIPE}.deb\nmeet.sh\n{APP}.desktop\n{APP}.yml\na made-up .deb x\n")
    );
    assert_eq!(m.recorded(), Some(record_text(SUM, VERSION, &after())));
    m.no_sources_left();
    assert!(m.status().is_empty());
}

#[test]
fn a_rebuild_starts_no_makepkg_no_pacman_and_no_sudo() {
    let m = machine("only_these_programs");
    m.run_says(Exit::Done);
    assert!(m.started("flatpak-builder"));
    for never in ["makepkg", "pacman", "sudo"] {
        assert!(!m.started(never), "{:?}", m.host.log());
    }
}

#[test]
fn a_build_made_by_hand_is_built_once_by_sysup_and_is_up_to_date_after_that() {
    let m = machine("no_record");
    m.record(None);
    assert_eq!(
        m.run_says(Exit::Done),
        format!(
            "rebuild {APP}: {VERSION} installed (the build before was not made by sysup); {STAYS_OLD}"
        )
    );
    assert!(m.started("flatpak-builder"));
    assert_eq!(
        m.run_says(Exit::Done),
        format!("rebuild {APP}: {VERSION} is up to date")
    );
    m.nothing_downloaded();
}

#[test]
fn a_build_made_by_hand_since_the_last_one_of_sysup_is_built_again() {
    let m = machine("by_hand_since");
    m.record(Some(&record_text(SUM, VERSION, &commit("0c0c"))));
    assert_eq!(
        m.run_says(Exit::Done),
        format!(
            "rebuild {APP}: {VERSION} installed (the build before was not made by sysup); {STAYS_OLD}"
        )
    );
    assert_eq!(m.recorded(), Some(record_text(SUM, VERSION, &after())));
}

#[test]
fn a_record_that_does_not_read_counts_as_none() {
    for (test, text) in [
        ("record_empty", String::new()),
        ("record_cut", format!("{SUM}\n{VERSION}\n")),
        (
            "record_odd_version",
            record_text(SUM, "1\u{1b}[2J", &before()),
        ),
    ] {
        let m = machine(test);
        m.record(Some(&text));
        assert_eq!(
            m.run_says(Exit::Done),
            format!(
                "rebuild {APP}: {VERSION} installed (the build before was not made by sysup); {STAYS_OLD}"
            )
        );
        assert_eq!(m.recorded(), Some(record_text(SUM, VERSION, &after())));
    }
}

#[test]
fn a_download_with_another_checksum_is_not_built() {
    let mut m = machine("checksum");
    m.answer_sum(OLD_SUM);
    m.not_updated(&format!(
        "the sha256 of {RECIPE}.deb is {OLD_SUM}, the recipe names {SUM}"
    ));
    assert!(m.started("https://download"));
    m.nothing_built();
}

#[test]
fn an_address_outside_the_given_start_is_not_followed() {
    let m = machine("prefix");
    for (address, why) in [
        (
            "https://download.example.net/meet.deb",
            "does not start with https://download.example.org/",
        ),
        (
            "http://download.example.org/meet.deb",
            "does not start with https://download.example.org/",
        ),
        (
            "https://download.example.org.example.net/meet.deb",
            "does not start with https://download.example.org/",
        ),
        (
            "https://download.example.org/Meet/../other/meet.deb",
            "steps up out of a folder (..)",
        ),
        (
            "https://download.example.org/Meet/%2E./other/meet.deb",
            "steps up out of a folder (..)",
        ),
        (
            "https://download.example.org/Meet/..%2fother/meet.deb",
            "steps up out of a folder (..)",
        ),
    ] {
        m.commit_recipe(&PKGBUILD.replace(ADDRESS, address));
        m.not_updated(&format!(
            "the recipe {RECIPE} does not read: its address \"{address}\" {why}"
        ));
        m.nothing_downloaded();
    }
}

#[test]
fn a_recipe_that_does_not_read_downloads_nothing() {
    let m = machine("does_not_read");
    let source = format!("source_x86_64=(\"{ADDRESS}\")\n");
    let sums = format!("sha256sums_x86_64=(\"{SUM}\")\n");
    assert!(PKGBUILD.contains(&source) && PKGBUILD.contains(&sums));
    let long = format!("{FROM}{}.deb", "a".repeat(2000));
    let short_sum = &SUM[1..];
    let bad_character = "holds more than letters, digits and . _ ~ + % / : -";
    for (what, pkgbuild, why) in [
        (
            "no source line",
            PKGBUILD.replace(&source, ""),
            "it has no source_x86_64= line".to_string(),
        ),
        (
            "an indented source line only",
            PKGBUILD.replace(&source, &format!("  {source}")),
            "it has no source_x86_64= line".to_string(),
        ),
        (
            "two source lines",
            PKGBUILD.replace(&source, &format!("{source}{source}")),
            "line 13: a second source_x86_64 line".to_string(),
        ),
        (
            "a second source line that adds a value",
            PKGBUILD.replace(&source, &format!("{source}source_x86_64+=(\"x\")\n")),
            "line 13: a second source_x86_64 line".to_string(),
        ),
        (
            "two values",
            PKGBUILD.replace(&source, "source_x86_64=(\"a\" \"b\")\n"),
            format!("its address \"a\" \"b\" {bad_character}"),
        ),
        (
            "a value over two lines",
            PKGBUILD.replace(&source, &format!("source_x86_64=(\n\"{ADDRESS}\")\n")),
            "line 12, \"source_x86_64=(\", is not source_x86_64=(VALUE)".to_string(),
        ),
        (
            "a comment after the value",
            PKGBUILD.replace(&source, "source_x86_64=(\"a\") # new\n"),
            "line 12, \"source_x86_64=(\"a\") # new\", is not source_x86_64=(VALUE)".to_string(),
        ),
        (
            "a dollar sign in the address",
            PKGBUILD.replace(ADDRESS, "https://download.example.org/${pkgver}.deb"),
            format!("its address \"https://download.example.org/${{pkgver}}.deb\" {bad_character}"),
        ),
        (
            "quotes that do not match",
            PKGBUILD.replace(&source, &format!("source_x86_64=(\"{FROM}a.deb')\n")),
            format!("its address \"\"{FROM}a.deb'\" {bad_character}"),
        ),
        (
            "an address longer than 2000 bytes",
            PKGBUILD.replace(ADDRESS, &long),
            "its address is longer than 2000 bytes".to_string(),
        ),
        (
            "an address that does not end in .deb",
            PKGBUILD.replace(ADDRESS, &format!("{FROM}a.deb/meet.rpm")),
            format!("its address \"{FROM}a.deb/meet.rpm\" does not end in .deb"),
        ),
        (
            "no checksum line",
            PKGBUILD.replace(&sums, ""),
            "it has no sha256sums_x86_64= line".to_string(),
        ),
        (
            "two checksum lines",
            PKGBUILD.replace(&sums, &format!("{sums}{sums}")),
            "line 15: a second sha256sums_x86_64 line".to_string(),
        ),
        (
            "a checksum of 63 digits",
            PKGBUILD.replace(SUM, short_sum),
            format!("its checksum \"{short_sum}\" is not one of 64 hexadecimal digits"),
        ),
        (
            "SKIP in place of the checksum",
            PKGBUILD.replace(SUM, "SKIP"),
            "its checksum \"SKIP\" is not one of 64 hexadecimal digits".to_string(),
        ),
        (
            "a here-document",
            format!("{PKGBUILD}cat <<END\nEND\n"),
            "it holds a here-document (<<), which sysup does not judge".to_string(),
        ),
        (
            "a version that is a command",
            PKGBUILD.replace("pkgver=245.0.0.beta001", "pkgver=$(id)"),
            "line 4, \"pkgver=$(id)\", is not one plain pkgver value".to_string(),
        ),
    ] {
        assert_ne!(pkgbuild, PKGBUILD, "{what}");
        m.commit_recipe(&pkgbuild);
        m.not_updated(&format!("the recipe {RECIPE} does not read: {why}"));
        m.nothing_downloaded();
    }
}

#[test]
fn a_value_in_single_quotes_or_none_reads_as_well() {
    for (test, quote) in [("single_quotes", "'"), ("no_quotes", "")] {
        let m = machine(test);
        let pkgbuild = PKGBUILD
            .replace(
                &format!("\"{ADDRESS}\""),
                &format!("{quote}{ADDRESS}{quote}"),
            )
            .replace(&format!("\"{SUM}\""), &format!("{quote}{SUM}{quote}"));
        assert_ne!(pkgbuild, PKGBUILD);
        m.commit_recipe(&pkgbuild);
        assert_eq!(
            m.run_says(Exit::Done),
            format!("rebuild {APP}: {OLD_VERSION} -> {VERSION} installed; {STAYS_OLD}")
        );
    }
}

#[test]
fn a_recipe_without_a_pkgbuild_is_not_updated() {
    let m = machine("no_pkgbuild");
    let work = m.path(&format!("remotes/{RECIPE}.git"));
    for args in [
        &["rm", "--quiet", "PKGBUILD"][..],
        &["commit", "--quiet", "-m", "x"],
    ] {
        let mut all = vec!["-C".to_string(), work.clone()];
        all.extend(args.iter().map(ToString::to_string));
        real_git(&m.folder, &all).unwrap();
    }
    let said = m.run_says(Exit::Fault);
    let start = format!("rebuild {APP}: NOT UPDATED: the PKGBUILD of {RECIPE} cannot be read (");
    assert!(said.starts_with(&start), "{said}");
    m.nothing_downloaded();
}

#[test]
fn a_server_that_does_not_answer_changes_nothing_and_status_says_so_until_a_good_run() {
    let mut m = machine("no_answer");
    for why in ["io: Connection refused", "timeout: global", "HTTP 404"] {
        m.host
            .bodies
            .insert(ADDRESS.to_string(), Err(why.to_string()));
        m.host.answer(INFO, Ok(&before()));
        let line = format!(
            "rebuild {APP}: download.example.org did not answer for the .deb ({why}); nothing changed"
        );
        assert_eq!(m.run_says(Exit::Done), line);
        m.nothing_built();
        m.no_sources_left();
        assert_eq!(m.status(), [line]);
    }
    assert_eq!(
        m.recorded(),
        Some(record_text(OLD_SUM, OLD_VERSION, &before()))
    );
    m.host.bodies.insert(ADDRESS.to_string(), Ok(DEB.to_vec()));
    m.host.answer_in_turn(INFO, &[Ok(&before()), Ok(&after())]);
    m.run_says(Exit::Done);
    assert!(m.status().is_empty());
}

#[test]
fn a_download_past_the_limit_a_failed_tls_connection_and_a_full_disk_are_not_updated() {
    let mut m = machine("past_limit");
    m.host.fetched_past_limit = true;
    m.not_updated("the .deb is larger than 1 GiB; sysup reads no more");
    m.nothing_built();
    let mut m = machine("certificate");
    m.host.certificate_fails = Some("io: invalid peer certificate: UnknownIssuer".to_string());
    m.not_updated(
        "the TLS connection to download.example.org failed (io: invalid peer certificate: UnknownIssuer)",
    );
    m.nothing_built();
    let mut m = machine("full_disk");
    m.host.store_fails = Some("could not write x (No space left on device)".to_string());
    m.not_updated("the .deb could not be stored (could not write x (No space left on device))");
    m.nothing_built();
}

#[test]
fn a_failed_build_names_its_status_and_the_logs_last_line_and_status_repeats_it_until_a_good_run() {
    let mut m = machine("build_fails");
    m.host.builder =
        "echo Building; printf 'Error: module \\033[2Jmeet: Child process exited\\n\\n' >&2; exit 1"
            .to_string();
    let why = format!(
        "flatpak-builder failed (exit status: 1); the last line of its log: Error: module [2Jmeet: Child process exited; the log: {}/build.log",
        m.cache()
    );
    m.host.answer(INFO, Ok(&before()));
    m.not_updated(&why);
    assert_eq!(
        std::fs::read_to_string(format!("{}/build.log", m.cache())).unwrap(),
        "Building\nError: module \u{1b}[2Jmeet: Child process exited\n\n"
    );
    assert_eq!(m.status(), [format!("rebuild {APP}: NOT UPDATED: {why}")]);

    // The log is replaced by the next run, whose output is empty here.
    m.host.builder = "exit 7".to_string();
    m.not_updated(&format!(
        "flatpak-builder failed (exit status: 7); its log is empty: {}/build.log",
        m.cache()
    ));

    m.host.builder = "echo 'Pruning cache'".to_string();
    m.host.answer_in_turn(INFO, &[Ok(&before()), Ok(&after())]);
    m.run_says(Exit::Done);
    assert!(m.status().is_empty());
}

#[test]
fn status_repeats_the_line_even_when_the_server_list_cannot_be_read() {
    let mut m = machine("status_without_list");
    m.answer_sum(OLD_SUM);
    let line = m.run_says(Exit::Fault);
    *m.host.server_list.borrow_mut() = None;
    m.host.said.borrow_mut().clear();
    assert_eq!(command(&m.host, "status"), Exit::Fault);
    assert_eq!(
        m.host.said(),
        [
            "packages: error: the file /etc/pacman.d/mirrorlist is missing",
            &line
        ]
    );
}

#[test]
fn a_program_removed_since_a_failed_run_is_no_longer_named_by_status() {
    let mut m = machine("removed_since");
    m.answer_sum(OLD_SUM);
    m.run_says(Exit::Fault);
    assert_eq!(m.status().len(), 1);
    m.host
        .answer(INFO, Err("exit status: 1: error: x not installed"));
    m.run_says(Exit::Done);
    assert!(m.status().is_empty());
}

#[test]
fn a_build_past_its_time_limit_is_ended_with_the_child_it_started() {
    let mut m = machine("time_limit");
    m.host.builder = "echo Building; sleep 60 & echo $! >child; wait".to_string();
    m.host.builder_limit = Some(Duration::from_millis(500));
    m.host.answer(INFO, Ok(&before()));
    let started = std::time::Instant::now();
    m.not_updated(&format!(
        "flatpak-builder ran longer than 30 minutes and was ended with everything it started; the last line of its log: Building; the log: {}/build.log",
        m.cache()
    ));
    assert!(started.elapsed() < Duration::from_secs(30));
    let child = std::fs::read_to_string(format!("{}/child", m.cache())).unwrap();
    let ps = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", child.trim()])
        .output()
        .unwrap();
    let state = String::from_utf8(ps.stdout).unwrap();
    assert!(
        state.trim().is_empty() || state.starts_with('Z'),
        "the child still runs: {state}"
    );
}

#[test]
fn a_build_that_ends_0_and_leaves_the_installed_program_as_it_was_is_not_updated() {
    let mut m = machine("same_commit");
    m.host.answer(INFO, Ok(&before()));
    m.not_updated(&format!(
        "flatpak-builder ended without an error, but the installed build of {APP} is the one from before (does the manifest build another program?)"
    ));
    assert!(m.started("flatpak-builder"));
    m.host.answer_in_turn(
        INFO,
        &[
            Ok(&before()),
            Err(
                "exit status: 1: error: org.example.Meet/*unspecified*/*unspecified* not installed",
            ),
        ],
    );
    m.not_updated(&format!(
        "flatpak-builder ended without an error, but {APP} is not installed any more"
    ));
}

#[test]
fn a_manifest_folder_with_anything_but_small_regular_files_and_the_manifest_is_not_built_from() {
    type Change = fn(&Machine);
    let cases: [(&str, Change, &str); 6] = [
        (
            "link",
            |m| {
                std::os::unix::fs::symlink(m.manifest(), m.path("manifest/link")).unwrap();
            },
            "DIR/link in the manifest's folder is not a regular file",
        ),
        (
            "folder",
            |m| std::fs::create_dir(m.path("manifest/.flatpak-builder")).unwrap(),
            "DIR/.flatpak-builder in the manifest's folder is not a regular file",
        ),
        (
            "no_manifest",
            |m| std::fs::remove_file(m.manifest()).unwrap(),
            "there is no manifest DIR/org.example.Meet.yml",
        ),
        (
            "large",
            |m| m.source("large", &"a".repeat(1024 * 1024 + 1)),
            "DIR/large in the manifest's folder is larger than 1 MiB",
        ),
        (
            "many",
            |m| {
                for n in 0..62 {
                    m.source(&format!("file{n}"), "x");
                }
            },
            "the manifest's folder DIR holds more than 64 files",
        ),
        (
            "own_deb",
            |m| m.source("example-meet.deb", "not checked"),
            "DIR/example-meet.deb in the manifest's folder has the name of the file to download",
        ),
    ];
    for (test, change, why) in cases {
        let m = machine(&format!("sources_{test}"));
        change(&m);
        m.not_updated(&why.replace("DIR", &m.path("manifest")));
        m.nothing_downloaded();
    }
    // 64 files, one of them of 1 MiB, are taken.
    let m = machine("sources_most");
    m.source("large", &"a".repeat(1024 * 1024));
    for n in 0..60 {
        m.source(&format!("file{n}"), "x");
    }
    m.run_says(Exit::Done);
    assert!(m.started("flatpak-builder"));
}

#[test]
fn a_source_folder_left_by_an_earlier_run_is_emptied_first() {
    let mut m = machine("left_sources");
    std::fs::create_dir_all(format!("{}/sources", m.cache())).unwrap();
    std::fs::write(format!("{}/sources/old.deb", m.cache()), "old").unwrap();
    let mode = |path: &str| std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(path).unwrap());
    std::fs::set_permissions(
        m.cache(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    m.host.builder = "ls sources >seen; ls -ld sources >>seen".to_string();
    m.run_says(Exit::Done);
    let seen = std::fs::read_to_string(format!("{}/seen", m.cache())).unwrap();
    assert!(!seen.contains("old.deb"), "{seen}");
    assert!(seen.contains("\ndrwx------"), "{seen}");
    assert_eq!(mode(&m.cache()) & 0o777, 0o700);
}

#[test]
fn a_source_folder_that_cannot_be_removed_is_named_and_makes_the_run_end_with_exit_1() {
    let mut m = machine("sources_stay");
    let left = "could not remove /cache/sources (Permission denied)";
    m.host.sources_stay = Some(left.to_string());
    assert_eq!(
        m.run_says(Exit::Fault),
        format!("rebuild {APP}: {OLD_VERSION} -> {VERSION} installed; {STAYS_OLD}; {left}")
    );
    assert_eq!(m.recorded(), Some(record_text(SUM, VERSION, &after())));
    // The program was installed: status has nothing to repeat.
    assert!(m.status().is_empty());
}

#[test]
fn a_record_or_a_kept_line_that_cannot_be_written_is_named_and_makes_the_run_end_with_exit_1() {
    // The record's place is taken by a folder that is not empty while the build runs.
    let mut m = machine("record_not_written");
    m.record(None);
    let state = m.path(&format!("state/rebuild/{APP}"));
    m.host.builder = format!("mkdir -p {state}/last_build/x");
    let said = m.run_says(Exit::Fault);
    let start = format!(
        "rebuild {APP}: NOT UPDATED: {VERSION} is installed, but that could not be recorded (could not write {state}/last_build ("
    );
    assert!(
        said.starts_with(&start) && said.ends_with("); the next run builds it again"),
        "{said}"
    );
    m.no_sources_left();

    let m = machine("kept_line_not_removed");
    let state = m.path(&format!("state/rebuild/{APP}"));
    std::fs::create_dir_all(format!("{state}/kept_line")).unwrap();
    let said = m.run_says(Exit::Fault);
    let start = format!(
        "rebuild {APP}: {OLD_VERSION} -> {VERSION} installed; {STAYS_OLD}; the line for sysup status could not be stored or removed (could not remove {state}/kept_line ("
    );
    assert!(said.starts_with(&start), "{said}");
}

#[test]
fn a_wrong_rebuild_call_prints_the_usage_and_runs_nothing() {
    let host = FakeHost::new();
    let manifest = "/manifests/org.example.Meet.yml";
    let good = [
        "--recipe",
        RECIPE,
        "--from",
        FROM,
        "--manifest",
        manifest,
        APP,
    ];
    let with = |at: usize, word: &'static str| {
        let mut call = good.to_vec();
        call[at] = word;
        call
    };
    let mut calls: Vec<Vec<&str>> = vec![
        vec![],
        vec![APP],
        good[..6].to_vec(),
        good[2..].to_vec(),
        [&good[..2], &good[4..]].concat(),
        [&good[..4], &good[6..]].concat(),
        [&good[..2], &good[..]].concat(),
        [&good[..], &["org.example.Other"]].concat(),
        [&[APP], &good[..6]].concat(),
        [&good[..], &["--latest"]].concat(),
        [&["--latest"], &good[..]].concat(),
        [&["--latest", "x"], &good[..]].concat(),
        with(0, "--name"),
        with(1, "../example-meet"),
        with(1, "-example-meet"),
        with(5, "manifests/org.example.Meet.yml"),
    ];
    for from in [
        "http://download.example.org/",
        "https://download.example.org",
        "https:///Meet/",
        "https://-x/",
        "https://user@download.example.org/",
        "https://download.example.org/${pkgver}/",
        "https://download.example.org/a b/",
        "download.example.org/",
        "",
    ] {
        calls.push(with(3, from));
    }
    let long = "a".repeat(256);
    for app in [
        "",
        ".org",
        "-org",
        "org/example",
        "org.example.Me\u{e9}t",
        "a b",
    ] {
        calls.push(with(6, app));
    }
    calls.push([&good[..6], &[long.as_str()]].concat());
    for call in &calls {
        host.said.borrow_mut().clear();
        assert_eq!(rebuild(&host, call), Exit::Usage, "{call:?}");
        let said = host.said();
        assert_eq!(said.len(), 2, "{call:?}: {said:?}");
        assert!(
            said[0].ends_with(" | rebuild --recipe NAME --from PREFIX --manifest FILE APP_ID"),
            "{said:?}"
        );
        assert!(said[1].contains("rebuild "), "{said:?}");
    }
    assert!(host.log().is_empty(), "{:?}", host.log());
}

#[test]
fn the_options_stand_in_any_order() {
    let m = machine("any_order");
    let manifest = m.manifest();
    let args = [
        "--manifest",
        manifest.as_str(),
        "--recipe",
        RECIPE,
        "--from",
        FROM,
        APP,
    ];
    assert_eq!(rebuild(&m.host, &args), Exit::Done);
    assert!(m.started("flatpak-builder"));
}

/// The real host takes the folders from the environment: the test runs itself once more with the
/// two variables set.
#[test]
fn the_records_lie_in_the_users_state_folder_and_the_sources_in_the_cache_folder() {
    if std::env::var_os("SYSUP_REBUILD_CHILD").is_some() {
        let host = RealHost::new();
        host.write_rebuild_record(APP, RebuildRecord::KeptLine, Some("a line\n"))
            .unwrap();
        assert_eq!(crate::rebuild::status_lines(&host), ["a line"]);
        host.rebuild_clone(APP).unwrap();
        let manifest = std::env::var("SYSUP_REBUILD_CHILD").unwrap();
        host.fresh_sources(APP, &manifest, "x.deb").unwrap();
        return;
    }
    let m = machine("environment");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "flow_tests::rebuild::the_records_lie_in_the_users_state_folder_and_the_sources_in_the_cache_folder",
            "--test-threads=1",
        ])
        .env("SYSUP_REBUILD_CHILD", m.manifest())
        .env("XDG_STATE_HOME", m.path("xdg_state"))
        .env("XDG_CACHE_HOME", m.path("xdg_cache"))
        .output()
        .unwrap();
    assert!(child.status.success(), "{child:?}");
    for file in [
        format!("xdg_state/sysup/rebuild/{APP}/kept_line"),
        format!("xdg_cache/sysup/rebuild/{APP}/sources/{APP}.yml"),
    ] {
        assert!(Path::new(&m.path(&file)).is_file(), "{file}");
    }
}

/// The AUR's answer for one package, or for none.
fn query_answer(results: &str) -> String {
    format!(r#"{{"resultcount":1,"results":[{results}],"type":"multiinfo","version":5}}"#)
}

#[test]
fn a_recipe_that_cannot_be_fetched_is_told_apart_by_the_aurs_query() {
    let mut m = machine("no_fetch");
    std::fs::remove_dir_all(m.path("remotes")).unwrap();
    m.host.answer(INFO, Ok(&before()));
    // The query does not answer either.
    m.host
        .pages
        .insert(QUERY.to_string(), Err("timeout: global".to_string()));
    let line = format!("rebuild {APP}: the AUR did not answer (timeout: global); nothing changed");
    assert_eq!(m.run_says(Exit::Done), line);
    m.nothing_downloaded();
    assert_eq!(m.status(), [line]);
    // The query answers and lists the recipe: the repository did not get through.
    let listed = format!(
        r#"{{"LastModified":1795509875,"Name":"{RECIPE}","PackageBase":"{RECIPE}","Version":"{VERSION}"}}"#
    );
    m.host
        .pages
        .insert(QUERY.to_string(), Ok(query_answer(&listed)));
    let said = m.run_says(Exit::Done);
    let start = format!("rebuild {APP}: the AUR did not answer (exit status: 128: ");
    assert!(
        said.starts_with(&start) && said.ends_with("); nothing changed"),
        "{said}"
    );
    m.nothing_downloaded();
    // The AUR has no such recipe any more.
    m.host.pages.insert(QUERY.to_string(), Ok(query_answer("")));
    m.not_updated(&format!("the AUR has no recipe {RECIPE} any more"));
    m.nothing_downloaded();
}

#[test]
fn a_rebuild_and_an_aur_package_of_the_recipes_name_keep_apart() {
    let m = machine("apart");
    let real = m.host.rebuilds();
    m.run_says(Exit::Done);
    assert_eq!(real.recorded_recipes(), Ok(vec![]));
    assert_eq!(real.recorded_rebuilds(), Ok(vec![APP.to_string()]));

    // `sysup aur` keeps a package of the same name: its clone holds a commit of its own.
    let held = "example-meet: HELD: no recipe of it is confirmed yet";
    let clone = real.recipe_clone(RECIPE).unwrap();
    let git = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        real_git(&m.folder, &args)
    };
    git(&["init", "--bare", "--quiet", &clone]).unwrap();
    for (record, text) in [
        (RecipeRecord::ConfirmedCommit, "aur's own commit\n"),
        (RecipeRecord::HeldOrWaitingLine, held),
    ] {
        real.write_recipe_record(RECIPE, record, Some(text))
            .unwrap();
    }
    m.commit_recipe(&PKGBUILD.replace(SUM, "SKIP"));
    let line = m.run_says(Exit::Fault);
    assert_eq!(crate::aur::status_lines(real), [held]);
    assert_eq!(
        real.read_recipe_record(RECIPE, RecipeRecord::ConfirmedCommit),
        Ok(Some("aur's own commit\n".to_string()))
    );
    assert!(git(&["-C", &clone, "rev-parse", "--verify", "refs/heads/master"]).is_err());
    assert_eq!(crate::rebuild::status_lines(real), [line]);
}
