//! Per-person measurement merging and the Zigbee wire payload.

use crate::scale_protocol::BodyData;
use crate::scale_protocol::PersonData;
use crate::scale_protocol::ScaleMetric;
use crate::scale_protocol::WeightData;

/// Highest person ID the scale supports.
pub const MAX_PERSON_ID: usize = 8;

/// Payload format version carried in byte 0.
pub const MEASUREMENT_FORMAT_VERSION: u8 = 1;

/// Person payload length sent over Zigbee.
pub const MEASUREMENT_PAYLOAD_LEN: usize = 24;

/// Size of one persisted person record in the NVRAM snapshot.
pub const PERSON_RECORD_LEN: usize = 28;

/// NVRAM snapshot header magic.
pub const SCALE_RECORD_MAGIC: [u8; 4] = *b"MBSR";
/// NVRAM snapshot format version.
pub const SCALE_RECORD_VERSION: u8 = 1;
/// Total size of the persisted all-person snapshot, including its CRC32.
pub const SCALE_RECORD_LEN: usize =
    12 + MAX_PERSON_ID * PERSON_RECORD_LEN + 4;

// The record is written directly to NOR flash, whose write size is one word.
const _: () = assert!(SCALE_RECORD_LEN % 4 == 0);

const PERSON_HAS_PERSON: u8 = 0x01;
const PERSON_HAS_WEIGHT: u8 = 0x02;
const PERSON_HAS_BODY: u8 = 0x04;
const PERSON_FLAGS_MASK: u8 = PERSON_HAS_PERSON | PERSON_HAS_WEIGHT | PERSON_HAS_BODY;

pub const FLAG_WEIGHT: u8 = 0x01;
pub const FLAG_BODY: u8 = 0x02;

/// Snapshot of one person's merged measurement, ready for the Zigbee report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonMeasurement {
    pub person: u8,
    pub flags: u8,
    pub timestamp: u32,
    pub weight_cg: u16,
    pub kcal: u16,
    pub fat_tenths: u16,
    pub tbw_tenths: u16,
    pub muscle_tenths: u16,
    pub bone_tenths: u16,
    pub bmi_hundredths: u16,
}

