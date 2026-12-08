//! The editing functions `timew-tui` uses (start, stop, modify, delete,
//! undo), as whole workflows on a database on disk, including overlaps,
//! `:adjust`, exclusions and changes made by another program in between.

mod common;

use common::{TempDb, iv, mar3};
use timew_core::database::Database;
use timew_core::datetime::{add_days, format_local_iso, local, make_local, now};
use timew_core::interval::{Interval, format_iso};
use timew_core::range::Range;
use timew_core::{
    delete_extending_previous, delete_interval, modify_interval, previous_interval, start_interval, start_interval_at,
    stop_interval, this_minute, undo_change,
};

#[test]
fn an_overlap_is_refused_without_adjust() {
    let db = TempDb::new();
    let a = iv(mar3(8, 0), mar3(10, 0), &["a"]);
    db.store(&[&a]);
    let new = iv(mar3(9, 0), mar3(11, 0), &["new"]);

    let err = modify_interval(&db.paths, &Interval::default(), &new, false).unwrap_err();
    assert!(err.contains("cannot overlap"), "{err}");
    assert_eq!(db.stored(), vec![a]);
}

/// The stored intervals, oldest first.
fn oldest_first(db: &TempDb) -> Vec<Interval> {
    let mut all = db.stored();
    all.reverse();
    all
}

#[test]
fn adjust_shortens_and_deletes_the_overlapped_entries_and_undo_restores_them() {
    let db = TempDb::new();
    // a 08:00-12:00 (end is cut), b 12:00-12:30 (inside: deleted),
    // c 12:30-14:00 (start is cut)
    let a = iv(mar3(8, 0), mar3(12, 0), &["a"]);
    let b = iv(mar3(12, 0), mar3(12, 30), &["b"]);
    let c = iv(mar3(12, 30), mar3(14, 0), &["c"]);
    db.store(&[&a, &b, &c]);
    let before = db.read("2025-03.data").unwrap();

    let new = iv(mar3(10, 0), mar3(13, 0), &["new"]);
    let (overlapping, changes) = modify_interval(&db.paths, &Interval::default(), &new, true).unwrap();
    assert_eq!(overlapping, 3);
    assert_eq!(oldest_first(&db), vec![iv(mar3(8, 0), mar3(10, 0), &["a"]), new, iv(mar3(13, 0), mar3(14, 0), &["c"])]);

    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(db.read("2025-03.data").unwrap(), before);
}

#[test]
fn adjust_splits_an_entry_around_one_inside_it_and_undo_joins_it_again() {
    let db = TempDb::new();
    let a = iv(mar3(8, 0), mar3(12, 0), &["a"]);
    db.store(&[&a]);

    let new = iv(mar3(9, 0), mar3(10, 0), &["new"]);
    let (_, changes) = modify_interval(&db.paths, &Interval::default(), &new, true).unwrap();
    assert_eq!(oldest_first(&db), vec![iv(mar3(8, 0), mar3(9, 0), &["a"]), new, iv(mar3(10, 0), mar3(12, 0), &["a"])]);

    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(db.stored(), vec![a]);
}

#[test]
fn edits_of_an_entry_changed_by_another_program_are_refused() {
    let db = TempDb::new();
    let a = iv(mar3(8, 0), mar3(9, 0), &["a"]);
    db.store(&[&a]);
    // the TUI still shows `a`, but another program changed it meanwhile
    let changed = iv(mar3(8, 0), mar3(9, 30), &["a"]);
    std::fs::write(db.month_file(a.range.start), format!("{}\n", changed.serialize())).unwrap();

    let to = iv(mar3(8, 0), mar3(10, 0), &["a"]);
    assert!(modify_interval(&db.paths, &a, &to, false).unwrap_err().contains("changed by another program"));
    assert!(delete_interval(&db.paths, &a).unwrap_err().contains("changed by another program"));
    assert!(delete_extending_previous(&db.paths, &a).unwrap_err().contains("changed by another program"));
    assert_eq!(db.stored(), vec![changed]);
}

#[test]
fn undo_is_refused_once_the_result_was_changed() {
    let db = TempDb::new();
    let a = iv(mar3(8, 0), mar3(9, 0), &["a"]);
    db.store(&[&a]);
    let longer = iv(mar3(8, 0), mar3(10, 0), &["a"]);
    let (_, changes) = modify_interval(&db.paths, &a, &longer, false).unwrap();

    // edited again before the undo
    let other = iv(mar3(8, 0), mar3(11, 0), &["a"]);
    modify_interval(&db.paths, &longer, &other, false).unwrap();
    assert!(undo_change(&db.paths, &changes).unwrap_err().contains("changed by another program"));
    assert_eq!(db.stored(), vec![other]);
}

