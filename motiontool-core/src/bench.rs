//! A quick before/after check, so a profile's effect is measured rather than
//! hoped for. Each run records:
//!
//! * boot time, from Windows' own boot performance log (needs admin to read)
//! * the share of CPU time spent in DPCs and interrupts over a few seconds
//!   (a snapshot of driver overhead, not a LatencyMon-style latency trace)
//! * how many apps start with Windows
//! * RAM in use and the number of processes, right now
//! * DNS latency to the servers in use
//!
//! Runs are saved to `benchmarks.toml` in the data folder.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::system::{Hive, RegValue, System, WindowsSystem};
use crate::{cmd, paths, Error, Result};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: u64,
    /// "Before", "After Max FPS"…
    pub label: String,
    /// Local time, RFC 3339.
    pub time: String,
    pub boot_ms: Option<u64>,
    /// The part of boot before the desktop is usable (Windows' "main path").
    pub boot_main_ms: Option<u64>,
    pub dpc_pct: Option<f64>,
    pub isr_pct: Option<f64>,
    pub startup_apps: usize,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub processes: usize,
    pub dns_ms: Option<f64>,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default, rename = "run")]
    pub runs: Vec<Run>,
}

pub fn file() -> PathBuf {
    paths::data_dir().join("benchmarks.toml")
}

