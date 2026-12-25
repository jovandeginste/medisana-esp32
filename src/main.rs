//! ESP32-H2 Zigbee firmware scaffold.
//!
//! Joins an open Zigbee network as an end device and reports the seconds since
//! boot every 10 seconds on the manufacturer-specific uptime cluster.

#![no_std]
#![no_main]

use core::ops::Range;

mod scale_ble;
mod ota_flash;
mod ota_task;
mod scale_store;
mod shared_flash;

use embassy_embedded_hal::adapter::BlockingAsync;
use embassy_time::Delay;
use embassy_time::Timer;
use esp_alloc as _;
use esp_backtrace as _;
use esp_hal::timer::timg::TimerGroup;
use esp_println::println;
use esp_radio::ble::controller::BleConnector;
use esp_radio::ieee802154::Ieee802154;
use esp_storage::FlashStorage;
use static_cell::StaticCell;

use medisana_bs_firmware::measurement::encode_measurement_payload;
use medisana_bs_firmware::ota::OtaServer;
use medisana_bs_firmware::ota::OTA_CLUSTER_ID;
use medisana_bs_firmware::ota::OTA_FILE_VERSION;
use medisana_bs_firmware::measurement::ScaleState;
use medisana_bs_firmware::measurement::MAX_PERSON_ID;
use medisana_bs_firmware::scale_cluster::encode_measurement_report;
use medisana_bs_firmware::scale_cluster::ScaleServer;
use medisana_bs_firmware::scale_cluster::SCALE_CLUSTER_ID;
use medisana_bs_firmware::uptime::UptimeReporter;
use medisana_bs_firmware::uptime::UPTIME_REPORT_INTERVAL_SECS;
use medisana_bs_firmware::uptime_cluster::encode_uptime_report;
use medisana_bs_firmware::uptime_cluster::UptimeServer;
use medisana_bs_firmware::uptime_cluster::UPTIME_CLUSTER_ID;
use medisana_bs_firmware::uptime_cluster::UPTIME_MANUFACTURER_CODE;

use zigbee::CurrentPowerMode;
use zigbee::CurrentPowerSourceLevel;
use zigbee::DeviceConfig;
use zigbee::LogicalType;
use zigbee::NetworkConfig;
use zigbee::PowerSource;
use zigbee::TimingConfig;
use zigbee::apl::descriptors::DeviceDescriptors;
use zigbee::apl::descriptors::node_descriptor::FrequencyBands;
use zigbee::apl::descriptors::node_descriptor::NodeDescriptor;
use zigbee::apl::descriptors::node_power_descriptor::NodePowerDescriptor;
use zigbee::apl::descriptors::node_power_descriptor::PowerSources;
use zigbee::apl::descriptors::simple_descriptor::ClusterList;
use zigbee::apl::descriptors::simple_descriptor::SimpleDescriptor;
use zigbee::aps::apsde::ApsdeSapConfirmStatus;
use zigbee::config::StackConfig;
use zigbee::nwk::nib::CapabilityInformation;
use zigbee::zdo::config::DiscoveryType;

use zigbee_cluster_library::clusters::general::basic;
use zigbee_cluster_library::clusters::general::basic::BasicServer;
use zigbee_cluster_library::clusters::general::identify;
use zigbee_cluster_library::clusters::general::identify::IdentifyServer;
use zigbee_cluster_library::profile;
use zigbee_cluster_library::sender::ZclSender;
use zigbee_cluster_library::sender::ZclUnicast;
use zigbee_cluster_library::server::UnsupportedClusterResponder;

use crate::ota_flash::OtaFlash;
use crate::ota_task::ota_task;
use crate::scale_store::ScaleStore;
use crate::shared_flash::SharedFlash;

use zigbee_mac::esp::EspMlme;
use zigbee_mac::esp::Ieee802154Driver;
use zigbee_types::IeeeAddress;
use zigbee_types::ShortAddress;

esp_bootloader_esp_idf::esp_app_desc!();

#[unsafe(no_mangle)]
extern "Rust" fn _esp_println_timestamp() -> u64 {
    esp_hal::time::Instant::now()
        .duration_since_epoch()
        .as_millis()
}

/// Flash region reserved for Zigbee persistence. It must not overlap the
/// bootloader, the firmware image, or the partition table, and needs two 4 KiB
/// erase sectors. This assumes a 4 MiB flash (ESP32-H2-DevKitM-1). Scale records
/// use the next two sectors (`scale_store::SCALE_FLASH_RANGE`).
const ZIGBEE_FLASH_RANGE: Range<u32> = 0x3f_0000..0x3f_4000;

