# Adding co-op seats on NES

Trace one button press through movement, collision and drawing. Check that world coordinates change after Start: an extra Start can pause the entire replay. Record how the menu encodes player count (often the last index). Keep configured seats, live players and occupied object slots distinct.

## Four Score input

Strobe `$4016` high then low once. Read bit 0 of each port 24 times without restrobing. Reads 1–8 return P1 on `$4016` and P2 on `$4017`, 9–16 return P3 and P4 respectively, and 17–24 carry adapter signatures. If auto-detecting, validate both signatures before accepting extra pads. For NES 2.0, device 2 in header byte 15 declares Four Score.

Preserve the game's bit order, expansion input and opposite-direction rules. Compute `pressed = held & ~previous` separately per seat. Give each pad a different press, hold and release. Expect one edge, continuous held input, then zero. Check the other seats throughout.

## Make room before widening loops

Map each array's base, stride, index range and lifetime. Adjacent two-byte fields and camera scratch pairs overlap when indexed by four players. Move whole fields first, then reuse vacated space. Audit direct references to seat two, indexed accesses from lower bases, indirect pointers, initialization, copies and clears across banks.

A change watch misses zero written over zero. Probe candidate bytes individually with nonzero sentinels after initialization. Trace reads and writes through loading, play, interrupts and transitions. Record which paths ran. A surviving sentinel alone tells you nothing about reads.

## Separate actors from objects

Reserve player slots in every allocator, fixed-slot spawn, dispatcher, collision scan and cleanup pass. Extend spawn and animation tables before raising loop bounds. Replace `index XOR 1` partner selection with an eligible-seat search. Test rapid pickups while earlier throws remain airborne, partner carry and release, moving platforms and enemy contact against each seat.

Trace damage into the HUD. A heart sprite's Y coordinate may store health, and a digit tile may store lives. Reserve HUD space in every scene's sprite allocator. Check that a whole metasprite fits before emitting it: a wrapped OAM cursor can make cleanup erase the HUD. Distinguish that corruption from the NES eight-sprites-per-scanline limit.

## Survivor and transition matrix

Run each supported count. Rotate the survivor through every seat, including P4 alone. Use real hits for collision coverage. To isolate later branches, reproduce the observed death state, timer, slot flag and lives together. Label forced events separately.

| Scenario | Evidence to capture |
| --- | --- |
| Stagger deaths while another player lives | Respawn beside an active partner, skipping dying and eliminated seats. No team restart. |
| Nobody active | With reserves, check checkpoint recovery. With everyone exhausted, check game over and one continue debit. |
| Last survivor crosses a door | Camera follows them. Check both bytes of each world coordinate after loading. Stale page bytes can trigger immediate falls. |
| Boss clear → cutscene → map → next stage | Save, hide and restore actor slots around cursor reuse. Drive the map with the survivor alone. Check revival policy, HUD and movement. Unselected seats stay inactive. |

Replay unchanged modes against the baseline. Compare frames around transitions and state hashes where memory layout and timing match.