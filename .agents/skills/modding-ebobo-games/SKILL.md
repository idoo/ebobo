---
name: modding-ebobo-games
description: Use when modifying a user-supplied NES or Mega Drive/Genesis ROM for ebobo, adding co-op or four players, changing gameplay, HUD or sprites, or debugging a ROM patch that breaks another mode.
---

# Mod a game for ebobo

Work in a separate private project. Keep games, game-specific patches, extracted assets, saves and captures out of the emulator repository. Use the user's supplied ROM and original or supplied assets. If the ROM is missing, request it and the intended change. Never fetch a replacement.

## Establish a baseline

1. Write down what the player should see or control, which modes must stay unchanged, and whether the mod must run on original hardware. Pin the untouched input by SHA-256, size, region, header format and mapper or board. Work from a fresh copy on every build.
2. Follow [Headless runs](references/headless.md). Save a short controller script that reaches the relevant scene. Prove a button changes the expected position, counter or picture. A paused game once passed a long walk test.
3. Run a second script differing by one input. Find the first relevant RAM or picture change and trace its writer and readers. Record frame, bank, CPU address, file offset and evidence. Verify addresses on this revision. A different region can move every hook.

## Build the smallest working change

- For extra players, read [Co-op migration](references/co-op.md) before allocating slots. For a rule change, follow the value through initialization, updates and resets. A HUD tile may itself hold gameplay state.
- Keep named edits in a deterministic build script. Resolve offsets through the actual bank mapping, accounting for headers, trainers and interleaving. Check expected original bytes, bounds, reserved space and overlapping ranges before writing anything. Reject a wrong digest or site. Assemble hooks for their mapped addresses. Preserve displaced instructions, registers, flags, bank state and interrupt timing.
- For NES art, check tile reuse across poses, flips and scenes. If ebobo-only art is acceptable, see [ESX](../../../docs/EXTENSIONS.md) and `crates/ebobo-core/examples/esx_append.rs`. Appending a bank also requires selecting it in the sprite attributes. Test the fallback without the extension.

## Prove and deliver

Replay the same inputs on original and patched builds. Compare pictures at matching actions and explain unexpected differences. Compare hashes between identical runs of the same build. Check transitions, restarts and unaffected modes. For online claims, test separate clients with the same final build on a private server. Compare common frame hashes and clean exits. Lobby success alone proves no gameplay.

Rebuild twice from clean inputs. Require identical output digests. Give the user the private build command, required revision, patch or source, test recipes, evidence and untested cases. Reapply the patch to a clean input and check the final digest, including any separate art step. Leave the input untouched.
