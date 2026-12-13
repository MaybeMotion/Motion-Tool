//! The real registry (always the 64-bit view) and Service Control Manager.

use std::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SUCCESS, WIN32_ERROR,
};
use windows::Win32::System::Registry::*;
use windows::Win32::System::Services::*;

use super::{Hive, RegValue, StartType, System};
use crate::{Error, Result};

pub struct WindowsSystem;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn root(h: Hive) -> HKEY {
    match h {
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
        Hive::CurrentUser => HKEY_CURRENT_USER,
        Hive::ClassesRoot => HKEY_CLASSES_ROOT,
        Hive::Users => HKEY_USERS,
    }
}

fn check(e: WIN32_ERROR) -> Result<()> {
    if e == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(windows::core::Error::from(e.to_hresult()).into())
    }
}

/// An open key, closed when dropped.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open(hive: Hive, key: &str, access: REG_SAM_FLAGS) -> Result<Option<Key>> {
    let k = wide(key.trim_matches('\\'));
    let mut out = HKEY::default();
    let e = unsafe {
        RegOpenKeyExW(
            root(hive),
            PCWSTR(k.as_ptr()),
            None,
            access | KEY_WOW64_64KEY,
            &mut out,
        )
    };
    if e == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(e)?;
    Ok(Some(Key(out)))
}

