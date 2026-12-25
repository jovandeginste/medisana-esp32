//! Zigbee OTA Upgrade cluster support and OTA image parsing.
//!
//! This implements the client side of the standard OTA Upgrade cluster
//! (`0x0019`): the ZCL command codecs, the event mailbox filled by the stack
//! receive loop, an OTA file parser that strips the Zigbee OTA wrapper, and the
//! ESP-IDF OTA-data entry codec.

use spin::Mutex;
use zigbee_core::zdo::ClusterReply;
use zigbee_core::zdo::ClusterRequest;
use zigbee_core::zdo::ClusterRequestHandler;

include!(concat!(env!("OUT_DIR"), "/ota_version.rs"));

/// Standard ZCL cluster identifier for OTA Upgrade.
pub const OTA_CLUSTER_ID: u16 = 0x0019;
/// Manufacturer code used in the OTA image and OTA cluster commands.
pub const OTA_MANUFACTURER_CODE: u16 = 0x1234;
/// Image type identifying the Medisana ESP32-H2 application image.
pub const OTA_IMAGE_TYPE: u16 = 0x0001;
/// Maximum image block data bytes we ask the coordinator to send.
pub const OTA_MAX_DATA_SIZE: u8 = 50;
/// Storage for one inbound image block.
pub const OTA_MAX_BLOCK_DATA: usize = 64;
/// Number of image block responses that can be queued from a page response.
pub const OTA_BLOCK_QUEUE_LEN: usize = 16;
/// OTA file bytes requested per Image Page Request.
pub const OTA_PAGE_SIZE: u16 = 400;
/// Requested spacing between blocks of an image page (ms).
pub const OTA_PAGE_RESPONSE_SPACING_MS: u16 = 5;

/// ZCL frame control for a standard cluster-specific command sent by a client.
pub const ZCL_CLIENT_COMMAND: u8 = 0x11;

pub const OTA_CMD_IMAGE_NOTIFY: u8 = 0x00;
pub const OTA_CMD_QUERY_NEXT_IMAGE_REQUEST: u8 = 0x01;
pub const OTA_CMD_QUERY_NEXT_IMAGE_RESPONSE: u8 = 0x02;
pub const OTA_CMD_IMAGE_BLOCK_REQUEST: u8 = 0x03;
pub const OTA_CMD_IMAGE_PAGE_REQUEST: u8 = 0x04;
pub const OTA_CMD_IMAGE_BLOCK_RESPONSE: u8 = 0x05;
pub const OTA_CMD_UPGRADE_END_REQUEST: u8 = 0x06;
pub const OTA_CMD_UPGRADE_END_RESPONSE: u8 = 0x07;

pub const OTA_STATUS_SUCCESS: u8 = 0x00;
pub const OTA_STATUS_ABORT: u8 = 0x95;
pub const OTA_STATUS_INVALID_IMAGE: u8 = 0x96;
pub const OTA_STATUS_WAIT_FOR_DATA: u8 = 0x97;
pub const OTA_STATUS_NO_IMAGE_AVAILABLE: u8 = 0x98;

pub const QUERY_NEXT_IMAGE_REQUEST_LEN: usize = 12;
pub const IMAGE_BLOCK_REQUEST_LEN: usize = 17;
pub const IMAGE_PAGE_REQUEST_LEN: usize = 21;
pub const UPGRADE_END_REQUEST_LEN: usize = 12;

/// Encode a Query Next Image Request for the built-in file version.
pub fn encode_query_next_image_request(tsn: u8) -> [u8; QUERY_NEXT_IMAGE_REQUEST_LEN] {
    encode_query_next_image_request_version(tsn, OTA_FILE_VERSION)
}

/// Encode a Query Next Image Request with an explicit current version.
pub fn encode_query_next_image_request_version(
    tsn: u8,
    file_version: u32,
) -> [u8; QUERY_NEXT_IMAGE_REQUEST_LEN] {
    let mut frame = [0u8; QUERY_NEXT_IMAGE_REQUEST_LEN];
    frame[0] = ZCL_CLIENT_COMMAND;
    frame[1] = tsn;
    frame[2] = OTA_CMD_QUERY_NEXT_IMAGE_REQUEST;
    frame[3] = 0; // field control: no hardware version
    frame[4..6].copy_from_slice(&OTA_MANUFACTURER_CODE.to_le_bytes());
    frame[6..8].copy_from_slice(&OTA_IMAGE_TYPE.to_le_bytes());
    frame[8..12].copy_from_slice(&file_version.to_le_bytes());
    frame
}

