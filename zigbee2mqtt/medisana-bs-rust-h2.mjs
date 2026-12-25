// Zigbee2MQTT external converter for the pure-Rust ESP32-H2 firmware.
//
// Place this file in Zigbee2MQTT's `external_converters` directory and enable
// `advanced.enable_external_js` (required since Zigbee2MQTT 2.11).
//
// Keep these values in sync with src/scale_cluster.rs and src/config_cluster.rs.

import {Zcl} from 'zigbee-herdsman';
import * as m from 'zigbee-herdsman-converters/lib/modernExtend';
import * as exposesLib from 'zigbee-herdsman-converters/lib/exposes';

const MANUFACTURER_CODE = 0x1234;
const SCALE_CLUSTER = 'medisanaScale';
const CONFIG_CLUSTER = 'medisanaConfig';

// Default names used for the person expose labels; the live names are stored
// on the device, read over the config cluster and editable from Z2M.
const DEFAULT_PERSON_NAMES = ['Person 1', 'Person 2', 'Person 3', 'Person 4', 'Person 5', 'Person 6', 'Person 7', 'Person 8'];
const MAX_PERSON_ID = 8;
const MAX_PERSON_NAME_BYTES = 24;
const MEASUREMENT_PAYLOAD_LEN = 24;
const MEASUREMENT_FORMAT_VERSION = 1;
const FLAG_WEIGHT = 0x01;
const FLAG_BODY = 0x02;

function personLabel(person) {
    return DEFAULT_PERSON_NAMES[person - 1] ?? `Person ${person}`;
}

function formatScaleAddress(bytes) {
    return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join(':').toUpperCase();
}

function parseScaleAddress(value) {
    if (typeof value !== 'string') return undefined;
    const parts = value.trim().split(/[:-]/);
    if (parts.length !== 6) return undefined;
    const bytes = [];
    for (const part of parts) {
        if (!/^[0-9a-fA-F]{2}$/.test(part)) return undefined;
        bytes.push(parseInt(part, 16));
    }
    if (bytes.every((byte) => byte === 0) || bytes.every((byte) => byte === 0xff)) return undefined;
    return bytes;
}

function buildMeasurementExposes() {
    const list = [];

    for (let person = 1; person <= MAX_PERSON_ID; person++) {
        const prefix = `person_${person}`;
        const label = personLabel(person);
        const state = exposesLib.access.STATE;

        list.push(
            exposesLib.presets
                .text(`${prefix}_name`, exposesLib.access.STATE_SET)
                .withLabel(`${label} name`)
                .withDescription(`Scale person ${person} name`)
                .withHomeAssistant({icon: 'mdi:card-account-details-outline'})
                .withCategory('config'),
        );
        list.push(
            exposesLib.presets
                .text(`${prefix}_timestamp`, state)
                .withLabel(`${label} last measurement`)
                .withDescription(`Last measurement timestamp for ${label}`)
                .withHomeAssistant({
                    deviceClass: 'timestamp',
                    name: `${label} last measurement`,
                    icon: 'mdi:calendar-clock-outline',
                }),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_weight`, state)
                .withLabel(`${label} weight`)
                .withDescription(`Weight for ${label}`)
                .withUnit('kg')
                .withHomeAssistant({
                    deviceClass: 'weight',
                    name: `${label} weight`,
                    icon: 'mdi:scale-bathroom',
                })
                .withValueMin(0)
                .withValueMax(655.35)
                .withValueStep(0.01),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_calories`, state)
                .withLabel(`${label} calories`)
                .withDescription(`Calories for ${label}`)
                .withUnit('kcal')
                .withHomeAssistant({icon: 'mdi:fire'}),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_fat`, state)
                .withLabel(`${label} fat`)
                .withDescription(`Body fat percentage for ${label}`)
                .withUnit('%')
                .withValueStep(0.1)
                .withHomeAssistant({icon: 'mdi:tape-measure'}),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_water`, state)
                .withLabel(`${label} water`)
                .withDescription(`Body water percentage for ${label}`)
                .withUnit('%')
                .withValueStep(0.1)
                .withHomeAssistant({icon: 'mdi:water-opacity'}),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_muscle`, state)
                .withLabel(`${label} muscle`)
                .withDescription(`Muscle percentage for ${label}`)
                .withUnit('%')
                .withValueStep(0.1)
                .withHomeAssistant({icon: 'mdi:weight-lifter'}),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_bone`, state)
                .withLabel(`${label} bone`)
                .withDescription(`Bone mass for ${label}`)
                .withUnit('kg')
                .withHomeAssistant({
                    deviceClass: 'weight',
                    name: `${label} bone`,
                    icon: 'mdi:bone',
                })
                .withValueStep(0.1),
        );
        list.push(
            exposesLib.presets
                .numeric(`${prefix}_bmi`, state)
                .withLabel(`${label} BMI`)
                .withDescription(`BMI for ${label}`)
                .withValueStep(0.01)
                .withHomeAssistant({icon: 'mdi:calculator-variant-outline'}),
        );
    }

    return list;
}

