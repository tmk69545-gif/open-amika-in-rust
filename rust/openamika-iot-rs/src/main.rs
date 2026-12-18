//! CLI entry point for `openamika-iot` (`stdio`, `--http`, and `patch-herdsman`).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use clap::Parser;
use openamika_iot::bridge::{Bridge, BridgeConfig};
use openamika_iot::disclaimer::{IOT_DISCLAIMER_VERSION, refusal};
use openamika_iot::herdsman::{PatchStatus, patch_herdsman};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::{
    StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Parser, Debug)]
#[command(
    name = "openamika-iot",
    about = "OpenAmika smart-home MQTT + zigbee2mqtt MCP server"
)]
struct Cli {
    #[arg(long, help = "Serve Streamable HTTP instead of stdio")]
    http: bool,
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 8010)]
    port: u16,
    #[arg(
        long = "accept-iot-disclaimer",
        value_name = "VERSION",
        help = "Confirm acceptance of docs/IOT_DISCLAIMER.md"
    )]
    accept_iot_disclaimer: Option<String>,
    #[arg(
        long,
        help = "Patch zigbee-herdsman ash.js for Windows DTR release and exit"
    )]
    patch_herdsman: Option<PathBuf>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DeviceQuery {
    device: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SetStateParams {
    device: String,
    state: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SetNicknameParams {
    device: String,
    nickname: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SetNoteParams {
    device: String,
    note: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PermitJoinParams {
    #[serde(default = "default_permit_seconds")]
    seconds: i64,
}

fn default_permit_seconds() -> i64 {
    254
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ActivateSceneParams {
    scene: String,
}

#[derive(Clone)]
struct IotServer {
    bridge: Arc<Bridge>,
    #[expect(dead_code)]
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl IotServer {
    fn new(bridge: Arc<Bridge>) -> Self {
        Self {
            bridge,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(description = "Check the smart-home connection (MQTT broker + zigbee2mqtt).")]
    async fn health(&self) -> String {
        serde_json::to_string_pretty(&self.bridge.health()).unwrap_or_default()
    }

    #[tool(
        description = "List every smart-home device with nickname, state, availability and power metrics."
    )]
    async fn list_devices(&self) -> String {
        serde_json::to_string_pretty(&self.bridge.list_devices()).unwrap_or_default()
    }

    #[tool(description = "Read one device's current state and power metrics.")]
    async fn get_state(&self, Parameters(p): Parameters<DeviceQuery>) -> String {
        serde_json::to_string_pretty(&self.bridge.get_device(&p.device)).unwrap_or_default()
    }

    #[tool(
        description = "Switch a device: state = 'on', 'off' or 'toggle'. Waits up to 3 s for confirmation."
    )]
    async fn set_state(&self, Parameters(p): Parameters<SetStateParams>) -> String {
        serde_json::to_string_pretty(&self.bridge.set_state(&p.device, &p.state).await)
            .unwrap_or_default()
    }

    #[tool(description = "Give a device a human nickname (persisted).")]
    async fn set_nickname(&self, Parameters(p): Parameters<SetNicknameParams>) -> String {
        serde_json::to_string_pretty(&self.bridge.set_nickname(&p.device, &p.nickname))
            .unwrap_or_default()
    }

    #[tool(description = "Remember what a device is for (persisted).")]
    async fn set_note(&self, Parameters(p): Parameters<SetNoteParams>) -> String {
        serde_json::to_string_pretty(&self.bridge.set_note(&p.device, &p.note)).unwrap_or_default()
    }

    #[tool(
        description = "[panel only] Open zigbee2mqtt's pairing window for seconds (0 closes it)."
    )]
    async fn permit_join(&self, Parameters(p): Parameters<PermitJoinParams>) -> String {
        serde_json::to_string_pretty(&self.bridge.set_permit_join(p.seconds).await)
            .unwrap_or_default()
    }

    #[tool(
        description = "[panel only] Pairing state and the latest device join / interview events."
    )]
    async fn discovery(&self) -> String {
        serde_json::to_string_pretty(&self.bridge.discovery()).unwrap_or_default()
    }

    #[tool(description = "Apply a named scene from scenes.json.")]
    async fn activate_scene(&self, Parameters(p): Parameters<ActivateSceneParams>) -> String {
        serde_json::to_string_pretty(&self.bridge.activate_scene(&p.scene).await)
            .unwrap_or_default()
    }
}

#[tool_handler]
impl ServerHandler for IotServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.server_info.name = "openamika-iot".into();
        info.server_info.version = IOT_DISCLAIMER_VERSION.into();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    if let Some(iot_dir) = cli.patch_herdsman {
        match patch_herdsman(&iot_dir) {
            Ok(statuses) => {
                for st in statuses {
                    match st {
                        PatchStatus::Patched(p) => println!("patched: {}", p.display()),
                        PatchStatus::AlreadyPatched(p) => {
                            println!("already patched: {}", p.display())
                        }
                    }
                }
                return Ok(());
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    if let Some(msg) = refusal(cli.accept_iot_disclaimer.as_deref(), None) {
        eprintln!("{msg}");
        std::process::exit(2);
    }

    let bridge = Arc::new(Bridge::new(BridgeConfig::from_env()));
    bridge.start();

    if cli.http {
        let bridge_for_svc = Arc::clone(&bridge);
        let http_service = StreamableHttpService::new(
            move || Ok(IotServer::new(Arc::clone(&bridge_for_svc))),
            Arc::new(LocalSessionManager::default()),
            Default::default(),
        );
        let app = Router::new().nest_service("/mcp", http_service);
        let addr: SocketAddr = format!("{}:{}", cli.host, cli.port).parse()?;
        let listener = tokio::net::TcpListener::bind(addr).await?;
        axum::serve(listener, app).await?;
    } else {
        let server = IotServer::new(bridge);
        let running = server
            .serve((tokio::io::stdin(), tokio::io::stdout()))
            .await?;
        running.waiting().await?;
    }
    Ok(())
}
