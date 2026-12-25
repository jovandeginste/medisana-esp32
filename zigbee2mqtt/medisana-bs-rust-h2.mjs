// Zigbee2MQTT external converter for the pure-Rust ESP32-H2 firmware.
//
// Place this file in Zigbee2MQTT's `external_converters` directory and enable
// `advanced.enable_external_js` (required since Zigbee2MQTT 2.11).
//
// Keep these values in sync with firmware-rs/src/main.rs,
// firmware-rs/src/uptime_cluster.rs and firmware-rs/src/scale_cluster.rs.

import {Zcl} from 'zigbee-herdsman';
import * as m from 'zigbee-herdsman-converters/lib/modernExtend';
import * as exposesLib from 'zigbee-herdsman-converters/lib/exposes';

const MANUFACTURER_CODE = 0x1234;
const UPTIME_CLUSTER = 'medisanaUptime';
const SCALE_CLUSTER = 'medisanaScale';

// The names used for each scale person ID (1..8). Change these to match the
// people configured on your scale.
const PERSON_NAMES = ['Person 1', 'Person 2', 'Person 3', 'Person 4', 'Person 5', 'Person 6', 'Person 7', 'Person 8'];
const MAX_PERSON_ID = 8;
const MEASUREMENT_PAYLOAD_LEN = 24;
const MEASUREMENT_FORMAT_VERSION = 1;
const FLAG_WEIGHT = 0x01;
const FLAG_BODY = 0x02;

function personLabel(person) {
    return PERSON_NAMES[person - 1] ?? `Person ${person}`;
}

