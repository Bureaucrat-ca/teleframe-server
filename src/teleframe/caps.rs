// Device caps, checked when a session starts (docs: teleframe PATCHES.md, patches 2 and 3).
//
// A "device" is a machine someone connected to with the server key. Registration is not counted:
// it carries no key, so strangers could fill a registration cap, and the stock client handles a
// refused registration badly. At session start only key holders get here, and the client shows
// our refusal text to the person connecting.
//
// Known devices come from two places:
// - DEVICES_FILE, written by the Teleframe agent from the control plane: `id<TAB>allow|hold<TAB>date`
//   per line (date = UTC day first reached). `hold` = removed by the customer: still counts toward
//   the cap, cannot be reached.
// - devices.local beside it: devices this hbbs admitted that the file does not list yet
//   (`id<TAB>date`). Lines the file has caught up with are dropped when it reloads.
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::PathBuf,
    time::SystemTime,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow { new: bool },
    Refuse(String),
}

#[derive(Debug, Clone, PartialEq)]
enum State {
    Allow,
    Hold,
}

#[derive(Debug, Default)]
pub struct Caps {
    pub max_devices: Option<usize>,
    pub max_new_per_day: Option<usize>,
    help: String,
    devices_file: Option<PathBuf>,
    file_mtime: Option<SystemTime>,
    file: HashMap<String, (State, String)>,
    local: HashMap<String, String>,
}

fn env_usize(name: &str) -> Option<usize> {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

impl Caps {
    pub fn from_env() -> Self {
        let mut caps = Self::new(
            env_usize("MAX_DEVICES"),
            env_usize("MAX_NEW_PER_DAY"),
            std::env::var("DEVICES_FILE").ok().filter(|s| !s.is_empty()).map(PathBuf::from),
            std::env::var("HELP_URL").unwrap_or_default(),
        );
        caps.reload();
        caps
    }

    pub fn new(
        max_devices: Option<usize>,
        max_new_per_day: Option<usize>,
        devices_file: Option<PathBuf>,
        help_url: String,
    ) -> Self {
        let help = if help_url.is_empty() { String::new() } else { format!(" See {help_url}") };
        let mut caps = Self { max_devices, max_new_per_day, help, devices_file, ..Default::default() };
        caps.local = caps.read_local();
        caps
    }

    pub fn enabled(&self) -> bool {
        self.max_devices.is_some() || self.max_new_per_day.is_some()
    }

    fn local_path(&self) -> Option<PathBuf> {
        self.devices_file.as_ref().map(|f| f.with_file_name("devices.local"))
    }

    fn read_local(&self) -> HashMap<String, String> {
        let Some(path) = self.local_path() else { return HashMap::new() };
        let text = fs::read_to_string(path).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let mut parts = l.split('\t');
                let id = parts.next()?.trim();
                let date = parts.next()?.trim();
                (!id.is_empty() && !date.is_empty()).then(|| (id.to_owned(), date.to_owned()))
            })
            .collect()
    }

    /// Re-reads DEVICES_FILE when its modification time changed. Cheap enough to call per session.
    pub fn reload(&mut self) {
        let Some(path) = self.devices_file.clone() else { return };
        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        if mtime.is_none() || mtime == self.file_mtime {
            return;
        }
        let Ok(text) = fs::read_to_string(&path) else { return };
        self.file_mtime = mtime;
        self.file = parse_devices(&text);
        let before = self.local.len();
        let file = &self.file;
        self.local.retain(|id, _| !file.contains_key(id));
        if self.local.len() != before {
            self.write_local();
        }
    }

    fn write_local(&self) {
        let Some(path) = self.local_path() else { return };
        let body: String = self.local.iter().map(|(id, d)| format!("{id}\t{d}\n")).collect();
        let tmp = path.with_extension("tmp");
        if fs::write(&tmp, body).and_then(|_| fs::rename(&tmp, &path)).is_err() {
            hbb_common::log::error!("teleframe: cannot write {}", path.display());
        }
    }

    fn append_local(&self, id: &str, date: &str) {
        let Some(path) = self.local_path() else { return };
        let res = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(format!("{id}\t{date}\n").as_bytes()));
        if res.is_err() {
            hbb_common::log::error!("teleframe: cannot append to {}", path.display());
        }
    }

    pub fn devices(&self) -> usize {
        self.file.len() + self.local.len()
    }

    pub fn new_on(&self, day: &str) -> usize {
        self.file.values().filter(|(_, d)| d == day).count()
            + self.local.values().filter(|d| *d == day).count()
    }

    /// Whether a keyed session to `id` may start on UTC day `today`; admits it when it may.
    pub fn decide(&mut self, id: &str, today: &str) -> Decision {
        match self.file.get(id) {
            Some((State::Allow, _)) => return Decision::Allow { new: false },
            Some((State::Hold, _)) => {
                return Decision::Refuse(format!("This device was removed from the account.{}", self.help))
            }
            None => {}
        }
        if self.local.contains_key(id) {
            return Decision::Allow { new: false };
        }
        if let Some(max) = self.max_devices {
            if self.devices() >= max {
                return Decision::Refuse(format!("Device limit reached ({max} devices).{}", self.help));
            }
        }
        if let Some(max) = self.max_new_per_day {
            if self.new_on(today) >= max {
                return Decision::Refuse(format!(
                    "Daily limit of new devices reached ({max}). Try again tomorrow (UTC).{}",
                    self.help
                ));
            }
        }
        self.local.insert(id.to_owned(), today.to_owned());
        self.append_local(id, today);
        Decision::Allow { new: true }
    }
}