#[test]
fn undo_is_refused_if_the_restored_entry_would_overlap_a_newer_one() {
    let db = TempDb::new();
    let a = iv(mar3(8, 0), mar3(9, 0), &["a"]);
    db.store(&[&a]);
    let changes = delete_interval(&db.paths, &a).unwrap();
    // the freed time is used for something else
    let b = iv(mar3(8, 30), mar3(9, 30), &["b"]);
    modify_interval(&db.paths, &Interval::default(), &b, false).unwrap();

    assert!(undo_change(&db.paths, &changes).unwrap_err().contains("overlap an entry added since"));
    assert_eq!(db.stored(), vec![b]);
}

#[test]
fn edits_keep_tags_data_up_to_date() {
    let db = TempDb::new();
    let a = iv(mar3(8, 0), mar3(9, 0), &["old"]);
    db.store(&[&a]);
    let renamed = iv(mar3(8, 0), mar3(9, 0), &["new"]);
    let (_, changes) = modify_interval(&db.paths, &a, &renamed, false).unwrap();
    let tags = || std::fs::read_to_string(db.data_file("tags.data")).unwrap();
    assert_eq!(tags(), "{\n  \"new\":{\"count\":1}\n}");
    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(tags(), "{\n  \"old\":{\"count\":1}\n}");
}

/// Ten o'clock (local) `days` days before today.
fn ten_oclock(days: i64) -> i64 {
    let day = local(add_days(now(), -days)).date();
    make_local(day.year() as i64, day.month() as i64, day.day() as i64, 10, 0, 0)
}

fn noon_to_one(days: i64) -> Range {
    Range::new(ten_oclock(days) + 2 * 3600, ten_oclock(days) + 3 * 3600)
}

#[test]
fn stopping_a_running_entry_cuts_out_the_configured_exclusions() {
    let db = TempDb::new();
    let days = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
    let cfg: String = days.iter().map(|d| format!("exclusions.{d} = 12:00-13:00\n")).collect();
    db.config(&cfg);

    // running since 10:00 two days ago; another one started at 10:00
    // yesterday stops it there
    let (first, _) = start_interval_at(&db.paths, ten_oclock(2), false, &["first".into()], None).unwrap();
    let (second, changes) = start_interval_at(&db.paths, ten_oclock(1), true, &["second".into()], None).unwrap();
    assert!(second.is_open());

    let lunch = noon_to_one(2);
    assert_eq!(
        oldest_first(&db),
        vec![iv(ten_oclock(2), lunch.start, &["first"]), iv(lunch.end, ten_oclock(1), &["first"]), second.clone(),],
        "the first one is stored in two pieces, without its lunch break"
    );

    // undone as one change: the first one runs again
    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(db.stored(), vec![first]);
}

#[test]
fn start_refuses_the_future_and_entries_in_the_way() {
    let db = TempDb::new();
    let now = this_minute();
    assert!(start_interval_at(&db.paths, now + 3600, false, &[], None).unwrap_err().contains("future"));

    let later = iv(now - 1800, now - 600, &["later"]);
    db.store(&[&later]);
    let err = start_interval_at(&db.paths, now - 3600, false, &[], None).unwrap_err();
    assert!(err.starts_with("A running entry would overlap an entry after its start:"), "{err}");
    assert!(err.ends_with("(later)."), "{err}");
    assert_eq!(db.stored(), vec![later]);
}

#[test]
fn edits_an_entry_written_differently_in_the_wrong_file() {
    let db = TempDb::new();
    let (start, end) = (make_local(2026, 11, 2, 9, 0, 0), make_local(2026, 11, 2, 10, 0, 0));
    // November entry, in the October file, tags unsorted and unquoted
    let line = format!("inc {}  -  {} # zeta client-a\n", format_iso(start), format_iso(end));
    std::fs::write(db.data_file("2026-10.data"), &line).unwrap();

    let from = iv(start, end, &["zeta", "client-a"]);
    let mut to = from.clone();
    to.range.end = end + 1800;
    let (_, changes) = modify_interval(&db.paths, &from, &to, false).unwrap();
    assert_eq!(db.read("2026-10.data"), None, "the old file had only this entry");
    let written = |end| format!("inc {} - {} # \"client-a\" zeta\n", format_iso(start), format_iso(end));
    assert_eq!(db.read("2026-11.data").unwrap(), written(end + 1800));

    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(db.read("2026-11.data").unwrap(), written(end));
}

