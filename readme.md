# ESP32 BT Keyboard

An ESP32 (ESP-WROOM-32) that acts as a Bluetooth LE keyboard, so an agent on a Mac
can type into a paired iPhone. The Mac talks to the board over USB serial; the board
talks to the iPhone over BLE HID-over-GATT.

```
agent / shell ──► bt-kbd (CLI or MCP) ──USB serial──► ESP32 ──BLE HID──► iPhone
```

Everything is Rust:

| Path        | What                                                                                   | Toolchain |
|-------------|----------------------------------------------------------------------------------------|-----------|
| `protocol/` | Shared crate: line protocol, US-layout key tables, combos, iOS aliases, command handler | stable    |
| `cli/`      | `bt-kbd` host binary (serialport + clap + rmcp)                                         | stable    |
| `firmware/` | ESP32 firmware (esp-idf-svc + esp32-nimble). Not in the root workspace.                | `esp`     |

## Toolchain

The host crates need stable Rust (`rustup` + `cargo`). The firmware also needs the
Xtensa Rust fork and ESP-IDF build tools:

```sh
cargo install espup --locked
espup install                       # installs the `esp` toolchain, writes ~/export-esp.sh
cargo install espflash ldproxy --locked
```

`cmake`, `ninja` and `python3` must be on `PATH` (e.g. `brew install cmake ninja python`).

Source `~/export-esp.sh` in every shell that builds firmware.

## Build and flash the firmware

```sh
. ~/export-esp.sh
cd firmware
cargo build --release
espflash flash --port /dev/cu.usbserial-0001 target/xtensa-esp32-espidf/release/bt-kbd-firmware
```

The first build downloads ESP-IDF v5.4.5 and its tools into `firmware/.embuild/`. It
takes 10–20+ minutes. Later builds are quick. `cargo run --release` flashes and opens
a monitor (set `ESPFLASH_PORT=/dev/cu.usbserial-0001` to skip the port prompt).

Firmware settings live in `firmware/sdkconfig.defaults`: NimBLE on, Bluedroid off,
bonds persisted in NVS, log level WARN (logs share UART0 with the protocol).

## Pair the iPhone (once)

1. Power the board (USB). It advertises as **ESP32 Keyboard**.
2. On the iPhone: **Settings → Bluetooth**, tap **ESP32 Keyboard** under *Other
   Devices*. It pairs with "Just Works", so there is no code to type.
3. `bt-kbd status` now prints `connected`.

The bond is stored in the board's NVS, so the iPhone reconnects by itself after the
board resets. If pairing gets stuck, "Forget This Device" on the iPhone and erase the
board's flash (`espflash erase-flash`), then reflash.

While a hardware keyboard is connected, iOS hides the on-screen keyboard.

## CLI: `bt-kbd`

```sh
cargo install --path cli        # or: cargo build --release -p bt-kbd
```

```sh
bt-kbd ping                          # pong
bt-kbd status                        # connected | advertising
bt-kbd type "Hello, World! 123"
printf 'line 1\nline 2' | bt-kbd type -   # stdin, verbatim (\n presses Enter)
bt-kbd key enter                     # enter tab esc backspace delete space up down left
                                     # right home end pageup pagedown f1-f12, a-z, 0-9
bt-kbd combo cmd+space               # modifiers: cmd/gui/meta, ctrl, alt/opt, shift
bt-kbd combo ctrl+shift+a
bt-kbd shortcut home                 # iOS aliases, see below
bt-kbd release                       # release all keys
```

Global options:

- `--port <path>`: defaults to `$BT_KBD_PORT`, otherwise the first CP210x USB serial
  port (`/dev/cu.*` on macOS).
- `--timeout <secs>`: how long to wait for a reply (default 3). Typing adds about
  40 ms per character on top.

Exit codes: `0` on `@OK`; `1` when the board replies `@ERR` (e.g. `not connected`);
`2` for bad input or when the port can't be opened; `3` on timeout or serial I/O
error. Errors go to stderr.

Text is US layout only: printable ASCII plus newline (Enter) and tab. Anything else
(`é`, `€`, emoji) is rejected before anything is typed. Long text is sent in chunks.

### iOS shortcut aliases

| Alias          | Combo       | Does                  |
|----------------|-------------|-----------------------|
| `home`         | `cmd+h`     | Home Screen           |
| `spotlight`    | `cmd+space` | Spotlight search      |
| `search`       | `cmd+space` | Spotlight search      |
| `app-switcher` | `cmd+tab`   | Switch to previous app |
| `select-all`   | `cmd+a`     | Select all            |
| `copy`         | `cmd+c`     | Copy                  |
| `paste`        | `cmd+v`     | Paste                 |
| `cut`          | `cmd+x`     | Cut                   |
| `undo`         | `cmd+z`     | Undo                  |

There is no `lock` alias. iOS has no keyboard-page shortcut that locks the screen;
locking would need a Consumer Control key (AL Lock / Power), and media/consumer keys
are out of scope for this firmware.

## MCP server

`bt-kbd mcp` runs a stdio MCP server with these tools: `type_text`, `press_key`,
`key_combo`, `ios_shortcut` and `status`. The serial port opens on the first tool
call and reopens after an error, so the server starts without the board attached.

Claude Code:

```sh
claude mcp add bt-kbd -- /path/to/bt-kbd --port /dev/cu.usbserial-0001 mcp
```

or in `.mcp.json`:

```json
{
  "mcpServers": {
    "bt-kbd": {
      "command": "bt-kbd",
      "args": ["mcp"],
      "env": { "BT_KBD_PORT": "/dev/cu.usbserial-0001" }
    }
  }
}
```

## Serial protocol

115200 8N1 on UART0. One command per `\n`-terminated line; exactly one reply line
per command, starting with `@`. Other lines (ESP-IDF logs, boot messages) are not
replies and the CLI skips them. Every `@OK` reply is predictable from its command, so
the CLI also skips a late `@OK` left over from an earlier command that timed out.

| Command          | Reply                                                  |
|------------------|--------------------------------------------------------|
| `PING`           | `@OK pong`                                             |
| `STATUS`         | `@OK connected` / `@OK advertising`                    |
| `TYPE <text>`    | `@OK typed <n>`. Text escapes: `\n`, `\t`, `\\` (`\r` decodes but can't be typed) |
| `KEY <name>`     | `@OK key <name>`                                       |
| `COMBO <spec>`   | `@OK combo <spec>`                                     |
| `RELEASE`        | `@OK released`                                         |
| anything else    | `@ERR <reason>`                                        |

`TYPE`, `KEY` and `COMBO` reply `@ERR not connected` when no iPhone is connected.
Keys are paced at 10 ms per press and per release so iOS doesn't drop characters.
Lines are limited to 1024 bytes.

The CLI opens the port without toggling DTR/RTS. On ESP32 dev boards those lines
drive the auto-reset circuit, so toggling them would reboot the board and drop the
BLE link.

## Development

```sh
cargo test                        # protocol + cli (no hardware needed)
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The `protocol` crate also holds the board's command handler (`protocol::device`),
behind a `HidBackend` trait, so the firmware's command logic is unit-tested on the
host. `cli/tests/mcp_stdio.rs` drives `bt-kbd mcp` over stdio (initialize,
tools/list, a tool call).
