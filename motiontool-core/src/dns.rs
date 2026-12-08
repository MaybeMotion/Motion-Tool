//! DNS: well-known providers, each network adapter's servers, switching them
//! (recorded in History) and a latency test that sends real DNS queries to
//! each provider and recommends the fastest.
//!
//! Only IPv4 servers are changed; IPv6 DNS stays automatic.

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::history::Action;
use crate::system::{Hive, Knob, RegValue, System, WindowsSystem};
use crate::{cmd, Error, Result};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub servers: [&'static str; 2],
    pub blurb: &'static str,
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        id: "cloudflare",
        name: "Cloudflare",
        servers: ["1.1.1.1", "1.0.0.1"],
        blurb: "Usually the fastest. Doesn't log your IP; audited.",
    },
    Provider {
        id: "cloudflare-malware",
        name: "Cloudflare (malware blocking)",
        servers: ["1.1.1.2", "1.0.0.2"],
        blurb: "Cloudflare, also blocking known malware and phishing sites.",
    },
    Provider {
        id: "google",
        name: "Google",
        servers: ["8.8.8.8", "8.8.4.4"],
        blurb: "Fast and reliable. Google keeps some logs.",
    },
    Provider {
        id: "quad9",
        name: "Quad9",
        servers: ["9.9.9.9", "149.112.112.112"],
        blurb: "Non-profit, blocks malicious domains, no IP logging.",
    },
    Provider {
        id: "adguard",
        name: "AdGuard",
        servers: ["94.140.14.14", "94.140.15.15"],
        blurb: "Blocks ads and trackers for every app on the PC.",
    },
    Provider {
        id: "opendns",
        name: "OpenDNS",
        servers: ["208.67.222.222", "208.67.220.220"],
        blurb: "Cisco's DNS, with phishing protection.",
    },
];

pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

