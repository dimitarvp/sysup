//! Arch's news: the feed, an item's text for a human, and the mark of what the owner has read.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use roxmltree::Node;
use std::collections::HashSet;

pub const FEED_URL: &str = "https://archlinux.org/feeds/news/";

/// The most bytes of an item's identity, and so of a line of the mark file.
const ID_LIMIT: usize = 300;
/// A `<` without a `>` this many bytes after it is text, not a tag.
const TAG_LIMIT: usize = 4 * 1024;
/// Lists nested deeper than this are indented no further.
const INDENT_LIMIT: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewsItem {
    /// Which item this is, for the read mark: its guid, else its link; one line of at most 300
    /// bytes, empty when the item has neither.
    pub id: String,
    /// None when the feed gives no date sysup can read.
    pub published: Option<Timestamp>,
    pub title: String,
    pub link: String,
    /// The item's HTML as the feed gives it; only `news` renders it.
    pub description: String,
}

impl NewsItem {
    pub fn utc_date(&self) -> Option<Date> {
        self.published
            .map(|time| time.to_zoned_datetime(TimeZone::UTC).date())
    }

    /// The date as the owner's lines show it.
    pub fn date_words(&self) -> String {
        self.utc_date()
            .map_or_else(|| "date not readable".to_string(), |date| date.to_string())
    }
}

/// The identities of the items the owner has read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadMark(HashSet<String>);

impl ReadMark {
    /// Reads the mark file, one identity per line. Any content reads: a line that is not UTF-8,
    /// is empty or is longer than an identity can be is left out.
    pub fn parse(bytes: &[u8]) -> ReadMark {
        ReadMark(
            bytes
                .split(|b| *b == b'\n')
                .filter(|line| !line.is_empty() && line.len() <= ID_LIMIT)
                .filter_map(|line| std::str::from_utf8(line).ok())
                .map(str::to_string)
                .collect(),
        )
    }

    /// The mark file that names every item of `items` as read.
    pub fn render(items: &[NewsItem]) -> String {
        items
            .iter()
            .filter(|item| !item.id.is_empty())
            .map(|item| format!("{}\n", item.id))
            .collect()
    }

    pub fn is_unread(&self, item: &NewsItem) -> bool {
        !self.0.contains(&item.id)
    }
}

/// The items the mark does not name, oldest first; those without a date come first.
pub fn unread<'a>(items: &'a [NewsItem], mark: &ReadMark) -> Vec<&'a NewsItem> {
    let mut unread: Vec<&NewsItem> = items.iter().filter(|i| mark.is_unread(i)).collect();
    unread.sort_by_key(|i| i.published);
    unread
}

/// Reads Arch's RSS 2.0 feed; text that is not an RSS feed, or a feed without items, is an error.
/// An item keeps what it has (one without a readable date has none); of two items with one
/// identity, the first stands for both.
pub fn parse_feed(xml: &str) -> Result<Vec<NewsItem>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("not XML: {e}"))?;
    let rss = doc.root_element();
    let channel = rss
        .children()
        .find(|n| n.has_tag_name("channel"))
        .filter(|_| rss.has_tag_name("rss"))
        .ok_or("not an RSS feed")?;
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for item in channel.children().filter(|n| n.has_tag_name("item")) {
        let field = |name: &str| child_text(item, name).unwrap_or_default();
        let link = field("link");
        let id = Some(identity(&field("guid")))
            .filter(|guid| !guid.is_empty())
            .unwrap_or_else(|| identity(&link));
        if !id.is_empty() && !seen.insert(id.clone()) {
            continue;
        }
        items.push(NewsItem {
            id,
            published: jiff::fmt::rfc2822::DateTimeParser::new()
                .parse_timestamp(field("pubDate").trim())
                .ok(),
            title: one_line(&field("title")),
            link: one_line(&link),
            description: field("description"),
        });
    }
    if items.is_empty() {
        return Err("the feed holds no items".to_string());
    }
    Ok(items)
}

