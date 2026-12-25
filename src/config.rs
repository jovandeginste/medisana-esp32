//! Runtime device configuration exposed over Zigbee and saved in NVRAM.
//!
//! The firmware keeps the BLE scale address, BLE scan timings, periodic
//! measurement refresh interval and the eight person names in a compact
//! power-fail-safe record.

use crate::measurement::MAX_PERSON_ID;

/// Longest person name in UTF-8 bytes.
pub const CONFIG_MAX_PERSON_NAME_LEN: usize = 24;

/// Default Medisana BS410 public BLE address (F4:B8:5E:C7:3A:7E).
pub const DEFAULT_SCALE_ADDRESS: [u8; 6] = [0xF4, 0xB8, 0x5E, 0xC7, 0x3A, 0x7E];

/// Default passive BLE scan interval in milliseconds.
pub const DEFAULT_BLE_SCAN_INTERVAL_MS: u16 = 100;
/// Default passive BLE scan window in milliseconds.
pub const DEFAULT_BLE_SCAN_WINDOW_MS: u16 = 10;
pub const MIN_BLE_SCAN_INTERVAL_MS: u16 = 10;
pub const MAX_BLE_SCAN_INTERVAL_MS: u16 = 10_000;
/// Smallest scan window usable by the BLE HCI (0.0004 s / 0.625 ms = 4).
pub const MIN_BLE_SCAN_WINDOW_MS: u16 = 3;

/// Default interval for re-reporting stored measurements, in seconds.
pub const DEFAULT_REREPORT_INTERVAL_SECS: u32 = 3600;
pub const MAX_REREPORT_INTERVAL_SECS: u32 = 86_400;

/// Default names for scale persons 1 through 8.
pub const DEFAULT_PERSON_NAMES: [&str; MAX_PERSON_ID] = [
    "Person 1",
    "Person 2",
    "Person 3",
    "Person 4",
    "Person 5",
    "Person 6",
    "Person 7",
    "Person 8",
];

/// NVRAM config record header magic.
pub const CONFIG_RECORD_MAGIC: [u8; 4] = *b"MBCF";
/// NVRAM config record format version.
pub const CONFIG_RECORD_VERSION: u8 = 1;
/// Total record size including CRC32 (multiple of the flash write word).
pub const CONFIG_RECORD_LEN: usize = 232;
const _: () = assert!(CONFIG_RECORD_LEN % 4 == 0);

/// Persisted runtime configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceConfig {
    /// Scale BLE public address in display order (MSB first).
    pub scale_address: [u8; 6],
    pub ble_scan_interval_ms: u16,
    pub ble_scan_window_ms: u16,
    /// Seconds between periodic re-reports; zero disables periodic refresh.
    pub rereport_interval_secs: u32,
    pub person_names: [[u8; CONFIG_MAX_PERSON_NAME_LEN]; MAX_PERSON_ID],
    pub person_name_lens: [u8; MAX_PERSON_ID],
}

impl DeviceConfig {
    pub fn new() -> Self {
        let mut config = Self {
            scale_address: DEFAULT_SCALE_ADDRESS,
            ble_scan_interval_ms: DEFAULT_BLE_SCAN_INTERVAL_MS,
            ble_scan_window_ms: DEFAULT_BLE_SCAN_WINDOW_MS,
            rereport_interval_secs: DEFAULT_REREPORT_INTERVAL_SECS,
            person_names: [[0; CONFIG_MAX_PERSON_NAME_LEN]; MAX_PERSON_ID],
            person_name_lens: [0; MAX_PERSON_ID],
        };
        for (index, name) in DEFAULT_PERSON_NAMES.iter().enumerate() {
            config.person_name_lens[index] = name.len() as u8;
            config.person_names[index][..name.len()].copy_from_slice(name.as_bytes());
        }
        config
    }

    pub fn is_valid(&self) -> bool {
        self.scale_address != [0; 6]
            && self.scale_address != [0xFF; 6]
            && (MIN_BLE_SCAN_INTERVAL_MS..=MAX_BLE_SCAN_INTERVAL_MS)
                .contains(&self.ble_scan_interval_ms)
            && self.ble_scan_window_ms >= MIN_BLE_SCAN_WINDOW_MS
            && self.ble_scan_window_ms <= self.ble_scan_interval_ms
            && self.rereport_interval_secs <= MAX_REREPORT_INTERVAL_SECS
            && self.person_names.iter().zip(self.person_name_lens).all(
                |(bytes, len)| {
                    let len = usize::from(len);
                    len <= CONFIG_MAX_PERSON_NAME_LEN
                        && core::str::from_utf8(&bytes[..len]).is_ok()
                },
            )
    }