fn parse_devices(text: &str) -> HashMap<String, (State, String)> {
    text.lines()
        .filter_map(|l| {
            let mut parts = l.split('\t');
            let id = parts.next()?.trim();
            let state = match parts.next()?.trim() {
                "allow" => State::Allow,
                "hold" => State::Hold,
                _ => return None,
            };
            let date = parts.next().unwrap_or("").trim();
            (!id.is_empty()).then(|| (id.to_owned(), (state, date.to_owned())))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tf-caps-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn disabled_without_settings() {
        assert!(!Caps::new(None, None, None, String::new()).enabled());
        assert!(Caps::new(Some(20), None, None, String::new()).enabled());
    }

    #[test]
    fn device_cap_refuses_new_but_keeps_known() {
        let mut c = Caps::new(Some(2), None, None, String::new());
        assert_eq!(c.decide("111111", "2026-12-16"), Decision::Allow { new: true });
        assert_eq!(c.decide("222222", "2026-12-16"), Decision::Allow { new: true });
        assert!(matches!(c.decide("333333", "2026-12-16"), Decision::Refuse(m) if m.contains("Device limit reached (2 devices)")));
        assert_eq!(c.decide("111111", "2026-12-17"), Decision::Allow { new: false });
    }

    #[test]
    fn daily_cap_rolls_over_at_utc_midnight() {
        let mut c = Caps::new(None, Some(2), None, String::new());
        assert_eq!(c.decide("100001", "2026-12-16"), Decision::Allow { new: true });
        assert_eq!(c.decide("100002", "2026-12-16"), Decision::Allow { new: true });
        assert!(matches!(c.decide("100003", "2026-12-16"), Decision::Refuse(m) if m.contains("Daily limit")));
        assert_eq!(c.decide("100003", "2026-12-17"), Decision::Allow { new: true });
    }

    #[test]
    fn file_devices_count_and_hold_is_refused_but_counted() {
        let d = dir("file");
        let f = d.join("devices");
        fs::write(&f, "100001\tallow\t2026-12-01\n100002\thold\t2026-12-02\nbad line\n").unwrap();
        let mut c = Caps::new(Some(3), None, Some(f), "teleframe.io/account".into());
        c.reload();
        assert_eq!(c.devices(), 2);
        assert_eq!(c.decide("100001", "2026-12-16"), Decision::Allow { new: false });
        assert!(matches!(c.decide("100002", "2026-12-16"), Decision::Refuse(m) if m.contains("removed") && m.ends_with("See teleframe.io/account")));
        assert_eq!(c.decide("100003", "2026-12-16"), Decision::Allow { new: true });
        assert!(matches!(c.decide("100004", "2026-12-16"), Decision::Refuse(_)));
    }

    #[test]
    fn admissions_survive_restart_and_leave_local_once_synced() {
        let d = dir("local");
        let f = d.join("devices");
        let mut c = Caps::new(Some(20), Some(3), Some(f.clone()), String::new());
        c.decide("100001", "2026-12-16");
        c.decide("100002", "2026-12-16");
        // restart: local admissions are still known and still count toward today
        let mut c = Caps::new(Some(20), Some(3), Some(f.clone()), String::new());
        assert_eq!(c.new_on("2026-12-16"), 2);
        // the agent syncs 100001 into the file: it leaves devices.local
        fs::write(&f, "100001\tallow\t2026-12-16\n").unwrap();
        c.reload();
        assert_eq!(fs::read_to_string(d.join("devices.local")).unwrap(), "100002\t2026-12-16\n");
        assert_eq!(c.new_on("2026-12-16"), 2);
        // the customer removes 100001 and the hold expires: absent from the file, it is new again
        fs::write(&f, "\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        filetime_bump(&f);
        c.reload();
        assert_eq!(c.decide("100001", "2026-12-17"), Decision::Allow { new: true });
    }

    // Some file systems keep a coarse mtime; make sure the rewrite is seen as a change.
    fn filetime_bump(f: &Path) {
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        let file = fs::OpenOptions::new().write(true).open(f).unwrap();
        file.set_modified(later).unwrap();
    }
}
