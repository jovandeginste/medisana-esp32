# Requirements

## Hardware and scale

- Target: ESP32-H2 with 4 MiB internal flash (ESP32-H2-DevKitM-1).
- Read a real Medisana BS410 scale over BLE at public address
  `F4:B8:5E:C7:3A:7E`; no fake scale or host-side BT bridge.
- Keep the BLE connection passive and low-duty so Zigbee and BLE coexist on
  the shared ESP32-H2 radio.
- Decode the BS410 person (`0x8a82`), weight (`0x8a21`) and body (`0x8a22`)
  notifications, and set the scale clock through command characteristic
  `0x8a81`.

## Zigbee

- Join an existing Zigbee network as a mains-powered end device with receiver
  on when idle, using the pinned `zigbee-rs` revision for network operation
  and persistence.
- Expose manufacturer-specific clusters with manufacturer code `0x1234`:
  - `0xFC01` `MedisanaScale`: `LatestMeasurement` (`0x0000`, octet string) and
    writable `UnixTime` (`0x0001`, `uint32`).
  - `0xFC02` `MedisanaConfig`: writable `ScaleAddress`, `BleScanIntervalMs`,
    `BleScanWindowMs`, `RereportIntervalS` and `Person1Name`..`Person8Name`.
- Retry failed measurement reports until the coordinator confirms delivery.
- Support Zigbee OTA Upgrade (`0x0019`) as a client on the coordinator network:
  expose it in the output cluster list, request/accept image pages with
  multiple blocks per page, validate the ESP image before activation and write
  the otadata selection.
- Use a partition table with `otadata`, `factory`, `ota_0` and `ota_1`, while
  preserving the Zigbee and scale NVRAM sectors at `0x3f0000..0x3f6000`.
- Pause BLE scanning while an OTA download is active to avoid radio contention.

## Persons, measurements and persistence

- Merge latest person profile, weight and body composition values per person
  (IDs 1-8) and compute BMI.
- Publish a 24-byte snapshot per updated person to Zigbee2MQTT.
- Persist the merged state of every person in internal flash using two
  alternating 4 KiB sectors (`0x3f4000..0x3f6000`) with sequence number and
  CRC32 protection, sharing the flash driver with the Zigbee persistence
  region (`0x3f0000..0x3f4000`) and device configuration store
  (`0x3f6000..0x3f8000`).
- Persist configuration written from Zigbee2MQTT and apply it at runtime.
  Default person names are generic (`Person 1`..`Person 8`).
- Restore the newest valid snapshot on boot and republish stored person
  measurements after rejoin.
- Re-report the last stored measurement of every person with data at the
  configured interval (default hourly).
- The ESP32-H2 has no battery-backed wall clock; Zigbee2MQTT supplies `UnixTime`
  on configure and device announce.

## Zigbee2MQTT and Home Assistant

- Provide an external converter installing `medisana-bs-rust-h2` with custom
  clusters and per-person Home Assistant exposes for `name`, `timestamp`,
  `weight`, `bmi`, `calories`, `fat`, `water`, `muscle` and `bone`.
- Expose the firmware configuration fields and person display names as
  writable Z2M entities; names are stored on the device and read back by the
  converter on configure/announce.
- All Home Assistant entities must have explicit names, including exposes with
  a `device_class`.
- Advertise OTA support in the converter and provide a local OTA index/image
  build script (`scripts/build-ota-image.py`).

## Development

- Keep host-testable logic in the library crate with `cargo test --lib`.
- Pin dependencies in `Cargo.toml`/`Cargo.lock` and toolchain settings in
  `rust-toolchain.toml`.
