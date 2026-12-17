//! `bt-kbd mcp`: stdio MCP server exposing the keyboard as tools.
//!
//! The serial port is opened lazily on the first tool call (so the server
//! starts and lists tools without hardware) and reopened after a link error.

use std::sync::{Arc, Mutex};

use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router, ServerHandler, ServiceExt,
};
use serde::Deserialize;

use crate::client::{Client, ClientError, Transport};

/// Opens a fresh client (serial port) on demand.
pub type Connector =
    Arc<dyn Fn() -> anyhow::Result<Client<Box<dyn Transport>>> + Send + Sync + 'static>;

struct State {
    connect: Connector,
    client: Option<Client<Box<dyn Transport>>>,
}

#[derive(Clone)]
pub struct KeyboardServer {
    state: Arc<Mutex<State>>,
    #[allow(dead_code)] // used by the tool_handler macro
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TypeTextArgs {
    /// Text to type. US layout: printable ASCII plus \n (Enter) and \t (Tab).
    pub text: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PressKeyArgs {
    /// Key name: enter, tab, esc, backspace, delete, space, up, down, left,
    /// right, home, end, pageup, pagedown, f1-f12, or a single letter/digit.
    pub key: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct KeyComboArgs {
    /// Combo such as "cmd+space" or "ctrl+shift+a". Modifiers: cmd/gui/meta,
    /// ctrl, alt/opt, shift.
    pub combo: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct IosShortcutArgs {
    /// One of: home, spotlight, search, app-switcher, select-all, copy,
    /// paste, cut, undo.
    pub name: String,
}

impl KeyboardServer {
    pub fn new(connect: Connector) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                connect,
                client: None,
            })),
            tool_router: Self::tool_router(),
        }
    }

    /// Runs a blocking client call on the blocking pool, opening the port if
    /// needed and dropping it after link errors so the next call reopens it.
    async fn call<F>(&self, f: F) -> Result<String, String>
    where
        F: FnOnce(&mut Client<Box<dyn Transport>>) -> Result<String, ClientError> + Send + 'static,
    {
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || {
            let mut state = state.lock().unwrap_or_else(|p| p.into_inner());
            if state.client.is_none() {
                let client = (state.connect)().map_err(|e| format!("{e:#}"))?;
                state.client = Some(client);
            }
            let client = state.client.as_mut().expect("client just set");
            let res = f(client);
            if matches!(&res, Err(e) if e.is_link_error()) {
                state.client = None;
            }
            res.map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("internal error: {e}"))?
    }
}

#[tool_router]
impl KeyboardServer {
    #[tool(
        description = "Type text on the paired iPhone through the BLE keyboard (US layout). \
                          Use \\n for Enter and \\t for Tab. Non-ASCII text is rejected before \
                          anything is typed."
    )]
    async fn type_text(
        &self,
        Parameters(args): Parameters<TypeTextArgs>,
    ) -> Result<String, String> {
        self.call(move |c| c.type_text(&args.text)).await
    }

    #[tool(
        description = "Tap a single named key (enter, tab, esc, backspace, delete, space, \
                          arrows, home, end, pageup, pagedown, f1-f12, or a letter/digit)."
    )]
    async fn press_key(
        &self,
        Parameters(args): Parameters<PressKeyArgs>,
    ) -> Result<String, String> {
        self.call(move |c| c.key(&args.key)).await
    }

    #[tool(description = "Press a modifier+key combination, e.g. cmd+space or ctrl+shift+a.")]
    async fn key_combo(
        &self,
        Parameters(args): Parameters<KeyComboArgs>,
    ) -> Result<String, String> {
        self.call(move |c| c.combo(&args.combo)).await
    }

    #[tool(
        description = "Send an iOS keyboard shortcut by name: home (cmd+h), spotlight / \
                          search (cmd+space), app-switcher (cmd+tab), select-all, copy, paste, \
                          cut, undo."
    )]
    async fn ios_shortcut(
        &self,
        Parameters(args): Parameters<IosShortcutArgs>,
    ) -> Result<String, String> {
        self.call(move |c| c.shortcut(&args.name)).await
    }

    #[tool(
        description = "Report whether the iPhone is connected to the keyboard \
                          (\"connected\") or the board is still advertising (\"advertising\")."
    )]
    async fn status(&self) -> Result<String, String> {
        self.call(|c| c.status()).await
    }
}

#[tool_handler]
impl ServerHandler for KeyboardServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("bt-kbd", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Controls an ESP32 that acts as a Bluetooth keyboard paired with an iPhone. \
                 Call status first; typing tools fail with 'not connected' until the iPhone \
                 is connected.",
            )
    }
}

/// Serves MCP over stdin/stdout until the client disconnects.
pub async fn serve(connect: Connector) -> anyhow::Result<()> {
    let service = KeyboardServer::new(connect)
        .serve(rmcp::transport::stdio())
        .await?;
    service.waiting().await?;
    Ok(())
}
