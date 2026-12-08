//! The install queue.
//!
//! * Direct downloads (apps not on winget) download up to [`PARALLEL_DOWNLOADS`]
//!   at a time, in the background.
//! * Installs run one at a time (Windows installers don't like running
//!   together), taking the first app in list order that's ready.
//! * winget downloads its own installers as part of each install, so winget
//!   apps download and install in turn, with winget's progress shown.
//!
//! Everything external goes through [`Backend`], so the queue is tested with a fake.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use super::catalogue::{AppEntry, Fallback, Method};
use super::download::{self, Fetched};
use super::winget::{self, Outcome, Progress, Verb};
use crate::{Error, Result};

pub const PARALLEL_DOWNLOADS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Install,
    Upgrade,
    Uninstall,
}

impl Op {
    pub fn verb(self) -> &'static str {
        match self {
            Op::Install => "Install",
            Op::Upgrade => "Update",
            Op::Uninstall => "Uninstall",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Job {
    pub app: AppEntry,
    pub op: Op,
}

/// Where one app is in the queue.
#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Queued,
    /// Fraction done, if known.
    Downloading(Option<f32>),
    Downloaded,
    Verifying,
    Working,
    Done(String),
    Skipped(String),
    Failed(String),
    Cancelled,
}

impl Stage {
    pub fn finished(&self) -> bool {
        matches!(
            self,
            Stage::Done(_) | Stage::Skipped(_) | Stage::Failed(_) | Stage::Cancelled
        )
    }
}

/// Everything the queue needs from the outside world.
pub trait Backend: Send + Sync {
    fn winget(&self, verb: Verb, id: &str, on: &mut dyn FnMut(Progress)) -> Result<(i32, String)>;
    fn download(
        &self,
        app_id: &str,
        f: &Fallback,
        cancel: &dyn Fn() -> bool,
        on: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Fetched>;
    fn verify(&self, file: &Fetched, f: &Fallback) -> Result<()>;
    fn run_installer(&self, program: &str, args: &[String]) -> Result<i32>;
}

/// The real thing.
pub struct RealBackend;

impl Backend for RealBackend {
    fn winget(&self, verb: Verb, id: &str, on: &mut dyn FnMut(Progress)) -> Result<(i32, String)> {
        winget::run_with_progress(&winget::args(verb, id), &|| false, on)
    }
    fn download(
        &self,
        app_id: &str,
        f: &Fallback,
        cancel: &dyn Fn() -> bool,
        on: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Fetched> {
        download::fetch(app_id, f, cancel, on)
    }
    fn verify(&self, file: &Fetched, f: &Fallback) -> Result<()> {
        download::verify(file, f)
    }
    fn run_installer(&self, program: &str, args: &[String]) -> Result<i32> {
        // Installers may show UI (no CREATE_NO_WINDOW) and need no console.
        let status = std::process::Command::new(program).args(args).status()?;
        Ok(status.code().unwrap_or(-1))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub done: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub reboot_needed: bool,
    /// (app name, how it ended)
    pub lines: Vec<(String, Stage)>,
}

impl Summary {
    pub fn headline(&self, op: Op) -> String {
        let past = match op {
            Op::Install => "installed",
            Op::Upgrade => "updated",
            Op::Uninstall => "uninstalled",
        };
        let mut parts = vec![format!("{} {past}", self.done)];
        if self.skipped > 0 {
            parts.push(format!("{} skipped", self.skipped));
        }
        if self.failed > 0 {
            parts.push(format!("{} failed", self.failed));
        }
        if self.cancelled > 0 {
            parts.push(format!("{} cancelled", self.cancelled));
        }
        let mut s = parts.join(", ");
        if self.reboot_needed {
            s.push_str(". Restart to finish");
        }
        s
    }
}

/// What a dry run (and the confirm dialog) says will happen to an app.
pub fn plan_line(job: &Job) -> String {
    let a = &job.app;
    match (job.op, a.method()) {
        (Op::Install, Method::Unavailable) => "No verified download yet: skipped".into(),
        (Op::Install, Method::Winget(id)) => format!("winget install {id}"),
        (Op::Install, Method::Direct(f)) => {
            let host = super::catalogue::https_host(&f.url).unwrap_or_default();
            let check = match (&f.signer, &f.sha256) {
                (Some(s), _) => format!("signature checked ({s})"),
                (None, Some(_)) => "SHA-256 checked".into(),
                _ => "unchecked".into(),
            };
            let how = if f.silent_args.trim().is_empty()
                && f.kind == super::catalogue::InstallerKind::Exe
            {
                "installer opens its own window"
            } else {
                "silent"
            };
            format!("Download from {host}, {check}, {how}")
        }
        (Op::Upgrade, Method::Winget(id)) => format!("winget upgrade {id}"),
        (Op::Uninstall, _) => match &a.winget {
            Some(id) => format!("winget uninstall {id}"),
            None => "Not managed by winget: use the Uninstaller page".into(),
        },
        (Op::Upgrade, _) => "Not managed by winget: skipped".into(),
    }
}

type OnEvent = Arc<dyn Fn(usize, Stage) + Send + Sync>;

/// Runs the queue. `on(index, stage)` is called from several threads as each
/// app moves along. Returns when every app has finished.
pub fn run(
    jobs: &[Job],
    backend: Arc<dyn Backend>,
    dry_run: bool,
    cancel: Arc<dyn Fn() -> bool + Send + Sync>,
    on: OnEvent,
) -> Summary {
    let n = jobs.len();
    let mut stages: Vec<Stage> = vec![Stage::Queued; n];
    let set = |stages: &mut Vec<Stage>, i: usize, s: Stage| {
        on(i, s.clone());
        stages[i] = s;
    };

    // Settle the ones that won't run at all.
    for (i, j) in jobs.iter().enumerate() {
        let skip = match (j.op, j.app.method()) {
            (Op::Install, Method::Unavailable) => {
                Some("No verified download yet (needs URL)".to_string())
            }
            (Op::Upgrade, m) if !matches!(m, Method::Winget(_)) => {
                Some("Not managed by winget, so it can't be updated here".into())
            }
            (Op::Uninstall, _) if j.app.winget.is_none() => {
                Some("Not managed by winget: remove it from the Uninstaller page".into())
            }
            _ => None,
        };
        if let Some(why) = skip {
            set(&mut stages, i, Stage::Skipped(why));
        } else if dry_run {
            set(
                &mut stages,
                i,
                Stage::Done(format!("Dry run: would {}", plan_line(j))),
            );
        }
    }

    // Background downloads for direct installs.
    let direct: Vec<usize> = (0..n)
        .filter(|&i| {
            !stages[i].finished()
                && jobs[i].op == Op::Install
                && matches!(jobs[i].app.method(), Method::Direct(_))
        })
        .collect();
    let (tx, rx) = mpsc::channel::<(usize, Result<Fetched>)>();
    let next = Arc::new(AtomicUsize::new(0));
    let direct = Arc::new(direct);
    let shared_jobs: Arc<Vec<Job>> = Arc::new(jobs.to_vec());
    let mut workers = Vec::new();
    for _ in 0..PARALLEL_DOWNLOADS.min(direct.len()) {
        let (tx, next, direct, jobs, backend, cancel, on) = (
            tx.clone(),
            next.clone(),
            direct.clone(),
            shared_jobs.clone(),
            backend.clone(),
            cancel.clone(),
            on.clone(),
        );
        workers.push(std::thread::spawn(move || loop {
            let k = next.fetch_add(1, Ordering::SeqCst);
            let Some(&i) = direct.get(k) else { break };
            let app = &jobs[i].app;
            let Method::Direct(f) = app.method() else {
                continue;
            };
            let result = if cancel() {
                Err(Error::Cancelled)
            } else {
                on(i, Stage::Downloading(Some(0.0)));
                let last = Mutex::new(-1i32);
                let r = backend.download(&app.id, f, &|| cancel(), &mut |done, total| {
                    let frac = total.filter(|t| *t > 0).map(|t| done as f32 / t as f32);
                    let pct = frac.map_or(-2, |f| (f * 100.0) as i32);
                    let mut l = last.lock().unwrap();
                    if *l != pct {
                        *l = pct;
                        on(i, Stage::Downloading(frac));
                    }
                });
                if r.is_ok() {
                    on(i, Stage::Downloaded);
                }
                r
            };
            if tx.send((i, result)).is_err() {
                break;
            }
        }));
    }
    drop(tx);

    let mut fetched: Vec<Option<Result<Fetched>>> = (0..n).map(|_| None).collect();
    let mut reboot = false;

    loop {
        // Collect finished downloads without waiting.
        while let Ok((i, r)) = rx.try_recv() {
            fetched[i] = Some(r);
        }
        let pending: Vec<usize> = (0..n).filter(|&i| !stages[i].finished()).collect();
        if pending.is_empty() {
            break;
        }
        if cancel() {
            for i in pending {
                set(&mut stages, i, Stage::Cancelled);
            }
            break;
        }
        // First ready app in list order.
        let ready = pending
            .iter()
            .copied()
            .find(|&i| !direct.contains(&i) || fetched[i].is_some());
        let Some(i) = ready else {
            // Only downloads left: wait for one.
            match rx.recv() {
                Ok((i, r)) => fetched[i] = Some(r),
                Err(_) => {
                    for i in pending {
                        set(
                            &mut stages,
                            i,
                            Stage::Failed("the download stopped unexpectedly".into()),
                        );
                    }
                    break;
                }
            }
            continue;
        };
        let job = &jobs[i];
        let end = if direct.contains(&i) {
            let r = fetched[i].take().expect("ready");
            install_direct(i, job, r, backend.as_ref(), &on, &mut reboot)
        } else {
            run_winget(i, job, backend.as_ref(), &on, &mut reboot)
        };
        set(&mut stages, i, end);
    }
    for w in workers {
        let _ = w.join();
    }

    let mut s = Summary {
        reboot_needed: reboot,
        ..Default::default()
    };
    for (j, st) in jobs.iter().zip(stages) {
        match st {
            Stage::Done(_) => s.done += 1,
            Stage::Skipped(_) => s.skipped += 1,
            Stage::Cancelled => s.cancelled += 1,
            _ => s.failed += 1,
        }
        s.lines.push((j.app.name.clone(), st));
    }
    s
}

fn run_winget(
    i: usize,
    job: &Job,
    backend: &dyn Backend,
    on: &OnEvent,
    reboot: &mut bool,
) -> Stage {
    let Some(id) = job.app.winget.as_deref() else {
        return Stage::Failed("no winget id".into());
    };
    let verb = match job.op {
        Op::Install => Verb::Install,
        Op::Upgrade => Verb::Upgrade,
        Op::Uninstall => Verb::Uninstall,
    };
    on(
        i,
        if verb == Verb::Uninstall {
            Stage::Working
        } else {
            Stage::Downloading(None)
        },
    );
    let mut last = Stage::Queued;
    let result = backend.winget(verb, id, &mut |p| {
        let s = match p {
            Progress::Downloading(f) => Stage::Downloading(f),
            Progress::Verified => Stage::Verifying,
            Progress::Installing => Stage::Working,
            Progress::Message(_) => return,
        };
        let changed = match (&s, &last) {
            (Stage::Downloading(Some(a)), Stage::Downloading(Some(b))) => (a - b).abs() >= 0.01,
            _ => s != last,
        };
        if changed {
            last = s.clone();
            on(i, s);
        }
    });
    match result {
        Err(e) => Stage::Failed(format!("couldn't run winget: {e}")),
        Ok((code, out)) => match winget::explain(code, &out) {
            Outcome::Ok => Stage::Done(done_text(job.op)),
            Outcome::RebootRequired => {
                *reboot = true;
                Stage::Done(format!("{}; restart to finish", done_text(job.op)))
            }
            Outcome::AlreadyInstalled => Stage::Skipped("Already installed".into()),
            Outcome::NoUpdate => Stage::Skipped("Already up to date".into()),
            Outcome::Failed(m) => Stage::Failed(m),
        },
    }
}

fn install_direct(
    i: usize,
    job: &Job,
    fetched: Result<Fetched>,
    backend: &dyn Backend,
    on: &OnEvent,
    reboot: &mut bool,
) -> Stage {
    let Method::Direct(f) = job.app.method() else {
        return Stage::Failed("no download".into());
    };
    let file = match fetched {
        Ok(file) => file,
        Err(Error::Cancelled) => return Stage::Cancelled,
        Err(e) => return Stage::Failed(e.to_string()),
    };
    on(i, Stage::Verifying);
    if let Err(e) = backend.verify(&file, f) {
        let _ = std::fs::remove_file(&file.path);
        return Stage::Failed(e.to_string());
    }
    on(i, Stage::Working);
    let (prog, args) = download::command_line(&file.path, f);
    let result = backend.run_installer(&prog, &args);
    cleanup(&file.path);
    match result {
        Err(e) => Stage::Failed(format!("couldn't start the installer: {e}")),
        Ok(code) => match download::explain_exit(code) {
            Ok(false) => Stage::Done(done_text(Op::Install)),
            Ok(true) => {
                *reboot = true;
                Stage::Done("Installed; restart to finish".into())
            }
            Err(m) => Stage::Failed(m),
        },
    }
}

/// Removes our own downloaded installer (only inside MotionTool's download folder).
fn cleanup(path: &Path) {
    let root = std::env::temp_dir().join("MotionTool").join("downloads");
    if path.starts_with(&root) {
        let _ = std::fs::remove_file(path);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir(dir); // only if empty
        }
    }
}

fn done_text(op: Op) -> String {
    match op {
        Op::Install => "Installed",
        Op::Upgrade => "Updated",
        Op::Uninstall => "Uninstalled",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::catalogue::Catalogue;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    /// Records the order things happened in.
    #[derive(Default)]
    struct Fake {
        log: Mutex<Vec<String>>,
        active_downloads: AtomicUsize,
        max_downloads: AtomicUsize,
        installing: AtomicBool,
        overlap: AtomicBool,
        winget_code: i32,
        slow: Vec<&'static str>,
        fail_download: Vec<&'static str>,
        bad_signature: Vec<&'static str>,
    }

    impl Fake {
        fn log(&self, s: String) {
            self.log.lock().unwrap().push(s);
        }
        fn begin_install(&self) {
            if self.installing.swap(true, Ordering::SeqCst) {
                self.overlap.store(true, Ordering::SeqCst);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        fn end_install(&self) {
            self.installing.store(false, Ordering::SeqCst);
        }
    }

    impl Backend for Fake {
        fn winget(
            &self,
            verb: Verb,
            id: &str,
            on: &mut dyn FnMut(Progress),
        ) -> Result<(i32, String)> {
            self.begin_install();
            on(Progress::Downloading(Some(0.5)));
            on(Progress::Installing);
            self.log(format!("winget {verb:?} {id}"));
            self.end_install();
            Ok((self.winget_code, String::new()))
        }
        fn download(
            &self,
            app_id: &str,
            _f: &Fallback,
            cancel: &dyn Fn() -> bool,
            on: &mut dyn FnMut(u64, Option<u64>),
        ) -> Result<Fetched> {
            let now = self.active_downloads.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_downloads.fetch_max(now, Ordering::SeqCst);
            let wait = if self.slow.contains(&app_id) { 120 } else { 20 };
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(wait) {
                if cancel() {
                    self.active_downloads.fetch_sub(1, Ordering::SeqCst);
                    return Err(Error::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            on(10, Some(10));
            self.active_downloads.fetch_sub(1, Ordering::SeqCst);
            self.log(format!("downloaded {app_id}"));
            if self.fail_download.contains(&app_id) {
                return Err(Error::Other("server said 404".into()));
            }
            Ok(Fetched {
                path: std::env::temp_dir()
                    .join("motiontool-fake-never-exists")
                    .join(app_id),
                size: 10,
                sha256: String::new(),
            })
        }
        fn verify(&self, file: &Fetched, _f: &Fallback) -> Result<()> {
            let id = file.path.file_name().unwrap().to_string_lossy().to_string();
            if self.bad_signature.iter().any(|b| *b == id) {
                return Err(Error::Other("signed by someone else".into()));
            }
            Ok(())
        }
        fn run_installer(&self, program: &str, _args: &[String]) -> Result<i32> {
            self.begin_install();
            let id = Path::new(program)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string();
            self.log(format!("ran {id}"));
            self.end_install();
            Ok(0)
        }
    }

    fn catalogue() -> Catalogue {
        let mut t = String::new();
        for (id, kind) in [
            ("w1", "w"),
            ("d1", "d"),
            ("w2", "w"),
            ("d2", "d"),
            ("d3", "d"),
            ("d4", "d"),
            ("w3", "w"),
            ("nu", "n"),
        ] {
            t.push_str(&format!("[[app]]\nid = \"{id}\"\nname = \"{id}\"\n"));
            match kind {
                "w" => t.push_str(&format!("winget = \"Test.{id}\"\n")),
                "d" => t.push_str(&format!("[app.fallback]\nurl = \"https://dl.example.com/{id}.exe\"\ndomains = [\"example.com\"]\nsigner = \"Ex\"\nsilent_args = \"/S\"\n")),
                _ => t.push_str("needs_url = true\nnote = \"x\"\n"),
            }
        }
        Catalogue::parse(&t, "t").unwrap()
    }

    fn jobs(op: Op) -> Vec<Job> {
        catalogue()
            .apps
            .into_iter()
            .map(|app| Job { app, op })
            .collect()
    }

    fn go(fake: Arc<Fake>, jobs: &[Job], dry: bool) -> (Summary, Vec<(usize, Stage)>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        let s = run(
            jobs,
            fake,
            dry,
            Arc::new(|| false),
            Arc::new(move |i, st| ev.lock().unwrap().push((i, st))),
        );
        let e = events.lock().unwrap().clone();
        (s, e)
    }

    #[test]
    fn downloads_in_parallel_installs_one_at_a_time() {
        let fake = Arc::new(Fake {
            slow: vec!["d1"],
            ..Default::default()
        });
        let (s, events) = go(fake.clone(), &jobs(Op::Install), false);
        assert_eq!((s.done, s.skipped, s.failed), (7, 1, 0), "{s:?}");
        assert!(
            !fake.overlap.load(Ordering::SeqCst),
            "two installers ran at once"
        );
        let max = fake.max_downloads.load(Ordering::SeqCst);
        assert!(
            (2..=PARALLEL_DOWNLOADS).contains(&max),
            "max parallel downloads {max}"
        );
        let log = fake.log.lock().unwrap().clone();
        let pos = |s: &str| {
            log.iter()
                .position(|l| l == s)
                .unwrap_or_else(|| panic!("{s} missing from {log:?}"))
        };
        // winget apps don't wait behind the slow download.
        assert!(pos("winget Install Test.w2") < pos("ran d1"));
        assert!(pos("ran d2") < pos("ran d1"));
        // Every app ended in a final state and reported progress on the way.
        assert!(s.lines.iter().all(|(_, st)| st.finished()));
        assert!(events
            .iter()
            .any(|(_, st)| matches!(st, Stage::Downloading(_))));
        assert_eq!(
            s.lines[7].1,
            Stage::Skipped("No verified download yet (needs URL)".into())
        );
    }

    #[test]
    fn dry_run_touches_nothing() {
        let fake = Arc::new(Fake::default());
        let (s, _) = go(fake.clone(), &jobs(Op::Install), true);
        assert!(fake.log.lock().unwrap().is_empty());
        assert_eq!(s.done, 7);
        assert!(matches!(&s.lines[0].1, Stage::Done(t) if t.contains("winget install Test.w1")));
        assert!(
            matches!(&s.lines[1].1, Stage::Done(t) if t.contains("dl.example.com") && t.contains("signature"))
        );
    }

    #[test]
    fn failures_are_contained() {
        let fake = Arc::new(Fake {
            fail_download: vec!["d2"],
            bad_signature: vec!["d3"],
            ..Default::default()
        });
        let (s, _) = go(fake.clone(), &jobs(Op::Install), false);
        assert_eq!((s.done, s.failed), (5, 2), "{s:?}");
        let log = fake.log.lock().unwrap().clone();
        assert!(
            !log.contains(&"ran d3".to_string()),
            "a badly signed installer must never run"
        );
        assert!(log.contains(&"ran d4".to_string()));
    }

    #[test]
    fn winget_codes_and_ops() {
        let fake = Arc::new(Fake {
            winget_code: 0x8A15_002Bu32 as i32,
            ..Default::default()
        });
        let (s, _) = go(fake.clone(), &jobs(Op::Upgrade), false);
        // 3 winget apps "already up to date", 4 direct + 1 needs-url skipped.
        assert_eq!((s.done, s.skipped), (0, 8));
        assert!(fake
            .log
            .lock()
            .unwrap()
            .iter()
            .all(|l| l.starts_with("winget Upgrade")));

        let fake = Arc::new(Fake {
            winget_code: 0x8A15_0109u32 as i32,
            ..Default::default()
        });
        let (s, _) = go(fake, &jobs(Op::Uninstall), false);
        assert_eq!((s.done, s.skipped), (3, 5));
        assert!(s.reboot_needed);
        assert!(s.headline(Op::Uninstall).contains("Restart"));
    }

    #[test]
    fn cancel_stops_the_rest() {
        let fake = Arc::new(Fake {
            slow: vec!["d1", "d2", "d3", "d4"],
            ..Default::default()
        });
        let stop = Arc::new(AtomicBool::new(false));
        let s2 = stop.clone();
        let started = Instant::now();
        let s = run(
            &jobs(Op::Install),
            fake.clone(),
            false,
            Arc::new(move || {
                s2.load(Ordering::SeqCst) || started.elapsed() > Duration::from_millis(40)
            }),
            Arc::new(|_, _| {}),
        );
        assert!(s.cancelled > 0, "{s:?}");
        assert_eq!(s.done + s.skipped + s.failed + s.cancelled, 8);
        assert!(!fake.log.lock().unwrap().iter().any(|l| l == "ran d1"));
    }
}
