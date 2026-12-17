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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::mock::MockTransport;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// A connector whose n-th connection (0-based) gets `make(n)`, plus a
    /// counter of how many times it was called.
    fn connector(
        make: impl Fn(usize) -> anyhow::Result<MockTransport> + Send + Sync + 'static,
    ) -> (Connector, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let connect: Connector = Arc::new(move || {
            let n = c.fetch_add(1, Ordering::SeqCst);
            let transport: Box<dyn Transport> = Box::new(make(n)?);
            Ok(Client::new(transport, Duration::from_millis(20)))
        });
        (connect, count)
    }

    #[tokio::test]
    async fn opens_lazily_and_reuses_the_client() {
        let (connect, count) = connector(|_| Ok(MockTransport::board(true)));
        let server = KeyboardServer::new(connect);
        assert_eq!(count.load(Ordering::SeqCst), 0);

        assert_eq!(server.status().await.unwrap(), "connected");
        let typed = server
            .type_text(Parameters(TypeTextArgs {
                text: "Hi!\n".into(),
            }))
            .await;
        assert_eq!(typed.unwrap(), "typed 4");
        let key = server
            .press_key(Parameters(PressKeyArgs {
                key: "Enter".into(),
            }))
            .await;
        assert_eq!(key.unwrap(), "key enter");
        let combo = server
            .key_combo(Parameters(KeyComboArgs {
                combo: "cmd+space".into(),
            }))
            .await;
        assert_eq!(combo.unwrap(), "combo cmd+space");
        let home = server
            .ios_shortcut(Parameters(IosShortcutArgs {
                name: "home".into(),
            }))
            .await;
        assert_eq!(home.unwrap(), "combo cmd+h");
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn device_and_input_errors_keep_the_client() {
        let (connect, count) = connector(|_| Ok(MockTransport::board(false)));
        let server = KeyboardServer::new(connect);
        let e = server
            .press_key(Parameters(PressKeyArgs {
                key: "enter".into(),
            }))
            .await
            .unwrap_err();
        assert_eq!(e, "device error: not connected");
        let e = server
            .type_text(Parameters(TypeTextArgs {
                text: "café".into(),
            }))
            .await
            .unwrap_err();
        assert!(e.contains('é'), "{e}");
        assert_eq!(server.status().await.unwrap(), "advertising");
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn reconnects_after_a_link_error() {
        // First connection never answers (timeout); the second is a live board.
        let (connect, count) = connector(|n| {
            Ok(if n == 0 {
                MockTransport::new(|_| vec![])
            } else {
                MockTransport::board(true)
            })
        });
        let server = KeyboardServer::new(connect);
        let e = server.status().await.unwrap_err();
        assert!(e.contains("timed out"), "{e}");
        assert_eq!(server.status().await.unwrap(), "connected");
        assert_eq!(server.status().await.unwrap(), "connected");
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn open_failures_are_retried_on_the_next_call() {
        let (connect, count) = connector(|n| {
            if n == 0 {
                Err(anyhow::anyhow!("opening serial port /dev/nope"))
            } else {
                Ok(MockTransport::board(true))
            }
        });
        let server = KeyboardServer::new(connect);
        let e = server.status().await.unwrap_err();
        assert!(e.contains("/dev/nope"), "{e}");
        assert_eq!(server.status().await.unwrap(), "connected");
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
}
