//! Manufacturer-specific ZCL cluster exposing seconds since boot.
//!
//! Cluster `0xFC00`, attribute `0x0000` (`uint32` seconds). Reports are sent
//! every [`UPTIME_REPORT_INTERVAL_SECS`](crate::uptime::UPTIME_REPORT_INTERVAL_SECS)
//! seconds once the device has joined a Zigbee network.

use core::sync::atomic::AtomicU32;
use core::sync::atomic::Ordering;

use zigbee_cluster_library::frame::Status;
use zigbee_cluster_library::server::ClusterServer;
use zigbee_cluster_library::types::descriptors::AttrInfo;
use zigbee_cluster_library::types::descriptors::Attribute;
use zigbee_cluster_library::types::descriptors::Cluster;
use zigbee_cluster_library::types::descriptors::ReadOnly;
use zigbee_cluster_library::types::descriptors::Reportable;
use zigbee_cluster_library::types::ids::AttributeId;
use zigbee_cluster_library::types::ids::ClusterId;
use zigbee_cluster_library::types::ids::ManufacturerCode;
use zigbee_cluster_library::types::integers::Uint32;
use zigbee_core::zdo::ClusterReply;
use zigbee_core::zdo::ClusterRequest;
use zigbee_core::zdo::ClusterRequestHandler;

/// Placeholder manufacturer code for the custom uptime cluster.
pub const UPTIME_MANUFACTURER_CODE: ManufacturerCode = ManufacturerCode(0x1234);

/// Manufacturer-specific cluster used for device diagnostics.
pub const UPTIME_CLUSTER: Cluster =
    Cluster::manufacturer_specific(ClusterId(0xFC00), UPTIME_MANUFACTURER_CODE, "Uptime");

/// Cluster identifier advertised in the simple descriptor.
pub const UPTIME_CLUSTER_ID: u16 = UPTIME_CLUSTER.id().0;

/// `UptimeSeconds` (`uint32`, seconds since boot).
pub const UPTIME_ATTRIBUTE: Attribute<Uint32, ReadOnly, Reportable> =
    UPTIME_CLUSTER.attribute(AttributeId(0x0000), "UptimeSeconds");

/// Wire size of a ZCL report frame carrying [`UPTIME_ATTRIBUTE`].
pub const UPTIME_REPORT_LEN: usize = 12;

const ATTRIBUTES: &[AttrInfo] = &[UPTIME_ATTRIBUTE.attr_info()];

const ZCL_REPORT_FRAME_CONTROL: u8 = 0x1C;
const ZCL_REPORT_ATTRIBUTES: u8 = 0x0A;

// ZCL numeric non-value; avoid encoding it as an uptime sample.
const MAX_ENCODABLE_UPTIME: u32 = u32::MAX - 1;

/// Cluster server answering reads of the uptime attribute.
pub struct UptimeServer {
    uptime_seconds: AtomicU32,
}

impl UptimeServer {
    /// Create a server starting at zero seconds.
    pub const fn new() -> Self {
        Self {
            uptime_seconds: AtomicU32::new(0),
        }
    }

    /// Update the value exposed to reads and reports.
    pub fn set_uptime_seconds(&self, seconds: u32) {
        self.uptime_seconds
            .store(seconds.min(MAX_ENCODABLE_UPTIME), Ordering::Relaxed);
    }

    /// Latest recorded uptime.
    pub fn uptime_seconds(&self) -> u32 {
        self.uptime_seconds.load(Ordering::Relaxed)
    }
}

impl Default for UptimeServer {
    fn default() -> Self {
        Self::new()
    }
}

impl ClusterServer for UptimeServer {
    fn cluster(&self) -> Cluster {
        UPTIME_CLUSTER
    }

    fn attributes(&self) -> &'static [AttrInfo] {
        ATTRIBUTES
    }

    fn encode_value(&self, id: AttributeId, out: &mut [u8], offset: &mut usize) -> Status {
        if id != UPTIME_ATTRIBUTE.id() {
            return Status::UnsupportedAttribute;
        }

        match UPTIME_ATTRIBUTE.encode(Uint32(self.uptime_seconds()), out, offset) {
            Ok(()) => Status::Success,
            Err(_) => Status::InsufficientSpace,
        }
    }
}

impl ClusterRequestHandler for UptimeServer {
    fn handle(&self, request: &ClusterRequest<'_>, out: &mut [u8]) -> Option<ClusterReply> {
        self.handle_request(request, out)
    }
}

/// Encode a manufacturer-specific Report Attributes frame for the uptime
/// attribute. The caller sends it to the coordinator on [`UPTIME_CLUSTER_ID`].
pub fn encode_uptime_report(sequence: u8, uptime_seconds: u32) -> [u8; UPTIME_REPORT_LEN] {
    let value = uptime_seconds.min(MAX_ENCODABLE_UPTIME);
    let manufacturer_code = UPTIME_MANUFACTURER_CODE.0.to_le_bytes();
    let attribute_id = UPTIME_ATTRIBUTE.id().0.to_le_bytes();
    let value = value.to_le_bytes();
    let mut frame = [0u8; UPTIME_REPORT_LEN];

    frame[0] = ZCL_REPORT_FRAME_CONTROL;
    frame[1] = manufacturer_code[0];
    frame[2] = manufacturer_code[1];
    frame[3] = sequence;
    frame[4] = ZCL_REPORT_ATTRIBUTES;
    frame[5] = attribute_id[0];
    frame[6] = attribute_id[1];
    frame[7] = UPTIME_ATTRIBUTE.attr_info().type_id.as_u8();
    frame[8] = value[0];
    frame[9] = value[1];
    frame[10] = value[2];
    frame[11] = value[3];

    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_frame_is_manufacturer_specific_and_encodes_uptime() {
        let frame = encode_uptime_report(7, 0x0102_0304);

        assert_eq!(frame[0], 0x1C);
        assert_eq!(&frame[1..3], &UPTIME_MANUFACTURER_CODE.0.to_le_bytes());
        assert_eq!(frame[3], 7);
        assert_eq!(frame[4], 0x0A);
        assert_eq!(&frame[5..7], &0x0000u16.to_le_bytes());
        assert_eq!(frame[7], 0x23);
        assert_eq!(&frame[8..12], &0x0102_0304u32.to_le_bytes());
    }

    #[test]
    fn report_frame_clamps_the_zcl_null_value() {
        let frame = encode_uptime_report(0, u32::MAX);

        assert_eq!(&frame[8..12], &(u32::MAX - 1).to_le_bytes());
    }

    #[test]
    fn server_encodes_type_and_value() {
        let server = UptimeServer::new();
        server.set_uptime_seconds(42);

        let mut out = [0u8; 8];
        let offset = &mut 0;

        assert!(matches!(
            server.encode_value(UPTIME_ATTRIBUTE.id(), &mut out, offset),
            Status::Success
        ));
        assert_eq!(*offset, 5);
        assert_eq!(&out[..5], &[0x23, 42, 0, 0, 0]);
    }

    #[test]
    fn server_rejects_unknown_attributes() {
        let server = UptimeServer::new();
        let mut out = [0u8; 8];
        let offset = &mut 0;

        assert!(matches!(
            server.encode_value(AttributeId(0x0001), &mut out, offset),
            Status::UnsupportedAttribute
        ));
        assert_eq!(*offset, 0);
    }
}
