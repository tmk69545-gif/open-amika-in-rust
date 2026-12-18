//! CLI entry point: `openamika-agents hermes` / `openamika-agents nanomuse` (`stdio` MCP).

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Parser, ValueEnum};
use openamika_agents::adapters::AgentAdapter;
use openamika_agents::adapters::hermes::HermesAdapter;
use openamika_agents::adapters::nanomuse::NanomuseAdapter;
use openamika_agents::adapters::shown_url;
use openamika_agents::jobs::JobStore;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

#[derive(Copy, Clone, Debug, ValueEnum)]
enum AgentKind {
    Hermes,
    Nanomuse,
}

#[derive(Parser, Debug)]
#[command(
    name = "openamika-agents",
    about = "Expose a personal agent to OpenAmika as MCP tools."
)]
struct Cli {
    #[arg(value_enum)]
    agent: AgentKind,
    #[arg(long, default_value_t = 1.5)]
    settle: f64,
    #[arg(long, default_value_t = 900.0)]
    timeout: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AskParams {
    task: String,
    #[serde(default)]
    context: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct StatusParams {
    #[serde(default)]
    job: String,
    #[serde(default)]
    cursor: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AnswerParams {
    job: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    approval_id: String,
    #[serde(default = "default_true")]
    approved: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, JsonSchema)]
struct StopParams {
    job: String,
}

#[derive(Clone)]
struct AgentServer {
    adapter: Arc<dyn AgentAdapter>,
    store: JobStore,
    settle_s: f64,
    #[expect(dead_code)]
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl AgentServer {
    fn new(adapter: Arc<dyn AgentAdapter>, settle_s: f64) -> Self {
        Self {
            adapter,
            store: JobStore::default(),
            settle_s,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(description = "Delegate a task to the personal agent and return a job id.")]
    async fn ask(&self, Parameters(p): Parameters<AskParams>) -> String {
        let job = self
            .store
            .create(self.adapter.name(), p.task.trim(), p.context.trim());
        self.adapter.start_job(job.clone());
        let steps = (self.settle_s / 0.1).max(0.0) as usize;
        for _ in 0..steps {
            if job.is_terminal() || job.pending().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        job.snapshot(0, 60).to_string()
    }

    #[tool(
        description = "Inspect job progress, events since cursor, pending approval/question, or result."
    )]
    async fn status(&self, Parameters(p): Parameters<StatusParams>) -> String {
        if p.job.is_empty() {
            let jobs: Vec<_> = self.store.all().into_iter().map(|j| j.brief()).collect();
            return json!({ "jobs": jobs }).to_string();
        }
        match self.store.get(&p.job) {
            Some(found) => found.snapshot(p.cursor, 60).to_string(),
            None => json!({ "error": format!("unknown job {:?}", p.job) }).to_string(),
        }
    }

    #[tool(description = "Respond to a pending approval/question or send follow-up instructions.")]
    async fn answer(&self, Parameters(p): Parameters<AnswerParams>) -> String {
        let Some(found) = self.store.get(&p.job) else {
            return json!({ "error": format!("unknown job {:?}", p.job) }).to_string();
        };
        match self
            .adapter
            .answer(&found, &p.text, &p.approval_id, p.approved)
            .await
        {
            Ok(outcome) => {
                let mut snap = found.snapshot(0, 60);
                if let Some(m) = snap.as_object_mut() {
                    m.insert("outcome".into(), json!(outcome));
                }
                snap.to_string()
            }
            Err(err) => {
                let mut snap = found.snapshot(0, 60);
                if let Some(m) = snap.as_object_mut() {
                    m.insert("error".into(), json!(err));
                }
                snap.to_string()
            }
        }
    }

    #[tool(description = "Request cancellation of a running job.")]
    async fn stop(&self, Parameters(p): Parameters<StopParams>) -> String {
        let Some(found) = self.store.get(&p.job) else {
            return json!({ "error": format!("unknown job {:?}", p.job) }).to_string();
        };
        match self.adapter.stop(&found).await {
            Ok(outcome) => {
                let mut snap = found.snapshot(0, 60);
                if let Some(m) = snap.as_object_mut() {
                    m.insert("outcome".into(), json!(outcome));
                }
                snap.to_string()
            }
            Err(err) => {
                let mut snap = found.snapshot(0, 60);
                if let Some(m) = snap.as_object_mut() {
                    m.insert("error".into(), json!(err));
                }
                snap.to_string()
            }
        }
    }

    #[tool(
        description = "Check whether the underlying personal agent service is reachable and configured."
    )]
    async fn health(&self) -> String {
        let t0 = SystemTime::now();
        let mut doc = self.adapter.health().await;
        let ms = t0
            .elapsed()
            .map_or(0, |d| d.as_millis())
            .min(u128::from(u64::MAX)) as u64;
        if !doc.is_object() {
            doc = json!({});
        }
        if let Some(m) = doc.as_object_mut() {
            let ok = m
                .get("ok")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            if !m.contains_key("ok") {
                m.insert("ok".into(), json!(ok));
            }
            if !m.contains_key("reason") {
                m.insert("reason".into(), json!(if ok { "ok" } else { "error" }));
            }
            m.insert("agent".into(), json!(self.adapter.name()));
            m.insert("ms".into(), json!(ms));
        }
        let _ = UNIX_EPOCH;
        doc.to_string()
    }
}

#[tool_handler]
impl ServerHandler for AgentServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.server_info.name = format!("openamika-agents-{}", self.adapter.name());
        info.server_info.version = "0.1.0".into();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let adapter: Arc<dyn AgentAdapter> = match cli.agent {
        AgentKind::Hermes => Arc::new(HermesAdapter::from_env(cli.timeout)),
        AgentKind::Nanomuse => Arc::new(NanomuseAdapter::from_env(cli.timeout)),
    };
    eprintln!(
        "[openamika-agents] {} bridge -> {}",
        adapter.name(),
        shown_url(adapter.base_url())
    );
    let server = AgentServer::new(adapter, cli.settle);
    let running = server
        .serve((tokio::io::stdin(), tokio::io::stdout()))
        .await?;
    running.waiting().await?;
    Ok(())
}
