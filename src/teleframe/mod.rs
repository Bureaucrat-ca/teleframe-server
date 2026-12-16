// Teleframe patches for hbbs: status file, device caps, daily new-device cap, activity log.
// Unofficial; not affiliated with RustDesk. Each part is off unless its setting is in the
// environment, and with none set hbbs behaves exactly like upstream:
//   STATUS_FILE      path of the status file (patch 1)
//   MAX_DEVICES      devices that may be reached with the key (patch 2)
//   DEVICES_FILE     known devices, written by the Teleframe agent (patch 2)
//   MAX_NEW_PER_DAY  new devices per UTC day (patch 3)
//   HELP_URL         appended to refusal messages, e.g. teleframe.io/account
//   ACTIVITY_LOG     path of the JSON-lines activity log (patch 4)
pub mod activity;
pub mod caps;
pub mod status;

use crate::peer::PeerMap;
use hbb_common::{
    log,
    tokio::{self, sync::Mutex},
    try_into_v4,
};
use once_cell::sync::Lazy;
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-tf.1");
const SAME_SESSION: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Daily {
    day: String,
    sessions: usize,
    cap_hits: usize,
    bad_key: usize,
}

struct Tf {
    caps: caps::Caps,
    log: Option<PathBuf>,
    daily: Daily,
    recent: HashMap<(String, String), Instant>,
}

static CAPS_ON: AtomicBool = AtomicBool::new(false);

static TF: Lazy<Mutex<Tf>> = Lazy::new(|| {
    let caps = caps::Caps::from_env();
    CAPS_ON.store(caps.enabled(), Ordering::SeqCst);
    let log = std::env::var("ACTIVITY_LOG").ok().filter(|s| !s.is_empty()).map(PathBuf::from);
    log::info!(
        "teleframe {}: max_devices={:?} max_new_per_day={:?} activity_log={:?}",
        VERSION,
        caps.max_devices,
        caps.max_new_per_day,
        log
    );
    Mutex::new(Tf { caps, log, daily: Daily::default(), recent: HashMap::new() })
});

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

fn ip_of(addr: SocketAddr) -> String {
    try_into_v4(addr).ip().to_string()
}

impl Tf {
    fn roll(&mut self) -> &mut Daily {
        let day = today();
        if self.daily.day != day {
            self.daily = Daily { day, ..Default::default() };
            self.recent.retain(|_, t| t.elapsed() < SAME_SESSION);
        }
        &mut self.daily
    }

    fn write(&self, ev: &str, id: &str, ip: &str, via: &str, reason: &str) {
        if let Some(path) = &self.log {
            activity::append(path, &activity::line(&now(), ev, id, ip, via, reason));
        }
    }
}

/// Reads the settings once, at start.
pub fn init() {
    Lazy::force(&TF);
}

pub fn caps_enabled() -> bool {
    CAPS_ON.load(Ordering::SeqCst)
}

/// A keyed session to an online device `id` is starting. Returns the refusal text, if refused.
pub async fn session(id: &str, addr: SocketAddr, via: &str) -> Option<String> {
    let mut tf = TF.lock().await;
    let ip = ip_of(addr);
    tf.roll();
    // One controller often asks twice for the same session (punch hole, then relay): count it once.
    let key = (ip.clone(), id.to_owned());
    let repeat = tf.recent.get(&key).map_or(false, |t| t.elapsed() < SAME_SESSION);
    tf.recent.insert(key, Instant::now());
    let decision = if tf.caps.enabled() {
        tf.caps.reload();
        tf.caps.decide(id, &today())
    } else {
        caps::Decision::Allow { new: false }
    };
    match decision {
        caps::Decision::Allow { .. } => {
            if !repeat {
                tf.roll().sessions += 1;
                tf.write("session", id, &ip, via, "");
            }
            None
        }
        caps::Decision::Refuse(reason) => {
            tf.roll().cap_hits += 1;
            tf.write("refused", id, &ip, via, &reason);
            log::warn!("teleframe: refused session to {} from {}: {}", id, ip, reason);
            Some(reason)
        }
    }
}

/// A request carried the wrong key.
pub async fn bad_key(id: &str, addr: SocketAddr, via: &str) {
    let mut tf = TF.lock().await;
    tf.roll().bad_key += 1;
    tf.write("bad_key", id, &ip_of(addr), via, "");
}

/// A `RequestRelay` sent to hbbs, which upstream forwards without checking the key. Checked only
/// when the caps are on, so that the caps cannot be skipped by asking for a relay directly.
pub async fn relay_request(id: &str, given: &str, key: &str, addr: SocketAddr) -> Option<String> {
    if !caps_enabled() {
        return None;
    }
    if !key.is_empty() && given != key {
        bad_key(id, addr, "relay").await;
        return Some("Key mismatch".to_owned());
    }
    session(id, addr, "relay").await
}

/// A device registered for the first time, or with a new key or IP address.
pub async fn register(id: &str, addr: SocketAddr) {
    let tf = TF.lock().await;
    tf.write("register", id, &ip_of(addr), "", "");
}

/// Writes STATUS_FILE every 10 s, when set.
pub fn spawn_status(pm: PeerMap, online_within: Duration) {
    let Some(path) = std::env::var("STATUS_FILE").ok().filter(|s| !s.is_empty()).map(PathBuf::from) else {
        return;
    };
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        loop {
            tick.tick().await;
            let online = pm.count_online(online_within).await;
            let registered = pm.db.count_peers().await.unwrap_or(-1);
            let s = {
                let mut tf = TF.lock().await;
                tf.caps.reload();
                let day = tf.roll().day.clone();
                status::Status {
                    version: VERSION.to_owned(),
                    at: now(),
                    online,
                    registered,
                    devices: tf.caps.devices(),
                    new_today: tf.caps.new_on(&day),
                    cap_hits_today: tf.daily.cap_hits,
                    sessions_today: tf.daily.sessions,
                    bad_key_today: tf.daily.bad_key,
                }
            };
            if let Err(err) = status::write(&path, &s) {
                log::error!("teleframe: status file {}: {}", path.display(), err);
            }
        }
    });
}
