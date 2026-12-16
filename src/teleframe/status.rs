// Status file (patch 1): hbbs writes STATUS_FILE every 10 s (temp file, then rename) for the
// Teleframe agent. A file rather than an HTTP endpoint: no port per instance, nothing to secure.
use std::{fs, path::Path};

#[derive(Debug, Default, Clone, serde_derive::Serialize)]
pub struct Status {
    pub version: String,
    pub at: String,
    pub online: usize,
    pub registered: i64,
    pub devices: usize,
    pub new_today: usize,
    pub cap_hits_today: usize,
    pub sessions_today: usize,
    pub bad_key_today: usize,
}

pub fn write(path: &Path, status: &Status) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(status)?)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_whole_json_and_leaves_no_temp_file() {
        let d = std::env::temp_dir().join(format!("tf-status-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let p = d.join("status.json");
        let s = Status { version: "1.1.16-tf.1".into(), online: 3, registered: 14, ..Default::default() };
        write(&p, &s).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["online"], 3);
        assert_eq!(v["registered"], 14);
        assert_eq!(v["version"], "1.1.16-tf.1");
        assert!(!d.join("status.tmp").exists());
        let _ = fs::remove_dir_all(&d);
    }
}