/// Encode an Image Block Request for `file_offset`.
pub fn encode_image_block_request(tsn: u8, file_offset: u32) -> [u8; IMAGE_BLOCK_REQUEST_LEN] {
    encode_image_block_request_with_version(tsn, file_offset, OTA_FILE_VERSION)
}

pub fn encode_image_block_request_with_version(
    tsn: u8,
    file_offset: u32,
    file_version: u32,
) -> [u8; IMAGE_BLOCK_REQUEST_LEN] {
    let mut frame = [0u8; IMAGE_BLOCK_REQUEST_LEN];
    frame[0] = ZCL_CLIENT_COMMAND;
    frame[1] = tsn;
    frame[2] = OTA_CMD_IMAGE_BLOCK_REQUEST;
    frame[3] = 0; // field control: no hardware version / node address / block period
    frame[4..6].copy_from_slice(&OTA_MANUFACTURER_CODE.to_le_bytes());
    frame[6..8].copy_from_slice(&OTA_IMAGE_TYPE.to_le_bytes());
    frame[8..12].copy_from_slice(&file_version.to_le_bytes());
    frame[12..16].copy_from_slice(&file_offset.to_le_bytes());
    frame[16] = OTA_MAX_DATA_SIZE;
    frame
}

/// Encode an Image Page Request, asking the coordinator to send a page of
/// blocks without a request for every single block.
pub fn encode_image_page_request(
    tsn: u8,
    file_offset: u32,
    page_size: u16,
    file_version: u32,
) -> [u8; IMAGE_PAGE_REQUEST_LEN] {
    let mut frame = [0u8; IMAGE_PAGE_REQUEST_LEN];
    frame[0] = ZCL_CLIENT_COMMAND;
    frame[1] = tsn;
    frame[2] = OTA_CMD_IMAGE_PAGE_REQUEST;
    frame[3] = 0;
    frame[4..6].copy_from_slice(&OTA_MANUFACTURER_CODE.to_le_bytes());
    frame[6..8].copy_from_slice(&OTA_IMAGE_TYPE.to_le_bytes());
    frame[8..12].copy_from_slice(&file_version.to_le_bytes());
    frame[12..16].copy_from_slice(&file_offset.to_le_bytes());
    frame[16] = OTA_MAX_DATA_SIZE;
    frame[17..19].copy_from_slice(&page_size.to_le_bytes());
    frame[19..21].copy_from_slice(&OTA_PAGE_RESPONSE_SPACING_MS.to_le_bytes());
    frame
}

/// Encode an Upgrade End Request, sent once the image has been written.
pub fn encode_upgrade_end_request(
    tsn: u8,
    status: u8,
    file_version: u32,
) -> [u8; UPGRADE_END_REQUEST_LEN] {
    let mut frame = [0u8; UPGRADE_END_REQUEST_LEN];
    frame[0] = ZCL_CLIENT_COMMAND;
    frame[1] = tsn;
    frame[2] = OTA_CMD_UPGRADE_END_REQUEST;
    frame[3] = status;
    frame[4..6].copy_from_slice(&OTA_MANUFACTURER_CODE.to_le_bytes());
    frame[6..8].copy_from_slice(&OTA_IMAGE_TYPE.to_le_bytes());
    frame[8..12].copy_from_slice(&file_version.to_le_bytes());
    frame
}

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaQueryResponse {
    pub status: u8,
    pub manufacturer_code: u16,
    pub image_type: u16,
    pub file_version: u32,
    pub image_size: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaIncoming<'a> {
    ImageNotify {
        payload_type: u8,
    },
    QueryNextImageResponse(OtaQueryResponse),
    ImageBlockResponse {
        status: u8,
        manufacturer_code: u16,
        image_type: u16,
        file_version: u32,
        file_offset: u32,
        data: &'a [u8],
    },
    UpgradeEndResponse {
        manufacturer_code: u16,
        image_type: u16,
        file_version: u32,
        current_time: u32,
        upgrade_time: u32,
    },
}

/// A parsed cluster-specific OTA command from the coordinator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedOtaCommand<'a> {
    pub tsn: u8,
    pub command: OtaIncoming<'a>,
}

