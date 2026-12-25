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
- Runs as a mains-powered end device with receiver on when idle
  (`CAPABILITY = 0x8C`). Zigbee2MQTT commands and OTA blocks are delivered
  directly instead of waiting for parent polls; the `zigbee-rs` stack still
  handles network/key persistence and link maintenance.
- Acts as a BLE central for the Medisana BS410 scale. The default public
  address is `F4:B8:5E:C7:3A:7E` and can be changed at runtime over Zigbee. It
  subscribes to the person (`0x8a82`),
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
- Uses a passive, low-duty BLE scan (default 10 ms window / 100 ms interval)
  so BLE and Zigbee share the ESP32-H2 radio. The scan timings are configurable
  over Zigbee, and scanning is paused while an OTA image downloads so the
  Zigbee transfer gets the radio.
- Exposes a manufacturer-specific `MedisanaConfig` cluster (`0xFC02`,
  manufacturer code `0x1234`) with read/write attributes for:
  - `ScaleAddress` (`0x0000`, 6-byte octet string): BLE public address of the
    scale.
  - `BleScanIntervalMs` / `BleScanWindowMs` (`0x0001`/`0x0002`, `uint16`,
    10-10000 ms interval and 3-10000 ms window).
  - `RereportIntervalS` (`0x0003`, `uint32`): periodic refresh interval for
    stored measurements; `0` disables it.
  - `Person1Name`..`Person8Name` (`0x0010`..`0x0017`, character strings, up to
    24 UTF-8 bytes). The firmware defaults to generic names `Person 1`..`Person 8`.
  Values are validated, applied immediately and persisted in flash.
- Persists the merged state (profile, weight, body values and timestamps) for
  all eight persons in internal flash, in two alternating 4 KiB sectors
  (`0x3f4000..0x3f6000`) protected by a sequence number and CRC32. On boot the
  newest valid snapshot is restored, its non-empty persons are queued for
  Zigbee reporting, and later scale samples merge with the restored state. A
  power loss during a save falls back to the previous slot. The flash mutex is
  shared with the Zigbee persistence region (`0x3f0000..0x3f4000`) and the
  device configuration store (`0x3f6000..0x3f8000`, also two alternating
  sectors). The last stored snapshot of every person with data is re-reported
  at the configured `RereportIntervalS` interval (default 3600 seconds).
- Supports Zigbee OTA firmware updates as a standard OTA client (`0x0019`).
  It uses Image Page Requests (400-byte pages with 50-byte blocks) so page
  downloads are not limited to one block per request. The partition table
  (`partitions.csv`) has `otadata`, `factory`, `ota_0` and `ota_1` slots of
  1.25 MiB each while keeping the NVRAM sectors at `0x3f0000..0x3f6000`.
  Images are served by Zigbee2MQTT; the firmware validates the received ESP
  image (SHA-256) before activating the inactive slot and confirming it as
  valid on boot.

The project is pinned to `zigbee-rs` revision `3b0baa8` and uses a nightly
toolchain because its `esp-hal`/`esp-radio` dependencies require nightly.

## Zigbee2MQTT

Copy `zigbee2mqtt/medisana-bs-rust-h2.mjs` to Zigbee2MQTT's
`external_converters` directory and set `advanced.enable_external_js: true` in
Zigbee2MQTT's configuration (required since 2.11). On pairing, the device is
recognised by its Basic cluster model identifier `medisana-bs-rust-h2` and
exposes `linkquality`, per-person sensors (`person_<id>_name`, `_weight`,
`_timestamp`, `_calories`, `_fat`, `_water`, `_muscle`, `_bone`, `_bmi`) and
writable configuration entities (`scale_address`, `ble_scan_interval_ms`,
`ble_scan_window_ms`, `rereport_interval_s`). Person names are stored on the
device and exposed as editable `person_<id>_name` text entities; changes made
in Z2M are written over Zigbee and persisted in NVRAM. The converter reads
the live configuration on configure and device announce. If you change the
model identifier, cluster/attribute IDs or manufacturer code in the firmware,
update the matching constants at the top of the converter.

## Build and flash

Prerequisites: Rust nightly with `rust-src`, the `riscv32imac-unknown-none-elf`
target, and `espflash`. The checked-in `rust-toolchain.toml` and `.cargo/config.toml`
set these up when using rustup. `.cargo/config.toml` also sets `ESP_LOG=info`
so the Zigbee stack's verbose trace logging stays off; override `ESP_LOG` for
diagnostics.

```sh
cargo build --release --features firmware
cargo run --release --features firmware
```

`cargo run` uses `partitions.csv` and flashes the `factory` app. For a manual
flash or first migration to the OTA partition layout:

```sh
espflash flash --chip esp32h2 --port /dev/ttyACM0 \
  --partition-table partitions.csv --target-app-partition factory \
  target/riscv32imac-unknown-none-elf/release/medisana-bs-firmware
```

After flashing the factory image over a device that previously booted an OTA
slot, clear the OTA data partition so the factory slot is selected:
`espflash erase-region --chip esp32h2 --port /dev/ttyACM0 0x10000 0x2000`.
The NVRAM sectors at `0x3f0000..0x3f6000` are outside the app partitions and
survive these flashes.

## OTA firmware updates

The converter enables Zigbee2MQTT OTA support (`ota: true`). To configure a
person name or the scale address over Z2M you can use the writable entities in
the frontend/Home Assistant, or publish a set message such as:
`mosquitto_pub -t zigbee2mqtt/bs410/set -m '{"person_1_name":"Person 1"}'`.

Build a new firmware with an incremented file version:

```sh
OTA_FILE_VERSION=2 cargo build --release --features firmware
./scripts/build-ota-image.py \
  --elf target/riscv32imac-unknown-none-elf/release/medisana-bs-firmware \
  --version 2 --output ota/medisana-bs-rust-h2_v2.zigbee --index ota/index.json
```

Copy the `.zigbee` image and `index.json` into Zigbee2MQTT's `data/ota/`
directory and configure Zigbee2MQTT:

```yaml
ota:
  zigbee_ota_override_index_location: ota/index.json
  # Optional: lower the default 250 ms delay between block responses.
  # 1-10 ms works well; the Zigbee link itself still paces individual blocks.
  image_block_response_delay: 10
```

Restart Zigbee2MQTT; the update becomes available for the device and can be
started from the frontend/Home Assistant or with:

```sh
mosquitto_pub -h <broker> -u <user> -P <password> \
  -t zigbee2mqtt/bridge/request/device/ota_update/update \
  -m '{"id":"0x1051dbfffe686391","image_block_response_delay":1}'
```

The H2 advertises the OTA client cluster in its output cluster list. While an
OTA image downloads it pauses the BLE scan, writes only the UpgradeImage
payload to the inactive `ota_*` slot, validates the ESP image SHA-256 hash,
sends Upgrade End Request, writes the `otadata` selection, reboots into the new
slot and marks it valid. The factory slot remains available as a fallback.
Larger blocks (60+ bytes) were not beneficial on the test network: frame loss
increased enough to cancel out the larger payload.

Host-side tests for the pure logic (override the embedded target/build-std
settings from `.cargo/config.toml`):

```sh
cargo test --lib --target x86_64-unknown-linux-gnu -Z build-std=std,panic_abort
```
