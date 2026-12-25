//! Power-fail-safe NVRAM storage for the runtime device configuration.
//!
//! Uses two alternating 4 KiB sectors after the scale-measurement store.

use core::ops::Range;

use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use esp_storage::FlashStorageError;
use medisana_bs_firmware::config::decode_config_record;
use medisana_bs_firmware::config::encode_config_record;
use medisana_bs_firmware::config::DeviceConfig;
use medisana_bs_firmware::config::CONFIG_RECORD_LEN;

use crate::shared_flash::SharedFlash;

/// Two 4 KiB sectors reserved for device configuration.
pub const CONFIG_FLASH_RANGE: Range<u32> = 0x3f_6000..0x3f_8000;

const SECTOR_SIZE: u32 = 4096;
const _: () = assert!(CONFIG_FLASH_RANGE.end - CONFIG_FLASH_RANGE.start == 2 * SECTOR_SIZE);

#[repr(align(4))]
struct AlignedRecord([u8; CONFIG_RECORD_LEN]);

pub struct ConfigStore {
    flash: SharedFlash,
    sequence: u32,
    active_slot: Option<usize>,
}

impl ConfigStore {
    pub const fn new(flash: SharedFlash) -> Self {
        Self {
            flash,
            sequence: 0,
            active_slot: None,
        }
    }

    fn read_slot(&mut self, slot: usize) -> Option<(u32, DeviceConfig)> {
        let mut buffer = AlignedRecord([0; CONFIG_RECORD_LEN]);
        let offset = CONFIG_FLASH_RANGE.start + slot as u32 * SECTOR_SIZE;
        self.flash.read(offset, &mut buffer.0).ok()?;
        decode_config_record(&buffer.0)
    }

    /// Restore the newest valid device configuration, if any.
    pub fn load(&mut self) -> Option<DeviceConfig> {
        let first = self.read_slot(0);
        let second = self.read_slot(1);

        let (slot, sequence, config) = match (first, second) {
            (Some((seq0, config0)), Some((seq1, config1))) => {
                if seq1.wrapping_sub(seq0) < 0x8000_0000 {
                    (1, seq1, config1)
                } else {
                    (0, seq0, config0)
                }
            }
            (Some((seq0, config0)), None) => (0, seq0, config0),
            (None, Some((seq1, config1))) => (1, seq1, config1),
            (None, None) => return None,
        };

        self.sequence = sequence;
        self.active_slot = Some(slot);
        Some(config)
    }

    /// Persist the complete configuration into the inactive slot.
    pub fn save(&mut self, config: &DeviceConfig) -> Result<(), FlashStorageError> {
        let next_sequence = self.sequence.wrapping_add(1);
        let target_slot = match self.active_slot {
            Some(0) => 1,
            Some(_) => 0,
            None => 0,
        };
        let base = CONFIG_FLASH_RANGE.start + target_slot as u32 * SECTOR_SIZE;
        let record = AlignedRecord(encode_config_record(next_sequence, config));

        self.flash.erase(base, base + SECTOR_SIZE)?;
        self.flash.write(base, &record.0)?;

        self.sequence = next_sequence;
        self.active_slot = Some(target_slot);
        Ok(())
    }
}
