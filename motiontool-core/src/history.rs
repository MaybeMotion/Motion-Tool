//! The history and undo engine.
//!
//! Every change MotionTool makes goes through [`Engine::apply`], which first
//! reads and records what is there now (the value, or that there was none,
//! and which registry keys it had to create), saves that to `history.toml`,
//! and only then changes anything. If one step fails, the steps already done
//! are put back and nothing is recorded. [`Engine::undo`] puts recorded
//! entries back newest-first, refusing to undo an older entry underneath a
//! newer one that touched the same setting (that would silently clobber the
//! newer change) unless both are selected.
//!
//! Dry runs compute the same before → after diff and change nothing.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::system::{key_ancestors, Hive, Knob, RegValue, StartType, System};
use crate::{paths, Error, Result};

/// One primitive change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    RegSet {
        hive: Hive,
        key: String,
        name: String,
        value: RegValue,
    },
    RegDelete {
        hive: Hive,
        key: String,
        name: String,
    },
    ServiceStart {
        service: String,
        start: StartType,
    },
    /// A scheduled task, by full path (`\Microsoft\Windows\Autochk\Proxy`).
    TaskEnabled {
        path: String,
        enabled: bool,
    },
    /// Power, boot, feature, power plan or DNS setting (see [`Knob`]).
    Setting {
        knob: Knob,
        value: String,
    },
    /// Where every desktop icon sits, plus the view flags: a
    /// [`crate::desktop::Snapshot`] as JSON. Only positions in the desktop view
    /// change; no file is touched.
    DesktopLayout {
        snapshot: String,
    },
}

impl Action {
    /// What it touches, normalised so two actions on the same thing compare equal.
    pub fn target(&self) -> String {
        match self {
            Action::RegSet {
                hive, key, name, ..
            }
            | Action::RegDelete { hive, key, name } => {
                format!("{}\\{}\\{}", hive.short(), key.trim_matches('\\'), name)
                    .to_ascii_lowercase()
            }
            Action::ServiceStart { service, .. } => {
                format!("service:{}", service.to_ascii_lowercase())
            }
            Action::TaskEnabled { path, .. } => format!("task:{}", path.to_ascii_lowercase()),
            Action::Setting { knob, .. } => knob.target(),
            Action::DesktopLayout { .. } => "desktop:layout".into(),
        }
    }

    /// Readable name for diffs: `HKCU\Software\…\Name` or `Service "DiagTrack"`.
    pub fn label(&self) -> String {
        match self {
            Action::RegSet {
                hive, key, name, ..
            }
            | Action::RegDelete { hive, key, name } => {
                let n = if name.is_empty() { "(Default)" } else { name };
                format!("{}\\{}  ›  {}", hive.short(), key.trim_matches('\\'), n)
            }
            Action::ServiceStart { service, .. } => format!("Service {service} (start type)"),
            Action::TaskEnabled { path, .. } => format!("Scheduled task {path}"),
            Action::Setting { knob, .. } => knob.label(),
            Action::DesktopLayout { .. } => "Desktop icon layout".into(),
        }
    }

    pub fn needs_admin(&self) -> bool {
        match self {
            Action::RegSet { hive, .. } | Action::RegDelete { hive, .. } => hive.needs_admin(),
            Action::ServiceStart { .. } | Action::TaskEnabled { .. } => true,
            Action::Setting { knob, .. } => knob.needs_admin(),
            Action::DesktopLayout { .. } => false,
        }
    }
}

/// What was there before a change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Before {
    Reg {
        /// None: the value didn't exist (undo deletes it).
        value: Option<RegValue>,
        /// The top-most key MotionTool had to create (undo removes it again if it's empty).
        created_key: Option<String>,
    },
    Service {
        start: StartType,
    },
    Task {
        enabled: bool,
    },
    Setting {
        value: String,
    },
    Desktop {
        snapshot: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub action: Action,
    pub before: Before,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    /// Local time, RFC 3339.
    pub time: String,
    /// "Disable telemetry", "Apply preset: Max FPS"…
    pub title: String,
    /// Where it came from: "tweak:disable-telemetry", "selftest", "cli"…
    pub source: String,
    pub changes: Vec<Change>,
    /// Set when undone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted_at: Option<String>,
    /// True while it's being applied; still true after a crash mid-apply
    /// (the entry is then shown as interrupted and can be undone).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    /// Restore point made just before, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_point: Option<String>,
}

