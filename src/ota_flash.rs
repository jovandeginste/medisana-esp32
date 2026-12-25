//! Flash handling for Zigbee OTA updates on the ESP32-H2.
//!
//! Layout matches `partitions.csv`:
//! - otadata: data/ota 0x10000..0x12000 (two 4 KiB slots)
//! - factory: app      0x20000..0x160000
//! - ota_0:   app      0x160000..0x2a0000
//! - ota_1:   app      0x2a0000..0x3e0000
//! - Zigbee persistence 0x3f0000..0x3f4000
//! - scale records      0x3f4000..0x3f6000

use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use esp_storage::FlashStorageError;
use medisana_bs_firmware::ota::OtaDataEntry;
use medisana_bs_firmware::ota::OTA_STATE_NEW;
use medisana_bs_firmware::ota::OTA_STATE_PENDING_VERIFY;
use medisana_bs_firmware::ota::OTA_STATE_VALID;
use sha2::Digest;
use sha2::Sha256;

use crate::shared_flash::SharedFlash;

const OTADATA_BASE: u32 = 0x1_0000;
const OTADATA_SLOT_SIZE: u32 = 0x1000;
pub const OTA_SLOT_SIZE: u32 = 0x14_0000;
const OTA_SLOT_BASES: [u32; 2] = [0x16_0000, 0x2a_0000];
const FLASH_SECTOR_SIZE: u32 = 0x1000;

#[repr(align(4))]
struct Aligned<const N: usize>([u8; N]);

