//! BLE central that talks the Medisana BS410 protocol and publishes merged
//! measurements to the Zigbee cluster server.

use core::sync::atomic::Ordering;

use embassy_futures::join::join;
use embassy_futures::select::select;
use embassy_futures::select::Either;
use embassy_time::with_timeout;
use embassy_time::Duration;
use embassy_time::Timer;
use esp_hal::time::Instant;
use esp_println::println;
use esp_radio::ble::controller::BleConnector;
use medisana_bs_firmware::measurement::encode_measurement_payload;
use medisana_bs_firmware::measurement::ScaleState;
use medisana_bs_firmware::scale_cluster::ScaleServer;
use medisana_bs_firmware::scale_protocol::decode_metric;
use medisana_bs_firmware::scale_protocol::encode_time_command;
use trouble_host::prelude::*;

use crate::config_cluster::ConfigServer;
use crate::scale_store::ScaleStore;

/// Number of HCI command slots for the external controller.
const HCI_COMMAND_SLOTS: usize = 20;

/// Controller type used by the BLE task.
pub type BleController = ExternalController<BleConnector<'static>, HCI_COMMAND_SLOTS>;

/// Wrap the ESP radio connector in Trouble's external HCI controller.
pub fn new_controller(connector: BleConnector<'static>) -> BleController {
    ExternalController::new(connector)
}

/// Max simultaneous BLE connections.
const CONNECTIONS_MAX: usize = 1;

/// L2CAP channels (signal + ATT + spare).
const L2CAP_CHANNELS_MAX: usize = 3;

/// Max services GATT discovery remembers.
const MAX_SERVICES: usize = 8;

/// Scale service and characteristic UUIDs.
const SCALE_SERVICE_UUID: u16 = 0x78B2;
const PERSON_UUID: u16 = 0x8A82;
const WEIGHT_UUID: u16 = 0x8A21;
const BODY_UUID: u16 = 0x8A22;
const COMMAND_UUID: u16 = 0x8A81;

/// Build the BLE public address from the configured display-order bytes
/// (for example F4:B8:5E:C7:3A:7E becomes the controller's little-endian form).
fn target_address(scale_address: [u8; 6]) -> Address {
    let address = [
        scale_address[5],
        scale_address[4],
        scale_address[3],
        scale_address[2],
        scale_address[1],
        scale_address[0],
    ];
    Address::new(AddrKind::PUBLIC, BdAddr::new(address))
}

/// How long to listen for scale notifications per connection.
const SUBSCRIBE_TIME: Duration = Duration::from_secs(30);

/// Timeout for connecting to the scale (covers several scan windows at the
/// maximum configured 10 s interval).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Drive the BLE host and the scale polling loop forever.
pub async fn run(
    controller: BleController,
    scale: &'static ScaleServer,
    config_server: &'static ConfigServer,
    initial_state: ScaleState,
    mut store: ScaleStore,
) -> ! {
    let mut resources: HostResources<
        BleController,
        DefaultPacketPool,
        CONNECTIONS_MAX,
        L2CAP_CHANNELS_MAX,
    > = HostResources::new();
    let stack = trouble_host::new(controller, &mut resources).build();
    let mut runner = stack.runner();
    let mut central = stack.central();

    let _ = join(runner.run(), async {
        let mut state = initial_state;

        loop {
            if crate::OTA_ACTIVE.load(Ordering::Relaxed) {
                println!("BLE: scale scanning paused for OTA");
                while crate::OTA_ACTIVE.load(Ordering::Relaxed) {
                    Timer::after_millis(200).await;
                }
                println!("BLE: scale scanning resumed");
            }

            let cfg = config_server.config();
            let target = target_address(cfg.scale_address);
            let filter = [target];
            println!(
                "BLE: scanning for scale {} ({:?}) every {}ms/{}ms...",
                target, target.kind, cfg.ble_scan_interval_ms, cfg.ble_scan_window_ms
            );

            let connect_config = ConnectConfig {
                connect_params: RequestedConnParams::default(),
                scan_config: ScanConfig {
                    // Passive low-duty scan: BLE and 802.15.4 share the radio
                    // on ESP32-H2 and active scanning starves Zigbee reports.
                    active: false,
                    filter_accept_list: &filter,
                    interval: Duration::from_millis(u64::from(cfg.ble_scan_interval_ms)),
                    window: Duration::from_millis(u64::from(cfg.ble_scan_window_ms)),
                    ..Default::default()
                },
            };

            let scan = with_timeout(CONNECT_TIMEOUT, central.connect(&connect_config));
            let ota_started = async {
                while !crate::OTA_ACTIVE.load(Ordering::Relaxed) {
                    Timer::after_millis(100).await;
                }
            };
            let connection = match select(scan, ota_started).await {
                Either::First(Ok(Ok(conn))) => conn,
                Either::First(Ok(Err(error))) => {
                    println!("BLE: connect failed: {:?}", error);
                    Timer::after_secs(2).await;
                    continue;
                }
                Either::First(Err(_)) => {
                    println!("BLE: scale not found in scan window");
                    Timer::after_secs(2).await;
                    continue;
                }
                Either::Second(()) => {
                    println!("BLE: scale scan interrupted for OTA");
                    continue;
                }
            };

            println!("BLE: connected to scale {}", connection.peer_address());
            handle_connection(&stack, &connection, scale, &mut state, &mut store).await;
            Timer::after_secs(1).await;
        }
    })
    .await;

    loop {
        Timer::after_secs(1).await;
    }
}

