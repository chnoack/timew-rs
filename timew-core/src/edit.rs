//! Changing entries, and undoing that: the editing functions of
//! `timew-tui` (start, stop, modify, delete). They open the configuration and the
//! database like the command line program does and save right away. Each
//! returns the changes it made, which [`undo_change`] can revert.

use crate::session::{Change, Session, flatten};
use crate::{database, datetime, interval, paths, range, rules, validate};

/// Replace the stored interval `from` with `to`, the way `timew modify`
/// does: an overlap with another interval is refused, or with `adjust`
/// resolved like `:adjust` (the other intervals are shortened, split or
/// deleted). The tag counts are kept up to date. An empty `from`
/// (`Interval::default()`) adds `to` as a new interval, like `timew track`.
///
/// Returns how many other intervals were adjusted, and every change made
/// (including those to adjusted intervals), which [`undo_change`] can
/// revert. Used by `timew-tui` to edit entries.
pub fn modify_interval(
    paths: &paths::Paths,
    from: &interval::Interval,
    to: &interval::Interval,
    adjust: bool,
) -> Result<(usize, Vec<Change>), String> {
    if from == to {
        return Ok((0, Vec::new()));
    }
    let now = datetime::now();
    if to.range.is_ended() && to.range.start >= to.range.end {
        return Err("The end must be after the start.".to_string());
    }
    if to.range.is_open() && to.range.start > now {
        return Err("A running entry cannot start in the future.".to_string());
    }
    let mut s = open_session(paths, now)?;
    if !from.is_empty() {
        if !s.db.intervals()?.contains(from) {
            return Err("The entry was changed by another program. Press r to reload.".to_string());
        }
        s.delete(from)?;
    }
    let overlapping = s.tracked_in(&to.range, &[])?.len();
    validate::auto_adjust(&mut s, adjust, to)?;
    s.add(to)?;
    s.db.commit()?;
    Ok((overlapping, s.changes))
}

/// The current time cut off to the full minute. `timew-tui` shows times
/// to the minute, so the entries it starts and stops have no seconds;
/// otherwise two entries that look seamless could have a gap of a few
/// seconds between them.
pub fn this_minute() -> range::Epoch {
    let now = datetime::now();
    now - now.rem_euclid(60)
}

/// Start tracking now (to the minute), with `tags` and `annotation`, like
/// `timew start`. Refused if an entry is already running. Returns the new
/// entry.
pub fn start_interval(
    paths: &paths::Paths,
    tags: &[String],
    annotation: Option<&str>,
) -> Result<(interval::Interval, Vec<Change>), String> {
    start_interval_at(paths, this_minute(), false, tags, annotation)
}

/// Start tracking at `start` (not in the future), with `tags` and
/// `annotation`. A running entry is stopped at `start` first if
/// `stop_running`, else it is refused. Both happen as one change, which
/// [`undo_change`] reverts as a whole. Returns the new entry.
pub fn start_interval_at(
    paths: &paths::Paths,
    start: range::Epoch,
    stop_running: bool,
    tags: &[String],
    annotation: Option<&str>,
) -> Result<(interval::Interval, Vec<Change>), String> {
    let now = datetime::now();
    if start > now {
        return Err("A running entry cannot start in the future.".to_string());
    }
    let mut s = open_session(paths, now)?;
    if let Some(running) = s.db.latest()?.filter(|l| l.is_open()) {
        if !stop_running {
            return Err("An entry is already running.".to_string());
        }
        stop(&mut s, &running, start)?;
    }
    let mut interval = interval::Interval::new(range::Range::new(start, 0));
    for tag in tags {
        interval.add_tag(tag.clone());
    }
    interval.annotation = annotation.map(str::trim).filter(|a| !a.is_empty()).map(str::to_string);
    // A running entry has no end, so it would overlap everything stored
    // after its start (entries entered in advance, or still going on).
    let later = s.tracked_in(&interval.range, &[])?;
    if let Some(first) = later.first() {
        let when = datetime::format_local_iso(first.interval.range.start).replace('T', " ");
        let when = &when[..16];
        let tags = if first.interval.tags.is_empty() {
            String::new()
        } else {
            format!(" ({})", first.interval.tags.join(", "))
        };
        let after = if start == now - now.rem_euclid(60) { "now" } else { "its start" };
        let what = match later.len() {
            1 => format!("an entry after {after}: {when}{tags}"),
            n => format!("{n} entries after {after}, the first {when}{tags}"),
        };
        return Err(format!("A running entry would overlap {what}."));
    }
    validate::auto_adjust(&mut s, false, &interval)?;
    s.add(&interval)?;
    s.db.commit()?;
    Ok((interval, s.changes))
}

