//! Each local connection carries one newline-delimited JSON request and reply.
//! All recording decisions run on the desktop UI thread.
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{io, path::PathBuf, sync::mpsc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

const MAX_FRAME: u64 = 1024 * 1024;
const OPEN_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSED_APP: &str =
    "Cannot connect to ScreenCraft. Open the desktop app and select \"Allow agent recording\" on the recorder bar.";

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Start,
    Status,
    Stop {
        recording_id: String,
    },
    ListDisplays(ListDisplaysParams),
    SetCaptureArea(CaptureArea),
}

#[derive(Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ListDisplaysParams {}

/// A rectangle in physical pixels relative to the selected display's top-left corner.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CaptureArea {
    /// Display ID returned by list_displays.
    #[cfg_attr(feature = "schemars", schemars(range(min = 0, max = 4_294_967_295u32)))]
    pub display_id: u32,
    /// Horizontal offset in physical pixels from the display's left edge.
    #[cfg_attr(feature = "schemars", schemars(range(min = 0, max = 4_294_967_295u32)))]
    pub x: u32,
    /// Vertical offset in physical pixels from the display's top edge.
    #[cfg_attr(feature = "schemars", schemars(range(min = 0, max = 4_294_967_295u32)))]
    pub y: u32,
    /// Width in physical pixels.
    #[serde(deserialize_with = "deserialize_dimension")]
    #[cfg_attr(feature = "schemars", schemars(range(min = 2, max = 4_294_967_295u32)))]
    pub width: u32,
    /// Height in physical pixels.
    #[serde(deserialize_with = "deserialize_dimension")]
    #[cfg_attr(feature = "schemars", schemars(range(min = 2, max = 4_294_967_295u32)))]
    pub height: u32,
}

