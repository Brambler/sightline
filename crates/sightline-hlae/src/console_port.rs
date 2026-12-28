//! Checks that CS2's remote console is off.
//!
//! Sightline starts CS2 with [`crate::cmdline::NO_REMOTE_CONSOLE`]. This
//! looks whether that worked, in case a CS2 update changes it: **every
//! function that starts CS2 calls [`check_after_launch`]** once HLAE has run,
//! and the app shows what [`take_notices`] gives.

use std::net::SocketAddr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};

use crate::launch::{cs2_pids, quiet};

/// The TCP port of CS2's remote console.
pub const CONSOLE_PORT: u16 = 29000;

/// How often and how many times to look: for CS2's first minute.
const LOOK_EVERY: Duration = Duration::from_secs(5);
const LOOKS: u32 = 12;

/// Something the app should log, and show when `warn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub warn: bool,
}

static NOTICES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());

/// What was found since the last call.
pub fn take_notices() -> Vec<Notice> {
    std::mem::take(&mut *NOTICES.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Look at the running CS2's ports for the next minute or until it closes,
/// on a thread of its own.
pub fn check_after_launch() {
    let look = || {
        let mut check = Check::default();
        let mut seen = false;
        for _ in 0..LOOKS {
            std::thread::sleep(LOOK_EVERY);
            let Ok(pids) = cs2_pids() else { continue };
            if pids.is_empty() {
                if seen {
                    // Closed. The next one may be the player's own.
                    return;
                }
                continue;
            }
            seen = true;
            let found = check.look(&pids, tcp_listeners());
            NOTICES
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(found);
        }
    };
    // Without the thread CS2 still runs; only the check is missing.
    let _ = std::thread::Builder::new()
        .name("cs2-ports".into())
        .spawn(look);
}

/// One launch's check: each port, and a failing look, is told once.
#[derive(Default)]
struct Check {
    told: Vec<u16>,
    failed: bool,
}

impl Check {
    fn look(&mut self, cs2: &[u32], listeners: Result<Vec<Listener>>) -> Vec<Notice> {
        let all = match listeners {
            Ok(all) => all,
            Err(_) if self.failed => return Vec::new(),
            Err(e) => {
                self.failed = true;
                return vec![Notice {
                    text: format!("could not check which ports CS2 opened: {e:#}"),
                    warn: false,
                }];
            }
        };
        let mut notices = Vec::new();
        for port in open_ports(&all, cs2) {
            if !self.told.contains(&port) {
                self.told.push(port);
                notices.push(notice(port));
            }
        }
        notices
    }
}

fn notice(port: u16) -> Notice {
    if port == CONSOLE_PORT {
        Notice {
            text: format!(
                "CS2's remote console is on (port {port}), although Sightline switched it off. \
                 Close CS2 when you are done."
            ),
            warn: true,
        }
    } else {
        Notice {
            text: format!("CS2 listens on TCP port {port}"),
            warn: false,
        }
    }
}

/// A TCP port some process listens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Listener {
    addr: SocketAddr,
    pid: u32,
}

/// The ports `pids` listen on, sorted, without loopback ones.
fn open_ports(all: &[Listener], pids: &[u32]) -> Vec<u16> {
    let mut ports: Vec<u16> = all
        .iter()
        .filter(|l| pids.contains(&l.pid) && !l.addr.ip().to_canonical().is_loopback())
        .map(|l| l.addr.port())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

/// Every listening TCP port on this computer, from `netstat`.
fn tcp_listeners() -> Result<Vec<Listener>> {
    let out = quiet("netstat")
        .arg("-ano")
        .output()
        .context("running netstat")?;
    if !out.status.success() {
        bail!("netstat failed ({})", out.status);
    }
    Ok(parse_netstat(&String::from_utf8_lossy(&out.stdout)))
}

/// `  TCP    1.2.3.4:80       0.0.0.0:0    LISTENING    1234`. The state is
/// in Windows' language, so a listener is known by its foreign port, 0.
fn parse_netstat(out: &str) -> Vec<Listener> {
    out.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 5 || !f[0].eq_ignore_ascii_case("TCP") || !f[2].ends_with(":0") {
                return None;
            }
            Some(Listener {
                addr: parse_addr(f[1])?,
                pid: f.last()?.parse().ok()?,
            })
        })
        .collect()
}

/// `1.2.3.4:80`, `[::]:80` or `[fe80::1%12]:80`.
fn parse_addr(s: &str) -> Option<SocketAddr> {
    let (ip, port) = s.rsplit_once(':')?;
    let ip = ip.trim_start_matches('[').trim_end_matches(']');
    let ip = ip.split('%').next()?;
    Some(SocketAddr::new(ip.parse().ok()?, port.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETSTAT: &str = "
Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    192.168.0.5:50001      0.0.0.0:0              LISTENING       41
  TCP    127.0.0.1:27060        0.0.0.0:0              LISTENING       41
  TCP    192.168.0.5:50111      1.2.3.4:443            ESTABLISHED     41
  TCP    0.0.0.0:445            0.0.0.0:0              LISTENING       4
  TCP    [fe80::1%12]:50001     [::]:0                 ABH\u{fffd}REN         41
  TCP    [::1]:5000             [::]:0                 LISTENING       41
  TCP    [fe80::1%12]:50002     [::]:0                 LISTENING       41
  UDP    0.0.0.0:27005          *:*                                    41
";

    #[test]
    fn netstat_shows_the_ports_a_process_opened() {
        let all = parse_netstat(NETSTAT);
        assert_eq!(all.len(), 6);
        assert_eq!(open_ports(&all, &[41]), [50001, 50002]);
        assert_eq!(open_ports(&all, &[4]), [445]);
        assert!(open_ports(&all, &[7]).is_empty());
    }

    #[test]
    fn windows_lists_a_listening_port() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mine = Listener {
            addr: l.local_addr().unwrap(),
            pid: std::process::id(),
        };
        assert!(tcp_listeners().unwrap().contains(&mine));
    }

    #[test]
    fn only_the_console_port_warns_and_each_port_is_told_once() {
        let mut c = Check::default();
        assert!(c.look(&[7], Ok(parse_netstat(NETSTAT))).is_empty());
        let n = c.look(&[41], Ok(parse_netstat(NETSTAT)));
        assert_eq!(n.len(), 2, "{n:?}");
        assert!(!n[0].warn && n[0].text.ends_with("port 50001"), "{n:?}");
        assert!(!n[1].warn && n[1].text.ends_with("port 50002"), "{n:?}");
        assert!(c.look(&[41], Ok(parse_netstat(NETSTAT))).is_empty());
        assert!(notice(CONSOLE_PORT).warn);
    }

    #[test]
    fn a_check_that_fails_is_told_once_without_a_warning() {
        let mut c = Check::default();
        let n = c.look(&[41], Err(anyhow::anyhow!("no netstat")));
        assert!(n.len() == 1 && !n[0].warn, "{n:?}");
        assert!(c.look(&[41], Err(anyhow::anyhow!("no netstat"))).is_empty());
    }
}
