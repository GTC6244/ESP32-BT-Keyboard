use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use bt_kbd::app::{exit, exit_code, run, Cli, Cmd};
use bt_kbd::client::{Client, Transport};
use bt_kbd::serial::{detect_port, SerialTransport};
use clap::Parser;

fn open_client(
    port: Option<&str>,
    timeout: Duration,
) -> anyhow::Result<Client<Box<dyn Transport>>> {
    let path = match port {
        Some(p) => p.to_string(),
        None => detect_port()?,
    };
    let transport: Box<dyn Transport> = Box::new(SerialTransport::open(&path)?);
    Ok(Client::new(transport, timeout))
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    if cli.command == Cmd::Mcp {
        let port = cli.port.clone();
        let timeout = cli.timeout;
        let connector = Arc::new(move || open_client(port.as_deref(), timeout));
        let result = tokio::runtime::Runtime::new()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(bt_kbd::mcp::serve(connector)));
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e:#}");
                ExitCode::from(exit::USAGE as u8)
            }
        };
    }

    let mut client = match open_client(cli.port.as_deref(), cli.timeout) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::from(exit::USAGE as u8);
        }
    };
    match run(&cli.command, &mut client, &mut std::io::stdin()) {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::from(exit::OK as u8)
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(exit_code(&e) as u8)
        }
    }
}