impl Entry {
    pub fn is_active(&self) -> bool {
        self.reverted_at.is_none()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub next_id: u64,
    #[serde(default, rename = "entry")]
    pub entries: Vec<Entry>,
}

/// One line of a before → after preview.
#[derive(Clone, Debug, PartialEq)]
pub struct DiffLine {
    pub target: String,
    pub before: String,
    pub after: String,
    /// Already as wanted: nothing will change.
    pub unchanged: bool,
    /// Extra information (skipped, changed by something else…).
    pub note: Option<String>,
    pub needs_admin: bool,
}

#[derive(Debug, Default)]
pub struct ApplyOutcome {
    /// None when nothing needed changing (or for a dry run).
    pub entry_id: Option<u64>,
    pub diff: Vec<DiffLine>,
    pub changed: usize,
}

#[derive(Debug, Default)]
pub struct UndoOutcome {
    pub reverted: Vec<u64>,
    pub diff: Vec<DiffLine>,
    pub warnings: Vec<String>,
    pub failures: Vec<String>,
}

pub struct Engine<'a> {
    sys: &'a dyn System,
    path: PathBuf,
}

fn show_reg(v: &Option<RegValue>) -> String {
    v.as_ref()
        .map_or_else(|| "(not set)".to_string(), |v| v.to_string())
}

/// A desktop layout in a few words ("42 icons, auto arrange on").
fn describe_layout(snapshot: &str) -> String {
    crate::desktop::Snapshot::parse(snapshot).map(|s| s.describe()).unwrap_or_else(|_| "(unreadable layout)".into())
}

/// Whether the desktop now (`now`) already has the layout `wanted`.
fn layout_matches(wanted: &str, now: &str) -> bool {
    match (crate::desktop::Snapshot::parse(wanted), crate::desktop::Snapshot::parse(now)) {
        (Ok(w), Ok(n)) => w.matches(&n),
        _ => false,
    }
}

fn on_off(enabled: bool) -> &'static str {
    if enabled {
        "Enabled"
    } else {
        "Disabled"
    }
}

fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

impl<'a> Engine<'a> {
    pub fn new(sys: &'a dyn System, path: PathBuf) -> Self {
        Self { sys, path }
    }

