# sysup

`sysup` keeps an Arch Linux workstation a week behind Arch without anyone moving dates by
hand, and updates its Flatpak programs while holding back any program whose new build's
permissions are not exactly those of the installed one. It also updates single packages from a
pacman repository that is not on the system's list, each checked against that repository's
list and its maker's signature, and programs built here from a recipe of the AUR, Arch's user
repository, by itself only when the newest recipe changed nothing but its version and its
checksums and has been on the AUR for seven times 24 hours (`--latest` drops that wait for the
programs it names). And it builds a Flatpak program that was built here from its maker's `.deb`
again when the maker has published another one.

It is for a machine whose pacman server list (`/etc/pacman.d/mirrorlist`) names exactly one
server: the [Arch Linux Archive](https://archive.archlinux.org/)'s snapshot of one day, such as

```
Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch
```

With that file, `pacman -Syu` brings the packages of that day and nothing newer. `sysup day`
moves the day in that line; pacman does the rest.

## Commands

| Command | What it does | Example line it prints |
|---|---|---|
| `sysup day` | Moves the snapshot day to today minus seven, unless something holds it | `packages: the snapshot day moves 2026/11/27 -> 2026/11/28` |
| `sysup flatpak` | Updates every installed Flatpak program whose new build passes every check, then the runtimes | `flatpak: org.mozilla.firefox updated (d057114ba98d -> 1a2b3c4d5e6f), same permissions` |
| `sysup status` | Says what `day` and `flatpak` would do, repeats the held and waiting lines of the last `aur` run and the line of a `rebuild` run that did not end well; changes nothing and calls no `sudo` | `packages: the snapshot day would move 2026/11/27 -> 2026/11/28` |
| `sysup news` | Prints the unread items of Arch's news feed, oldest first | `== 2026-10-21  Update to php ≥ 8.5.12 and/or php-legacy ≥ 8.3.36 to prevent remote code execution` |
| `sysup ack` | Marks every item of the feed as read and names each item it newly marks | `news: marked as read: 2026-10-21 "Update to php ≥ 8.5.12 …"` |
| `sysup package --repo URL --db NAME --keyring FILE PACKAGE…` | Updates each named package from that repository when its new build is a week old and passes every check (see below) | `package omaview: 0.1.2-1 -> 0.1.3-1 installed` |
| `sysup aur [--latest] PACKAGE…` | Builds and installs each named package from its AUR recipe when the newest recipe differs from the confirmed one only in its version and checksums and has been on the AUR for seven times 24 hours; `--latest` drops the seven days (see below) | `enpass-bin: 6.12.6.2258-1 -> 6.12.7.2300-1` |
| `sysup aur diff PACKAGE` | Shows what changed between the confirmed recipe and the newest one, and notes that newest commit as the one `accept` takes; changes nothing else | `--- PKGBUILD: confirmed line 9, newest line 9` |
| `sysup aur accept PACKAGE COMMIT` | Confirms that commit of the recipe when it is the one `diff` showed last; builds nothing | `enpass-bin: 3e1f4f2… is the confirmed recipe now; nothing is built now: …` |
| `sysup rebuild --recipe NAME --from PREFIX --manifest FILE APP_ID` | Builds and installs a Flatpak program again that was built here from its maker's `.deb`, when its AUR recipe names another `.deb` than the installed build was made from (see below) | `rebuild org.example.Meet: 245.0.0.beta001-1 is up to date` |

Only `package`, `aur` and `rebuild` take options; there is no settings file and there are no
environment switches. Any other command line prints a two-line usage text and ends with exit code 2.

Exit codes: 0 when the work is done, when there is nothing to do, and when something is held.
1 for an error: the server list is not in the form above, a file could not be read or written,
a called program failed, `news` or `ack` could not read the feed, or a bug, which ends with the
one line `sysup stopped on a bug: …`. The outcomes of `package`, `aur` and `rebuild` are listed in
their sections.

## The rules

**The lag.** The target day is today's local date minus 7 days. If the server list's day is
the target or newer, `day` does nothing and asks no server.

**The news rule.** Before a move, `day` reads Arch's news feed
(`https://archlinux.org/feeds/news/`). An item is unread when the read mark (see below) does
not name it; no date or clock decides that. An unread item reaches a target day when its date
(in UTC) minus 2 days is on or before that target; an unread item whose date sysup cannot read
reaches every target, and the lines show it with `date not readable` in place of the date. If
any unread item reaches the target, the day stays where it is and `day` prints a `HELD` line
that names the items. Unread items that do not reach the target yet are named in a `note` line
with the calendar day from which the day stops moving (the item's date plus five days), on a
run that reads the feed. If the feed cannot be read at all (no answer, an answer larger than
2 MiB, not XML, no items), the day stays as well.

**The snapshot check.** Before a move, `day` asks the archive for the target day's
`core.db` (a HEAD request); only an HTTP 200 answer lets the day move. The day moves in one step
to the target, never to a day in between and never back.

**The write.** The server list must be a regular file (not a link). `day` first runs `sudo -v`,
so that a password, if one is needed, is asked before the last check. Then it reads the file
again: if it is not byte for byte the text the decision was made on, `day` writes nothing and
ends with exit code 1. Then it pipes the new text (the old text with only the date changed) into
`sudo /usr/bin/install -m 644 /dev/stdin /etc/pacman.d/mirrorlist.sysup-new`, a second file in
the same folder (one left by an earlier run that died is overwritten), and reads that file
back. Only when it is the text sysup meant does `sudo /usr/bin/mv -f -T` rename it over
`/etc/pacman.d/mirrorlist`, in one step, so pacman never sees a half-written server list. Then
the server list is read back and compared. If a step fails, nothing more is moved, the error
line names both files and says what state they are in, and `day` ends with exit code 1. A line
of the file counts as empty only when it holds nothing but spaces and tabs, and a file with any
line longer than 1,000 bytes is not in the known form (pacman reads a long line in pieces).

**The permission rule: identical, or held.** For each installed program whose remote has a
commit other than the installed one, `flatpak` compares the installed build's metadata with the
metadata of exactly that commit. The program is updated without a look only when the permission
parts of the two are the same text:

- Metadata larger than 1 MiB, that holds a control character other than newline and tab, an
  empty answer, a line that starts with `[` but is not exactly `[NAME]`, a section written
  twice, or text before the first section cannot be compared: the program is held.
- Both must have an `[Application]` (or `[Runtime]`) section whose one `name` line is
  `name=ID`, with the program's id. Otherwise the program is held.
- `[Application]`, `[Runtime]`, `[Environment]`, `[Extra Data]`, `[Build]` and every
  `[Extension …]` section are not compared: they grant nothing outside the sandbox and change
  with ordinary releases. Every other section is compared, a section this tool does not know
  included.
- A compared section is its lines without empty and `#` lines, each without the spaces and tabs
  it starts with, in the order written (a value's trailing spaces count, as they do for a key
  file reader). The compared sections must be the same on both sides, line for line. Any
  difference holds the program, whether it looks like more, fewer or only another order. When
  one key has two values, the `HELD` line shows each around their first difference, with `…`
  where text was cut.

Why the same text and not a list of what grants more: dropping an item can widen what a program
reaches, because some items narrow others. Flatpak's own check for updates a program asks for
itself (`flatpak_context_adds_permissions`) does not see that either. Three cases, each a test:
a build that drops `fallback-x11` next to `x11` gets X11 in every session instead of only in one
without Wayland; a build that drops `!~/.ssh` next to `home` reads `~/.ssh`; a build that drops
`~/.ssh:ro` next to `home` may write there.

**The other checks before an update**, in this order, for a program whose remote commit differs
from the installed one:

1. Its remote is not signed (`flatpak remotes` lists `no-gpg-verify` for it): the program is a
   local build and is skipped; it is updated by `sysup rebuild` or by hand.
2. `flatpak remote-info --commit=COMMIT` shows an `End-of-life` line: held, because Flatpak
   would put the replacing program in without a look.
3. The new build's `Date:` is older than the installed build's: held, because `--commit=`
   turns off Flatpak's own guard against going back. A date sysup cannot read also holds.
4. The permission rule above.

When every check passes, `flatpak` runs `flatpak update -y --noninteractive --commit=COMMIT
REF` for exactly the compared commit: through `sudo` with `--system` for a system-wide program,
with `--user` and without `sudo` for a user one. After the call, sysup reads the installed
commit again and says `updated` only when it is now the compared commit. When Flatpak ended
without an error but the installed build is still the old one (a program the owner masked or
pinned, say), the line says `NOT UPDATED` and the run still ends with exit code 0; any other
build installed instead is an error, exit code 1. A failed update is reported and the other
programs still get their turn.

**The runtimes.** Before any update call, `flatpak` asks the remote about each runtime and
extension it would update (`flatpak remote-info` for the runtime's ref):

- An `End-of-life-rebase:` line holds the runtime: Flatpak would put the named replacement in
  its place. It stays out of the update call, and a `HELD` line says so.
- An `End-of-life:` line alone does not hold it: an ended runtime gets no more fixes, and its
  last builds are safe to take. It is updated, and a `note` line names it.
- A remote that does not answer for a runtime leaves that runtime out, with a `SKIPPED` line.

After the programs, the runtimes are updated in one call per installation and remote, each
call naming its runtime refs, so that held programs stay out of it and one remote that does not
answer fails only its own call. Runtimes from a remote that is not signed are left alone. A
program's own update call can still bring in a newer runtime it depends on, without these
looks: Flatpak installs what the new build needs.

Every `flatpak` call whose output sysup reads runs with `LC_ALL=C`, so that the labels it looks
for (`Date:`, `End-of-life`) are not translated. The update calls keep the caller's environment.
Text from another program's error output, from the network and from the feed is cleaned before
it is printed: control characters other than newline and tab are dropped, and so are the
characters that turn the direction of text around or are invisible.

## Single packages from another repository

`sysup package` updates programs that are installed as one package file from a pacman
repository that is not in `/etc/pacman.conf`, such as Omaview from Omarchy's repository:

```
sysup package --repo https://pkgs.omarchy.org/stable/x86_64 --db omarchy --keyring "$HOME/.config/sysup/omarchy.gpg" omaview
```

`--repo` is the repository's address (`https://` and a host, then any path), `--db` the name of
its list (the repository serves it as `NAME.db`), `--keyring` a file that holds the maker's public
key, given as an absolute path, and then come one or more package names; the options may come in
any order. Omarchy's key file is
made from Omarchy's Web Key Directory, in a throwaway GnuPG home so that your own keyring stays
as it is; the export names the key by the fingerprint that Omarchy's own scripts pin:

```
mkdir -p "$HOME/.config/sysup"
export GNUPGHOME="$(mktemp -d)"
gpg --batch --quiet --auto-key-locate clear,nodefault,wkd --locate-external-keys pkgs@omarchy.org
gpg --batch --export 40DFB630FF42BCFFB047046CF0134EE680CAC571 >"$HOME/.config/sysup/omarchy.gpg"
```

For each package, in the order given:

1. `pacman -Q` gives the installed version. A package that is not installed is left alone: this
   command only updates.
2. The repository's list is fetched once per run (at most 16 MiB) and read with `bsdtar`, up to
   4 MiB of unpacked text: `bsdtar` is ended beyond that. The entry is the one whose `%NAME%` is
   the package's name exactly.
3. The list has no signature, so every field sysup takes from the entry is checked before use:
   the version (`A-Z a-z 0-9 . _ + : ~ -`, not starting with `-`), the file name (one path part
   of `A-Z a-z 0-9 . _ + : @ -`, not starting with `-` or `.`, at most 200 bytes), the size
   (digits, at most 512 MiB), the checksum (64 hex digits) and the build time (digits, seconds
   since 1970).
4. `vercmp` compares the listed version with the installed one; only a newer one goes on.
5. The week: a build is taken from its build day in the machine's time zone plus seven days,
   the lag of `sysup day`.
6. The file and its signature (`FILE.sig`) are fetched into `$XDG_CACHE_HOME/sysup/package`
   (`~/.cache/sysup/package` when that is unset, empty or relative), a folder that only the user
   can enter (mode 700); a link there, or a folder others may enter, is an error. One
   `sysup package` run at a time uses the folder: a run that finds it in use fetches and removes
   nothing there. The fetches follow no redirect, and a certificate the system does not accept is
   an error. The file must be exactly the size the list names (reading stops one byte past it),
   the signature at most 16 KiB. The signature is stored as `FILE.signature`: pacman looks for
   `FILE.sig` beside a file it installs and would check it against its own keyring, which does
   not hold the maker's key. Any other program that runs as your user can still rewrite a checked
   file before pacman reads it. sysup cannot stop that, because such a program could as well
   replace sysup itself or put its own `sudo` first on the PATH.
7. `sha256sum` of the file must be the list's checksum.
8. `gpgv --keyring KEYRING --status-fd 1 SIGNATURE FILE` must end with exit code 0 and print a
   `GOODSIG` and a `VALIDSIG` line and none of `BADSIG`, `ERRSIG`, `EXPSIG`, `EXPKEYSIG` and
   `REVKEYSIG`.
9. The file's own `.PKGINFO`, which the signature covers, must name the package and the listed
   version, and its build time must pass the week as well.
10. `sudo /usr/bin/pacman -U --noconfirm FILE` installs it; then `pacman -Q` must give the listed
    version.
11. The fetched files are removed, whatever the outcome.

Each package ends with one line:

| Line | Exit code |
|---|---|
| `package omaview: not installed, nothing to update` | 0 |
| `package omaview: not in the list omarchy.db` | 0 |
| `package omaview: 0.1.2-1 is up to date` | 0 |
| `package omaview: the list holds 0.1.1-1, older than the installed 0.1.2-1; nothing done` | 0 |
| `package omaview: 0.1.3-1 is younger than a week (built 2026-11-29); it is taken from 2026-12-06` | 0 |
| `package omaview: the repository did not answer for omarchy.db (HTTP 404); nothing changed` | 0 |
| `package omaview: 0.1.2-1 -> 0.1.3-1 installed` | 0 |
| `package omaview: NOT UPDATED: …`, naming what failed | 1 |

`NOT UPDATED` stands for a failed check of the steps 3 and 6 to 9, a list that is larger than
16 MiB, unpacks to more than 4 MiB, cannot be read or names the package twice, a repository
whose certificate is not accepted (or whose TLS handshake fails), a file that could not be stored
(another `sysup package` run using the folder among them), a called program that failed, a
failed install and a read-back of another version.

A line with exit code 1 has one of two forms: it starts `package NAME: NOT UPDATED: `, or, when a
fetched file could not be removed, it is the package's line with `; could not remove PATH (why)`
at its end. With several packages each gets its line, and the run ends with the highest exit
code.

## Programs built from an AUR recipe

`sysup aur` updates programs that are built on this machine from a recipe of the
[AUR](https://aur.archlinux.org/), Arch's user repository:

```
sysup aur enpass-bin heroic-games-launcher-bin yay-bin
```

A recipe is a small git repository: a `PKGBUILD` (the bash script `makepkg` runs), a `.SRCINFO`
summary and sometimes more files. Whoever holds the maintainer's account can change it, and
`makepkg` runs whatever it holds as your user. So `aur` builds a newer recipe by itself only
when it differs from a recipe you have confirmed in nothing but its version and its checksums;
everything else waits for your look.

For each package, in the order given:

1. `pacman -Q` gives the installed version. A package that is not installed is left alone.
2. `git` fetches the branch of the recipe's repository, `https://aur.archlinux.org/NAME.git`,
   into a clone in `$XDG_STATE_HOME/sysup/aur/NAME/recipe.git` (`~/.local/state/sysup/aur/…`
   when that is unset, empty or relative). Its newest commit is the candidate. git asks nothing
   on the terminal (`GIT_TERMINAL_PROMPT=0`) and gives up when the transfer stays below 1000
   bytes a second for 30 seconds, so that a server that stalls cannot stop the update run. A
   server that takes the connection but never finishes the TLS handshake is given up by git's
   HTTP library after its own 300 seconds.
3. The AUR's query (`https://aur.archlinux.org/rpc/v5/info`) gives the package's `Version` and
   `LastModified`, the AUR's own time of the recipe's last change. It is asked after the fetch,
   so that this time covers every commit fetched, and also after a fetch that failed, to tell a
   package the AUR no longer has from a server that did not answer. A commit's own dates are
   written by its author and are not used.
4. The candidate's version, `pkgver-pkgrel` (with `epoch:` in front when it has one) as the rule
   below reads it from its `PKGBUILD`, must be the query's `Version`, which the AUR reads from the
   recipe's `.SRCINFO`. The first time they differ the recipe may have moved while sysup read
   it; when the same two versions differ on a later run, the line says since which day they
   have differed. Nothing is built until they match.
5. `vercmp` compares that version with the installed one; only a newer one goes on.
6. Seven days, counted as seven times 24 hours: the candidate is taken once `LastModified` plus
   604,800 seconds lies in the past. Until then the line names the day and time, in the machine's
   time zone, from which it is taken. `--latest` skips this step (see below).
7. The confirmed commit is the recipe's commit that `aur` last installed, or that you named with
   `sysup aur accept`; it is kept in `…/sysup/aur/NAME/confirmed_commit`. Without one the package
   is held.
8. When the candidate is not the confirmed commit, the rule below compares the two; a difference
   beyond version and checksums holds the package.
9. The candidate's files, all but `.SRCINFO`, are written exactly as the commit holds them into a
   fresh folder, `$XDG_CACHE_HOME/sysup/aur/NAME` (`~/.cache/sysup/aur/NAME`). `makepkg` builds
   there as your user and installs no dependency; `makepkg --packagelist` names the built file.
   Both calls set `PKGDEST`, `SRCDEST`, `BUILDDIR`, `LOGDEST` and `SRCPKGDEST` to that folder,
   whatever your environment or your makepkg configuration says, so that makepkg writes nowhere
   else and the removal in step 11 takes everything it wrote.
10. `sudo /usr/bin/pacman -U --noconfirm FILE` installs it; then `pacman -Q` must give the
    candidate's version, and the candidate becomes the confirmed commit.
11. The build folder is removed, whatever the outcome.

**Without the seven days: `--latest`.** A program whose maker ships a new version every few days
would never be updated, because its newest recipe is never seven days old. `--latest` is for such
a program:

```
sysup aur --latest PACKAGE…
```

It skips step 6 for every package of that call and changes nothing else. A recipe that changed
more than its version and checksums is still held, with the same lines and the same way out.
`--latest` stands before the first package name; programs that keep the seven days go into a call
of their own without it. sysup does not remember the switch: a later run without it waits again.

**The rule: only version and checksums.** Between the confirmed commit and the candidate:

- No file is added or removed, and every file keeps whether it is executable. Every file but
  `PKGBUILD` and `.SRCINFO` is the same, byte for byte. `.SRCINFO` is not compared and not used:
  nothing sysup runs reads it.
- In both `PKGBUILD`s the value of the one top-level `pkgver=` line, of the one `pkgrel=` line
  and of an optional `epoch=` line is replaced by a mark, and every hexadecimal value of a
  top-level checksum array (`md5sums`, `sha1sums`, `sha224sums`, `sha256sums`, `sha384sums`,
  `sha512sums`, `b2sums`, `cksums`, each also with an architecture such as `_x86_64`) by a mark
  of its own length. Then the two texts are the same, byte for byte.
- A line is top-level when it starts in the first column. A version line holds its value and
  nothing else, in matching quotes or none: for `pkgver` letters, digits and `. _ + ~`, for
  `pkgrel` digits with an optional `.` and digits, for `epoch` digits. A checksum array holds
  only hexadecimal values and `SKIP`, each in matching quotes or none, over one line or several.
- A `PKGBUILD` that does not read this way (no or two `pkgver=` lines, a value with other
  characters, an array that does not close, a comment inside a checksum array) counts as changed
  beyond version and checksums.
- So does a `PKGBUILD` that holds `<<` anywhere, also once bash has joined a line that ends in a
  backslash to the next: a here-document, which sysup does not judge. bash ends a here-document
  at the first line that equals its end word, so a changed value could end one early and turn
  the lines after it from text into commands. This holds for the confirmed `PKGBUILD` and the
  candidate alike; a candidate with a here-document is never built by `aur`.

So a release that changes only `pkgver` and the checksums, or only `pkgrel`, is built. A changed
command, source address, dependency, comment, quote, space or line end, a `SKIP` in place of a
checksum, one checksum more or less, a checksum of another length, and any new, removed or
changed file hold the package. A recipe that writes its version into its source address by hand,
instead of `${pkgver}`, holds on every release.

Each package ends with one line, a hold with two more:

| Line | Exit code |
|---|---|
| `enpass-bin: not installed, nothing to update` | 0 |
| `enpass-bin: 6.12.6.2258-1 is up to date` | 0 |
| `enpass-bin: 6.12.7.2300-1 waits: the recipe changed at 2026-12-08 14:03:27, less than seven days ago; it is taken from 2026-12-15 14:03:27` | 0 |
| `enpass-bin: HELD: the recipe changed beyond version and checksums: PKGBUILD (lines 9 to 10)`, then `enpass-bin: read it: sysup aur diff enpass-bin` and `enpass-bin: after a look, take it: sysup aur accept enpass-bin COMMIT` | 0 |
| `enpass-bin: HELD: no recipe of it is confirmed yet`, then the same two lines | 0 |
| `enpass-bin: HELD: the newest PKGBUILD does not read by the rule (…); sysup aur cannot build it, update it by hand after a look` | 0 |
| `enpass-bin: HELD: sysup cannot read this recipe (…): update it by hand` | 0 |
| `enpass-bin: the AUR did not answer (…); nothing changed` | 0 |
| `enpass-bin: the AUR has no package enpass-bin any more; nothing changed` | 0 |
| `enpass-bin: the recipe moved while sysup read it (…); nothing done, the next run reads it again` | 0 |
| `enpass-bin: the version the AUR names, 6.12.7.2300-1, still differs since 2026-12-09 from the newest PKGBUILD's, 6.12.7.2300-2; nothing is built until they match` | 0 |
| `enpass-bin: the recipe holds 6.12.5.2200-1, older than the installed 6.12.6.2258-1; nothing done` | 0 |
| `enpass-bin: 6.12.6.2258-1 -> 6.12.7.2300-1` | 0 |
| `enpass-bin: NOT UPDATED: …`, naming what failed | 1 |

The line numbers in a `HELD` line are those of the candidate's `PKGBUILD`, at most five runs of
lines and then `and N more`. `NOT UPDATED` stands for a failed `makepkg` (a source that could
not be downloaded or whose checksum is wrong among them), a failed install, a read-back of
another version, an AUR answer that cannot be read, and a failed call of git other than the
fetch; nothing is installed (or the install failed) and the confirmed commit stays. A build
folder that could not be removed adds `; could not remove …` to the line and ends with exit code
1. With several packages each gets its lines, and the run ends with the highest exit code; the
line of every package that ended with exit code 1 is said once more after the last package, so
that a later package's `makepkg` output cannot push it out of the run's last lines.
`HELD: sysup cannot read this recipe` stands for a file or a file name of the recipe that is not
UTF-8 text, and for a version longer than the 131071 bytes one program argument holds (`vercmp`
gets it as one); it ends 0 like any hold, so that such a recipe does not fail every run.
`sysup status` repeats the last run's `HELD`, `waits` and version lines of every recipe that has
a confirmed commit; it asks no server for them.

**The way out of a hold.** `sysup aur diff NAME` fetches nothing and changes nothing but one
note. It prints the confirmed commit, the candidate as last fetched, the list of files, and for
each changed file its differing lines, `-` for the confirmed recipe and `+` for the candidate,
with every character a terminal would hide written as `<U+XXXX>`. Without a confirmed commit it
prints every file whole. Its last line is the `accept` command for the candidate, and it notes
that candidate in `…/sysup/aur/NAME/shown_commit`. `sysup aur accept NAME COMMIT` stores COMMIT
(40 hexadecimal digits) as the confirmed commit only when it is the commit `diff` showed last and
a commit of the recipe's branch as last fetched; any other commit, such as a newer one a later
run fetched and offers in its `HELD` lines, is refused with the line that says to run
`sysup aur diff NAME` again. So it is always `diff` first, then `accept`. `accept` builds
nothing: the next `sysup aur NAME` builds it, under the same seven days unless `--latest` drops
them, and compares any later release with it. This is also how a program gets its first confirmed
commit: read the whole recipe with `diff`, then `accept`.

**What the rule cannot protect against.** It holds what a recipe's text could newly run; it
cannot judge what a new version downloads. A new version and new checksums point the unchanged
source address at another release of the program, and the maintainer writes the checksums too:
a bad release of the program, or a maintainer account in the wrong hands that names one, is
built once it is seven days old. The seven days give the AUR's users time to notice. A run with
`--latest` builds it at once, before they have had that time. What the
confirmed recipe already does, it goes on doing, with every new plain value: one that puts
`pkgver` into a path outside its build folders gets `..` as readily as `1.2`. `makepkg` reads
your own configuration and environment for everything but the five folders of step 9. And as
for `package`, a program that runs as your user can change
the clone or the build folder before `makepkg` or `pacman` reads them.

## Flatpak programs built from a maker's `.deb`

Some makers ship a program for Linux only as a `.deb`. Such a program can still run as a Flatpak,
in the same sandbox as the others, when you build it yourself with `flatpak-builder`. Flatpak
knows such a build only from a local folder that is not signed, so `sysup flatpak` skips it, and
nothing notices a new release. `sysup rebuild` does:

```
sysup rebuild --recipe example-meet --from https://download.example.org/ --manifest "$HOME/.config/meet/org.example.Meet.yml" org.example.Meet
```

`APP_ID`, the last word, is the program's Flatpak id. `--recipe` is the program's recipe on the
AUR. Its maintainer writes each release of the maker into it: the version, the address of the
`.deb` and its checksum. sysup reads these three values as text. It never runs the recipe and
never calls `makepkg`. `--from` is how the address must start: `https://`, a host, `/`, then any
path. A recipe that one day names another server is not followed. `--manifest` is the absolute
path of the `flatpak-builder` manifest. The files beside it in its folder, such as a start script,
belong to the build. The options may come in any order, before the id.

The manifest takes the `.deb` as a local file that has the recipe's name, and gives no checksum
for it, because sysup has checked the file before the build starts:

```
sources:
  - type: file
    path: example-meet.deb
```

One run does this:

1. `flatpak info --user --show-commit APP_ID` gives the commit of the installed build. A program
   that is not installed for your user is left alone: this command only updates.
2. `git` fetches the recipe's branch from the AUR, under the limits `aur` has, into a clone of its
   own in `$XDG_STATE_HOME/sysup/rebuild/APP_ID/` (`~/.local/state/sysup/rebuild/…` when that is
   unset, empty or relative). `sysup aur` never sees it. After a fetch that failed, the AUR's
   query tells a recipe that is gone from a server that did not answer.
3. The three values are read from the `PKGBUILD` of the newest commit. The version is read as
   `aur` reads it, a `PKGBUILD` with `<<` in it is not read at all, and there must be exactly one
   line `source_x86_64=(VALUE)` and one line `sha256sums_x86_64=(VALUE)`, each from the first
   column and with one value in matching quotes or none. The address starts with `--from`, holds
   only letters, digits and `. _ ~ + % / : -`, has no part `..`, is at most 2,000 bytes long and
   ends in `.deb`. The checksum is 64 hexadecimal digits.
4. sysup records the checksum of the `.deb` its last build was made from, that release's version
   and the commit the build installed. When the recipe names the same checksum and the installed
   commit is the recorded one, the program is up to date. In every other case it is built: also
   when you built it by hand, and also when the maker went back to an older release. Versions are
   not compared.
5. The regular files of the manifest's folder are copied into a fresh folder,
   `$XDG_CACHE_HOME/sysup/rebuild/APP_ID/sources` (`~/.cache/sysup/rebuild/…`), that only you can
   enter. The folder may hold at most 64 files of at most 1 MiB each, no link, no folder and no
   file with the name the `.deb` gets.
6. The `.deb` is downloaded into the same folder: at most 1 GiB in at most 15 minutes. No redirect
   is followed, and a certificate the system does not accept is an error. `sha256sum` of the file
   must be the recipe's checksum.
7. `flatpak-builder --user --install --force-clean` builds and installs the program, as your user
   and with your environment. Its output goes into `build.log` beside the sources, which each run
   replaces. It has 30 minutes; then it is ended together with everything it started. Ctrl+C ends
   sysup, but not a build that already runs. Its own folders, `state` and `build`, stay between
   runs.
8. `flatpak info` must now give another commit than before. Then the build is recorded.
9. The folder with the sources and the `.deb` is removed, whatever the outcome.

`rebuild` calls no `sudo`. It ends with one line:

| Line | Exit code |
|---|---|
| `rebuild org.example.Meet: not installed, nothing to update` | 0 |
| `rebuild org.example.Meet: 245.0.0.beta001-1 is up to date` | 0 |
| `rebuild org.example.Meet: 244.0.0.beta003-1 -> 245.0.0.beta001-1 installed; a running org.example.Meet keeps its old build until it is started again` | 0 |
| `rebuild org.example.Meet: 245.0.0.beta001-1 installed (the build before was not made by sysup); a running org.example.Meet keeps its old build until it is started again` | 0 |
| `rebuild org.example.Meet: the AUR did not answer (…); nothing changed` | 0 |
| `rebuild org.example.Meet: download.example.org did not answer for the .deb (…); nothing changed` | 0 |
| `rebuild org.example.Meet: NOT UPDATED: …`, naming what failed | 1 |

`NOT UPDATED` stands for a recipe the AUR no longer has or that does not read as in step 3, a
manifest's folder that is not as in step 5, a failed TLS connection, a `.deb` that is too large,
could not be stored or has another checksum, a build that failed or ran out of time (the line
names its status, the last line of its log and the log), a build that left the installed program
as it was, and a called program that failed. The record stays as it was, so the next run tries
again. A source folder that could not be removed adds `; could not remove PATH (why)` to the line,
and a line for `sysup status` that could not be stored is named the same way; both end with exit
code 1.

`sysup status` repeats the line of each program whose last run ended with `did not answer` or
`NOT UPDATED`, until a later run ends well. It asks no server for that.

**No seven days' wait, and no switch for one.** A program that needs this command talks to its
maker's service, and such a service stops accepting old releases. With a new release every week
the newest recipe is almost never seven days old, so a wait would leave the program stale for
good.

**What it cannot protect against.** Whoever holds the recipe's AUR account writes the address and
the checksum both. The checksum proves only that the download is the file the recipe names, and
`--from` keeps the download on the maker's server: choose a start that only the maker can put
files under. A bad release from the maker is built the day the recipe names it. The manifest's
build commands run as your user inside `flatpak-builder`'s sandbox, on whatever the `.deb` holds.
And as for `package` and `aur`, a program that runs as your user can change the files before they
are built.

## The read mark

`ack` writes the identity of every item of the feed to `$XDG_STATE_HOME/sysup/news_seen`
(`~/.local/state/sysup/news_seen` when `XDG_STATE_HOME` is unset, empty or not an absolute
path), one per line, flushed to disk and then renamed into place; the file never holds more
lines than the feed has items. An item's identity is its `guid`, or its `link` when it has no
`guid`, as one line of at most 300 bytes. Any content of the file reads: a line that is not
UTF-8, is empty or is longer than 300 bytes is left out, and a missing or empty file means
nothing is read yet. A file that cannot be read at all also counts as nothing read, with a
`note` line that says why. An item with neither `guid` nor `link` cannot be marked, and `ack`
says so.

## In an update run

`sysup` never runs as root: started as root, it stops with an error. The only programs it runs through
`sudo` are `sudo -v`, `/usr/bin/install` and `/usr/bin/mv` (the one write of the server list),
`/usr/bin/flatpak update` for system-wide programs and runtimes, and `/usr/bin/pacman -U` for a
package file that passed every check of `package` or that `aur` built; `sudo` may ask for a
password on the terminal. `makepkg` and `flatpak-builder` always run as you.

The intended order in an update run: `sysup day` before `sudo pacman -Syu` (pacman waits for
it), `sysup flatpak` and `sysup package …` as steps of their own, `sysup aur …` after
`sudo pacman -Syu` so that a program is built against the upgraded system, `sysup rebuild …` after
`sysup flatpak` and never beside it, because both change your user's Flatpak installation, and
`sysup status` as the last command, so the run ends with what is held or was not rebuilt.

## When something is held

- `packages: HELD at …: N unread Arch news items reach …`: run `sysup news`, read the items and
  do what they ask, then run `sysup ack`. The next `sysup day` moves the day.
- `packages: HELD at …: Arch's news feed could not be read …` or `the archive gives no snapshot
  for …`: nothing to do; the next run tries again.
- `flatpak: HELD ID: the new build's permissions differ: …`: look at the named differences, at
  most three sections and then `and N more`. To accept them, run the `flatpak update` command the
  line ends with.
- `flatpak: HELD ID: the remote marks this program as ended …` or `… is older than the installed
  one …`, and `flatpak: HELD REF: the remote marks it as ended and names a replacement …` for a
  runtime: look before you update by hand.
- `flatpak: SKIPPED ID: …`: a local build, or the remote did not answer. A local build is updated
  by `sysup rebuild` or by hand; otherwise the next run tries again.
- `flatpak: NOT UPDATED ID: …`: Flatpak took no new build, as for a masked or pinned program.
  Nothing to do unless you meant to update it.
- `package NAME: … is younger than a week …` or `… did not answer …`: nothing to do; a later
  run takes it.
- `package NAME: NOT UPDATED: …`: the named check failed and nothing was installed (or the
  install itself failed). Look at the repository and the named file before you update by hand.
- `NAME: … waits: …`, `NAME: the AUR did not answer …` or `… moved while sysup read it …`:
  nothing to do; a later run takes it.
- `NAME: the version the AUR names, …, still differs since DAY …`: the maintainer pushed a
  `PKGBUILD` whose version the recipe's `.SRCINFO` does not name. Nothing to do until a later
  push fixes it; read the recipe before you update by hand.
- `NAME: the AUR has no package NAME any more`: the recipe was deleted or renamed on the AUR.
  Take the name out of the update run and look for the program elsewhere.
- `NAME: HELD: the recipe changed beyond version and checksums: …` or `… no recipe of it is
  confirmed yet`: run `sysup aur diff NAME` and read what changed. If it is fine, run the
  `sysup aur accept NAME COMMIT` line `diff` ends with; the next run builds it. An `accept` line
  taken from a `HELD` line without that `diff` is refused.
- `NAME: HELD: … sysup aur cannot build it, update it by hand after a look`: the recipe is in a
  form `aur` does not read, a here-document among them. Read it and build it by hand.
- `NAME: HELD: sysup cannot read this recipe (…): update it by hand`: a file or a file name of
  the recipe is not UTF-8 text, or its version is too long to hand to `vercmp`. Read it with
  `git` in the clone and build it by hand.
- `NAME: NOT UPDATED: …`: the named step failed; nothing was installed (or the install itself
  failed) and the confirmed commit is as it was.
- `rebuild ID: … did not answer …`: nothing to do; the next run tries again.
- `rebuild ID: NOT UPDATED: …`: the named step failed. For a failed build read the log the line
  names. For a recipe that does not read, or that names an address outside `--from`, read the
  recipe on the AUR; when the maker really moved the file, change `--from`.

## Build and test

```
cargo build --release
cargo test
```

The decisions are plain functions tested on saved real inputs in `tests/fixtures/`: the server
list line, Arch's news feed, the metadata and `flatpak info` texts of public Flathub programs,
and the listings of programs, runtimes and remotes. The one local build in the listings
(`org.example.LocalBuild` from the remote `local-origin`) is made up. For `package`: Omaview's
entry in Omarchy's list, and the status lines `gpgv` printed for the real Omaview package with
Omarchy's key, for a copy with one changed byte and for a keyring without the key; the lists
and package texts around them are made up. For `aur`: the files of
eleven commits of the three real recipes above (`tests/fixtures/aur/NAME/COMMIT/`), six pairs of
neighbouring commits, each maintainer's name and address left out the same way on both sides of
a pair; the rule passes each recipe's newest release of version and checksums and holds the first
pair, going back, that changed more (`src/recipe.rs`, beside the rule's table of cases). For
`rebuild`: one `PKGBUILD` in the form of a real one, every name, address and checksum in it made
up. The commands are tested
from start to end against a made-up machine (`src/flow_tests.rs`, `src/flow_tests/package.rs`,
`src/flow_tests/aur.rs`, where git runs for real on a recipe repository in the test's own
folder, and `src/flow_tests/rebuild.rs`, where the folders, the records and the build's log are
real as well and a shell script runs in place of `flatpak-builder`), and the reviews' tests live
beside them (`src/flow_tests/review_a.rs`, `review_b.rs`, `review_c.rs`, `review_r2.rs`,
`review_package.rs`). One test builds a one-file recipe with the
real `makepkg` and is left out of a plain `cargo test`, as it needs Arch:
`cargo test real_makepkg -- --ignored`. The
end-of-life texts are real answers of `flatpak remote-info` from Flathub for two ended runtimes,
a renamed program and a current one. Outside the tests, clippy rejects
`unwrap`, `expect` and any indexing or slicing that could panic. One interface is Linux-only and
left out elsewhere, so that the tests also run on macOS: `src/child.rs` makes sysup the parent of
the processes a build leaves behind, to find and end them at the build's time limit.

Crates: `jiff` (dates, the local time zone, RFC 2822 and RFC 3339 times, `Date:` lines),
`roxmltree` (the feed's XML), `ureq` (the HTTP requests and the downloads of `package` and
`rebuild`, with the system's certificate store), `rustix` (the check that sysup does not run as
root, the owner of its private folders, and the end of a build at its time limit), `serde_json`
(the AUR's answer, which is JSON).
