//! Manufacturer-specific ZCL cluster carrying scale measurements and time sync.
//!
//! Cluster `0xFC01`, manufacturer code `0x1234`:
//! - `LatestMeasurement` (`0x0000`, octet string): 24-byte snapshot of the
//!   latest updated person.
//! - `UnixTime` (`0x0001`, uint32, read/write): coordinator-supplied wall clock
//!   used to set the scale clock over BLE.

use core::sync::atomic::AtomicU32;
use core::sync::atomic::AtomicUsize;
use core::sync::atomic::Ordering;

use spin::Mutex;
use zigbee_cluster_library::frame::Status;
use zigbee_cluster_library::server::ClusterServer;
use zigbee_cluster_library::types::descriptors::AttrInfo;
use zigbee_cluster_library::types::descriptors::Attribute;
use zigbee_cluster_library::types::descriptors::Cluster;
use zigbee_cluster_library::types::descriptors::ReadOnly;
use zigbee_cluster_library::types::descriptors::ReadWrite;
use zigbee_cluster_library::types::descriptors::Reportable;
use zigbee_cluster_library::types::ids::AttributeId;
use zigbee_cluster_library::types::ids::ClusterId;
use zigbee_cluster_library::types::ids::ManufacturerCode;
use zigbee_cluster_library::types::ids::TypeId;
use zigbee_cluster_library::types::integers::Uint32;
use zigbee_cluster_library::types::strings::ShortOctetString;
use zigbee_core::zdo::ClusterReply;
use zigbee_core::zdo::ClusterRequest;
use zigbee_core::zdo::ClusterRequestHandler;

use crate::measurement::MAX_PERSON_ID;
use crate::measurement::MEASUREMENT_PAYLOAD_LEN;

/// Placeholder manufacturer code shared with the uptime cluster.
pub const MANUFACTURER_CODE: ManufacturerCode = ManufacturerCode(0x1234);

/// Manufacturer-specific cluster carrying scale measurements.
pub const SCALE_CLUSTER: Cluster =
    Cluster::manufacturer_specific(ClusterId(0xFC01), MANUFACTURER_CODE, "MedisanaScale");

/// Cluster identifier advertised in the simple descriptor.
pub const SCALE_CLUSTER_ID: u16 = SCALE_CLUSTER.id().0;

/// Latest merged measurement for one person.
pub const LATEST_MEASUREMENT: Attribute<ShortOctetString, ReadOnly, Reportable> =
    SCALE_CLUSTER.attribute(AttributeId(0x0000), "LatestMeasurement");

/// Coordinator wall clock (Unix seconds), written by Zigbee2MQTT configure.
pub const UNIX_TIME: Attribute<Uint32, ReadWrite> =
    SCALE_CLUSTER.attribute(AttributeId(0x0001), "UnixTime");

const ATTRIBUTES: &[AttrInfo] = &[LATEST_MEASUREMENT.attr_info(), UNIX_TIME.attr_info()];

const ZCL_REPORT_FRAME_CONTROL: u8 = 0x1C;
const ZCL_REPORT_ATTRIBUTES: u8 = 0x0A;

/// Wire size of a ZCL report frame carrying [`LATEST_MEASUREMENT`].
pub const MEASUREMENT_REPORT_LEN: usize = 9 + MEASUREMENT_PAYLOAD_LEN;

#[derive(Clone, Copy)]
struct MeasurementSlot {
    payload: [u8; MEASUREMENT_PAYLOAD_LEN],
    has_payload: bool,
    pending_version: u32,
    reported_version: u32,
}

struct MeasurementState {
    latest: [u8; MEASUREMENT_PAYLOAD_LEN],
    has_latest: bool,
    people: [MeasurementSlot; MAX_PERSON_ID],
}

/// Cluster server storing the latest measurement and coordinator time.
pub struct ScaleServer {
    measurement: Mutex<MeasurementState>,
    time_sync: AtomicU32,
    time_sync_uptime: AtomicU32,
    time_sync_generation: AtomicUsize,
    time_sync_latched_generation: AtomicUsize,
}