/// Parse a ZCL frame on the OTA cluster.
pub fn parse_ota_command(asdu: &[u8]) -> Option<ParsedOtaCommand<'_>> {
    if asdu.len() < 4 {
        return None;
    }
    let frame_control = asdu[0];
    // Cluster-specific, not manufacturer-specific.
    if frame_control & 0x03 != 0x01 || frame_control & 0x04 != 0 {
        return None;
    }
    let tsn = asdu[1];
    let command_id = asdu[2];
    let payload = &asdu[3..];

    let command = match command_id {
        OTA_CMD_IMAGE_NOTIFY => {
            if payload.len() < 2 {
                return None;
            }
            OtaIncoming::ImageNotify {
                payload_type: payload[0],
            }
        }
        OTA_CMD_QUERY_NEXT_IMAGE_RESPONSE => {
            if payload.is_empty() {
                return None;
            }
            let status = payload[0];
            if status == OTA_STATUS_SUCCESS {
                if payload.len() < 13 {
                    return None;
                }
                OtaIncoming::QueryNextImageResponse(OtaQueryResponse {
                    status,
                    manufacturer_code: le16(payload, 1),
                    image_type: le16(payload, 3),
                    file_version: le32(payload, 5),
                    image_size: le32(payload, 9),
                })
            } else {
                OtaIncoming::QueryNextImageResponse(OtaQueryResponse {
                    status,
                    manufacturer_code: 0,
                    image_type: 0,
                    file_version: 0,
                    image_size: 0,
                })
            }
        }
        OTA_CMD_IMAGE_BLOCK_RESPONSE => {
            if payload.is_empty() {
                return None;
            }
            let status = payload[0];
            if status == OTA_STATUS_SUCCESS {
                if payload.len() < 14 {
                    return None;
                }
                let data_size = payload[13] as usize;
                if payload.len() < 14 + data_size {
                    return None;
                }
                OtaIncoming::ImageBlockResponse {
                    status,
                    manufacturer_code: le16(payload, 1),
                    image_type: le16(payload, 3),
                    file_version: le32(payload, 5),
                    file_offset: le32(payload, 9),
                    data: &payload[14..14 + data_size],
                }
            } else {
                OtaIncoming::ImageBlockResponse {
                    status,
                    manufacturer_code: 0,
                    image_type: 0,
                    file_version: 0,
                    file_offset: 0,
                    data: &[],
                }
            }
        }
        OTA_CMD_UPGRADE_END_RESPONSE => {
            if payload.len() < 16 {
                return None;
            }
            OtaIncoming::UpgradeEndResponse {
                manufacturer_code: le16(payload, 0),
                image_type: le16(payload, 2),
                file_version: le32(payload, 4),
                current_time: le32(payload, 8),
                upgrade_time: le32(payload, 12),
            }
        }
        _ => return None,
    };

    Some(ParsedOtaCommand { tsn, command })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredBlockResponse {
    pub tsn: u8,
    pub status: u8,
    pub manufacturer_code: u16,
    pub image_type: u16,
    pub file_version: u32,
    pub file_offset: u32,
    pub data_len: usize,
    pub data: [u8; OTA_MAX_BLOCK_DATA],
}

const EMPTY_BLOCK_RESPONSE: StoredBlockResponse = StoredBlockResponse {
    tsn: 0,
    status: 0,
    manufacturer_code: 0,
    image_type: 0,
    file_version: 0,
    file_offset: 0,
    data_len: 0,
    data: [0; OTA_MAX_BLOCK_DATA],
};

#[derive(Clone, Copy)]
struct OtaEvents {
    image_notify: bool,
    query_response: Option<(u8, OtaQueryResponse)>,
    block_responses: [StoredBlockResponse; OTA_BLOCK_QUEUE_LEN],
    block_head: usize,
    block_len: usize,
    upgrade_end_response: Option<(u8, u16, u16, u32)>,
}

/// Shared state between the Zigbee receive loop and the OTA task.
pub struct OtaServer {
    events: Mutex<OtaEvents>,
}

impl OtaServer {
    pub const fn new() -> Self {
        Self {
            events: Mutex::new(OtaEvents {
                image_notify: false,
                query_response: None,
                block_responses: [EMPTY_BLOCK_RESPONSE; OTA_BLOCK_QUEUE_LEN],
                block_head: 0,
                block_len: 0,
                upgrade_end_response: None,
            }),
        }
    }

    pub fn take_image_notify(&self) -> bool {
        let mut events = self.events.lock();
        core::mem::take(&mut events.image_notify)
    }

