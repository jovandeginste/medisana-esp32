//! Pure-Rust logic shared by the ESP32-H2 Zigbee firmware and host tests.

#![cfg_attr(not(test), no_std)]

pub mod measurement;
pub mod ota;
pub mod scale_cluster;
pub mod scale_protocol;
pub mod uptime;
pub mod uptime_cluster;
