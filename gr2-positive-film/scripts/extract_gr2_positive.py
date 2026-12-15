#!/usr/bin/env python3
"""
Exact port of crates/grkit-core/src/gr2_looks.rs + native_look.rs + effects.rs
to extract GR II Positive Film from the official GR II v3.00 firmware zip/frm,
verifying all golden assertions and SHA-256 digests from
crates/grkit-core/tests/gr2_looks.rs.
"""
import hashlib
import json
import math
import struct
import sys
import zipfile
from pathlib import Path

FIRMWARE_FILE = "rg2_v003.frm"
VERSION = "3.00"
FIRMWARE_SHA256 = "3643850f2ae74ae967eb336794048f554caa1b11d05b8569824d5719f1838331"

EFFECT_ID = "gr2-positive-film"
GR4_EFFECT_ID = "gr2-positive-film-gr4"
NAME = "GR II Positive"

STANDARD_LOOK = [8116, 743, -667, 15, 8598, -421, -244, 542, 7894]
GR4_STANDARD_LOOK = [8736, 32, -576, 224, 8288, -320, -192, 448, 7936]

TARGETS = [
    (EFFECT_ID, STANDARD_LOOK),
    (GR4_EFFECT_ID, GR4_STANDARD_LOOK),
]

UNITY = b"UNITY FILE V1.10 / RICOH COMPANY"
SECTOR = 0x200
RESOURCE_PARTITION = b"b01firm6"
LIBRARY_PATH = b"A:/isp/IQ.bin"

COLOR_MATRICES = (8, 24, 11)
HUE_SETS = (9, 424, 6)
TONE_CURVES = (11, 5 * 1024, 30)
STANDARD = (0, 0, 0)
POSITIVE = (1, 1, 15)

BANKS = 12
LEVELS = 5
FULL_WEIGHT = [
    0, 0xFFF, 0xFFF, 0xFFF, 0xFFF, 0xFFF, 0xFFF, 0xFFF, 0xFFF,
    0, 1024, 1024, 1024, 1024, 0, 0, 0, 0, 164, 655, 4095,
]


def rust_round(x: float) -> int:
    """Rust f64::round(): round half away from zero."""
    return math.floor(x + 0.5) if x >= 0.0 else math.ceil(x - 0.5)


def read_firmware_file(path: Path) -> bytes:
    data = path.read_bytes()
    if not data.startswith(b"PK"):
        return data
    with zipfile.ZipFile(path, "r") as zf:
        for info in zf.infolist():
            name = info.filename.rsplit("/", 1)[-1]
            if name.lower() == FIRMWARE_FILE.lower():
                return zf.read(info)
    raise ValueError(f"ZIP file has no {FIRMWARE_FILE}")


def be32(b: bytes, at: int) -> int:
    return struct.unpack_from(">I", b, at)[0]


def be16(b: bytes, at: int) -> int:
    return struct.unpack_from(">H", b, at)[0]


def i16s(b: bytes, at: int, n: int) -> list[int]:
    return list(struct.unpack_from(f">{n}h", b, at))


def partition(file: bytes, name: bytes) -> bytes:
    assert file.startswith(UNITY) and be32(file, 0x20) == len(file), "Unexpected UNITY container"
    count = be32(file, 0x24)
    for i in range(count):
        entry = 0x40 + 0x40 * i
        label = file[entry + 8 : entry + 0x14].split(b"\x00", 1)[0]
        if label == name:
            start = be32(file, entry) * SECTOR
            size = be32(file, entry + 4)
            return file[start : start + size]
    raise ValueError("GR II firmware has no resource disk")


def decrypt(part: bytes, start: int, size: int) -> bytes:
    assert start % 4 == 0, "Unaligned firmware read"
    chunk = part[start : start + size]
    out = bytearray()
    for k in range(0, len(chunk), 4):
        word = chunk[k : k + 4]
        n = (start + k) // SECTOR
        key = (~((0x41C64E6D * n + 0x071969ED) & 0xFFFFFFFF)) & 0xFFFFFFFF
        padded = word + b"\x00" * (4 - len(word))
        plain = struct.pack(">I", struct.unpack(">I", padded)[0] ^ key)
        out.extend(plain[: len(word)])
    return bytes(out)