    pub fn take_query_response(&self) -> Option<(u8, OtaQueryResponse)> {
        self.events.lock().query_response.take()
    }

    pub fn take_block_response(&self) -> Option<StoredBlockResponse> {
        let mut events = self.events.lock();
        if events.block_len == 0 {
            return None;
        }
        let head = events.block_head;
        let response = events.block_responses[head];
        events.block_head = (head + 1) % OTA_BLOCK_QUEUE_LEN;
        events.block_len -= 1;
        Some(response)
    }

    pub fn clear_block_response(&self) {
        let mut events = self.events.lock();
        events.block_head = 0;
        events.block_len = 0;
    }

    pub fn block_response_len(&self) -> usize {
        self.events.lock().block_len
    }

    pub fn take_upgrade_end_response(&self) -> Option<(u8, u16, u16, u32)> {
        self.events.lock().upgrade_end_response.take()
    }
}

impl Default for OtaServer {
    fn default() -> Self {
        Self::new()
    }
}

impl ClusterRequestHandler for OtaServer {
    fn handle(&self, request: &ClusterRequest<'_>, _out: &mut [u8]) -> Option<ClusterReply> {
        if request.cluster_id != OTA_CLUSTER_ID {
            return None;
        }

        let Some(parsed) = parse_ota_command(request.asdu) else {
            return None;
        };

        let mut events = self.events.lock();
        match parsed.command {
            OtaIncoming::ImageNotify { .. } => {
                events.image_notify = true;
            }
            OtaIncoming::QueryNextImageResponse(response) => {
                events.query_response = Some((parsed.tsn, response));
            }
            OtaIncoming::ImageBlockResponse {
                status,
                manufacturer_code,
                image_type,
                file_version,
                file_offset,
                data,
            } => {
                if data.len() > OTA_MAX_BLOCK_DATA {
                    return None;
                }
                if events.block_len < OTA_BLOCK_QUEUE_LEN {
                    let mut stored = [0u8; OTA_MAX_BLOCK_DATA];
                    stored[..data.len()].copy_from_slice(data);
                    let index = (events.block_head + events.block_len) % OTA_BLOCK_QUEUE_LEN;
                    events.block_responses[index] = StoredBlockResponse {
                        tsn: parsed.tsn,
                        status,
                        manufacturer_code,
                        image_type,
                        file_version,
                        file_offset,
                        data_len: data.len(),
                        data: stored,
                    };
                    events.block_len += 1;
                }
            }
            OtaIncoming::UpgradeEndResponse {
                manufacturer_code,
                image_type,
                file_version,
                ..
            } => {
                events.upgrade_end_response = Some((
                    parsed.tsn,
                    manufacturer_code,
                    image_type,
                    file_version,
                ));
            }
        }

        None
    }
}

/// Errors while streaming a Zigbee OTA file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaImageError {
    BadOffset,
    Truncated,
    BadMagic,
    BadHeader,
    BadManufacturer,
    BadImageType,
    BadVersion,
    BadSize,
    BadElement,
    MissingUpgradeImage,
    TooManyUpgradeImages,
    ImageTooLarge,
    Sink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParserState {
    Header,
    SkipHeader,
    ElementHeader,
    ElementData,
    Done,
}

/// Incremental parser for a Zigbee OTA file.
///
/// Feed sequential chunks of the OTA file; the callback receives only the
/// bytes of the UpgradeImage (tag 0) element, which is the ESP application
/// image to write to the OTA slot.
pub struct OtaImageParser {
    expected_version: u32,
    expected_total_size: Option<u32>,
    max_app_size: u32,
    position: u32,
    total_image_size: u32,
    header_length: u16,
    state: ParserState,
    header_buf: [u8; 56],
    header_filled: usize,
    element_header: [u8; 6],
    element_filled: usize,
    skip_remaining: u32,
    current_remaining: u32,
    current_is_upgrade: bool,
    upgrade_len: Option<u32>,
    upgrade_received: u32,
}

impl OtaImageParser {
    pub fn new(
        expected_version: u32,
        expected_total_size: Option<u32>,
        max_app_size: u32,
    ) -> Self {
        Self {
            expected_version,
            expected_total_size,
            max_app_size,
            position: 0,
            total_image_size: 0,
            header_length: 0,
            state: ParserState::Header,
            header_buf: [0; 56],
            header_filled: 0,
            element_header: [0; 6],
            element_filled: 0,
            skip_remaining: 0,
            current_remaining: 0,
            current_is_upgrade: false,
            upgrade_len: None,
            upgrade_received: 0,
        }
    }

