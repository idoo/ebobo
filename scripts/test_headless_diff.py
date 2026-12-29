"""Run with python3 scripts/test_headless_diff.py. No emulator or ROM needed."""

from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib


def picture(changes=(), level=6):
    def chunk(name, data):
        return struct.pack('>I', len(data)) + name + data + struct.pack('>I', zlib.crc32(name + data))

    rows = bytearray(3 * (4 * 3 + 1))
    for x, y in changes:
        start = y * 13 + 1 + x * 3
        rows[start:start+3] = b'\x11\x22\x33'
    rgb = zlib.compress(rows, level)
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>II5B', 4, 3, 8, 2, 0, 0, 0))
            + chunk(b'IDAT', rgb[:5]) + chunk(b'IDAT', rgb[5:]) + chunk(b'IEND', b''))


class CaptureDiff(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.before = Path(temp.name) / 'before'
        self.after = Path(temp.name) / 'after'
        self.before.mkdir()
        self.after.mkdir()

    def compare(self, status, *args):
        result = subprocess.run([sys.executable, Path(__file__).with_name('headless_diff.py'),
                                 self.before, self.after, *args], text=True, capture_output=True)
        self.assertEqual(result.returncode, status, result.stdout + result.stderr)
        return result.stdout + result.stderr

    def test_nes_frame_alignment_and_delta_ranges(self):
        for directory, value in ((self.before, 1), (self.after, 0)):
            (directory / 'nes.hash').write_text(f'0 0000000000000000\n1 {value:016x}\n2 {value:016x}\n')
            ram = bytearray(2048)
            ram[4:6] = bytes([value, value])
            ram[-1] = 1 - value
            (directory / 'ram_2.bin').write_bytes(ram)
        output = self.compare(1)
        self.assertIn('first differing state frame 2 (NES label 1)', output)
        self.assertIn('RAM frame 2: 3 bytes in 2 ranges', output)
        self.assertIn('$0004-$0005 01->00(-1) 01->00(-1)', output)
        self.assertIn('$07FF 00->01(+1)', output)
        self.assertIn('first mismatch or gap: completed frame 2', output)

    def test_md_moved_dump_and_independent_picture_hash(self):
        for directory, value in ((self.before, 0), (self.after, 1)):
            (directory / 'md.log').write_text(
                f'frame 30 crc32 {value:08X} 320x224\nframe 30 state 0000000000000000\n'
                'frame 30 ram 65536 bytes -> /old dir/md.ram\n')
            (directory / 'md.ram').write_bytes(bytes(65535) + bytes([value]))
        output = self.compare(1)
        self.assertIn('first differing crc32 frame 30', output)
        self.assertIn('state: 1 equal', output)
        self.assertIn('RAM frame 30', output)
        self.assertIn('$FFFFFF 00->01(+1)', output)

    def test_png_pixels_not_encoded_bytes_and_missing_earlier_sample(self):
        (self.before / 'frame_000010.png').write_bytes(picture(level=0))
        (self.after / 'frame_10.png').write_bytes(picture())
        self.compare(0)
        (self.after / 'frame_10.png').write_bytes(picture([(3, 0), (1, 2)]))
        (self.before / 'frame_2.png').write_bytes(picture())
        output = self.compare(1)
        self.assertIn('PNG frame 10: 2 pixels bbox=(1,0)-(3,2)', output)
        self.assertIn('first mismatch or gap: completed frame 2', output)

    def test_writes_separate_bank_and_change_records(self):
        for directory in (self.before, self.after):
            (directory / 'ram_1.bin').write_bytes(bytes(2048))
        log = self.after / 'watch.log'
        log.write_text('0 8123 85 0050 W b=03\n' * 2 + '0 8123 85 0050 W b=04\n'
                       '0 8444 A5 0050 R\n0 8666 E6 0050 RMW\nframe=0 pc=8123 addr=0050 00->01\n')
        output = self.compare(0, '--writes', log)
        self.assertIn('frame 1 $0050 b=03 pc=$8123 W x2', output)
        self.assertIn('b=04 pc=$8123 W x1', output)
        self.assertIn('pc=$8666 RMW x1', output)
        self.assertIn('pc=$8123 change x1', output)
        self.assertNotIn('8444', output)

    def test_empty_and_truncated_captures_cannot_pass(self):
        self.compare(2)
        for directory in (self.before, self.after):
            (directory / 'frame_1.png').write_bytes(picture()[:-1])
        self.assertIn('incomplete PNG', self.compare(2))


if __name__ == '__main__':
    unittest.main()