function buildConfigExposes() {
    return [
        exposesLib.presets
            .text('scale_address', exposesLib.access.STATE_SET)
            .withLabel('Scale BLE address')
            .withDescription('Public BLE address of the Medisana BS410 scale (for example F4:B8:5E:C7:3A:7E)')
            .withCategory('config'),
        exposesLib.presets
            .numeric('ble_scan_interval_ms', exposesLib.access.STATE_SET)
            .withLabel('BLE scan interval')
            .withDescription('Passive BLE scan interval in milliseconds')
            .withUnit('ms')
            .withValueMin(10)
            .withValueMax(10000)
            .withValueStep(1)
            .withCategory('config'),
        exposesLib.presets
            .numeric('ble_scan_window_ms', exposesLib.access.STATE_SET)
            .withLabel('BLE scan window')
            .withDescription('Passive BLE scan window in milliseconds (3-10000)')
            .withUnit('ms')
            .withValueMin(3)
            .withValueMax(10000)
            .withValueStep(1)
            .withCategory('config'),
        exposesLib.presets
            .numeric('rereport_interval_s', exposesLib.access.STATE_SET)
            .withLabel('Measurement refresh interval')
            .withDescription('Periodic re-report interval for stored measurements in seconds (0 disables it)')
            .withUnit('s')
            .withValueMin(0)
            .withValueMax(86400)
            .withValueStep(1)
            .withCategory('config'),
    ];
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
        const result = {};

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

const configFromZigbee = {
    cluster: CONFIG_CLUSTER,
    type: ['attributeReport', 'readResponse'],
    convert: (model, msg) => {
        const data = msg.data;
        const result = {};

        if ('scaleAddress' in data) {
            const raw = data.scaleAddress;
            const buf = Buffer.isBuffer(raw) ? raw : Buffer.from(raw);
            if (buf.length === 6) result.scale_address = formatScaleAddress(buf);
        }
        if ('bleScanIntervalMs' in data) result.ble_scan_interval_ms = Number(data.bleScanIntervalMs);
        if ('bleScanWindowMs' in data) result.ble_scan_window_ms = Number(data.bleScanWindowMs);
        if ('rereportIntervalS' in data) result.rereport_interval_s = Number(data.rereportIntervalS);

        for (let person = 1; person <= MAX_PERSON_ID; person++) {
            const attribute = `person${person}Name`;
            if (attribute in data) {
                const raw = data[attribute];
                result[`person_${person}_name`] = Buffer.isBuffer(raw) ? raw.toString('utf8') : String(raw);
            }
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

const CONFIG_READ_BATCHES = [
    ['scaleAddress', 'bleScanIntervalMs', 'bleScanWindowMs', 'rereportIntervalS'],
    ['person1Name', 'person2Name'],
    ['person3Name', 'person4Name'],
    ['person5Name', 'person6Name'],
    ['person7Name', 'person8Name'],
];

async function readConfig(device) {
    const endpoint = device?.getEndpoint?.(1);
    if (!endpoint) return;
    for (const attributes of CONFIG_READ_BATCHES) {
        for (let attempt = 1; attempt <= 2; attempt++) {
            try {
                await endpoint.read(CONFIG_CLUSTER, attributes, {
                    manufacturerCode: MANUFACTURER_CODE,
                    timeout: 5000,
                });
                break;
            } catch (error) {
                if (attempt === 2) {
                    console.debug?.(`medisana-bs-rust-h2: config read failed: ${error}`);
                }
            }
        }
    }
}

const configAndClockExtend = {
    isModernExtend: true,
    configure: [syncClock, readConfig],
    onEvent: [
        async (event) => {
            // Re-sync the clock and read the live config on every announce
            // (join/rejoin/boot) and once after Z2M starts.
            if (event.type === 'deviceAnnounce' || event.type === 'start') {
                const device = event.data?.device;
                await syncClock(device);
                await readConfig(device);
            }
        },
    ],
};

const CONFIG_NUMERIC_KEYS = {
    ble_scan_interval_ms: {attribute: 'bleScanIntervalMs', min: 10, max: 10000},
    ble_scan_window_ms: {attribute: 'bleScanWindowMs', min: 3, max: 10000},
    rereport_interval_s: {attribute: 'rereportIntervalS', min: 0, max: 86400},
};

const PERSON_NAME_KEYS = Array.from({length: MAX_PERSON_ID}, (_, index) => `person_${index + 1}_name`);

const toZigbee = [
    {
        key: ['scale_address'],
        convertSet: async (entity, key, value, meta) => {
            const address = parseScaleAddress(value);
            if (!address) throw new Error(`Invalid scale address '${value}', expected F4:B8:5E:C7:3A:7E`);
            await entity.write(
                CONFIG_CLUSTER,
                {scaleAddress: Buffer.from(address)},
                {manufacturerCode: MANUFACTURER_CODE, timeout: 5000},
            );
            return {state: {scale_address: formatScaleAddress(address)}};
        },
    },
    {
        key: Object.keys(CONFIG_NUMERIC_KEYS),
        convertSet: async (entity, key, value, meta) => {
            const spec = CONFIG_NUMERIC_KEYS[key];
            const numeric = Number(value);
            if (!Number.isInteger(numeric) || numeric < spec.min || numeric > spec.max) {
                throw new Error(`Invalid ${key}: expected integer ${spec.min}..${spec.max}`);
            }
            await entity.write(
                CONFIG_CLUSTER,
                {[spec.attribute]: numeric},
                {manufacturerCode: MANUFACTURER_CODE, timeout: 5000},
            );
            return {state: {[key]: numeric}};
        },
    },
    {
        key: PERSON_NAME_KEYS,
        convertSet: async (entity, key, value, meta) => {
            const match = /^person_(\d)_name$/.exec(key);
            if (!match) throw new Error(`Invalid person name key '${key}'`);
            const person = Number(match[1]);
            const name = String(value);
            if (Buffer.byteLength(name, 'utf8') > MAX_PERSON_NAME_BYTES) {
                throw new Error(`Person name must be at most ${MAX_PERSON_NAME_BYTES} UTF-8 bytes`);
            }
            await entity.write(
                CONFIG_CLUSTER,
                {[`person${person}Name`]: name},
                {manufacturerCode: MANUFACTURER_CODE, timeout: 5000},
            );
            return {state: {[key]: name}};
        },
    },
];

export default {
    zigbeeModel: ['medisana-bs-rust-h2'],
    model: 'medisana-bs-rust-h2',
    vendor: 'Medisana',
    description: 'Zigbee scale bridge (ESP32-H2 Rust firmware)',
    ota: true,
    extend: [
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
        m.deviceAddCustomCluster(CONFIG_CLUSTER, {
            name: CONFIG_CLUSTER,
            ID: 0xfc02,
            manufacturerCode: MANUFACTURER_CODE,
            attributes: {
                scaleAddress: {
                    name: 'scaleAddress',
                    ID: 0x0000,
                    type: Zcl.DataType.OCTET_STR,
                    write: true,
                },
                bleScanIntervalMs: {
                    name: 'bleScanIntervalMs',
                    ID: 0x0001,
                    type: Zcl.DataType.UINT16,
                    write: true,
                },
                bleScanWindowMs: {
                    name: 'bleScanWindowMs',
                    ID: 0x0002,
                    type: Zcl.DataType.UINT16,
                    write: true,
                },
                rereportIntervalS: {
                    name: 'rereportIntervalS',
                    ID: 0x0003,
                    type: Zcl.DataType.UINT32,
                    write: true,
                },
                ...Object.fromEntries(
                    Array.from({length: MAX_PERSON_ID}, (_, index) => [
                        `person${index + 1}Name`,
                        {
                            name: `person${index + 1}Name`,
                            ID: 0x0010 + index,
                            type: Zcl.DataType.CHAR_STR,
                            write: true,
                        },
                    ]),
                ),
            },
            commands: {},
            commandsResponse: {},
        }),
        configAndClockExtend,
    ],
    exposes: buildMeasurementExposes().concat(buildConfigExposes()),
    fromZigbee: [measurementFromZigbee, configFromZigbee],
    toZigbee,
};