#[test]
fn start_and_stop_with_undo() {
    let db = TempDb::new();
    assert!(stop_interval(&db.paths).unwrap_err().contains("No entry is running"));
    let (started, start_changes) = start_interval(&db.paths, &["b".into(), "a".into()], Some("  first  ")).unwrap();
    assert!(started.is_open());
    assert_eq!(started.range.start % 60, 0, "on the full minute");
    assert_eq!(started.tags, vec!["a", "b"]);
    assert_eq!(started.annotation.as_deref(), Some("first"));
    assert_eq!(db.stored(), vec![started.clone()]);
    assert!(start_interval(&db.paths, &[], None).unwrap_err().contains("already running"));
    if this_minute() == started.range.start {
        assert!(stop_interval(&db.paths).unwrap_err().contains("less than a minute"));
    }
    undo_change(&db.paths, &start_changes).unwrap();
    assert!(db.stored().is_empty());

    // started five minutes ago, stopped now
    let five_ago = this_minute() - 300;
    let (started, start_changes) = start_interval_at(&db.paths, five_ago, false, &["a".into()], None).unwrap();
    assert_eq!(started.range.start, five_ago);
    let (before, stop_changes) = stop_interval(&db.paths).unwrap();
    assert_eq!(before, started);
    let stored = db.stored();
    assert_eq!(stored.len(), 1);
    assert!(stored[0].is_ended() && stored[0].range.start == started.range.start);
    assert_eq!(stored[0].range.end % 60, 0, "stopped on the full minute");

    undo_change(&db.paths, &stop_changes).unwrap();
    assert_eq!(db.stored(), vec![started.clone()], "running again");
    undo_change(&db.paths, &start_changes).unwrap();
    assert!(db.stored().is_empty());
}

#[test]
fn start_at_stops_the_running_entry_in_one_change() {
    let db = TempDb::new();
    let now = this_minute();

    let (first, _) = start_interval_at(&db.paths, now - 600, false, &["one".into()], None).unwrap();
    assert!(start_interval_at(&db.paths, now, false, &[], None).unwrap_err().contains("already running"));
    let (second, changes) = start_interval_at(&db.paths, now, true, &["two".into()], None).unwrap();
    let all = db.stored();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|i| i.has_tag("one") && i.range == Range::new(now - 600, now)));
    assert!(all.contains(&second) && second.range.start == now && second.is_open());
    // stopping it before its start is refused
    assert!(start_interval_at(&db.paths, now - 900, true, &[], None).unwrap_err().contains("less than a minute"));
    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(db.stored(), vec![first], "the first one runs again, the second is gone");
}

#[test]
fn start_names_the_entries_in_the_way() {
    let db = TempDb::new();
    let soon = now() + 3 * 86400;
    db.store(&[&iv(soon, soon + 3600, &["planned"])]);
    let err = start_interval(&db.paths, &[], None).unwrap_err();
    let when = &format_local_iso(soon).replace('T', " ")[..16];
    assert_eq!(err, format!("A running entry would overlap an entry after now: {when} (planned)."));
}

#[test]
fn delete_and_undo() {
    let db = TempDb::new();
    let gone = iv(mar3(8, 0), mar3(9, 0), &["gone"]);
    db.store(&[&gone]);
    let changes = delete_interval(&db.paths, &gone).unwrap();
    assert_eq!(db.read("2025-03.data"), None);
    assert!(delete_interval(&db.paths, &gone).unwrap_err().contains("changed by another program"));
    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(db.read("2025-03.data").unwrap(), format!("{}\n", gone.serialize()));
}

#[test]
fn modify_from_nothing_adds_an_entry() {
    let db = TempDb::new();
    let first = iv(mar3(8, 0), mar3(9, 0), &["first"]);
    db.store(&[&first]);
    let added = iv(mar3(9, 0), mar3(9, 30), &["added"]);
    let (adjusted, changes) = modify_interval(&db.paths, &Interval::default(), &added, false).unwrap();
    assert_eq!(adjusted, 0);
    assert_eq!(db.read("2025-03.data").unwrap(), format!("{}\n{}\n", first.serialize(), added.serialize()));
    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(db.read("2025-03.data").unwrap(), format!("{}\n", first.serialize()));
}

#[test]
fn delete_extending_the_previous_entry() {
    let db = TempDb::new();
    // a 08:00-09:00, gap, b 09:30-10:00, c 10:00-11:00
    let a = iv(mar3(8, 0), mar3(9, 0), &["a"]);
    let b = iv(mar3(9, 30), mar3(10, 0), &["b"]);
    let c = iv(mar3(10, 0), mar3(11, 0), &["c"]);
    db.store(&[&a, &b, &c]);
    let mut d = Database::open(db.paths.data_dir()).unwrap();
    assert_eq!(previous_interval(&mut d, &b).unwrap(), Some(a.clone()));
    assert_eq!(previous_interval(&mut d, &c).unwrap(), Some(b.clone()));
    assert_eq!(previous_interval(&mut d, &a).unwrap(), None);

    // deleting c gives its hour to b
    let (extended, changes) = delete_extending_previous(&db.paths, &c).unwrap();
    assert_eq!(extended, iv(mar3(9, 30), mar3(11, 0), &["b"]));
    assert_eq!(oldest_first(&db), vec![a.clone(), extended]);
    undo_change(&db.paths, &changes).unwrap();
    assert_eq!(oldest_first(&db), vec![a.clone(), b, c]);
    assert!(delete_extending_previous(&db.paths, &a).unwrap_err().contains("no entry before"));
}