    /// Name for a person ID (1-8), if the ID is valid.
    pub fn person_name(&self, person: u8) -> Option<&str> {
        let index = usize::from(person).checked_sub(1)?;
        if index >= MAX_PERSON_ID {
            return None;
        }
        let len = usize::from(self.person_name_lens[index]);
        if len > CONFIG_MAX_PERSON_NAME_LEN {
            return None;
        }
        core::str::from_utf8(&self.person_names[index][..len]).ok()
    }

    /// Store a name for a person ID (1-8), returning false if invalid.
    pub fn set_person_name(&mut self, person: u8, name: &str) -> bool {
        let Some(index) = usize::from(person).checked_sub(1) else {
            return false;
        };
        if index >= MAX_PERSON_ID || name.len() > CONFIG_MAX_PERSON_NAME_LEN {
            return false;
        }
        self.person_names[index].fill(0);
        self.person_names[index][..name.len()].copy_from_slice(name.as_bytes());
        self.person_name_lens[index] = name.len() as u8;
        true
    }

    /// Store a 6-byte scale address in display order.
    pub fn set_scale_address(&mut self, address: [u8; 6]) -> bool {
        if address == [0; 6] || address == [0xFF; 6] {
            return false;
        }
        self.scale_address = address;
        true
    }

    pub fn set_ble_scan_interval_ms(&mut self, interval_ms: u16) -> bool {
        if !(MIN_BLE_SCAN_INTERVAL_MS..=MAX_BLE_SCAN_INTERVAL_MS).contains(&interval_ms) {
            return false;
        }
        self.ble_scan_interval_ms = interval_ms;
        true
    }

    pub fn set_ble_scan_window_ms(&mut self, window_ms: u16) -> bool {
        if !(MIN_BLE_SCAN_WINDOW_MS..=MAX_BLE_SCAN_INTERVAL_MS).contains(&window_ms) {
            return false;
        }
        self.ble_scan_window_ms = window_ms;
        true
    }