impl<const N: usize> Aligned<N> {
    const fn new() -> Self {
        Self([0; N])
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum OtaFlashError {
    Flash(FlashStorageError),
    BadImage,
    ImageTooLarge,
    UnalignedImage,
    UnsupportedSlot,
}

impl From<FlashStorageError> for OtaFlashError {
    fn from(error: FlashStorageError) -> Self {
        Self::Flash(error)
    }
}

/// Flash-side OTA state: otadata selection/confirmation and image writer.
pub struct OtaFlash {
    flash: SharedFlash,
}

impl OtaFlash {
    pub const fn new(flash: SharedFlash) -> Self {
        Self { flash }
    }

    fn read_bytes(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), OtaFlashError> {
        self.flash.read(offset, bytes)?;
        Ok(())
    }

    /// Offset of the app partition the bootloader mapped for this app.
    pub fn booted_app_offset() -> Option<u32> {
        use esp_hal::flash::flash_mmu_drom_entries;
        use esp_hal::flash::flash_mmu_entry_offset;

        let drom = flash_mmu_drom_entries();
        let entry = drom.end.checked_sub(1)?;
        flash_mmu_entry_offset(entry)
    }

    pub fn booted_slot(&self) -> Option<usize> {
        let offset = Self::booted_app_offset()?;
        OTA_SLOT_BASES.iter().position(|&base| base == offset)
    }

    /// Next OTA slot to write, avoiding the currently running slot.
    pub fn next_target_slot(&self) -> usize {
        match self.booted_slot() {
            Some(0) => 1,
            Some(_) => 0,
            None => 0,
        }
    }

    pub fn slot_base(slot: usize) -> Result<u32, OtaFlashError> {
        OTA_SLOT_BASES
            .get(slot)
            .copied()
            .ok_or(OtaFlashError::UnsupportedSlot)
    }

    fn read_ota_entries(&mut self) -> Result<[OtaDataEntry; 2], OtaFlashError> {
        let mut entries = [OtaDataEntry::uninitialized(); 2];
        for (index, entry) in entries.iter_mut().enumerate() {
            let mut raw = Aligned::<32>::new();
            let offset = OTADATA_BASE + index as u32 * OTADATA_SLOT_SIZE;
            self.read_bytes(offset, &mut raw.0)?;
            *entry = OtaDataEntry::from_bytes(&raw.0).unwrap_or_else(OtaDataEntry::uninitialized);
        }
        Ok(entries)
    }

    fn selected_ota_data_slot(entries: &[OtaDataEntry; 2]) -> Option<usize> {
        let [first, second] = entries;
        let first_empty = first.is_uninitialized();
        let second_empty = second.is_uninitialized();
        if first_empty && second_empty {
            None
        } else if first_empty {
            Some(1)
        } else if second_empty || first.ota_seq > second.ota_seq {
            Some(0)
        } else {
            Some(1)
        }
    }

    fn slot_from_seq(seq: u32) -> usize {
        seq.wrapping_sub(1) as usize % OTA_SLOT_BASES.len()
    }

    fn write_ota_entry(&mut self, index: usize, entry: &OtaDataEntry) -> Result<(), OtaFlashError> {
        let base = OTADATA_BASE + index as u32 * OTADATA_SLOT_SIZE;
        let raw = Aligned(entry.to_bytes());
        self.flash.erase(base, base + FLASH_SECTOR_SIZE)?;
        self.flash.write(base, &raw.0)?;
        Ok(())
    }

    /// Confirm a newly booted OTA image as valid. Returns the booted OTA slot,
    /// if any, and whether its otadata state was updated.
    pub fn confirm_booted_image(&mut self) -> Result<(Option<usize>, bool), OtaFlashError> {
        let Some(slot) = self.booted_slot() else {
            return Ok((None, false));
        };
        let entries = self.read_ota_entries()?;
        let Some(data_slot) = Self::selected_ota_data_slot(&entries) else {
            return Ok((Some(slot), false));
        };
        let entry = entries[data_slot];
        if entry.is_uninitialized() || Self::slot_from_seq(entry.ota_seq) != slot {
            return Ok((Some(slot), false));
        }
        if entry.ota_state == OTA_STATE_NEW || entry.ota_state == OTA_STATE_PENDING_VERIFY {
            let updated = OtaDataEntry {
                ota_state: OTA_STATE_VALID,
                ..entry
            };
            self.write_ota_entry(data_slot, &updated)?;
            return Ok((Some(slot), true));
        }
        Ok((Some(slot), false))
    }

    /// Select `target_slot` for the next boot by writing a new otadata entry.
    pub fn activate_slot(&mut self, target_slot: usize) -> Result<(), OtaFlashError> {
        if target_slot >= OTA_SLOT_BASES.len() {
            return Err(OtaFlashError::UnsupportedSlot);
        }
        let entries = self.read_ota_entries()?;
        let max_seq = entries
            .iter()
            .filter(|entry| !entry.is_uninitialized())
            .map(|entry| entry.ota_seq)
            .max();

        let mut new_seq = match max_seq {
            Some(seq) => seq.wrapping_add(1),
            None => 1,
        };
        if Self::slot_from_seq(new_seq) != target_slot {
            new_seq = new_seq.wrapping_add(1);
        }
        if Self::slot_from_seq(new_seq) != target_slot {
            return Err(OtaFlashError::UnsupportedSlot);
        }

        let write_slot = match Self::selected_ota_data_slot(&entries) {
            Some(0) => 1,
            _ => 0,
        };
        let entry = OtaDataEntry::new(new_seq, OTA_STATE_NEW);
        self.write_ota_entry(write_slot, &entry)?;
        Ok(())
    }

    pub fn image_writer(&mut self, slot: usize) -> Result<OtaImageWriter, OtaFlashError> {
        Ok(OtaImageWriter::new(self.flash, Self::slot_base(slot)?))
    }

    pub fn validate_image(&mut self, slot: usize, written_len: u32) -> Result<u32, OtaFlashError> {
        let base = Self::slot_base(slot)?;
        if written_len == 0 || written_len > OTA_SLOT_SIZE {
            return Err(OtaFlashError::ImageTooLarge);
        }

        let mut header = Aligned::<24>::new();
        self.read_bytes(base, &mut header.0)?;
        if header.0[0] != 0xE9 || header.0[1] == 0 || header.0[1] > 16 {
            return Err(OtaFlashError::BadImage);
        }
        if header.0[23] == 0 {
            // We only accept images with the appended SHA-256 validation hash.
            return Err(OtaFlashError::BadImage);
        }

        let mut image_len = 24u32;
        for _ in 0..header.0[1] {
            let mut segment = Aligned::<8>::new();
            if image_len.checked_add(8).is_none_or(|end| end > OTA_SLOT_SIZE) {
                return Err(OtaFlashError::BadImage);
            }
            self.read_bytes(base + image_len, &mut segment.0)?;
            let data_len = u32::from_le_bytes([
                segment.0[4],
                segment.0[5],
                segment.0[6],
                segment.0[7],
            ]);
            if data_len % 4 != 0 || data_len >= OTA_SLOT_SIZE {
                return Err(OtaFlashError::BadImage);
            }
            image_len = image_len
                .checked_add(8)
                .and_then(|value| value.checked_add(data_len))
                .ok_or(OtaFlashError::BadImage)?;
            if image_len > OTA_SLOT_SIZE {
                return Err(OtaFlashError::BadImage);
            }
        }

        // Checksum byte plus padding to the next 16-byte boundary, then the
        // 32-byte SHA-256 validation hash appended by espflash.
        let hashed_len = (image_len + 1 + 15) & !15;
        let total_len = hashed_len
            .checked_add(32)
            .ok_or(OtaFlashError::BadImage)?;
        if total_len != written_len || total_len > OTA_SLOT_SIZE {
            return Err(OtaFlashError::BadImage);
        }

        let mut hasher = Sha256::new();
        let mut remaining = hashed_len;
        let mut offset = base;
        let mut chunk = Aligned::<256>::new();
        while remaining > 0 {
            let take = remaining.min(chunk.0.len() as u32);
            self.read_bytes(offset, &mut chunk.0[..take as usize])?;
            hasher.update(&chunk.0[..take as usize]);
            offset += take;
            remaining -= take;
        }
        let digest = hasher.finalize();

        let mut expected = [0u8; 32];
        self.read_bytes(base + hashed_len, &mut expected)?;
        if digest.as_slice() != expected {
            return Err(OtaFlashError::BadImage);
        }
        Ok(total_len)
    }
}

/// Streaming writer for an ESP application image into an OTA slot.
pub struct OtaImageWriter {
    flash: SharedFlash,
    slot_base: u32,
    erased_until: u32,
    flash_offset: u32,
    buffer: Aligned<256>,
    buffer_len: usize,
    received: u32,
}

impl OtaImageWriter {
    const fn new(flash: SharedFlash, slot_base: u32) -> Self {
        Self {
            flash,
            slot_base,
            erased_until: 0,
            flash_offset: 0,
            buffer: Aligned::new(),
            buffer_len: 0,
            received: 0,
        }
    }

    fn ensure_erased(&mut self, end: u32) -> Result<(), OtaFlashError> {
        if end > OTA_SLOT_SIZE {
            return Err(OtaFlashError::ImageTooLarge);
        }
        while self.erased_until < end {
            let start = self.slot_base + self.erased_until;
            self.flash
                .erase(start, start + FLASH_SECTOR_SIZE)?;
            self.erased_until += FLASH_SECTOR_SIZE;
        }
        Ok(())
    }

    fn flush_words(&mut self) -> Result<(), OtaFlashError> {
        let write_len = self.buffer_len & !3;
        if write_len == 0 {
            return Ok(());
        }
        let end = self.flash_offset + write_len as u32;
        self.ensure_erased(end)?;
        self.flash
            .write(self.slot_base + self.flash_offset, &self.buffer.0[..write_len])?;
        self.flash_offset += write_len as u32;
        self.buffer
            .0
            .copy_within(write_len..self.buffer_len, 0);
        self.buffer_len -= write_len;
        Ok(())
    }

    pub fn append(&mut self, data: &[u8]) -> Result<(), OtaFlashError> {
        if self.received.checked_add(data.len() as u32).is_none()
            || self.received + data.len() as u32 > OTA_SLOT_SIZE
        {
            return Err(OtaFlashError::ImageTooLarge);
        }
        self.received += data.len() as u32;
        for chunk in data.chunks(self.buffer.0.len() - self.buffer_len) {
            self.buffer.0[self.buffer_len..self.buffer_len + chunk.len()].copy_from_slice(chunk);
            self.buffer_len += chunk.len();
            if self.buffer_len >= 128 {
                self.flush_words()?;
            }
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<u32, OtaFlashError> {
        self.flush_words()?;
        if self.buffer_len != 0 {
            return Err(OtaFlashError::UnalignedImage);
        }
        Ok(self.flash_offset)
    }

    pub fn received_len(&self) -> u32 {
        self.received
    }
}