    /// The system this engine changes.
    pub fn system(&self) -> &'a dyn System {
        self.sys
    }

    /// The engine on the real history file.
    pub fn standard(sys: &'a dyn System) -> Self {
        Self::new(sys, paths::history_file())
    }

    pub fn load(&self) -> Result<History> {
        match paths::read_text(&self.path) {
            Ok(text) => toml::from_str(&text).map_err(|e| Error::Parse {
                file: self.path.display().to_string(),
                msg: e.to_string(),
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(History::default()),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, h: &History) -> Result<()> {
        let body = toml::to_string(h).map_err(|e| Error::Other(e.to_string()))?;
        let text = format!("# MotionTool change history: what each change replaced, so it can be undone.\n# Edit with care.\n\n{body}");
        paths::write_atomic(&self.path, text.as_bytes())?;
        Ok(())
    }

    /// Reads what is there now for one action.
    fn read_before(&self, a: &Action) -> Result<Option<Before>> {
        Ok(match a {
            Action::RegSet {
                hive, key, name, ..
            }
            | Action::RegDelete { hive, key, name } => {
                let value = self.sys.get_value(*hive, key, name)?;
                let mut created_key = None;
                if matches!(a, Action::RegSet { .. }) {
                    for anc in key_ancestors(key) {
                        if !self.sys.key_exists(*hive, &anc)? {
                            created_key = Some(anc);
                            break;
                        }
                    }
                }
                Some(Before::Reg { value, created_key })
            }
            Action::ServiceStart { service, .. } => self
                .sys
                .service_start(service)?
                .map(|start| Before::Service { start }),
            Action::TaskEnabled { path, .. } => self
                .sys
                .task_enabled(path)?
                .map(|enabled| Before::Task { enabled }),
            Action::Setting { knob, .. } => self
                .sys
                .setting(knob)?
                .map(|value| Before::Setting { value }),
            Action::DesktopLayout { .. } => self
                .sys
                .desktop_layout()?
                .map(|snapshot| Before::Desktop { snapshot }),
        })
    }

    fn line(a: &Action, before: Option<&Before>) -> DiffLine {
        let (b, after, unchanged, note) = match (a, before) {
            (Action::RegSet { value, .. }, Some(Before::Reg { value: old, .. })) => (
                show_reg(old),
                value.to_string(),
                old.as_ref() == Some(value),
                None,
            ),
            (Action::RegDelete { .. }, Some(Before::Reg { value: old, .. })) => {
                (show_reg(old), "(deleted)".into(), old.is_none(), None)
            }
            (Action::ServiceStart { start, .. }, Some(Before::Service { start: old })) => {
                (old.label().into(), start.label().into(), old == start, None)
            }
            (Action::ServiceStart { .. }, None) => (
                "(not on this PC)".into(),
                "-".into(),
                true,
                Some("Skipped: this service isn't installed".to_string()),
            ),
            (Action::TaskEnabled { enabled, .. }, Some(Before::Task { enabled: old })) => (
                on_off(*old).into(),
                on_off(*enabled).into(),
                old == enabled,
                None,
            ),
            (Action::TaskEnabled { .. }, None) => (
                "(not on this PC)".into(),
                "-".into(),
                true,
                Some("Skipped: this task isn't on this version of Windows".to_string()),
            ),
            (Action::Setting { knob, value }, Some(Before::Setting { value: old })) => (
                knob.show(old),
                knob.show(value),
                knob.matches(old, value),
                None,
            ),
            (Action::Setting { .. }, None) => (
                "(not on this PC)".into(),
                "-".into(),
                true,
                Some("Skipped: this PC doesn't have this setting".to_string()),
            ),
            (Action::DesktopLayout { snapshot }, Some(Before::Desktop { snapshot: old })) => (
                describe_layout(old),
                describe_layout(snapshot),
                layout_matches(snapshot, old),
                None,
            ),
            (Action::DesktopLayout { .. }, None) => (
                "(no desktop)".into(),
                "-".into(),
                true,
                Some("Skipped: the desktop isn't reachable".to_string()),
            ),
            _ => ("?".into(), "?".into(), true, None),
        };
        DiffLine {
            target: a.label(),
            before: b,
            after,
            unchanged,
            note,
            needs_admin: a.needs_admin(),
        }
    }

    /// The exact before → after list for a set of actions, changing nothing.
    pub fn preview(&self, actions: &[Action]) -> Result<Vec<DiffLine>> {
        actions
            .iter()
            .map(|a| match (a, self.read_before(a)) {
                (_, Ok(b)) => Ok(Self::line(a, b.as_ref())),
                // Boot options and features can only be read as admin: still show what would be set.
                (Action::Setting { knob, value }, Err(_)) => Ok(DiffLine {
                    target: a.label(),
                    before: "(needs admin to read)".into(),
                    after: knob.show(value),
                    unchanged: false,
                    note: None,
                    needs_admin: true,
                }),
                (_, Err(e)) => Err(e),
            })
            .collect()
    }

    fn do_action(&self, a: &Action) -> Result<()> {
        match a {
            Action::RegSet {
                hive,
                key,
                name,
                value,
            } => self.sys.set_value(*hive, key, name, value),
            Action::RegDelete { hive, key, name } => self.sys.delete_value(*hive, key, name),
            Action::ServiceStart { service, start } => self.sys.set_service_start(service, *start),
            Action::TaskEnabled { path, enabled } => self.sys.set_task_enabled(path, *enabled),
            Action::Setting { knob, value } => self.sys.set_setting(knob, value),
            Action::DesktopLayout { snapshot } => self.sys.set_desktop_layout(snapshot),
        }
    }

    /// Puts one change back as it was.
    fn revert(&self, c: &Change) -> Result<()> {
        match (&c.action, &c.before) {
            (
                Action::RegSet {
                    hive, key, name, ..
                }
                | Action::RegDelete { hive, key, name },
                Before::Reg { value, created_key },
            ) => {
                match value {
                    Some(v) => self.sys.set_value(*hive, key, name, v)?,
                    None => self.sys.delete_value(*hive, key, name)?,
                }
                if let Some(top) = created_key {
                    // Remove the keys we created, deepest first, while they're empty.
                    let top_depth = key_ancestors(top).len();
                    for k in key_ancestors(key).into_iter().skip(top_depth - 1).rev() {
                        if !self.sys.delete_key_if_empty(*hive, &k)? {
                            break;
                        }
                    }
                }
                Ok(())
            }
            (Action::ServiceStart { service, .. }, Before::Service { start }) => {
                self.sys.set_service_start(service, *start)
            }
            (Action::TaskEnabled { path, .. }, Before::Task { enabled }) => {
                self.sys.set_task_enabled(path, *enabled)
            }
            (Action::Setting { knob, .. }, Before::Setting { value }) => {
                self.sys.set_setting(knob, value)
            }
            (Action::DesktopLayout { .. }, Before::Desktop { snapshot }) => {
                self.sys.set_desktop_layout(snapshot)
            }
            _ => Err(Error::Other(
                "history entry doesn't match its action".into(),
            )),
        }
    }

    /// What the system should hold right after `c` was applied, as diff text.
    fn current_matches_after(&self, c: &Change) -> Result<bool> {
        Ok(match &c.action {
            Action::RegSet {
                hive,
                key,
                name,
                value,
            } => self.sys.get_value(*hive, key, name)?.as_ref() == Some(value),
            Action::RegDelete { hive, key, name } => {
                self.sys.get_value(*hive, key, name)?.is_none()
            }
            Action::ServiceStart { service, start } => {
                self.sys.service_start(service)? == Some(*start)
            }
            Action::TaskEnabled { path, enabled } => self.sys.task_enabled(path)? == Some(*enabled),
            Action::Setting { knob, value } => self
                .sys
                .setting(knob)?
                .is_some_and(|v| knob.matches(&v, value)),
            Action::DesktopLayout { snapshot } => match self.sys.desktop_layout()? {
                Some(now) => layout_matches(snapshot, &now),
                None => false,
            },
        })
    }

    /// Records, then applies `actions` as one history entry. On failure the
    /// steps already done are undone and nothing is recorded.
    pub fn apply(
        &self,
        title: &str,
        source: &str,
        actions: &[Action],
        dry_run: bool,
    ) -> Result<ApplyOutcome> {
        let mut diff = Vec::new();
        let mut changes = Vec::new();
        for a in actions {
            let before = self.read_before(a)?;
            let line = Self::line(a, before.as_ref());
            if !line.unchanged {
                if let Some(before) = before {
                    changes.push(Change {
                        action: a.clone(),
                        before,
                    });
                }
            }
            diff.push(line);
        }
        let changed = changes.len();
        if dry_run || changes.is_empty() {
            return Ok(ApplyOutcome {
                entry_id: None,
                diff,
                changed,
            });
        }

        // Write down what we're about to replace before touching anything.
        let mut hist = self.load()?;
        let id = hist
            .next_id
            .max(hist.entries.iter().map(|e| e.id + 1).max().unwrap_or(1));
        hist.next_id = id + 1;
        hist.entries.push(Entry {
            id,
            time: now(),
            title: title.to_string(),
            source: source.to_string(),
            changes: changes.clone(),
            reverted_at: None,
            pending: true,
            restore_point: None,
        });
        self.save(&hist)?;

        for (i, c) in changes.iter().enumerate() {
            if let Err(e) = self.do_action(&c.action) {
                tracing::warn!(
                    "apply '{title}' failed at {}: {e}; rolling back",
                    c.action.label()
                );
                for done in changes[..i].iter().rev() {
                    if let Err(re) = self.revert(done) {
                        tracing::error!("rollback of {} failed: {re}", done.action.label());
                    }
                }
                hist.entries.retain(|e| e.id != id);
                self.save(&hist)?;
                return Err(e);
            }
        }
        if let Some(e) = hist.entries.iter_mut().find(|e| e.id == id) {
            e.pending = false;
        }
        self.save(&hist)?;
        tracing::info!("applied '{title}' ({changed} changes) as history #{id}");
        Ok(ApplyOutcome {
            entry_id: Some(id),
            diff,
            changed,
        })
    }

    /// Notes the restore point made for an entry.
    pub fn set_restore_point(&self, id: u64, name: &str) -> Result<()> {
        let mut hist = self.load()?;
        if let Some(e) = hist.entries.iter_mut().find(|e| e.id == id) {
            e.restore_point = Some(name.to_string());
            self.save(&hist)?;
        }
        Ok(())
    }

    /// Undoes the given entries (newest first).
    pub fn undo(&self, ids: &[u64], dry_run: bool) -> Result<UndoOutcome> {
        let mut hist = self.load()?;
        let wanted: HashSet<u64> = ids.iter().copied().collect();
        let mut out = UndoOutcome::default();

        for id in ids {
            match hist.entries.iter().find(|e| e.id == *id) {
                None => return Err(Error::Other(format!("history entry #{id} doesn't exist"))),
                Some(e) if !e.is_active() => out
                    .warnings
                    .push(format!("#{id} \"{}\" was already undone", e.title)),
                _ => {}
            }
        }

        // Undoing an older entry under a newer one that changed the same
        // setting would wipe out the newer change: ask for both instead.
        for e in hist
            .entries
            .iter()
            .filter(|e| wanted.contains(&e.id) && e.is_active())
        {
            let mine: HashSet<String> = e.changes.iter().map(|c| c.action.target()).collect();
            for newer in hist
                .entries
                .iter()
                .filter(|n| n.id > e.id && n.is_active() && !wanted.contains(&n.id))
            {
                if let Some(c) = newer
                    .changes
                    .iter()
                    .find(|c| mine.contains(&c.action.target()))
                {
                    return Err(Error::Conflict(format!(
                        "\"{}\" (#{}) changed {} again later. Undo \"{}\" (#{}) first, or select both.",
                        newer.title,
                        newer.id,
                        c.action.label(),
                        newer.title,
                        newer.id
                    )));
                }
            }
        }

        let mut order: Vec<usize> = (0..hist.entries.len())
            .filter(|&i| wanted.contains(&hist.entries[i].id) && hist.entries[i].is_active())
            .collect();
        order.sort_by_key(|&i| std::cmp::Reverse(hist.entries[i].id));

        for i in order {
            let entry = hist.entries[i].clone();
            let mut ok = true;
            for c in entry.changes.iter().rev() {
                let now_line = Self::line(&c.action, self.read_before(&c.action)?.as_ref());
                let original = match &c.before {
                    Before::Reg { value, .. } => show_reg(value),
                    Before::Service { start } => start.label().to_string(),
                    Before::Task { enabled } => on_off(*enabled).to_string(),
                    Before::Setting { value } => match &c.action {
                        Action::Setting { knob, .. } => knob.show(value),
                        _ => value.clone(),
                    },
                    Before::Desktop { snapshot } => describe_layout(snapshot),
                };
                let drifted = !self.current_matches_after(c)?;
                let note = drifted.then(|| {
                    "Changed by something else since; putting the original back anyway".to_string()
                });
                if drifted {
                    out.warnings.push(format!(
                        "{}: {}",
                        c.action.label(),
                        "changed since MotionTool set it"
                    ));
                }
                out.diff.push(DiffLine {
                    target: c.action.label(),
                    before: now_line.before.clone(),
                    after: original.clone(),
                    unchanged: now_line.before == original,
                    note,
                    needs_admin: c.action.needs_admin(),
                });
                if !dry_run {
                    if let Err(e) = self.revert(c) {
                        ok = false;
                        out.failures.push(format!("{}: {e}", c.action.label()));
                    }
                }
            }
            if !dry_run && ok {
                hist.entries[i].reverted_at = Some(now());
                hist.entries[i].pending = false;
                out.reverted.push(entry.id);
                tracing::info!("undid history #{} '{}'", entry.id, entry.title);
            }
        }
        if !dry_run {
            self.save(&hist)?;
        }
        Ok(out)
    }

    /// Undoes everything still active.
    pub fn undo_all(&self, dry_run: bool) -> Result<UndoOutcome> {
        let ids: Vec<u64> = self
            .load()?
            .entries
            .iter()
            .filter(|e| e.is_active())
            .map(|e| e.id)
            .collect();
        self.undo(&ids, dry_run)
    }

    /// Removes undone entries from the list (active ones are always kept).
    pub fn clear_undone(&self) -> Result<usize> {
        let mut hist = self.load()?;
        let before = hist.entries.len();
        hist.entries.retain(|e| e.is_active());
        let removed = before - hist.entries.len();
        if removed > 0 {
            self.save(&hist)?;
        }
        Ok(removed)
    }
}

/// A harmless change under MotionTool's own key, so the undo engine can be
/// tried before any real tweak is applied.
pub fn self_test_actions() -> Vec<Action> {
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    vec![
        Action::RegSet {
            hive: Hive::CurrentUser,
            key: r"Software\Motion\MotionTool\UndoTest".into(),
            name: "LastTest".into(),
            value: RegValue::Sz(stamp),
        },
        Action::RegSet {
            hive: Hive::CurrentUser,
            key: r"Software\Motion\MotionTool\UndoTest".into(),
            name: "Counter".into(),
            value: RegValue::Dword(1),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::MemorySystem;
    use crate::testutil::TempDir;

    fn set(key: &str, name: &str, v: u32) -> Action {
        Action::RegSet {
            hive: Hive::CurrentUser,
            key: key.into(),
            name: name.into(),
            value: RegValue::Dword(v),
        }
    }

    #[test]
    fn new_value_in_new_keys_round_trips_to_nothing() {
        let dir = TempDir::new();
        let sys = MemorySystem::new();
        sys.set_value(Hive::CurrentUser, r"Software", "Keep", &RegValue::Dword(9))
            .unwrap();
        let initial = sys.snapshot();
        let eng = Engine::new(&sys, dir.path().join("h.toml"));

        let out = eng
            .apply("t", "test", &[set(r"Software\A\B\C", "X", 1)], false)
            .unwrap();
        assert_eq!(out.changed, 1);
        assert_eq!(
            sys.get_value(Hive::CurrentUser, r"Software\A\B\C", "X")
                .unwrap(),
            Some(RegValue::Dword(1))
        );
        let h = eng.load().unwrap();
        assert_eq!(
            h.entries[0].changes[0].before,
            Before::Reg {
                value: None,
                created_key: Some(r"Software\A".into())
            }
        );

        let u = eng.undo(&[out.entry_id.unwrap()], false).unwrap();
        assert!(u.failures.is_empty());
        assert_eq!(
            sys.snapshot(),
            initial,
            "created keys must be removed again"
        );
        assert!(eng.load().unwrap().entries[0].reverted_at.is_some());
    }

    #[test]
    fn overwrite_delete_and_service_round_trip() {
        let dir = TempDir::new();
        let sys = MemorySystem::new();
        sys.set_value(
            Hive::LocalMachine,
            r"SOFTWARE\Policies\X",
            "Telemetry",
            &RegValue::Dword(3),
        )
        .unwrap();
        sys.set_value(
            Hive::CurrentUser,
            r"Software\Y",
            "Name",
            &RegValue::Sz("hello".into()),
        )
        .unwrap();
        sys.set_value(
            Hive::CurrentUser,
            r"Software\Y",
            "Big",
            &RegValue::Qword(u64::MAX),
        )
        .unwrap();
        sys.set_value(
            Hive::CurrentUser,
            r"Software\Y",
            "Blob",
            &RegValue::Binary(vec![0, 1, 0xfe]),
        )
        .unwrap();
        sys.add_service("DiagTrack", StartType::AutomaticDelayed);
        sys.add_task(r"\Microsoft\Windows\Autochk\Proxy", true);
        let initial = (
            sys.snapshot(),
            sys.services_snapshot(),
            sys.tasks_snapshot(),
        );
        let eng = Engine::new(&sys, dir.path().join("h.toml"));

        let actions = vec![
            Action::RegSet {
                hive: Hive::LocalMachine,
                key: r"SOFTWARE\Policies\X".into(),
                name: "Telemetry".into(),
                value: RegValue::Dword(0),
            },
            Action::RegDelete {
                hive: Hive::CurrentUser,
                key: r"Software\Y".into(),
                name: "Name".into(),
            },
            Action::RegSet {
                hive: Hive::CurrentUser,
                key: r"Software\Y".into(),
                name: "Big".into(),
                value: RegValue::Qword(1),
            },
            Action::RegSet {
                hive: Hive::CurrentUser,
                key: r"Software\Y".into(),
                name: "Blob".into(),
                value: RegValue::MultiSz(vec!["a".into()]),
            },
            Action::ServiceStart {
                service: "DiagTrack".into(),
                start: StartType::Manual,
            },
            Action::ServiceStart {
                service: "NotHere".into(),
                start: StartType::Manual,
            },
            Action::TaskEnabled {
                path: r"\Microsoft\Windows\Autochk\Proxy".into(),
                enabled: false,
            },
            Action::TaskEnabled {
                path: r"\Microsoft\Windows\Gone\Old".into(),
                enabled: false,
            },
        ];
        let out = eng.apply("mix", "test", &actions, false).unwrap();
        assert_eq!(out.changed, 6, "the missing service and task are skipped");
        assert_eq!(
            sys.task_enabled(r"\microsoft\windows\autochk\proxy")
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            sys.service_start("diagtrack").unwrap(),
            Some(StartType::Manual)
        );
        assert_eq!(
            sys.get_value(Hive::CurrentUser, r"Software\Y", "Name")
                .unwrap(),
            None
        );

        // A second engine reads the saved TOML (u64::MAX, binary) back correctly.
        let eng2 = Engine::new(&sys, dir.path().join("h.toml"));
        eng2.undo_all(false).unwrap();
        assert_eq!(
            (
                sys.snapshot(),
                sys.services_snapshot(),
                sys.tasks_snapshot()
            ),
            initial
        );
    }

    #[test]
    fn dry_run_and_no_op_change_nothing() {
        let dir = TempDir::new();
        let sys = MemorySystem::new();
        sys.set_value(Hive::CurrentUser, "K", "Same", &RegValue::Dword(1))
            .unwrap();
        let initial = sys.snapshot();
        let eng = Engine::new(&sys, dir.path().join("h.toml"));

        let out = eng
            .apply(
                "dry",
                "test",
                &[set("K", "New", 5), set("K", "Same", 1)],
                true,
            )
            .unwrap();
        assert_eq!(out.entry_id, None);
        assert_eq!(out.diff.len(), 2);
        assert!(!out.diff[0].unchanged && out.diff[0].before == "(not set)");
        assert!(out.diff[1].unchanged);
        assert_eq!(sys.snapshot(), initial);
        assert!(
            !dir.path().join("h.toml").exists(),
            "dry runs record nothing"
        );

        let out = eng
            .apply("noop", "test", &[set("K", "Same", 1)], false)
            .unwrap();
        assert_eq!(out.entry_id, None);
        assert!(eng.load().unwrap().entries.is_empty());
    }

    #[test]
    fn failure_rolls_back_and_records_nothing() {
        let dir = TempDir::new();
        let sys = MemorySystem::new();
        sys.set_value(Hive::CurrentUser, "A", "V", &RegValue::Dword(1))
            .unwrap();
        let initial = sys.snapshot();
        *sys.fail_on_key.lock().unwrap() = Some("Broken".into());
        let eng = Engine::new(&sys, dir.path().join("h.toml"));
        let r = eng.apply(
            "x",
            "test",
            &[
                set("A", "V", 2),
                set(r"A\New", "Z", 1),
                set("Broken", "W", 1),
            ],
            false,
        );
        assert!(r.is_err());
        assert_eq!(sys.snapshot(), initial);
        assert!(eng.load().unwrap().entries.is_empty());
    }

    #[test]
    fn older_entry_cannot_be_undone_under_a_newer_one() {
        let dir = TempDir::new();
        let sys = MemorySystem::new();
        sys.set_value(Hive::CurrentUser, "K", "V", &RegValue::Dword(0))
            .unwrap();
        let eng = Engine::new(&sys, dir.path().join("h.toml"));
        let a = eng
            .apply("first", "test", &[set("K", "V", 1)], false)
            .unwrap()
            .entry_id
            .unwrap();
        let b = eng
            .apply("second", "test", &[set("K", "V", 2)], false)
            .unwrap()
            .entry_id
            .unwrap();

        assert!(matches!(eng.undo(&[a], false), Err(Error::Conflict(_))));
        assert_eq!(
            sys.get_value(Hive::CurrentUser, "K", "V").unwrap(),
            Some(RegValue::Dword(2))
        );

        let u = eng.undo(&[a, b], false).unwrap();
        assert_eq!(u.reverted, vec![b, a], "newest first");
        assert_eq!(
            sys.get_value(Hive::CurrentUser, "K", "V").unwrap(),
            Some(RegValue::Dword(0))
        );
        // Undoing again only warns.
        let again = eng.undo(&[a], false).unwrap();
        assert!(again.reverted.is_empty() && !again.warnings.is_empty());
    }

    #[test]
    fn drift_is_reported_and_original_restored() {
        let dir = TempDir::new();
        let sys = MemorySystem::new();
        sys.set_value(Hive::CurrentUser, "K", "V", &RegValue::Dword(0))
            .unwrap();
        let eng = Engine::new(&sys, dir.path().join("h.toml"));
        let id = eng
            .apply("t", "test", &[set("K", "V", 1)], false)
            .unwrap()
            .entry_id
            .unwrap();
        sys.set_value(Hive::CurrentUser, "K", "V", &RegValue::Dword(7))
            .unwrap(); // someone else
        let preview = eng.undo(&[id], true).unwrap();
        assert!(preview.diff[0].note.is_some());
        assert_eq!(
            sys.get_value(Hive::CurrentUser, "K", "V").unwrap(),
            Some(RegValue::Dword(7)),
            "dry run"
        );
        let u = eng.undo(&[id], false).unwrap();
        assert_eq!(u.warnings.len(), 1);
        assert_eq!(
            sys.get_value(Hive::CurrentUser, "K", "V").unwrap(),
            Some(RegValue::Dword(0))
        );
    }

    #[test]
    fn interrupted_entry_is_still_undoable() {
        // Simulates a crash between "recorded" and "applied".
        let dir = TempDir::new();
        let sys = MemorySystem::new();
        let eng = Engine::new(&sys, dir.path().join("h.toml"));
        let id = eng
            .apply("t", "test", &[set(r"S\New", "V", 1)], false)
            .unwrap()
            .entry_id
            .unwrap();
        let mut h = eng.load().unwrap();
        h.entries[0].pending = true;
        eng.save(&h).unwrap();
        eng.undo(&[id], false).unwrap();
        assert!(sys.snapshot().is_empty());
    }
}
