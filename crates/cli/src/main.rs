use rmcp::{
    handler::server::wrapper::Parameters,
    model::{
        CacheScope, Implementation, ListToolsResult, PaginatedRequestParams, ProtocolVersion,
        ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    tool, tool_handler, tool_router, ErrorData, Json, Peer, RoleServer, ServerHandler, ServiceExt,
};
use schemars::JsonSchema;
use screencraft_control::{
    CaptureArea, ControlCapabilities, DisplayList, ListDisplaysParams, Request,
    CONTROL_PROTOCOL_VERSION, RECORDING_TOOLS,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::{
    process::ExitCode,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::sync::Mutex;

const USAGE: &str = "Usage: screencraft-cli mcp";
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const PROBE_INTERVAL: Duration = Duration::from_secs(2);
static TOOL_CATALOG: LazyLock<Vec<Tool>> = LazyLock::new(|| {
    let mut tools = RecordingServer::tool_router().list_all();
    tools.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    tools
});

#[derive(Clone, Default)]
struct RecordingServer {
    last_tools: Arc<Mutex<Option<Vec<&'static str>>>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
struct RecordingStatus {
    state: String,
    recording_id: Option<String>,
    duration_ms: u64,
    project_path: Option<String>,
    screen_path: Option<String>,
}

#[derive(Deserialize)]
struct DesktopStatus {
    #[serde(flatten)]
    recording: RecordingStatus,
    control: Option<ControlCapabilities>,
}

enum ControlAccess {
    Connected(DesktopStatus),
    Unavailable(String),
    Incompatible(u32),
}

impl ControlAccess {
    fn from_status(status: DesktopStatus) -> Self {
        if let Some(control) = &status.control {
            if control.protocol_version != CONTROL_PROTOCOL_VERSION {
                return Self::Incompatible(control.protocol_version);
            }
        }
        Self::Connected(status)
    }

    fn offers(&self, name: &str) -> bool {
        match self {
            Self::Connected(DesktopStatus {
                control: Some(control),
                ..
            }) => control.tools.iter().any(|tool| tool == name),
            Self::Connected(_) | Self::Unavailable(_) => RECORDING_TOOLS.contains(&name),
            Self::Incompatible(_) => false,
        }
    }

    fn require(self, name: &str) -> Result<RecordingStatus, String> {
        let offered = self.offers(name);
        match self {
            Self::Connected(status) if offered => Ok(status.recording),
            Self::Connected(_) => Err(format!(
                "The running ScreenCraft desktop app does not support {name}. Refresh the MCP tool list to see available tools."
            )),
            Self::Unavailable(error) => Err(error),
            Self::Incompatible(version) => Err(format!(
                "The ScreenCraft desktop app uses control protocol {version}, but this CLI supports {CONTROL_PROTOCOL_VERSION}. Use matching versions of ScreenCraft and screencraft-cli."
            )),
        }
    }
}

async fn probe_control() -> ControlAccess {
    match tokio::time::timeout(PROBE_TIMEOUT, screencraft_control::request(&Request::Status)).await {
        Ok(Ok(status)) => ControlAccess::from_status(status),
        Ok(Err(error)) => ControlAccess::Unavailable(error.to_string()),
        Err(_) => ControlAccess::Unavailable(
            "ScreenCraft did not answer the control status request. Open the desktop app and select \"Allow agent recording\" on the recorder bar."
                .into(),
        ),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StopParams {
    /// The ID returned by ScreenCraft, including a session already stopped in the app.
    #[schemars(length(min = 1))]
    recording_id: String,
}

#[tool_router]
impl RecordingServer {
    /// Wait for the first captured frame and return its recording ID. Repeated starts share the active session.
    #[tool(annotations(
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn start_recording(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<RecordingStatus>, String> {
        run_request("start_recording", Request::Start, context).await
    }

    /// Get the current recording state, recording ID, elapsed duration, and any saved paths.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn get_recording_status(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<RecordingStatus>, String> {
        tokio::select! {
            biased;
            _ = context.ct.cancelled() => Err("The MCP request was cancelled.".into()),
            access = probe_control() => access.require("get_recording_status").map(Json),
        }
    }

    /// Stop this session or retrieve its saved result. Returns the project directory and screen.mp4 paths.
    #[tool(annotations(
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn stop_recording(
        &self,
        Parameters(StopParams { recording_id }): Parameters<StopParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<RecordingStatus>, String> {
        if recording_id.trim().is_empty() {
            return Err("recording_id must contain a recording ID.".into());
        }
        run_request("stop_recording", Request::Stop { recording_id }, context).await
    }

    /// List connected displays with their IDs and physical pixel dimensions.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_displays(
        &self,
        Parameters(params): Parameters<ListDisplaysParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<DisplayList>, String> {
        run_request("list_displays", Request::ListDisplays(params), context).await
    }

    /// Set a rectangle for the next recording while the recorder is idle. Use physical pixels relative to the selected display's top-left corner.
    #[tool(annotations(
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn set_capture_area(
        &self,
        Parameters(area): Parameters<CaptureArea>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<CaptureArea>, String> {
        run_request("set_capture_area", Request::SetCaptureArea(area), context).await
    }
}

impl RecordingServer {
    async fn refresh_tools(&self, peer: &Peer<RoleServer>) -> Vec<&'static Tool> {
        // Serialize observations so a slower probe cannot overwrite a newer tool set.
        let mut last_tools = self.last_tools.lock().await;
        let access = probe_control().await;
        let tools: Vec<_> = TOOL_CATALOG
            .iter()
            .filter(|tool| access.offers(&tool.name))
            .collect();
        let names = tools.iter().map(|tool| tool.name.as_ref()).collect();
        let changed = last_tools.as_ref().is_some_and(|last| *last != names);
        *last_tools = Some(names);
        drop(last_tools);
        if changed {
            let _ = peer.notify_tool_list_changed().await;
        }
        tools
    }

    async fn watch_tools(&self, peer: &Peer<RoleServer>) {
        loop {
            tokio::time::sleep(PROBE_INTERVAL).await;
            self.refresh_tools(peer).await;
        }
    }
}

#[tool_handler]
impl ServerHandler for RecordingServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_tool_list_changed()
                .build(),
        )
        .with_server_info(Implementation::new(
            "screencraft-cli",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions("Control recording in the running ScreenCraft desktop app.".to_string())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = self.refresh_tools(&context.peer).await;
        let mut result = ListToolsResult::with_all_items(tools.into_iter().cloned().collect());
        if context
            .protocol_version()
            .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28)
        {
            result.ttl_ms = Some(0);
            result.cache_scope = Some(CacheScope::Private);
        }
        Ok(result)
    }
}

async fn run_request<T: DeserializeOwned>(
    tool: &str,
    request: Request,
    context: RequestContext<RoleServer>,
) -> Result<Json<T>, String> {
    tokio::select! {
        biased;
        _ = context.ct.cancelled() => Err("The MCP request was cancelled.".into()),
        result = async {
            probe_control().await.require(tool)?;
            screencraft_control::request(&request)
                .await
                .map(Json)
                .map_err(|error| error.to_string())
        } => result,
    }
}

async fn serve_mcp() -> Result<(), Box<dyn std::error::Error>> {
    let server = RecordingServer::default();
    let running = server.clone().serve(rmcp::transport::stdio()).await?;
    let peer = running.peer().clone();
    tokio::select! {
        result = running.waiting() => { result?; }
        _ = server.watch_tools(&peer) => {}
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [arg] if arg == "mcp" => match serve_mcp().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("ScreenCraft MCP: {error}");
                ExitCode::FAILURE
            }
        },
        [arg] if arg == "--help" || arg == "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        [command, arg] if command == "mcp" && (arg == "--help" || arg == "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        [arg] if arg == "--version" || arg == "-V" => {
            println!("screencraft-cli {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::serde_json::json;

    fn desktop_status(control: Option<ControlCapabilities>) -> DesktopStatus {
        let mut status = json!({
            "state": "idle",
            "recording_id": null,
            "duration_ms": 0,
            "project_path": null,
            "screen_path": null
        });
        if let Some(control) = control {
            status["control"] = json!(control);
        }
        rmcp::serde_json::from_value(status).unwrap()
    }

    #[test]
    fn legacy_apps_and_offline_sessions_offer_the_three_recording_tools() {
        let legacy = ControlAccess::from_status(desktop_status(None));
        let offline = ControlAccess::Unavailable("Open the desktop app.".into());
        for access in [&legacy, &offline] {
            let names: Vec<_> = RecordingServer::tool_router()
                .list_all()
                .into_iter()
                .filter(|tool| access.offers(&tool.name))
                .map(|tool| tool.name)
                .collect();
            assert_eq!(names.len(), 3);
            assert!(names
                .iter()
                .all(|name| RECORDING_TOOLS.contains(&name.as_ref())));
        }
        assert!(legacy.require("start_recording").is_ok());
        assert_eq!(
            offline.require("list_displays").err().unwrap(),
            "Open the desktop app."
        );
    }

    #[test]
    fn advertised_names_filter_the_router_and_gate_stale_calls() {
        let access = ControlAccess::from_status(desktop_status(Some(ControlCapabilities {
            protocol_version: CONTROL_PROTOCOL_VERSION,
            tools: ["get_recording_status", "list_displays", "future_tool"]
                .map(String::from)
                .to_vec(),
        })));
        let names: Vec<_> = RecordingServer::tool_router()
            .list_all()
            .into_iter()
            .filter(|tool| access.offers(&tool.name))
            .map(|tool| tool.name)
            .collect();
        assert_eq!(names.len(), 2);
        assert!(names.iter().any(|name| name == "get_recording_status"));
        assert!(names.iter().any(|name| name == "list_displays"));
        assert!(access
            .require("set_capture_area")
            .err()
            .unwrap()
            .contains("does not support set_capture_area"));
    }

    #[test]
    fn incompatible_protocol_does_not_fall_back_to_legacy() {
        let access = ControlAccess::from_status(desktop_status(Some(ControlCapabilities {
            protocol_version: 99,
            tools: RECORDING_TOOLS.map(String::from).to_vec(),
        })));
        assert!(!access.offers("start_recording"));
        assert!(access
            .require("start_recording")
            .err()
            .unwrap()
            .contains("control protocol 99"));
    }

    #[test]
    fn defines_five_tools_with_structured_results() {
        let router = RecordingServer::tool_router();
        let tools = router.list_all();
        assert_eq!(tools.len(), 5);
        for name in ["start_recording", "get_recording_status", "stop_recording"] {
            let tool = router.get(name).unwrap();
            let output = tool.output_schema.as_ref().unwrap();
            for field in [
                "state",
                "recording_id",
                "duration_ms",
                "project_path",
                "screen_path",
            ] {
                assert!(output["properties"].get(field).is_some());
            }
        }
        let stop = router.get("stop_recording").unwrap();
        assert_eq!(stop.input_schema["required"][0], "recording_id");
        assert_eq!(
            stop.input_schema["properties"]["recording_id"]["minLength"],
            1
        );
    }

    #[test]
    fn capture_area_tools_describe_their_arguments_results_and_effects() {
        let router = RecordingServer::tool_router();
        let displays = router.get("list_displays").unwrap();
        assert_eq!(displays.input_schema["additionalProperties"], false);
        let display_annotations = displays.annotations.as_ref().unwrap();
        assert_eq!(display_annotations.read_only_hint, Some(true));
        assert_eq!(display_annotations.open_world_hint, Some(false));
        let displays_schema = displays.output_schema.as_ref().unwrap();
        assert_eq!(displays_schema["properties"]["displays"]["type"], "array");

        let area = router.get("set_capture_area").unwrap();
        let area_annotations = area.annotations.as_ref().unwrap();
        assert_eq!(area_annotations.read_only_hint, Some(false));
        assert_eq!(area_annotations.destructive_hint, Some(true));
        assert_eq!(area_annotations.idempotent_hint, Some(true));
        assert_eq!(area_annotations.open_world_hint, Some(false));
        assert_eq!(area.input_schema["additionalProperties"], false);
        let required = area.input_schema["required"].as_array().unwrap();
        let output = area.output_schema.as_ref().unwrap();
        for (field, minimum) in [
            ("display_id", 0.0),
            ("x", 0.0),
            ("y", 0.0),
            ("width", 2.0),
            ("height", 2.0),
        ] {
            let property = &area.input_schema["properties"][field];
            assert!(required.iter().any(|name| name == field));
            assert_eq!(property["type"], "integer");
            assert_eq!(property["minimum"].as_f64(), Some(minimum));
            assert_eq!(property["maximum"].as_f64(), Some(f64::from(u32::MAX)));
            assert_eq!(output["properties"][field]["type"], "integer");
        }
    }
}