impl Default for PersonMeasurement {
    fn default() -> Self {
        Self {
            person: 0,
            flags: 0,
            timestamp: 0,
            weight_cg: 0,
            kcal: 0,
            fat_tenths: 0,
            tbw_tenths: 0,
            muscle_tenths: 0,
            bone_tenths: 0,
            bmi_hundredths: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct PersonState {
    has_person: bool,
    gender: u8,
    age: u8,
    size: u8,
    activity: u8,
    has_weight: bool,
    weight_cg: u16,
    weight_ts: u32,
    has_body: bool,
    body_ts: u32,
    kcal: u16,
    fat_tenths: u16,
    tbw_tenths: u16,
    muscle_tenths: u16,
    bone_tenths: u16,
}

impl PersonState {
    fn bmi_hundredths(&self) -> u16 {
        if self.has_weight && self.size > 0 {
            bmi_hundredths(self.weight_cg, self.size)
        } else {
            0
        }
    }

    fn snapshot(&self, person: u8) -> PersonMeasurement {
        let mut flags = 0;
        if self.has_weight {
            flags |= FLAG_WEIGHT;
        }
        if self.has_body {
            flags |= FLAG_BODY;
        }

        let timestamp = match (self.has_weight, self.has_body) {
            (true, true) => self.weight_ts.max(self.body_ts),
            (true, false) => self.weight_ts,
            (false, true) => self.body_ts,
            (false, false) => 0,
        };

        PersonMeasurement {
            person,
            flags,
            timestamp,
            weight_cg: if self.has_weight { self.weight_cg } else { 0 },
            kcal: if self.has_body { self.kcal } else { 0 },
            fat_tenths: if self.has_body { self.fat_tenths } else { 0 },
            tbw_tenths: if self.has_body { self.tbw_tenths } else { 0 },
            muscle_tenths: if self.has_body { self.muscle_tenths } else { 0 },
            bone_tenths: if self.has_body { self.bone_tenths } else { 0 },
            bmi_hundredths: self.bmi_hundredths(),
        }
    }
}

/// State for all persons the scale can report.
#[derive(Debug, Clone)]
pub struct ScaleState {
    people: [PersonState; MAX_PERSON_ID],
}

impl Default for ScaleState {
    fn default() -> Self {
        Self::new()
    }
}

impl ScaleState {
    pub const fn new() -> Self {
        Self {
            people: [PersonState {
                has_person: false,
                gender: 0,
                age: 0,
                size: 0,
                activity: 0,
                has_weight: false,
                weight_cg: 0,
                weight_ts: 0,
                has_body: false,
                body_ts: 0,
                kcal: 0,
                fat_tenths: 0,
                tbw_tenths: 0,
                muscle_tenths: 0,
                bone_tenths: 0,
            }; MAX_PERSON_ID],
        }
    }

    fn person_state(&mut self, person: u8) -> Option<&mut PersonState> {
        if person == 0 || usize::from(person) > MAX_PERSON_ID {
            return None;
        }
        Some(&mut self.people[usize::from(person) - 1])
    }

    fn apply_person(&mut self, p: PersonData) -> Option<PersonMeasurement> {
        let state = self.person_state(p.person)?;
        let changed = !state.has_person
            || state.gender != p.gender
            || state.age != p.age
            || state.size != p.size
            || state.activity != p.activity;

        state.has_person = true;
        state.gender = p.gender;
        state.age = p.age;
        state.size = p.size;
        state.activity = p.activity;

        if changed && state.has_weight {
            Some(state.snapshot(p.person))
        } else {
            None
        }
    }

    fn apply_weight(&mut self, w: WeightData) -> Option<PersonMeasurement> {
        let state = self.person_state(w.person)?;
        let newer = !state.has_weight
            || w.timestamp > state.weight_ts
            || (w.timestamp == state.weight_ts && state.weight_cg != w.weight_cg);

        if !newer {
            return None;
        }

        state.has_weight = true;
        state.weight_cg = w.weight_cg;
        state.weight_ts = w.timestamp;

        Some(state.snapshot(w.person))
    }

    fn apply_body(&mut self, b: BodyData) -> Option<PersonMeasurement> {
        let state = self.person_state(b.person)?;
        let same_body = state.has_body
            && state.kcal == b.kcal
            && state.fat_tenths == b.fat_tenths
            && state.tbw_tenths == b.tbw_tenths
            && state.muscle_tenths == b.muscle_tenths
            && state.bone_tenths == b.bone_tenths;
        let newer = !state.has_body
            || b.timestamp > state.body_ts
            || (b.timestamp == state.body_ts && !same_body);

        if !newer {
            return None;
        }

        state.has_body = true;
        state.body_ts = b.timestamp;
        state.kcal = b.kcal;
        state.fat_tenths = b.fat_tenths;
        state.tbw_tenths = b.tbw_tenths;
        state.muscle_tenths = b.muscle_tenths;
        state.bone_tenths = b.bone_tenths;

        Some(state.snapshot(b.person))
    }

    /// Merge one decoded notification and return the person snapshot when it
    /// changed something worth reporting.
    pub fn apply(&mut self, metric: ScaleMetric) -> Option<PersonMeasurement> {
        match metric {
            ScaleMetric::Person(p) => self.apply_person(p),
            ScaleMetric::Weight(w) => self.apply_weight(w),
            ScaleMetric::Body(b) => self.apply_body(b),
        }
    }

    /// Latest snapshot for a person, if one has been measured.
    pub fn latest(&self, person: u8) -> Option<PersonMeasurement> {
        if person == 0 || usize::from(person) > MAX_PERSON_ID {
            return None;
        }
        let state = &self.people[usize::from(person) - 1];
        (state.has_weight || state.has_body).then(|| state.snapshot(person))
    }
}

/// BMI in hundredths, from weight in hundredths of a kilogram and height in cm.
pub fn bmi_hundredths(weight_cg: u16, size_cm: u8) -> u16 {
    if size_cm == 0 || weight_cg == 0 {
        return 0;
    }

    let height = u64::from(size_cm);
    let denom = height * height;
    let value = (u64::from(weight_cg) * 10_000 + denom / 2) / denom;
    value.min(u64::from(u16::MAX)) as u16
}

/// Encode a snapshot into the fixed 24-byte Zigbee octet string.
pub fn encode_measurement_payload(m: &PersonMeasurement) -> [u8; MEASUREMENT_PAYLOAD_LEN] {
    let mut out = [0u8; MEASUREMENT_PAYLOAD_LEN];
    out[0] = MEASUREMENT_FORMAT_VERSION;
    out[1] = m.person;
    out[2] = m.flags;
    out[3] = 0;
    out[4..8].copy_from_slice(&m.timestamp.to_le_bytes());
    out[8..10].copy_from_slice(&m.weight_cg.to_le_bytes());
    out[10..12].copy_from_slice(&m.kcal.to_le_bytes());
    out[12..14].copy_from_slice(&m.fat_tenths.to_le_bytes());
    out[14..16].copy_from_slice(&m.tbw_tenths.to_le_bytes());
    out[16..18].copy_from_slice(&m.muscle_tenths.to_le_bytes());
    out[18..20].copy_from_slice(&m.bone_tenths.to_le_bytes());
    out[20..22].copy_from_slice(&m.bmi_hundredths.to_le_bytes());
    out[22..24].copy_from_slice(&[0, 0]);
    out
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

fn encode_person_state(state: &PersonState, out: &mut [u8; PERSON_RECORD_LEN]) {
    let mut flags = 0;
    if state.has_person {
        flags |= PERSON_HAS_PERSON;
    }
    if state.has_weight {
        flags |= PERSON_HAS_WEIGHT;
    }
    if state.has_body {
        flags |= PERSON_HAS_BODY;
    }

    out.fill(0);
    out[0] = flags;
    out[1] = state.gender;
    out[2] = state.age;
    out[3] = state.size;
    out[4] = state.activity;
    out[6..8].copy_from_slice(&state.weight_cg.to_le_bytes());
    out[8..12].copy_from_slice(&state.weight_ts.to_le_bytes());
    out[12..16].copy_from_slice(&state.body_ts.to_le_bytes());
    out[16..18].copy_from_slice(&state.kcal.to_le_bytes());
    out[18..20].copy_from_slice(&state.fat_tenths.to_le_bytes());
    out[20..22].copy_from_slice(&state.tbw_tenths.to_le_bytes());
    out[22..24].copy_from_slice(&state.muscle_tenths.to_le_bytes());
    out[24..26].copy_from_slice(&state.bone_tenths.to_le_bytes());
}

fn decode_person_state(input: &[u8]) -> Option<PersonState> {
    let flags = *input.first()?;
    if flags & !PERSON_FLAGS_MASK != 0 {
        return None;
    }

    let read_u16 = |at: usize| u16::from_le_bytes([input[at], input[at + 1]]);
    let read_u32 = |at: usize| {
        u32::from_le_bytes([
            input[at],
            input[at + 1],
            input[at + 2],
            input[at + 3],
        ])
    };

    Some(PersonState {
        has_person: flags & PERSON_HAS_PERSON != 0,
        gender: input[1],
        age: input[2],
        size: input[3],
        activity: input[4],
        has_weight: flags & PERSON_HAS_WEIGHT != 0,
        weight_cg: read_u16(6),
        weight_ts: read_u32(8),
        has_body: flags & PERSON_HAS_BODY != 0,
        body_ts: read_u32(12),
        kcal: read_u16(16),
        fat_tenths: read_u16(18),
        tbw_tenths: read_u16(20),
        muscle_tenths: read_u16(22),
        bone_tenths: read_u16(24),
    })
}

/// Encode all eight persons' merge state for NVRAM storage.
pub fn encode_scale_record(sequence: u32, state: &ScaleState) -> [u8; SCALE_RECORD_LEN] {
    let mut out = [0u8; SCALE_RECORD_LEN];
    out[0..4].copy_from_slice(&SCALE_RECORD_MAGIC);
    out[4] = SCALE_RECORD_VERSION;
    out[8..12].copy_from_slice(&sequence.to_le_bytes());

    for (index, person) in state.people.iter().enumerate() {
        let start = 12 + index * PERSON_RECORD_LEN;
        let mut record = [0u8; PERSON_RECORD_LEN];
        encode_person_state(person, &mut record);
        out[start..start + PERSON_RECORD_LEN].copy_from_slice(&record);
    }

    let crc = crc32(&out[..SCALE_RECORD_LEN - 4]);
    out[SCALE_RECORD_LEN - 4..].copy_from_slice(&crc.to_le_bytes());
    out
}

/// Decode and validate an NVRAM snapshot, returning its sequence and state.
pub fn decode_scale_record(input: &[u8]) -> Option<(u32, ScaleState)> {
    if input.len() < SCALE_RECORD_LEN {
        return None;
    }
    let record = &input[..SCALE_RECORD_LEN];
    if record[0..4] != SCALE_RECORD_MAGIC || record[4] != SCALE_RECORD_VERSION {
        return None;
    }

    let stored_crc = u32::from_le_bytes([
        record[SCALE_RECORD_LEN - 4],
        record[SCALE_RECORD_LEN - 3],
        record[SCALE_RECORD_LEN - 2],
        record[SCALE_RECORD_LEN - 1],
    ]);
    if crc32(&record[..SCALE_RECORD_LEN - 4]) != stored_crc {
        return None;
    }

    let sequence = u32::from_le_bytes([record[8], record[9], record[10], record[11]]);
    let mut state = ScaleState::new();
    for (index, person) in state.people.iter_mut().enumerate() {
        let start = 12 + index * PERSON_RECORD_LEN;
        *person = decode_person_state(&record[start..start + PERSON_RECORD_LEN])?;
    }

    Some((sequence, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: u8 = 180;

    fn person() -> PersonData {
        PersonData {
            person: 2,
            gender: 1,
            age: 40,
            size: SIZE,
            activity: 3,
        }
    }

    fn weight(ts: u32, cg: u16) -> WeightData {
        WeightData {
            person: 2,
            weight_cg: cg,
            timestamp: ts,
        }
    }

    fn body(ts: u32, fat_tenths: u16) -> BodyData {
        BodyData {
            person: 2,
            timestamp: ts,
            kcal: 1817,
            fat_tenths,
            tbw_tenths: 590,
            muscle_tenths: 445,
            bone_tenths: 49,
        }
    }

    #[test]
    fn merges_weight_and_body_with_bmi() {
        let mut state = ScaleState::new();

        assert!(state.apply(ScaleMetric::Person(person())).is_none());
        let weight_update = state.apply(ScaleMetric::Weight(weight(100, 8150))).unwrap();
        assert_eq!(weight_update.flags, FLAG_WEIGHT);
        assert_eq!(weight_update.weight_cg, 8150);
        assert_eq!(weight_update.bmi_hundredths, 2515);

        let body_update = state.apply(ScaleMetric::Body(body(100, 202))).unwrap();
        assert_eq!(body_update.flags, FLAG_WEIGHT | FLAG_BODY);
        assert_eq!(body_update.weight_cg, 8150);
        assert_eq!(body_update.fat_tenths, 202);
        assert_eq!(body_update.muscle_tenths, 445);
        assert_eq!(body_update.bmi_hundredths, 2515);
        assert_eq!(body_update.timestamp, 100);

        // The same sample is not reported again.
        assert!(state.apply(ScaleMetric::Body(body(100, 202))).is_none());
    }

    #[test]
    fn ignores_older_samples_and_unknown_people() {
        let mut state = ScaleState::new();
        state.apply(ScaleMetric::Person(person()));
        state.apply(ScaleMetric::Weight(weight(200, 8000)));
        assert!(state.apply(ScaleMetric::Weight(weight(100, 7900))).is_none());
        assert!(state
            .apply(ScaleMetric::Weight(WeightData {
                person: 9,
                ..weight(300, 8000)
            }))
            .is_none());
        assert_eq!(state.latest(2).unwrap().weight_cg, 8000);
    }

    #[test]
    fn recalculates_bmi_when_height_arrives_late() {
        let mut state = ScaleState::new();
        state.apply(ScaleMetric::Weight(weight(100, 8000)));
        assert_eq!(state.latest(2).unwrap().bmi_hundredths, 0);

        let update = state.apply(ScaleMetric::Person(person())).unwrap();
        assert_eq!(update.bmi_hundredths, 2469);
    }

    #[test]
    fn encodes_zigbee_payload() {
        let m = PersonMeasurement {
            person: 2,
            flags: FLAG_WEIGHT | FLAG_BODY,
            timestamp: 0x0102_0304,
            weight_cg: 8150,
            kcal: 1817,
            fat_tenths: 202,
            tbw_tenths: 590,
            muscle_tenths: 445,
            bone_tenths: 49,
            bmi_hundredths: 2515,
        };

        let payload = encode_measurement_payload(&m);
        assert_eq!(payload[0], MEASUREMENT_FORMAT_VERSION);
        assert_eq!(payload[1], 2);
        assert_eq!(payload[2], FLAG_WEIGHT | FLAG_BODY);
        assert_eq!(&payload[4..8], &0x0102_0304u32.to_le_bytes());
        assert_eq!(&payload[8..10], &8150u16.to_le_bytes());
        assert_eq!(&payload[10..12], &1817u16.to_le_bytes());
        assert_eq!(&payload[12..14], &202u16.to_le_bytes());
        assert_eq!(&payload[20..22], &2515u16.to_le_bytes());
        assert_eq!(&payload[22..24], &[0, 0]);
    }

    #[test]
    fn persists_and_restores_every_person() {
        let mut state = ScaleState::new();
        state.apply(ScaleMetric::Person(person()));
        state.apply(ScaleMetric::Weight(weight(100, 8150)));
        state.apply(ScaleMetric::Body(body(100, 202)));

        state.apply(ScaleMetric::Person(PersonData {
            person: 5,
            gender: 2,
            age: 33,
            size: 168,
            activity: 1,
        }));
        state.apply(ScaleMetric::Weight(WeightData {
            person: 5,
            weight_cg: 7980,
            timestamp: 500,
        }));
        state.apply(ScaleMetric::Body(BodyData {
            person: 5,
            timestamp: 500,
            kcal: 1915,
            fat_tenths: 270,
            tbw_tenths: 532,
            muscle_tenths: 443,
            bone_tenths: 48,
        }));

        let record = encode_scale_record(0x0102_0304, &state);
        let (sequence, mut restored) = decode_scale_record(&record).unwrap();
        assert_eq!(sequence, 0x0102_0304);
        for person in 1..=MAX_PERSON_ID as u8 {
            assert_eq!(restored.latest(person), state.latest(person));
        }

        // A later weight merges with the restored profile and body values.
        let update = restored
            .apply(ScaleMetric::Weight(weight(200, 8200)))
            .unwrap();
        assert_eq!(update.weight_cg, 8200);
        assert_eq!(update.flags, FLAG_WEIGHT | FLAG_BODY);
        assert_eq!(update.fat_tenths, 202);
        assert_eq!(update.bmi_hundredths, bmi_hundredths(8200, SIZE));
    }

    #[test]
    fn rejects_corrupted_scale_records() {
        let state = ScaleState::new();
        let record = encode_scale_record(7, &state);

        assert!(decode_scale_record(&record[..SCALE_RECORD_LEN - 1]).is_none());

        let mut bad_crc = record;
        bad_crc[100] ^= 1;
        assert!(decode_scale_record(&bad_crc).is_none());

        let mut bad_magic = record;
        bad_magic[0] ^= 1;
        assert!(decode_scale_record(&bad_magic).is_none());

        let mut bad_version = record;
        bad_version[4] = SCALE_RECORD_VERSION + 1;
        assert!(decode_scale_record(&bad_version).is_none());
    }

    #[test]
    fn computes_standard_crc32() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
