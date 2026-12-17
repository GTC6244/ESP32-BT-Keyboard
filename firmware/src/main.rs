//! ESP32 BLE HID keyboard controlled over UART0.
//!
//! Advertises as "ESP32 Keyboard" (HID-over-GATT, boot keyboard report) and
//! reads newline-terminated commands at 115200 baud on UART0. Each command gets
//! exactly one `@OK ...` / `@ERR ...` reply line. Command parsing, key tables
//! and pacing live in the `protocol` crate so they can be tested on the host.

use std::sync::Arc;

use esp32_nimble::{
    enums::{AuthReq, SecurityIOCap},
    hid::*,
    utilities::mutex::Mutex,
    BLEAdvertisementData, BLECharacteristic, BLEDevice, BLEHIDDevice, BLEServer,
};
use esp_idf_svc::hal::{
    delay::FreeRtos,
    gpio::AnyIOPin,
    peripherals::Peripherals,
    uart::{config::Config as UartConfig, UartDriver},
    units::Hertz,
};
use protocol::{device::HidBackend, Response, MAX_LINE_LEN};

const DEVICE_NAME: &str = "ESP32 Keyboard";
const KEYBOARD_ID: u8 = 0x01;
/// GAP appearance: HID keyboard.
const APPEARANCE_KEYBOARD: u16 = 0x03C1;

/// Standard boot keyboard: 8-bit modifiers, reserved byte, 5 LED output bits
/// (+3 padding), 6-key array. Same layout as T-vK/ESP32-BLE-Keyboard minus the
/// media-key collection.
const HID_REPORT_DESCRIPTOR: &[u8] = hid!(
    (USAGE_PAGE, 0x01),       // Generic Desktop
    (USAGE, 0x06),            // Keyboard
    (COLLECTION, 0x01),       // Application
    (REPORT_ID, KEYBOARD_ID), //
    (USAGE_PAGE, 0x07),       //   Keyboard/Keypad
    (USAGE_MINIMUM, 0xE0),    //   Left Control
    (USAGE_MAXIMUM, 0xE7),    //   Right GUI
    (LOGICAL_MINIMUM, 0x00),  //
    (LOGICAL_MAXIMUM, 0x01),  //
    (REPORT_SIZE, 0x01),      //
    (REPORT_COUNT, 0x08),     //
    (HIDINPUT, 0x02),         //   Input (Data,Var,Abs): modifier bits
    (REPORT_COUNT, 0x01),     //
    (REPORT_SIZE, 0x08),      //
    (HIDINPUT, 0x01),         //   Input (Const): reserved byte
    (REPORT_COUNT, 0x05),     //
    (REPORT_SIZE, 0x01),      //
    (USAGE_PAGE, 0x08),       //   LEDs
    (USAGE_MINIMUM, 0x01),    //   Num Lock
    (USAGE_MAXIMUM, 0x05),    //   Kana
    (HIDOUTPUT, 0x02),        //   Output (Data,Var,Abs): LED bits
    (REPORT_COUNT, 0x01),     //
    (REPORT_SIZE, 0x03),      //
    (HIDOUTPUT, 0x01),        //   Output (Const): padding
    (REPORT_COUNT, 0x06),     //
    (REPORT_SIZE, 0x08),      //
    (LOGICAL_MINIMUM, 0x00),  //
    (LOGICAL_MAXIMUM, 0x65),  //
    (USAGE_PAGE, 0x07),       //   Keyboard/Keypad
    (USAGE_MINIMUM, 0x00),    //
    (USAGE_MAXIMUM, 0x65),    //
    (HIDINPUT, 0x00),         //   Input (Data,Array): 6 key codes
    (END_COLLECTION),
);

struct Keyboard {
    server: &'static mut BLEServer,
    input: Arc<Mutex<BLECharacteristic>>,
    // The LED output report is accepted and ignored; keep the handle alive.
    _output: Arc<Mutex<BLECharacteristic>>,
}