    pub fn set_rereport_interval_secs(&mut self, seconds: u32) -> bool {
        if seconds > MAX_REREPORT_INTERVAL_SECS {
            return false;
        }
        self.rereport_interval_secs = seconds;
        true
    }
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self::new()
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Encode the complete device configuration for NVRAM storage.
pub fn encode_config_record(sequence: u32, config: &DeviceConfig) -> [u8; CONFIG_RECORD_LEN] {
    let mut out = [0u8; CONFIG_RECORD_LEN];
    out[0..4].copy_from_slice(&CONFIG_RECORD_MAGIC);
    out[4] = CONFIG_RECORD_VERSION;
    out[8..12].copy_from_slice(&sequence.to_le_bytes());
    out[12..18].copy_from_slice(&config.scale_address);
    out[18..20].copy_from_slice(&config.ble_scan_interval_ms.to_le_bytes());
    out[20..22].copy_from_slice(&config.ble_scan_window_ms.to_le_bytes());
    out[22..26].copy_from_slice(&config.rereport_interval_secs.to_le_bytes());

    for (index, name) in config.person_names.iter().enumerate() {
        let start = 26 + index * (1 + CONFIG_MAX_PERSON_NAME_LEN);
        out[start] = config.person_name_lens[index];
        out[start + 1..start + 1 + CONFIG_MAX_PERSON_NAME_LEN].copy_from_slice(name);
    }

    let crc = crc32(&out[..CONFIG_RECORD_LEN - 4]);
    out[CONFIG_RECORD_LEN - 4..].copy_from_slice(&crc.to_le_bytes());
    out
}

/// Decode and validate an NVRAM configuration record.
pub fn decode_config_record(input: &[u8]) -> Option<(u32, DeviceConfig)> {
    if input.len() < CONFIG_RECORD_LEN {
        return None;
    }
    let record = &input[..CONFIG_RECORD_LEN];
    if record[0..4] != CONFIG_RECORD_MAGIC || record[4] != CONFIG_RECORD_VERSION {
        return None;
    }

    let stored_crc = u32::from_le_bytes([
        record[CONFIG_RECORD_LEN - 4],
        record[CONFIG_RECORD_LEN - 3],
        record[CONFIG_RECORD_LEN - 2],
        record[CONFIG_RECORD_LEN - 1],
    ]);
    if crc32(&record[..CONFIG_RECORD_LEN - 4]) != stored_crc {
        return None;
    }

    let sequence = u32::from_le_bytes([record[8], record[9], record[10], record[11]]);
    let mut config = DeviceConfig {
        scale_address: [
            record[12], record[13], record[14], record[15], record[16], record[17],
        ],
        ble_scan_interval_ms: u16::from_le_bytes([record[18], record[19]]),
        ble_scan_window_ms: u16::from_le_bytes([record[20], record[21]]),
        rereport_interval_secs: u32::from_le_bytes([
            record[22], record[23], record[24], record[25],
        ]),
        person_names: [[0; CONFIG_MAX_PERSON_NAME_LEN]; MAX_PERSON_ID],
        person_name_lens: [0; MAX_PERSON_ID],
    };
    for (index, name) in config.person_names.iter_mut().enumerate() {
        let start = 26 + index * (1 + CONFIG_MAX_PERSON_NAME_LEN);
        config.person_name_lens[index] = record[start];
        name.copy_from_slice(&record[start + 1..start + 1 + CONFIG_MAX_PERSON_NAME_LEN]);
    }

    config.is_valid().then_some((sequence, config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_round_trip() {
        let config = DeviceConfig::new();
        assert!(config.is_valid());
        assert_eq!(config.person_name(1), Some("Person 1"));
        assert_eq!(config.person_name(5), Some("Person 5"));
        assert_eq!(config.person_name(8), Some("Person 8"));
        assert_eq!(config.scale_address, DEFAULT_SCALE_ADDRESS);

        let record = encode_config_record(42, &config);
        let (sequence, restored) = decode_config_record(&record).expect("valid record");
        assert_eq!(sequence, 42);
        assert_eq!(restored, config);
    }

    #[test]
    fn persists_changed_fields() {
        let mut config = DeviceConfig::new();
        assert!(config.set_person_name(6, "Zes"));
        assert!(config.set_scale_address([0x11, 0x22, 0x33, 0x44, 0x55, 0x66]));
        assert!(config.set_ble_scan_interval_ms(200));
        assert!(config.set_ble_scan_window_ms(20));
        assert!(config.set_rereport_interval_secs(300));
        assert!(config.is_valid());

        let record = encode_config_record(9, &config);
        let (_, restored) = decode_config_record(&record).expect("valid record");
        assert_eq!(restored, config);
        assert_eq!(restored.person_name(6), Some("Zes"));
    }

    #[test]
    fn validates_fields() {
        let mut config = DeviceConfig::new();
        assert!(!config.set_person_name(9, "Nobody"));
        assert!(!config.set_person_name(1, "1234567890123456789012345"));
        assert!(config.set_person_name(1, "Zoë"));
        assert_eq!(config.person_name(1), Some("Zoë"));

        assert!(!config.set_scale_address([0; 6]));
        assert!(!config.set_scale_address([0xFF; 6]));
        assert!(config.set_scale_address([1, 2, 3, 4, 5, 6]));

        // Window larger than interval is invalid.
        assert!(config.set_ble_scan_interval_ms(100));
        assert!(config.set_ble_scan_window_ms(50));
        assert!(config.is_valid());
        assert!(config.set_ble_scan_window_ms(100));
        assert!(config.set_ble_scan_interval_ms(50));
        assert!(!config.is_valid());

        assert!(config.set_ble_scan_interval_ms(10_000));
        assert!(config.is_valid());
        assert!(!config.set_ble_scan_interval_ms(MAX_BLE_SCAN_INTERVAL_MS + 1));
        assert!(!config.set_ble_scan_window_ms(0));
        assert!(!config.set_ble_scan_window_ms(MIN_BLE_SCAN_WINDOW_MS - 1));
        assert!(!config.set_rereport_interval_secs(MAX_REREPORT_INTERVAL_SECS + 1));
    }

    #[test]
    fn rejects_corrupted_records() {
        let config = DeviceConfig::new();
        let record = encode_config_record(7, &config);

        assert!(decode_config_record(&record[..CONFIG_RECORD_LEN - 1]).is_none());

        let mut bad_crc = record;
        bad_crc[30] ^= 0x01;
        assert!(decode_config_record(&bad_crc).is_none());

        let mut bad_magic = record;
        bad_magic[0] ^= 0x01;
        assert!(decode_config_record(&bad_magic).is_none());

        let mut bad_version = record;
        bad_version[4] = CONFIG_RECORD_VERSION + 1;
        assert!(decode_config_record(&bad_version).is_none());
    }
}