/// The names of a key's subkeys (empty if the key doesn't exist).
pub fn subkeys(hive: Hive, key: &str) -> Result<Vec<String>> {
    let Some(k) = open(hive, key, KEY_READ)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for i in 0..100_000u32 {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let e = unsafe {
            RegEnumKeyExW(
                k.0,
                i,
                Some(windows::core::PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if e == windows::Win32::Foundation::ERROR_NO_MORE_ITEMS {
            break;
        }
        if e == ERROR_SUCCESS {
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
    }
    Ok(out)
}

/// When a key was last written (None if it doesn't exist).
pub fn key_written(hive: Hive, key: &str) -> Option<std::time::SystemTime> {
    let k = open(hive, key, KEY_READ).ok()??;
    let mut ft = windows::Win32::Foundation::FILETIME::default();
    let e = unsafe { RegQueryInfoKeyW(k.0, None, None, None, None, None, None, None, None, None, None, Some(&mut ft)) };
    if e != ERROR_SUCCESS {
        return None;
    }
    let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    // FILETIME counts 100 ns from 1601.
    let secs = (ticks / 10_000_000).checked_sub(11_644_473_600)?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

/// The names of a key's values (empty if the key doesn't exist).
pub fn value_names(hive: Hive, key: &str) -> Result<Vec<String>> {
    let Some(k) = open(hive, key, KEY_READ)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for i in 0..100_000u32 {
        let mut buf = [0u16; 16384];
        let mut len = buf.len() as u32;
        let e = unsafe {
            RegEnumValueW(
                k.0,
                i,
                Some(windows::core::PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if e == windows::Win32::Foundation::ERROR_NO_MORE_ITEMS {
            break;
        }
        if e == ERROR_SUCCESS && len > 0 {
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
    }
    Ok(out)
}

fn utf16_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn as_u16(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect()
}

impl System for WindowsSystem {
    fn key_exists(&self, hive: Hive, key: &str) -> Result<bool> {
        Ok(open(hive, key, KEY_READ)?.is_some())
    }

    fn get_value(&self, hive: Hive, key: &str, name: &str) -> Result<Option<RegValue>> {
        let Some(k) = open(hive, key, KEY_READ)? else {
            return Ok(None);
        };
        let n = wide(name);
        let mut kind = REG_VALUE_TYPE::default();
        let mut len: u32 = 0;
        let mut buf: Vec<u8> = Vec::new();
        loop {
            let e = unsafe {
                RegQueryValueExW(
                    k.0,
                    PCWSTR(n.as_ptr()),
                    None,
                    Some(&mut kind),
                    if buf.is_empty() {
                        None
                    } else {
                        Some(buf.as_mut_ptr())
                    },
                    Some(&mut len),
                )
            };
            if e == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if e == ERROR_MORE_DATA || (e == ERROR_SUCCESS && buf.len() < len as usize) {
                buf.resize(len as usize, 0);
                continue;
            }
            check(e)?;
            break;
        }
        buf.truncate(len as usize);
        let v = match kind {
            REG_DWORD => RegValue::Dword(u32::from_le_bytes(
                buf.get(..4)
                    .and_then(|b| b.try_into().ok())
                    .unwrap_or([0; 4]),
            )),
            REG_QWORD => RegValue::Qword(u64::from_le_bytes(
                buf.get(..8)
                    .and_then(|b| b.try_into().ok())
                    .unwrap_or([0; 8]),
            )),
            REG_SZ => RegValue::Sz(utf16_to_string(&as_u16(&buf))),
            REG_EXPAND_SZ => RegValue::ExpandSz(utf16_to_string(&as_u16(&buf))),
            REG_MULTI_SZ => {
                let s = String::from_utf16_lossy(&as_u16(&buf));
                RegValue::MultiSz(
                    s.split('\0')
                        .filter(|p| !p.is_empty())
                        .map(str::to_string)
                        .collect(),
                )
            }
            _ => RegValue::Binary(buf),
        };
        Ok(Some(v))
    }

    fn set_value(&self, hive: Hive, key: &str, name: &str, value: &RegValue) -> Result<()> {
        let kw = wide(key.trim_matches('\\'));
        let mut hk = HKEY::default();
        check(unsafe {
            RegCreateKeyExW(
                root(hive),
                PCWSTR(kw.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_WOW64_64KEY,
                None,
                &mut hk,
                None,
            )
        })?;
        let k = Key(hk);
        let text = |s: &str| -> Vec<u8> { wide(s).iter().flat_map(|c| c.to_le_bytes()).collect() };
        let (kind, data): (REG_VALUE_TYPE, Vec<u8>) = match value {
            RegValue::Dword(v) => (REG_DWORD, v.to_le_bytes().to_vec()),
            RegValue::Qword(v) => (REG_QWORD, v.to_le_bytes().to_vec()),
            RegValue::Sz(s) => (REG_SZ, text(s)),
            RegValue::ExpandSz(s) => (REG_EXPAND_SZ, text(s)),
            RegValue::MultiSz(list) => {
                let mut units: Vec<u16> = Vec::new();
                for s in list {
                    units.extend(s.encode_utf16());
                    units.push(0);
                }
                units.push(0);
                (
                    REG_MULTI_SZ,
                    units.iter().flat_map(|c| c.to_le_bytes()).collect(),
                )
            }
            RegValue::Binary(b) => (REG_BINARY, b.clone()),
        };
        let n = wide(name);
        check(unsafe { RegSetValueExW(k.0, PCWSTR(n.as_ptr()), None, kind, Some(&data)) })
    }

    fn delete_value(&self, hive: Hive, key: &str, name: &str) -> Result<()> {
        let Some(k) = open(hive, key, KEY_SET_VALUE)? else {
            return Ok(());
        };
        let n = wide(name);
        let e = unsafe { RegDeleteValueW(k.0, PCWSTR(n.as_ptr())) };
        if e == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(e)
    }

    fn delete_key_if_empty(&self, hive: Hive, key: &str) -> Result<bool> {
        let Some(k) = open(hive, key, KEY_READ)? else {
            return Ok(false);
        };
        let (mut subkeys, mut values) = (0u32, 0u32);
        check(unsafe {
            RegQueryInfoKeyW(
                k.0,
                None,
                None,
                None,
                Some(&mut subkeys),
                None,
                None,
                Some(&mut values),
                None,
                None,
                None,
                None,
            )
        })?;
        drop(k);
        if subkeys > 0 || values > 0 {
            return Ok(false);
        }
        let kw = wide(key.trim_matches('\\'));
        check(unsafe {
            RegDeleteKeyExW(root(hive), PCWSTR(kw.as_ptr()), KEY_WOW64_64KEY.0, None)
        })?;
        Ok(true)
    }

    fn service_start(&self, name: &str) -> Result<Option<StartType>> {
        let Some(svc) = Service::open(name, SERVICE_QUERY_CONFIG)? else {
            return Ok(None);
        };
        Ok(Some(svc.start_type()?))
    }

    fn set_service_start(&self, name: &str, start: StartType) -> Result<()> {
        let svc = Service::open(name, SERVICE_QUERY_CONFIG | SERVICE_CHANGE_CONFIG)?
            .ok_or_else(|| Error::Other(format!("service {name} doesn't exist")))?;
        svc.set_start_type(start)
    }

    fn task_enabled(&self, path: &str) -> Result<Option<bool>> {
        Ok(match tasks::open(path)? {
            Some(t) => Some(unsafe { t.Enabled() }.map_err(Error::from)?.as_bool()),
            None => None,
        })
    }

    fn setting(&self, knob: &super::Knob) -> Result<Option<String>> {
        super::knob::real::get(knob)
    }

    fn set_setting(&self, knob: &super::Knob, value: &str) -> Result<()> {
        super::knob::real::set(knob, value)
    }

    fn subkeys(&self, hive: Hive, key: &str) -> Result<Vec<String>> {
        subkeys(hive, key)
    }

    fn desktop_layout(&self) -> Result<Option<String>> {
        crate::desktop::win::current_layout().map(Some)
    }

    fn set_desktop_layout(&self, snapshot: &str) -> Result<()> {
        crate::desktop::win::set_layout(snapshot)
    }

    fn set_task_enabled(&self, path: &str, enabled: bool) -> Result<()> {
        let t = tasks::open(path)?
            .ok_or_else(|| Error::Other(format!("scheduled task {path} doesn't exist")))?;
        unsafe { t.SetEnabled(enabled.into()) }.map_err(Error::from)
    }
}

/// Scheduled tasks through the Task Scheduler COM API.
mod tasks {
    use windows::core::BSTR;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::TaskScheduler::{IRegisteredTask, ITaskService, TaskScheduler};
    use windows::Win32::System::Variant::VARIANT;

    use crate::{Error, Result};

    /// `\A\B\Name` → (`\A\B`, `Name`).
    pub fn split(path: &str) -> (String, String) {
        let p = format!("\\{}", path.trim().trim_start_matches('\\'));
        match p.rfind('\\') {
            Some(0) => ("\\".into(), p[1..].to_string()),
            Some(i) => (p[..i].to_string(), p[i + 1..].to_string()),
            None => ("\\".into(), p),
        }
    }

    fn not_found(e: &windows::core::Error) -> bool {
        // ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND as HRESULTs.
        matches!(e.code().0 as u32, 0x8007_0002 | 0x8007_0003)
    }

    pub fn open(path: &str) -> Result<Option<IRegisteredTask>> {
        let (folder, name) = split(path);
        unsafe {
            // Fine if COM is already initialised on this thread.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
                .map_err(Error::from)?;
            let none = VARIANT::default();
            svc.Connect(&none, &none, &none, &none)
                .map_err(Error::from)?;
            let f = match svc.GetFolder(&BSTR::from(folder.as_str())) {
                Ok(f) => f,
                Err(e) if not_found(&e) => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            match f.GetTask(&BSTR::from(name.as_str())) {
                Ok(t) => Ok(Some(t)),
                Err(e) if not_found(&e) => Ok(None),
                Err(e) => Err(e.into()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn splits_paths() {
            assert_eq!(
                super::split(r"\Microsoft\Windows\Autochk\Proxy"),
                (r"\Microsoft\Windows\Autochk".into(), "Proxy".into())
            );
            assert_eq!(super::split("Top"), ("\\".into(), "Top".into()));
        }
    }
}

struct Service {
    scm: SC_HANDLE,
    h: SC_HANDLE,
}

impl Drop for Service {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.h);
            let _ = CloseServiceHandle(self.scm);
        }
    }
}

impl Service {
    fn open(name: &str, access: u32) -> Result<Option<Service>> {
        let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }?;
        let n = wide(name);
        match unsafe { OpenServiceW(scm, PCWSTR(n.as_ptr()), access) } {
            Ok(h) => Ok(Some(Service { scm, h })),
            Err(e) => {
                unsafe {
                    let _ = CloseServiceHandle(scm);
                }
                if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() {
                    Ok(None)
                } else {
                    Err(e.into())
                }
            }
        }
    }

    fn start_type(&self) -> Result<StartType> {
        let mut needed = 0u32;
        unsafe {
            let _ = QueryServiceConfigW(self.h, None, 0, &mut needed);
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(8).max(8)];
        unsafe {
            QueryServiceConfigW(
                self.h,
                Some(buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
                (buf.len() * 8) as u32,
                &mut needed,
            )
        }?;
        let cfg = unsafe { &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW) };
        Ok(match cfg.dwStartType {
            SERVICE_BOOT_START => StartType::Boot,
            SERVICE_SYSTEM_START => StartType::System,
            SERVICE_AUTO_START => {
                if self.delayed()? {
                    StartType::AutomaticDelayed
                } else {
                    StartType::Automatic
                }
            }
            SERVICE_DISABLED => StartType::Disabled,
            _ => StartType::Manual,
        })
    }

    fn delayed(&self) -> Result<bool> {
        let mut info = SERVICE_DELAYED_AUTO_START_INFO::default();
        let mut needed = 0u32;
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(
                &mut info as *mut _ as *mut u8,
                std::mem::size_of::<SERVICE_DELAYED_AUTO_START_INFO>(),
            )
        };
        unsafe {
            QueryServiceConfig2W(
                self.h,
                SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                Some(bytes),
                &mut needed,
            )
        }?;
        Ok(info.fDelayedAutostart.as_bool())
    }

    fn set_start_type(&self, start: StartType) -> Result<()> {
        let st = match start {
            StartType::Boot => SERVICE_BOOT_START,
            StartType::System => SERVICE_SYSTEM_START,
            StartType::Automatic | StartType::AutomaticDelayed => SERVICE_AUTO_START,
            StartType::Manual => SERVICE_DEMAND_START,
            StartType::Disabled => SERVICE_DISABLED,
        };
        unsafe {
            ChangeServiceConfigW(
                self.h,
                ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
                st,
                SERVICE_ERROR(SERVICE_NO_CHANGE),
                PCWSTR::null(),
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                PCWSTR::null(),
                PCWSTR::null(),
                PCWSTR::null(),
            )
        }?;
        if matches!(start, StartType::Automatic | StartType::AutomaticDelayed) {
            let info = SERVICE_DELAYED_AUTO_START_INFO {
                fDelayedAutostart: (start == StartType::AutomaticDelayed).into(),
            };
            unsafe {
                ChangeServiceConfig2W(
                    self.h,
                    SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
                    Some(&info as *const _ as *const c_void),
                )
            }?;
        }
        Ok(())
    }
}