fn deserialize_dimension<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let dimension = u32::deserialize(deserializer)?;
    if dimension < 2 {
        return Err(serde::de::Error::custom(
            "capture dimensions must be at least 2 pixels",
        ));
    }
    Ok(dimension)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct ControlDisplay {
    pub display_id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct DisplayList {
    pub displays: Vec<ControlDisplay>,
}

/// Version of the local desktop control protocol, independent of the MCP version.
pub const CONTROL_PROTOCOL_VERSION: u32 = 1;
pub const RECORDING_TOOLS: [&str; 3] =
    ["get_recording_status", "start_recording", "stop_recording"];
pub const CAPTURE_AREA_TOOLS: [&str; 2] = ["list_displays", "set_capture_area"];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ControlCapabilities {
    pub protocol_version: u32,
    /// MCP tool names supported by this desktop build and platform.
    pub tools: Vec<String>,
}

impl ControlCapabilities {
    pub fn for_desktop() -> Self {
        let mut tools: Vec<_> = RECORDING_TOOLS.into_iter().map(String::from).collect();
        if cfg!(any(windows, target_os = "macos")) {
            tools.extend(CAPTURE_AREA_TOOLS.map(String::from));
        }
        Self {
            protocol_version: CONTROL_PROTOCOL_VERSION,
            tools,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub state: &'static str,
    pub recording_id: Option<String>,
    pub duration_ms: u64,
    pub project_path: Option<PathBuf>,
    pub screen_path: Option<PathBuf>,
    /// Only the read-only status query carries capability discovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control: Option<ControlCapabilities>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Ok(Snapshot),
    Displays(DisplayList),
    CaptureArea(CaptureArea),
    Error(String),
}

pub type Responder = oneshot::Sender<Reply>;
pub type Command = (Request, Responder);

pub struct Listener {
    pub commands: mpsc::Receiver<Command>,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<io::Result<()>>>,
}

impl Listener {
    pub fn spawn(wake_ui: impl Fn() + Send + Sync + 'static) -> io::Result<Self> {
        let (send, commands) = mpsc::channel();
        let (shutdown, done) = oneshot::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let dispatch: Dispatch = std::sync::Arc::new(move |command| {
            send.send(command)
                .map_err(|_| io::Error::other("ScreenCraft closed"))?;
            wake_ui();
            Ok(())
        });
        let thread = std::thread::Builder::new()
            .name("screencraft-control".into())
            .spawn(move || {
                let run = || -> io::Result<()> {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?;
                    runtime.block_on(async {
                        let ready = move || {
                            let _ = ready.send(());
                        };
                        #[cfg(windows)]
                        let accept = windows::listen(dispatch, ready);
                        #[cfg(unix)]
                        let accept = unix::listen(dispatch, ready);
                        tokio::select! { result = accept => result, _ = done => Ok(()) }
                    })
                };
                let result = run();
                if let Err(e) = &result {
                    eprintln!("ScreenCraft local recording control unavailable: {e}");
                }
                result
            })?;
        if started.recv().is_err() {
            return Err(match thread.join() {
                Ok(Err(error)) => error,
                _ => io::Error::other("ScreenCraft control listener exited during startup"),
            });
        }
        Ok(Self {
            commands,
            shutdown: Some(shutdown),
            thread: Some(thread),
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Wait for the worker to drop its runtime, including outstanding connections.
        // This releases the endpoint before a replacement listener is started.
        self.shutdown.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Dispatch = std::sync::Arc<dyn Fn(Command) -> io::Result<()> + Send + Sync>;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ClientReply<T> {
    Ok(T),
    Displays(T),
    CaptureArea(T),
    Error(String),
}

/// Submit a request to the same-user desktop app. Dropping this future closes its connection.
/// A pending response may take as long as it takes the desktop app to save the recording.
pub async fn request<T: DeserializeOwned>(request: &Request) -> io::Result<T> {
    #[cfg(windows)]
    let stream = windows::connect();
    #[cfg(unix)]
    let stream = unix::connect();
    let mut stream = tokio::time::timeout(OPEN_TIMEOUT, stream)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, CLOSED_APP))??;
    let frame = encode_frame(request)?;
    tokio::time::timeout(OPEN_TIMEOUT, stream.write_all(&frame))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "ScreenCraft did not accept the request",
            )
        })??;
    let data = read_frame(&mut BufReader::new(stream.take(MAX_FRAME + 1))).await?;
    match serde_json::from_slice::<ClientReply<T>>(&data)? {
        ClientReply::Ok(data) | ClientReply::Displays(data) | ClientReply::CaptureArea(data) => {
            Ok(data)
        }
        ClientReply::Error(error) => Err(io::Error::other(error)),
    }
}

fn encode_frame(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut data = serde_json::to_vec(value)?;
    data.push(b'\n');
    if data.len() as u64 > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ScreenCraft control frame is too large",
        ));
    }
    Ok(data)
}

async fn read_frame(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).await?;
    if line.len() as u64 > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ScreenCraft control frame is too large",
        ));
    }
    if !line.ends_with(b"\n") {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "ScreenCraft closed the connection before sending a complete message",
        ));
    }
    Ok(line)
}

