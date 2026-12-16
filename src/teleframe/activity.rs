// Activity log (patch 4): one JSON line per registration, session start, refusal and wrong key.
// Metadata only: time, device ID, source IP, how. The file is opened in append mode for each line
// (a few lines a minute), so the Teleframe agent can rename it at any time to ship it.
use std::{fs, io::Write, path::Path};

pub fn line(t: &str, ev: &str, id: &str, ip: &str, via: &str, reason: &str) -> String {
    let mut v = serde_json::json!({ "t": t, "ev": ev, "id": id, "ip": ip });
    if !via.is_empty() {
        v["via"] = via.into();
    }
    if !reason.is_empty() {
        v["reason"] = reason.into();
    }
    v.to_string()
}

pub fn append(path: &Path, line: &str) {
    let res = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
    if let Err(err) = res {
        hbb_common::log::error!("teleframe: activity log {}: {}", path.display(), err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_json_without_empty_fields() {
        let l = line("2026-12-16T03:14:33Z", "session", "1190919", "203.0.113.7", "relay", "");
        assert_eq!(l, r#"{"ev":"session","id":"1190919","ip":"203.0.113.7","t":"2026-12-16T03:14:33Z","via":"relay"}"#);
        let l = line("t", "refused", "1", "ip", "punch", "Device limit \"x\"");
        let v: serde_json::Value = serde_json::from_str(&l).unwrap();
        assert_eq!(v["reason"], "Device limit \"x\"");
    }

    #[test]
    fn append_adds_one_line_each() {
        let p = std::env::temp_dir().join(format!("tf-activity-{}.log", std::process::id()));
        let _ = fs::remove_file(&p);
        append(&p, "a");
        append(&p, "b");
        assert_eq!(fs::read_to_string(&p).unwrap(), "a\nb\n");
        let _ = fs::remove_file(&p);
    }
}