/// Wildcard extended PAN ID: steer onto any open Zigbee network.
const EXTENDED_PAN_ID: u64 = 0;

/// Scan duration exponent (beacon order).
const SCAN_DURATION: u8 = 1;

/// Channels scanned when joining (Zigbee2MQTT's channel).
const CHANNELS: Range<u8> = 11..12;

/// Endpoint exposing the uptime cluster.
const UPTIME_ENDPOINT: u8 = 1;

/// Coordinator endpoint for reports.
const COORDINATOR_ENDPOINT: u8 = 1;

/// Mains-powered end device: allocate an address, mains powered, receiver on
/// when idle (the radio is shared with BLE by the hardware coexistence).
const CAPABILITY: u8 = 0x8c;

/// Clusters served on [`UPTIME_ENDPOINT`].
static INPUT_CLUSTERS: [u16; 4] = [
    basic::CLUSTER_ID,
    identify::CLUSTER_ID,
    UPTIME_CLUSTER_ID,
    SCALE_CLUSTER_ID,
];
static OUTPUT_CLUSTERS: [u16; 1] = [OTA_CLUSTER_ID];
// Clusters with a request handler, including the OTA client's inbound
// response commands.
static SERVED_CLUSTERS: [u16; 5] = [
    basic::CLUSTER_ID,
    identify::CLUSTER_ID,
    UPTIME_CLUSTER_ID,
    SCALE_CLUSTER_ID,
    OTA_CLUSTER_ID,
];

/// Endpoints advertised to the network for service discovery.
static ENDPOINTS: [SimpleDescriptor; 1] = [SimpleDescriptor {
    endpoint: UPTIME_ENDPOINT,
    profile_id: profile::HOME_AUTOMATION,
    // Home Automation "Simple Sensor" device id.
    device_id: 0x000C,
    device_version: 1,
    input_clusters: ClusterList::new(&INPUT_CLUSTERS),
    output_clusters: ClusterList::new(&OUTPUT_CLUSTERS),
}];

static BASIC: BasicServer = BasicServer {
    zcl_version: 8,
    application_version: OTA_FILE_VERSION as u8,
    stack_version: 0,
    hw_version: 1,
    manufacturer_name: "medisana-bs",
    model_identifier: "medisana-bs-rust-h2",
    // Mains-powered via USB.
    power_source: 0x01,
};

static IDENTIFY: IdentifyServer = IdentifyServer::new();
static UPTIME: UptimeServer = UptimeServer::new();
static SCALE: ScaleServer = ScaleServer::new();
static OTA: OtaServer = OtaServer::new();

type ZigbeeFlash = zigbee::storage::FlashStorage<BlockingAsync<SharedFlash>>;

type Handler = (
    (BasicServer<'static>, &'static IdentifyServer),
    (&'static UptimeServer, &'static ScaleServer),
    (&'static OtaServer, UnsupportedClusterResponder<'static>),
);

type Stack = zigbee::Stack<'static, Ieee802154Driver<'static>, Delay, Handler, ZigbeeFlash>;

static STACK: StaticCell<Stack> = StaticCell::new();

static FLASH: StaticCell<spin::Mutex<FlashStorage<'static>>> = StaticCell::new();

/// Set while an OTA image is downloading so the BLE scanner yields the radio.
pub(crate) static OTA_ACTIVE: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn stack_config() -> StackConfig<'static> {
    StackConfig::new(
        NetworkConfig {
            extended_pan_id: IeeeAddress(EXTENDED_PAN_ID),
            channels: CHANNELS,
            scan_duration: SCAN_DURATION,
        },
        DeviceConfig {
            logical_type: LogicalType::EndDevice,
            capability_information: CapabilityInformation(CAPABILITY),
            discovery_type: DiscoveryType::default(),
            tc_link_key_exchange: true,
        },
        TimingConfig {
            poll_interval_ms: 500,
            ..TimingConfig::default()
        },
        DeviceDescriptors {
            node: NodeDescriptor {
                // logical_type and mac_capabilities come from DeviceConfig
                // bit 3: 2400 MHz band.
                frequency_bands: FrequencyBands(0x08),
                manufacturer_code: UPTIME_MANUFACTURER_CODE.0,
                maximum_buffer_size: 80,
                maximum_incoming_transfer_size: 128,
                maximum_outgoing_transfer_size: 128,
                ..NodeDescriptor::default()
            },
            power: NodePowerDescriptor {
                current_power_mode: CurrentPowerMode::Stimulated,
                available_power_sources: PowerSources::new(&[PowerSource::ConstantMainPower]),
                current_power_source: PowerSource::ConstantMainPower,
                current_power_source_level: CurrentPowerSourceLevel::Full,
            },
            endpoints: &ENDPOINTS,
        },
    )
}