    pub fn is_done(&self) -> bool {
        self.state == ParserState::Done
    }

    pub fn upgrade_image_len(&self) -> Option<u32> {
        self.upgrade_len
    }

    fn parse_header(&mut self) -> Result<(), OtaImageError> {
        let h = &self.header_buf;
        if le32(h, 0) != 0x0BEE_F11E {
            return Err(OtaImageError::BadMagic);
        }
        let header_version = le16(h, 4);
        if header_version != 0x0100 {
            return Err(OtaImageError::BadHeader);
        }
        let header_length = le16(h, 6);
        let total_size = le32(h, 52);
        if header_length < 56 || u32::from(header_length) > total_size {
            return Err(OtaImageError::BadHeader);
        }
        if le16(h, 10) != OTA_MANUFACTURER_CODE {
            return Err(OtaImageError::BadManufacturer);
        }
        if le16(h, 12) != OTA_IMAGE_TYPE {
            return Err(OtaImageError::BadImageType);
        }
        if le32(h, 14) != self.expected_version {
            return Err(OtaImageError::BadVersion);
        }
        if let Some(expected) = self.expected_total_size {
            if total_size != expected {
                return Err(OtaImageError::BadSize);
            }
        }
        // Reserve a little room for the OTA wrapper and optional elements.
        if total_size > self.max_app_size.saturating_add(4096)
            || total_size < 62
        {
            return Err(OtaImageError::ImageTooLarge);
        }

        self.header_length = header_length;
        self.total_image_size = total_size;
        Ok(())
    }

    fn start_element_header(&mut self) {
        self.element_filled = 0;
        self.state = ParserState::ElementHeader;
    }

    fn finish_element_header(&mut self) -> Result<(), OtaImageError> {
        let h = &self.element_header;
        let tag = le16(h, 0);
        let len = le32(h, 2);
        if self.position.checked_add(len).is_none()
            || self.position + len > self.total_image_size
        {
            return Err(OtaImageError::BadElement);
        }
        self.current_remaining = len;
        self.current_is_upgrade = tag == 0;
        if self.current_is_upgrade {
            if self.upgrade_len.is_some() {
                return Err(OtaImageError::TooManyUpgradeImages);
            }
            if len == 0 || len > self.max_app_size {
                return Err(OtaImageError::ImageTooLarge);
            }
            self.upgrade_len = Some(len);
        }
        if len == 0 {
            if self.position == self.total_image_size {
                return self.finish();
            }
            self.start_element_header();
        } else {
            self.state = ParserState::ElementData;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), OtaImageError> {
        if self.position != self.total_image_size {
            return Err(OtaImageError::BadSize);
        }
        let Some(upgrade_len) = self.upgrade_len else {
            return Err(OtaImageError::MissingUpgradeImage);
        };
        if self.upgrade_received != upgrade_len {
            return Err(OtaImageError::Truncated);
        }
        self.state = ParserState::Done;
        Ok(())
    }

    pub fn feed<F>(
        &mut self,
        file_offset: u32,
        mut data: &[u8],
        sink: &mut F,
    ) -> Result<(), OtaImageError>
    where
        F: FnMut(&[u8]) -> Result<(), ()>,
    {
        if self.state == ParserState::Done {
            return if data.is_empty() {
                Ok(())
            } else {
                Err(OtaImageError::BadSize)
            };
        }
        if file_offset != self.position {
            return Err(OtaImageError::BadOffset);
        }

        while !data.is_empty() {
            match self.state {
                ParserState::Header => {
                    let take = (56 - self.header_filled).min(data.len());
                    self.header_buf[self.header_filled..self.header_filled + take]
                        .copy_from_slice(&data[..take]);
                    self.header_filled += take;
                    self.position += take as u32;
                    data = &data[take..];
                    if self.header_filled == 56 {
                        self.parse_header()?;
                        if self.header_length > 56 {
                            self.skip_remaining = u32::from(self.header_length) - 56;
                            self.state = ParserState::SkipHeader;
                        } else {
                            self.start_element_header();
                        }
                    }
                }
                ParserState::SkipHeader => {
                    let take = (self.skip_remaining as usize).min(data.len());
                    self.skip_remaining -= take as u32;
                    self.position += take as u32;
                    data = &data[take..];
                    if self.skip_remaining == 0 {
                        if self.position == self.total_image_size {
                            self.finish()?;
                        } else {
                            self.start_element_header();
                        }
                    }
                }
                ParserState::ElementHeader => {
                    let take = (6 - self.element_filled).min(data.len());
                    self.element_header[self.element_filled..self.element_filled + take]
                        .copy_from_slice(&data[..take]);
                    self.element_filled += take;
                    self.position += take as u32;
                    data = &data[take..];
                    if self.element_filled == 6 {
                        self.finish_element_header()?;
                    }
                }
                ParserState::ElementData => {
                    let take = (self.current_remaining as usize).min(data.len());
                    let chunk = &data[..take];
                    if self.current_is_upgrade {
                        sink(chunk).map_err(|_| OtaImageError::Sink)?;
                        self.upgrade_received += take as u32;
                    }
                    self.position += take as u32;
                    self.current_remaining -= take as u32;
                    data = &data[take..];
                    if self.current_remaining == 0 {
                        if self.position == self.total_image_size {
                            self.finish()?;
                        } else {
                            self.start_element_header();
                        }
                    }
                }
                ParserState::Done => {
                    return Err(OtaImageError::BadSize);
                }
            }
        }

        Ok(())
    }
}

/// ESP-IDF OTA data entry (32 bytes), as stored in the two otadata sectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaDataEntry {
    pub ota_seq: u32,
    pub seq_label: [u8; 20],
    pub ota_state: u32,
    pub crc: u32,
}