pub fn load() -> Result<Store> {
    match paths::read_text(&file()) {
        Ok(t) => toml::from_str(&t).map_err(|e| Error::Parse {
            file: "benchmarks.toml".into(),
            msg: e.to_string(),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save(s: &Store) -> Result<()> {
    let body = toml::to_string(s).map_err(|e| Error::Other(e.to_string()))?;
    paths::write_atomic(
        &file(),
        format!("# MotionTool before/after checks.\n\n{body}").as_bytes(),
    )?;
    Ok(())
}

pub fn delete(id: u64) -> Result<()> {
    let mut s = load()?;
    s.runs.retain(|r| r.id != id);
    save(&s)
}

/// Measures now (takes about 6 seconds) and saves the run.
pub fn run(label: &str, mut progress: impl FnMut(&str)) -> Result<Run> {
    let mut r = Run {
        label: label.to_string(),
        time: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        ..Default::default()
    };

    progress("Reading the boot log…");
    match boot_times() {
        Ok(Some((total, main))) => {
            r.boot_ms = Some(total);
            r.boot_main_ms = Some(main);
        }
        Ok(None) => r.notes.push("No boot time recorded by Windows yet.".into()),
        Err(_) => r.notes.push("Boot time needs admin to read.".into()),
    }

    progress("Counting startup apps and processes…");
    r.startup_apps = startup_apps(&WindowsSystem);
    r.processes = process_count();
    let (used, total) = memory_mb();
    r.ram_used_mb = used;
    r.ram_total_mb = total;

    progress("Measuring DNS…");
    r.dns_ms = dns_latency();

    progress("Sampling DPC and interrupt time (5 s)…");
    match pdh::dpc_isr(Duration::from_secs(5)) {
        Ok((dpc, isr)) => {
            r.dpc_pct = Some(dpc);
            r.isr_pct = Some(isr);
        }
        Err(e) => r
            .notes
            .push(format!("DPC/interrupt counters unavailable: {e}")),
    }

    let mut s = load()?;
    r.id = s.runs.iter().map(|x| x.id).max().unwrap_or(0) + 1;
    s.runs.push(r.clone());
    save(&s)?;
    Ok(r)
}

/// (total boot, main path) in ms from the newest boot event.
fn boot_times() -> Result<Option<(u64, u64)>> {
    let script = "$e = Get-WinEvent -FilterHashtable @{LogName='Microsoft-Windows-Diagnostics-Performance/Operational';Id=100} -MaxEvents 1 -ErrorAction SilentlyContinue; \
                  if ($e) { $d = ([xml]$e.ToXml()).Event.EventData.Data; ($d | ? Name -eq 'BootTime').'#text' + ' ' + ($d | ? Name -eq 'MainPathBootTime').'#text' }";
    if !crate::elevation::is_elevated() {
        return Err(Error::NeedsAdmin);
    }
    let out = cmd::powershell(script)?;
    let nums: Vec<u64> = out
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    Ok((nums.len() == 2).then(|| (nums[0], nums[1])))
}

/// Apps that start with Windows: Run keys and Startup folders, minus the ones
/// turned off in Task Manager.
pub fn startup_apps(sys: &dyn System) -> usize {
    const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
    let disabled = |hive: Hive, list: &str, name: &str| -> bool {
        matches!(sys.get_value(hive, &format!(r"{APPROVED}\{list}"), name), Ok(Some(RegValue::Binary(b))) if b.first().is_some_and(|x| x & 1 == 1))
    };
    let mut n = 0;
    for (hive, key, list) in [
        (
            Hive::CurrentUser,
            r"Software\Microsoft\Windows\CurrentVersion\Run",
            "Run",
        ),
        (
            Hive::LocalMachine,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run",
            "Run",
        ),
        (
            Hive::LocalMachine,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
            "Run32",
        ),
    ] {
        for name in value_names(hive, key) {
            if !disabled(hive, list, &name) {
                n += 1;
            }
        }
    }
    let folders = [
        (
            Hive::CurrentUser,
            std::env::var_os("APPDATA")
                .map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\Startup")),
        ),
        (
            Hive::LocalMachine,
            std::env::var_os("ProgramData")
                .map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs\StartUp")),
        ),
    ];
    for (hive, dir) in folders {
        let Some(dir) = dir else { continue };
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.eq_ignore_ascii_case("desktop.ini") && !disabled(hive, "StartupFolder", &name)
            {
                n += 1;
            }
        }
    }
    n
}

fn value_names(hive: Hive, key: &str) -> Vec<String> {
    crate::system::value_names(hive, key).unwrap_or_default()
}

fn process_count() -> usize {
    use windows::Win32::System::ProcessStatus::K32EnumProcesses;
    let mut pids = vec![0u32; 4096];
    let mut bytes = 0u32;
    let ok = unsafe { K32EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut bytes) };
    if ok.as_bool() {
        (bytes / 4) as usize
    } else {
        0
    }
}

fn memory_mb() -> (u64, u64) {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok() {
        let mb = 1024 * 1024;
        ((m.ullTotalPhys - m.ullAvailPhys) / mb, m.ullTotalPhys / mb)
    } else {
        (0, 0)
    }
}

/// Median DNS time to the first server the connected adapter uses.
fn dns_latency() -> Option<f64> {
    let server = crate::dns::adapters()
        .ok()?
        .into_iter()
        .find(|a| a.up && !a.in_use().is_empty())?
        .in_use()
        .split(',')
        .next()?
        .to_string();
    crate::dns::test(&[("now".into(), server)])
        .first()?
        .median_ms
}

mod pdh {
    use std::time::Duration;

    use windows::core::PCWSTR;
    use windows::Win32::System::Performance::*;

    use crate::{Error, Result};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Average % of CPU time in DPCs and in interrupts over `span`.
    /// English counter names work on every language of Windows.
    pub fn dpc_isr(span: Duration) -> Result<(f64, f64)> {
        unsafe {
            let mut q = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut q) != 0 {
                return Err(Error::Other("PdhOpenQuery failed".into()));
            }
            let mut dpc = PDH_HCOUNTER::default();
            let mut isr = PDH_HCOUNTER::default();
            let a = wide(r"\Processor(_Total)\% DPC Time");
            let b = wide(r"\Processor(_Total)\% Interrupt Time");
            let ok = PdhAddEnglishCounterW(q, PCWSTR(a.as_ptr()), 0, &mut dpc) == 0
                && PdhAddEnglishCounterW(q, PCWSTR(b.as_ptr()), 0, &mut isr) == 0;
            if !ok {
                PdhCloseQuery(q);
                return Err(Error::Other("counters not found".into()));
            }
            PdhCollectQueryData(q);
            let steps = span.as_secs().max(1);
            let (mut sd, mut si, mut n) = (0.0, 0.0, 0.0);
            for _ in 0..steps {
                std::thread::sleep(Duration::from_secs(1));
                PdhCollectQueryData(q);
                let mut v = PDH_FMT_COUNTERVALUE::default();
                if PdhGetFormattedCounterValue(dpc, PDH_FMT_DOUBLE, None, &mut v) == 0 {
                    sd += v.Anonymous.doubleValue;
                }
                if PdhGetFormattedCounterValue(isr, PDH_FMT_DOUBLE, None, &mut v) == 0 {
                    si += v.Anonymous.doubleValue;
                }
                n += 1.0;
            }
            PdhCloseQuery(q);
            Ok((sd / n, si / n))
        }
    }
}

/// How two runs compare, one line per measure: (name, before, after, better?).
pub fn compare(a: &Run, b: &Run) -> Vec<(&'static str, String, String, Option<bool>)> {
    fn ms(v: Option<u64>) -> String {
        v.map_or("–".into(), |v| format!("{:.1} s", v as f64 / 1000.0))
    }
    fn pct(v: Option<f64>) -> String {
        v.map_or("–".into(), |v| format!("{v:.2}%"))
    }
    let lower = |x: Option<f64>, y: Option<f64>| match (x, y) {
        (Some(x), Some(y)) if (x - y).abs() > f64::EPSILON => Some(y < x),
        _ => None,
    };
    vec![
        (
            "Boot time",
            ms(a.boot_ms),
            ms(b.boot_ms),
            lower(a.boot_ms.map(|v| v as f64), b.boot_ms.map(|v| v as f64)),
        ),
        (
            "Boot to desktop",
            ms(a.boot_main_ms),
            ms(b.boot_main_ms),
            lower(
                a.boot_main_ms.map(|v| v as f64),
                b.boot_main_ms.map(|v| v as f64),
            ),
        ),
        (
            "DPC time",
            pct(a.dpc_pct),
            pct(b.dpc_pct),
            lower(a.dpc_pct, b.dpc_pct),
        ),
        (
            "Interrupt time",
            pct(a.isr_pct),
            pct(b.isr_pct),
            lower(a.isr_pct, b.isr_pct),
        ),
        (
            "Startup apps",
            a.startup_apps.to_string(),
            b.startup_apps.to_string(),
            lower(Some(a.startup_apps as f64), Some(b.startup_apps as f64)),
        ),
        (
            "RAM in use",
            format!("{:.1} GB", a.ram_used_mb as f64 / 1024.0),
            format!("{:.1} GB", b.ram_used_mb as f64 / 1024.0),
            lower(Some(a.ram_used_mb as f64), Some(b.ram_used_mb as f64)),
        ),
        (
            "Processes",
            a.processes.to_string(),
            b.processes.to_string(),
            lower(Some(a.processes as f64), Some(b.processes as f64)),
        ),
        (
            "DNS latency",
            a.dns_ms.map_or("–".into(), |v| format!("{v:.0} ms")),
            b.dns_ms.map_or("–".into(), |v| format!("{v:.0} ms")),
            lower(a.dns_ms, b.dns_ms),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_marks_improvements() {
        let a = Run {
            boot_ms: Some(30_000),
            startup_apps: 9,
            ram_used_mb: 4000,
            processes: 200,
            ..Default::default()
        };
        let b = Run {
            boot_ms: Some(20_000),
            startup_apps: 9,
            ram_used_mb: 4500,
            processes: 150,
            ..Default::default()
        };
        let c = compare(&a, &b);
        assert_eq!(c[0].3, Some(true));
        assert_eq!(c[4].3, None, "no change");
        assert_eq!(c[5].3, Some(false));
        assert_eq!(c[0].1, "30.0 s");
    }

    /// Read-only measures on this PC (no DNS, no saving).
    #[test]
    fn real_measures() {
        assert!(process_count() > 10);
        assert!(startup_apps(&WindowsSystem) < 500);
        let (used, total) = memory_mb();
        assert!(total > used && used > 0);
        let (dpc, isr) = pdh::dpc_isr(Duration::from_secs(1)).unwrap();
        assert!((0.0..100.0).contains(&dpc) && (0.0..100.0).contains(&isr));
    }
}