function buildMeasurementExposes() {
    const list = [];

    for (let person = 1; person <= MAX_PERSON_ID; person++) {
        const prefix = `person_${person}`;
        const label = personLabel(person);
        const state = exposesLib.access.STATE;

        list.push(
            exposesLib.presets
                .text(`${prefix}_name`, state)
                .withLabel(`${label} name`)
                .withDescription(`Scale person ${person} name`),
        );
        list.push(
            exposesLib.presets
                .text(`${prefix}_timestamp`, state)
                .withLabel(`${label} last measurement`)
                .withDescription(`Last measurement timestamp for ${label}`)
                .withHomeAssistant({deviceClass: 'timestamp', name: `${label} last measurement`}),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_weight`, state)
                .withLabel(`${label} weight`)
                .withDescription(`Weight for ${label}`)
                .withUnit('kg')
                .withHomeAssistant({deviceClass: 'weight', name: `${label} weight`})
                .withValueMin(0)
                .withValueMax(655.35)
                .withValueStep(0.01),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_calories`, state)
                .withLabel(`${label} calories`)
                .withDescription(`Calories for ${label}`)
                .withUnit('kcal'),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_fat`, state)
                .withLabel(`${label} fat`)
                .withDescription(`Body fat percentage for ${label}`)
                .withUnit('%')
                .withValueStep(0.1),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_water`, state)
                .withLabel(`${label} water`)
                .withDescription(`Body water percentage for ${label}`)
                .withUnit('%')
                .withValueStep(0.1),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_muscle`, state)
                .withLabel(`${label} muscle`)
                .withDescription(`Muscle percentage for ${label}`)
                .withUnit('%')
                .withValueStep(0.1),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_bone`, state)
                .withLabel(`${label} bone`)
                .withDescription(`Bone mass for ${label}`)
                .withUnit('kg')
                .withHomeAssistant({deviceClass: 'weight', name: `${label} bone`})
                .withValueStep(0.1),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_bmi`, state)
                .withLabel(`${label} BMI`)
                .withDescription(`BMI for ${label}`)
                .withValueStep(0.01),
        );
    }

    return list;
}

const measurementFromZigbee = {
    cluster: SCALE_CLUSTER,
    type: ['attributeReport', 'readResponse'],
    convert: (model, msg) => {
        if (!('latestMeasurement' in msg.data)) return;
        const raw = msg.data.latestMeasurement;
        const buf = Buffer.isBuffer(raw) ? raw : Buffer.from(raw);
        if (buf.length < MEASUREMENT_PAYLOAD_LEN || buf[0] !== MEASUREMENT_FORMAT_VERSION) {
            return;
        }

        const person = buf[1];
        if (person < 1 || person > MAX_PERSON_ID) return;

        const flags = buf[2];
        const timestamp = buf.readUInt32LE(4);
        const weightCg = buf.readUInt16LE(8);
        const kcal = buf.readUInt16LE(10);
        const fatTenths = buf.readUInt16LE(12);
        const tbwTenths = buf.readUInt16LE(14);
        const muscleTenths = buf.readUInt16LE(16);
        const boneTenths = buf.readUInt16LE(18);
        const bmiHundredths = buf.readUInt16LE(20);

        const prefix = `person_${person}`;
        const result = {
            [`${prefix}_name`]: personLabel(person),
        };

        if (timestamp > 0) {
            result[`${prefix}_timestamp`] = new Date(timestamp * 1000).toISOString();
        }

        if (flags & FLAG_WEIGHT) {
            result[`${prefix}_weight`] = weightCg / 100;
            if (bmiHundredths > 0) {
                result[`${prefix}_bmi`] = bmiHundredths / 100;
            }
        }

        if (flags & FLAG_BODY) {
            result[`${prefix}_calories`] = kcal;
            result[`${prefix}_fat`] = fatTenths / 10;
            result[`${prefix}_water`] = tbwTenths / 10;
            result[`${prefix}_muscle`] = muscleTenths / 10;
            result[`${prefix}_bone`] = boneTenths / 10;
        }

        return result;
    },
};

// Write the current wall clock to the firmware during configure and whenever
// the device announces itself, so it can set the BS410's own clock over BLE
// before reading measurements (the ESP32-H2 has no battery-backed clock).
async function syncClock(device) {
    const endpoint = device?.getEndpoint?.(1);
    if (!endpoint) return;
    for (let attempt = 1; attempt <= 2; attempt++) {
        try {
            await endpoint.write(
                SCALE_CLUSTER,
                {unixTime: Math.floor(Date.now() / 1000)},
                {
                    manufacturerCode: MANUFACTURER_CODE,
                    timeout: 3000,
                    // We only need the write to arrive; the firmware still
                    // sends a Write Attributes Response, but don't wait 10s
                    // if that response is lost during a rejoin.
                    disableResponse: true,
                },
            );
            return;
        } catch (error) {
            if (attempt === 2) {
                // The device may be offline or still finishing its join; the
                // next announce or manual configure will retry.
                console.debug?.(`medisana-bs-rust-h2: time sync write failed: ${error}`);
            } else {
                await new Promise((resolve) => setTimeout(resolve, 1000));
            }
        }
    }
}

const timeSyncExtend = {
    isModernExtend: true,
    configure: [syncClock],
    onEvent: [
        async (event) => {
            // The H2 has no battery-backed clock: re-sync on every announce
            // (join/rejoin/boot) and once after Z2M starts.
            if (event.type === 'deviceAnnounce' || event.type === 'start') {
                await syncClock(event.data?.device);
            }
        },
    ],
};

export default {
    zigbeeModel: ['medisana-bs-rust-h2'],
    model: 'medisana-bs-rust-h2',
    vendor: 'Medisana',
    description: 'Zigbee scale bridge (ESP32-H2 Rust firmware)',
    ota: true,
    extend: [
        m.deviceAddCustomCluster(UPTIME_CLUSTER, {
            name: UPTIME_CLUSTER,
            ID: 0xfc00,
            manufacturerCode: MANUFACTURER_CODE,
            attributes: {
                uptimeSeconds: {
                    name: 'uptimeSeconds',
                    ID: 0x0000,
                    type: Zcl.DataType.UINT32,
                },
            },
            commands: {},
            commandsResponse: {},
        }),
        m.deviceAddCustomCluster(SCALE_CLUSTER, {
            name: SCALE_CLUSTER,
            ID: 0xfc01,
            manufacturerCode: MANUFACTURER_CODE,
            attributes: {
                latestMeasurement: {
                    name: 'latestMeasurement',
                    ID: 0x0000,
                    type: Zcl.DataType.OCTET_STR,
                },
                unixTime: {
                    name: 'unixTime',
                    ID: 0x0001,
                    type: Zcl.DataType.UINT32,
                    write: true,
                },
            },
            commands: {},
            commandsResponse: {},
        }),
        m.numeric({
            name: 'uptime',
            label: 'Uptime',
            description: 'Seconds since boot',
            cluster: UPTIME_CLUSTER,
            attribute: 'uptimeSeconds',
            unit: 's',
            entityCategory: 'diagnostic',
            homeassistant: {deviceClass: 'duration', name: 'Uptime'},
            access: 'STATE',
            // The firmware reports on its own every 10 seconds and does not
            // accept Configure Reporting, so do not configure reporting here.
            reporting: false,
            zigbeeCommandOptions: {manufacturerCode: MANUFACTURER_CODE},
            valueMin: 0,
            valueMax: 0xffffffff,
            valueStep: 1,
        }),
        timeSyncExtend,
    ],
    exposes: buildMeasurementExposes(),
    fromZigbee: [measurementFromZigbee],
};