def extract_library(file: bytes) -> bytes:
    part = partition(file, RESOURCE_PARTITION)
    header = decrypt(part, 0, SECTOR)
    disk_size = be32(header, 0x164)
    assert be32(header, 0x168) == len(part) and disk_size + SECTOR == len(part)
    directory = be32(decrypt(part, SECTOR, 4), 0)
    assert directory < disk_size
    entries = decrypt(part, SECTOR + directory, disk_size - directory)
    for off in range(0, len(entries) - 0x3F, 0x40):
        entry = entries[off : off + 0x40]
        label = entry[:32].split(b"\x00", 1)[0]
        if not label:
            break
        if label == LIBRARY_PATH:
            offset = be32(entry, 32)
            size = be32(entry, 36)
            assert offset + size <= disk_size
            return decrypt(part, SECTOR + offset, size)
    raise ValueError("GR II firmware has no parameter library")


class Library:
    def __init__(self, data: bytes):
        assert data.startswith(b"0200") and data[0x10:0x14] == b"M6ME"
        assert be32(data, 4) == len(data)
        start = be32(data, 8)
        assert start + be32(data, 0x1C) == len(data)
        tables = [be32(data, 0x24 + 4 * k) for k in range(26)]
        tables.append(len(data))
        assert be32(data, 0x8C) == 0 and tables[0] == start
        assert all(tables[i] <= tables[i + 1] for i in range(len(tables) - 1))
        self.bytes = data
        self.tables = tables
        for table, size, count in [COLOR_MATRICES, HUE_SETS, TONE_CURVES]:
            assert self.tables[table + 1] - self.tables[table] == size * count

    def record(self, spec: tuple[int, int, int], index: int) -> bytes:
        table, size, _ = spec
        at = self.tables[table] + index * size
        return self.bytes[at : at + size]

    def color_matrix(self, index: int) -> list[int]:
        rec = self.record(COLOR_MATRICES, index)
        mat = i16s(rec, 4, 9)
        assert list(rec[:4]) == [77, 150, 29, 1] and be16(rec, 22) == 0
        for r in range(3):
            assert sum(mat[r * 3 : r * 3 + 3]) == 256
        return mat

    def hue_set(self, index: int) -> dict:
        rec = self.record(HUE_SETS, index)
        assert i16s(rec, 0, 6) == [-43, -85, 128, 128, -107, -21]
        bounds = [be16(rec, 12 + 2 * k) for k in range(16)]
        selectors = list(rec[44:64])
        banks = []
        raw_banks = []
        for bank in range(BANKS):
            values = i16s(rec, 64 + 30 * bank, 15)
            assert all(v == 0 for v in values[9:])
            for r in range(3):
                assert sum(values[r * 3 : r * 3 + 3]) == 1024
            raw_banks.append(values[:9])
            banks.append([[values[r * 3 + c] / 1024.0 for c in range(3)] for r in range(3)])
        return {"bounds": bounds, "selectors": selectors, "banks": banks, "raw_banks": raw_banks}

    def tone_curve(self, index: int) -> list[int]:
        rec = self.record(TONE_CURVES, index)
        curve = list(rec[:1024])
        assert all(list(rec[c * 1024 : (c + 1) * 1024]) == curve for c in range(1, 4))
        assert curve[0] == 0 and curve[1023] == 255
        assert all(curve[i] <= curve[i + 1] for i in range(1023))
        return curve


def q8_rows(m: list[int]) -> list[list[float]]:
    return [[m[r * 3 + c] / 256.0 for c in range(3)] for r in range(3)]


def q13_rows(m: list[int]) -> list[list[float]]:
    return [[m[r * 3 + c] / 8192.0 for c in range(3)] for r in range(3)]


def to_q13(m: list[list[float]]) -> list[int]:
    out = []
    for r in range(3):
        for c in range(3):
            v = rust_round(m[r][c] * 8192.0)
            assert -32768 <= v <= 32767
            out.append(v)
    return out


def product(a: list[list[float]], b: list[list[float]]) -> list[list[float]]:
    return [[sum(a[r][k] * b[k][c] for k in range(3)) for c in range(3)] for r in range(3)]


