//! Medisana BS410 BLE payload decoding.
//!
//! Mirrors the protocol in `pkg/scale` and the TinyGo firmware, but keeps
//! values in their raw integer units so the firmware does not need floating
//! point for the measurement path.

/// Seconds between the Unix epoch and 2010-01-01T00:00:00Z, the clock base
/// used by the BS410 scale.
pub const TIME_OFFSET_SECS: u32 = 1_262_304_000;

/// ZCL/attribute values above this are the scale's "unknown timestamp".
const MAX_INT32: u64 = i32::MAX as u64;

/// Decode error for a scale BLE notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    Empty,
    TooShort,
    Unhandled(u8),
}

/// Person metadata notification (characteristic 0x8a82).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonData {
    pub person: u8,
    /// Raw gender byte (1 = male, anything else = female).
    pub gender: u8,
    pub age: u8,
    pub size: u8,
    /// Raw activity byte (3 = high, anything else = normal).
    pub activity: u8,
}

/// Weight notification (characteristic 0x8a21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeightData {
    pub person: u8,
    /// Weight in hundredths of a kilogram (`81.50 kg` = `8150`).
    pub weight_cg: u16,
    pub timestamp: u32,
}

/// Body composition notification (characteristic 0x8a22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyData {
    pub person: u8,
    pub timestamp: u32,
    pub kcal: u16,
    /// Body fat percentage in tenths of a percent.
    pub fat_tenths: u16,
    /// Total body water percentage in tenths of a percent.
    pub tbw_tenths: u16,
    /// Muscle percentage in tenths of a percent.
    pub muscle_tenths: u16,
    /// Bone mass in tenths of a kilogram.
    pub bone_tenths: u16,
}

/// One decoded scale notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleMetric {
    Person(PersonData),
    Weight(WeightData),
    Body(BodyData),
}

fn decode16(data: &[u8], first: usize) -> u16 {
    u16::from_le_bytes([data[first], data[first + 1]])
}

fn decode32(data: &[u8], first: usize) -> u32 {
    u32::from_le_bytes([
        data[first],
        data[first + 1],
        data[first + 2],
        data[first + 3],
    ])
}

/// Match the Go implementation's timestamp handling: timestamps at or above
/// `i32::MAX` are unknown, and the BS410 offset is added only if the result
/// still fits below `i32::MAX` (so an absolute Unix timestamp stays absolute).
pub fn sanitize_timestamp(timestamp: u32, time_offset: u32) -> u32 {
    if u64::from(timestamp) >= MAX_INT32 {
        return 0;
    }

    let sum = u64::from(timestamp) + u64::from(time_offset);
    if sum < MAX_INT32 {
        sum as u32
    } else {
        timestamp
    }
}

/// Decode a raw scale notification.
pub fn decode_metric(data: &[u8], time_offset: u32) -> Result<ScaleMetric, DecodeError> {
    let Some(&tag) = data.first() else {
        return Err(DecodeError::Empty);
    };

    match tag {
        0x84 => {
            if data.len() < 9 {
                return Err(DecodeError::TooShort);
            }

            Ok(ScaleMetric::Person(PersonData {
                person: data[2],
                gender: data[4],
                age: data[5],
                size: data[6],
                activity: data[8],
            }))
        }
        0x1D => {
            if data.len() < 14 {
                return Err(DecodeError::TooShort);
            }

            Ok(ScaleMetric::Weight(WeightData {
                person: data[13],
                weight_cg: decode16(data, 1),
                timestamp: sanitize_timestamp(decode32(data, 5), time_offset),
            }))
        }
        0x6F => {
            if data.len() < 16 {
                return Err(DecodeError::TooShort);
            }

            Ok(ScaleMetric::Body(BodyData {
                person: data[5],
                timestamp: sanitize_timestamp(decode32(data, 1), time_offset),
                kcal: decode16(data, 6),
                fat_tenths: decode16(data, 8) & 0x0FFF,
                tbw_tenths: decode16(data, 10) & 0x0FFF,
                muscle_tenths: decode16(data, 12) & 0x0FFF,
                bone_tenths: decode16(data, 14) & 0x0FFF,
            }))
        }
        other => Err(DecodeError::Unhandled(other)),
    }
}

/// Build the 5-byte command that sets the scale clock.
pub fn encode_time_command(unix_seconds: u32) -> [u8; 5] {
    let scale_seconds = unix_seconds.saturating_sub(TIME_OFFSET_SECS);
    let bytes = scale_seconds.to_le_bytes();
    [2, bytes[0], bytes[1], bytes[2], bytes[3]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(value: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        let bytes = value.as_bytes();
        assert_eq!(bytes.len() % 2, 0);
        for (i, pair) in bytes.chunks_exact(2).enumerate() {
            let s = core::str::from_utf8(pair).unwrap();
            out[i] = u8::from_str_radix(s, 16).unwrap();
        }
        out
    }

    fn hex_slice(value: &str) -> ([u8; 32], usize) {
        let bytes = value.as_bytes();
        let len = bytes.len() / 2;
        (hex(value), len)
    }

    #[test]
    fn decodes_weight_sample() {
        let (buf, len) = hex_slice("1dd61f00fe5427240e00000000020900000000");
        let metric = decode_metric(&buf[..len], 0).unwrap();
        assert_eq!(
            metric,
            ScaleMetric::Weight(WeightData {
                person: 2,
                weight_cg: 8150,
                timestamp: 237_250_388,
            })
        );
    }

    #[test]
    fn decodes_body_sample() {
        let (buf, len) = hex_slice("6f5427240e021907caf04ef2bdf131f0000000");
        let metric = decode_metric(&buf[..len], 0).unwrap();
        assert_eq!(
            metric,
            ScaleMetric::Body(BodyData {
                person: 2,
                timestamp: 237_250_388,
                kcal: 1817,
                fat_tenths: 202,
                tbw_tenths: 590,
                muscle_tenths: 445,
                bone_tenths: 49,
            })
        );
    }

    #[test]
    fn decodes_person_sample() {
        let (buf, len) = hex_slice("8400020001286e0003");
        let metric = decode_metric(&buf[..len], 0).unwrap();
        assert_eq!(
            metric,
            ScaleMetric::Person(PersonData {
                person: 2,
                gender: 1,
                age: 40,
                size: 110,
                activity: 3,
            })
        );
    }

    #[test]
    fn applies_time_offset_only_when_it_fits() {
        assert_eq!(sanitize_timestamp(100, 50), 150);
        assert_eq!(
            sanitize_timestamp(237_250_388, TIME_OFFSET_SECS),
            237_250_388 + TIME_OFFSET_SECS
        );
        assert_eq!(sanitize_timestamp(0x7FFF_FFFF, 0), 0);
        assert_eq!(sanitize_timestamp(1_800_000_000, TIME_OFFSET_SECS), 1_800_000_000);
    }

    #[test]
    fn encodes_time_command() {
        assert_eq!(
            encode_time_command(TIME_OFFSET_SECS + 0x0102_0304),
            [2, 0x04, 0x03, 0x02, 0x01]
        );
        assert_eq!(encode_time_command(0), [2, 0, 0, 0, 0]);
    }

    #[test]
    fn rejects_invalid_payloads() {
        assert_eq!(decode_metric(&[], 0), Err(DecodeError::Empty));
        assert_eq!(decode_metric(&[0xFF], 0), Err(DecodeError::Unhandled(0xFF)));
        assert_eq!(decode_metric(&[0x6F, 1, 2], 0), Err(DecodeError::TooShort));
    }
}
