#!/usr/bin/env python3
r"""Compare two private capture directories from the headless examples.

    python3 scripts/headless_diff.py before after [--writes after/watch.log]

Run the same pad script twice, changing OUT between runs. Capture flags:
  NES: --hash-log "$OUT/nes.hash" --png-every 30 "$OUT" --ram-dump-every 30 "$OUT"
  MD:  --state-hash-every 1 --hash-every 30 --png-every 30 "$OUT" \
       --ram-at 60 "$OUT/md.ram" > "$OUT/md.log"
For NES writers, add --read-watch 0000-07ff or --watch 0050 and redirect
stdout to "$OUT/watch.log".
Use stdout, not the register-only --trace file. Grouped counts are diagnostic;
--watch records changes, --read-watch includes same-value writes and bank hints.

Frames count completed frames (NES hash/watch label + 1). Regions are inclusive.
Exit 0: sampled data match, 1: different or missing samples, 2: invalid input.
"""

import argparse
from collections import Counter
from pathlib import Path
import re
import struct
import zlib


def insert(samples, frame, value):
    if frame < 1 or frame in samples:
        raise ValueError(f"invalid or duplicate completed frame {frame}")
    samples[frame] = value


def capture(root):
    data = {kind: {} for kind in ('state', 'crc32', 'RAM', 'PNG')}
    for path in root.iterdir():
        if m := re.fullmatch(r'frame_(\d+)\.png', path.name):
            insert(data['PNG'], int(m[1]), path)
        elif m := re.fullmatch(r'ram_(\d+)\.bin', path.name):
            insert(data['RAM'], int(m[1]), path)

    nes = root / 'nes.hash'
    md = root / 'md.log'
    if nes.exists() and md.exists():
        raise ValueError(f'{root}: mixed NES and MD captures')
    if nes.exists():
        with nes.open() as log:
            for i, line in enumerate(log):
                m = re.fullmatch(r'(\d+)\s+([\da-fA-F]{16})', line.strip())
                if not m or int(m[1]) != i:
                    raise ValueError(f'{nes}:{i+1}: expected hash for NES frame {i}')
                insert(data['state'], i + 1, m[2].upper())
        if not data['state']:
            raise ValueError(f'{nes}: empty hash log')
    if md.exists():
        with md.open() as log:
            for i, line in enumerate(log, 1):
                line = line.strip()
                if not line.startswith('frame '):
                    continue
                if m := re.fullmatch(r'frame (\d+) state ([\da-fA-F]{16})', line):
                    insert(data['state'], int(m[1]), m[2].upper())
                elif m := re.fullmatch(r'frame (\d+) crc32 ([\da-fA-F]{8}) (\d+x\d+)', line):
                    insert(data['crc32'], int(m[1]), f'{m[2].upper()} {m[3]}')
                elif m := re.fullmatch(r'frame (\d+) ram 65536 bytes -> (.+)', line):
                    # Captures may have moved. Never follow a path outside the run.
                    path = root / Path(m[2]).name
                    if data['RAM'].get(int(m[1])) != path:
                        insert(data['RAM'], int(m[1]), path)
                else:
                    raise ValueError(f'{md}:{i}: malformed frame record')
    if (root / 'md.ram').exists() and root / 'md.ram' not in data['RAM'].values():
        raise ValueError(f'{root}: need md.log with the frame of md.ram')
    if not any(data.values()):
        raise ValueError(f'{root}: no capture samples')
    return 'NES' if nes.exists() else 'MD' if md.exists() else None, data


def png(path):
    # Both headless writers emit non-interlaced RGB8, filter 0.
    raw = memoryview(path.read_bytes())
    if raw[:8] != b'\x89PNG\r\n\x1a\n':
        raise ValueError(f'{path}: bad PNG signature')
    pos = 8
    stream = zlib.decompressobj()
    rows = bytearray()
    while pos + 12 <= len(raw):
        size, kind = struct.unpack_from('>I4s', raw, pos)
        end = pos + 8 + size
        if end + 4 > len(raw) or zlib.crc32(raw[pos+4:end]) != struct.unpack_from('>I', raw, end)[0]:
            raise ValueError(f'{path}: damaged PNG chunk')
        payload = raw[pos+8:end]
        if pos == 8:
            if kind != b'IHDR' or payload[8:] != bytes((8, 2, 0, 0, 0)):
                raise ValueError(f'{path}: expected headless RGB8 PNG')
            w, h = struct.unpack_from('>II', payload)
            if not (0 < w <= 4096 and 0 < h <= 4096):
                raise ValueError(f'{path}: invalid headless image size')
            stride = 3 * w + 1
        elif kind == b'IDAT':
            rows.extend(stream.decompress(payload, h * stride + 1 - len(rows)))
            if len(rows) > h * stride:
                raise ValueError(f'{path}: oversized PNG data')
        elif kind == b'IEND':
            if not stream.eof or len(rows) != h * stride or any(rows[::stride]):
                raise ValueError(f'{path}: expected complete, filter-0 RGB rows')
            return w, h, rows
        pos = end + 4
    raise ValueError(f'{path}: incomplete PNG')


