//! Zigbee OTA Upgrade client task.

use embassy_time::with_timeout;
use embassy_time::Delay;
use embassy_time::Duration;
use embassy_time::Timer;
use esp_hal::time::Instant;
use esp_hal::system::software_reset;
use esp_println::println;
use zigbee_cluster_library::profile;
use zigbee::aps::apsde::ApsdeSapConfirmStatus;
use zigbee_cluster_library::sender::ZclSender;
use zigbee_cluster_library::sender::ZclUnicast;
use zigbee_types::ShortAddress;

use medisana_bs_firmware::ota::encode_image_page_request;
use medisana_bs_firmware::ota::encode_query_next_image_request_version;
use medisana_bs_firmware::ota::encode_upgrade_end_request;
use medisana_bs_firmware::ota::OtaImageParser;
use medisana_bs_firmware::ota::OtaQueryResponse;
use medisana_bs_firmware::ota::OtaServer;
use medisana_bs_firmware::ota::OTA_MANUFACTURER_CODE;
use medisana_bs_firmware::ota::OTA_IMAGE_TYPE;
use medisana_bs_firmware::ota::OTA_MAX_BLOCK_DATA;
use medisana_bs_firmware::ota::OTA_PAGE_SIZE;
use medisana_bs_firmware::ota::OTA_STATUS_INVALID_IMAGE;
use medisana_bs_firmware::ota::OTA_STATUS_NO_IMAGE_AVAILABLE;
use medisana_bs_firmware::ota::OTA_STATUS_SUCCESS;
use medisana_bs_firmware::ota::OTA_STATUS_WAIT_FOR_DATA;
use medisana_bs_firmware::ota::OTA_CLUSTER_ID;
use medisana_bs_firmware::ota::OTA_FILE_VERSION;

use core::sync::atomic::Ordering;

use crate::ota_flash::OtaFlash;
use crate::ota_flash::OtaImageWriter;
use crate::ota_flash::OTA_SLOT_SIZE;
use crate::shared_flash::SharedFlash;
use crate::Stack;

const ENDPOINT: u8 = 1;
const COORDINATOR_ENDPOINT: u8 = 1;

const LOOP_INTERVAL_MS: u64 = 10;
const QUERY_TIMEOUT_MS: u64 = 15_000;
const QUERY_RETRY_MS: u64 = 60_000;
const BLOCK_TIMEOUT_MS: u64 = 1_000;
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const UPGRADE_END_TIMEOUT_MS: u64 = 5_000;
const PROGRESS_LOG_INTERVAL_MS: u64 = 10_000;

const OTA_MAX_IMAGE_BYTES: u32 = OTA_SLOT_SIZE + 4096;

fn now_ms() -> u64 {
    Instant::now().duration_since_epoch().as_millis() as u64
}

async fn send_ota(stack: &'static Stack, frame: &[u8]) -> bool {
    let mut delay = Delay;
    let send = stack.device().send_zcl_unicast(
        ZclUnicast {
            dst_short: ShortAddress::COORDINATOR.0,
            src_endpoint: ENDPOINT,
            dst_endpoint: COORDINATOR_ENDPOINT,
            profile_id: profile::HOME_AUTOMATION,
            cluster_id: OTA_CLUSTER_ID,
        },
        frame,
        &mut delay,
    );
    let result = match with_timeout(SEND_TIMEOUT, send).await {
        Ok(result) => result,
        Err(_) => {
            println!("OTA: send timeout");
            return false;
        }
    };

    match result {
        Ok(confirm) if confirm.status == ApsdeSapConfirmStatus::Success => true,
        Ok(confirm) => {
            println!("OTA: APS send failed: {:?}", confirm.status);
            false
        }
        Err(error) => {
            println!("OTA: send error: {error:?}");
            false
        }
    }
}

struct Download {
    file_version: u32,
    total_size: u32,
    next_offset: u32,
    page_end_offset: u32,
    parser: OtaImageParser,
    writer: OtaImageWriter,
    target_slot: usize,
    request_tsn: u8,
    request_sent_ms: u64,
    request_pending: bool,
    last_log_ms: u64,
}

enum Phase {
    Idle { next_query_ms: u64 },
    WaitingQuery { tsn: u8, sent_ms: u64 },
    Downloading(Download),
    WaitingUpgradeEnd {
        tsn: u8,
        sent_ms: u64,
        target_slot: usize,
        file_version: u32,
    },
}

