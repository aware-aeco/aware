#!/usr/bin/env python3
"""Reject dynamic MSVC CRT dependencies in Windows PE executables and DLLs."""

import argparse
from pathlib import Path
import re
import struct
import sys


IMPORT = 1
DELAY_IMPORT = 13
CRT_DLL = re.compile(rb"(?:vcruntime140.*|msvcp140.*|api-ms-win-crt-.*)\.dll", re.I)


def imported_dlls(data):
    """Yield names from the ordinary and delay-load PE import directories."""
    if data[:2] != b"MZ":
        raise ValueError("missing DOS signature")
    pe, = struct.unpack_from("<I", data, 0x3C)
    if data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("missing PE signature")
    section_count, = struct.unpack_from("<H", data, pe + 6)
    optional_size, = struct.unpack_from("<H", data, pe + 20)
    optional = pe + 24
    sections = optional + optional_size
    if sections + 40 * section_count > len(data):
        raise ValueError("truncated PE headers")
    magic, = struct.unpack_from("<H", data, optional)
    if magic == 0x10B:  # PE32
        directory_offset, image_base_offset, image_base_format = 96, 28, "<I"
    elif magic == 0x20B:  # PE32+
        directory_offset, image_base_offset, image_base_format = 112, 24, "<Q"
    else:
        raise ValueError(f"unknown PE optional header magic {magic:#x}")
    if optional_size < directory_offset:
        raise ValueError("truncated PE optional header")
    image_base, = struct.unpack_from(image_base_format, data, optional + image_base_offset)
    headers_size, = struct.unpack_from("<I", data, optional + 60)
    directories = optional + directory_offset
    directory_count, = struct.unpack_from("<I", data, directories - 4)
    if directories + 8 * directory_count > sections:
        raise ValueError("truncated PE data directories")

    # Map only file-backed bytes. A section's zero-filled virtual tail has no
    # bytes to read, and a DLL name must terminate inside its mapped range.
    mappings = [(0, 0, headers_size)]
    for section in range(sections, sections + 40 * section_count, 40):
        rva, raw_size, raw_offset = struct.unpack_from("<III", data, section + 12)
        mappings.append((rva, raw_offset, raw_size))

    def file_range(rva, size):
        for start_rva, raw_offset, raw_size in mappings:
            relative = rva - start_rva
            start = raw_offset + relative
            end = min(raw_offset + raw_size, len(data))
            if 0 <= relative and start + size <= end:
                return start, end
        raise ValueError(f"unmapped PE RVA {rva:#x}")

    for index, layout, name_field in (
        (IMPORT, struct.Struct("<5I"), 3),
        (DELAY_IMPORT, struct.Struct("<8I"), 1),
    ):
        if index >= directory_count:
            continue
        rva, size = struct.unpack_from("<II", data, directories + 8 * index)
        if rva == size == 0:
            continue
        if not rva or size < layout.size:
            raise ValueError(f"invalid PE import directory {index}")
        start, _ = file_range(rva, size)
        for offset in range(start, start + size - layout.size + 1, layout.size):
            descriptor = layout.unpack_from(data, offset)
            if not any(descriptor):  # The last descriptor is all zeros.
                break
            name_rva = descriptor[name_field]
            if index == DELAY_IMPORT and not descriptor[0] & 1:
                name_rva -= image_base  # Legacy descriptors store VAs.
            if name_rva <= 0:
                raise ValueError("missing import DLL name RVA")
            name_start, name_end = file_range(name_rva, 1)
            terminator = data.find(b"\0", name_start, name_end)
            if terminator <= name_start:
                raise ValueError("empty or unterminated import DLL name")
            yield data[name_start:terminator]
        else:
            raise ValueError(f"unterminated PE import directory {index}")


def forbidden_imports(data):
    return sorted({
        name.decode("ascii") for name in imported_dlls(data) if CRT_DLL.fullmatch(name)
    })


def sample_pe(import_name, delay_name=None, *, legacy_delay=False):
    """Synthesize a PE with one file-backed section for the checker controls."""
    pe = 0x80
    optional = pe + 24
    optional_size = 224 if legacy_delay else 240
    directories = optional + optional_size - 16 * 8
    image_base = 0x400000
    raw, rva = 0x200, 0x1000
    data = bytearray(0x400)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, pe)
    machine = 0x14C if legacy_delay else 0x8664
    struct.pack_into("<4sHHIIIHH", data, pe, b"PE\0\0", machine, 1, 0, 0, 0, optional_size, 2)
    if legacy_delay:  # Older delay descriptors used 32-bit virtual addresses.
        struct.pack_into("<H", data, optional, 0x10B)
        struct.pack_into("<I", data, optional + 28, image_base)
    else:
        struct.pack_into("<H", data, optional, 0x20B)
        struct.pack_into("<Q", data, optional + 24, image_base)
    struct.pack_into("<I", data, optional + 60, raw)
    struct.pack_into("<I", data, directories - 4, 16)
    struct.pack_into("<8sIIII", data, optional + optional_size, b".rdata", 0x200, rva, 0x200, raw)
    if import_name is not None:
        struct.pack_into("<II", data, directories + 8 * IMPORT, rva, 40)
        struct.pack_into("<I", data, raw + 12, rva + 0x100)
        data[raw + 0x100:raw + 0x101 + len(import_name)] = import_name + b"\0"
    if delay_name is not None:
        struct.pack_into("<II", data, directories + 8 * DELAY_IMPORT, rva + 0x40, 64)
        name_address = rva + 0x140 + (image_base if legacy_delay else 0)
        struct.pack_into("<II", data, raw + 0x40, int(not legacy_delay), name_address)
        data[raw + 0x140:raw + 0x141 + len(delay_name)] = delay_name + b"\0"
    return data


def check_controls():
    if forbidden_imports(sample_pe(b"VCRUNTIME140.dll")) != ["VCRUNTIME140.dll"]:
        raise ValueError("control failed to reject VCRUNTIME140.dll")
    delayed = b"api-ms-win-crt-runtime-l1-1-0.dll"
    if forbidden_imports(sample_pe(b"KERNEL32.dll", delayed)) != [delayed.decode("ascii")]:
        raise ValueError("control failed to reject a delay-loaded CRT DLL")
    if forbidden_imports(sample_pe(b"KERNEL32.dll", b"USER32.dll")):
        raise ValueError("control rejected a PE with only allowed imports")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="+")
    args = parser.parse_args(argv)
    try:
        check_controls()
    except (ValueError, struct.error) as error:
        print(f"CRT import controls failed: {error}", file=sys.stderr)
        return 1
    print("CRT import controls passed.")

    failed = False
    for path in args.binaries:
        try:
            imports = forbidden_imports(path.read_bytes())
        except (OSError, ValueError, struct.error) as error:
            print(f"{path}: could not check PE imports: {error}", file=sys.stderr)
            failed = True
            continue
        for name in imports:
            print(f"{path}: forbidden CRT import {name}", file=sys.stderr)
            failed = True
        if not imports:
            print(f"{path}: no forbidden CRT imports.")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