async fn serve(mut stream: impl AsyncRead + AsyncWrite + Unpin, dispatch: Dispatch) {
    let mut reader = BufReader::new((&mut stream).take(MAX_FRAME + 1));
    let Ok(Ok(line)) = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut reader)).await
    else {
        return;
    };
    let reply = match serde_json::from_slice::<Request>(&line) {
        Ok(request) => {
            let (send, receive) = oneshot::channel();
            tokio::select! {
                biased;
                // This connection carries just one request. EOF drops the queued responder.
                _ = reader.read_u8() => return,
                reply = async {
                    dispatch((request, send)).ok()?;
                    receive.await.ok()
                } => match reply {
                    Some(answer) => answer,
                    None => return,
                },
            }
        }
        Err(e) => Reply::Error(format!("Invalid recording request: {e}")),
    };
    if let Ok(bytes) = encode_frame(&reply) {
        let _ = tokio::time::timeout(OPEN_TIMEOUT, stream.write_all(&bytes)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_advertises_platform_tools_in_a_legacy_readable_reply() {
        let reply = Reply::Ok(Snapshot {
            state: "idle",
            recording_id: None,
            duration_ms: 0,
            project_path: None,
            screen_path: None,
            control: Some(ControlCapabilities::for_desktop()),
        });
        let wire = encode_frame(&reply).unwrap();
        #[derive(Deserialize)]
        struct LegacyStatus {
            state: String,
            duration_ms: u64,
        }
        let ClientReply::Ok(legacy) =
            serde_json::from_slice::<ClientReply<LegacyStatus>>(&wire).unwrap()
        else {
            panic!("expected a status reply");
        };
        assert_eq!((legacy.state.as_str(), legacy.duration_ms), ("idle", 0));
        let wire: serde_json::Value = serde_json::from_slice(&wire).unwrap();
        let advertised: ControlCapabilities =
            serde_json::from_value(wire["ok"]["control"].clone()).unwrap();
        assert_eq!(advertised.protocol_version, CONTROL_PROTOCOL_VERSION);
        assert!(RECORDING_TOOLS
            .iter()
            .all(|tool| advertised.tools.iter().any(|name| name == tool)));
        for tool in CAPTURE_AREA_TOOLS {
            assert_eq!(
                advertised.tools.iter().any(|name| name == tool),
                cfg!(any(windows, target_os = "macos"))
            );
        }
    }

    #[test]
    fn capture_area_wire_round_trip_preserves_the_rectangle() {
        let area = CaptureArea {
            display_id: 42,
            x: 0,
            y: 120,
            width: 640,
            height: 480,
        };
        let expected = json!({
            "command": "set_capture_area", "display_id": 42, "x": 0, "y": 120,
            "width": 640, "height": 480
        });
        assert_eq!(
            serde_json::to_value(Request::SetCaptureArea(area)).unwrap(),
            expected
        );
        assert!(matches!(
            serde_json::from_value(expected).unwrap(),
            Request::SetCaptureArea(decoded) if decoded == area
        ));
        let result = serde_json::to_value(Reply::CaptureArea(area)).unwrap();
        assert!(matches!(
            serde_json::from_value::<ClientReply<CaptureArea>>(result).unwrap(),
            ClientReply::CaptureArea(decoded) if decoded == area
        ));
    }

    #[test]
    fn capture_area_wire_rejects_invalid_values_and_unknown_fields() {
        let valid = json!({
            "command": "set_capture_area", "display_id": 42, "x": 0, "y": 120,
            "width": 640, "height": 480
        });
        for (field, value) in [
            ("display_id", json!(-1)),
            ("x", json!(1.5)),
            ("y", json!(u64::from(u32::MAX) + 1)),
            ("width", json!(1)),
            ("height", json!(0)),
            ("other", json!(true)),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            assert!(
                serde_json::from_value::<Request>(invalid).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn display_list_wire_has_no_arguments_and_returns_display_dimensions() {
        let expected = json!({"command": "list_displays"});
        assert_eq!(
            serde_json::to_value(Request::ListDisplays(ListDisplaysParams {})).unwrap(),
            expected
        );
        assert!(matches!(
            serde_json::from_value(expected).unwrap(),
            Request::ListDisplays(_)
        ));
        assert!(serde_json::from_value::<Request>(
            json!({"command": "list_displays", "other": true})
        )
        .is_err());
        let result = serde_json::to_value(Reply::Displays(DisplayList {
            displays: vec![ControlDisplay {
                display_id: 42,
                name: "Example".into(),
                width: 1920,
                height: 1080,
                is_primary: true,
            }],
        }))
        .unwrap();
        assert_eq!(
            result,
            json!({"displays": {"displays": [{
                "display_id": 42, "name": "Example", "width": 1920,
                "height": 1080, "is_primary": true
            }]}})
        );
        assert!(matches!(
            serde_json::from_value::<ClientReply<DisplayList>>(result).unwrap(),
            ClientReply::Displays(decoded) if decoded.displays[0].display_id == 42
        ));
    }
}
