use rmcp::{
    handler::server::wrapper::Parameters, service::RequestContext, tool, tool_handler, tool_router,
    Json, RoleServer, ServerHandler, ServiceExt,
};
use schemars::JsonSchema;
use screencraft_control::{CaptureArea, DisplayList, ListDisplaysParams, Request};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::process::ExitCode;

const USAGE: &str = "Usage: screencraft-cli mcp";

#[derive(Clone)]
struct RecordingServer;

#[derive(Deserialize, Serialize, JsonSchema)]
struct RecordingStatus {
    state: String,
    recording_id: Option<String>,
    duration_ms: u64,
    project_path: Option<String>,
    screen_path: Option<String>,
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
        run_request(Request::Start, context).await
    }

    /// Get the current recording state, recording ID, elapsed duration, and any saved paths.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn get_recording_status(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<RecordingStatus>, String> {
        run_request(Request::Status, context).await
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
        run_request(Request::Stop { recording_id }, context).await
    }

    /// List connected displays with their IDs and physical pixel dimensions.
    #[tool(annotations(read_only_hint = true, open_world_hint = false))]
    async fn list_displays(
        &self,
        Parameters(params): Parameters<ListDisplaysParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<Json<DisplayList>, String> {
        run_request(Request::ListDisplays(params), context).await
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
        run_request(Request::SetCaptureArea(area), context).await
    }
}

#[tool_handler(
    name = "screencraft-cli",
    instructions = "Control recording in the running ScreenCraft desktop app."
)]
impl ServerHandler for RecordingServer {}

async fn run_request<T: DeserializeOwned>(
    request: Request,
    context: RequestContext<RoleServer>,
) -> Result<Json<T>, String> {
    tokio::select! {
        biased;
        _ = context.ct.cancelled() => Err("The MCP request was cancelled.".into()),
        result = screencraft_control::request(&request) => result.map(Json).map_err(|error| error.to_string()),
    }
}

async fn serve_mcp() -> Result<(), Box<dyn std::error::Error>> {
    RecordingServer
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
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

    #[test]
    fn exposes_five_tools_with_structured_results() {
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
