# sysup

`sysup` keeps an Arch Linux workstation a week behind Arch without anyone moving dates by
hand, and updates its Flatpak programs while holding back any program whose new build's
permissions are not exactly those of the installed one.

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
| `sysup status` | Says what `day` and `flatpak` would do; changes nothing and calls no `sudo` | `packages: the snapshot day would move 2026/11/27 -> 2026/11/28` |
| `sysup news` | Prints the unread items of Arch's news feed, oldest first | `== 2026-10-21  Update to php ≥ 8.5.12 and/or php-legacy ≥ 8.3.36 to prevent remote code execution` |
| `sysup ack` | Marks every item of the feed as read and names each item it newly marks | `news: marked as read: 2026-10-21 "Update to php ≥ 8.5.12 …"` |

There are no options, no settings file and no environment switches. Any other command line
prints a two-line usage text and ends with exit code 2.

Exit codes: 0 when the work is done, when there is nothing to do, and when something is held.
1 for an error: the server list is not in the form above, a file could not be read or written,
a called program failed, `news` or `ack` could not read the feed, or a bug, which ends with the
one line `sysup stopped on a bug: …`.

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
   local build and is skipped; it is updated by hand.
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
`sudo` are `sudo -v`, `/usr/bin/install` and `/usr/bin/mv` (the one write of the server list)
and `/usr/bin/flatpak update` for system-wide programs and runtimes; `sudo` may ask for a
password on the terminal.

The intended order in an update run: `sysup day` before `sudo pacman -Syu` (pacman waits for
it), `sysup flatpak` as its own step, and `sysup status` as the last command, so the run ends
with what is held.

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
  by hand; otherwise the next run tries again.
- `flatpak: NOT UPDATED ID: …`: Flatpak took no new build, as for a masked or pinned program.
  Nothing to do unless you meant to update it.

## Build and test

```
cargo build --release
cargo test
```

The decisions are plain functions tested on saved real inputs in `tests/fixtures/`: the server
list line, Arch's news feed, the metadata and `flatpak info` texts of public Flathub programs,
and the listings of programs, runtimes and remotes. The one local build in the listings
(`org.example.LocalBuild` from the remote `local-origin`) is made up. The commands are tested
from start to end against a made-up machine (`src/flow_tests.rs`), and the reviews' tests live
beside them (`src/flow_tests/review_a.rs`, `review_b.rs`, `review_c.rs`, `review_r2.rs`). The
end-of-life texts are real answers of `flatpak remote-info` from Flathub for two ended runtimes,
a renamed program and a current one. Outside the tests, clippy rejects
`unwrap`, `expect` and any indexing or slicing that could panic. The code uses no Linux-only
interface, so the tests also run on macOS.

Crates: `jiff` (dates, the local time zone, RFC 2822 and RFC 3339 times, `Date:` lines),
`roxmltree` (the feed's XML), `ureq` (the two HTTP requests, with the system's certificate
store), `rustix` (the check that sysup does not run as root).