def inverse(m: list[list[float]]) -> list[list[float]]:
    def cofactor(r: int, c: int) -> float:
        r1, r2 = (r + 1) % 3, (r + 2) % 3
        c1, c2 = (c + 1) % 3, (c + 2) % 3
        return m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]

    det = sum(m[0][c] * cofactor(0, c) for c in range(3))
    assert abs(det) > 1e-9
    return [[cofactor(c, r) / det for c in range(3)] for r in range(3)]


def sample(curve: list[int], x: float) -> float:
    j = min(math.floor(x), 1022)
    f = x - j
    return curve[j] * (1.0 - f) + curve[j + 1] * f


def invert(curve: list[int], y: float) -> float:
    first = next((i for i, v in enumerate(curve) if float(v) >= y), 1023)
    if float(curve[first]) == y:
        last = len(curve) - 1 - next(i for i, v in enumerate(reversed(curve)) if float(v) == y)
        return (first + last) / 2.0
    if first == 0:
        return 0.0
    a, b = float(curve[first - 1]), float(curve[first])
    return (first - 1) + (y - a) / (b - a)


def relative_curve(standard: list[int], look: list[int]) -> list[int]:
    out = []
    for i in range(256):
        y = float(i)
        v = sample(look, invert(standard, y)) / 255.0 * 16383.0
        out.append(max(0, min(16383, rust_round(v))))
    for i in range(1, 256):
        out[i] = max(out[i], out[i - 1])
    return out


def level_matrix(nl: dict, bank: int, level: int) -> list[int]:
    gain = nl["gains"][level]
    m = [0] * 9
    for r in range(3):
        s = 0
        for j in range(2):
            base = (nl["matrices"][bank][r * 2 + j] * gain + 512) >> 10
            fix = 0 if level == 0 else nl["corrections"][level - 1][bank][r * 2 + j]
            m[r * 3 + (r + 1 + j) % 3] = base + fix
            s += base + fix
        m[r * 4] = gain - s
    return m


