//! Day separators: the "Monday, November 30, 2026" line a chat list puts before the first message of a day. Added to
//! the rows a list shows (after the filters and the search), so it is never in a store.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use agu_chat_core::protocol::Platform;
use chrono::{DateTime, Local, NaiveDate, TimeZone};

use super::types::*;

/// One separator per day for the whole run: a list tells an unchanged row by its pointer.
static DAYS: LazyLock<Mutex<HashMap<NaiveDate, RowRef>>> = LazyLock::new(Default::default);

pub fn is_day(r: &Row) -> bool {
    matches!(r.body, RowBody::Day(_))
}

fn at(ts: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ts).single()
}

/// Local midnight (a day whose midnight a clock change skips starts when the clock does).
fn start_of(d: NaiveDate) -> i64 {
    (0..4).find_map(|h| Local.from_local_datetime(&d.and_hms_opt(h, 0, 0)?).earliest()).map(|t| t.timestamp_millis()).unwrap_or(0)
}

fn day_row(d: NaiveDate) -> RowRef {
    let mut days = DAYS.lock().unwrap();
    days.entry(d)
        .or_insert_with(|| {
            let label = d.format("%A, %B %-d, %Y").to_string();
            Arc::new(Row { key: format!("day:{d}"), ts: start_of(d), sk: String::new(), platform: Platform::Twitch, ord: 0, backlog: true, body: RowBody::Day(label) })
        })
        .clone()
}

/// `rows` with a separator before the first one of each day. A list that starts today has none at its top: only what
/// is older says which day it is. A row that is a little out of order (two platforms around midnight) starts no day.
pub fn with_days(rows: Vec<RowRef>, now: i64) -> Vec<RowRef> {
    let Some(today) = at(now).map(|t| t.date_naive()) else { return rows };
    let mut out = Vec::with_capacity(rows.len() + 2);
    // rows before this are of the day we are in (or have no usable time)
    let mut until = 0;
    let mut first = true;
    for r in rows {
        if r.ts > 0 && r.ts >= until {
            if let Some(d) = at(r.ts).map(|t| t.date_naive()) {
                if !first || d != today {
                    out.push(day_row(d));
                }
                first = false;
                until = d.succ_opt().map(start_of).filter(|e| *e > r.ts).unwrap_or(r.ts + 86_400_000);
            }
        }
        out.push(r);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(d: u32, h: u32, m: u32) -> i64 {
        Local.with_ymd_and_hms(2026, 11, d, h, m, 0).unwrap().timestamp_millis()
    }

    fn row(key: &str, ts: i64) -> RowRef {
        Arc::new(Row { key: key.into(), ts, sk: "twitch:c".into(), platform: Platform::Twitch, ord: 1, backlog: false, body: RowBody::Msg(ChatMsg::default()) })
    }

    fn shape(rows: &[RowRef]) -> Vec<String> {
        rows.iter().map(|r| if let RowBody::Day(l) = &r.body { l.clone() } else { r.key.clone() }).collect()
    }

    #[test]
    fn a_new_day_gets_a_line() {
        let rows = vec![row("a", ms(29, 9, 50)), row("b", ms(29, 23, 59)), row("c", ms(30, 0, 0)), row("d", ms(30, 2, 5))];
        let out = with_days(rows, ms(30, 7, 38));
        assert_eq!(shape(&out), ["Sunday, November 29, 2026", "a", "b", "Monday, November 30, 2026", "c", "d"]);
        assert_eq!(out[0].key, "day:2026-11-29");
        assert_eq!(out[0].ts, ms(29, 0, 0));
    }

    #[test]
    fn a_list_of_today_has_none() {
        assert_eq!(shape(&with_days(vec![row("a", ms(30, 1, 0)), row("b", ms(30, 2, 0))], ms(30, 7, 0))), ["a", "b"]);
        assert!(with_days(vec![], ms(30, 7, 0)).is_empty());
    }

    #[test]
    fn days_without_messages_are_skipped() {
        let out = with_days(vec![row("a", ms(20, 1, 0)), row("b", ms(28, 1, 0))], ms(30, 7, 0));
        assert_eq!(shape(&out), ["Friday, November 20, 2026", "a", "Saturday, November 28, 2026", "b"]);
    }

    #[test]
    fn late_and_timeless_rows_start_no_day() {
        let rows = vec![row("a", ms(29, 23, 58)), row("b", ms(30, 0, 1)), row("late", ms(29, 23, 59)), row("none", 0), row("c", ms(30, 0, 2))];
        let out = with_days(rows, ms(30, 7, 0));
        assert_eq!(shape(&out), ["Sunday, November 29, 2026", "a", "Monday, November 30, 2026", "b", "late", "none", "c"]);
    }

    #[test]
    fn a_separator_is_the_same_row_every_time() {
        let one = with_days(vec![row("a", ms(29, 9, 0))], ms(30, 7, 0));
        let two = with_days(vec![row("b", ms(29, 10, 0))], ms(30, 8, 0));
        assert!(Arc::ptr_eq(&one[0], &two[0]));
    }
}
