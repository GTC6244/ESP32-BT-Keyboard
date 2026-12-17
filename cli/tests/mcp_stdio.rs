//! Scripted stdio MCP session against the real `bt-kbd mcp` binary (no
//! hardware): initialize, tools/list, and a tool call that fails cleanly
//! because the serial port does not exist.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

struct McpProcess {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl McpProcess {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_bt-kbd"))
            .args(["--port", "/dev/bt-kbd-test-no-such-port", "mcp"])
            .env_remove("BT_KBD_PORT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn bt-kbd mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
        }
    }

    fn send(&mut self, msg: Value) {
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// Waits for the response with the given id, skipping notifications.
    fn response(&mut self, id: i64) -> Value {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("no response for id {id}"));
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
            if v.get("id") == Some(&json!(id)) {
                return v;
            }
        }
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn mcp_initialize_and_list_tools() {
    let mut mcp = McpProcess::start();

    mcp.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "bt-kbd-test", "version": "0.0.0"}
        }
    }));
    let init = mcp.response(1);
    assert!(init.get("error").is_none(), "{init}");
    assert_eq!(init["result"]["serverInfo"]["name"], "bt-kbd", "{init}");
    assert!(
        init["result"]["capabilities"]["tools"].is_object(),
        "{init}"
    );

    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    mcp.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}));
    let list = mcp.response(2);
    let tools = list["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"));
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "ios_shortcut",
            "key_combo",
            "press_key",
            "status",
            "type_text"
        ]
    );
    let type_text = tools.iter().find(|t| t["name"] == "type_text").unwrap();
    assert_eq!(
        type_text["inputSchema"]["required"],
        json!(["text"]),
        "{type_text}"
    );

    // A tool call goes through the serial client; with no port it must
    // report a tool error, not crash the server.
    mcp.send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {"name": "status", "arguments": {}}
    }));
    let call = mcp.response(3);
    assert_eq!(call["result"]["isError"], json!(true), "{call}");
    let text = call["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("bt-kbd-test-no-such-port"), "{text}");

    // Still alive afterwards.
    mcp.send(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": {}}));
    assert!(mcp.response(4)["result"]["tools"].is_array());
}