def image_diff(left, right):
    w, h, a = png(left)
    width, height, b = png(right)
    if (w, h) != (width, height):
        return f'size {w}x{h} -> {width}x{height}'
    if a == b:
        return None
    x0, y0, x1, y1, count = w, h, 0, 0, 0
    stride = w * 3 + 1
    for y in range(h):
        start = y * stride + 1
        if a[start:start+w*3] == b[start:start+w*3]:
            continue
        y0, y1 = min(y, y0), y
        for x in range(w):
            p = start + x * 3
            if a[p:p+3] != b[p:p+3]:
                count += 1
                x0, x1 = min(x0, x), max(x1, x)
    return f'{count} pixels bbox=({x0},{y0})-({x1},{y1})'


def ram_diff(left, right, limit):
    a, b = left.read_bytes(), right.read_bytes()
    if len(a) != len(b) or len(a) not in (2048, 65536):
        raise ValueError(f'expected matching 2 or 64 KiB dumps: {left}, {right}')
    if a == b:
        return None
    base = 0xff0000 if len(a) == 65536 else 0
    changes = []
    total = ranges = i = 0
    while i < len(a):
        if a[i] == b[i]:
            i += 1
            continue
        start = i
        while i < len(a) and a[i] != b[i]:
            i += 1
        total += i - start
        ranges += 1
        if ranges <= limit:
            address = f'${base+start:04X}'
            if i > start + 1:
                address += f'-${base+i-1:04X}'
            end = min(i, start + 8)
            preview = ' '.join(f'{a[j]:02X}->{b[j]:02X}({b[j]-a[j]:+d})' for j in range(start, end))
            changes.append(f'{address} {preview}' + (' ...' if end < i else ''))
    if ranges > limit:
        changes.append(f'... {ranges-limit} more ranges')
    return f'{total} bytes in {ranges} ranges\n  ' + '\n  '.join(changes)


def writers(path):
    counts = Counter()
    access = re.compile(r'(\d+) ([0-9A-F]{4}) [0-9A-F]{2} ([0-9A-F]{4}) (R|W|RMW)(?: b=([0-9A-F]{2}))?')
    change = re.compile(r'frame=(\d+) pc=([0-9A-F]{4}) addr=([0-9A-F]{4}) [0-9A-F]{2}->[0-9A-F]{2}')
    seen = False
    with path.open() as log:
        for line in log:
            if m := access.fullmatch(line.strip()):
                seen = True
                if m[4] != 'R':
                    counts[int(m[1])+1, m[3], m[5] or '--', m[2], m[4]] += 1
            elif m := change.fullmatch(line.strip()):
                seen = True
                counts[int(m[1])+1, m[3], '--', m[2], 'change'] += 1
    if not seen:
        raise ValueError(f'{path}: no NES --watch or --read-watch records')
    print(f'{path}: {sum(counts.values())} write/change records')
    for (frame, addr, bank, pc, kind), count in sorted(counts.items()):
        print(f'frame {frame} ${addr} b={bank} pc=${pc} {kind} x{count}')


def compare(left, right, limit):
    system, a = capture(left)
    other, b = capture(right)
    if system and other and system != other:
        raise ValueError('cannot compare NES with MD')
    first = None
    for kind, samples in a.items():
        peers = b[kind]
        frames = samples.keys() | peers.keys()
        if not frames:
            continue
        changed = missing = 0
        for frame in sorted(frames):
            x, y = samples.get(frame), peers.get(frame)
            if x is None or y is None:
                if not missing:
                    print(f'{kind} frame {frame}: missing from {left if x is None else right}')
                missing += 1
            elif kind in ('state', 'crc32'):
                if x == y:
                    continue
                if not changed:
                    label = f' (NES label {frame-1})' if (system or other) == 'NES' else ''
                    print(f'first differing {kind} frame {frame}{label}: {x} -> {y}')
                changed += 1
            else:
                detail = image_diff(x, y) if kind == 'PNG' else ram_diff(x, y, limit)
                if not detail:
                    continue
                print(f'{kind} frame {frame}: {detail}')
                changed += 1
            if first is None or frame < first:
                first = frame
        print(f'{kind}: {len(frames)-changed-missing} equal, {changed} different, {missing} missing')
    if first is not None:
        print(f'first mismatch or gap: completed frame {first}')
    return first is not None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('--writes', type=Path, action='append', default=[], help='NES watch stdout (repeatable)')
    parser.add_argument('--ranges', type=int, default=12, help='maximum RAM ranges shown per frame (default 12)')
    args = parser.parse_args()
    if args.ranges < 1:
        parser.error('--ranges must be positive')
    try:
        different = compare(args.before, args.after, args.ranges)
        for path in args.writes:
            writers(path)
        return int(different)
    except (ValueError, OSError, zlib.error) as error:
        parser.error(str(error))


if __name__ == '__main__':
    raise SystemExit(main())
