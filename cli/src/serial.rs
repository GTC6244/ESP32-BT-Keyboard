//! Serial-port transport and CP210x auto-detection.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use serialport::{ClearBuffer, SerialPort, SerialPortType};

use crate::client::Transport;

pub const BAUD_RATE: u32 = 115_200;

/// Silicon Labs (CP210x USB-UART bridges).
const SILABS_VID: u16 = 0x10C4;

pub struct SerialTransport {
    port: Box<dyn SerialPort>,
    buf: Vec<u8>,
}

impl SerialTransport {
    /// Opens the port at 115200 8N1 without touching DTR/RTS.
    ///
    /// On ESP32 dev boards DTR/RTS drive EN/IO0 through the auto-reset
    /// transistors, so toggling either line resets the board (and drops the
    /// BLE link). `serialport` leaves both lines alone unless asked
    /// (`dtr_on_open` stays unset), so the board keeps running.
    pub fn open(path: &str) -> Result<Self> {
        let port = serialport::new(path, BAUD_RATE)
            .timeout(Duration::from_millis(100))
            .open()
            .with_context(|| format!("opening serial port {path}"))?;
        Ok(Self {
            port,
            buf: Vec::with_capacity(256),
        })
    }
}

impl Transport for SerialTransport {
    fn write_line(&mut self, line: &str) -> io::Result<()> {
        let mut data = Vec::with_capacity(line.len() + 1);
        data.extend_from_slice(line.as_bytes());
        data.push(b'\n');
        self.port.write_all(&data)?;
        self.port.flush()
    }

    fn read_line(&mut self, deadline: Instant) -> io::Result<Option<String>> {
        let mut chunk = [0u8; 256];
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&raw);
                return Ok(Some(line.trim_end_matches(['\r', '\n']).to_string()));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            self.port.set_timeout(deadline - now)?;
            match self.port.read(&mut chunk) {
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn clear_input(&mut self) -> io::Result<()> {
        self.buf.clear();
        self.port.clear(ClearBuffer::Input).map_err(io::Error::from)
    }
}

/// Picks the board's port: the first CP210x USB serial device, preferring
/// macOS `/dev/cu.*` call-out devices over `/dev/tty.*`.
pub fn detect_port() -> Result<String> {
    let ports = serialport::available_ports().context("listing serial ports")?;
    let mut candidates: Vec<String> = ports
        .into_iter()
        .filter(|p| match &p.port_type {
            SerialPortType::UsbPort(usb) => usb.vid == SILABS_VID,
            _ => {
                let n = p.port_name.to_ascii_lowercase();
                n.contains("usbserial") || n.contains("slab_usbtouart") || n.contains("cp210")
            }
        })
        .map(|p| p.port_name)
        .filter(|name| !name.starts_with("/dev/tty.")) // macOS: use the cu.* twin
        .collect();
    candidates.sort();
    candidates.dedup();
    candidates.into_iter().next().ok_or_else(|| {
        anyhow!("no CP210x serial port found; pass --port or set BT_KBD_PORT (e.g. /dev/cu.usbserial-0001)")
    })
}