/// An item's guid or link as the mark file keeps it: one clean line, cut at a character border
/// to at most 300 bytes.
fn identity(text: &str) -> String {
    let mut line = one_line(text);
    let mut end = line.len().min(ID_LIMIT);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line.truncate(end);
    line
}

fn child_text(parent: Node, name: &str) -> Option<String> {
    let node = parent.children().find(|n| n.has_tag_name(name))?;
    Some(
        node.descendants()
            .filter(|d| d.is_text())
            .filter_map(|d| d.text())
            .collect(),
    )
}

/// Text for one of the owner's lines: cleaned, each run of white space one space.
fn one_line(text: &str) -> String {
    crate::printable(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// An item's simple HTML as plain text: `code` in backticks and `pre` kept exactly, a link as its
/// text and `<address>`; no control characters but newline and tab.
pub fn plain_text(html: &str) -> String {
    let mut w = TextWriter::new();
    let mut rest = html;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.split_once("-->").map_or("", |(_, tail)| tail);
        } else if let Some((tag, after)) = split_tag(rest) {
            w.tag(&tag);
            rest = after;
        } else {
            let (piece, after) = split_text(rest);
            w.text(&decode(piece));
            rest = after;
        }
    }
    crate::printable(&w.out).trim_end().to_string()
}

/// Splits off the text before the next `<` that follows the first character (a `<` that starts
/// no tag is text).
fn split_text(s: &str) -> (&str, &str) {
    let mut chars = s.chars();
    let first = chars.next().map_or(0, char::len_utf8);
    let at = chars.as_str().find('<').map_or(s.len(), |i| first + i);
    s.split_at_checked(at).unwrap_or((s, ""))
}

struct Tag<'a> {
    name: String,
    closing: bool,
    attrs: &'a str,
}

/// Splits a tag such as `<a href="x">` off the front of `s`; None when `s` does not start with
/// one that ends within 4 KiB.
fn split_tag(s: &str) -> Option<(Tag<'_>, &str)> {
    let after_lt = s.strip_prefix('<')?;
    let reach = after_lt
        .as_bytes()
        .get(..TAG_LIMIT)
        .unwrap_or(after_lt.as_bytes());
    if !reach.contains(&b'>') {
        return None;
    }
    let (closing, body) = match after_lt.strip_prefix('/') {
        Some(body) => (true, body),
        None => (false, after_lt),
    };
    let name_len = body
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(body.len());
    let (name, after_name) = body.split_at_checked(name_len)?;
    if name.is_empty() {
        return None;
    }
    let left = TAG_LIMIT.saturating_sub(after_lt.len() - after_name.len());
    // The bytes looked for are ASCII, so each index found is a character border.
    let mut quote = None;
    for (i, b) in after_name.bytes().enumerate().take(left) {
        match (quote, b) {
            (None, b'>') => {
                let (attrs, rest) = after_name.split_at_checked(i)?;
                let tag = Tag {
                    name: name.to_ascii_lowercase(),
                    closing,
                    attrs,
                };
                return Some((tag, rest.strip_prefix('>')?));
            }
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), b) if b == q => quote = None,
            _ => {}
        }
    }
    None
}

/// The value of one attribute, entities decoded.
fn attribute(attrs: &str, wanted: &str) -> Option<String> {
    let mut rest = attrs;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let name_end = rest
            .find(|c: char| c == '=' || c == '/' || c.is_whitespace())
            .unwrap_or(rest.len());
        let (name, after_name) = rest.split_at_checked(name_end)?;
        rest = after_name.trim_start();
        let mut value = None;
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let (v, tail) = match after.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let inside = after.strip_prefix(q).unwrap_or(after);
                    inside.split_once(q).unwrap_or((inside, ""))
                }
                _ => after
                    .split_at_checked(after.find(char::is_whitespace).unwrap_or(after.len()))?,
            };
            value = Some(v);
            rest = tail;
        }
        if name.eq_ignore_ascii_case(wanted) {
            return value.map(decode);
        }
    }
}

