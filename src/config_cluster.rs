//! Manufacturer-specific ZCL cluster for runtime device configuration.
//!
//! Cluster `0xFC02`, manufacturer code `0x1234`:
//! - `ScaleAddress` (`0x0000`, octet string, 6 bytes)
//! - `BleScanIntervalMs` (`0x0001`, uint16)
//! - `BleScanWindowMs` (`0x0002`, uint16)
//! - `RereportIntervalS` (`0x0003`, uint32; 0 disables refresh)
//!
//! Person display names intentionally stay out of the firmware and Zigbee
//! cluster; scale people are identified by their person ID only.

use medisana_bs_firmware::config::DeviceConfig;
use medisana_bs_firmware::scale_cluster::MANUFACTURER_CODE;
use spin::Mutex;
use zigbee_cluster_library::frame::Status;
use zigbee_cluster_library::server::ClusterServer;
use zigbee_cluster_library::types::descriptors::AttrInfo;
use zigbee_cluster_library::types::descriptors::Attribute;
use zigbee_cluster_library::types::descriptors::Cluster;
use zigbee_cluster_library::types::descriptors::ReadWrite;
use zigbee_cluster_library::types::ids::AttributeId;
use zigbee_cluster_library::types::ids::ClusterId;
use zigbee_cluster_library::types::ids::TypeId;
use zigbee_cluster_library::types::integers::Uint16;
use zigbee_cluster_library::types::integers::Uint32;
use zigbee_cluster_library::types::strings::ShortOctetString;
use zigbee_core::zdo::ClusterReply;
use zigbee_core::zdo::ClusterRequest;
use zigbee_core::zdo::ClusterRequestHandler;

use crate::config_store::ConfigStore;

/// Manufacturer-specific config cluster.
pub const CONFIG_CLUSTER: Cluster =
    Cluster::manufacturer_specific(ClusterId(0xFC02), MANUFACTURER_CODE, "MedisanaConfig");

/// Cluster identifier advertised in the simple descriptor.
pub const CONFIG_CLUSTER_ID: u16 = CONFIG_CLUSTER.id().0;

pub const SCALE_ADDRESS: Attribute<ShortOctetString, ReadWrite> =
    CONFIG_CLUSTER.attribute(AttributeId(0x0000), "ScaleAddress");
pub const BLE_SCAN_INTERVAL_MS: Attribute<Uint16, ReadWrite> =
    CONFIG_CLUSTER.attribute(AttributeId(0x0001), "BleScanIntervalMs");
pub const BLE_SCAN_WINDOW_MS: Attribute<Uint16, ReadWrite> =
    CONFIG_CLUSTER.attribute(AttributeId(0x0002), "BleScanWindowMs");
pub const REREPORT_INTERVAL_S: Attribute<Uint32, ReadWrite> =
    CONFIG_CLUSTER.attribute(AttributeId(0x0003), "RereportIntervalS");

const ATTRIBUTES: [AttrInfo; 4] = [
    SCALE_ADDRESS.attr_info(),
    BLE_SCAN_INTERVAL_MS.attr_info(),
    BLE_SCAN_WINDOW_MS.attr_info(),
    REREPORT_INTERVAL_S.attr_info(),
];

struct ConfigState {
    config: DeviceConfig,
    store: ConfigStore,
}

/// Cluster server holding the live device configuration and its NVRAM store.
pub struct ConfigServer {
    state: Mutex<ConfigState>,
}

impl ConfigServer {
    pub fn new(config: DeviceConfig, store: ConfigStore) -> Self {
        Self {
            state: Mutex::new(ConfigState { config, store }),
        }
    }

    /// Snapshot of the current configuration.
    pub fn config(&self) -> DeviceConfig {
        self.state.lock().config
    }

    /// Current periodic measurement refresh interval in seconds (0 = off).
    pub fn rereport_interval_secs(&self) -> u32 {
        self.state.lock().config.rereport_interval_secs
    }
}

fn update_config<F>(server: &ConfigServer, update: F) -> Status
where
    F: FnOnce(&mut DeviceConfig) -> Status,
{
    let mut state = server.state.lock();
    let mut updated = state.config;
    let status = update(&mut updated);
    if status != Status::Success {
        return status;
    }
    if !updated.is_valid() {
        return Status::InvalidValue;
    }
    if state.store.save(&updated).is_err() {
        return Status::Failure;
    }
    state.config = updated;
    Status::Success
}

