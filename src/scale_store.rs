//! Power-fail-safe NVRAM storage for the last measurement of every person.
//!
//! Two 4 KiB sectors are used as alternating slots. Every save erases and
//! writes the inactive slot with a monotonically increasing sequence number
//! and CRC32, so a reset while saving still leaves the previous complete
//! snapshot in the other slot. Loading picks the valid slot with the newer
//! sequence number.

use core::ops::Range;

use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use esp_storage::FlashStorageError;
use medisana_bs_firmware::measurement::decode_scale_record;
use medisana_bs_firmware::measurement::encode_scale_record;
use medisana_bs_firmware::measurement::ScaleState;
use medisana_bs_firmware::measurement::SCALE_RECORD_LEN;

use crate::shared_flash::SharedFlash;

/// Two 4 KiB sectors reserved for scale records, after the Zigbee storage
/// region and at the end of the onboard 4 MiB flash.
pub const SCALE_FLASH_RANGE: Range<u32> = 0x3f_4000..0x3f_6000;

const SECTOR_SIZE: u32 = 4096;
const _: () = assert!(SCALE_FLASH_RANGE.end - SCALE_FLASH_RANGE.start == 2 * SECTOR_SIZE);

/// `FlashStorage` reads/writes safely through a 4-byte aligned buffer without
/// allocating its 4 KiB fallback buffer on the stack.
#[repr(align(4))]
struct AlignedRecord([u8; SCALE_RECORD_LEN]);

pub struct ScaleStore {
    flash: SharedFlash,
    sequence: u32,
    active_slot: Option<usize>,
}

impl ScaleStore {
    pub const fn new(flash: SharedFlash) -> Self {
        Self {
            flash,
            sequence: 0,
            active_slot: None,
        }
    }

    fn read_slot(&mut self, slot: usize) -> Option<(u32, ScaleState)> {
        let mut buffer = AlignedRecord([0; SCALE_RECORD_LEN]);
        let offset = SCALE_FLASH_RANGE.start + slot as u32 * SECTOR_SIZE;
        self.flash.read(offset, &mut buffer.0).ok()?;
        decode_scale_record(&buffer.0)
    }

    /// Restore the newest valid snapshot, if any.
    pub fn load(&mut self) -> Option<ScaleState> {
        let first = self.read_slot(0);
        let second = self.read_slot(1);

        let (slot, sequence, state) = match (first, second) {
            (Some((seq0, state0)), Some((seq1, state1))) => {
                if seq1.wrapping_sub(seq0) < 0x8000_0000 {
                    (1, seq1, state1)
                } else {
                    (0, seq0, state0)
                }
            }
            (Some((seq0, state0)), None) => (0, seq0, state0),
            (None, Some((seq1, state1))) => (1, seq1, state1),
            (None, None) => return None,
        };

        self.sequence = sequence;
        self.active_slot = Some(slot);
        Some(state)
    }

    /// Persist the complete per-person state. The current active slot is left
    /// untouched until the new record has been written.
    pub fn save(&mut self, state: &ScaleState) -> Result<(), FlashStorageError> {
        let next_sequence = self.sequence.wrapping_add(1);
        let target_slot = match self.active_slot {
            Some(0) => 1,
            Some(_) => 0,
            None => 0,
        };
        let base = SCALE_FLASH_RANGE.start + target_slot as u32 * SECTOR_SIZE;
        let record = AlignedRecord(encode_scale_record(next_sequence, state));

        self.flash.erase(base, base + SECTOR_SIZE)?;
        self.flash.write(base, &record.0)?;

        self.sequence = next_sequence;
        self.active_slot = Some(target_slot);
        Ok(())
    }
}