impl ScaleServer {
    pub const fn new() -> Self {
        const EMPTY_SLOT: MeasurementSlot = MeasurementSlot {
            payload: [0; MEASUREMENT_PAYLOAD_LEN],
            has_payload: false,
            pending_version: 0,
            reported_version: 0,
        };

        Self {
            measurement: Mutex::new(MeasurementState {
                latest: [0; MEASUREMENT_PAYLOAD_LEN],
                has_latest: false,
                people: [EMPTY_SLOT; MAX_PERSON_ID],
            }),
            time_sync: AtomicU32::new(0),
            time_sync_uptime: AtomicU32::new(0),
            time_sync_generation: AtomicUsize::new(0),
            time_sync_latched_generation: AtomicUsize::new(0),
        }
    }

    /// Store a new measurement snapshot and mark it for reporting. Each person
    /// has its own pending slot, so snapshots for different people restore and
    /// report without overwriting each other.
    pub fn publish_measurement(&self, payload: &[u8; MEASUREMENT_PAYLOAD_LEN]) {
        let person = usize::from(payload[1]);
        if person == 0 || person > MAX_PERSON_ID {
            return;
        }

        let mut state = self.measurement.lock();
        state.latest = *payload;
        state.has_latest = true;
        let slot = &mut state.people[person - 1];
        slot.payload = *payload;
        slot.has_payload = true;
        slot.pending_version = slot.pending_version.wrapping_add(1);
    }

    /// Latest pending snapshot for one person and its version. The pending
    /// state is cleared only by
    /// [`mark_measurement_reported`](Self::mark_measurement_reported), so a
    /// failed Zigbee transmission is retried.
    pub fn pending_measurement(
        &self,
    ) -> Option<(u8, u32, [u8; MEASUREMENT_PAYLOAD_LEN])> {
        let state = self.measurement.lock();
        for (index, slot) in state.people.iter().enumerate() {
            if slot.has_payload && slot.pending_version != slot.reported_version {
                return Some((index as u8 + 1, slot.pending_version, slot.payload));
            }
        }
        None
    }

    /// Mark the last published snapshot of every person with data as
    /// pending again so it is reported in the next periodic refresh.
    pub fn requeue_measurements(&self) -> usize {
        let mut state = self.measurement.lock();
        let mut queued = 0;
        for slot in state.people.iter_mut() {
            if slot.has_payload {
                slot.pending_version = slot.pending_version.wrapping_add(1);
                queued += 1;
            }
        }
        queued
    }

    /// Acknowledge that `version` for `person` was accepted by the coordinator.
    pub fn mark_measurement_reported(&self, person: u8, version: u32) {
        let Some(index) = person
            .checked_sub(1)
            .map(usize::from)
            .filter(|&index| index < MAX_PERSON_ID)
        else {
            return;
        };
        let mut state = self.measurement.lock();
        let slot = &mut state.people[index];
        if slot.pending_version == version {
            slot.reported_version = version;
        }
    }

    /// Latest coordinator time written to the device, in Unix seconds.
    pub fn time_sync(&self) -> u32 {
        self.time_sync.load(Ordering::Relaxed)
    }

    /// Counter bumped every time a new time sync value is written.
    pub fn time_sync_generation(&self) -> usize {
        self.time_sync_generation.load(Ordering::Acquire)
    }

    /// Store a coordinator time value.
    pub fn set_time_sync(&self, unix_seconds: u32) {
        self.time_sync.store(unix_seconds, Ordering::Relaxed);
        self.time_sync_generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Remember the monotonic uptime at which `generation`'s coordinator time
    /// was sampled.
    pub fn latch_time_sync(&self, generation: usize, uptime_secs: u32) {
        self.time_sync_uptime.store(uptime_secs, Ordering::Release);
        self.time_sync_latched_generation
            .store(generation, Ordering::Release);
    }

    /// Current wall clock derived from the latched coordinator time, or `None`
    /// until a plausible coordinator time has been written and sampled.
    pub fn unix_time(&self, uptime_secs: u32) -> Option<u32> {
        let generation = self.time_sync_generation();
        if generation == 0
            || self.time_sync_latched_generation.load(Ordering::Acquire) != generation
        {
            return None;
        }

        let base = self.time_sync();
        if base < 1_000_000_000 {
            return None;
        }

        let sampled_at = self.time_sync_uptime.load(Ordering::Acquire);
        Some(base.saturating_add(uptime_secs.saturating_sub(sampled_at)))
    }
}

impl Default for ScaleServer {
    fn default() -> Self {
        Self::new()
    }
}

impl ClusterServer for ScaleServer {
    fn cluster(&self) -> Cluster {
        SCALE_CLUSTER
    }

    fn attributes(&self) -> &'static [AttrInfo] {
        ATTRIBUTES
    }

