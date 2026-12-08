//! A first start in an empty place, and changing the configuration file
//! afterwards, as `timew-cli config` does.

mod common;

use std::fs;

use common::TempDb;
use timew_core::paths::Paths;
use timew_core::rules::{self, Rules, Unset};

#[test]
fn initialize_asks_once_then_creates_everything() {
    let db = TempDb::new();
    let paths = Paths { config_dir: db.root.join("config"), db_dir: db.root.join("db") };

    // declined: nothing is created
    assert!(paths.initialize(&mut |_| false).unwrap_err().contains("aborted"));
    assert!(!paths.config_dir.exists() && !paths.db_dir.exists());

    let mut asked = Vec::new();
    let new = paths
        .initialize(&mut |q| {
            asked.push(q.to_string());
            true
        })
        .unwrap();
    assert!(new, "the database is new");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("Create new config") && asked[0].contains("Create new database"), "{}", asked[0]);
    assert!(paths.data_dir().is_dir() && paths.extensions_dir().is_dir());
    assert_eq!(fs::read_to_string(paths.config_file()).unwrap(), rules::NEW_FILE);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&paths.config_dir), 0o700);
        assert_eq!(mode(&paths.config_file()), 0o600);
    }

    // the second time there is nothing to ask, and the database exists
    let new = paths.initialize(&mut |q| panic!("asked: {q}")).unwrap();
    assert!(!new);
    let rules = Rules::load(&paths.config_file()).unwrap();
    assert!(rules.get_bool("reports.summary.ids", false));
}

#[test]
fn set_and_unset_settings_in_the_configuration_file() {
    let db = TempDb::new();
    db.config("# my settings\nverbose = on   # chatty\n");
    let file = db.paths.config_file();
    let rules = || Rules::load(&file).unwrap();

    // a new setting is appended, after confirmation
    let change = rules::set_config_variable(&rules(), "reports.day.hours", "auto", &mut |_| true).unwrap().unwrap();
    assert_eq!((change.before.as_str(), change.after.as_str()), ("", "reports.day.hours = auto"));
    // an existing one is replaced in place
    rules::set_config_variable(&rules(), "verbose", "off", &mut |_| true).unwrap().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "# my settings\nverbose = off\nreports.day.hours = auto\n");
    assert!(!rules().get_bool("verbose", true));

    // the same value again, or a declined change, writes nothing
    assert_eq!(rules::set_config_variable(&rules(), "verbose", "off", &mut |_| panic!()).unwrap(), None);
    assert_eq!(rules::set_config_variable(&rules(), "verbose", "on", &mut |_| false).unwrap(), None);

    assert!(matches!(rules::unset_config_variable(&rules(), "verbose", &mut |_| true).unwrap(), Unset::Removed(_)));
    assert_eq!(rules::unset_config_variable(&rules(), "verbose", &mut |_| true).unwrap(), Unset::NotFound);
    assert_eq!(fs::read_to_string(&file).unwrap(), "# my settings\nreports.day.hours = auto\n");
}