impl ClusterServer for ConfigServer {
    fn cluster(&self) -> Cluster {
        CONFIG_CLUSTER
    }

    fn attributes(&self) -> &'static [AttrInfo] {
        &ATTRIBUTES
    }

    fn encode_value(&self, id: AttributeId, out: &mut [u8], offset: &mut usize) -> Status {
        let config = self.state.lock().config;

        if id == SCALE_ADDRESS.id() {
            return match SCALE_ADDRESS.encode(&config.scale_address, out, offset) {
                Ok(()) => Status::Success,
                Err(_) => Status::InsufficientSpace,
            };
        }
        if id == BLE_SCAN_INTERVAL_MS.id() {
            return match BLE_SCAN_INTERVAL_MS.encode(
                Uint16(config.ble_scan_interval_ms),
                out,
                offset,
            ) {
                Ok(()) => Status::Success,
                Err(_) => Status::InsufficientSpace,
            };
        }
        if id == BLE_SCAN_WINDOW_MS.id() {
            return match BLE_SCAN_WINDOW_MS.encode(
                Uint16(config.ble_scan_window_ms),
                out,
                offset,
            ) {
                Ok(()) => Status::Success,
                Err(_) => Status::InsufficientSpace,
            };
        }
        if id == REREPORT_INTERVAL_S.id() {
            return match REREPORT_INTERVAL_S.encode(
                Uint32(config.rereport_interval_secs),
                out,
                offset,
            ) {
                Ok(()) => Status::Success,
                Err(_) => Status::InsufficientSpace,
            };
        }

        Status::UnsupportedAttribute
    }

    fn decode_value(
        &self,
        id: AttributeId,
        type_id: TypeId,
        bytes: &[u8],
        offset: &mut usize,
    ) -> Status {
        if id == SCALE_ADDRESS.id() {
            if type_id != SCALE_ADDRESS.type_id() {
                return Status::InvalidDataType;
            }
            return match SCALE_ADDRESS.decode(type_id, bytes, offset) {
                Ok(raw) => {
                    let Ok(address) = <[u8; 6]>::try_from(raw) else {
                        return Status::InvalidValue;
                    };
                    update_config(self, |config| {
                        if config.set_scale_address(address) {
                            Status::Success
                        } else {
                            Status::InvalidValue
                        }
                    })
                }
                Err(_) => Status::InvalidValue,
            };
        }
        if id == BLE_SCAN_INTERVAL_MS.id() {
            if type_id != BLE_SCAN_INTERVAL_MS.type_id() {
                return Status::InvalidDataType;
            }
            return match BLE_SCAN_INTERVAL_MS.decode(type_id, bytes, offset) {
                Ok(Uint16(value)) => update_config(self, |config| {
                    if config.set_ble_scan_interval_ms(value) {
                        Status::Success
                    } else {
                        Status::InvalidValue
                    }
                }),
                Err(_) => Status::InvalidValue,
            };
        }
        if id == BLE_SCAN_WINDOW_MS.id() {
            if type_id != BLE_SCAN_WINDOW_MS.type_id() {
                return Status::InvalidDataType;
            }
            return match BLE_SCAN_WINDOW_MS.decode(type_id, bytes, offset) {
                Ok(Uint16(value)) => update_config(self, |config| {
                    if config.set_ble_scan_window_ms(value) {
                        Status::Success
                    } else {
                        Status::InvalidValue
                    }
                }),
                Err(_) => Status::InvalidValue,
            };
        }
        if id == REREPORT_INTERVAL_S.id() {
            if type_id != REREPORT_INTERVAL_S.type_id() {
                return Status::InvalidDataType;
            }
            return match REREPORT_INTERVAL_S.decode(type_id, bytes, offset) {
                Ok(Uint32(value)) => update_config(self, |config| {
                    if config.set_rereport_interval_secs(value) {
                        Status::Success
                    } else {
                        Status::InvalidValue
                    }
                }),
                Err(_) => Status::InvalidValue,
            };
        }

        Status::UnsupportedAttribute
    }
}

impl ClusterRequestHandler for ConfigServer {
    fn handle(&self, request: &ClusterRequest<'_>, out: &mut [u8]) -> Option<ClusterReply> {
        self.handle_request(request, out)
    }
}