async fn handle_connection(
    stack: &trouble_host::Stack<'_, BleController, DefaultPacketPool>,
    connection: &Connection<'_, DefaultPacketPool>,
    scale: &'static ScaleServer,
    state: &mut ScaleState,
    store: &mut ScaleStore,
) {
    let client = match GattClient::<BleController, DefaultPacketPool, MAX_SERVICES>::new(
        stack, connection,
    )
    .await
    {
        Ok(client) => client,
        Err(error) => {
            println!("BLE: GATT init failed: {:?}", error);
            return;
        }
    };

    let outcome = select(client.task(), async {
        let services = match client
            .services_by_uuid(&Uuid::new_short(SCALE_SERVICE_UUID))
            .await
        {
            Ok(services) => services,
            Err(error) => {
                println!("BLE: service discovery failed: {:?}", error);
                return;
            }
        };

        let Some(service) = services.first().cloned() else {
            println!("BLE: scale service 0x{:04x} not found", SCALE_SERVICE_UUID);
            return;
        };
        println!("BLE: found scale service");

        let person = match client
            .characteristic_by_uuid::<[u8]>(&service, &Uuid::new_short(PERSON_UUID))
            .await
        {
            Ok(characteristic) => characteristic,
            Err(error) => {
                println!("BLE: person characteristic missing: {:?}", error);
                return;
            }
        };
        let weight = match client
            .characteristic_by_uuid::<[u8]>(&service, &Uuid::new_short(WEIGHT_UUID))
            .await
        {
            Ok(characteristic) => characteristic,
            Err(error) => {
                println!("BLE: weight characteristic missing: {:?}", error);
                return;
            }
        };
        let body = match client
            .characteristic_by_uuid::<[u8]>(&service, &Uuid::new_short(BODY_UUID))
            .await
        {
            Ok(characteristic) => characteristic,
            Err(error) => {
                println!("BLE: body characteristic missing: {:?}", error);
                return;
            }
        };
        let command = match client
            .characteristic_by_uuid::<[u8]>(&service, &Uuid::new_short(COMMAND_UUID))
            .await
        {
            Ok(characteristic) => characteristic,
            Err(error) => {
                println!("BLE: command characteristic missing: {:?}", error);
                return;
            }
        };

        let mut notifications = match client.listen_all() {
            Ok(listener) => listener,
            Err(error) => {
                println!("BLE: notification listener failed: {:?}", error);
                return;
            }
        };

        for (name, characteristic) in [
            ("person", &person),
            ("weight", &weight),
            ("body", &body),
        ] {
            let Some(cccd_handle) = characteristic.cccd_handle else {
                println!("BLE: {} characteristic has no CCCD", name);
                return;
            };
            let cccd = if use_indication(characteristic) {
                [0x02, 0x00]
            } else {
                [0x01, 0x00]
            };
            if let Err(error) = client.write_handle(cccd_handle, &cccd).await {
                println!("BLE: subscribe {} failed: {:?}", name, error);
                return;
            }
        }
        println!("BLE: subscribed to scale characteristics");

        let time_payload = {
            let mut time_payload = None;
            for _ in 0..40 {
                let uptime_secs = Instant::now().duration_since_epoch().as_secs() as u32;
                if let Some(unix_time) = scale.unix_time(uptime_secs) {
                    println!(
                        "BLE: writing scale time unix={} payload={:02X?}",
                        unix_time,
                        encode_time_command(unix_time)
                    );
                    time_payload = Some(encode_time_command(unix_time));
                    break;
                }
                Timer::after_millis(250).await;
            }
            let Some(time_payload) = time_payload else {
                println!("BLE: no coordinator wall clock, dropping scale connection");
                return;
            };
            time_payload
        };

        let write_result = if command.props.any(&[CharacteristicProp::Write]) {
            client.write_characteristic(&command, &time_payload).await
        } else {
            client
                .write_characteristic_without_response(&command, &time_payload)
                .await
        };
        if let Err(error) = write_result {
            println!("BLE: writing scale time failed: {:?}", error);
            return;
        }
        println!("BLE: scale time written, waiting for measurements");

        let _ = with_timeout(SUBSCRIBE_TIME, async {
            loop {
                let notification = notifications.next().await;
                if notification.is_indication() {
                    let _ = client.confirm_indication().await;
                }

                let handle = notification.handle();
                let data = notification.as_ref();
                let metric = match decode_metric(
                    data,
                    medisana_bs_firmware::scale_protocol::TIME_OFFSET_SECS,
                ) {
                    Ok(metric) => metric,
                    Err(error) => {
                        println!("BLE: decode {:?} failed: {:02X?}", error, data);
                        continue;
                    }
                };

                if let Some(update) = state.apply(metric) {
                    if let Err(error) = store.save(state) {
                        println!("NVRAM: saving scale records failed: {error:?}");
                    }
                    let payload = encode_measurement_payload(&update);
                    scale.publish_measurement(&payload);
                    println!(
                        "BLE: update person={} flags={:#04x} ts={} weight_cg={} bmi_c={} kcal={} fat_t={} water_t={} muscle_t={} bone_t={} (handle={:#06x})",
                        update.person,
                        update.flags,
                        update.timestamp,
                        update.weight_cg,
                        update.bmi_hundredths,
                        update.kcal,
                        update.fat_tenths,
                        update.tbw_tenths,
                        update.muscle_tenths,
                        update.bone_tenths,
                        handle,
                    );
                }
            }
        })
        .await;
        println!("BLE: measurement window ended");
    })
    .await;

    match outcome {
        Either::First(Ok(())) => {}
        Either::First(Err(error)) => println!("BLE: GATT task ended: {:?}", error),
        Either::Second(()) => {}
    }
}

fn use_indication(characteristic: &Characteristic<[u8]>) -> bool {
    !characteristic.props.any(&[CharacteristicProp::Notify])
        && characteristic.props.any(&[CharacteristicProp::Indicate])
}