/// Stop the running entry now (to the minute), like `timew stop`:
/// excluded time inside it (configured exclusions) is cut out. Returns the
/// entry as it was before.
pub fn stop_interval(paths: &paths::Paths) -> Result<(interval::Interval, Vec<Change>), String> {
    let mut s = open_session(paths, datetime::now())?;
    let running = match s.db.latest()? {
        Some(l) if l.is_open() => l,
        _ => return Err("No entry is running.".to_string()),
    };
    stop(&mut s, &running, this_minute())?;
    s.db.commit()?;
    Ok((running, s.changes))
}

/// End the running entry `running` at `end` (not committed).
fn stop(s: &mut Session, running: &interval::Interval, end: range::Epoch) -> Result<(), String> {
    if running.range.start > datetime::now() {
        return Err("The running entry starts in the future; it can't be stopped yet.".to_string());
    }
    if running.range.start >= end {
        return Err("The running entry started less than a minute ago; it can't be stopped yet.".to_string());
    }
    let mut stopped = running.clone();
    stopped.range.end = end;
    s.delete(running)?;
    validate::auto_adjust(s, false, &stopped)?;
    let exclusions = s.exclusions(&stopped.range)?;
    for piece in flatten(&stopped, &exclusions, end) {
        s.add(&piece)?;
    }
    Ok(())
}

/// Delete the stored interval `interval`, like `timew delete`.
pub fn delete_interval(paths: &paths::Paths, interval: &interval::Interval) -> Result<Vec<Change>, String> {
    let mut s = open_session(paths, datetime::now())?;
    if !s.db.intervals()?.contains(interval) {
        return Err("The entry was changed by another program. Press r to reload.".to_string());
    }
    s.delete(interval)?;
    s.db.commit()?;
    Ok(s.changes)
}

/// The stored entry right before `interval`: the one with the latest start
/// before it that ends no later than `interval` starts.
pub fn previous_interval(
    db: &mut database::Database,
    interval: &interval::Interval,
) -> Result<Option<interval::Interval>, String> {
    Ok(db
        .intervals()?
        .iter()
        .filter(|i| {
            i.range.start < interval.range.start
                && i.range.is_ended()
                && i.range.end <= interval.range.start
                && *i != interval
        })
        .max_by_key(|i| i.range.start)
        .cloned())
}

/// Delete `interval` and extend the entry before it (see
/// [`previous_interval`]) to its end, so that its time goes to the previous
/// entry. If `interval` is still running, the previous entry runs on in its
/// place. Returns the extended entry.
pub fn delete_extending_previous(
    paths: &paths::Paths,
    interval: &interval::Interval,
) -> Result<(interval::Interval, Vec<Change>), String> {
    let mut s = open_session(paths, datetime::now())?;
    if !s.db.intervals()?.contains(interval) {
        return Err("The entry was changed by another program. Press r to reload.".to_string());
    }
    let Some(previous) = previous_interval(&mut s.db, interval)? else {
        return Err("There is no entry before it.".to_string());
    };
    let mut extended = previous.clone();
    extended.range.end = interval.range.end;
    s.delete(interval)?;
    s.delete(&previous)?;
    validate::auto_adjust(&mut s, false, &extended)?;
    s.add(&extended)?;
    s.db.commit()?;
    Ok((extended, s.changes))
}

/// Revert the changes made by [`modify_interval`], [`start_interval`],
/// [`stop_interval`], [`delete_interval`] or [`delete_extending_previous`]. Only if the intervals
/// they left behind are still stored unchanged, and the restored intervals
/// don't overlap anything added since; otherwise nothing is changed.
pub fn undo_change(paths: &paths::Paths, changes: &[Change]) -> Result<(), String> {
    let mut s = open_session(paths, datetime::now())?;
    for change in changes.iter().rev() {
        s.db.modify_interval(&change.after, &change.before)
            .map_err(|_| "The entry was changed by another program since.".to_string())?;
    }
    let stored = s.db.intervals()?;
    for restored in changes.iter().map(|c| &c.before).filter(|b| !b.is_empty() && stored.contains(b)) {
        if stored.iter().any(|other| other != restored && other.range.intersects(&restored.range)) {
            return Err("It would overlap an entry added since.".to_string());
        }
    }
    s.db.commit()
}

