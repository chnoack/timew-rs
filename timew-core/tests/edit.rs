//! The editing functions `timew-tui` uses (start, stop, modify, delete,
//! undo), as whole workflows on a database on disk, including overlaps,
//! `:adjust`, exclusions and changes made by another program in between.

mod common;

use common::{iv, mar3, TempDb};
use timew_core::datetime::{add_days, local, make_local, now};
use timew_core::interval::Interval;
use timew_core::range::Range;
use timew_core::{
    delete_extending_previous, delete_interval, modify_interval, start_interval_at, this_minute, undo_change,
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
    assert_eq!(
        oldest_first(&db),
        vec![iv(mar3(8, 0), mar3(10, 0), &["a"]), new, iv(mar3(13, 0), mar3(14, 0), &["c"])]
    );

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
    assert_eq!(
        oldest_first(&db),
        vec![iv(mar3(8, 0), mar3(9, 0), &["a"]), new, iv(mar3(10, 0), mar3(12, 0), &["a"])]
    );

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
        vec![
            iv(ten_oclock(2), lunch.start, &["first"]),
            iv(lunch.end, ten_oclock(1), &["first"]),
            second.clone(),
        ],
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
