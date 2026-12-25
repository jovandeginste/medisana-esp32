# medisana-esp32

Pure-Rust firmware targeting the ESP32-H2, using its IEEE 802.15.4 radio
instead of Wi-Fi/MQTT. The device joins an existing Zigbee network as an end
device and is meant to be consumed through Zigbee2MQTT.

Current state:

- Joins any open Zigbee network (`extended_pan_id` wildcard). The initial
  version scans channel 11 only (the Zigbee2MQTT network it was brought up on);
  adjust `CHANNELS` in `src/main.rs` to match your network. Scanning all
  channels with `SCAN_DURATION = 1` still returned 34 beacons and overflowed the
  16-entry neighbour table in the pinned `zigbee-rs` revision.
- Exposes a manufacturer-specific `Uptime` cluster (`0xFC00`, placeholder
  manufacturer code `0x1234`) with `UptimeSeconds` (`0x0000`, `uint32`,
  read-only/reportable), reported every 10 seconds.
- Acts as a BLE central for the Medisana BS410 scale at its public address
  `F4:B8:5E:C7:3A:7E`. Adjust the target in `src/scale_ble.rs` for another
  scale. It subscribes to the person (`0x8a82`),
  weight (`0x8a21`) and body (`0x8a22`) characteristics, writes the current
  scale clock to the command characteristic (`0x8a81`) and decodes the
  notifications.
- Merges the latest weight/body/person data per person (1-8), computes BMI and
  publishes the snapshot on a manufacturer-specific `MedisanaScale` cluster
  (`0xFC01`, manufacturer code `0x1234`):
  - `LatestMeasurement` (`0x0000`, octet string): 24-byte snapshot, reported
    as Report Attributes.
  - `UnixTime` (`0x0001`, `uint32`, writable): coordinator-supplied wall clock
    used to set the BS410 clock. The ESP32-H2 has no battery-backed clock, so
    Zigbee2MQTT writes this on configure and whenever the device announces
    itself. Measurements are retried until Zigbee confirms delivery.
- Uses a passive, low-duty BLE scan (10%) so BLE and Zigbee share the
  ESP32-H2 radio without starving the Zigbee parent link.
- Persists the merged state (profile, weight, body values and timestamps) for
  all eight persons in internal flash, in two alternating 4 KiB sectors
  (`0x3f4000..0x3f6000`) protected by a sequence number and CRC32. On boot the
  newest valid snapshot is restored, its non-empty persons are queued for
  Zigbee reporting, and later scale samples merge with the restored state. A
  power loss during a save falls back to the previous slot. The flash mutex is
  shared with the Zigbee persistence region (`0x3f0000..0x3f4000`).

The project is pinned to `zigbee-rs` revision `3b0baa8` and uses a nightly
toolchain because its `esp-hal`/`esp-radio` dependencies require nightly.

## Zigbee2MQTT

Copy `zigbee2mqtt/medisana-bs-rust-h2.mjs` to Zigbee2MQTT's
`external_converters` directory and set `advanced.enable_external_js: true` in
Zigbee2MQTT's configuration (required since 2.11). On pairing, the device is
recognised by its Basic cluster model identifier `medisana-bs-rust-h2` and
exposes `uptime`, `linkquality` and per-person sensors (`person_<id>_name`,
`_weight`, `_timestamp`, `_calories`, `_fat`, `_water`, `_muscle`, `_bone`,
`_bmi`). The person names are the `PERSON_NAMES` array at the top of the
converter. If you change the model identifier, cluster/attribute IDs or
manufacturer code in the firmware, update the matching constants at the top of
the converter.

## Build and flash

Prerequisites: Rust nightly with `rust-src`, the `riscv32imac-unknown-none-elf`
target, and `espflash`. The checked-in `rust-toolchain.toml` and `.cargo/config.toml`
set these up when using rustup.

```sh
cargo build --release --features firmware
cargo run --release --features firmware
```

Host-side tests for the pure logic (override the embedded target/build-std
settings from `.cargo/config.toml`):

```sh
cargo test --lib --target x86_64-unknown-linux-gnu -Z build-std=std,panic_abort
```
