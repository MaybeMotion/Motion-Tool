//! The graphics cards in this PC and their drivers, for the Fresh Install
//! wizard's driver step. MotionTool never installs a graphics driver itself:
//! it opens the vendor's official driver page.

use serde::Deserialize;

use crate::{cmd, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

impl Vendor {
    pub fn name(self) -> &'static str {
        match self {
            Vendor::Nvidia => "NVIDIA",
            Vendor::Amd => "AMD",
            Vendor::Intel => "Intel",
            Vendor::Other => "Other",
        }
    }

    /// The official page that finds the right driver.
    pub fn driver_page(self) -> Option<&'static str> {
        match self {
            Vendor::Nvidia => Some("https://www.nvidia.com/en-us/software/nvidia-app/"),
            Vendor::Amd => Some("https://www.amd.com/en/support/download/drivers.html"),
            Vendor::Intel => Some("https://www.intel.com/content/www/us/en/support/detect.html"),
            Vendor::Other => None,
        }
    }

    /// What that page offers.
    pub fn page_label(self) -> &'static str {
        match self {
            Vendor::Nvidia => "NVIDIA app (installs and updates GeForce drivers)",
            Vendor::Amd => "AMD Software: Adrenalin Edition (auto-detects your Radeon)",
            Vendor::Intel => "Intel Driver & Support Assistant",
            Vendor::Other => "",
        }
    }

    fn from_pci(id: &str) -> Vendor {
        let up = id.to_ascii_uppercase();
        if up.contains("VEN_10DE") {
            Vendor::Nvidia
        } else if up.contains("VEN_1002") || up.contains("VEN_1022") {
            Vendor::Amd
        } else if up.contains("VEN_8086") {
            Vendor::Intel
        } else {
            Vendor::Other
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub vendor: Vendor,
    /// As the vendor writes it (NVIDIA: "621.24"), or Windows' version.
    pub driver: String,
    /// yyyy-mm-dd
    pub driver_date: Option<String>,
    /// Running on Windows' generic driver: no vendor driver installed.
    pub no_driver: bool,
}

impl Gpu {
    /// Worth installing or updating the vendor's driver.
    pub fn needs_attention(&self) -> bool {
        self.no_driver
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Raw {
    name: Option<String>,
    driver_version: Option<String>,
    driver_date: Option<String>,
    #[serde(rename = "PNPDeviceID")]
    pnp_device_id: Option<String>,
}

/// NVIDIA's own numbering from Windows' driver version: 32.0.16.2124 → 621.24.
pub fn nvidia_version(win: &str) -> Option<String> {
    let parts: Vec<&str> = win.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let digits = format!("{}{:0>4}", parts[2], parts[3]);
    if digits.len() < 5 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let last5 = &digits[digits.len() - 5..];
    Some(format!("{}.{}", &last5[..3], &last5[3..]))
}

/// "/Date(1794009600000)/" → "2026-11-07".
fn wmi_date(s: &str) -> Option<String> {
    let ms: i64 = s.trim_start_matches("/Date(").trim_end_matches(")/").split(['+', '-']).next()?.parse().ok()?;
    chrono::DateTime::from_timestamp_millis(ms).map(|d| d.format("%Y-%m-%d").to_string())
}

/// Parses `Get-CimInstance Win32_VideoController | ConvertTo-Json`.
pub fn parse(json: &str) -> Vec<Gpu> {
    let json = json.trim();
    if json.is_empty() {
        return Vec::new();
    }
    let raws: Vec<Raw> = if json.starts_with('[') {
        serde_json::from_str(json).unwrap_or_default()
    } else {
        serde_json::from_str::<Raw>(json).map(|r| vec![r]).unwrap_or_default()
    };
    raws.into_iter()
        .filter_map(|r| {
            let pnp = r.pnp_device_id.unwrap_or_default();
            // Remote-desktop, streaming and other virtual adapters aren't cards.
            if !pnp.to_ascii_uppercase().starts_with("PCI\\") {
                return None;
            }
            let name = r.name.unwrap_or_default();
            let vendor = Vendor::from_pci(&pnp);
            let no_driver = name.eq_ignore_ascii_case("Microsoft Basic Display Adapter");
            let win = r.driver_version.unwrap_or_default();
            let driver = if vendor == Vendor::Nvidia && !no_driver { nvidia_version(&win).unwrap_or(win) } else { win };
            let name = if no_driver {
                match vendor {
                    Vendor::Amd => "AMD Radeon graphics (no driver installed)".into(),
                    Vendor::Intel => "Intel graphics (no driver installed)".into(),
                    Vendor::Nvidia => "NVIDIA graphics card (no driver installed)".into(),
                    Vendor::Other => "Graphics adapter (no driver installed)".into(),
                }
            } else {
                name
            };
            let driver_date = if no_driver { None } else { r.driver_date.as_deref().and_then(wmi_date) };
            Some(Gpu { name, vendor, driver, driver_date, no_driver })
        })
        .collect()
}

/// The graphics cards Windows sees now.
pub fn list() -> Result<Vec<Gpu>> {
    let out = cmd::powershell(
        "Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,DriverDate,PNPDeviceID | ConvertTo-Json -Compress",
    )?;
    Ok(parse(&out))
}

/// Opens a vendor's driver page in the default browser.
pub fn open_driver_page(v: Vendor) -> Result<()> {
    let url = v.driver_page().ok_or_else(|| crate::Error::Other("no driver page for this vendor".into()))?;
    crate::cmd::open_url(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cards_and_spots_missing_drivers() {
        // What this kind of PC reports: a GeForce with its driver, and a
        // Ryzen's built-in Radeon still on Windows' basic driver.
        let json = r#"[{"Name":"NVIDIA GeForce RTX 4070","DriverVersion":"32.0.16.2124","DriverDate":"\/Date(1794009600000)\/","PNPDeviceID":"PCI\\VEN_10DE&DEV_2786&SUBSYS_88EC1043&REV_A1\\4&8FC2AB9&0&0009"},
            {"Name":"Microsoft Basic Display Adapter","DriverVersion":"10.0.26100.1","DriverDate":"\/Date(1150848000000)\/","PNPDeviceID":"PCI\\VEN_1002&DEV_164E&SUBSYS_7E261462&REV_CB\\4&16ADCFD2&0&0041"},
            {"Name":"Parsec Virtual Display Adapter","DriverVersion":"0.45.0.0","PNPDeviceID":"ROOT\\DISPLAY\\0000"}]"#;
        let g = parse(json);
        assert_eq!(g.len(), 2, "virtual adapters are left out");
        assert_eq!(g[0].vendor, Vendor::Nvidia);
        assert_eq!(g[0].driver, "621.24");
        assert_eq!(g[0].driver_date.as_deref(), Some("2026-11-07"));
        assert!(!g[0].needs_attention());
        assert_eq!(g[1].vendor, Vendor::Amd);
        assert!(g[1].no_driver && g[1].needs_attention());
        assert!(g[1].name.contains("AMD"));
        // One adapter comes back as an object, not a list.
        let one = parse(r#"{"Name":"Intel(R) UHD Graphics 770","DriverVersion":"31.0.101.5186","PNPDeviceID":"PCI\\VEN_8086&DEV_4680"}"#);
        assert_eq!(one[0].vendor, Vendor::Intel);
        assert_eq!(one[0].driver, "31.0.101.5186");
        assert!(parse("").is_empty() && parse("garbage").is_empty());
    }

    #[test]
    fn nvidia_numbers_and_pages() {
        assert_eq!(nvidia_version("32.0.15.6094").as_deref(), Some("560.94"));
        assert_eq!(nvidia_version("31.0.15.5222").as_deref(), Some("552.22"));
        assert_eq!(nvidia_version("1.2"), None);
        for v in [Vendor::Nvidia, Vendor::Amd, Vendor::Intel] {
            let u = v.driver_page().unwrap();
            assert!(u.starts_with("https://www.") && (u.contains(".nvidia.com") || u.contains(".amd.com") || u.contains(".intel.com")));
        }
        assert!(Vendor::Other.driver_page().is_none());
    }
}