fn open_session(paths: &paths::Paths, now: range::Epoch) -> Result<Session, String> {
    let config = paths.config_file();
    let mut rules = if config.exists() { rules::Rules::load(&config)? } else { rules::Rules::default() };
    rules.set("verbose", "off");
    let (db, _, _) = database::Database::open_and_repair(paths.data_dir())?;
    Ok(Session::new(rules, db, paths.clone(), now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datetime::make_local;
    use crate::interval::{Interval, format_iso};
    use crate::range::Range;

    #[test]
    fn edits_an_entry_written_differently_in_the_wrong_file() {
        let root = std::env::temp_dir().join(format!("timew-core-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let (start, end) = (make_local(2026, 11, 2, 9, 0, 0), make_local(2026, 11, 2, 10, 0, 0));
        // November entry, in the October file, tags unsorted and unquoted
        let line = format!("inc {}  -  {} # zeta client-a\n", format_iso(start), format_iso(end));
        std::fs::write(root.join("data/2026-10.data"), &line).unwrap();
        let paths = paths::Paths { config_dir: root.clone(), db_dir: root.clone() };

        let mut from = Interval::new(Range::new(start, end));
        from.add_tag("zeta");
        from.add_tag("client-a");
        let mut to = from.clone();
        to.range.end = end + 1800;
        let (_, changes) = modify_interval(&paths, &from, &to, false).unwrap();
        assert!(!root.join("data/2026-10.data").exists(), "the old file had only this entry");
        let nov = std::fs::read_to_string(root.join("data/2026-11.data")).unwrap();
        assert_eq!(nov, format!("inc {} - {} # \"client-a\" zeta\n", format_iso(start), format_iso(end + 1800)));

        undo_change(&paths, &changes).unwrap();
        let nov = std::fs::read_to_string(root.join("data/2026-11.data")).unwrap();
        assert_eq!(nov, format!("inc {} - {} # \"client-a\" zeta\n", format_iso(start), format_iso(end)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn start_and_stop_with_undo() {
        let root = std::env::temp_dir().join(format!("timew-core-startstop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let paths = paths::Paths { config_dir: root.clone(), db_dir: root.clone() };
        let stored = || {
            let mut db = database::Database::open(root.join("data")).unwrap();
            db.intervals().unwrap().to_vec()
        };

        assert!(stop_interval(&paths).unwrap_err().contains("No entry is running"));
        let (started, start_changes) = start_interval(&paths, &["b".into(), "a".into()], Some("  first  ")).unwrap();
        assert!(started.is_open());
        assert_eq!(started.range.start % 60, 0, "on the full minute");
        assert_eq!(started.tags, vec!["a", "b"]);
        assert_eq!(started.annotation.as_deref(), Some("first"));
        assert_eq!(stored(), vec![started.clone()]);
        assert!(start_interval(&paths, &[], None).unwrap_err().contains("already running"));
        if this_minute() == started.range.start {
            assert!(stop_interval(&paths).unwrap_err().contains("less than a minute"));
        }
        undo_change(&paths, &start_changes).unwrap();
        assert!(stored().is_empty());

        // started five minutes ago, stopped now
        let five_ago = this_minute() - 300;
        let (started, start_changes) = start_interval_at(&paths, five_ago, false, &["a".into()], None).unwrap();
        assert_eq!(started.range.start, five_ago);
        let (before, stop_changes) = stop_interval(&paths).unwrap();
        assert_eq!(before, started);
        let now = stored();
        assert_eq!(now.len(), 1);
        assert!(now[0].is_ended() && now[0].range.start == started.range.start);
        assert_eq!(now[0].range.end % 60, 0, "stopped on the full minute");

        undo_change(&paths, &stop_changes).unwrap();
        assert_eq!(stored(), vec![started.clone()], "running again");
        undo_change(&paths, &start_changes).unwrap();
        assert!(stored().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn start_at_stops_the_running_entry_in_one_change() {
        let root = std::env::temp_dir().join(format!("timew-core-start-at-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let paths = paths::Paths { config_dir: root.clone(), db_dir: root.clone() };
        let stored = || database::Database::open(root.join("data")).unwrap().intervals().unwrap().to_vec();
        let now = this_minute();

        assert!(start_interval_at(&paths, now + 120, false, &[], None).unwrap_err().contains("future"));
        let (first, _) = start_interval_at(&paths, now - 600, false, &["one".into()], None).unwrap();
        assert!(start_interval_at(&paths, now, false, &[], None).unwrap_err().contains("already running"));
        let (second, changes) = start_interval_at(&paths, now, true, &["two".into()], None).unwrap();
        let all = stored();
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|i| i.has_tag("one") && i.range == range::Range::new(now - 600, now)));
        assert!(all.contains(&second) && second.range.start == now && second.is_open());
        // stopping it before its start is refused
        assert!(start_interval_at(&paths, now - 900, true, &[], None).unwrap_err().contains("less than a minute"));
        undo_change(&paths, &changes).unwrap();
        assert_eq!(stored(), vec![first], "the first one runs again, the second is gone");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn start_names_the_entries_in_the_way() {
        let root = std::env::temp_dir().join(format!("timew-core-start-later-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let paths = paths::Paths { config_dir: root.clone(), db_dir: root.clone() };
        let soon = datetime::now() + 3 * 86400;
        let line =
            |start: i64, tag: &str| format!("inc {} - {} # {tag}\n", format_iso(start), format_iso(start + 3600));
        let file = |e: i64| {
            let (y, m) = crate::interval::year_month_of(e);
            root.join(format!("data/{y:04}-{m:02}.data"))
        };
        std::fs::write(file(soon), line(soon, "planned")).unwrap();
        let err = start_interval(&paths, &[], None).unwrap_err();
        let when = &datetime::format_local_iso(soon).replace('T', " ")[..16];
        assert_eq!(err, format!("A running entry would overlap an entry after now: {when} (planned)."));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_and_undo() {
        let root = std::env::temp_dir().join(format!("timew-core-delete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let paths = paths::Paths { config_dir: root.clone(), db_dir: root.clone() };
        let start = make_local(2025, 3, 3, 8, 0, 0);
        let mut iv = Interval::new(Range::new(start, start + 3600));
        iv.add_tag("gone");
        std::fs::write(root.join("data/2025-03.data"), format!("{}\n", iv.serialize())).unwrap();
        let changes = delete_interval(&paths, &iv).unwrap();
        assert!(!root.join("data/2025-03.data").exists());
        assert!(delete_interval(&paths, &iv).unwrap_err().contains("changed by another program"));
        undo_change(&paths, &changes).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("data/2025-03.data")).unwrap(), format!("{}\n", iv.serialize()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn modify_from_nothing_adds_an_entry() {
        let root = std::env::temp_dir().join(format!("timew-core-add-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let paths = paths::Paths { config_dir: root.clone(), db_dir: root.clone() };
        let start = make_local(2025, 3, 3, 8, 0, 0);
        let mut first = Interval::new(Range::new(start, start + 3600));
        first.add_tag("first");
        std::fs::write(root.join("data/2025-03.data"), format!("{}\n", first.serialize())).unwrap();
        let mut added = Interval::new(Range::new(start + 3600, start + 5400));
        added.add_tag("added");
        let (adjusted, changes) = modify_interval(&paths, &Interval::default(), &added, false).unwrap();
        assert_eq!(adjusted, 0);
        let file = root.join("data/2025-03.data");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{}\n{}\n", first.serialize(), added.serialize()));
        // an overlap is refused as with any edit
        let overlapping = Interval::new(Range::new(start + 1800, start + 2700));
        assert!(modify_interval(&paths, &Interval::default(), &overlapping, false).is_err());
        undo_change(&paths, &changes).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{}\n", first.serialize()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_extending_the_previous_entry() {
        let root = std::env::temp_dir().join(format!("timew-core-delete-extend-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let paths = paths::Paths { config_dir: root.clone(), db_dir: root.clone() };
        let at = |h: i64, m: i64| make_local(2025, 3, 3, h, m, 0);
        let iv = |s: i64, e: i64, tag: &str| {
            let mut i = Interval::new(Range::new(s, e));
            i.add_tag(tag);
            i
        };
        // a 08:00-09:00, gap, b 09:30-10:00, c 10:00-11:00
        let (a, b, c) = (iv(at(8, 0), at(9, 0), "a"), iv(at(9, 30), at(10, 0), "b"), iv(at(10, 0), at(11, 0), "c"));
        let file = root.join("data/2025-03.data");
        std::fs::write(&file, format!("{}\n{}\n{}\n", a.serialize(), b.serialize(), c.serialize())).unwrap();
        let mut db = database::Database::open(root.join("data")).unwrap();
        assert_eq!(previous_interval(&mut db, &b).unwrap(), Some(a.clone()));
        assert_eq!(previous_interval(&mut db, &c).unwrap(), Some(b.clone()));
        assert_eq!(previous_interval(&mut db, &a).unwrap(), None);

        // deleting c gives its hour to b
        let (extended, changes) = delete_extending_previous(&paths, &c).unwrap();
        assert_eq!(extended, iv(at(9, 30), at(11, 0), "b"));
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, format!("{}\n{}\n", a.serialize(), extended.serialize()));
        undo_change(&paths, &changes).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("{}\n{}\n{}\n", a.serialize(), b.serialize(), c.serialize())
        );
        assert!(delete_extending_previous(&paths, &a).unwrap_err().contains("no entry before"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
