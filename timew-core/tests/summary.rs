//! From data files on disk to summary rows and CSV, the way `timew-cli
//! summary` and the `timew-tui` export use them.

mod common;

use common::{TempDb, iv, mar3};
use timew_core::database::Database;
use timew_core::datetime::make_local;
use timew_core::range::Range;
use timew_core::rules::Rules;
use timew_core::summary::{self, CsvFormat};

/// 2025-03-03 (Monday) and 2025-03-04: work across midnight, a break that
/// doesn't count, an annotated entry.
fn two_days(db: &TempDb) -> Range {
    let mut annotated = iv(mar3(8, 0), mar3(10, 30), &["client-a", "work"]);
    annotated.annotation = Some("planning, \"phase 2\"".into());
    let lunch = iv(mar3(12, 0), mar3(12, 45), &["_break"]);
    let late = iv(mar3(22, 0), make_local(2025, 3, 4, 1, 0, 0), &["ops"]);
    db.store(&[&annotated, &lunch, &late]);
    Range::new(mar3(0, 0), make_local(2025, 3, 5, 0, 0, 0))
}

#[test]
fn rows_per_day_with_totals_from_the_stored_data() {
    let db = TempDb::new();
    let range = two_days(&db);
    let mut d = Database::open(db.paths.data_dir()).unwrap();
    let tracked = d.tracked_in_range(&range).unwrap();
    let s = summary::build_at(&range, &tracked, make_local(2025, 3, 10, 0, 0, 0));

    let cells: Vec<(&str, &str, &str, &str, &str, &str, bool)> = s
        .rows
        .iter()
        .map(|r| {
            (
                r.date.as_deref().unwrap_or(""),
                r.id.as_str(),
                r.tags.as_str(),
                r.start.as_str(),
                r.end.as_str(),
                r.total.as_str(),
                r.counted,
            )
        })
        .collect();
    assert_eq!(
        cells,
        vec![
            ("2025-03-03", "@3", "client-a, work", "8:00:00", "10:30:00", "", true),
            ("", "@2", "_break", "12:00:00", "12:45:00", "", false),
            ("", "@1", "ops", "22:00:00", "0:00:00", "4:30:00", true),
            ("2025-03-04", "@1", "ops", "0:00:00", "1:00:00", "1:00:00", true),
        ]
    );
    assert_eq!(s.rows[0].week.as_deref(), Some("W10"));
    assert_eq!(s.grand_total, (2 * 3600 + 1800) + 3 * 3600, "the break is not counted");
    // both rows of the midnight-crossing entry point to the same interval
    assert_eq!(s.rows[2].source, s.rows[3].source);
}

#[test]
fn csv_with_the_separators_from_the_configuration() {
    let db = TempDb::new();
    let range = two_days(&db);
    db.config("export.csv.separator = ;\nexport.csv.decimal = ,\n");
    let rules = Rules::load(&db.paths.config_file()).unwrap();
    let format = CsvFormat::from_settings(|k| rules.get(k)).unwrap();
    assert_eq!(format, CsvFormat { separator: ';', decimal: ',', bom: false });

    let mut d = Database::open(db.paths.data_dir()).unwrap();
    let tracked = d.tracked_in_range(&range).unwrap();
    let csv = summary::to_csv(&summary::build_at(&range, &tracked, make_local(2025, 3, 10, 0, 0, 0)), format);
    assert_eq!(
        csv,
        "Wk;Date;Day;Tags;Start;End;Time;Total;Annotation\n\
         W10;2025-03-03;Mon;client-a, work;8:00;10:30;2:30;;\"planning, \"\"phase 2\"\"\"\n\
         W10;2025-03-03;Mon;_break;12:00;12:45;0:45;;\n\
         W10;2025-03-03;Mon;ops;22:00;0:00;2:00;4,50;\n\
         W10;2025-03-04;Tue;ops;0:00;1:00;1:00;1,00;\n"
    );
}

#[test]
fn an_invalid_csv_setting_is_an_error() {
    let db = TempDb::new();
    db.config("export.csv.separator = ;;\n");
    let rules = Rules::load(&db.paths.config_file()).unwrap();
    let err = CsvFormat::from_settings(|k| rules.get(k)).unwrap_err();
    assert!(err.contains("export.csv.separator"), "{err}");
}
