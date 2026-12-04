//! The server list: the pacman file whose one line names the archive snapshot of one day.

use crate::Error;
use jiff::civil::Date;
use std::fmt;

/// The file pacman takes its servers from; sysup writes nothing else for pacman.
pub const PATH: &str = "/etc/pacman.d/mirrorlist";
/// The new text goes here first, in the same folder, and is then renamed over `PATH`.
pub const NEW_PATH: &str = "/etc/pacman.d/mirrorlist.sysup-new";

const BEFORE_DAY: &str = "https://archive.archlinux.org/repos/";
const AFTER_DAY: &str = "/$repo/os/$arch";
const DAY_LEN: usize = "YYYY/MM/DD".len();
/// pacman reads a long line in pieces; the known file has no line near this long.
const LINE_LIMIT: usize = 1000;

/// A day of the Arch Linux Archive's daily snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SnapshotDay(pub Date);

impl SnapshotDay {
    /// Reads exactly `YYYY/MM/DD`, a real date.
    pub fn parse(text: &str) -> Result<SnapshotDay, String> {
        fn digits(part: Option<&str>, len: usize) -> Option<&str> {
            part.filter(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_digit()))
        }
        let mut parts = text.split('/');
        let (year, month, day) = (
            digits(parts.next(), 4),
            digits(parts.next(), 2),
            digits(parts.next(), 2),
        );
        let numbers = match (year, month, day, parts.next()) {
            (Some(year), Some(month), Some(day), None) => year
                .parse::<i16>()
                .ok()
                .zip(month.parse::<i8>().ok())
                .zip(day.parse::<i8>().ok()),
            _ => None,
        };
        let Some(((year, month), day)) = numbers else {
            return Err(format!("{text:?} is not a day written YYYY/MM/DD"));
        };
        Date::new(year, month, day)
            .map(SnapshotDay)
            .map_err(|_| format!("{text} is not a real date"))
    }

    /// The archive file whose presence shows that this day's snapshot exists.
    pub fn probe_url(self) -> String {
        format!("{BEFORE_DAY}{self}/core/os/x86_64/core.db")
    }
}

impl fmt::Display for SnapshotDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}/{:02}/{:02}",
            self.0.year(),
            self.0.month(),
            self.0.day()
        )
    }
}

/// The server list as read: the text before its day, the day, the text after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerList {
    text: String,
    head: String,
    day: SnapshotDay,
    tail: String,
}

impl ServerList {
    /// Accepts one line besides empty and `#` lines: `Server = https://archive.archlinux.org/repos/YYYY/MM/DD/$repo/os/$arch`.
    /// A line counts as empty only when it holds nothing but spaces and tabs: pacman sees any other.
    /// No line may be longer than 1,000 bytes.
    pub fn parse(text: String) -> Result<ServerList, Error> {
        let mut found: Option<(usize, &str)> = None;
        let mut start = 0;
        let mut lines = 0;
        for (n, line) in text.split_inclusive('\n').enumerate() {
            let at = start;
            start += line.len();
            let line = line.strip_suffix('\n').unwrap_or(line);
            if line.len() > LINE_LIMIT {
                return Err(Error::new(format!(
                    "the server list {PATH} has a line longer than {LINE_LIMIT} bytes (line {}); sysup knows only a short file",
                    n + 1
                )));
            }
            if line.trim_matches([' ', '\t']).is_empty() || line.starts_with('#') {
                continue;
            }
            lines += 1;
            found = Some((at, line));
        }
        let (line_at, line) = match (lines, found) {
            (1, Some(found)) => found,
            (0, _) => {
                return Err(Error::new(format!(
                    "the server list {PATH} names no server"
                )));
            }
            (n, _) => {
                return Err(Error::new(format!(
                    "the server list {PATH} holds {n} lines that are not comments; sysup knows only one server line"
                )));
            }
        };
        let not_known = || {
            Error::new(format!(
                "the line in {PATH} is not `Server = {BEFORE_DAY}YYYY/MM/DD{AFTER_DAY}`: {}",
                crate::printable(line)
            ))
        };
        let address = line
            .strip_prefix("Server")
            .map(|rest| rest.trim_start_matches([' ', '\t']))
            .and_then(|rest| rest.strip_prefix('='))
            .map(|rest| rest.trim_start_matches([' ', '\t']))
            .ok_or_else(not_known)?;
        let after = address.strip_prefix(BEFORE_DAY).ok_or_else(not_known)?;
        let (day_text, rest) = after.split_at_checked(DAY_LEN).ok_or_else(not_known)?;
        if rest != AFTER_DAY {
            return Err(not_known());
        }
        let day = SnapshotDay::parse(day_text)
            .map_err(|why| Error::new(format!("the server list {PATH} names a day that {why}")))?;
        let day_at = line_at + (line.len() - after.len());
        let (head, from_day) = text.split_at_checked(day_at).ok_or_else(not_known)?;
        let tail = from_day.get(DAY_LEN..).ok_or_else(not_known)?;
        Ok(ServerList {
            head: head.to_string(),
            tail: tail.to_string(),
            day,
            text,
        })
    }

