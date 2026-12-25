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

- Join an existing Zigbee network as an end device and manage parent polling
  and persistence through the pinned `zigbee-rs` revision.
- Expose manufacturer-specific clusters with manufacturer code `0x1234`:
  - `0xFC00` `Uptime`: `UptimeSeconds` (`0x0000`, `uint32`), reported every
    10 seconds.
  - `0xFC01` `MedisanaScale`: `LatestMeasurement` (`0x0000`, octet string) and
    writable `UnixTime` (`0x0001`, `uint32`).
- Retry failed measurement reports until the coordinator confirms delivery.

## Persons, measurements and persistence

- Merge latest person profile, weight and body composition values per person
  (IDs 1-8) and compute BMI.
- Publish a 24-byte snapshot per updated person to Zigbee2MQTT.
- Persist the merged state of every person in internal flash using two
  alternating 4 KiB sectors (`0x3f4000..0x3f6000`) with sequence number and
  CRC32 protection, sharing the flash driver with the Zigbee persistence
  region (`0x3f0000..0x3f4000`).
- Restore the newest valid snapshot on boot and republish stored person
  measurements after rejoin.
- The ESP32-H2 has no battery-backed wall clock; Zigbee2MQTT supplies `UnixTime`
  on configure and device announce.

## Zigbee2MQTT and Home Assistant

- Provide an external converter installing `medisana-bs-rust-h2` with custom
  clusters and per-person Home Assistant exposes for `name`, `timestamp`,
  `weight`, `bmi`, `calories`, `fat`, `water`, `muscle` and `bone`.
- Person display names are configured in `PERSON_NAMES` in the converter.
- All Home Assistant entities must have explicit names, including exposes with
  a `device_class`.

## Development

- Keep host-testable logic in the library crate with `cargo test --lib`.
- Pin dependencies in `Cargo.toml`/`Cargo.lock` and toolchain settings in
  `rust-toolchain.toml`.