/// "Cloudflare (1.1.1.1, 1.0.0.1)" or just the addresses.
pub fn describe(v: &str) -> String {
    let list: Vec<&str> = v
        .split([',', ' ', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    match list
        .first()
        .and_then(|f| PROVIDERS.iter().find(|p| p.servers[0] == *f))
    {
        Some(p) => format!("{} ({})", p.name, list.join(", ")),
        None => list.join(", "),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Adapter {
    /// `{GUID}` as in the registry.
    pub guid: String,
    pub alias: String,
    pub description: String,
    pub up: bool,
    pub physical: bool,
    /// Servers set by hand ("" = automatic).
    pub static_dns: String,
    /// Servers the router handed out.
    pub dhcp_dns: String,
}

impl Adapter {
    /// What it's actually using now.
    pub fn in_use(&self) -> String {
        if self.static_dns.is_empty() {
            self.dhcp_dns.clone()
        } else {
            self.static_dns.clone()
        }
    }
}

const IFACES: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";

fn reg_text(v: Option<RegValue>) -> String {
    match v {
        Some(RegValue::Sz(s)) | Some(RegValue::ExpandSz(s)) => s
            .split([',', ' '])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(","),
        _ => String::new(),
    }
}

/// The IPv4 servers set by hand on an adapter; None if the adapter isn't there.
pub fn read_static(guid: &str) -> Result<Option<String>> {
    let sys = WindowsSystem;
    let key = format!(r"{IFACES}\{guid}");
    if !sys.key_exists(Hive::LocalMachine, &key)? {
        return Ok(None);
    }
    Ok(Some(reg_text(sys.get_value(
        Hive::LocalMachine,
        &key,
        "NameServer",
    )?)))
}

/// Sets (or, with "", resets to automatic) an adapter's IPv4 DNS servers.
pub fn set_servers(alias: &str, servers: &str) -> Result<()> {
    let list: Vec<String> = servers
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(cmd::ps_quote)
        .collect();
    let a = cmd::ps_quote(alias);
    let script = if list.is_empty() {
        format!("Set-DnsClientServerAddress -InterfaceAlias {a} -ResetServerAddresses; Clear-DnsClientCache")
    } else {
        format!("Set-DnsClientServerAddress -InterfaceAlias {a} -ServerAddresses @({}); Clear-DnsClientCache", list.join(","))
    };
    cmd::powershell(&script).map(|_| ())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawAdapter {
    name: String,
    interface_description: Option<String>,
    interface_guid: String,
    status: Option<String>,
    hardware_interface: Option<bool>,
}

/// Network adapters, connected ones first.
pub fn adapters() -> Result<Vec<Adapter>> {
    let json = cmd::powershell("@(Get-NetAdapter | Select-Object Name,InterfaceDescription,InterfaceGuid,Status,HardwareInterface) | ConvertTo-Json -Compress")?;
    let raw: Vec<RawAdapter> = match serde_json::from_str::<serde_json::Value>(json.trim()) {
        Ok(v @ serde_json::Value::Array(_)) => {
            serde_json::from_value(v).map_err(|e| Error::Other(e.to_string()))?
        }
        Ok(v @ serde_json::Value::Object(_)) => {
            vec![serde_json::from_value(v).map_err(|e| Error::Other(e.to_string()))?]
        }
        _ => Vec::new(),
    };
    let sys = WindowsSystem;
    let mut out: Vec<Adapter> = raw
        .into_iter()
        .map(|r| {
            let key = format!(r"{IFACES}\{}", r.interface_guid);
            Adapter {
                static_dns: reg_text(
                    sys.get_value(Hive::LocalMachine, &key, "NameServer")
                        .ok()
                        .flatten(),
                ),
                dhcp_dns: reg_text(
                    sys.get_value(Hive::LocalMachine, &key, "DhcpNameServer")
                        .ok()
                        .flatten(),
                ),
                guid: r.interface_guid.to_ascii_lowercase(),
                alias: r.name,
                description: r.interface_description.unwrap_or_default(),
                up: r.status.as_deref() == Some("Up"),
                physical: r.hardware_interface.unwrap_or(false),
            }
        })
        .collect();
    out.sort_by_key(|a| (!a.up, !a.physical, a.alias.to_lowercase()));
    Ok(out)
}

/// The History step that sets an adapter's servers ("" = automatic).
pub fn set_action(a: &Adapter, servers: &str) -> Action {
    Action::Setting {
        knob: Knob::Dns {
            interface: a.guid.clone(),
            alias: a.alias.clone(),
        },
        value: servers.to_string(),
    }
}

// ---------------------------------------------------------------- latency test

/// Common names, so the resolver usually has them cached: this measures the
/// trip to the server, which is what differs between providers.
const NAMES: &[&str] = &[
    "google.com",
    "cloudflare.com",
    "microsoft.com",
    "wikipedia.org",
    "amazon.com",
    "steampowered.com",
];

fn query_packet(id: u16, name: &str) -> Vec<u8> {
    let mut p = Vec::with_capacity(32 + name.len());
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]); // recursion desired, 1 question
    for label in name.split('.') {
        p.push(label.len() as u8);
        p.extend_from_slice(label.as_bytes());
    }
    p.extend_from_slice(&[0, 0, 1, 0, 1]); // A, IN
    p
}

/// One query's round trip in ms, or None on timeout / bad reply.
pub fn query_ms(server: &str, name: &str, timeout: Duration) -> Option<f64> {
    let addr: SocketAddr = format!("{server}:53").parse().ok()?;
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(timeout)).ok()?;
    let id = (Instant::now().elapsed().subsec_nanos() as u16)
        ^ (std::process::id() as u16)
        ^ name.len() as u16;
    let pkt = query_packet(id, name);
    let start = Instant::now();
    sock.send_to(&pkt, addr).ok()?;
    let mut buf = [0u8; 512];
    loop {
        let (n, from) = sock.recv_from(&mut buf).ok()?;
        if from == addr && n >= 12 && buf[0..2] == id.to_be_bytes() && buf[2] & 0x80 != 0 {
            return Some(start.elapsed().as_secs_f64() * 1000.0);
        }
        if start.elapsed() > timeout {
            return None;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Latency {
    pub label: String,
    pub server: String,
    /// Median of the answered queries (ms).
    pub median_ms: Option<f64>,
    pub answered: usize,
    pub sent: usize,
}

/// Tests each (label, server) a few times, in parallel. Sorted fastest first.
pub fn test(servers: &[(String, String)]) -> Vec<Latency> {
    let handles: Vec<_> = servers
        .iter()
        .cloned()
        .map(|(label, server)| {
            std::thread::spawn(move || {
                let mut times = Vec::new();
                let mut sent = 0;
                for round in 0..2 {
                    for n in NAMES {
                        sent += 1;
                        if let Some(t) = query_ms(&server, n, Duration::from_millis(1500)) {
                            // The first round warms the server's cache; only count round 2 if it answered.
                            if round == 1 || times.is_empty() {
                                times.push(t);
                            }
                        }
                    }
                }
                times.sort_by(|a, b| a.total_cmp(b));
                let answered = times.len();
                Latency {
                    label,
                    server,
                    median_ms: times.get(answered / 2).copied(),
                    answered,
                    sent,
                }
            })
        })
        .collect();
    let mut out: Vec<Latency> = handles.into_iter().filter_map(|h| h.join().ok()).collect();
    out.sort_by(|a, b| {
        a.median_ms
            .unwrap_or(f64::MAX)
            .total_cmp(&b.median_ms.unwrap_or(f64::MAX))
    });
    out
}

/// Every provider's first server, plus what the PC uses now.
pub fn test_all(current: &str) -> Vec<Latency> {
    let mut list: Vec<(String, String)> = PROVIDERS
        .iter()
        .map(|p| (p.name.to_string(), p.servers[0].to_string()))
        .collect();
    for s in current
        .split(',')
        .filter(|s| !s.is_empty() && s.contains('.'))
    {
        if !PROVIDERS.iter().any(|p| p.servers.contains(&s)) {
            list.push((format!("Current ({s})"), s.to_string()));
        }
    }
    test(&list)
}

/// The fastest provider in a test, if it answered reliably.
pub fn recommend(results: &[Latency]) -> Option<&'static Provider> {
    results
        .iter()
        .filter(|l| l.median_ms.is_some() && l.answered * 4 >= l.sent * 3)
        .find_map(|l| PROVIDERS.iter().find(|p| p.servers[0] == l.server))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_and_describe() {
        let p = query_packet(0x1234, "a.bc");
        assert_eq!(&p[..2], &[0x12, 0x34]);
        assert_eq!(&p[12..18], &[1, b'a', 2, b'b', b'c', 0]);
        assert_eq!(describe("1.1.1.1,1.0.0.1"), "Cloudflare (1.1.1.1, 1.0.0.1)");
        assert_eq!(describe("10.0.0.1"), "10.0.0.1");
    }

    #[test]
    fn recommendation_needs_reliable_answers() {
        let l = |s: &str, ms: Option<f64>, a| Latency {
            label: s.into(),
            server: s.into(),
            median_ms: ms,
            answered: a,
            sent: 12,
        };
        let r = vec![
            l("10.0.0.1", Some(3.0), 12),
            l("8.8.8.8", Some(9.0), 4),
            l("1.1.1.1", Some(12.0), 12),
        ];
        assert_eq!(
            recommend(&r).unwrap().id,
            "cloudflare",
            "unreliable Google and the non-provider router are skipped"
        );
    }

    /// Read-only: lists adapters.
    #[test]
    fn real_adapters_list() {
        let a = adapters().unwrap();
        assert!(!a.is_empty());
    }
}
