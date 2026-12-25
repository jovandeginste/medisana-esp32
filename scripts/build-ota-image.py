#!/usr/bin/env python3
"""Build a Zigbee OTA (.zigbee) image for the Medisana ESP32-H2 firmware.

The ESP-IDF application image is extracted from an `espflash save-image`
merged image and wrapped in a standard Zigbee OTA file with manufacturer code
0x1234 and image type 0x0001.
"""

import argparse
import csv
import hashlib
import json
import os
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

OTA_MAGIC = 0x0BEEF11E
OTA_HEADER_VERSION = 0x0100
OTA_HEADER_LENGTH = 56
ZIGBEE_PRO_2007_STACK_VERSION = 0x0002
MANUFACTURER_CODE = 0x1234
IMAGE_TYPE = 0x0001
HEADER_STRING = b"medisana-bs-rust-h2"


def parse_partitions(path: Path) -> dict[str, tuple[int, int]]:
    partitions = {}
    with path.open(newline="") as f:
        for row in csv.reader(f):
            if not row or row[0].lstrip().startswith("#"):
                continue
            name = row[0].strip()
            offset = int(row[3].strip(), 0)
            size = int(row[4].strip(), 0)
            partitions[name] = (offset, size)
    return partitions


def build_app_image(espflash: str, elf: Path, partitions: Path, tmpdir: Path) -> bytes:
    merged = tmpdir / "merged.bin"
    cmd = [
        espflash,
        "save-image",
        "--chip",
        "esp32h2",
        "--flash-size",
        "4mb",
        "--merge",
        "--partition-table",
        str(partitions),
        "--skip-padding",
        str(elf),
        str(merged),
    ]
    subprocess.run(cmd, check=True)
    factory_offset, _ = parse_partitions(partitions)["factory"]
    data = merged.read_bytes()
    if len(data) <= factory_offset:
        raise RuntimeError("merged image does not contain the factory app")
    app = data[factory_offset:]
    if app[0] != 0xE9:
        raise RuntimeError(f"expect ESP app image at {factory_offset:#x}, got {app[:8].hex()}")
    return app


def validate_app_image(app: bytes) -> None:
    segments = app[1]
    if segments == 0 or segments > 16 or app[23] == 0:
        raise RuntimeError("ESP image is missing a validation hash")
    pos = 24
    for _ in range(segments):
        _, length = struct.unpack_from("<II", app, pos)
        pos += 8 + length
    padded = (pos + 1 + 15) & ~15
    total = padded + 32
    if total != len(app):
        raise RuntimeError(f"unexpected app image size: {len(app)} vs {total}")
    digest = hashlib.sha256(app[:padded]).digest()
    if digest != app[padded:total]:
        raise RuntimeError("ESP image validation hash mismatch")


def make_ota_file(version: int, app: bytes) -> bytes:
    total_size = OTA_HEADER_LENGTH + 6 + len(app)
    header = bytearray(OTA_HEADER_LENGTH)
    struct.pack_into("<I", header, 0, OTA_MAGIC)
    struct.pack_into("<H", header, 4, OTA_HEADER_VERSION)
    struct.pack_into("<H", header, 6, OTA_HEADER_LENGTH)
    struct.pack_into("<H", header, 8, 0)  # header field control
    struct.pack_into("<H", header, 10, MANUFACTURER_CODE)
    struct.pack_into("<H", header, 12, IMAGE_TYPE)
    struct.pack_into("<I", header, 14, version)
    struct.pack_into("<H", header, 18, ZIGBEE_PRO_2007_STACK_VERSION)
    header[20 : 20 + len(HEADER_STRING)] = HEADER_STRING
    struct.pack_into("<I", header, 52, total_size)
    element = struct.pack("<HI", 0, len(app))
    return bytes(header) + element + app


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--elf", required=True, type=Path, help="firmware ELF")
    parser.add_argument("--version", required=True, type=int, help="OTA file version (u32)")
    parser.add_argument("--output", required=True, type=Path, help="output .zigbee file")
    parser.add_argument(
        "--partitions",
        type=Path,
        default=Path(__file__).resolve().parent.parent / "partitions.csv",
        help="partitions.csv (default: repository partitions.csv)",
    )
    parser.add_argument(
        "--espflash",
        default=os.environ.get("ESPFLASH", "espflash"),
        help="espflash executable (default: $ESPFLASH or espflash)",
    )
    parser.add_argument("--index", type=Path, help="optional Zigbee2MQTT local OTA index JSON")
    args = parser.parse_args()

    if not 0 < args.version <= 0xFFFFFFFF:
        parser.error("--version must be a non-zero u32")

    partitions = parse_partitions(args.partitions)
    ota_size = partitions["ota_0"][1]

    with tempfile.TemporaryDirectory(prefix="medisana-ota-") as tmp:
        app = build_app_image(args.espflash, args.elf, args.partitions, Path(tmp))
    validate_app_image(app)
    if len(app) > ota_size:
        raise RuntimeError(f"app image {len(app)} exceeds OTA partition size {ota_size}")

    ota_file = make_ota_file(args.version, app)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(ota_file)

    if args.index:
        index = [
            {
                "fileName": args.output.name,
                "fileVersion": args.version,
                "url": f"ota/{args.output.name}",
                "imageType": IMAGE_TYPE,
                "manufacturerCode": MANUFACTURER_CODE,
                "modelId": "medisana-bs-rust-h2",
            }
        ]
        args.index.parent.mkdir(parents=True, exist_ok=True)
        args.index.write_text(json.dumps(index, indent=2) + "\n")

    print(
        f"wrote {args.output}: version {args.version}, app {len(app)} bytes, "
        f"OTA file {len(ota_file)} bytes"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