/// Replaces character references; an unknown one stays as written.
fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some((before, after_amp)) = rest.split_once('&') {
        out.push_str(before);
        match reference(after_amp) {
            Some((c, tail)) => {
                out.push(c);
                rest = tail;
            }
            None => {
                out.push('&');
                rest = after_amp;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A character reference after its `&` (`amp;`, `#39;`, `#x27;`): the character and the text after it.
fn reference(s: &str) -> Option<(char, &str)> {
    let (name, tail) = s.split_once(';')?;
    if name.len() > 10 {
        return None;
    }
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        name => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)?
        }
    };
    Some((c, tail))
}

/// Writes text the way a browser lays it out, in plain characters.
struct TextWriter {
    out: String,
    /// Nothing is written on the current line yet.
    line_start: bool,
    /// An empty line is owed before the next text.
    gap: bool,
    /// A space is owed before the next text on this line.
    space: bool,
    /// A list item's marker, owed at the next text.
    marker: Option<String>,
    /// The open lists: None for `ul`, the next number for `ol`.
    lists: Vec<Option<u32>>,
    /// The open links: where their text starts in `out`, and their address.
    links: Vec<(usize, Option<String>)>,
    pre: usize,
    pre_start: bool,
    /// Open `code` elements outside `pre`.
    code: usize,
}

impl TextWriter {
    fn new() -> TextWriter {
        TextWriter {
            out: String::new(),
            line_start: true,
            gap: false,
            space: false,
            marker: None,
            lists: Vec::new(),
            links: Vec::new(),
            pre: 0,
            pre_start: false,
            code: 0,
        }
    }

    fn tag(&mut self, tag: &Tag) {
        match (tag.name.as_str(), tag.closing) {
            ("br", _) => self.new_line(),
            ("p" | "div" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table", _) => {
                self.new_paragraph()
            }
            ("tr", _) => self.new_line(),
            ("td" | "th" | "dt" | "dd", _) => self.space = true,
            ("ul", false) => {
                self.new_paragraph();
                self.lists.push(None);
            }
            ("ol", false) => {
                self.new_paragraph();
                self.lists.push(Some(1));
            }
            ("ul" | "ol", true) => {
                self.lists.pop();
                self.new_paragraph();
            }
            ("li", false) => {
                self.new_line();
                let marker = match self.lists.last_mut() {
                    Some(Some(n)) => {
                        *n += 1;
                        format!("{}. ", *n - 1)
                    }
                    _ => "- ".to_string(),
                };
                self.marker = Some(marker);
            }
            ("pre", false) => {
                self.new_paragraph();
                self.pre += 1;
                self.pre_start = true;
            }
            ("pre", true) => {
                self.pre = self.pre.saturating_sub(1);
                self.new_paragraph();
            }
            ("code", false) if self.pre == 0 => {
                self.words("`");
                self.code += 1;
            }
            ("code", true) if self.pre == 0 => {
                self.code = self.code.saturating_sub(1);
                self.words("`");
            }
            ("a", false) => {
                let address = attribute(tag.attrs, "href").filter(|a| !a.is_empty());
                self.links.push((self.out.len(), address));
            }
            ("a", true) => {
                if let Some((start, Some(address))) = self.links.pop()
                    && self.out.get(start..).unwrap_or("").trim() != address
                {
                    self.space = true;
                    self.words(&format!("<{address}>"));
                }
            }
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.pre > 0 || self.code > 0 {
            self.verbatim(text);
            return;
        }
        // Every run of white space between two pieces is one owed space.
        for (n, word) in text.split(is_html_space).enumerate() {
            if n > 0 {
                self.space = true;
            }
            if !word.is_empty() {
                self.words(word);
            }
        }
    }

    /// Text inside `pre` or `code`: every character as it stands, but the newline right after `<pre>`.
    fn verbatim(&mut self, text: &str) {
        let text = if std::mem::take(&mut self.pre_start) {
            text.strip_prefix('\n').unwrap_or(text)
        } else {
            text
        };
        if text.is_empty() {
            return;
        }
        self.start_text();
        self.out.push_str(text);
        self.line_start = text.ends_with('\n');
    }

    /// Text outside `pre`, with what the line still owes written first.
    fn words(&mut self, text: &str) {
        let space = std::mem::take(&mut self.space);
        if !self.line_start && space {
            self.out.push(' ');
        }
        self.start_text();
        self.out.push_str(text);
    }

    fn start_text(&mut self) {
        if self.line_start {
            if std::mem::take(&mut self.gap) && !self.out.is_empty() {
                self.out.push('\n');
            }
            let depth = self.lists.len().min(INDENT_LIMIT);
            match self.marker.take() {
                Some(marker) => {
                    self.out.push_str(&"  ".repeat(depth.saturating_sub(1)));
                    self.out.push_str(&marker);
                }
                None => self.out.push_str(&"  ".repeat(depth)),
            }
        }
        self.line_start = false;
        self.gap = false;
    }

    fn new_line(&mut self) {
        self.space = false;
        if !self.line_start {
            self.out.push('\n');
            self.line_start = true;
        }
    }

    fn new_paragraph(&mut self) {
        self.new_line();
        if self.lists.is_empty() {
            self.gap = true;
        }
    }
}

fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEED: &str = include_str!("../tests/fixtures/news_feed.xml");

