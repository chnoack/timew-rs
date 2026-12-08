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