/// Drives the Zigbee stack: commissioning, ZDO/ZCL replies, parent polling and
/// persistence.
#[embassy_executor::task]
async fn stack_task(stack: &'static Stack) {
    loop {
        let outcome = stack.run().await;
        // A short radio glitch can end the run loop; keep the network state
        // and try again rather than forgetting the network.
        println!("Zigbee stack stopped ({outcome:?}), retrying in 5s");
        Timer::after_secs(5).await;
    }
}

#[embassy_executor::task]
async fn identify_task() {
    loop {
        Timer::after_secs(1).await;
        if IDENTIFY.is_identifying() {
            println!("Identifying ({}s remaining)", IDENTIFY.tick(1));
        }
    }
}

/// Reports uptime every 10 seconds and forwards scale measurements. The last
/// stored measurement of every person is also re-reported once per hour.
#[embassy_executor::task]
async fn report_task(stack: &'static Stack) {
    stack.wait_until_joined().await;
    println!("Joined Zigbee network; reporting uptime every {UPTIME_REPORT_INTERVAL_SECS}s");

    let mut uptime_reporter = UptimeReporter::every_10_seconds();
    let mut measurement_sequence: u8 = 0;
    let mut uptime_sequence: u8 = 0;
    let mut last_time_sync_generation: usize = 0;
    let mut last_measurement_refresh_seconds = esp_hal::time::Instant::now()
        .duration_since_epoch()
        .as_secs() as u32;

    loop {
        Timer::after_secs(1).await;

        let now_seconds = esp_hal::time::Instant::now()
            .duration_since_epoch()
            .as_secs() as u32;

        if now_seconds.wrapping_sub(last_measurement_refresh_seconds) >= 3600 {
            last_measurement_refresh_seconds = now_seconds;
            let queued = SCALE.requeue_measurements();
            println!("Measurements: queued {queued} stored person record(s) for hourly refresh");
        }

        let time_sync_generation = SCALE.time_sync_generation();
        if time_sync_generation != last_time_sync_generation {
            last_time_sync_generation = time_sync_generation;
            SCALE.latch_time_sync(time_sync_generation, now_seconds);
            println!("Zigbee: scale clock base set to {}", SCALE.time_sync());
        }

        if let Some((person, version, payload)) = SCALE.pending_measurement() {
            measurement_sequence = measurement_sequence.wrapping_add(1);
            let frame = encode_measurement_report(measurement_sequence, &payload);
            let result = stack
                .device()
                .send_zcl_unicast(
                    ZclUnicast {
                        dst_short: ShortAddress::COORDINATOR.0,
                        src_endpoint: UPTIME_ENDPOINT,
                        dst_endpoint: COORDINATOR_ENDPOINT,
                        profile_id: profile::HOME_AUTOMATION,
                        cluster_id: SCALE_CLUSTER_ID,
                    },
                    &frame,
                    &mut Delay,
                )
                .await;

            match result {
                Ok(confirm) if confirm.status == ApsdeSapConfirmStatus::Success => {
                    SCALE.mark_measurement_reported(person, version);
                    println!(
                        "Reported measurement: person={person} seq={measurement_sequence}"
                    );
                }
                Ok(confirm) => println!(
                    "Measurement report failed: {:?}, retrying",
                    confirm.status
                ),
                Err(error) => println!(
                    "Measurement report encode error: {error:?}, retrying"
                ),
            }
        }

        let Some(uptime_seconds) = uptime_reporter.poll(now_seconds) else {
            continue;
        };

        UPTIME.set_uptime_seconds(uptime_seconds);
        uptime_sequence = uptime_sequence.wrapping_add(1);

        let frame = encode_uptime_report(uptime_sequence, uptime_seconds);
        let result = stack
            .device()
            .send_zcl_unicast(
                ZclUnicast {
                    dst_short: ShortAddress::COORDINATOR.0,
                    src_endpoint: UPTIME_ENDPOINT,
                    dst_endpoint: COORDINATOR_ENDPOINT,
                    profile_id: profile::HOME_AUTOMATION,
                    cluster_id: UPTIME_CLUSTER_ID,
                },
                &frame,
                &mut Delay,
            )
            .await;

        match result {
            Ok(confirm) if confirm.status == ApsdeSapConfirmStatus::Success => {
                println!("Reported uptime: {uptime_seconds}s (seq={uptime_sequence})");
            }
            Ok(confirm) => println!("Uptime report failed: {:?}", confirm.status),
            Err(error) => println!("Uptime report encode error: {error:?}"),
        }
    }
}

