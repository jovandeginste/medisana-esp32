//! Shared access to the internal SPI flash.
//!
//! The Zigbee stack persists its information bases in one flash region and the
//! scale store persists per-person measurements in another. Both go through the
//! same [`FlashStorage`], serialized by a mutex because the ROM flash path takes
//! exclusive control of the cache while erasing or writing.

use embedded_storage::nor_flash::{
    ErrorType, MultiwriteNorFlash, NorFlash, ReadNorFlash,
};
use esp_storage::FlashStorage;
use esp_storage::FlashStorageError;
use spin::Mutex;

/// A mutex-guarded handle to the single on-chip flash instance.
#[derive(Clone, Copy)]
pub struct SharedFlash {
    flash: &'static Mutex<FlashStorage<'static>>,
}

impl SharedFlash {
    pub const fn new(flash: &'static Mutex<FlashStorage<'static>>) -> Self {
        Self { flash }
    }
}

impl ErrorType for SharedFlash {
    type Error = FlashStorageError;
}

impl ReadNorFlash for SharedFlash {
    const READ_SIZE: usize = <FlashStorage<'static> as ReadNorFlash>::READ_SIZE;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.flash.lock().read_nor(offset, bytes)
    }

    fn capacity(&self) -> usize {
        self.flash.lock().capacity()
    }
}

impl NorFlash for SharedFlash {
    const WRITE_SIZE: usize = <FlashStorage<'static> as NorFlash>::WRITE_SIZE;
    const ERASE_SIZE: usize = <FlashStorage<'static> as NorFlash>::ERASE_SIZE;

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        self.flash.lock().write_nor(offset, bytes)
    }

    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        self.flash.lock().erase(from, to)
    }
}

impl MultiwriteNorFlash for SharedFlash {}