def relative_look(standard: dict, positive: dict, relative: list[list[float]]) -> dict:
    assert standard["bounds"] == positive["bounds"] and standard["selectors"] == positive["selectors"]
    back = inverse(relative)
    levels = []
    for bank in range(BANKS):
        undo = product(inverse(standard["banks"][bank]), back)
        m = product(product(positive["banks"][bank], relative), undo)
        q10 = [rust_round(m[k // 3][k % 3] * 1024.0) for k in range(9)]
        for r in range(3):
            q10[r * 4] = 1024 - sum(q10[r * 3 + c] for c in range(3) if c != r)
        levels.append([q10[:] for _ in range(LEVELS)])

    # NativeLook::from_levels
    gains = [1024] * LEVELS
    matrices = []
    for bank in range(BANKS):
        m0 = levels[bank][0]
        off = []
        for r in range(3):
            for j in range(2):
                off.append(m0[r * 3 + (r + 1 + j) % 3])
        matrices.append(off)
    corrections = [[[0] * 6 for _ in range(BANKS)] for _ in range(LEVELS - 1)]
    nl = {
        "bounds": positive["bounds"],
        "selectors": positive["selectors"],
        "control": FULL_WEIGHT[:],
        "gains": gains,
        "matrices": matrices,
        "corrections": corrections,
    }
    # Compute corrections & verify round-trip
    for l in range(LEVELS - 1):
        for bank in range(BANKS):
            rounded = level_matrix(nl, bank, l + 1)
            for k in range(6):
                r, j = k // 2, k % 2
                src_v = levels[bank][l + 1][r * 3 + (r + 1 + j) % 3]
                rnd_v = rounded[r * 3 + (r + 1 + j) % 3]
                fix = src_v - rnd_v
                assert -128 <= fix <= 127
                nl["corrections"][l][bank][k] = fix
    for bank in range(BANKS):
        for l in range(LEVELS):
            assert level_matrix(nl, bank, l) == levels[bank][l]
    return nl


def main() -> None:
    fw_path = Path(sys.argv[1])
    out_dir = Path(sys.argv[2])

    fw_bytes = read_firmware_file(fw_path)
    fw_sha = hashlib.sha256(fw_bytes).hexdigest()
    assert fw_sha == FIRMWARE_SHA256, f"SHA-256 mismatch: {fw_sha}"
    print(f"Verified rg2_v003.frm SHA-256: {fw_sha}")

    lib_bytes = extract_library(fw_bytes)
    lib = Library(lib_bytes)

    std_matrix = lib.color_matrix(STANDARD[0])
    pos_matrix = lib.color_matrix(POSITIVE[0])
    std_hue = lib.hue_set(STANDARD[1])
    pos_hue = lib.hue_set(POSITIVE[1])
    std_curve = lib.tone_curve(STANDARD[2])
    pos_curve = lib.tone_curve(POSITIVE[2])

    source = q8_rows(pos_matrix)
    base = q8_rows(std_matrix)
    relative = product(source, inverse(base))
    curve = relative_curve(std_curve, pos_curve)
    nl = relative_look(std_hue, pos_hue, relative)

    # Verify against golden assertions in crates/grkit-core/tests/gr2_looks.rs!
    gr3_matrix = to_q13(product(relative, q13_rows(STANDARD_LOOK)))
    assert gr3_matrix == [7837, 2488, -2133, 502, 7995, -305, -121, 2507, 5806], f"Matrix mismatch: {gr3_matrix}"

    curve_sha = hashlib.sha256(b"".join(struct.pack("<H", v) for v in curve)).hexdigest()
    assert curve_sha == "aec9ccbcbd2d7f9cb25886ad8cf2e276af8666796320ce5e41a76e914488579a", f"Curve SHA mismatch: {curve_sha}"

    nl_sha = hashlib.sha256(
        b"".join(struct.pack("<i", v) for bank in range(12) for v in level_matrix(nl, bank, 0))
    ).hexdigest()
    assert nl_sha == "ed6d7ced3de9f7fc8ea09ab88da797799b857380a98484963031368839999fca", f"NativeLook SHA mismatch: {nl_sha}"

    print("ALL golden assertions from crates/grkit-core/tests/gr2_looks.rs PASSED!")
    print(f"  GR III matrix:  {gr3_matrix}")
    print(f"  Curve SHA-256:  {curve_sha}")
    print(f"  HueSet SHA-256: {nl_sha}")

    out_dir.mkdir(parents=True, exist_ok=True)
    for effect_id, std_look in TARGETS:
        matrix = to_q13(product(relative, q13_rows(std_look)))
        definition = {
            "attribution": {
                "origin": "native-look",
                "source": f"GR II {VERSION} firmware of the user",
            },
            "curves": [curve, curve, curve],
            "effect_id": effect_id,
            "flags": 0,
            "icon": {
                "brand": "RICOH",
                "name": "GR II",
                "number": "POSITIVE",
                "template": "cine",
            },
            "matrix": matrix,
            "name": NAME,
            "native_look": nl,
            "schema": "grkit-effect-v1",
        }
        target_dir = out_dir / effect_id
        target_dir.mkdir(parents=True, exist_ok=True)
        out_file = target_dir / "effect.json"
        out_file.write_text(json.dumps(definition, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        print(f"Wrote {out_file} ({out_file.stat().st_size} bytes)")

    # Also save raw extracted GR II Positive Film & Standard parameters for reference
    raw_file = out_dir / "gr2-positive-film-raw.json"
    raw_data = {
        "firmware": FIRMWARE_FILE,
        "version": VERSION,
        "firmware_sha256": fw_sha,
        "library_path": LIBRARY_PATH.decode("ascii"),
        "library_size": len(lib_bytes),
        "positive_film": {
            "color_matrix_q8": pos_matrix,
            "hue_set": {
                "bounds": pos_hue["bounds"],
                "selectors": pos_hue["selectors"],
                "banks_q10": pos_hue["raw_banks"],
            },
            "tone_curve_1024_to_8bit": pos_curve,
        },
        "standard": {
            "color_matrix_q8": std_matrix,
            "hue_set": {
                "bounds": std_hue["bounds"],
                "selectors": std_hue["selectors"],
                "banks_q10": std_hue["raw_banks"],
            },
            "tone_curve_1024_to_8bit": std_curve,
        },
    }
    raw_file.write_text(json.dumps(raw_data, indent=2) + "\n", encoding="utf-8")
    print(f"Wrote {raw_file} ({raw_file.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