pub const OTA_SEQ_UNINITIALIZED: u32 = u32::MAX;
pub const OTA_STATE_NEW: u32 = 0;
pub const OTA_STATE_PENDING_VERIFY: u32 = 1;
pub const OTA_STATE_VALID: u32 = 2;
pub const OTA_STATE_INVALID: u32 = 3;
pub const OTA_STATE_ABORTED: u32 = 4;
pub const OTA_STATE_UNDEFINED: u32 = u32::MAX;

/// CRC32 variant used by ESP-IDF OTA data entries (init 0, final xor).
pub fn crc32_ota(data: &[u8]) -> u32 {
    let mut crc = 0u32;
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

impl OtaDataEntry {
    pub const fn uninitialized() -> Self {
        Self {
            ota_seq: OTA_SEQ_UNINITIALIZED,
            seq_label: [0xFF; 20],
            ota_state: OTA_STATE_UNDEFINED,
            crc: u32::MAX,
        }
    }

    pub fn new(ota_seq: u32, ota_state: u32) -> Self {
        Self {
            ota_seq,
            seq_label: [0xFF; 20],
            ota_state,
            crc: crc32_ota(&ota_seq.to_le_bytes()),
        }
    }

    pub fn is_uninitialized(&self) -> bool {
        self.ota_seq == OTA_SEQ_UNINITIALIZED && self.ota_state == OTA_STATE_UNDEFINED
    }

    pub fn from_bytes(bytes: &[u8; 32]) -> Option<Self> {
        let entry = Self {
            ota_seq: le32(bytes, 0),
            seq_label: bytes[4..24].try_into().ok()?,
            ota_state: le32(bytes, 24),
            crc: le32(bytes, 28),
        };
        if entry.is_uninitialized() {
            return Some(entry);
        }
        let valid_state = entry.ota_state <= OTA_STATE_ABORTED
            || entry.ota_state == OTA_STATE_UNDEFINED;
        if !valid_state || entry.crc != crc32_ota(&entry.ota_seq.to_le_bytes()) {
            return None;
        }
        Some(entry)
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out[0..4].copy_from_slice(&self.ota_seq.to_le_bytes());
        out[4..24].copy_from_slice(&self.seq_label);
        out[24..28].copy_from_slice(&self.ota_state.to_le_bytes());
        out[28..32].copy_from_slice(&self.crc.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ota_file(version: u32, app: &[u8]) -> std::vec::Vec<u8> {
        let total = (56 + 6 + app.len()) as u32;
        let mut file = std::vec![0u8; 56 + 6 + app.len()];
        file[0..4].copy_from_slice(&0x0BEE_F11Eu32.to_le_bytes());
        file[4..6].copy_from_slice(&0x0100u16.to_le_bytes());
        file[6..8].copy_from_slice(&56u16.to_le_bytes());
        file[8..10].copy_from_slice(&0u16.to_le_bytes());
        file[10..12].copy_from_slice(&OTA_MANUFACTURER_CODE.to_le_bytes());
        file[12..14].copy_from_slice(&OTA_IMAGE_TYPE.to_le_bytes());
        file[14..18].copy_from_slice(&version.to_le_bytes());
        file[18..20].copy_from_slice(&2u16.to_le_bytes());
        let name = b"medisana-bs-rust-h2";
        file[20..20 + name.len()].copy_from_slice(name);
        file[52..56].copy_from_slice(&total.to_le_bytes());
        file[56..58].copy_from_slice(&0u16.to_le_bytes());
        file[58..62].copy_from_slice(&(app.len() as u32).to_le_bytes());
        file[62..].copy_from_slice(app);
        file
    }

    fn parse_all(data: &[u8], chunk: usize, version: u32) -> Result<std::vec::Vec<u8>, OtaImageError> {
        let mut parser = OtaImageParser::new(version, Some(data.len() as u32), 1024 * 1024);
        let mut out = std::vec::Vec::new();
        let mut offset = 0usize;
        while offset < data.len() {
            let end = (offset + chunk).min(data.len());
            parser.feed(offset as u32, &data[offset..end], &mut |bytes| {
                out.extend_from_slice(bytes);
                Ok(())
            })?;
            offset = end;
        }
        assert!(parser.is_done());
        Ok(out)
    }

    #[test]
    fn encodes_ota_requests() {
        assert_eq!(
            encode_query_next_image_request_version(7, 0x0102_0304),
            [
                0x11, 7, 0x01, 0x00, 0x34, 0x12, 0x01, 0x00, 0x04, 0x03, 0x02, 0x01
            ]
        );
        assert_eq!(
            encode_image_block_request_with_version(9, 0x1122_3344, 5),
            [
                0x11, 9, 0x03, 0x00, 0x34, 0x12, 0x01, 0x00, 5, 0, 0, 0, 0x44, 0x33, 0x22, 0x11,
                50
            ]
        );
        assert_eq!(
            encode_upgrade_end_request(3, 0, 5),
            [0x11, 3, 0x06, 0x00, 0x34, 0x12, 0x01, 0x00, 5, 0, 0, 0]
        );
        assert_eq!(
            encode_image_page_request(11, 0x0000_0100, 400, 5),
            [
                0x11, 11, 0x04, 0x00, 0x34, 0x12, 0x01, 0x00, 5, 0, 0, 0, 0x00, 0x01, 0x00, 0x00,
                50, 0x90, 0x01, 5, 0
            ]
        );
    }

    #[test]
    fn parses_ota_responses() {
        let query = [
            0x19, 42, 0x02, 0x00, 0x34, 0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01,
            0x00, 0x00,
        ];
        let parsed = parse_ota_command(&query).unwrap();
        assert_eq!(parsed.tsn, 42);
        assert_eq!(
            parsed.command,
            OtaIncoming::QueryNextImageResponse(OtaQueryResponse {
                status: 0,
                manufacturer_code: 0x1234,
                image_type: 0x0001,
                file_version: 2,
                image_size: 0x100,
            })
        );

        let mut block = std::vec![0x19, 9, 0x05, 0x00];
        block.extend_from_slice(&0x1234u16.to_le_bytes());
        block.extend_from_slice(&0x0001u16.to_le_bytes());
        block.extend_from_slice(&2u32.to_le_bytes());
        block.extend_from_slice(&0x40u32.to_le_bytes());
        block.push(3);
        block.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let parsed = parse_ota_command(&block).unwrap();
        assert_eq!(parsed.tsn, 9);
        match parsed.command {
            OtaIncoming::ImageBlockResponse {
                status,
                file_offset,
                data,
                ..
            } => {
                assert_eq!(status, 0);
                assert_eq!(file_offset, 0x40);
                assert_eq!(data, &[0xAA, 0xBB, 0xCC]);
            }
            _ => panic!("unexpected command"),
        }
    }

    #[test]
    fn server_stores_ota_events_in_order() {
        let server = OtaServer::new();
        let mut out = [0u8; 32];
        let query = [
            0x19, 42, 0x02, 0x00, 0x34, 0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x01,
            0x00, 0x00,
        ];
        let request = ClusterRequest {
            profile_id: 0x0104,
            cluster_id: OTA_CLUSTER_ID,
            src_endpoint: 1,
            dst_endpoint: 1,
            unicast: true,
            asdu: &query,
        };
        assert!(server.handle(&request, &mut out).is_none());
        let (tsn, response) = server.take_query_response().unwrap();
        assert_eq!(tsn, 42);
        assert_eq!(response.image_size, 0x100);

        let mut block = std::vec![0x19, 9, 0x05, 0x00];
        block.extend_from_slice(&0x1234u16.to_le_bytes());
        block.extend_from_slice(&0x0001u16.to_le_bytes());
        block.extend_from_slice(&2u32.to_le_bytes());
        block.extend_from_slice(&0x40u32.to_le_bytes());
        block.push(3);
        block.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let request = ClusterRequest {
            profile_id: 0x0104,
            cluster_id: OTA_CLUSTER_ID,
            src_endpoint: 1,
            dst_endpoint: 1,
            unicast: true,
            asdu: &block,
        };
        assert!(server.handle(&request, &mut out).is_none());
        assert!(server.handle(&request, &mut out).is_none());
        assert_eq!(server.block_response_len(), 2);
        let first = server.take_block_response().unwrap();
        let second = server.take_block_response().unwrap();
        assert_eq!(first.tsn, 9);
        assert_eq!(first.data_len, 3);
        assert_eq!(&first.data[..3], &[0xAA, 0xBB, 0xCC]);
        assert_eq!(second.tsn, 9);
        assert_eq!(server.take_block_response(), None);
    }

    #[test]
    fn parses_ota_image_in_arbitrary_chunks() {
        let app: std::vec::Vec<u8> = (0..=200u8).collect();
        let file = make_ota_file(2, &app);
        for chunk in [1, 5, 50, 64, 190, file.len()] {
            let parsed = parse_all(&file, chunk, 2).unwrap();
            assert_eq!(parsed, app);
        }
    }

    #[test]
    fn rejects_invalid_ota_images() {
        let app = [0xAAu8; 32];
        let file = make_ota_file(2, &app);

        let mut bad_magic = file.clone();
        bad_magic[0] ^= 1;
        assert_eq!(parse_all(&bad_magic, 50, 2), Err(OtaImageError::BadMagic));

        let mut bad_mfr = file.clone();
        bad_mfr[10] ^= 1;
        assert_eq!(
            parse_all(&bad_mfr, 50, 2),
            Err(OtaImageError::BadManufacturer)
        );

        let mut bad_type = file.clone();
        bad_type[12] ^= 1;
        assert_eq!(parse_all(&bad_type, 50, 2), Err(OtaImageError::BadImageType));

        let mut bad_version = file.clone();
        bad_version[14] = 3;
        assert_eq!(parse_all(&bad_version, 50, 2), Err(OtaImageError::BadVersion));

        let mut truncated = file.clone();
        truncated.pop();
        let mut parser = OtaImageParser::new(2, Some(file.len() as u32), 1024 * 1024);
        let mut offset = 0usize;
        while offset < truncated.len() {
            let end = (offset + 50).min(truncated.len());
            parser
                .feed(offset as u32, &truncated[offset..end], &mut |_| Ok(()))
                .unwrap();
            offset = end;
        }
        assert!(!parser.is_done());

        let mut too_large = OtaImageParser::new(1, None, 16);
        let result = too_large.feed(0, &file[..64], &mut |_| Ok(()));
        assert!(result.is_err());
    }

    #[test]
    fn otadata_crc_and_layout_match_esp_idf() {
        // Values from esp-bootloader-esp-idf's Ota tests.
        let slot1_undefined: [u8; 32] = [
            1, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
            255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 154, 152, 67, 71,
        ];
        let entry = OtaDataEntry::from_bytes(&slot1_undefined).unwrap();
        assert_eq!(entry.ota_seq, 1);
        assert_eq!(entry.ota_state, OTA_STATE_UNDEFINED);
        assert_eq!(crc32_ota(&1u32.to_le_bytes()), 0x4743_989A);
        assert_eq!(entry.to_bytes(), slot1_undefined);

        let slot2_new: [u8; 32] = [
            2, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
            255, 255, 255, 255, 255, 255, 0, 0, 0, 0, 116, 55, 246, 85,
        ];
        let entry = OtaDataEntry::from_bytes(&slot2_new).unwrap();
        assert_eq!(entry.ota_seq, 2);
        assert_eq!(entry.ota_state, OTA_STATE_NEW);
        assert_eq!(entry.to_bytes(), slot2_new);

        let initial = [0xFFu8; 32];
        assert!(OtaDataEntry::from_bytes(&initial).unwrap().is_uninitialized());
    }
}
