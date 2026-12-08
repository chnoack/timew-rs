//! The database through its public API: reading what other programs wrote,
//! writing it back, IDs and the tag counts in `tags.data`.

mod common;

use common::{TempDb, iv, mar3};
use timew_core::database::Database;
use timew_core::datetime::make_local;
use timew_core::range::Range;

#[test]
fn added_intervals_survive_reopening_and_land_in_their_month_file() {
    let db = TempDb::new();
    let feb = iv(make_local(2025, 2, 28, 22, 0, 0), make_local(2025, 3, 1, 1, 0, 0), &["late"]);
    let mar = iv(mar3(8, 0), mar3(9, 0), &["client-a", "work"]);

    let mut d = Database::open(db.paths.data_dir()).unwrap();
    assert!(d.is_empty().unwrap());
    assert_eq!(d.add_interval(&feb).unwrap(), vec!["late"], "a new tag");
    assert_eq!(d.add_interval(&mar).unwrap(), vec!["client-a", "work"]);
    d.commit().unwrap();

    // an interval crossing the month boundary is filed by its start
    assert_eq!(db.read("2025-02.data").unwrap(), format!("{}\n", feb.serialize()));
    assert_eq!(db.read("2025-03.data").unwrap(), format!("{}\n", mar.serialize()));

    let mut d = Database::open(db.paths.data_dir()).unwrap();
    assert_eq!(d.file_names(), vec!["2025-02.data", "2025-03.data"]);
    assert_eq!(d.intervals().unwrap(), &[mar.clone(), feb.clone()], "newest first");
    assert_eq!(d.latest().unwrap(), Some(mar));
    assert_eq!(d.tag_names(), vec!["client-a", "late", "work"]);
}

#[test]
fn ids_count_from_the_newest_across_files() {
    let db = TempDb::new();
    let a = iv(make_local(2025, 1, 10, 8, 0, 0), make_local(2025, 1, 10, 9, 0, 0), &["a"]);
    let b = iv(mar3(8, 0), mar3(9, 0), &["b"]);
    let c = iv(mar3(10, 0), mar3(11, 0), &["c"]);
    db.store(&[&a, &c, &b]); // c before b in the file: read sorted anyway

    let mut d = Database::open(db.paths.data_dir()).unwrap();
    let ids: Vec<(u32, String)> =
        d.all_tracked().unwrap().into_iter().map(|t| (t.id, t.interval.tags.join(""))).collect();
    assert_eq!(ids, vec![(1, "c".into()), (2, "b".into()), (3, "a".into())]);

    let found = d.tracked_by_ids(&[2, 9]).unwrap();
    assert_eq!(found[0].as_ref().map(|t| &t.interval), Some(&b));
    assert!(found[1].is_none());

    // oldest first, only those intersecting the range
    let march = Range::new(make_local(2025, 3, 1, 0, 0, 0), make_local(2025, 4, 1, 0, 0, 0));
    let in_march: Vec<u32> = d.tracked_in_range(&march).unwrap().iter().map(|t| t.id).collect();
    assert_eq!(in_march, vec![2, 1]);
}

#[test]
fn tags_data_counts_follow_adds_and_deletes() {
    let db = TempDb::new();
    let tags_file = db.data_file("tags.data");
    let one = iv(mar3(8, 0), mar3(9, 0), &["shared", "only-one"]);
    let two = iv(mar3(9, 0), mar3(10, 0), &["shared"]);

    let mut d = Database::open(db.paths.data_dir()).unwrap();
    d.add_interval(&one).unwrap();
    assert!(d.add_interval(&two).unwrap().is_empty(), "no new tag the second time");
    d.commit().unwrap();
    let text = std::fs::read_to_string(&tags_file).unwrap();
    assert_eq!(text, "{\n  \"only-one\":{\"count\":1},\n  \"shared\":{\"count\":2}\n}");

    let mut d = Database::open(db.paths.data_dir()).unwrap();
    d.delete_interval(&one).unwrap();
    d.commit().unwrap();
    let text = std::fs::read_to_string(&tags_file).unwrap();
    assert_eq!(text, "{\n  \"shared\":{\"count\":1}\n}", "a tag at zero is dropped");
    assert_eq!(db.stored(), vec![two]);
}

#[test]
fn open_and_repair_rebuilds_a_missing_tags_data() {
    let db = TempDb::new();
    db.store(&[&iv(mar3(8, 0), mar3(9, 0), &["x", "y"]), &iv(mar3(9, 0), mar3(10, 0), &["x"])]);

    let (d, notice, error) = Database::open_and_repair(db.paths.data_dir()).unwrap();
    assert_eq!(notice, "Tags database does not exist. Recreating from interval data...\n");
    assert_eq!(error, None);
    assert_eq!(d.tag_names(), vec!["x", "y"]);
    let text = std::fs::read_to_string(db.data_file("tags.data")).unwrap();
    assert_eq!(text, "{\n  \"x\":{\"count\":2},\n  \"y\":{\"count\":1}\n}");

    // a broken one is rebuilt too, and the parse error reported
    std::fs::write(db.data_file("tags.data"), "not json").unwrap();
    let (d, notice, error) = Database::open_and_repair(db.paths.data_dir()).unwrap();
    assert_eq!(notice, "Recreating from interval data...\n");
    assert!(error.unwrap().starts_with("Error parsing tags database"));
    assert_eq!(d.tag_names(), vec!["x", "y"]);

    // an intact one is left alone
    let (_, notice, error) = Database::open_and_repair(db.paths.data_dir()).unwrap();
    assert_eq!((notice.as_str(), error), ("", None));
}

#[test]
fn modify_moves_an_interval_to_another_month_and_removes_the_empty_file() {
    let db = TempDb::new();
    let from = iv(mar3(8, 0), mar3(9, 0), &["moved"]);
    db.store(&[&from]);
    let to = iv(make_local(2025, 4, 1, 8, 0, 0), make_local(2025, 4, 1, 9, 0, 0), &["moved"]);

    let mut d = Database::open(db.paths.data_dir()).unwrap();
    d.modify_interval(&from, &to).unwrap();
    d.commit().unwrap();
    assert_eq!(db.read("2025-03.data"), None);
    assert_eq!(db.read("2025-04.data").unwrap(), format!("{}\n", to.serialize()));
}

#[test]
fn errors_leave_the_files_unchanged() {
    let db = TempDb::new();
    let stored = iv(mar3(8, 0), mar3(9, 0), &["a"]);
    db.store(&[&stored]);
    let before = db.read("2025-03.data");

    let mut d = Database::open(db.paths.data_dir()).unwrap();
    let missing = iv(mar3(10, 0), mar3(11, 0), &["a"]);
    assert!(d.delete_interval(&missing).unwrap_err().contains("Could not find the entry"));
    assert!(d.add_interval(&iv(mar3(9, 0), mar3(8, 0), &[])).unwrap_err().contains("ends before it starts"));
    d.commit().unwrap();
    assert_eq!(db.read("2025-03.data"), before);
}

#[test]
fn a_missing_data_directory_is_an_empty_database() {
    let db = TempDb::new();
    let mut d = Database::open(db.root.join("nowhere")).unwrap();
    assert!(d.is_empty().unwrap());
    assert_eq!(d.latest().unwrap(), None);
}
