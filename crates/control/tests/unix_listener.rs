#![cfg(unix)]

use screencraft_control::{request, ControlCapabilities, Listener, Reply, Request, Snapshot};
use serde_json::{json, Value};
use std::fs::{self, DirBuilder};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CHILD_HOME: &str = "SCREENCRAFT_LISTENER_TEST_HOME";
const WAIT: Duration = Duration::from_secs(3);

struct TestHome(PathBuf);

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait_for<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(result) = poll() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the Unix socket"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn unix_listener_round_trip() {
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        exercise_listener(PathBuf::from(home));
        return;
    }

    // Keep HOME local to the child so other tests and a running app are unaffected.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("sc-{}-{stamp:x}", std::process::id()));
    DirBuilder::new().mode(0o700).create(&path).unwrap();
    let home = TestHome(path);
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "unix_listener_round_trip", "--nocapture"])
        .env("HOME", &home.0)
        .env(CHILD_HOME, &home.0)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}

fn exercise_listener(home: PathBuf) {
    let directory = home.join(".screencraft");
    let socket = directory.join("control.sock");
    let initial = Listener::spawn(|| {}).unwrap();
    wait_for(|| UnixStream::connect(&socket).ok());
    assert_eq!(
        fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
        0o700
    );
    drop(initial);
    assert!(!socket.exists());

    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Listener::spawn(|| {}).is_err());
    assert!(!socket.exists());
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();

    // A previous process can leave its socket file behind after a crash.
    drop(UnixListener::bind(&socket).unwrap());
    assert!(fs::symlink_metadata(&socket)
        .unwrap()
        .file_type()
        .is_socket());
    let listener = Listener::spawn(|| {}).unwrap();
    let mut client = wait_for(|| UnixStream::connect(&socket).ok());
    client.set_read_timeout(Some(WAIT)).unwrap();
    client.set_write_timeout(Some(WAIT)).unwrap();

    assert!(Listener::spawn(|| {}).is_err());

    client
        .write_all(b"{\"command\":\"stop\",\"recording_id\":\"example\"}\n")
        .unwrap();
    let (command, responder) = listener.commands.recv_timeout(WAIT).unwrap();
    assert!(matches!(command, Request::Stop { recording_id } if recording_id == "example"));
    responder
        .send(Reply::Ok(Snapshot {
            state: "saved",
            recording_id: Some("example".to_string()),
            duration_ms: 123,
            project_path: Some("recording.screencraft".into()),
            screen_path: Some("screen.mp4".into()),
            control: None,
        }))
        .unwrap();
    let mut response = String::new();
    BufReader::new(client).read_line(&mut response).unwrap();
    assert!(response.ends_with('\n'));
    assert_eq!(
        serde_json::from_str::<Value>(&response).unwrap(),
        json!({
            "ok": {
                "state": "saved",
                "recording_id": "example",
                "duration_ms": 123,
                "project_path": "recording.screencraft",
                "screen_path": "screen.mp4"
            }
        })
    );

    let mut cancelled = UnixStream::connect(&socket).unwrap();
    cancelled.write_all(b"{\"command\":\"start\"}\n").unwrap();
    let (command, responder) = listener.commands.recv_timeout(WAIT).unwrap();
    assert!(matches!(command, Request::Start));
    drop(cancelled);
    wait_for(|| responder.is_closed().then_some(()));

    drop(listener);
    assert!(!socket.exists());

    let listener = Listener::spawn(|| {}).unwrap();
    std::thread::scope(|scope| {
        let client = scope.spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                tokio::time::timeout(WAIT, request::<Value>(&Request::Status))
                    .await
                    .unwrap()
                    .unwrap()
            })
        });
        let (command, responder) = listener.commands.recv_timeout(WAIT).unwrap();
        assert!(matches!(command, Request::Status));
        responder
            .send(Reply::Ok(Snapshot {
                state: "idle",
                recording_id: None,
                duration_ms: 0,
                project_path: None,
                screen_path: None,
                control: Some(ControlCapabilities::for_desktop()),
            }))
            .unwrap();
        let status = client.join().unwrap();
        assert_eq!(status["state"], "idle");
        assert_eq!(status["control"], json!(ControlCapabilities::for_desktop()));
    });
}