    fn encode_value(&self, id: AttributeId, out: &mut [u8], offset: &mut usize) -> Status {
        if id == LATEST_MEASUREMENT.id() {
            let state = self.measurement.lock();
            let value: &[u8] = if state.has_latest {
                &state.latest
            } else {
                &[]
            };
            return match LATEST_MEASUREMENT.encode(value, out, offset) {
                Ok(()) => Status::Success,
                Err(_) => Status::InsufficientSpace,
            };
        }

        if id == UNIX_TIME.id() {
            return match UNIX_TIME.encode(Uint32(self.time_sync()), out, offset) {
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
        if id == UNIX_TIME.id() {
            if type_id != UNIX_TIME.type_id() {
                return Status::InvalidDataType;
            }
            return match UNIX_TIME.decode(type_id, bytes, offset) {
                Ok(Uint32(value)) => {
                    self.set_time_sync(value);
                    Status::Success
                }
                Err(_) => Status::InvalidValue,
            };
        }

        if id == LATEST_MEASUREMENT.id() {
            Status::ReadOnly
        } else {
            Status::UnsupportedAttribute
        }
    }
}

impl ClusterRequestHandler for ScaleServer {
    fn handle(&self, request: &ClusterRequest<'_>, out: &mut [u8]) -> Option<ClusterReply> {
        self.handle_request(request, out)
    }
}

/// Encode a manufacturer-specific Report Attributes frame carrying the
/// latest measurement snapshot.
pub fn encode_measurement_report(
    sequence: u8,
    payload: &[u8; MEASUREMENT_PAYLOAD_LEN],
) -> [u8; MEASUREMENT_REPORT_LEN] {
    let mut frame = [0u8; MEASUREMENT_REPORT_LEN];
    let manufacturer_code = MANUFACTURER_CODE.0.to_le_bytes();
    let attribute_id = LATEST_MEASUREMENT.id().0.to_le_bytes();

    frame[0] = ZCL_REPORT_FRAME_CONTROL;
    frame[1] = manufacturer_code[0];
    frame[2] = manufacturer_code[1];
    frame[3] = sequence;
    frame[4] = ZCL_REPORT_ATTRIBUTES;
    frame[5] = attribute_id[0];
    frame[6] = attribute_id[1];
    frame[7] = LATEST_MEASUREMENT.type_id().as_u8();
    frame[8] = payload.len() as u8;
    frame[9..].copy_from_slice(payload);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_frame_is_manufacturer_specific_octet_string() {
        let payload = [42u8; MEASUREMENT_PAYLOAD_LEN];
        let frame = encode_measurement_report(7, &payload);

        assert_eq!(frame[0], 0x1C);
        assert_eq!(&frame[1..3], &MANUFACTURER_CODE.0.to_le_bytes());
        assert_eq!(frame[3], 7);
        assert_eq!(frame[4], 0x0A);
        assert_eq!(&frame[5..7], &0x0000u16.to_le_bytes());
        assert_eq!(frame[7], 0x41);
        assert_eq!(frame[8], MEASUREMENT_PAYLOAD_LEN as u8);
        assert_eq!(&frame[9..], &payload);
    }

    #[test]
    fn server_stores_and_encodes_measurement() {
        let server = ScaleServer::new();
        let payload = [7u8; MEASUREMENT_PAYLOAD_LEN];
        server.publish_measurement(&payload);

        let mut out = [0u8; 40];
        let offset = &mut 0;
        assert!(matches!(
            server.encode_value(LATEST_MEASUREMENT.id(), &mut out, offset),
            Status::Success
        ));
        assert_eq!(*offset, 2 + MEASUREMENT_PAYLOAD_LEN);
        assert_eq!(out[0], 0x41);
        assert_eq!(out[1], MEASUREMENT_PAYLOAD_LEN as u8);
        assert_eq!(&out[2..*offset], payload);

        let (person, version, pending) =
            server.pending_measurement().expect("first report pending");
        assert_eq!(person, 7);
        assert_eq!(pending, payload);
        // A failed transmission must leave the measurement pending for retry.
        assert_eq!(server.pending_measurement(), Some((7, version, payload)));
        server.mark_measurement_reported(person, version);
        assert_eq!(server.pending_measurement(), None);

        // A newer measurement must become pending even after an old one was reported.
        let mut newer = [0u8; MEASUREMENT_PAYLOAD_LEN];
        newer[0] = 9;
        newer[1] = 7;
        server.publish_measurement(&newer);
        let (next_person, next_version, next) =
            server.pending_measurement().expect("second report pending");
        assert_eq!(next_person, 7);
        assert_ne!(next_version, version);
        assert_eq!(next, newer);
        server.mark_measurement_reported(person, version);
        assert_eq!(
            server.pending_measurement(),
            Some((7, next_version, newer))
        );
        server.mark_measurement_reported(next_person, next_version);
        assert_eq!(server.pending_measurement(), None);
    }

    #[test]
    fn server_tracks_pending_measurements_per_person() {
        let server = ScaleServer::new();
        let mut person_5 = [0u8; MEASUREMENT_PAYLOAD_LEN];
        person_5[0] = 1;
        person_5[1] = 5;
        let mut person_2 = [0u8; MEASUREMENT_PAYLOAD_LEN];
        person_2[0] = 1;
        person_2[1] = 2;

        server.publish_measurement(&person_5);
        server.publish_measurement(&person_2);

        let (person, version, payload) = server.pending_measurement().unwrap();
        assert_eq!((person, payload), (2, person_2));
        server.mark_measurement_reported(person, version);

        let (person, version, payload) = server.pending_measurement().unwrap();
        assert_eq!((person, payload), (5, person_5));
        server.mark_measurement_reported(person, version);
        assert_eq!(server.pending_measurement(), None);

        // The readable attribute still holds the last published snapshot.
        let mut out = [0u8; 40];
        let offset = &mut 0;
        assert!(matches!(
            server.encode_value(LATEST_MEASUREMENT.id(), &mut out, offset),
            Status::Success
        ));
        assert_eq!(&out[2..*offset], &person_2);
    }

    #[test]
    fn server_accepts_time_sync_writes() {
        let server = ScaleServer::new();
        let record = 1_800_000_000u32.to_le_bytes();
        let offset = &mut 0;
        assert_eq!(server.unix_time(100), None);
        assert_eq!(
            server.decode_value(UNIX_TIME.id(), TypeId::Uint32, &record, offset),
            Status::Success
        );
        assert_eq!(*offset, 4);
        assert_eq!(server.time_sync(), 1_800_000_000);
        let generation = server.time_sync_generation();
        assert_eq!(generation, 1);
        assert_eq!(server.unix_time(100), None);

        server.latch_time_sync(generation, 100);
        assert_eq!(server.unix_time(100), Some(1_800_000_000));
        assert_eq!(server.unix_time(112), Some(1_800_000_012));

        let wrong_type = [0u8, 0];
        let offset = &mut 0;
        assert_eq!(
            server.decode_value(UNIX_TIME.id(), TypeId::Uint16, &wrong_type, offset),
            Status::InvalidDataType
        );
        assert_eq!(server.time_sync_generation(), 1);

        // A new coordinator time must be latched before it is trusted.
        server.set_time_sync(1_800_000_001);
        assert_eq!(server.time_sync_generation(), 2);
        assert_eq!(server.unix_time(200), None);
        server.latch_time_sync(2, 200);
        assert_eq!(server.unix_time(205), Some(1_800_000_006));
    }
    #[test]
    fn requeues_stored_people_for_periodic_refresh() {
        let server = ScaleServer::new();
        let mut person_1 = [0u8; MEASUREMENT_PAYLOAD_LEN];
        person_1[1] = 1;
        let mut person_5 = [0u8; MEASUREMENT_PAYLOAD_LEN];
        person_5[1] = 5;
        server.publish_measurement(&person_1);
        server.publish_measurement(&person_5);

        for expected in [1, 5] {
            let (person, version, _) = server.pending_measurement().unwrap();
            assert_eq!(person, expected);
            server.mark_measurement_reported(person, version);
        }
        assert_eq!(server.pending_measurement(), None);

        assert_eq!(server.requeue_measurements(), 2);
        let mut seen = [false; 2];
        for _ in 0..2 {
            let (person, version, payload) = server.pending_measurement().unwrap();
            match person {
                1 => {
                    assert_eq!(payload, person_1);
                    seen[0] = true;
                }
                5 => {
                    assert_eq!(payload, person_5);
                    seen[1] = true;
                }
                _ => panic!("unexpected person"),
            }
            server.mark_measurement_reported(person, version);
        }
        assert!(seen[0] && seen[1]);
        assert_eq!(server.pending_measurement(), None);
    }

}