    fn time(text: &str) -> Option<Timestamp> {
        Some(text.parse().unwrap())
    }

    fn items() -> Vec<NewsItem> {
        parse_feed(FEED).unwrap()
    }

    /// A feed of one item made of these elements.
    fn feed_of(item: &str) -> String {
        format!("<rss><channel><item>{item}</item></channel></rss>")
    }

    fn mark_of(text: &[u8]) -> ReadMark {
        ReadMark::parse(text)
    }

    fn text_of(title_start: &str) -> String {
        let items = items();
        let item = items
            .iter()
            .find(|i| i.title.starts_with(title_start))
            .unwrap();
        plain_text(&item.description)
    }

    #[test]
    fn the_saved_feed_gives_its_items_with_identities_times_titles_and_links() {
        let items = items();
        assert_eq!(items.len(), 10);
        assert_eq!(
            items[0].id,
            "tag:archlinux.org,2026-10-21:/news/update-to-php-8512-andor-php-legacy-8336-to-prevent-remote-code-execution/"
        );
        assert_eq!(items[0].published, time("2026-10-21T13:58:42Z"));
        assert_eq!(
            items[0].title,
            "Update to php ≥ 8.5.12 and/or php-legacy ≥ 8.3.36 to prevent remote code execution"
        );
        assert_eq!(
            items[0].link,
            "https://archlinux.org/news/update-to-php-8512-andor-php-legacy-8336-to-prevent-remote-code-execution/"
        );
        assert_eq!(
            items[2].title,
            "Mkinitcpio >=42 requires manual intervention for TPM2-based unlocking of LUKS devices"
        );
        assert_eq!(items[9].published, time("2025-12-20T18:53:42Z"));
        assert_eq!(items[9].utc_date(), Some(jiff::civil::date(2025, 12, 20)));
    }

    #[test]
    fn an_item_keeps_its_own_date_however_late() {
        let ahead = FEED.replacen(
            "Wed, 21 Oct 2026 13:58:42 +0000",
            "Tue, 21 Oct 2036 13:58:42 +0000",
            1,
        );
        assert_ne!(ahead, FEED);
        assert_eq!(
            parse_feed(&ahead).unwrap()[0].published,
            time("2036-10-21T13:58:42Z")
        );
    }

    #[test]
    fn an_item_without_a_description_is_fine_and_titles_and_links_are_one_clean_line() {
        let feed = feed_of(
            "<title>a &#x9b;[2Kb\n\t c</title><link> https://x/&#x9b;y </link>\
             <pubDate>Wed, 21 Oct 2026 13:58:42 +0000</pubDate>",
        );
        let items = parse_feed(&feed).unwrap();
        assert_eq!(items[0].title, "a [2Kb c");
        assert_eq!(items[0].link, "https://x/y");
        assert_eq!(items[0].id, "https://x/y");
        assert_eq!(items[0].description, "");
    }

