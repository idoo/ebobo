# ebobo

![ebobo: a game through the CRT effect next to a room with four players](docs/readme.png)

A NES and Sega Mega Drive / Genesis emulator for playing with friends over the internet. It runs on a Mac, a Windows PC and a Steam Deck, with up to four players in a game.

The host creates a room and gets a code of five characters. Everyone else joins by the code, and the ROM travels from the host. Rollback netcode keeps the game at full speed on a bad connection. A player who dropped out joins again with the same code.

No games included. Bring your own ROMs.

## Install

**Mac** (macOS 11+): open [ebobo-mac.dmg](https://github.com/idoo/ebobo/releases/latest/download/ebobo-mac.dmg) and drag ebobo to Applications.

**Windows** (10 or later, 64-bit): run [ebobo-setup.exe](https://github.com/idoo/ebobo/releases/latest/download/ebobo-setup.exe) or unzip the [portable edition](https://github.com/idoo/ebobo/releases/latest/download/ebobo-windows.zip).

**Linux** (x86_64): extract [ebobo-linux-x86_64.tar.gz](https://github.com/idoo/ebobo/releases/latest/download/ebobo-linux-x86_64.tar.gz) and run `bash ebobo-linux/install.sh`.

**Steam Deck**: in Desktop Mode open Konsole and run

```sh
curl -sL https://github.com/idoo/ebobo/releases/latest/download/install-steamdeck.sh | bash
```

ebobo then shows up in Steam under Non-Steam. The same line works on other x86_64 Linux.

Every install updates itself on launch.

The interface follows your system language. In Settings → Language, choose English, Russian, German, Spanish, French, Brazilian Portuguese or Swedish.

ROMs (`.nes`, `.md`, `.gen`, `.smd`, `.bin`, or a `.zip` of one) are found in the `ROMs` and `Downloads` folders of your home folder and in EmuDeck's folders. You can also drop one on the window.

## Keys

Arrows move, X is A, Z is B, Enter is Start, right Shift is Select, Esc opens the menu. Mega Drive games take Z X C as A B C and A S D as X Y Z. Tab fast-forwards, Backspace rewinds, F5 and F7 save and load.

PlayStation, Xbox and Switch gamepads work over USB or Bluetooth. Settings has an HD filter and three picture effects: an old CRT TV, a studio monitor and a handheld LCD.

In the room, press a button to check which controller responds. Copy the invitation with Ctrl+C or Cmd+C. It includes the server address. Choose Watch on the join screen to follow the game without taking a seat.

The host can change games, name a group to keep its saves separate, or hand the room to another player. During play the host can rewind everyone by five seconds. The pause menu also lets you watch or save the last 30 seconds as an AVI in Pictures.

If your last remote teammate disconnects, the game waits. Press Start or Space to carry on alone. Otherwise, when they return, both screens count down from three.

## Your games

In the library, press Up from the top row to choose a ROM folder, including an SD card. In solo play, hold View/Share and tap R1 to save, or hold View/Share and L1 for 0.6 seconds to load. Loaded the wrong slot? Open the pause menu and undo the load.

Open a game's menu in the library to map controller buttons or export your solo progress. To continue on another machine, use the same game revision and import the progress there. The game itself isn't in the export. Renaming a ROM keeps its saves.

In Settings → Advanced, choose a folder your cloud provider already syncs on both devices. Wait for the provider to finish syncing before switching devices. RetroAchievements is optional, works in solo play and uses softcore mode. Sign in again after restarting ebobo.

## Building

```sh
cargo run --release -p ebobo
scripts/fetch-test-roms.sh && scripts/fetch-md-test-roms.sh && cargo test
```

To build installers from a clean commit on a Mac with Docker, run `LOCAL_ONLY=1 scripts/release.sh v0.7.0`. This writes to `dist/` without pushing a tag or publishing a release.

## Mods

Put `Game.ips` or `Game.Hard.bps` beside `Game.nes`. Each variant appears alongside the original with its own saves. If several games share a name, include the extension: `Game.nes.Hard.ips`. BPS checks the source revision. With IPS you need to match it yourself.

For game mods, give your coding agent the [ROM modding skill](.agents/skills/modding-ebobo-games/SKILL.md) and your own ROM. Keep the mod in a separate project.
Compare two headless captures with `python3 scripts/headless_diff.py before after`.

## Run your own room server

- **Over the internet:** [Deploy to your Cloudflare account](https://deploy.workers.cloudflare.com/?url=https://github.com/idoo/ebobo/tree/main/worker) or run `scripts/deploy-server.sh` with Node.js. Share the resulting `https://…workers.dev` address.
- **On a trusted LAN or VPN:** with Node.js 24 and Bash, run `bash scripts/serve-room.sh 192.168.1.42` using your computer's LAN or VPN address. Without an address it lists choices and listens on localhost only. Keep the terminal open. This server uses plain HTTP without sign-in. Don't expose it to the public internet.

Everyone sets the same URL (including `http://` or `https://` and any port) in **Settings > Advanced > Server** before creating or joining a room. For one session use `ebobo --server URL`. This replaces the default room server and its relay. Room codes only work on the server that issued them. Anyone who can reach the server can create rooms.

## License

MIT. The HD filter is a port of [MMPX](https://casual-effects.com/research/McGuire2021PixelArt/) by Morgan McGuire and Mara Gagiu (MIT). Rollback is [GGRS](https://github.com/gschup/ggrs) (MIT or Apache-2.0), patched in `vendor/ggrs`. The game in the picture is [Nova the Squirrel](https://github.com/NovaSquirrel/NovaTheSquirrel), free homebrew for the NES.
