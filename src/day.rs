//! The decision: to which snapshot day may the server list move today.

use crate::news::{self, NewsItem, ReadMark};
use crate::server_list::SnapshotDay;
use jiff::ToSpan;
use jiff::civil::Date;

/// The packages lag this many days behind Arch.
pub const LAG_DAYS: i64 = 7;
/// A news item reaches back this many days before its own date.
pub const NEWS_REACH_DAYS: i64 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DayDecision {
    /// The current day is today minus seven, or newer.
    AlreadyThere {
        day: SnapshotDay,
        target: SnapshotDay,
    },
    Move {
        from: SnapshotDay,
        to: SnapshotDay,
    },
    Held {
        at: SnapshotDay,
        why: Hold,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hold {
    /// The unread items that reach the target, oldest first.
    UnreadNews {
        target: SnapshotDay,
        items: Vec<NewsItem>,
    },
    FeedDown(String),
    SnapshotMissing {
        day: SnapshotDay,
        why: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayOutcome {
    pub decision: DayDecision,
    /// Unread items that do not reach the target yet, oldest first.
    pub waiting: Vec<NewsItem>,
}

pub fn target(today: Date) -> SnapshotDay {
    SnapshotDay(today.saturating_sub(LAG_DAYS.days()))
}

/// The first target day that an item of this UTC date reaches: the date minus two days.
pub fn first_hold_day(date: Date) -> SnapshotDay {
    SnapshotDay(date.saturating_sub(NEWS_REACH_DAYS.days()))
}

/// The first calendar day on which an unread item of this UTC date stops the day: when today
/// minus seven reaches it.
pub fn holds_from(date: Date) -> Date {
    first_hold_day(date).0.saturating_add(LAG_DAYS.days())
}

/// Whether an unread item holds the target: one without a date reaches every target.
fn reaches(item: &NewsItem, target: SnapshotDay) -> bool {
    item.utc_date()
        .is_none_or(|date| first_hold_day(date) <= target)
}

/// The whole rule, in order; `feed` and `snapshot` (Ok = it exists) are asked only when the rule reaches them.
pub fn decide(
    current: SnapshotDay,
    today: Date,
    mark: &ReadMark,
    feed: impl FnOnce() -> Result<Vec<NewsItem>, String>,
    snapshot: impl FnOnce(SnapshotDay) -> Result<(), String>,
) -> DayOutcome {
    let target = target(today);
    let held = |why, waiting| DayOutcome {
        decision: DayDecision::Held { at: current, why },
        waiting,
    };
    if current >= target {
        return DayOutcome {
            decision: DayDecision::AlreadyThere {
                day: current,
                target,
            },
            waiting: Vec::new(),
        };
    }
    let items = match feed() {
        Ok(items) => items,
        Err(why) => return held(Hold::FeedDown(why), Vec::new()),
    };
    let (reaching, waiting): (Vec<NewsItem>, Vec<NewsItem>) = news::unread(&items, mark)
        .into_iter()
        .cloned()
        .partition(|item| reaches(item, target));
    if !reaching.is_empty() {
        return held(
            Hold::UnreadNews {
                target,
                items: reaching,
            },
            waiting,
        );
    }
    if let Err(why) = snapshot(target) {
        return held(Hold::SnapshotMissing { day: target, why }, waiting);
    }
    DayOutcome {
        decision: DayDecision::Move {
            from: current,
            to: target,
        },
        waiting,
    }
}

/// The archive's answer to the probe: only HTTP 200 shows the snapshot.
pub fn snapshot_found(answer: Result<u16, String>) -> Result<(), String> {
    match answer {
        Ok(200) => Ok(()),
        Ok(status) => Err(format!("it answered HTTP {status}")),
        Err(why) => Err(format!("it did not answer: {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    const FEED: &str = include_str!("../tests/fixtures/news_feed.xml");

    fn items() -> Vec<NewsItem> {
        news::parse_feed(FEED).unwrap()
    }

    fn day(y: i16, m: i8, d: i8) -> SnapshotDay {
        SnapshotDay(date(y, m, d))
    }

    /// Every item but the newest (2026-10-21 13:58:42 UTC) read.
    fn only_newest_unread() -> ReadMark {
        ReadMark::parse(ReadMark::render(items().get(1..).unwrap()).as_bytes())
    }

    fn all_read() -> ReadMark {
        ReadMark::parse(ReadMark::render(&items()).as_bytes())
    }

    fn exists(_: SnapshotDay) -> Result<(), String> {
        Ok(())
    }

    fn not_asked<T>() -> T {
        panic!("this input must not be asked for")
    }

    #[test]
    fn already_there_asks_for_nothing() {
        let out = decide(
            day(2026, 11, 27),
            date(2026, 12, 4),
            &ReadMark::default(),
            not_asked,
            |_| not_asked(),
        );
        assert_eq!(
            out.decision,
            DayDecision::AlreadyThere {
                day: day(2026, 11, 27),
                target: day(2026, 11, 27)
            }
        );
    }

    #[test]
    fn a_plain_move_goes_to_today_minus_seven() {
        let out = decide(
            day(2026, 11, 27),
            date(2026, 12, 5),
            &all_read(),
            || Ok(items()),
            exists,
        );
        assert_eq!(
            out.decision,
            DayDecision::Move {
                from: day(2026, 11, 27),
                to: day(2026, 11, 28)
            }
        );
        assert!(out.waiting.is_empty());
    }

    #[test]
    fn an_unread_item_that_reaches_the_target_holds_the_day() {
        // The item of 2026-10-21 reaches 2026/10/19 and later; today 10-26 gives exactly that target.
        let out = decide(
            day(2026, 10, 18),
            date(2026, 10, 26),
            &only_newest_unread(),
            || Ok(items()),
            |_| not_asked(),
        );
        let DayDecision::Held {
            at,
            why:
                Hold::UnreadNews {
                    target,
                    items: held,
                },
        } = out.decision
        else {
            panic!("{:?}", out.decision);
        };
        assert_eq!((at, target), (day(2026, 10, 18), day(2026, 10, 19)));
        assert_eq!(held.len(), 1);
        assert!(held[0].title.starts_with("Update to php"));
    }

    #[test]
    fn the_same_item_one_day_before_it_reaches_gives_a_move_and_a_note() {
        // Today 10-25 gives the target 10-18; the item reaches only 10-19, which is today minus seven on 10-26.
        let out = decide(
            day(2026, 10, 17),
            date(2026, 10, 25),
            &only_newest_unread(),
            || Ok(items()),
            exists,
        );
        assert_eq!(
            out.decision,
            DayDecision::Move {
                from: day(2026, 10, 17),
                to: day(2026, 10, 18)
            }
        );
        assert_eq!(out.waiting.len(), 1);
        let item_date = out.waiting[0].utc_date().unwrap();
        assert_eq!(first_hold_day(item_date), day(2026, 10, 19));
        assert_eq!(holds_from(item_date), date(2026, 10, 26));
    }

    #[test]
    fn an_unread_item_without_a_date_reaches_every_target() {
        let mut items = items();
        items[0].published = None;
        let out = decide(
            day(2020, 1, 1),
            date(2020, 1, 9),
            &only_newest_unread(),
            || Ok(items),
            |_| not_asked(),
        );
        let DayDecision::Held {
            why: Hold::UnreadNews { items: held, .. },
            ..
        } = out.decision
        else {
            panic!("{:?}", out.decision);
        };
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].published, None);
        assert!(out.waiting.is_empty());
    }

    #[test]
    fn the_mark_naming_every_item_makes_them_all_read() {
        let out = decide(
            day(2026, 10, 18),
            date(2026, 10, 27),
            &all_read(),
            || Ok(items()),
            exists,
        );
        assert_eq!(
            out.decision,
            DayDecision::Move {
                from: day(2026, 10, 18),
                to: day(2026, 10, 20)
            }
        );
    }

    #[test]
    fn without_a_mark_every_item_is_unread() {
        let out = decide(
            day(2026, 10, 18),
            date(2026, 10, 27),
            &ReadMark::default(),
            || Ok(items()),
            |_| not_asked(),
        );
        let DayDecision::Held {
            why: Hold::UnreadNews { items: held, .. },
            ..
        } = out.decision
        else {
            panic!("{:?}", out.decision);
        };
        assert_eq!(held.len(), 10);
        assert!(held.windows(2).all(|w| w[0].published <= w[1].published));
    }

    #[test]
    fn a_feed_that_does_not_answer_holds_the_day() {
        let out = decide(
            day(2026, 11, 27),
            date(2026, 12, 5),
            &all_read(),
            || Err("timeout".into()),
            |_| not_asked(),
        );
        assert_eq!(
            out.decision,
            DayDecision::Held {
                at: day(2026, 11, 27),
                why: Hold::FeedDown("timeout".into())
            }
        );
    }

    #[test]
    fn a_missing_snapshot_holds_the_day() {
        let out = decide(
            day(2026, 11, 27),
            date(2026, 12, 5),
            &all_read(),
            || Ok(items()),
            |_| snapshot_found(Ok(404)),
        );
        assert_eq!(
            out.decision,
            DayDecision::Held {
                at: day(2026, 11, 27),
                why: Hold::SnapshotMissing {
                    day: day(2026, 11, 28),
                    why: "it answered HTTP 404".into()
                }
            }
        );
    }

    #[test]
    fn a_month_behind_with_nothing_unread_is_one_move_to_today_minus_seven() {
        let out = decide(
            day(2026, 10, 4),
            date(2026, 11, 11),
            &all_read(),
            || Ok(items()),
            exists,
        );
        assert_eq!(
            out.decision,
            DayDecision::Move {
                from: day(2026, 10, 4),
                to: day(2026, 11, 4)
            }
        );
    }

    #[test]
    fn only_http_200_shows_a_snapshot() {
        assert_eq!(snapshot_found(Ok(200)), Ok(()));
        assert!(snapshot_found(Ok(301)).is_err());
        assert_eq!(
            snapshot_found(Err("dns".into())),
            Err("it did not answer: dns".into())
        );
    }
}