    #[test]
    fn an_identity_is_the_guid_else_the_link_cleaned_trimmed_and_cut_to_300_bytes() {
        let id = |elements: &str| parse_feed(&feed_of(elements)).unwrap()[0].id.clone();
        assert_eq!(id("<guid> g&#x202e;1\u{200b} </guid><link>l</link>"), "g1");
        assert_eq!(id("<guid> \t</guid><link> l </link>"), "l");
        assert_eq!(id("<guid>&#x9b;</guid><link>l</link>"), "l");
        assert_eq!(id("<link>l</link>"), "l");
        assert_eq!(id("<guid>a\nb</guid>"), "a b");
        assert_eq!(id("<title>t</title>"), "");
        // 299 bytes, then a character of two bytes: the cut falls before it.
        let long = format!("{}éz", "a".repeat(299));
        assert_eq!(
            id(&format!("<guid>{long}</guid>")),
            "a".repeat(299),
            "cut at a character border"
        );
        assert_eq!(
            id(&format!("<guid>{}</guid>", "b".repeat(400))),
            "b".repeat(300)
        );
    }

    #[test]
    fn two_items_with_one_identity_count_as_one() {
        let feed = "<rss><channel>\
            <item><title>first</title><guid>g</guid><link>a</link></item>\
            <item><title>second</title><guid>g</guid><link>b</link></item>\
            <item><title>third</title><link>g</link></item>\
            </channel></rss>";
        let titles: Vec<String> = parse_feed(feed)
            .unwrap()
            .into_iter()
            .map(|item| item.title)
            .collect();
        assert_eq!(titles, ["first"]);
    }

    #[test]
    fn an_item_whose_date_cannot_be_read_keeps_the_rest_and_hides_no_other() {
        let feed = "<rss><channel>\
            <item><title>odd</title><link>l1</link><description>&lt;p&gt;x&lt;/p&gt;</description>\
            <pubDate>Tue, 21 Oct 2026 13:00:00 +0000</pubDate></item>\
            <item><title>none</title><link>l2</link></item>\
            <item><title>fine</title><link>l3</link><pubDate>Wed, 21 Oct 2026 13:58:42 +0000</pubDate></item>\
            </channel></rss>";
        let items = parse_feed(feed).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(
            (
                items[0].published,
                items[0].title.as_str(),
                items[0].link.as_str()
            ),
            (None, "odd", "l1")
        );
        assert_eq!(items[0].description, "<p>x</p>");
        assert_eq!(items[0].date_words(), "date not readable");
        assert_eq!(items[1].published, None);
        assert_eq!(items[2].date_words(), "2026-10-21");
    }

    #[test]
    fn an_items_text_keeps_the_commands_of_its_code_blocks_exactly() {
        let vbox = text_of("virtualbox");
        assert!(
            vbox.contains("`pacman -Syu --overwrite '/usr/lib/virtualbox/ExtensionPacks/VNC/*'`"),
            "{vbox}"
        );
        assert!(vbox.contains(
            "- Run `VBoxManage extpack uninstall 'VNC'` as root before upgrading the system."
        ));
        let kea = text_of("kea");
        assert!(
            kea.contains(
                "`chown kea: /var/lib/kea/* /var/log/kea/* /run/lock/kea/logger_lockfile`"
            )
        );
        assert!(kea.contains(
            "`systemctl try-restart kea-ctrl-agent.service kea-dhcp{4,6,-ddns}.service`"
        ));
    }