#[esp_rtos::main]
async fn main(spawner: embassy_executor::Spawner) -> ! {
    esp_println::logger::init_logger_from_env();

    let peripherals = esp_hal::init(esp_hal::Config::default());
    let timg0 = TimerGroup::new(peripherals.TIMG0);
    esp_rtos::start(timg0.timer0);

    esp_alloc::heap_allocator!(size: 80 * 1024);

    let flash = FLASH.init(spin::Mutex::new(FlashStorage::new(peripherals.FLASH)));
    let shared_flash = SharedFlash::new(flash);
    let mut ota_flash = OtaFlash::new(shared_flash);
    println!("Firmware: OTA file version {OTA_FILE_VERSION}");
    match ota_flash.confirm_booted_image() {
        Ok((Some(slot), true)) => {
            println!("OTA: running from ota_{slot}; marked image valid");
        }
        Ok((Some(slot), false)) => println!("OTA: running from ota_{slot}"),
        Ok((None, _)) => println!("OTA: running from factory image"),
        Err(error) => println!("OTA: boot image confirmation failed: {error:?}"),
    }
    let storage = zigbee::storage::FlashStorage::new(
        BlockingAsync::new(shared_flash),
        ZIGBEE_FLASH_RANGE,
    )
    .await;

    let mut scale_store = ScaleStore::new(shared_flash);
    let scale_state = match scale_store.load() {
        Some(state) => {
            println!("NVRAM: restored scale records");
            state
        }
        None => {
            println!("NVRAM: no stored scale records");
            ScaleState::new()
        }
    };
    let mut restored_count = 0;
    for person in 1..=MAX_PERSON_ID as u8 {
        if let Some(measurement) = scale_state.latest(person) {
            println!(
                "NVRAM: restored person={} weight_cg={} timestamp={}",
                person, measurement.weight_cg, measurement.timestamp
            );
            SCALE.publish_measurement(&encode_measurement_payload(&measurement));
            restored_count += 1;
        }
    }
    if restored_count > 0 {
        println!("NVRAM: queued {restored_count} restored measurement(s) for reporting");
    }

    let config = stack_config();
    let ieee802154 = Ieee802154::new(peripherals.IEEE802154).expect("init 802.15.4 radio");
    // The default ED CCA threshold (-60 dBm) is easily exceeded by 2.4 GHz
    // noise near a PC, causing transmissions to be dropped as channel busy.
    // On a mains-powered device on a shared Zigbee network, be more permissive
    // and let MAC retries handle collisions.
    let radio_config = esp_radio::ieee802154::Config {
        cca_threshold: -100,
        ..Default::default()
    };
    let mac = EspMlme::new(Ieee802154Driver::new(ieee802154, radio_config));
    println!("Device IEEE address: {:#018x}", mac.ieee_address().0);

    let ble_connector = BleConnector::new(peripherals.BT, Default::default()).expect("init BLE radio");
    let ble_controller = scale_ble::new_controller(ble_connector);

    let handler = (
        (BASIC, &IDENTIFY),
        (&UPTIME, &SCALE),
        (&OTA, UnsupportedClusterResponder::new(&SERVED_CLUSTERS)),
    );
    let stack: &'static Stack = STACK.init(zigbee::Stack::new(mac, Delay, config, handler, storage));

    spawner.spawn(stack_task(stack).expect("spawn stack_task"));
    spawner.spawn(identify_task().expect("spawn identify_task"));
    spawner.spawn(report_task(stack).expect("spawn report_task"));
    spawner.spawn(ota_task(stack, &OTA, shared_flash).expect("spawn ota_task"));

    // Let Zigbee commissioning finish before starting BLE scanning: scanning
    // while an end device is joining is the least stable coexistence case.
    stack.wait_until_joined().await;
    println!("Zigbee joined; starting BLE scale scan");
    Timer::after_secs(1).await;
    scale_ble::run(ble_controller, &SCALE, scale_state, scale_store).await;
}