fn abort_download(
    ota: &'static OtaServer,
    phase: &mut Phase,
    now: u64,
    reason: &str,
) {
    println!("OTA: download aborted: {reason}");
    crate::OTA_ACTIVE.store(false, Ordering::Relaxed);
    ota.clear_block_response();
    *phase = Phase::Idle {
        next_query_ms: now + QUERY_RETRY_MS,
    };
}

fn valid_query_response(response: &OtaQueryResponse) -> bool {
    response.status == OTA_STATUS_SUCCESS
        && response.manufacturer_code == OTA_MANUFACTURER_CODE
        && response.image_type == OTA_IMAGE_TYPE
        && response.file_version > OTA_FILE_VERSION
        && response.image_size > 62
        && response.image_size <= OTA_MAX_IMAGE_BYTES
}

enum FinishOutcome {
    Abort(&'static str),
    UpgradeEnd {
        tsn: u8,
        target_slot: usize,
        file_version: u32,
    },
}

enum DownloadAction {
    Idle,
    Abort(&'static str),
    Finish(FinishOutcome),
}

async fn finish_download(
    stack: &'static Stack,
    ota_flash: &mut OtaFlash,
    download: &mut Download,
    next_tsn: &mut u8,
) -> FinishOutcome {
    let written_len = match download.writer.finish() {
        Ok(len) => len,
        Err(error) => {
            println!("OTA: finishing image buffer failed: {error:?}");
            return FinishOutcome::Abort("write buffer failed");
        }
    };
    let expected_app_len = download.parser.upgrade_image_len().unwrap_or(0);
    if written_len != expected_app_len || download.writer.received_len() != expected_app_len {
        println!(
            "OTA: image length mismatch: written={} received={} header={}",
            written_len,
            download.writer.received_len(),
            expected_app_len
        );
        return FinishOutcome::Abort("image length mismatch");
    }

    if let Err(error) = ota_flash.validate_image(download.target_slot, written_len) {
        println!("OTA: image validation failed: {error:?}");
        let tsn = *next_tsn;
        *next_tsn = next_tsn.wrapping_add(1);
        let frame = encode_upgrade_end_request(tsn, OTA_STATUS_INVALID_IMAGE, download.file_version);
        let _ = send_ota(stack, &frame).await;
        return FinishOutcome::Abort("invalid ESP image");
    }

    println!(
        "OTA: image v{} downloaded and validated ({} bytes), sending upgrade end",
        download.file_version, written_len
    );
    let tsn = *next_tsn;
    *next_tsn = next_tsn.wrapping_add(1);
    let frame = encode_upgrade_end_request(tsn, OTA_STATUS_SUCCESS, download.file_version);
    let _ = send_ota(stack, &frame).await;
    FinishOutcome::UpgradeEnd {
        tsn,
        target_slot: download.target_slot,
        file_version: download.file_version,
    }
}

#[embassy_executor::task]
pub async fn ota_task(stack: &'static Stack, ota: &'static OtaServer, shared_flash: SharedFlash) {
    stack.wait_until_joined().await;

    let mut ota_flash = OtaFlash::new(shared_flash);
    let mut phase = Phase::Idle {
        next_query_ms: now_ms(),
    };
    let mut next_tsn: u8 = 1;

    loop {
        Timer::after_millis(LOOP_INTERVAL_MS).await;
        let now = now_ms();
        let image_notify = ota.take_image_notify();

        if image_notify
            && !matches!(phase, Phase::Downloading(_) | Phase::WaitingUpgradeEnd { .. })
        {
            println!("OTA: image notify received");
            phase = Phase::Idle {
                next_query_ms: now,
            };
        }

        match &mut phase {
            Phase::Idle { next_query_ms } => {
                let _ = ota.take_query_response();
                let _ = ota.take_block_response();
                let _ = ota.take_upgrade_end_response();
                if now >= *next_query_ms {
                    let tsn = next_tsn;
                    next_tsn = next_tsn.wrapping_add(1);
                    let frame = encode_query_next_image_request_version(tsn, OTA_FILE_VERSION);
                    if send_ota(stack, &frame).await {
                        phase = Phase::WaitingQuery {
                            tsn,
                            sent_ms: now,
                        };
                    } else {
                        *next_query_ms = now + 5_000;
                    }
                }
            }
            Phase::WaitingQuery { tsn, sent_ms } => {
                if let Some((response_tsn, response)) = ota.take_query_response() {
                    if response_tsn != *tsn {
                        continue;
                    }
                    if valid_query_response(&response) {
                        let target_slot = ota_flash.next_target_slot();
                        let writer = match ota_flash.image_writer(target_slot) {
                            Ok(writer) => writer,
                            Err(error) => {
                                println!("OTA: cannot open OTA slot {target_slot}: {error:?}");
                                phase = Phase::Idle {
                                    next_query_ms: now + QUERY_RETRY_MS,
                                };
                                continue;
                            }
                        };
                        println!(
                            "OTA: downloading file v{} ({} bytes) from v{} to ota_{}",
                            response.file_version,
                            response.image_size,
                            OTA_FILE_VERSION,
                            target_slot
                        );
                        crate::OTA_ACTIVE.store(true, Ordering::Relaxed);
                        ota.clear_block_response();
                        phase = Phase::Downloading(Download {
                            file_version: response.file_version,
                            total_size: response.image_size,
                            next_offset: 0,
                            page_end_offset: 0,
                            parser: OtaImageParser::new(
                                response.file_version,
                                Some(response.image_size),
                                OTA_SLOT_SIZE,
                            ),
                            writer,
                            target_slot,
                            request_tsn: 0,
                            request_sent_ms: 0,
                            request_pending: false,
                            last_log_ms: now,
                        });
                    } else if response.status == OTA_STATUS_NO_IMAGE_AVAILABLE {
                        println!("OTA: no image available");
                        phase = Phase::Idle {
                            next_query_ms: now + QUERY_RETRY_MS,
                        };
                    } else {
                        println!(
                            "OTA: query failed status={:#04x} version={} size={}",
                            response.status, response.file_version, response.image_size
                        );
                        phase = Phase::Idle {
                            next_query_ms: now + QUERY_RETRY_MS,
                        };
                    }
                } else if now.saturating_sub(*sent_ms) > QUERY_TIMEOUT_MS {
                    println!("OTA: query timeout");
                    phase = Phase::Idle {
                        next_query_ms: now + QUERY_RETRY_MS,
                    };
                }
            }
            Phase::Downloading(_) => {
                let action = {
                    let Phase::Downloading(download) = &mut phase else {
                        unreachable!()
                    };
                    let mut early = None;
                    while let Some(block) = ota.take_block_response() {
                        if block.tsn != download.request_tsn {
                            // Stale response from an earlier request/page.
                            continue;
                        }
                        if block.status == OTA_STATUS_WAIT_FOR_DATA {
                            println!("OTA: server asks to wait before next block");
                            continue;
                        }
                        if block.status != OTA_STATUS_SUCCESS {
                            println!("OTA: block response status {:#04x}", block.status);
                            early = Some(DownloadAction::Abort("block request failed"));
                            break;
                        }
                        if block.manufacturer_code != OTA_MANUFACTURER_CODE
                            || block.image_type != OTA_IMAGE_TYPE
                            || block.file_version != download.file_version
                        {
                            early = Some(DownloadAction::Abort("block metadata mismatch"));
                            break;
                        }
                        if block.file_offset < download.next_offset {
                            // Duplicate block from an earlier page attempt.
                            continue;
                        }
                        if block.file_offset > download.next_offset {
                            println!(
                                "OTA: missing block: got offset {} expected {}",
                                block.file_offset, download.next_offset
                            );
                            download.request_pending = false;
                            ota.clear_block_response();
                            break;
                        }

                        let data_len = block.data_len.min(OTA_MAX_BLOCK_DATA);
                        if data_len == 0 {
                            early = Some(DownloadAction::Abort("empty block"));
                            break;
                        }
                        let parser_done;
                        let mut flash_error = None;
                        {
                            let Download {
                                parser, writer, ..
                            } = &mut *download;
                            let mut sink = |chunk: &[u8]| -> Result<(), ()> {
                                match writer.append(chunk) {
                                    Ok(()) => Ok(()),
                                    Err(error) => {
                                        flash_error = Some(error);
                                        Err(())
                                    }
                                }
                            };
                            match parser.feed(block.file_offset, &block.data[..data_len], &mut sink) {
                                Ok(()) => {}
                                Err(error) => {
                                    println!("OTA: image parse error: {error:?}");
                                    early = Some(DownloadAction::Abort("image parse failed"));
                                    break;
                                }
                            }
                            if let Some(error) = flash_error {
                                println!("OTA: flash write error: {error:?}");
                                early = Some(DownloadAction::Abort("flash write failed"));
                                break;
                            }
                            parser_done = parser.is_done();
                        }
                        download.next_offset += data_len as u32;
                        download.request_sent_ms = now;

                        if parser_done {
                            let outcome = finish_download(
                                stack,
                                &mut ota_flash,
                                download,
                                &mut next_tsn,
                            )
                            .await;
                            early = Some(DownloadAction::Finish(outcome));
                            break;
                        }

                        if download.next_offset >= download.page_end_offset {
                            download.request_pending = false;
                            break;
                        }
                    }

                    if let Some(action) = early {
                        action
                    } else {
                        if now.saturating_sub(download.last_log_ms) >= PROGRESS_LOG_INTERVAL_MS {
                            download.last_log_ms = now;
                            let percent = (u64::from(download.next_offset) * 100
                                / u64::from(download.total_size.max(1)))
                                as u32;
                            println!(
                                "OTA: progress {}/{} bytes ({}%)",
                                download.next_offset, download.total_size, percent
                            );
                        }

                        if download.request_pending
                            && now.saturating_sub(download.request_sent_ms) >= BLOCK_TIMEOUT_MS
                        {
                            println!(
                                "OTA: page timeout at offset {}, retrying",
                                download.next_offset
                            );
                            download.request_pending = false;
                            ota.clear_block_response();
                        }

                        if !download.request_pending {
                            if download.next_offset >= download.total_size {
                                DownloadAction::Abort(
                                    "file ended before image parser completed",
                                )
                            } else {
                                let remaining = download.total_size - download.next_offset;
                                let page_size =
                                    remaining.min(u32::from(OTA_PAGE_SIZE)) as u16;
                                let tsn = next_tsn;
                                next_tsn = next_tsn.wrapping_add(1);
                                let frame = encode_image_page_request(
                                    tsn,
                                    download.next_offset,
                                    page_size,
                                    download.file_version,
                                );
                                ota.clear_block_response();
                                download.request_tsn = tsn;
                                download.request_pending = true;
                                download.page_end_offset =
                                    download.next_offset + u32::from(page_size);
                                let sent = send_ota(stack, &frame).await;
                                let sent_ms = now_ms();
                                download.request_sent_ms = if sent {
                                    sent_ms
                                } else {
                                    sent_ms.saturating_sub(
                                        BLOCK_TIMEOUT_MS.saturating_sub(250),
                                    )
                                };
                                DownloadAction::Idle
                            }
                        } else {
                            DownloadAction::Idle
                        }
                    }
                };

                match action {
                    DownloadAction::Idle => {}
                    DownloadAction::Abort(reason) => {
                        abort_download(ota, &mut phase, now, reason);
                    }
                    DownloadAction::Finish(outcome) => match outcome {
                        FinishOutcome::Abort(reason) => {
                            abort_download(ota, &mut phase, now, reason);
                        }
                        FinishOutcome::UpgradeEnd {
                            tsn,
                            target_slot,
                            file_version,
                        } => {
                            phase = Phase::WaitingUpgradeEnd {
                                tsn,
                                sent_ms: now,
                                target_slot,
                                file_version,
                            };
                        }
                    },
                }
            }
            Phase::WaitingUpgradeEnd {
                tsn,
                sent_ms,
                target_slot,
                file_version,
            } => {
                let response = ota.take_upgrade_end_response();
                if let Some((response_tsn, manufacturer, image_type, version)) = response {
                    if response_tsn == *tsn
                        && manufacturer == OTA_MANUFACTURER_CODE
                        && image_type == OTA_IMAGE_TYPE
                        && version == *file_version
                    {
                        println!(
                            "OTA: upgrade end response received; activating ota_{} (v{}) and rebooting",
                            target_slot, file_version
                        );
                        match ota_flash.activate_slot(*target_slot) {
                            Ok(()) => {
                                Timer::after_millis(100).await;
                                software_reset();
                            }
                            Err(error) => {
                                println!("OTA: activating OTA slot failed: {error:?}");
                                crate::OTA_ACTIVE.store(false, Ordering::Relaxed);
                                phase = Phase::Idle {
                                    next_query_ms: now + QUERY_RETRY_MS,
                                };
                                continue;
                            }
                        }
                    }
                } else if now.saturating_sub(*sent_ms) >= UPGRADE_END_TIMEOUT_MS {
                    println!(
                        "OTA: upgrade end response timeout; activating ota_{} (v{}) anyway",
                        target_slot, file_version
                    );
                    match ota_flash.activate_slot(*target_slot) {
                        Ok(()) => {
                            Timer::after_millis(100).await;
                            software_reset();
                        }
                        Err(error) => {
                            println!("OTA: activating OTA slot failed: {error:?}");
                            crate::OTA_ACTIVE.store(false, Ordering::Relaxed);
                            phase = Phase::Idle {
                                next_query_ms: now + QUERY_RETRY_MS,
                            };
                        }
                    }
                }
            }
        }
    }
}