    #[test]
    fn an_items_text_has_paragraphs_lists_and_link_addresses() {
        assert_eq!(
            plain_text(&items()[0].description),
            "PHP versions prior to 8.5.12 and 8.3.36 are affected by CVE-2026-109618 \
             <https://www.cve.org/CVERecord?id=CVE-2026-109618> and CVE-2026-109619 \
             <https://www.cve.org/CVERecord?id=CVE-2026-109619>, which allow for remote code execution.\n\
             \n\
             For any system publicly exposing a PHP application with the help of a prior version of PHP, \
             we urge users to upgrade those systems to the latest available version of PHP \
             (php ≥ 8.5.12 and php-legacy ≥ 8.3.36) immediately.\n\
             \n\
             Edit: For further details and instructions, please refer to the Arch Linux Security Advisories \
             ASA-202610-1 <https://security.archlinux.org/ASA-202610-1> and \
             ASA-202610-2 <https://security.archlinux.org/ASA-202610-2>."
        );
        let aur = text_of("Active AUR");
        assert!(aur.contains(
            "the following:\n\n- Creating new accounts on the AUR\n- Pushing package updates\n- Adopting or creating new packages\n\nWe continue"
        ), "{aur}");
    }

    #[test]
    fn a_pre_block_is_kept_character_for_character() {
        let html = "<p>Run:</p>\n<pre><code>pacman -Syu --ignore glibc &amp;&amp; \\\n    pacman -S  glibc\n</code></pre>\n<p>Then &lt;reboot&gt;.</p>";
        assert_eq!(
            plain_text(html),
            "Run:\n\npacman -Syu --ignore glibc && \\\n    pacman -S  glibc\n\nThen <reboot>."
        );
    }

    #[test]
    fn inline_code_is_kept_character_for_character() {
        assert_eq!(
            plain_text("<p>Run <code>sed -i 's/a  b/c/'\tf</code>, then <code>x</code>.</p>"),
            "Run `sed -i 's/a  b/c/'\tf`, then `x`."
        );
    }

    #[test]
    fn a_character_after_a_tag_may_be_any_character() {
        assert_eq!(
            plain_text("<p>≥ 8.5.12</p><p>“a” → b…</p>"),
            "≥ 8.5.12\n\n“a” → b…"
        );
        assert_eq!(plain_text("<a href=“x”>é</a>é"), "é <“x”>é");
        assert_eq!(plain_text("é<"), "é<");
    }

    #[test]
    fn control_characters_are_dropped_but_newline_and_tab() {
        let html = "<p>a&#27;[2K&#x9b;1A&#13;b</p><pre>c\td \u{7}</pre>";
        assert_eq!(plain_text(html), "a[2K1A b\n\nc\td");
    }

    #[test]
    fn numbered_lists_and_nested_lists_keep_their_order() {
        let html = "<ol><li>first<ul><li>inner</li></ul></li><li>second</li></ol>";
        assert_eq!(plain_text(html), "1. first\n  - inner\n2. second");
    }

    #[test]
    fn a_link_whose_text_is_its_address_prints_it_once() {
        let html = "<p>See <a href='https://archlinux.org/'>https://archlinux.org/</a> now</p>";
        assert_eq!(plain_text(html), "See https://archlinux.org/ now");
    }

    #[test]
    fn a_feed_that_is_not_one_is_an_error() {
        assert!(parse_feed("<html><body>captive portal</body></html>").is_err());
        assert!(parse_feed("not xml").is_err());
        assert!(parse_feed("<rss version=\"2.0\"><channel></channel></rss>").is_err());
    }

    #[test]
    fn the_mark_names_every_item_of_the_feed_one_per_line() {
        let items = items();
        let file = ReadMark::render(&items);
        assert_eq!(file.lines().count(), 10);
        assert!(file.starts_with(
            "tag:archlinux.org,2026-10-21:/news/update-to-php-8512-andor-php-legacy-8336-to-prevent-remote-code-execution/\n"
        ));
        assert!(unread(&items, &mark_of(file.as_bytes())).is_empty());
        assert_eq!(unread(&items, &ReadMark::default()).len(), 10);
    }

