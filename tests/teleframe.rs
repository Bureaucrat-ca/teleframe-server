// Protocol test for the Teleframe patches: starts the built hbbs on local ports and talks to it
// the way RustDesk clients do (UDP registration, TCP punch-hole and relay requests).
use hbb_common::{
    protobuf::Message as _,
    rendezvous_proto::*,
    tcp::FramedStream,
    tokio,
    udp::FramedSocket,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    time::Duration,
};

struct Hbbs {
    child: Child,
    dir: PathBuf,
    port: u16,
    key: String,
}

impl Drop for Hbbs {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn start(name: &str, port: u16, env: &[(&str, String)]) -> Hbbs {
    let dir = std::env::temp_dir().join(format!("tf-hbbs-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hbbs"));
    cmd.current_dir(&dir).args(["-p", &port.to_string(), "-k", "_"]).env("TEST_HBBS", "no");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let child = cmd.stdout(fs::File::create(dir.join("hbbs.out")).unwrap()).spawn().unwrap();
    let pub_file = dir.join("id_ed25519.pub");
    for _ in 0..50 {
        if pub_file.exists() && fs::read_to_string(dir.join("hbbs.out")).unwrap_or_default().contains("Start") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let key = fs::read_to_string(&pub_file).unwrap().trim().to_owned();
    Hbbs { child, dir, port, key }
}

fn addr(port: u16) -> String {
    format!("127.0.0.1:{port}")
}

/// A device: registers its ID over UDP and keeps the socket to receive punch-hole requests.
async fn device(port: u16, id: &str) -> FramedSocket {
    let mut s = FramedSocket::new("127.0.0.1:0").await.unwrap();
    let mut msg = RendezvousMessage::new();
    msg.set_register_pk(RegisterPk {
        id: id.to_owned(),
        uuid: format!("uuid-{id}").into_bytes().into(),
        pk: format!("pk-{id}").into_bytes().into(),
        ..Default::default()
    });
    s.send(&msg, addr(port).parse::<std::net::SocketAddr>().unwrap()).await.unwrap();
    let (bytes, _) = s.next_timeout(3000).await.expect("register reply").unwrap();
    let reply = RendezvousMessage::parse_from_bytes(&bytes).unwrap();
    assert!(matches!(reply.union, Some(rendezvous_message::Union::RegisterPkResponse(r)) if r.result.enum_value() == Ok(register_pk_response::Result::OK)));
    s
}

/// What the device received from hbbs within a short wait, if anything.
async fn received(dev: &mut FramedSocket) -> Option<RendezvousMessage> {
    let (bytes, _) = dev.next_timeout(1500).await?.ok()?;
    RendezvousMessage::parse_from_bytes(&bytes).ok()
}

/// Sends a request over TCP and returns hbbs's answer to the requester, if any.
async fn ask(port: u16, msg: RendezvousMessage) -> Option<RendezvousMessage> {
    let mut s = FramedStream::new(addr(port), None, 3000).await.unwrap();
    s.send(&msg).await.unwrap();
    let bytes = s.next_timeout(1500).await?.ok()?;
    RendezvousMessage::parse_from_bytes(&bytes).ok()
}

fn punch(id: &str, key: &str) -> RendezvousMessage {
    let mut m = RendezvousMessage::new();
    m.set_punch_hole_request(PunchHoleRequest { id: id.into(), licence_key: key.into(), ..Default::default() });
    m
}

fn relay(id: &str, key: &str) -> RendezvousMessage {
    let mut m = RendezvousMessage::new();
    m.set_request_relay(RequestRelay {
        id: id.into(),
        uuid: "6a1c2c55-7f1e-4a5e-9d4b-2f0c1d3e4b5a".into(),
        relay_server: "127.0.0.1:1".into(),
        licence_key: key.into(),
        ..Default::default()
    });
    m
}

fn other_failure(m: Option<RendezvousMessage>) -> String {
    match m.and_then(|m| m.union) {
        Some(rendezvous_message::Union::PunchHoleResponse(r)) => r.other_failure,
        other => panic!("expected a punch hole response, got {other:?}"),
    }
}

fn refuse_reason(m: Option<RendezvousMessage>) -> String {
    match m.and_then(|m| m.union) {
        Some(rendezvous_message::Union::RelayResponse(r)) => r.refuse_reason,
        other => panic!("expected a relay response, got {other:?}"),
    }
}

/// hbbs passed the session on to the device: a punch-hole request, or, when both ends share an
/// address as they do here, a request for the device's local address.
fn is_punch_hole(m: &Option<RendezvousMessage>) -> bool {
    matches!(
        m.as_ref().and_then(|m| m.union.as_ref()),
        Some(rendezvous_message::Union::PunchHole(_) | rendezvous_message::Union::FetchLocalAddr(_))
    )
}

fn lines(p: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(p).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn caps_log_and_status() {
    let dir = std::env::temp_dir().join(format!("tf-state-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let env = [
        ("MAX_DEVICES", "2".to_owned()),
        ("MAX_NEW_PER_DAY", "5".to_owned()),
        ("DEVICES_FILE", dir.join("devices").display().to_string()),
        ("ACTIVITY_LOG", dir.join("activity.log").display().to_string()),
        ("STATUS_FILE", dir.join("status.json").display().to_string()),
        ("HELP_URL", "teleframe.io/account".to_owned()),
    ];
    let h = start("caps", 42112, &env);
    let (port, key) = (h.port, h.key.clone());
    let mut d1 = device(port, "tf000001").await;
    let mut d2 = device(port, "tf000002").await;
    let mut d3 = device(port, "tf000003").await;

    // Wrong key: refused as upstream does.
    match ask(port, punch("tf000001", "wrong")).await.and_then(|m| m.union) {
        Some(rendezvous_message::Union::PunchHoleResponse(r)) => {
            assert_eq!(r.failure.enum_value(), Ok(punch_hole_response::Failure::LICENSE_MISMATCH))
        }
        other => panic!("{other:?}"),
    }
    // Two devices fit; the third is refused with our message, shown by the client.
    let r = ask(port, punch("tf000001", &key)).await;
    assert!(r.is_none(), "{r:?}");
    assert!(is_punch_hole(&received(&mut d1).await));
    assert!(ask(port, punch("tf000002", &key)).await.is_none());
    assert!(is_punch_hole(&received(&mut d2).await));
    assert_eq!(other_failure(ask(port, punch("tf000003", &key)).await), "Device limit reached (2 devices). See teleframe.io/account");
    assert!(received(&mut d3).await.is_none());
    // Asking for a relay directly does not get around the cap or the key.
    assert_eq!(refuse_reason(ask(port, relay("tf000003", &key)).await), "Device limit reached (2 devices). See teleframe.io/account");
    assert_eq!(refuse_reason(ask(port, relay("tf000001", "wrong")).await), "Key mismatch");
    // A known device keeps working.
    assert!(ask(port, punch("tf000001", &key)).await.is_none());
    assert!(is_punch_hole(&received(&mut d1).await));
    // Removed by the customer (hold): refused, still counted.
    fs::write(dir.join("devices"), "tf000002\thold\t2026-12-01\n").unwrap();
    assert_eq!(other_failure(ask(port, punch("tf000002", &key)).await), "This device was removed from the account. See teleframe.io/account");

    let local = fs::read_to_string(dir.join("devices.local")).unwrap();
    assert!(local.contains("tf000001\t") && !local.contains("tf000002\t") && !local.contains("tf000003\t"));

    let log = lines(&dir.join("activity.log"));
    let count = |ev: &str| log.iter().filter(|l| l["ev"] == ev).count();
    assert_eq!(count("register"), 3);
    assert_eq!(count("bad_key"), 2);
    assert_eq!(count("session"), 2, "the repeated session to tf000001 is counted once");
    assert_eq!(count("refused"), 3);
    assert!(log.iter().all(|l| l["ip"] == "127.0.0.1" && l["t"].as_str().unwrap().ends_with('Z')));

    tokio::time::sleep(Duration::from_secs(11)).await;
    let status: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("status.json")).unwrap()).unwrap();
    assert_eq!(status["version"], "1.1.16-tf.1");
    assert_eq!(status["online"], 3);
    assert_eq!(status["registered"], 3);
    assert_eq!(status["devices"], 2);
    assert_eq!(status["sessions_today"], 2);
    assert_eq!(status["cap_hits_today"], 3);
    assert_eq!(status["bad_key_today"], 2);
    drop(h);
    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_settings_behaves_like_upstream() {
    let h = start("upstream", 42212, &[]);
    let (port, key) = (h.port, h.key.clone());
    let mut devs = Vec::new();
    for i in 1..=3 {
        devs.push(device(port, &format!("tf10000{i}")).await);
    }
    for (i, d) in devs.iter_mut().enumerate() {
        assert!(ask(port, punch(&format!("tf10000{}", i + 1), &key)).await.is_none());
        assert!(is_punch_hole(&received(d).await));
    }
    // Upstream forwards a TCP relay request to the device without checking the key.
    assert!(ask(port, relay("tf100001", "wrong")).await.is_none());
    assert!(matches!(received(&mut devs[0]).await.and_then(|m| m.union), Some(rendezvous_message::Union::RequestRelay(_))));
    let names: Vec<String> = fs::read_dir(&h.dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(!names.iter().any(|n| n.contains("status") || n.contains("activity") || n.contains("devices")), "{names:?}");
}