    pub fn day(&self) -> SnapshotDay {
        self.day
    }

    /// The text as read, byte for byte.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The same file with only the day replaced.
    pub fn with_day(&self, day: SnapshotDay) -> String {
        format!("{}{day}{}", self.head, self.tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    const REAL: &str = include_str!("../tests/fixtures/server_list");

    fn day(y: i16, m: i8, d: i8) -> SnapshotDay {
        SnapshotDay(date(y, m, d))
    }

    fn fault(text: &str) -> String {
        match ServerList::parse(text.to_string()) {
            Ok(list) => panic!("parsed as {:?}", list.day()),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn the_real_file_parses_and_renders_back_byte_for_byte() {
        let list = ServerList::parse(REAL.to_string()).unwrap();
        assert_eq!(list.day(), day(2026, 11, 27));
        assert_eq!(list.text(), REAL);
        assert_eq!(list.with_day(day(2026, 11, 27)), REAL);
        assert_eq!(
            list.with_day(day(2026, 12, 1)),
            REAL.replace("/2026/11/27/", "/2026/12/01/")
        );
    }

    #[test]
    fn comments_and_empty_lines_are_kept_byte_for_byte() {
        let text = "# one dated snapshot\n\n \t\nServer=\thttps://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch\n# end\n";
        let list = ServerList::parse(text.to_string()).unwrap();
        assert_eq!(
            list.with_day(day(2027, 1, 2)),
            text.replace("2026/11/27", "2027/01/02")
        );
    }

    #[test]
    fn a_second_server_line_is_a_fault() {
        let text = format!("{REAL}Server = https://geo.pkgbuild.com/$repo/os/$arch\n");
        assert!(fault(&text).contains("holds 2 lines"));
    }

    #[test]
    fn a_line_of_other_white_space_is_a_line_pacman_sees() {
        for blank in ["\u{a0}", "\u{2028}", "\u{85}", "\r", "\u{b}", "\u{c}"] {
            let text = format!("{blank}\n{REAL}");
            assert!(fault(&text).contains("holds 2 lines"), "{blank:?}");
        }
    }

    #[test]
    fn a_line_longer_than_1000_bytes_is_a_fault() {
        let comment = |len: usize| format!("#{}\n{REAL}", "x".repeat(len - 1));
        assert!(ServerList::parse(comment(1000)).is_ok());
        assert_eq!(
            fault(&comment(1001)),
            "the server list /etc/pacman.d/mirrorlist has a line longer than 1000 bytes (line 1); sysup knows only a short file"
        );
        let padded = REAL.replace("Server =", &format!("Server{}=", " ".repeat(1000)));
        assert!(fault(&padded).contains("has a line longer than 1000 bytes"));
    }

    #[test]
    fn a_non_archive_address_is_a_fault() {
        let e = fault("Server = https://geo.pkgbuild.com/$repo/os/$arch\n");
        assert!(e.contains("is not `Server = "), "{e}");
    }

    #[test]
    fn an_impossible_date_is_a_fault() {
        let e = fault("Server = https://archive.archlinux.org/repos/2026/02/30/$repo/os/$arch\n");
        assert!(e.contains("2026/02/30 is not a real date"), "{e}");
        let e = fault("Server = https://archive.archlinux.org/repos/2026/1/027/$repo/os/$arch\n");
        assert!(e.contains("is not a day written YYYY/MM/DD"), "{e}");
    }

    #[test]
    fn an_empty_file_is_a_fault() {
        assert!(fault("").contains("names no server"));
        assert!(fault("\n# nothing\n").contains("names no server"));
    }

    #[test]
    fn anything_after_the_arch_part_is_a_fault() {
        fault("Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch/x\n");
        fault("Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch \n");
        fault("  Server = https://archive.archlinux.org/repos/2026/11/27/$repo/os/$arch\n");
    }

    #[test]
    fn the_probe_asks_for_the_days_core_database() {
        assert_eq!(
            day(2026, 11, 28).probe_url(),
            "https://archive.archlinux.org/repos/2026/11/28/core/os/x86_64/core.db"
        );
    }
}