    #[test]
    fn any_mark_file_reads_and_lines_it_cannot_use_are_left_out() {
        let items = items();
        let second = format!("{}\n", items[1].id);
        let unread_of = |bytes: &[u8]| unread(&items, &mark_of(bytes)).len();
        assert_eq!(unread_of(second.as_bytes()), 9);
        let nothing_usable: [&[u8]; 5] = [
            b"",
            b"\n\n\n",
            b"\xff\xfe\n",
            b"2026-10-21T13:58:42Z\n",
            b"2099-01-01T00:00:00Z",
        ];
        for file in nothing_usable {
            assert_eq!(unread_of(file), 10, "{file:?}");
        }
        // A line that is not UTF-8, an empty one or one longer than 300 bytes leaves the others.
        let mut odd = b"\xff\n\n".to_vec();
        odd.extend(format!("{}\n{second}", "x".repeat(301)).as_bytes());
        assert_eq!(unread_of(&odd), 9);
        let without_newline = items[1].id.as_bytes();
        assert_eq!(unread_of(without_newline), 9);
    }

    #[test]
    fn only_the_identity_decides_what_is_read() {
        let feed = "<rss><channel>\
            <item><title>late</title><guid>a</guid><pubDate>Tue, 21 Oct 2036 13:58:42 +0000</pubDate></item>\
            <item><title>backdated</title><guid>b</guid><pubDate>Tue, 21 Oct 1986 13:58:42 +0000</pubDate></item>\
            </channel></rss>";
        let items = parse_feed(feed).unwrap();
        let titles = |mark: &[u8]| -> Vec<String> {
            unread(&items, &mark_of(mark))
                .iter()
                .map(|i| i.title.clone())
                .collect()
        };
        assert_eq!(titles(b"a\n"), ["backdated"]);
        assert_eq!(titles(b"b\n"), ["late"]);
        assert_eq!(titles(b"a\nb\n"), Vec::<String>::new());
    }

    #[test]
    fn unread_items_come_oldest_first_and_those_without_a_date_first_of_all() {
        let mut items = items();
        items[4].published = None;
        let all = unread(&items, &ReadMark::default());
        assert_eq!(all.len(), 10);
        assert_eq!(all[0].published, None);
        assert!(all.windows(2).all(|w| w[0].published <= w[1].published));
    }

    #[test]
    fn printable_drops_the_characters_that_turn_text_around_or_hide_it() {
        let hidden = [
            '\u{61c}',
            '\u{200b}',
            '\u{200f}',
            '\u{202a}',
            '\u{202e}',
            '\u{2060}',
            '\u{2064}',
            '\u{2066}',
            '\u{2069}',
            '\u{feff}',
            '\u{e0001}',
            '\u{e0020}',
            '\u{e007f}',
        ];
        let text: String = hidden.iter().flat_map(|c| [*c, 'x']).collect();
        assert_eq!(crate::printable(&text), "x".repeat(hidden.len()));
        assert_eq!(
            crate::printable("é\u{200a}\u{2065}\u{e0002}\u{a0}"),
            "é\u{200a}\u{2065}\u{e0002}\u{a0}"
        );
        assert_eq!(
            plain_text("<pre>echo \u{202e}tpircs\u{202c}</pre>"),
            "echo tpircs"
        );
    }

    #[test]
    fn a_lt_without_a_gt_within_4_kib_is_text() {
        let far = format!("<a {}>x", "b".repeat(5000));
        assert_eq!(plain_text(&far), far);
        let near = format!("<a title=\"{}\">x</a>", "b".repeat(4000));
        assert_eq!(plain_text(&near), "x");
        let quoted_past = format!("<a title=\"{}>\">x", "b".repeat(4100));
        assert_eq!(plain_text(&quoted_past), quoted_past);
    }

    #[test]
    fn list_indentation_stops_growing_after_eight_levels() {
        let html = format!("{}<li>deep</li>", "<ul>".repeat(12));
        assert_eq!(plain_text(&html), format!("{}- deep", "  ".repeat(7)));
    }

    #[test]
    fn table_cells_and_definition_parts_stay_apart() {
        assert_eq!(
            plain_text(
                "<table><tr><td>1.2</td><td>3</td></tr><tr><th>a</th><th>b</th></tr></table>"
            ),
            "1.2 3\na b"
        );
        assert_eq!(
            plain_text("<dl><dt>term</dt><dd>meaning</dd></dl>"),
            "term meaning"
        );
    }
}
