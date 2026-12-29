# Replay a pad script from power-on

Run the matching block from the ebobo checkout root in a POSIX shell. Set `ROM` to an absolute path to the user-supplied image and `OUT` to an absolute path to an empty private directory. Use a fresh directory per run. Both examples build an executable named `headless`; run them sequentially through Cargo.

Each input line is `frame p1 p2 [p3 p4]`: decimal frame, hexadecimal masks, whitespace separators. `#` starts a comment. Pads begin released. Each row replaces **all** pads before that frame and holds until the next row. Omitted pads become zero. Combine buttons with bitwise OR. Both examples tap P1 Start for three frames, then hold P1 Right+A and P2 Left for ten. Adjust timing to the game's actual input polls; a boot screen may ignore every press.

## NES

```sh
printf '%s\n' '12 08 00' '15 00 00' '30 81 40' '40 00 00' >"${OUT:?}/nes.pad" &&
cargo run --locked -p ebobo-core --example headless -- "${ROM:?}" \
  --frames 60 --input "$OUT/nes.pad" --hash-log "$OUT/nes.hash" \
  --png-every 30 "$OUT" --ram-dump-every 30 "$OUT"
```

`A=01 B=02 Select=04 Start=08 Up=10 Down=20 Left=40 Right=80`. Supply two to four pad bytes. `--four-score` forces the adapter on; the header can already enable it. Compare normal rendering with `--no-sprite-limit` separately: the overlay changes pixels without changing state hashes.

Input, trace, poke and post-frame hash labels run **0–59**. Periodic filenames count completed frames: `frame_30.png` and `ram_30.bin` (2 KiB) correspond to hash row **29**, just before Right+A. Pre-create a separate periodic RAM directory if using one.

For a narrow investigation add `--trace 29:31 "$OUT/cpu.log"` (inclusive). `--watch ADDR` reports value changes after instructions; `--read-watch LO-HI` decodes data accesses, missing stack and vector traffic. Treat `b=` as an MMC1-oriented bank hint. `--poke ADDR=VAL@FRAME` writes internal RAM at frame start (hex address/value); reproduce without pokes before claiming reachability.

## Mega Drive

```sh
printf '%s\n' '13 80 00' '16 00 00' '31 18 04' '41 00 00' >"${OUT:?}/md.pad" &&
cargo run --locked -p ebobo-md --example headless -- "${ROM:?}" \
  --frames 60 --input "$OUT/md.pad" --png-at 30,60 "$OUT" \
  --hash-every 30 --state-hash-every 1 --ram-at 60 "$OUT/md.ram" >"$OUT/md.log"
```

`Up=01 Down=02 Left=04 Right=08 A=10 B=20 C=40 Start=80 X=100 Y=200 Z=400 Mode=800`. Supply exactly two or four masks. `--multitap` enables the core-selected four-player adapter.

Frames **1–60** label inputs and matching post-frame outputs. `frame_000060.png` and the 64 KiB big-endian work RAM dump follow frame 60. Log `crc32` frame lines describe RGB pixels; `state` lines describe emulated state. This runner has no NES-style watch, trace or poke flags.

## Compare

Replay identical inputs and settings on original and patched images. Inspect pictures alongside hashes and RAM at the first unexpected difference. Repeat the patched run to check determinism. These core runs exercise neither frontend controls nor rollback netplay.

## Test a room without the default server

Start `bash scripts/serve-room.sh` in the checkout. Check `node worker/test/smoke.mjs http://127.0.0.1:8787` before using a game. Always pass the URL: the smoke test otherwise contacts the public server.

Run `ebobo --server http://127.0.0.1:8787 --relay --host "$ROM" --autostart 2` with the final image. In a separate profile on the same machine, run `ebobo --server http://127.0.0.1:8787 --relay --join CODE` with the printed code. Use separate empty home and XDG directories per process. For four clients set `--autostart 4` and join three guests. Check the slot list, relay route, matching frame hashes and clean exits. Test actual player input separately. For other machines see [Run your own room server](../../../../README.md#run-your-own-room-server). Only connect trusted players: ebobo can transfer the ROM.