impl Keyboard {
    fn new() -> anyhow::Result<Self> {
        let device = BLEDevice::take();
        BLEDevice::set_device_name(DEVICE_NAME)?;
        // Bonding + LE Secure Connections, Just Works (no display/keyboard on
        // the board). RPA resolution lets the iPhone reconnect after it
        // rotates its address. Bonds persist in NVS (CONFIG_BT_NIMBLE_NVS_PERSIST).
        device
            .security()
            .set_auth(AuthReq::Bond | AuthReq::Sc)
            .set_io_cap(SecurityIOCap::NoInputNoOutput)
            .resolve_rpa();

        let server = device.get_server();
        server.advertise_on_disconnect(true);

        let mut hid = BLEHIDDevice::new(server);
        let input = hid.input_report(KEYBOARD_ID);
        let output = hid.output_report(KEYBOARD_ID);
        hid.manufacturer("Espressif");
        // Same PnP IDs as ESP32-BLE-Keyboard, which iOS accepts.
        hid.pnp(0x02, 0x05ac, 0x820a, 0x0210);
        hid.hid_info(0x00, 0x01);
        hid.report_map(HID_REPORT_DESCRIPTOR);
        hid.set_battery_level(100);

        let advertising = device.get_advertising();
        advertising.lock().scan_response(false).set_data(
            BLEAdvertisementData::new()
                .name(DEVICE_NAME)
                .appearance(APPEARANCE_KEYBOARD)
                .add_service_uuid(hid.hid_service().lock().uuid()),
        )?;
        advertising.lock().start()?;

        Ok(Self {
            server,
            input,
            _output: output,
        })
    }
}

impl HidBackend for Keyboard {
    fn is_connected(&self) -> bool {
        self.server.connected_count() > 0
    }

    fn send_report(&mut self, modifiers: u8, keys: [u8; 6]) {
        let mut report = [0u8; 8];
        report[0] = modifiers;
        report[2..].copy_from_slice(&keys);
        self.input.lock().set_value(&report).notify();
    }

    fn delay_ms(&mut self, ms: u32) {
        FreeRtos::delay_ms(ms);
    }
}

fn write_line(uart: &UartDriver, line: &str) {
    let mut out = String::with_capacity(line.len() + 1);
    out.push_str(line);
    out.push('\n');
    let mut bytes = out.as_bytes();
    while !bytes.is_empty() {
        match uart.write(bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(_) => break,
        }
    }
}

fn main() -> anyhow::Result<()> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    let peripherals = Peripherals::take()?;
    let mut keyboard = Keyboard::new()?;

    // UART0 is the USB-serial console (TX=GPIO1, RX=GPIO3).
    let uart = UartDriver::new(
        peripherals.uart0,
        peripherals.pins.gpio1,
        peripherals.pins.gpio3,
        Option::<AnyIOPin>::None,
        Option::<AnyIOPin>::None,
        &UartConfig::default().baudrate(Hertz(115_200)),
    )?;

    // Not a protocol line (no '@'), so the CLI skips it; handy when monitoring.
    write_line(&uart, "bt-kbd firmware ready");

    let mut line: Vec<u8> = Vec::with_capacity(MAX_LINE_LEN);
    let mut overflow = false;
    let mut buf = [0u8; 64];
    loop {
        // Short timeout (in ticks) so we get partial reads instead of waiting
        // for a full buffer.
        let n = uart.read(&mut buf, 2).unwrap_or(0);
        for &b in &buf[..n] {
            if b != b'\n' {
                if line.len() < MAX_LINE_LEN {
                    line.push(b);
                } else {
                    overflow = true;
                }
                continue;
            }
            let reply = if overflow {
                Response::err(format!("line too long (max {MAX_LINE_LEN} bytes)"))
            } else {
                match std::str::from_utf8(&line) {
                    Ok(text) => protocol::device::handle_line(&mut keyboard, text),
                    Err(_) => Response::err("invalid UTF-8"),
                }
            };
            write_line(&uart, &reply.encode());
            line.clear();
            overflow = false;
        }
    }
}
