//! Keyboard and gamepads → console pads, menu navigation and hotkeys. Owner: platform slice.
//!
//! The pad bits follow the running system (`Input::set_system`): a NES pad
//! (`ebobo_console::nes::pad`, with turbo A / B on the shoulders) or a six-button Mega Drive pad
//! (`ebobo_console::md::pad`, no turbo). Menu navigation, hotkeys, seats and the ways into the
//! menu are the same on both.

use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use ebobo_console::System;
use ebobo_console::md::pad as md_pad;
use ebobo_console::nes::pad;
use sdl2::controller::{Axis, Button, GameController};
use sdl2::event::{Event, WindowEvent};
use sdl2::keyboard::{Mod, Scancode};
use sdl2::mouse::MouseButton;
use sdl2::{GameControllerSubsystem, JoystickSubsystem};

use crate::app::remap::{Layout, Profile};

/// Menu navigation, edge-triggered. Directions auto-repeat while held (400 ms delay, then
/// every 80 ms). Keyboard: arrows, Enter = confirm, Esc/Backspace = back. Gamepad: D-pad or
/// left stick, South (A on Xbox/Deck, Cross on PlayStation) = confirm, East (B / Circle) = back.
/// Tabs (no repeat): left / right shoulder or Shift+Tab / Tab = previous / next. North (Y /
/// Triangle; not while Back is held, that is the screenshot combo) = `fav`, West (X / Square)
/// = `search`, Start (Options, +) or Space or the keyboard's Menu key = `options`. Face
/// buttons count by position on every pad, Nintendo ones too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nav {
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub confirm: bool,
    pub back: bool,
    pub prev_tab: bool,
    pub next_tab: bool,
    pub fav: bool,
    pub search: bool,
    /// The menu of what is selected (a game's own menu in the library).
    pub options: bool,
}

/// A spot in the window, before mapping to the UI canvas (`Video::to_canvas`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowPos {
    /// Mouse, in window points.
    Point(f32, f32),
    /// Touchscreen finger, normalised 0..1 of the window.
    Touch(f32, f32),
}

/// Mouse (left button) or first finger, in 256x240 canvas pixels; `None` = outside the
/// picture (letterbox bars). `Secondary` is the right mouse button going down (Ctrl+click on
/// a Mac).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerEvent {
    Down(Option<(i32, i32)>),
    /// Movement while pressed.
    Move(Option<(i32, i32)>),
    Up(Option<(i32, i32)>),
    /// Mouse wheel, positive = away from the user (scroll up).
    Wheel(i32),
    Secondary(Option<(i32, i32)>),
}

#[derive(Clone, Default, PartialEq)]
pub struct InputFrame {
    /// Pad bits per seat that are plainly held (never turbo presses), 16 bits wide, of the
    /// system set with `Input::set_system`: NES bits (`ebobo_console::nes::pad`) in the low
    /// byte, or Mega Drive bits (`ebobo_console::md::pad`). [0] = keyboard merged
    /// with the gamepad in seat 1, [1..4] = the gamepads in seats 2-4. A gamepad without a seat
    /// feeds nothing; it takes the lowest free seat the first time it presses a game button
    /// (a turbo button counts) while seating is on (`set_seating`).
    /// Default mapping before game-specific overrides: South and North = NES A, West and East = NES B
    /// (Nintendo pads: East and West = A, South and North = B, so the printed A and B match).
    /// Back/Share = Select, Start/Options = Start, D-pad and left stick = D-pad. Keyboard:
    /// arrows, X = A, Z = B, Enter = Start, Right Shift = Select.
    /// Mega Drive, by position on every pad: West (X, Square) = A, South (A, Cross) = B, East
    /// (B, Circle) = C, North (Y, Triangle) = Y, left shoulder = X, right shoulder = Z, Start =
    /// Start, Back/Share = Mode, D-pad and left stick = D-pad. Keyboard: arrows, Z X C = A B C,
    /// A S D = X Y Z, Enter = Start, Right Shift = Mode.
    /// Back+Start (Select+Start, Mode+Start) held together are hidden from the game: that is
    /// the menu hold. In solo Back is a modifier; a plain tap sends Select/Mode on release.
    pub pads: [u16; 4],
    /// NES only (always zero on the Mega Drive, whose shoulders are buttons).
    /// Per seat, the `pad::A` / `pad::B` bits whose turbo button is held: by default left shoulder =
    /// turbo B, right shoulder = turbo A; keyboard (seat 1) S = turbo A, A = turbo B. Held
    /// state, not presses: solo expands it with `solo_pads`, netplay sends it as held bits
    /// that every peer expands from the simulated frame number.
    pub turbo: [u8; 4],
    /// Local turbo phase of this poll: on for 2 polls, off for 2.
    pub turbo_on: bool,
    /// A keyboard key went down (auto-repeat not counted).
    pub key_used: bool,
    pub nav: Nav,
    /// Text typed since the last poll (only while text input is enabled).
    pub text: String,
    /// Backspace pressed (text fields).
    pub backspace: bool,
    /// Cmd+V / Ctrl+V clipboard text.
    pub paste: Option<String>,
    /// Cmd+C / Ctrl+C went down (not an auto-repeat): the screen that has something worth
    /// copying puts it on the clipboard with [`Input::copy_text`].
    pub copy: bool,
    /// Open/close the menu: Esc, a click of the right stick, gamepad Guide/PS button,
    /// PlayStation touchpad click, or Back+Start held for 0.6 s.
    pub menu: bool,
    /// 0.0-1.0 progress of the Back+Start hold (for an on-screen hint), 0 when not held.
    pub menu_hold: f32,
    /// F11, Alt+Enter, Cmd+Ctrl+F.
    pub fullscreen: bool,
    /// F5 / F7: quick save and load in solo, save / load for everyone in netplay.
    /// In solo only: Back+R1 saves, holding Back+L1 for 600 ms loads.
    pub save_state: bool,
    pub load_state: bool,
    /// Progress of a solo load hold, 0 when inactive.
    pub load_hold: f32,
    /// Rewind held: Backspace (only while no text field has focus) or Left Trigger / L2.
    pub rewind: bool,
    /// Fast-forward held: Tab or Right Trigger / R2.
    pub fast_forward: bool,
    /// Screenshot pressed: F12, gamepad Back+North (Share+Triangle on PlayStation) or Misc1
    /// (Xbox Share, Switch Capture).
    pub screenshot: bool,
    /// Window closed or Cmd+Q.
    pub quit: bool,
    /// The window stopped being the front one (`Some(false)`) or became it again
    /// (`Some(true)`) on this frame; `None` when nothing changed.
    pub focus: Option<bool>,
    /// A file dropped onto the window.
    pub dropped_file: Option<PathBuf>,
    /// URL delivered by the OS as SDL drop text or a dropped filename.
    pub dropped_url: Option<String>,
    /// Connected gamepads.
    pub gamepads: usize,
    /// Gamepads that hold a seat.
    pub seated: usize,
    /// Kind of the gamepad used last, for button labels in hints; `None` after a keyboard key
    /// or with no gamepad.
    pub hint_kind: Option<PadKind>,
    /// Hot-plug notices since the last poll (UI shows a toast).
    pub pad_events: Vec<PadEvent>,
    /// Pointer events since the last poll, in order (touch-synthesised mouse events dropped).
    pub pointer: Vec<PointerEvent>,
    /// The real mouse moved or clicked (show the cursor).
    pub mouse_moved: bool,
    /// Gamepad buttons the on-screen keyboard uses.
    pub pad: PadPress,
}

// Keyboard and clipboard input can contain passwords.
impl std::fmt::Debug for InputFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputFrame").field("nav", &self.nav).field("pads", &self.pads).finish_non_exhaustive()
    }
}

impl InputFrame {
    fn receive_drop(&mut self, value: String, file: bool) {
        let url = value.trim();
        if url.split_once(':').is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("ebobo")) {
            self.dropped_url = Some(if url.len() == value.len() { value } else { url.to_owned() });
        } else if file {
            self.dropped_file = Some(PathBuf::from(value));
        }
    }

    /// Pad bits for solo play: the held bits plus the turbo bits while the local phase is on.
    pub fn solo_pads(&self) -> [u16; 4] {
        let mut pads = self.pads;
        if self.turbo_on {
            for (p, t) in pads.iter_mut().zip(self.turbo) {
                *p |= u16::from(t);
            }
        }
        pads
    }
}

/// Gamepad presses this frame beyond `Nav`, for the on-screen keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadPress {
    /// Any gamepad button went down.
    pub used: bool,
    /// Y / Triangle.
    pub shift: bool,
    /// X / Square.
    pub layout: bool,
    pub start: bool,
}

/// Controller family, for button labels in UI hints (Cross/Circle vs A/B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PadKind {
    Xbox,
    PlayStation,
    Nintendo,
    SteamDeck,
    Generic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadInfo {
    pub name: String,
    pub kind: PadKind,
    /// Seat: index into `InputFrame::pads` this controller feeds; `None` = no seat yet.
    pub slot: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PadEvent {
    /// Plugged in; `slot` is `Some` only when it got its old seat back.
    Connected(PadInfo),
    /// Took a seat by pressing a game button; `slot` is `Some`.
    Seated(PadInfo),
    Disconnected(PadInfo),
}

// ---------------------------------------------------------------------------------------------
// Pure parts (no SDL state): mapping, timers, seats.

const STICK_THRESHOLD: f32 = 0.5;
/// Analog triggers count as pressed past this (0.0-1.0).
const TRIGGER_THRESHOLD: f32 = 0.5;
const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT_EVERY: Duration = Duration::from_millis(80);
const HOLD_TIME: Duration = Duration::from_millis(600);
/// `SDL_TOUCH_MOUSEID`: `which` of mouse events SDL synthesises from touches.
const TOUCH_MOUSE_ID: u32 = u32::MAX;

/// Slot colours: 1 blue, 2 red, 3 green, 4 pink.
const SLOT_RGB: [(u8, u8, u8); 4] = [
    (0x3B, 0x7B, 0xE4),
    (0xE4, 0x3B, 0x2C),
    (0x4C, 0xC6, 0x6A),
    (0xE4, 0x6A, 0xB4),
];
/// Light of a gamepad without a seat: dim white.
const NO_SEAT_RGB: (u8, u8, u8) = (0x20, 0x20, 0x20);

/// Positional button state of one gamepad. Stick axes are -1.0..1.0 (negative = up/left).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PadButtons {
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    south: bool,
    east: bool,
    west: bool,
    north: bool,
    back: bool,
    start: bool,
    /// Left and right shoulder (L1/LB, R1/RB).
    l1: bool,
    r1: bool,
    lx: f32,
    ly: f32,
    /// Analog triggers, 0.0 (released) - 1.0.
    lt: f32,
    rt: f32,
}

impl PadButtons {
    /// D-pad merged with the left stick: (up, down, left, right).
    fn dirs(&self) -> (bool, bool, bool, bool) {
        (
            self.up || self.ly <= -STICK_THRESHOLD,
            self.down || self.ly >= STICK_THRESHOLD,
            self.left || self.lx <= -STICK_THRESHOLD,
            self.right || self.lx >= STICK_THRESHOLD,
        )
    }

    /// Anything held: a button, a direction or a trigger.
    fn active(&self) -> bool {
        let (up, down, left, right) = self.dirs();
        up || down
            || left
            || right
            || self.south
            || self.east
            || self.west
            || self.north
            || self.back
            || self.start
            || self.l1
            || self.r1
            || self.lt >= TRIGGER_THRESHOLD
            || self.rt >= TRIGGER_THRESHOLD
    }
}

/// Emulator hotkeys on a gamepad: (rewind held, fast-forward held, screenshot combo held).
/// Left Trigger / L2 = rewind, Right Trigger / R2 = fast-forward, Back+North = screenshot.
fn pad_hotkeys(b: &PadButtons) -> (bool, bool, bool) {
    (b.lt >= TRIGGER_THRESHOLD, b.rt >= TRIGGER_THRESHOLD, b.back && b.north)
}

/// Continue alone consumes physical Start through release. Keep this per device:
/// another player can press Start even while the first one holds it.
#[derive(Default)]
struct ResumeGuard(bool);

impl ResumeGuard {
    fn consume(&mut self, waiting: bool, held: bool) -> bool {
        self.0 = held && (waiting || self.0);
        self.0
    }

    fn keyboard(&mut self, waiting: bool, system: System, pressed: impl Fn(Scancode) -> bool) -> (u16, u8) {
        let held = pressed(Scancode::Return);
        let start = !self.consume(waiting, held) && held;
        key_bits(system, |sc| if sc == Scancode::Return { start } else { pressed(sc) })
    }

    fn pad(&mut self, waiting: bool, b: &mut PadButtons) {
        // Leave the entire Back+Start chord for game_bits to mask.
        if self.consume(waiting, b.start) && !b.back {
            b.start = false;
        }
    }
}

/// Mask physical menu and screenshot chords before mapping. Two *other* buttons
/// mapped to Start and Select together are still ordinary gameplay input.
fn game_bits(layout: &Layout, b: &PadButtons, kind: PadKind) -> (u16, u8) {
    let (up, down, left, right) = b.dirs();
    let shot = b.back && b.north;
    let menu = b.back && b.start;
    layout.bits(kind, [
        b.south, b.east, b.west, b.north && !shot, b.l1, b.r1,
        b.back && !shot && !menu, b.start && !menu, up, down, left, right,
    ])
}

/// Keyboard → (held NES bits, turbo bits): arrows, X = A, Z = B, Enter = Start,
/// Right Shift = Select; S = turbo A, A = turbo B.
fn keyboard_bits(pressed: impl Fn(Scancode) -> bool) -> (u8, u8) {
    let mut bits = 0;
    let map = [
        (Scancode::X, pad::A),
        (Scancode::Z, pad::B),
        (Scancode::Return, pad::START),
        (Scancode::RShift, pad::SELECT),
        (Scancode::Up, pad::UP),
        (Scancode::Down, pad::DOWN),
        (Scancode::Left, pad::LEFT),
        (Scancode::Right, pad::RIGHT),
    ];
    for (sc, bit) in map {
        if pressed(sc) {
            bits |= bit;
        }
    }
    let mut turbo = 0;
    if pressed(Scancode::S) {
        turbo |= pad::A;
    }
    if pressed(Scancode::A) {
        turbo |= pad::B;
    }
    (bits, turbo)
}

/// Keyboard → held Mega Drive bits: arrows, Z X C = A B C, A S D = X Y Z, Enter = Start,
/// Right Shift = Mode.
fn md_keyboard_bits(pressed: impl Fn(Scancode) -> bool) -> u16 {
    let map = [
        (Scancode::Up, md_pad::UP),
        (Scancode::Down, md_pad::DOWN),
        (Scancode::Left, md_pad::LEFT),
        (Scancode::Right, md_pad::RIGHT),
        (Scancode::Z, md_pad::A),
        (Scancode::X, md_pad::B),
        (Scancode::C, md_pad::C),
        (Scancode::A, md_pad::X),
        (Scancode::S, md_pad::Y),
        (Scancode::D, md_pad::Z),
        (Scancode::Return, md_pad::START),
        (Scancode::RShift, md_pad::MODE),
    ];
    map.iter().filter(|(sc, _)| pressed(*sc)).fold(0, |bits, (_, bit)| bits | bit)
}

/// Keyboard → (held bits of `system`, NES turbo bits; zero on the Mega Drive).
fn key_bits(system: System, pressed: impl Fn(Scancode) -> bool) -> (u16, u8) {
    match system {
        System::MegaDrive => (md_keyboard_bits(pressed), 0),
        _ => {
            let (held, turbo) = keyboard_bits(pressed);
            (u16::from(held), turbo)
        }
    }
}

/// A gamepad button going down → `Nav` presses. `back_held`: Back is down on that pad, which
/// makes North the screenshot combo instead of `fav`.
fn nav_button(nav: &mut Nav, button: Button, back_held: bool) {
    match button {
        Button::A => nav.confirm = true,
        Button::B => nav.back = true,
        Button::Y if !back_held => nav.fav = true,
        Button::X => nav.search = true,
        Button::LeftShoulder => nav.prev_tab = true,
        Button::RightShoulder => nav.next_tab = true,
        // Back+Start is the menu hold.
        Button::Start if !back_held => nav.options = true,
        _ => {}
    }
}

/// A key going down (not an auto-repeat) → the tab and options presses: Tab = next tab,
/// Shift+Tab = previous tab, Space or the Menu key = `options`.
fn nav_key(nav: &mut Nav, sc: Scancode, shift: bool) {
    match sc {
        Scancode::Tab if shift => nav.prev_tab = true,
        Scancode::Tab => nav.next_tab = true,
        Scancode::Space | Scancode::Application => nav.options = true,
        _ => {}
    }
}

/// Turbo phase: on for 2 polls, off for 2 polls.
#[derive(Default)]
struct Turbo {
    n: u32,
}

impl Turbo {
    fn tick(&mut self) -> bool {
        let on = (self.n / 2) % 2 == 0;
        self.n = self.n.wrapping_add(1);
        on
    }
}

/// Edge + auto-repeat for one held direction.
#[derive(Default)]
struct Repeat {
    held: bool,
    t: Duration,
    next: Duration,
}

impl Repeat {
    fn update(&mut self, down: bool, dt: Duration) -> bool {
        if !down {
            self.held = false;
            return false;
        }
        if !self.held {
            self.held = true;
            self.t = Duration::ZERO;
            self.next = REPEAT_DELAY;
            return true;
        }
        self.t += dt;
        if self.t >= self.next {
            while self.next <= self.t {
                self.next += REPEAT_EVERY;
            }
            return true;
        }
        false
    }
}

/// Back+Start hold timer: fires once after 0.6 s, reports progress while held.
#[derive(Default)]
struct Hold {
    t: Duration,
    fired: bool,
}

impl Hold {
    /// Returns (fired now, progress 0..1; 0 when not held or already fired).
    fn update(&mut self, held: bool, dt: Duration) -> (bool, f32) {
        if !held {
            self.t = Duration::ZERO;
            self.fired = false;
            return (false, 0.0);
        }
        if self.fired {
            return (false, 0.0);
        }
        self.t += dt;
        if self.t >= HOLD_TIME {
            self.fired = true;
            return (true, 0.0);
        }
        (false, self.t.as_secs_f32() / HOLD_TIME.as_secs_f32())
    }
}

/// Per physical controller, before any game-specific mapping. A shoulder already in use for
/// turbo / X / Z must never turn into a save when the player presses Back.
#[derive(Default, PartialEq, Eq)]
enum QuickChord {
    #[default]
    Idle,
    Modifier,
    Loading(Duration),
    /// An existing gameplay press, screenshot, menu hold or press outside active solo play.
    Other,
    /// The chord was used or cancelled. Swallow either release order, without rearming.
    Consumed,
}

#[derive(Default)]
struct QuickPress {
    save: bool,
    load: bool,
    progress: f32,
}

impl QuickChord {
    fn sample(&mut self, b: &mut PadButtons, enabled: bool, dt: Duration, out: &mut QuickPress) {
        let shoulder = b.l1 || b.r1;
        if !b.back && !shoulder {
            // Defer Select/Mode until we know Back wasn't the start of a shortcut.
            b.back = enabled && *self == Self::Modifier && !b.start && !b.north;
            *self = Self::Idle;
            return;
        }

        let clear = enabled && !b.start && !b.north && b.lt < TRIGGER_THRESHOLD;
        match self {
            Self::Idle if !enabled || !b.back => {
                *self = Self::Other;
                return;
            }
            Self::Other if !enabled || !b.back || !shoulder => return,
            Self::Idle | Self::Modifier if enabled && b.back && !shoulder => {
                if b.start || b.north {
                    *self = Self::Other;
                    return;
                }
                *self = Self::Modifier;
            }
            Self::Idle | Self::Modifier if clear && b.back && b.r1 && !b.l1 => {
                out.save = true;
                *self = Self::Consumed;
            }
            Self::Idle | Self::Modifier if clear && b.back && b.l1 && !b.r1 => {
                // The preceding frame interval was not part of this hold.
                *self = Self::Loading(Duration::ZERO);
            }
            Self::Loading(elapsed) if clear && b.back && b.l1 && !b.r1 => {
                *elapsed += dt;
                if *elapsed >= HOLD_TIME {
                    out.load = true;
                    *self = Self::Consumed;
                } else {
                    out.progress = out.progress.max(elapsed.as_secs_f32() / HOLD_TIME.as_secs_f32());
                }
            }
            _ => *self = Self::Consumed,
        }
        b.back = false;
        b.l1 = false;
        b.r1 = false;
        b.start = false;
        b.north = false;
    }
}

/// Player seats. A pad takes a seat with `sit` (its first game button): the free seat it held
/// before (same controller key), else the lowest free one. A pad that drops out keeps its
/// key on the seat, so `rejoin` gives the seat back when it reconnects.
#[derive(Default)]
struct Seats {
    owner: [Option<u32>; 4],
    last_key: [Option<String>; 4],
}

impl Seats {
    fn free_with_key(&self, key: &str) -> Option<usize> {
        (0..4).find(|&s| self.owner[s].is_none() && self.last_key[s].as_deref() == Some(key))
    }

    /// The free seat this key held last, if any.
    fn rejoin(&mut self, id: u32, key: &str) -> Option<usize> {
        let seat = self.free_with_key(key)?;
        // Two indistinguishable unplugged pads: let their first presses decide, not SDL's
        // enumeration order. An identical pad still playing keeps its own seat.
        if (seat + 1..4).any(|s| self.owner[s].is_none() && self.last_key[s].as_deref() == Some(key)) {
            return None;
        }
        self.owner[seat] = Some(id);
        Some(seat)
    }

    /// The free seat this key held last, else the lowest free seat; `None` when all are taken.
    fn sit(&mut self, id: u32, key: &str) -> Option<usize> {
        let seat = self
            .free_with_key(key)
            .or_else(|| self.owner.iter().position(Option::is_none))?;
        self.owner[seat] = Some(id);
        self.last_key[seat] = Some(key.to_owned());
        Some(seat)
    }

    /// Frees the seat of `id`; its key stays for `rejoin`.
    fn release(&mut self, id: u32) -> Option<usize> {
        let seat = self.owner.iter().position(|o| *o == Some(id))?;
        self.owner[seat] = None;
        Some(seat)
    }

    /// Frees every seat and forgets every key.
    fn clear(&mut self) {
        *self = Seats::default();
    }
}

/// The seat owner id of the keyboard (gamepads have SDL's instance ids, counted from 0).
const KEYBOARD: u32 = u32::MAX;

/// The seat the keyboard's keys play on. Alone at a device (`sits` false) it is seat 1,
/// together with whatever gamepad sits there, so either works for one player. Where two or
/// more play at this device online (`sits`), the keyboard is a device like a gamepad: its
/// first game key (`pressed`, while `seating`) takes the lowest free seat, and it has none
/// before that.
fn keyboard_seat(seats: &mut Seats, sits: bool, seat: &mut Option<usize>, seating: bool, pressed: bool) -> Option<usize> {
    if !sits {
        return Some(0);
    }
    if seat.is_none() && seating && pressed {
        *seat = seats.sit(KEYBOARD, "keyboard");
    }
    *seat
}

/// Controller family from what SDL reports: the controller name and SDL's controller type.
/// A Deck's own controls, and on a Deck every Steam virtual gamepad, are `SteamDeck`. This is
/// the answer when Steam publishes nothing about the real controller behind a virtual pad;
/// `pad_identity` overrides it with the slot of `SteamVirtualGamepadInfo` when there is one.
fn kind_from(name: &str, ty: Option<PadKind>, on_deck: bool) -> PadKind {
    let steam_virtual = name.contains("Steam Virtual") || name.contains("Steam Controller");
    if name.contains("Steam Deck") || (on_deck && steam_virtual) {
        return PadKind::SteamDeck;
    }
    ty.unwrap_or(PadKind::Generic)
}

/// Steam Input's virtual Xbox pad, which hides the real controller from SDL.
fn is_steam_virtual(name: &str) -> bool {
    name.contains("Steam Virtual")
}

/// One `[slot N]` section of the file named by `SteamVirtualGamepadInfo`: the real controller
/// behind Steam's virtual gamepad N.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SteamSlot {
    name: String,
    vid: u16,
    pid: u16,
    /// `type=`: `xbox360`, `ps4`, `switchpro`, `steam`, ...
    ty: String,
}

/// `0x054c` or `1356`.
fn parse_id(s: &str) -> Option<u16> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u16::from_str_radix(hex, 16).ok(),
        None => s.parse().ok(),
    }
}

/// Parses Steam's virtual gamepad info: `[slot N]` sections of `key=value` lines. Unknown
/// keys, blank lines, lines before the first section and anything malformed are ignored.
fn parse_steam_info(text: &str) -> Vec<(u32, SteamSlot)> {
    let mut slots: Vec<(u32, SteamSlot)> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(head) = line.strip_prefix('[') {
            let n = head
                .strip_suffix(']')
                .and_then(|h| h.trim().strip_prefix("slot"))
                .and_then(|n| n.trim().parse::<u32>().ok());
            open = n.is_some();
            if let Some(n) = n {
                slots.push((n, SteamSlot::default()));
            }
            continue;
        }
        if !open {
            continue;
        }
        let (Some((key, value)), Some((_, slot))) = (line.split_once('='), slots.last_mut()) else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "name" => slot.name = value.to_owned(),
            "VID" => slot.vid = parse_id(value).unwrap_or(slot.vid),
            "PID" => slot.pid = parse_id(value).unwrap_or(slot.pid),
            "type" => slot.ty = value.to_owned(),
            _ => {}
        }
    }
    slots
}

/// Controller family of a Steam slot: its `type`, else its vendor id.
fn steam_slot_kind(ty: &str, vid: u16) -> PadKind {
    match ty {
        "ps3" | "ps4" | "ps5" => return PadKind::PlayStation,
        "xbox360" | "xboxone" => return PadKind::Xbox,
        "switchpro" => return PadKind::Nintendo,
        "steam" => return PadKind::SteamDeck,
        t if t.starts_with("joycon") => return PadKind::Nintendo,
        _ => {}
    }
    match vid {
        0x054c => PadKind::PlayStation,
        0x045e => PadKind::Xbox,
        0x057e => PadKind::Nintendo,
        0x28de => PadKind::SteamDeck,
        _ => PadKind::Generic,
    }
}

/// Steam's slot number of a virtual pad, from its kernel device name
/// `Microsoft X-Box 360 pad N` (`kernel_device_name`).
fn steam_slot_from_joystick_name(name: &str) -> Option<u32> {
    let rest = &name[name.rfind("pad ")? + 4..];
    let digits = rest.trim_start();
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    digits[..end].parse().ok()
}

/// The kernel's name of the input device behind SDL joystick `index`, from sysfs. SDL's own
/// joystick name will not do: it calls every Steam virtual pad `Steam Virtual Gamepad`.
#[cfg(target_os = "linux")]
fn kernel_device_name(index: u32) -> Option<String> {
    let path = unsafe { sdl2::sys::SDL_JoystickPathForIndex(index as i32) };
    if path.is_null() {
        return None;
    }
    // `/dev/input/event11`: the node name is the same under `/sys/class/input`.
    let path = unsafe { std::ffi::CStr::from_ptr(path) }.to_str().ok()?;
    let node = std::path::Path::new(path).file_name()?;
    let name = std::fs::read_to_string(std::path::Path::new("/sys/class/input").join(node).join("device/name")).ok()?;
    Some(name.trim().to_owned())
}

/// Steam's virtual pads carry their slot only in the Linux kernel name.
#[cfg(not(target_os = "linux"))]
fn kernel_device_name(_index: u32) -> Option<String> {
    None
}

/// Name and kind of the real controller in `slot`; `None` when Steam does not list the slot
/// or gives it no name.
fn steam_identity(slots: &[(u32, SteamSlot)], slot: u32) -> Option<(String, PadKind)> {
    let (_, s) = slots.iter().find(|(n, s)| *n == slot && !s.name.is_empty())?;
    Some((s.name.clone(), steam_slot_kind(&s.ty, s.vid)))
}

/// Name and kind shown for a pad: those of the real controller behind a Steam virtual gamepad
/// when Steam lists it (`steam`), else SDL's name and `kind_from`.
fn pad_identity(
    name: impl Into<String>,
    ty: Option<PadKind>,
    on_deck: bool,
    steam: Option<(String, PadKind)>,
) -> (String, PadKind) {
    let name = name.into();
    match steam {
        Some(real) if is_steam_virtual(&name) => real,
        _ => {
            let kind = kind_from(&name, ty, on_deck);
            (name, kind)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// SDL glue.

// A udev node or Steam mapping can appear *after* SDL's add/focus event. Re-enumerate
// rather than saving a device index, which becomes invalid when another pad goes away.
// The final pass also covers Steam's second pin (4 s).
const RESCAN_MS: [u64; 6] = [0, 100, 350, 1000, 2200, 5200];

#[derive(Default)]
struct Rescan {
    elapsed: Duration,
    next: usize,
}

impl Rescan {
    fn due(&mut self, dt: Duration) -> bool {
        let Some(&ms) = RESCAN_MS.get(self.next) else { return false };
        self.elapsed = self.elapsed.saturating_add(dt);
        if self.elapsed < Duration::from_millis(ms) {
            return false;
        }
        // Never replay missed passes in a burst after a stall.
        self.next = RESCAN_MS.partition_point(|&ms| Duration::from_millis(ms) <= self.elapsed);
        true
    }
}

fn serial_key(vid: u16, serial: &str) -> Option<String> {
    let serial = serial.trim();
    if serial.is_empty() || serial.eq_ignore_ascii_case("unknown") {
        return None;
    }
    // Sony reports the same address in several formats over USB and Bluetooth.
    let mut value = serial.to_ascii_lowercase();
    value.retain(|c| !matches!(c, ':' | '-'));
    if value.bytes().all(|b| b == b'0') || value == "ffffffffffff" {
        return None;
    }
    Some(format!("serial:{vid:04x}:{value}"))
}

fn controller_key(ctrl: &GameController, vid: u16, steam: Option<u32>, joy: &JoystickSubsystem, index: u32, name: &str) -> String {
    // Steam presents identical Xbox devices, including their serial numbers. Only its
    // kernel slot identifies the virtual port; event node numbers are not persistent.
    if let Some(slot) = steam {
        return format!("steam:{slot}");
    }
    let raw = unsafe { sdl2::sys::SDL_GameControllerFromInstanceID(ctrl.instance_id() as i32) };
    if !raw.is_null() {
        let serial = unsafe { sdl2::sys::SDL_GameControllerGetSerial(raw) };
        if !serial.is_null() {
            // SDL owns the string for the lifetime of the open controller.
            if let Ok(value) = unsafe { std::ffi::CStr::from_ptr(serial) }.to_str() {
                if let Some(key) = serial_key(vid, value) {
                    return key;
                }
            }
        }
    }
    let guid = joy.device_guid(index).map(|g| g.string()).unwrap_or_default();
    format!("model:{guid}|{name}")
}

struct Pad {
    ctrl: GameController,
    info: PadInfo,
    hold: Hold,
    quick: QuickChord,
    resume: ResumeGuard,
    /// Screenshot combo held at the previous poll (edge detection).
    shot: bool,
    /// Live lobby activity, including presses released between samples.
    active: bool,
    /// A button-down in this event batch, even if released before sampling.
    pressed: bool,
    /// Reconnect key, independent of the displayed label.
    key: String,
    /// Steam's slot number when this is a Steam virtual gamepad.
    steam_slot: Option<u32>,
}

impl Pad {
    fn id(&self) -> u32 {
        self.ctrl.instance_id()
    }

    fn buttons(&self) -> PadButtons {
        let c = &self.ctrl;
        let axis = |a: Axis| c.axis(a) as f32 / 32767.0;
        PadButtons {
            up: c.button(Button::DPadUp),
            down: c.button(Button::DPadDown),
            left: c.button(Button::DPadLeft),
            right: c.button(Button::DPadRight),
            south: c.button(Button::A),
            east: c.button(Button::B),
            west: c.button(Button::X),
            north: c.button(Button::Y),
            back: c.button(Button::Back),
            start: c.button(Button::Start),
            l1: c.button(Button::LeftShoulder),
            r1: c.button(Button::RightShoulder),
            lx: axis(Axis::LeftX),
            ly: axis(Axis::LeftY),
            lt: axis(Axis::TriggerLeft),
            rt: axis(Axis::TriggerRight),
        }
    }
}

fn sdl_kind(ctrl: &GameController) -> Option<PadKind> {
    use sdl2::sys::SDL_GameControllerType as T;
    // sdl2 0.38 hides the raw pointer; look it up by instance id (owned by `ctrl`).
    let raw = unsafe { sdl2::sys::SDL_GameControllerFromInstanceID(ctrl.instance_id() as i32) };
    if raw.is_null() {
        return None;
    }
    let ty = unsafe { sdl2::sys::SDL_GameControllerGetType(raw) };
    match ty {
        T::SDL_CONTROLLER_TYPE_XBOX360 | T::SDL_CONTROLLER_TYPE_XBOXONE => Some(PadKind::Xbox),
        T::SDL_CONTROLLER_TYPE_PS3 | T::SDL_CONTROLLER_TYPE_PS4 | T::SDL_CONTROLLER_TYPE_PS5 => {
            Some(PadKind::PlayStation)
        }
        T::SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_PRO => Some(PadKind::Nintendo),
        _ => None,
    }
}

/// USB vendor and product id of the SDL device (0 when unknown).
fn sdl_ids(ctrl: &GameController) -> (u16, u16) {
    let raw = unsafe { sdl2::sys::SDL_GameControllerFromInstanceID(ctrl.instance_id() as i32) };
    if raw.is_null() {
        return (0, 0);
    }
    unsafe {
        (
            sdl2::sys::SDL_GameControllerGetVendor(raw),
            sdl2::sys::SDL_GameControllerGetProduct(raw),
        )
    }
}

/// Light bar / player LEDs of a pad: its seat colour and number, or dim white and no number
/// without a seat.
fn show_seat(ctrl: &mut GameController, slot: Option<usize>) {
    let (r, g, b) = slot.map_or(NO_SEAT_RGB, |s| SLOT_RGB[s]);
    let _ = ctrl.set_led(r, g, b);
    let raw = unsafe { sdl2::sys::SDL_GameControllerFromInstanceID(ctrl.instance_id() as i32) };
    if !raw.is_null() {
        unsafe { sdl2::sys::SDL_GameControllerSetPlayerIndex(raw, slot.map_or(-1, |s| s as i32)) };
        if slot.is_some() && ctrl.has_rumble() {
            if let Err(err) = ctrl.set_rumble(12000, 7000, 65) {
                eprintln!("ebobo: gamepad {} rumble: {err}", ctrl.instance_id());
            }
        }
    }
}

/// PlayStation, Xbox and Switch pads work out of the box, USB or Bluetooth, hot-plugged at any
/// time (SDL's HIDAPI PS4/PS5 drivers are enabled via hints before the controller subsystem
/// starts). The game selects the layout. A connected pad has no seat: it takes the
/// lowest free one with its first game button while seating is on, so the pad in the player's
/// hands is player 1 and idle pads (the Deck's own controls next to an external pad) take
/// none. `reset_seats` empties the seats when a game starts; a pad that reconnects during the
/// game gets its seat back at once. The light bar / player LEDs show the seat (1 blue, 2 red,
/// 3 green, 4 pink; dim white without one). Hotkeys and menu navigation work on every pad.
///
/// In Steam's Game Mode every controller arrives as a "Steam Virtual Gamepad". When Steam
/// names the real controllers in the file of the `SteamVirtualGamepadInfo` environment
/// variable, a virtual pad shows the name and kind of the controller in its slot. The file is
/// re-read during discovery and on modification (checked once a second); open pads then
/// change name and kind in place and keep their seats. Without the variable virtual pads
/// keep SDL's name.
/// Every connect prints one `ebobo: gamepad ...` line to stdout.
pub struct Input {
    gc: GameControllerSubsystem,
    joy: JoystickSubsystem,
    clipboard: sdl2::clipboard::ClipboardUtil,
    text_input: sdl2::keyboard::TextInputUtil,
    text_on: bool,
    pads: Vec<Pad>,
    rescan: Rescan,
    // Linux monotonic time excludes suspend. Wall time detects wake even in Game Mode.
    last_poll: SystemTime,
    seats: Seats,
    /// Pads may take seats (a game runs, menu hidden).
    seating: bool,
    solo_shortcuts: bool,
    /// The keyboard takes a seat of its own (`keyboard_seat`), and the one it has.
    keyboard_sits: bool,
    keyboard_at: Option<usize>,
    waiting: bool,
    keyboard_resume: ResumeGuard,
    /// Gamepad used last (instance id, kind); `None` after a keyboard key.
    hint: Option<(u32, PadKind)>,
    turbo: Turbo,
    repeat: [Repeat; 4],
    events: Vec<PadEvent>,
    /// The finger being tracked (`touch_id`, `finger_id`); other fingers are ignored.
    finger: Option<(i64, i64)>,
    /// Path from `SteamVirtualGamepadInfo`; `None` = variable not set.
    steam_info: Option<PathBuf>,
    /// Modification time of that file when it was last read (`None` = unreadable).
    steam_mtime: Option<SystemTime>,
    /// Time since the modification time was last checked.
    steam_checked: Duration,
    /// System whose pad bits `poll` builds.
    system: System,
    layout: Layout,
}

impl Input {
    /// Opens every connected game controller and keeps tracking hot-plugs. Sets the SDL hints
    /// (HIDAPI PS4/PS5 on, background events on) itself, so it must be created before the
    /// game-controller subsystem is first used.
    pub fn new(sdl: &sdl2::Sdl) -> Result<Input, String> {
        for (k, v) in [
            ("SDL_JOYSTICK_HIDAPI_PS4", "1"),
            ("SDL_JOYSTICK_HIDAPI_PS5", "1"),
            ("SDL_JOYSTICK_HIDAPI_PS4_RUMBLE", "1"),
            ("SDL_JOYSTICK_HIDAPI_PS5_RUMBLE", "1"),
            ("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "1"),
            ("SDL_GAMECONTROLLER_USE_BUTTON_LABELS", "0"),
            ("SDL_MAC_CTRL_CLICK_EMULATE_RIGHT_CLICK", "1"),
        ] {
            sdl2::hint::set(k, v);
        }
        // With `SteamDeck` in the environment (Steam sets it on a Deck) SDL opens Steam's
        // keyboard on every SDL_StartTextInput, so it popped up over the library, which keeps
        // text input on for typing a search. Its keys never reach us in Game Mode anyway; the
        // built-in keyboard (osk.rs) takes its place and physical keyboards still type. The
        // bundled SDL 2.26 has no SDL_HINT_ENABLE_SCREEN_KEYBOARD; the X11 driver reads this
        // hint once, when video starts, and nothing else in SDL reads it.
        sdl2::hint::set_with_priority("SteamDeck", "0", &sdl2::hint::Hint::Override);
        let video = sdl.video()?;
        let joy = sdl.joystick()?;
        let gc = sdl.game_controller()?;
        let text_input = video.text_input();
        // SDL2 starts with text input on; only text fields enable it.
        text_input.stop();
        let mut input = Input {
            gc,
            joy,
            clipboard: video.clipboard(),
            text_input,
            text_on: false,
            pads: Vec::new(),
            rescan: Rescan::default(),
            last_poll: SystemTime::now(),
            seats: Seats::default(),
            seating: false,
            solo_shortcuts: false,
            keyboard_sits: false,
            keyboard_at: None,
            waiting: false,
            keyboard_resume: ResumeGuard::default(),
            hint: None,
            turbo: Turbo::default(),
            repeat: Default::default(),
            events: Vec::new(),
            finger: None,
            steam_info: std::env::var_os("SteamVirtualGamepadInfo")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from),
            steam_mtime: None,
            steam_checked: Duration::ZERO,
            system: System::Nes,
            layout: Layout::new(System::Nes, &Profile::default()),
        };
        input.scan(Duration::ZERO, None);
        // Start-up pads are not hot-plug news.
        input.events.clear();
        input.hint = input.pads.first().map(|p| (p.id(), p.info.kind));
        Ok(input)
    }

    fn scan(&mut self, dt: Duration, reason: Option<&str>) {
        if let Some(reason) = reason {
            eprintln!("ebobo: gamepad rescan: {reason}");
            self.rescan = Rescan::default();
        }
        if !self.rescan.due(if reason.is_some() { Duration::ZERO } else { dt }) {
            return;
        }
        while let Some(p) = self.pads.iter().find(|p| !p.ctrl.attached()) {
            self.close(p.id());
        }
        let count = match self.joy.num_joysticks() {
            Ok(count) => count,
            Err(err) => {
                eprintln!("ebobo: gamepad enumerate +{:?}: {err}", self.rescan.elapsed);
                return;
            }
        };
        let slots = self.read_steam_slots();
        for index in 0..count {
            let id = unsafe { sdl2::sys::SDL_JoystickGetDeviceInstanceID(index as i32) };
            if id < 0 {
                eprintln!("ebobo: gamepad index={index}: {}", sdl2::get_error());
                continue;
            }
            if let Some(p) = self.pads.iter_mut().find(|p| p.id() == id as u32) {
                if p.steam_slot.is_none() && is_steam_virtual(&p.info.name) {
                    if let Some(slot) = kernel_device_name(index).and_then(|n| steam_slot_from_joystick_name(&n)) {
                        p.steam_slot = Some(slot);
                        p.key = format!("steam:{slot}");
                        if let Some(seat) = p.info.slot {
                            self.seats.last_key[seat] = Some(p.key.clone());
                        } else {
                            p.info.slot = self.seats.rejoin(p.id(), &p.key);
                            if p.info.slot.is_some() {
                                show_seat(&mut p.ctrl, p.info.slot);
                                self.events.push(PadEvent::Seated(p.info.clone()));
                            }
                        }
                    }
                }
                continue;
            }
            self.open(index, &slots);
        }
        self.refresh_steam_pads(&slots);
    }

    fn open(&mut self, index: u32, slots: &[(u32, SteamSlot)]) {
        if !self.gc.is_game_controller(index) {
            return;
        }
        let started = Instant::now();
        let ctrl = match self.gc.open(index) {
            Ok(ctrl) => ctrl,
            Err(err) => {
                eprintln!("ebobo: gamepad open index={index} +{:?} took {:?}: {err}", self.rescan.elapsed, started.elapsed());
                return;
            }
        };
        let id = ctrl.instance_id();
        if self.pads.iter().any(|p| p.id() == id) {
            return;
        }
        let name = ctrl.name();
        let (vid, pid) = sdl_ids(&ctrl);
        let name = if (vid, pid) == (0x28de, 0x11ff) && !is_steam_virtual(&name) {
            "Steam Virtual Gamepad".to_owned()
        } else {
            name
        };
        let steam_slot = is_steam_virtual(&name)
            .then(|| kernel_device_name(index))
            .flatten()
            .and_then(|n| steam_slot_from_joystick_name(&n));
        let key = controller_key(&ctrl, vid, steam_slot, &self.joy, index, &name);
        let real = steam_slot.and_then(|slot| steam_identity(slots, slot));
        let (name, kind) = pad_identity(name, sdl_kind(&ctrl), crate::config::is_steam_deck(), real);
        let slot = self.seats.rejoin(id, &key);
        let mut ctrl = ctrl;
        show_seat(&mut ctrl, slot);
        self.pads.push(Pad {
            ctrl,
            info: PadInfo { name, kind, slot },
            key,
            steam_slot,
            hold: Hold::default(),
            quick: QuickChord::default(),
            resume: ResumeGuard::default(),
            shot: false,
            active: false,
            pressed: false,
        });
        let info = self.pads[self.pads.len() - 1].info.clone();
        let slot_text = steam_slot.map_or("-".to_owned(), |n| n.to_string());
        let mut out = std::io::stdout().lock();
        let _ = writeln!(
            out,
            "ebobo: gamepad \"{}\" kind={:?} steam_slot={slot_text} vid={vid:04x} pid={pid:04x} id={id} +{:?} took {:?}",
            info.name, info.kind, self.rescan.elapsed, started.elapsed()
        );
        let _ = out.flush();
        self.events.push(PadEvent::Connected(info));
    }

    fn read_steam_slots(&mut self) -> Vec<(u32, SteamSlot)> {
        let Some(path) = &self.steam_info else { return Vec::new() };
        self.steam_checked = Duration::ZERO;
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let Ok(text) = std::fs::read_to_string(path) else {
            self.steam_mtime = None;
            return Vec::new();
        };
        self.steam_mtime = modified;
        parse_steam_info(&text)
    }

    /// Keep a known label while Steam rewrites the file with a slot temporarily missing.
    fn refresh_steam_pads(&mut self, slots: &[(u32, SteamSlot)]) {
        for p in &mut self.pads {
            let Some(slot) = p.steam_slot else { continue };
            let Some((_, real)) = slots.iter().find(|(n, s)| *n == slot && !s.name.is_empty()) else {
                continue;
            };
            let kind = steam_slot_kind(&real.ty, real.vid);
            if p.info.name == real.name && p.info.kind == kind {
                continue;
            }
            eprintln!("ebobo: gamepad {} Steam label {:?} kind={kind:?}", p.id(), real.name);
            p.info.name.clone_from(&real.name);
            p.info.kind = kind;
            if let Some((shown, hint_kind)) = &mut self.hint {
                if *shown == p.ctrl.instance_id() {
                    *hint_kind = kind;
                }
            }
        }
    }

    /// At most once a second: re-reads Steam's info when the file's modification time changed.
    fn watch_steam_info(&mut self, dt: Duration) {
        let Some(path) = &self.steam_info else { return };
        self.steam_checked += dt;
        if self.steam_checked < Duration::from_secs(1) {
            return;
        }
        self.steam_checked = Duration::ZERO;
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if mtime != self.steam_mtime {
            let slots = self.read_steam_slots();
            self.refresh_steam_pads(&slots);
        }
    }

    fn close(&mut self, id: u32) {
        if let Some(i) = self.pads.iter().position(|p| p.id() == id) {
            let pad = self.pads.remove(i);
            eprintln!("ebobo: gamepad {id} disconnected seat={:?}", pad.info.slot);
            self.seats.release(id);
            if self.hint.is_some_and(|(shown, _)| shown == id) {
                self.hint = self.pads.first().map(|p| (p.id(), p.info.kind));
            }
            self.events.push(PadEvent::Disconnected(pad.info));
        }
    }

    /// The system of the game being played (NES until set): `InputFrame::pads` carries its pad
    /// bits from the next poll on. Navigation, hotkeys and seats do not change.
    pub fn set_system(&mut self, system: System, profile: &Profile) {
        self.system = system;
        self.layout = Layout::new(system, profile);
    }

    /// Sample pad save/load chords only during live, foreground solo play.
    pub fn set_solo_shortcuts(&mut self, enabled: bool) {
        self.solo_shortcuts = enabled;
    }

    pub fn set_waiting(&mut self, waiting: bool) {
        self.waiting = waiting;
    }

    /// Lets gamepads take seats: on while a game runs with the menu hidden.
    pub fn set_seating(&mut self, on: bool) {
        self.seating = on;
    }

    /// Every gamepad and the keyboard lose their seats (a game starts); the next one to press
    /// a button is player 1.
    pub fn reset_seats(&mut self) {
        self.seats.clear();
        self.keyboard_at = None;
        for p in &mut self.pads {
            p.info.slot = None;
            show_seat(&mut p.ctrl, None);
        }
    }

    /// Whether the keyboard is a player's device of its own (two or more play at this device
    /// online) or plays seat 1 together with a gamepad (`keyboard_seat`).
    pub fn set_keyboard_sits(&mut self, sits: bool) {
        if !sits && self.keyboard_at.take().is_some() {
            self.seats.release(KEYBOARD);
        }
        self.keyboard_sits = sits;
    }

    /// Drains SDL events. `dt` = time since the previous call (auto-repeat, hold timers);
    /// `to_canvas` maps mouse and touch positions to UI canvas pixels.
    pub fn poll(
        &mut self,
        events: &mut sdl2::EventPump,
        dt: Duration,
        to_canvas: impl Fn(WindowPos) -> Option<(i32, i32)>,
    ) -> InputFrame {
        let mut f = InputFrame::default();
        let now = SystemTime::now();
        let gap = now.duration_since(self.last_poll).unwrap_or_default().max(dt);
        self.last_poll = now;
        let wake = gap > Duration::from_secs(2);
        let mut scan = wake.then_some("wake");
        for p in &mut self.pads {
            p.pressed = false;
            if wake {
                // Time asleep is not evidence that Back+Start stayed down.
                p.hold.t = Duration::ZERO;
            }
        }
        for ev in events.poll_iter() {
            match ev {
                Event::Quit { .. } => f.quit = true,
                Event::Window {
                    win_event: WindowEvent::Close,
                    ..
                } => f.quit = true,
                // Only these events tell about focus: headless runs never get one and keep running.
                Event::Window {
                    win_event: WindowEvent::FocusLost,
                    ..
                } => f.focus = Some(false),
                Event::Window {
                    win_event: WindowEvent::FocusGained,
                    ..
                } => {
                    f.focus = Some(true);
                    scan = Some("focus");
                }
                Event::AppDidEnterForeground { .. } => scan = Some("foreground"),
                Event::DropFile { filename, .. } => f.receive_drop(filename, true),
                Event::DropText { filename, .. } => f.receive_drop(filename, false),
                Event::TextInput { text, .. } if self.text_on => f.text.push_str(&text),
                Event::ControllerDeviceAdded { .. } | Event::JoyDeviceAdded { .. } => scan = Some("add"),
                Event::ControllerDeviceRemoved { which, .. } | Event::JoyDeviceRemoved { which, .. } => {
                    self.close(which);
                    scan = Some("remove");
                }
                Event::ControllerDeviceRemapped { which, .. } => {
                    scan = Some("remap");
                    if let Some(p) = self.pads.iter_mut().find(|p| p.id() == which && p.steam_slot.is_none()) {
                        let name = p.ctrl.name();
                        p.info.kind = kind_from(&name, sdl_kind(&p.ctrl), crate::config::is_steam_deck());
                        p.info.name = name;
                        if self.hint.is_some_and(|(id, _)| id == which) {
                            self.hint = Some((which, p.info.kind));
                        }
                    }
                }
                Event::ControllerButtonUp { which, button: Button::Back | Button::LeftShoulder, .. } => {
                    // A release and a second down can be queued between two polls. Sampling
                    // just the final held bits would count the gap toward a destructive load.
                    if let Some(p) = self.pads.iter_mut().find(|p| p.id() == which) {
                        if matches!(p.quick, QuickChord::Loading(_)) {
                            p.quick = QuickChord::Consumed;
                        }
                    }
                }
                Event::ControllerButtonDown { which, button, .. } => {
                    // An add and the first press can arrive together. Resolve the device
                    // before interpreting Misc1, and ignore queued presses from lost pads.
                    if !self.pads.iter().any(|p| p.id() == which) {
                        self.scan(Duration::ZERO, Some("first press"));
                    }
                    let Some(p) = self.pads.iter_mut().find(|p| p.id() == which && p.ctrl.attached()) else {
                        continue;
                    };
                    p.pressed = true;
                    self.hint = Some((which, p.info.kind));
                    f.pad.used = true;
                    let back_held = p.ctrl.button(Button::Back);
                    if !(self.solo_shortcuts && back_held && matches!(button, Button::LeftShoulder | Button::RightShoulder)) {
                        nav_button(&mut f.nav, button, back_held);
                    }
                    match button {
                        Button::Y if !back_held => f.pad.shift = true,
                        Button::X => f.pad.layout = true,
                        Button::Start if !back_held => f.pad.start = true,
                        Button::Guide => f.menu = true,
                        Button::Touchpad => f.menu = true,
                        // Free on every pad and never pressed by accident: the left stick
                        // moves, the right one does nothing.
                        Button::RightStick => f.menu = true,
                        // Misc1 is Share on Xbox and Capture on Switch pads, but the
                        // microphone mute on a DualSense.
                        Button::Misc1 => {
                            f.screenshot |= p.info.kind != PadKind::PlayStation;
                        }
                        _ => {}
                    }
                }
                Event::KeyDown {
                    scancode: Some(sc),
                    keymod,
                    repeat,
                    ..
                } => {
                    let cmd = keymod.intersects(Mod::LGUIMOD | Mod::RGUIMOD);
                    let ctrl = keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
                    let alt = keymod.intersects(Mod::LALTMOD | Mod::RALTMOD);
                    let shift = keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD);
                    if !repeat {
                        f.key_used = true;
                        self.hint = None;
                    }
                    match sc {
                        Scancode::F11 if !repeat => f.fullscreen = true,
                        Scancode::Return | Scancode::KpEnter if alt => {
                            if !repeat {
                                f.fullscreen = true;
                            }
                        }
                        Scancode::F if cmd && ctrl && !repeat => f.fullscreen = true,
                        Scancode::Q if cmd => f.quit = true,
                        Scancode::V if cmd || ctrl => {
                            f.paste = self
                                .clipboard
                                .clipboard_text()
                                .ok()
                                .filter(|t| !t.is_empty());
                        }
                        Scancode::C if (cmd || ctrl) && !repeat => f.copy = true,
                        Scancode::F5 if !repeat => f.save_state = true,
                        Scancode::F7 if !repeat => f.load_state = true,
                        Scancode::F12 if !repeat => f.screenshot = true,
                        Scancode::Escape if !repeat => {
                            f.menu = true;
                            f.nav.back = true;
                        }
                        Scancode::Backspace => {
                            f.backspace = true;
                            if !repeat {
                                f.nav.back = true;
                            }
                        }
                        Scancode::Return | Scancode::KpEnter if !repeat => f.nav.confirm = true,
                        Scancode::Tab | Scancode::Space | Scancode::Application if !repeat => nav_key(&mut f.nav, sc, shift),
                        _ => {}
                    }
                }
                // Touches also arrive as synthesised mouse events (`which` = SDL_TOUCH_MOUSEID);
                // the finger events below already count them.
                Event::MouseButtonDown { which, .. } | Event::MouseButtonUp { which, .. } | Event::MouseMotion { which, .. }
                    if which == TOUCH_MOUSE_ID => {}
                Event::MouseButtonDown { mouse_btn: MouseButton::Left, x, y, .. } => {
                    f.mouse_moved = true;
                    f.pointer.push(PointerEvent::Down(to_canvas(WindowPos::Point(x as f32, y as f32))));
                }
                Event::MouseButtonUp { mouse_btn: MouseButton::Left, x, y, .. } => {
                    f.mouse_moved = true;
                    f.pointer.push(PointerEvent::Up(to_canvas(WindowPos::Point(x as f32, y as f32))));
                }
                Event::MouseButtonDown { mouse_btn: MouseButton::Right, x, y, .. } => {
                    f.mouse_moved = true;
                    f.pointer.push(PointerEvent::Secondary(to_canvas(WindowPos::Point(x as f32, y as f32))));
                }
                Event::MouseMotion { mousestate, x, y, .. } => {
                    f.mouse_moved = true;
                    if mousestate.left() {
                        f.pointer.push(PointerEvent::Move(to_canvas(WindowPos::Point(x as f32, y as f32))));
                    }
                }
                Event::MouseWheel { which, y, direction, .. } if which != TOUCH_MOUSE_ID && y != 0 => {
                    let y = if direction == sdl2::mouse::MouseWheelDirection::Flipped { -y } else { y };
                    f.pointer.push(PointerEvent::Wheel(y));
                }
                Event::FingerDown { touch_id, finger_id, x, y, .. } if self.finger.is_none() => {
                    self.finger = Some((touch_id, finger_id));
                    f.pointer.push(PointerEvent::Down(to_canvas(WindowPos::Touch(x, y))));
                }
                Event::FingerMotion { touch_id, finger_id, x, y, .. } if self.finger == Some((touch_id, finger_id)) => {
                    f.pointer.push(PointerEvent::Move(to_canvas(WindowPos::Touch(x, y))));
                }
                Event::FingerUp { touch_id, finger_id, x, y, .. } if self.finger == Some((touch_id, finger_id)) => {
                    self.finger = None;
                    f.pointer.push(PointerEvent::Up(to_canvas(WindowPos::Touch(x, y))));
                }
                _ => {}
            }
        }

        // Returning pads reclaim their seats before a new keyboard player can sit.
        self.scan(dt, scan);
        self.watch_steam_info(dt);

        f.turbo_on = self.turbo.tick();
        let ks = events.keyboard_state();
        let (keys, key_turbo) = self.keyboard_resume.keyboard(self.waiting, self.system, |sc| ks.is_scancode_pressed(sc));
        let pressed = keys != 0 || key_turbo != 0;
        if let Some(seat) = keyboard_seat(&mut self.seats, self.keyboard_sits, &mut self.keyboard_at, self.seating, pressed) {
            (f.pads[seat], f.turbo[seat]) = (keys, key_turbo);
        }
        f.rewind = ks.is_scancode_pressed(Scancode::Backspace) && !self.text_on;
        f.fast_forward = ks.is_scancode_pressed(Scancode::Tab);
        let mut dirs = [
            ks.is_scancode_pressed(Scancode::Up),
            ks.is_scancode_pressed(Scancode::Down),
            ks.is_scancode_pressed(Scancode::Left),
            ks.is_scancode_pressed(Scancode::Right),
        ];

        let quick_enabled = self.solo_shortcuts && !wake && f.focus.is_none() && !f.menu
            && !f.save_state && !f.load_state && !f.rewind && f.dropped_file.is_none() && f.dropped_url.is_none()
            && !f.pointer.iter().any(|e| matches!(e, PointerEvent::Up(_)));
        let mut quick = QuickPress::default();
        for p in &mut self.pads {
            let mut b = p.buttons();
            let active = p.pressed || b.active();
            // A held stick on another pad must not override the last button or key.
            if active && !p.active && !f.pad.used && !f.key_used {
                self.hint = Some((p.ctrl.instance_id(), p.info.kind));
            }
            p.active = active;
            let (u, d, l, r) = b.dirs();
            for (acc, v) in dirs.iter_mut().zip([u, d, l, r]) {
                *acc |= v;
            }
            p.quick.sample(&mut b, quick_enabled, dt, &mut quick);
            let (fired, progress) = p.hold.update(b.back && b.start, if wake { Duration::ZERO } else { dt });
            f.menu |= fired;
            f.menu_hold = f.menu_hold.max(progress);
            let (rewind, fast_forward, shot) = pad_hotkeys(&b);
            f.rewind |= rewind;
            f.fast_forward |= fast_forward;
            f.screenshot |= shot && !p.shot;
            p.shot = shot;
            p.resume.pad(self.waiting, &mut b);
            let (held, turbo) = game_bits(&self.layout, &b, p.info.kind);
            if p.info.slot.is_none() && self.seating && (held != 0 || turbo != 0) {
                if let Some(slot) = self.seats.sit(p.ctrl.instance_id(), &p.key) {
                    p.info.slot = Some(slot);
                    show_seat(&mut p.ctrl, Some(slot));
                    self.events.push(PadEvent::Seated(p.info.clone()));
                }
            }
            if let Some(slot) = p.info.slot {
                f.pads[slot] |= held;
                f.turbo[slot] |= turbo;
            }
        }

        // Don't resolve competing controllers by their connection order.
        if !(f.menu || f.rewind || (quick.save && quick.load)) {
            f.save_state |= quick.save;
            f.load_state |= quick.load;
            if !f.save_state && !f.load_state {
                f.load_hold = quick.progress;
            }
        }

        let [up, down, left, right] = dirs;
        f.nav.up = self.repeat[0].update(up, dt);
        f.nav.down = self.repeat[1].update(down, dt);
        f.nav.left = self.repeat[2].update(left, dt);
        f.nav.right = self.repeat[3].update(right, dt);

        f.gamepads = self.pads.len();
        f.seated = self.pads.iter().filter(|p| p.info.slot.is_some()).count();
        f.hint_kind = self.hint.map(|(_, kind)| kind);
        f.pad_events = std::mem::take(&mut self.events);
        f
    }

    /// Enables SDL text input while a text field has focus (shows the on-screen keyboard where
    /// the platform has one).
    pub fn set_text_input(&mut self, on: bool) {
        if on == self.text_on {
            return;
        }
        self.text_on = on;
        if on {
            self.text_input.start();
        } else {
            self.text_input.stop();
        }
    }

    /// Puts `text` on the system clipboard (Cmd+C / Ctrl+C on a screen with something to copy).
    pub fn copy_text(&mut self, text: &str) -> bool {
        if let Err(err) = self.clipboard.set_clipboard_text(text) {
            eprintln!("ebobo: clipboard: {err}");
            return false;
        }
        true
    }

    /// Connection order, including unseated pads. The instance id distinguishes twins;
    /// activity covers the last poll only and never claims a seat.
    pub fn pad_test(&self) -> impl Iterator<Item = (u32, &PadInfo, bool)> + '_ {
        self.pads.iter().map(|p| (p.id(), &p.info, p.active))
    }

    /// Connected controllers: seated ones in seat order, then the rest in connect order.
    pub fn pads(&self) -> Vec<PadInfo> {
        let mut v: Vec<PadInfo> = self.pads.iter().map(|p| p.info.clone()).collect();
        v.sort_by_key(|p| p.slot.unwrap_or(usize::MAX));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn input_positional_mapping() {
        let one = |f: fn(&mut PadButtons)| {
            let mut b = PadButtons::default();
            f(&mut b);
            b
        };
        let (south, east) = (one(|b| b.south = true), one(|b| b.east = true));
        let (west, north) = (one(|b| b.west = true), one(|b| b.north = true));

        let nes = Layout::new(System::Nes, &Profile::default());
        let pad_bits = |b: &PadButtons, kind| {
            let (held, turbo) = game_bits(&nes, b, kind);
            (u8::try_from(held).unwrap(), turbo)
        };
        // Bottom and top = A, left and right = B.
        for kind in [PadKind::Xbox, PadKind::PlayStation, PadKind::SteamDeck, PadKind::Generic] {
            assert_eq!(pad_bits(&south, kind), (pad::A, 0));
            assert_eq!(pad_bits(&north, kind), (pad::A, 0));
            assert_eq!(pad_bits(&west, kind), (pad::B, 0));
            assert_eq!(pad_bits(&east, kind), (pad::B, 0));
        }
        // Nintendo: the printed A (right) and Y (left) = A, B (bottom) and X (top) = B.
        assert_eq!(pad_bits(&east, PadKind::Nintendo), (pad::A, 0));
        assert_eq!(pad_bits(&west, PadKind::Nintendo), (pad::A, 0));
        assert_eq!(pad_bits(&south, PadKind::Nintendo), (pad::B, 0));
        assert_eq!(pad_bits(&north, PadKind::Nintendo), (pad::B, 0));

        // Shoulders are turbo: they land in the turbo bits and never in the held ones.
        let (l1, r1) = (one(|b| b.l1 = true), one(|b| b.r1 = true));
        for kind in [PadKind::Xbox, PadKind::Nintendo] {
            assert_eq!(pad_bits(&l1, kind), (0, pad::B));
            assert_eq!(pad_bits(&r1, kind), (0, pad::A));
            // Held and turbo of the same button stay apart.
            let b = PadButtons { l1: true, r1: true, back: true, ..Default::default() };
            assert_eq!(pad_bits(&b, kind), (pad::SELECT, pad::A | pad::B));

            let b = PadButtons { back: true, start: true, ..Default::default() };
            assert_eq!(pad_bits(&b, kind), (0, 0));
            let b = PadButtons { lx: -0.6, ly: 0.4, up: true, ..Default::default() };
            assert_eq!(pad_bits(&b, kind), (pad::LEFT | pad::UP, 0));
        }

        assert!(!PadButtons::default().active());
        assert!(l1.active() && south.active());
        assert!(PadButtons { lx: 0.6, ..Default::default() }.active());
        assert!(PadButtons { rt: 0.9, ..Default::default() }.active());
    }

    fn sample_quick(chord: &mut QuickChord, mut b: PadButtons, ms: u64) -> QuickPress {
        let mut out = QuickPress::default();
        chord.sample(&mut b, true, MS(ms), &mut out);
        for system in [System::Nes, System::MegaDrive] {
            let layout = Layout::new(system, &Profile::default());
            assert_eq!(game_bits(&layout, &b, PadKind::Xbox), (0, 0), "leaked {system:?} input");
        }
        assert!(!b.back && !b.start && !b.north);
        out
    }

    #[test]
    fn input_quick_save_is_one_press_even_if_modifier_is_released_first() {
        let back = PadButtons { back: true, ..Default::default() };
        let save = PadButtons { r1: true, ..back };
        let mut chord = QuickChord::default();
        sample_quick(&mut chord, back, 16);
        assert!(sample_quick(&mut chord, save, 16).save);
        for b in [save, PadButtons { back: false, ..save }, save, back, PadButtons::default()] {
            let press = sample_quick(&mut chord, b, 800);
            assert!(!press.save && !press.load);
        }
        assert!(sample_quick(&mut chord, save, 16).save);
    }

    #[test]
    fn input_quick_load_requires_continuous_hold_on_one_pad() {
        let load = PadButtons { back: true, l1: true, ..Default::default() };
        let mut chord = QuickChord::default();
        assert!(!sample_quick(&mut chord, load, 800).load);
        let half = sample_quick(&mut chord, load, 300);
        assert_eq!(half.progress, 0.5);
        assert!(!sample_quick(&mut chord, load, 299).load);
        assert!(sample_quick(&mut chord, load, 1).load);
        assert!(!sample_quick(&mut chord, load, 700).load);
        for cancel in [
            PadButtons { l1: false, ..load },
            PadButtons { back: false, ..load },
            PadButtons { r1: true, ..load },
            PadButtons { start: true, ..load },
            PadButtons { north: true, ..load },
        ] {
            let mut chord = QuickChord::default();
            sample_quick(&mut chord, load, 16);
            sample_quick(&mut chord, load, 599);
            let press = sample_quick(&mut chord, cancel, 16);
            assert!(!press.save && !press.load);
            assert!(!sample_quick(&mut chord, load, 600).load);
        }
        // Losing focus, opening a menu or waking can't finish a stale press.
        let mut interrupted = QuickChord::default();
        sample_quick(&mut interrupted, load, 16);
        let mut b = load;
        let mut out = QuickPress::default();
        interrupted.sample(&mut b, false, MS(3000), &mut out);
        assert!(!out.load && !out.save && !b.active());
        assert!(!sample_quick(&mut interrupted, load, 600).load);
    }

    #[test]
    fn input_quick_preserves_play_and_does_not_save_during_turbo() {
        let mut chord = QuickChord::default();
        let mut out = QuickPress::default();
        let back = PadButtons { back: true, ..Default::default() };
        sample_quick(&mut chord, back, 16);
        let mut release = PadButtons::default();
        chord.sample(&mut release, true, MS(16), &mut out);
        let nes = Layout::new(System::Nes, &Profile::default());
        let md = Layout::new(System::MegaDrive, &Profile::default());
        assert_eq!(game_bits(&nes, &release, PadKind::Xbox), (u16::from(pad::SELECT), 0));
        assert_eq!(game_bits(&md, &release, PadKind::Xbox), (md_pad::MODE, 0));
        sample_quick(&mut chord, PadButtons::default(), 16);
        let mut turbo = PadButtons { r1: true, ..Default::default() };
        chord.sample(&mut turbo, true, MS(16), &mut out);
        assert_eq!(game_bits(&nes, &turbo, PadKind::Xbox), (0, pad::A));
        let combo = PadButtons { r1: true, ..back };
        assert!(!sample_quick(&mut chord, combo, 16).save);
        // Netplay still handles every game button as before, held or tapped.
        let mut net = QuickChord::default();
        for mut b in [back, combo, PadButtons { l1: true, ..back }] {
            let original = b;
            net.sample(&mut b, false, MS(700), &mut out);
            assert_eq!(b, original);
        }
        assert!(!out.save && !out.load);
    }

    #[test]
    fn input_trigger_hotkeys() {
        assert_eq!(pad_hotkeys(&PadButtons::default()), (false, false, false));
        let b = PadButtons { lt: 0.8, ..Default::default() };
        assert_eq!(pad_hotkeys(&b), (true, false, false));
        let b = PadButtons { rt: 1.0, lt: 0.3, ..Default::default() };
        assert_eq!(pad_hotkeys(&b), (false, true, false));
        let b = PadButtons { back: true, north: true, south: true, ..Default::default() };
        assert_eq!(pad_hotkeys(&b), (false, false, true));
        // The combo is hidden from the game; other buttons pass through.
        let kind = PadKind::Xbox;
        let b = PadButtons { back: true, north: true, west: true, ..Default::default() };
        let nes = Layout::new(System::Nes, &Profile::default());
        let md = Layout::new(System::MegaDrive, &Profile::default());
        assert_eq!(game_bits(&nes, &b, kind), (u16::from(pad::B), 0));
        let overlap = PadButtons { start: true, ..b };
        assert_eq!(game_bits(&nes, &overlap, kind), (u16::from(pad::B), 0));
        assert_eq!(game_bits(&md, &overlap, kind), (md_pad::A, 0));
        // Without Back, North is A.
        let b = PadButtons { north: true, west: true, ..Default::default() };
        assert_eq!(game_bits(&nes, &b, kind), (u16::from(pad::A | pad::B), 0));
        let b = PadButtons { back: true, ..Default::default() };
        assert_eq!(game_bits(&nes, &b, kind), (u16::from(pad::SELECT), 0));
        // Triggers never reach the NES pad.
        let b = PadButtons { lt: 1.0, rt: 1.0, ..Default::default() };
        assert_eq!(game_bits(&nes, &b, kind), (0, 0));
    }

    #[test]
    fn input_keyboard_map() {
        let only = |k: Scancode| move |sc: Scancode| sc == k;
        assert_eq!(keyboard_bits(only(Scancode::X)), (pad::A, 0));
        assert_eq!(keyboard_bits(only(Scancode::Z)), (pad::B, 0));
        assert_eq!(keyboard_bits(only(Scancode::Return)), (pad::START, 0));
        assert_eq!(keyboard_bits(only(Scancode::RShift)), (pad::SELECT, 0));
        assert_eq!(keyboard_bits(only(Scancode::Up)), (pad::UP, 0));
        assert_eq!(keyboard_bits(only(Scancode::Down)), (pad::DOWN, 0));
        assert_eq!(keyboard_bits(only(Scancode::Left)), (pad::LEFT, 0));
        assert_eq!(keyboard_bits(only(Scancode::Right)), (pad::RIGHT, 0));
        // Turbo keys land in the turbo bits and never in the held ones.
        assert_eq!(keyboard_bits(only(Scancode::S)), (0, pad::A));
        assert_eq!(keyboard_bits(only(Scancode::A)), (0, pad::B));
        assert_eq!(keyboard_bits(|sc| matches!(sc, Scancode::S | Scancode::A | Scancode::Left)), (pad::LEFT, pad::A | pad::B));
    }

    #[test]
    fn input_solo_pads_expand_turbo_on_the_local_phase() {
        let w = |bits: u8| u16::from(bits);
        let mut f = InputFrame { pads: [w(pad::LEFT), w(pad::A), 0, 0], turbo: [pad::A, pad::B, 0, pad::A | pad::B], ..Default::default() };
        assert_eq!(f.solo_pads(), [w(pad::LEFT), w(pad::A), 0, 0]);
        f.turbo_on = true;
        assert_eq!(f.solo_pads(), [w(pad::LEFT | pad::A), w(pad::A | pad::B), 0, w(pad::A | pad::B)]);
        // The frame itself keeps held and turbo apart for netplay.
        assert_eq!(f.pads, [w(pad::LEFT), w(pad::A), 0, 0]);
    }

    #[test]
    fn input_turbo_toggles_every_two_polls() {
        let mut t = Turbo::default();
        let seq: Vec<bool> = (0..8).map(|_| t.tick()).collect();
        assert_eq!(seq, [true, true, false, false, true, true, false, false]);
    }

    #[test]
    fn input_auto_repeat_timing() {
        let mut r = Repeat::default();
        assert!(r.update(true, MS(16)));
        let mut fires = Vec::new();
        let mut t = 0;
        for _ in 0..60 {
            t += 10;
            if r.update(true, MS(10)) {
                fires.push(t);
            }
        }
        assert_eq!(fires, [400, 480, 560]);
        assert!(!r.update(false, MS(10)));
        assert!(r.update(true, MS(10)));
    }

    #[test]
    fn input_back_start_hold_fires_once_and_masks() {
        let mut h = Hold::default();
        let mut fired = 0;
        let mut last_progress = 0.0;
        for i in 1..=100 {
            let (f, p) = h.update(true, MS(10));
            if f {
                fired += 1;
                assert_eq!(i, 60);
            } else if i < 60 {
                assert!(p > last_progress && p < 1.0);
                last_progress = p;
            }
        }
        assert_eq!(fired, 1);
        assert_eq!(h.update(false, MS(10)), (false, 0.0));
        let nes = Layout::new(System::Nes, &Profile::default());
        let start = PadButtons { start: true, ..Default::default() };
        assert_eq!(game_bits(&nes, &start, PadKind::Xbox), (u16::from(pad::START), 0));
        let b = PadButtons { back: true, south: true, ..start };
        assert_eq!(game_bits(&nes, &b, PadKind::Xbox), (u16::from(pad::A), 0));
    }

    #[test]
    fn input_keyboard_takes_its_own_seat_only_where_several_play() {
        // One player at the device: the keyboard is seat 1 whoever else sits there.
        let mut s = Seats::default();
        let mut at = None;
        assert_eq!(s.sit(10, "pad"), Some(0));
        assert_eq!(keyboard_seat(&mut s, false, &mut at, true, true), Some(0));
        assert_eq!(s.sit(11, "pad2"), Some(1), "it took no seat");

        // Several players: no seat before its first game key, and none taken with the menu up.
        let mut s = Seats::default();
        let mut at = None;
        assert_eq!(keyboard_seat(&mut s, true, &mut at, true, false), None);
        assert_eq!(keyboard_seat(&mut s, true, &mut at, false, true), None);
        // A gamepad pressed first is player 1, the keyboard player 2, and it keeps that seat.
        assert_eq!(s.sit(10, "pad"), Some(0));
        assert_eq!(keyboard_seat(&mut s, true, &mut at, true, true), Some(1));
        assert_eq!(keyboard_seat(&mut s, true, &mut at, true, false), Some(1));
        assert_eq!(s.sit(11, "pad2"), Some(2));

        // The keyboard pressed first is player 1 and the gamepad after it player 2.
        let mut s = Seats::default();
        let mut at = None;
        assert_eq!(keyboard_seat(&mut s, true, &mut at, true, true), Some(0));
        assert_eq!(s.sit(10, "pad"), Some(1));
    }

    #[test]
    fn input_seats_go_in_order_of_first_press() {
        let mut s = Seats::default();
        // Nothing to get back before anyone sat.
        assert_eq!(s.rejoin(10, "deck"), None);
        assert_eq!(s.sit(11, "ps5"), Some(0));
        assert_eq!(s.sit(10, "deck"), Some(1));
        assert_eq!(s.sit(12, "xbox"), Some(2));
        assert_eq!(s.sit(13, "switch"), Some(3));
        assert_eq!(s.sit(14, "other"), None);
        assert_eq!(s.release(10), Some(1));
        assert_eq!(s.sit(14, "other"), Some(1));
        assert_eq!(s.release(99), None);
    }

    #[test]
    fn input_drop_preserves_paths_and_separates_invites() {
        let mut f = InputFrame::default();
        f.receive_drop(r"C:\Games\Demo.nes".into(), true);
        f.receive_drop(" ebobo://join/ABCDE\r\n".into(), false);
        f.receive_drop("unrelated text".into(), false);
        f.receive_drop("https://example.org/".into(), false);
        assert_eq!(f.dropped_url.as_deref(), Some("ebobo://join/ABCDE"));
        f.receive_drop("EBOBO://join/FGHIJ".into(), true);
        assert_eq!(f.dropped_url.as_deref(), Some("EBOBO://join/FGHIJ"));
        assert_eq!(f.dropped_file, Some(PathBuf::from(r"C:\Games\Demo.nes")));
    }

    #[test]
    fn input_retry_survives_slow_frames_then_stops() {
        let mut scan = Rescan::default();
        assert!(scan.due(MS(0)));
        assert!(!scan.due(MS(16)));
        assert!(scan.due(MS(1200)));
        assert!(!scan.due(MS(16)), "do not replay stale retries");
        assert!(scan.due(MS(4300)), "catch late Steam pin");
        assert!(!scan.due(MS(10000)));
    }

    #[test]
    fn input_identical_pads_return_in_reverse_order() {
        let mut seats = Seats::default();
        let a = serial_key(0x054c, "AB:CD:01:02:03:04").unwrap();
        let b = serial_key(0x054c, "AB:CD:01:02:03:05").unwrap();
        assert_eq!(seats.sit(10, &a), Some(0));
        assert_eq!(seats.sit(11, &b), Some(1));
        seats.release(10);
        seats.release(11);
        assert_eq!(seats.rejoin(12, &b), Some(1));
        assert_eq!(seats.rejoin(13, &serial_key(0x054c, "abcd01020304").unwrap()), Some(0));
        assert_eq!(serial_key(0x054c, "00:00:00:00:00:00"), None);

        seats.clear();
        seats.sit(10, "model");
        seats.sit(11, "model");
        seats.release(10);
        seats.release(11);
        assert_eq!(seats.rejoin(12, "model"), None);
        assert_eq!(seats.rejoin(13, "model"), None);
        assert_eq!(seats.sit(13, "model"), Some(0));
        assert_eq!(seats.sit(12, "model"), Some(1));
    }

    #[test]
    fn input_seat_back_on_reconnect() {
        let mut s = Seats::default();
        assert_eq!(s.sit(10, "ps5"), Some(0));
        assert_eq!(s.sit(11, "xbox"), Some(1));
        assert_eq!(s.release(11), Some(1));
        // Another pad gets no seat by plugging in; the same pad gets its own back.
        assert_eq!(s.rejoin(12, "switch"), None);
        assert_eq!(s.rejoin(13, "xbox"), Some(1));
        // Its seat is taken: nothing to rejoin.
        assert_eq!(s.rejoin(14, "xbox"), None);
        // `sit` prefers the old seat over a lower free one.
        assert_eq!(s.release(10), Some(0));
        assert_eq!(s.release(13), Some(1));
        assert_eq!(s.sit(15, "xbox"), Some(1));
        assert_eq!(s.sit(16, "switch"), Some(0));
        // `clear` forgets the keys: the former seat-2 pad sits first and is player 1.
        s.clear();
        assert_eq!(s.rejoin(17, "xbox"), None);
        assert_eq!(s.sit(17, "xbox"), Some(0));
    }

    /// Needs SDL: run with `SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy` and `--ignored`.
    #[test]
    #[ignore]
    fn input_virtual_pad_recovers_missed_add_and_remove() {
        use sdl2::sys;
        let sdl = sdl2::init().unwrap();
        let mut input = Input::new(&sdl).unwrap();
        let mut pump = sdl.event_pump().unwrap();
        let index = unsafe {
            sys::SDL_JoystickAttachVirtual(sys::SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER, 6, 15, 0)
        };
        assert!(index >= 0);
        let id = unsafe { sys::SDL_JoystickGetDeviceInstanceID(index) } as u32;
        // The driver came up after the first pass, without an add event reaching Input.
        pump.poll_iter().for_each(drop);
        let f = input.poll(&mut pump, MS(150), |_| None);
        assert!(f.pad_events.iter().any(|e| matches!(e, PadEvent::Connected(_))));
        assert_eq!(input.pad_test().filter(|(i, _, _)| *i == id).count(), 1);
        assert_eq!(unsafe { sys::SDL_JoystickDetachVirtual(index) }, 0);
        pump.poll_iter().for_each(drop);
        let f = input.poll(&mut pump, MS(3000), |_| None);
        assert!(f.pad_events.iter().any(|e| matches!(e, PadEvent::Disconnected(_))));
        assert!(!input.pad_test().any(|(i, _, _)| i == id));
        // A button event still queued after unplug cannot activate a menu item.
        sdl.event().unwrap().push_event(Event::ControllerButtonDown {
            timestamp: 0,
            which: id,
            button: Button::A,
        }).unwrap();
        let f = input.poll(&mut pump, MS(16), |_| None);
        assert!(!f.nav.confirm && !f.pad.used);
    }

    #[test]
    #[ignore]
    fn input_virtual_pads_sit_by_first_press() {
        use sdl2::sys;
        let sdl = sdl2::init().unwrap();
        let mut input = Input::new(&sdl).unwrap();
        let mut pump = sdl.event_pump().unwrap();
        let ids: Vec<i32> = (0..2)
            .map(|_| unsafe {
                let index = sys::SDL_JoystickAttachVirtual(sys::SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER, 6, 15, 0);
                assert!(index >= 0);
                sys::SDL_JoystickGetDeviceInstanceID(index)
            })
            .collect();
        let mut poll = |input: &mut Input| input.poll(&mut pump, MS(16), |_| None);
        let press = |id: i32, button: Button, down: bool| unsafe {
            let joy = sys::SDL_JoystickFromInstanceID(id);
            assert!(!joy.is_null());
            assert_eq!(sys::SDL_JoystickSetVirtualButton(joy, button as i32, down as u8), 0);
        };
        let opened = |input: &Input| ids.iter().all(|id| input.pads.iter().any(|p| p.id() as i32 == *id));
        for _ in 0..20 {
            if opened(&input) {
                break;
            }
            poll(&mut input);
        }
        assert!(opened(&input));
        let (first, second) = (ids[0], ids[1]);

        // Seating off (menu): a press seats nobody.
        press(second, Button::A, true);
        let f = poll(&mut input);
        assert_eq!((f.pads, f.seated), ([0; 4], 0));
        let activity = |input: &Input| input.pad_test().map(|(id, _, held)| (id as i32, held)).collect::<Vec<_>>();
        assert_eq!(activity(&input), [(first, false), (second, true)]);
        let f = input.poll(&mut pump, MS(3000), |_| None);
        assert_eq!(activity(&input), [(first, false), (second, true)]);
        assert!(f.pad_events.is_empty(), "wake duplicated an existing pad");
        let mut poll = |input: &mut Input| input.poll(&mut pump, MS(16), |_| None);

        input.set_seating(true);
        let f = poll(&mut input);
        assert_eq!((f.pads[0], f.seated), (u16::from(pad::A), 1));
        assert!(f.pad_events.iter().any(|e| matches!(e, PadEvent::Seated(p) if p.slot == Some(0))));

        press(first, Button::X, true);
        let f = poll(&mut input);
        assert_ne!(f.pads[1] & u16::from(pad::B), 0);
        assert_eq!(f.seated, 2);
        assert_eq!(input.hint.map(|h| h.0), Some(first as u32));
        poll(&mut input);
        assert_eq!(input.hint.map(|h| h.0), Some(first as u32), "older held pad stole the glyphs");

        press(first, Button::X, false);
        press(second, Button::A, false);
        poll(&mut input);
        input.reset_seats();
        assert!(input.pads().iter().all(|p| p.slot.is_none()));
        press(first, Button::A, true);
        let f = poll(&mut input);
        assert_eq!((f.pads[0], f.seated), (u16::from(pad::A), 1));

        // A held turbo button seats a pad too, and shows up in `turbo` only, on every poll.
        press(second, Button::RightShoulder, true);
        for _ in 0..4 {
            let f = poll(&mut input);
            assert_eq!((f.pads[1], f.turbo[1], f.seated), (0, pad::A, 2));
            assert_eq!(f.solo_pads()[1], if f.turbo_on { u16::from(pad::A) } else { 0 });
        }
        press(second, Button::RightShoulder, false);

        // The menu: a click of the right stick at once; Back+Start once, after 0.6 s, also
        // from a pad without a seat, and the game sees neither button meanwhile.
        press(first, Button::A, false);
        press(first, Button::RightStick, true);
        assert!(poll(&mut input).menu);
        press(first, Button::RightStick, false);
        press(second, Button::Back, true);
        press(second, Button::Start, true);
        let frames: Vec<InputFrame> = (0..60).map(|_| poll(&mut input)).collect();
        let fired: Vec<usize> = frames.iter().enumerate().filter(|(_, f)| f.menu).map(|(i, _)| i).collect();
        assert_eq!(fired, [37]);
        assert!(frames.iter().all(|f| f.pads == [0; 4]));
    }

    #[test]
    fn input_mega_drive_pad_mapping() {
        let md = Layout::new(System::MegaDrive, &Profile::default());
        let cases: [(fn(&mut PadButtons), u16); 14] = [
            (|b| b.up = true, md_pad::UP),
            (|b| b.down = true, md_pad::DOWN),
            (|b| b.left = true, md_pad::LEFT),
            (|b| b.right = true, md_pad::RIGHT),
            (|b| b.west = true, md_pad::A),
            (|b| b.south = true, md_pad::B),
            (|b| b.east = true, md_pad::C),
            (|b| b.l1 = true, md_pad::X),
            (|b| b.north = true, md_pad::Y),
            (|b| b.r1 = true, md_pad::Z),
            (|b| b.start = true, md_pad::START),
            (|b| b.back = true, md_pad::MODE),
            (|b| (b.lx, b.ly) = (-0.6, 0.7), md_pad::LEFT | md_pad::DOWN),
            (|b| (b.lt, b.rt) = (1.0, 1.0), 0),
        ];
        // By position on every pad, Nintendo ones included; never any turbo.
        for kind in [PadKind::Xbox, PadKind::Nintendo, PadKind::PlayStation, PadKind::SteamDeck, PadKind::Generic] {
            for (i, (press, bits)) in cases.iter().enumerate() {
                let mut b = PadButtons::default();
                press(&mut b);
                assert_eq!(game_bits(&md, &b, kind), (*bits, 0), "case {i} {kind:?}");
            }
            let all = PadButtons { west: true, south: true, east: true, north: true, l1: true, r1: true, ..Default::default() };
            let six = md_pad::A | md_pad::B | md_pad::C | md_pad::X | md_pad::Y | md_pad::Z;
            assert_eq!(game_bits(&md, &all, kind), (six, 0));
        }
        // The screenshot combo hides Mode and Y; triggers stay hotkeys.
        let b = PadButtons { back: true, north: true, west: true, lt: 1.0, ..Default::default() };
        assert_eq!(game_bits(&md, &b, PadKind::Xbox), (md_pad::A, 0));
        assert_eq!(pad_hotkeys(&b), (true, false, true));
    }

    #[test]
    fn input_nes_bits_do_not_change_with_the_dispatch() {
        let w = |bits: u8| u16::from(bits);
        let b = PadButtons { south: true, west: true, l1: true, r1: true, back: true, up: true, ..Default::default() };
        let nes = Layout::new(System::Nes, &Profile::default());
        assert_eq!(game_bits(&nes, &b, PadKind::Xbox), (w(pad::A | pad::B | pad::SELECT | pad::UP), pad::A | pad::B));
        let b = PadButtons { east: true, ..Default::default() };
        assert_eq!(game_bits(&nes, &b, PadKind::Nintendo), (w(pad::A), 0));
        assert_eq!(game_bits(&nes, &b, PadKind::Xbox), (w(pad::B), 0));
        let keys = |sc: Scancode| matches!(sc, Scancode::X | Scancode::S | Scancode::A | Scancode::Return);
        assert_eq!(key_bits(System::Nes, keys), (w(pad::A | pad::START), pad::A | pad::B));
        // The same keys are B, X, Y and Start on the Mega Drive.
        assert_eq!(key_bits(System::MegaDrive, keys), (md_pad::B | md_pad::X | md_pad::Y | md_pad::START, 0));
    }

    #[test]
    fn input_mega_drive_keyboard_map() {
        for (key, bit) in [
            (Scancode::Up, md_pad::UP),
            (Scancode::Down, md_pad::DOWN),
            (Scancode::Left, md_pad::LEFT),
            (Scancode::Right, md_pad::RIGHT),
            (Scancode::Z, md_pad::A),
            (Scancode::X, md_pad::B),
            (Scancode::C, md_pad::C),
            (Scancode::A, md_pad::X),
            (Scancode::S, md_pad::Y),
            (Scancode::D, md_pad::Z),
            (Scancode::Return, md_pad::START),
            (Scancode::RShift, md_pad::MODE),
            (Scancode::LShift, 0),
            (Scancode::Tab, 0),
        ] {
            assert_eq!(key_bits(System::MegaDrive, |sc| sc == key), (bit, 0), "{key:?}");
        }
    }

    #[test]
    fn input_mode_start_is_masked_on_the_mega_drive() {
        let md = Layout::new(System::MegaDrive, &Profile::default());
        let b = PadButtons { back: true, start: true, south: true, ..Default::default() };
        assert_eq!(game_bits(&md, &b, PadKind::Xbox), (md_pad::B, 0));
        let b = PadButtons { start: true, east: true, ..Default::default() };
        assert_eq!(game_bits(&md, &b, PadKind::Xbox), (md_pad::START | md_pad::C, 0));
        // Mega Drive LEFT | RIGHT coincides with NES Select+Start, not the physical chord.
        let b = PadButtons { left: true, right: true, ..Default::default() };
        assert_eq!(game_bits(&md, &b, PadKind::Xbox), (md_pad::LEFT | md_pad::RIGHT, 0));
    }

    #[test]
    fn input_remap_masks_physical_shortcuts_not_game_actions() {
        use crate::app::remap::Action::*;
        let mut profile = Profile::default();
        profile.buttons[..8].copy_from_slice(&[Select, Start, TurboA, B, Off, A, TurboB, B]);
        let nes = Layout::new(System::Nes, &profile);
        let b = PadButtons { south: true, east: true, west: true, l1: true, ..Default::default() };
        let expected = (u16::from(pad::SELECT | pad::START), pad::A);
        assert_eq!(game_bits(&nes, &b, PadKind::Nintendo), expected);
        for b in [PadButtons { back: true, north: true, ..b }, PadButtons { back: true, start: true, ..b }] {
            assert_eq!(game_bits(&nes, &b, PadKind::Xbox), expected);
        }
        let mut quick = QuickChord::default();
        let mut chord = PadButtons { back: true, r1: true, ..Default::default() };
        let mut out = QuickPress::default();
        quick.sample(&mut chord, true, MS(16), &mut out);
        assert!(out.save);
        assert_eq!(game_bits(&nes, &chord, PadKind::Xbox), (0, 0));
    }

    #[test]
    fn input_remap_continue_masks_start_only_until_its_release() {
        use crate::app::remap::Action;
        for (system, start, x) in [
            (System::Nes, u16::from(pad::START), u16::from(pad::A)),
            (System::MegaDrive, md_pad::START, md_pad::B),
        ] {
            let keys = |sc| matches!(sc, Scancode::Return | Scancode::X);
            let mut keyboard = ResumeGuard::default();
            assert_eq!(keyboard.keyboard(true, system, keys), (x, 0));
            assert_eq!(keyboard.keyboard(false, system, keys), (x, 0));
            keyboard.keyboard(false, system, |_| false);
            assert_eq!(keyboard.keyboard(false, system, keys), (x | start, 0));
        }
        let mut profile = Profile::default();
        profile.buttons[0] = Action::Start;
        profile.buttons[7] = Action::TurboA;
        let layout = Layout::new(System::Nes, &profile);
        let mut guard = ResumeGuard::default();
        let mut sample = |waiting, start| {
            let mut b = PadButtons { south: true, start, ..Default::default() };
            guard.pad(waiting, &mut b);
            game_bits(&layout, &b, PadKind::Xbox)
        };
        let held = u16::from(pad::START);
        assert_eq!(sample(true, true), (held, 0));
        assert_eq!(sample(false, true), (held, 0));
        assert_eq!(sample(false, false), (held, 0));
        assert_eq!(sample(false, true), (held, pad::A));
    }

    #[test]
    fn input_nav_presses_from_buttons_and_keys() {
        let button = |b: Button, back_held: bool| {
            let mut n = Nav::default();
            nav_button(&mut n, b, back_held);
            n
        };
        assert_eq!(button(Button::A, false), Nav { confirm: true, ..Default::default() });
        assert_eq!(button(Button::B, false), Nav { back: true, ..Default::default() });
        assert_eq!(button(Button::Y, false), Nav { fav: true, ..Default::default() });
        assert_eq!(button(Button::X, false), Nav { search: true, ..Default::default() });
        assert_eq!(button(Button::LeftShoulder, false), Nav { prev_tab: true, ..Default::default() });
        assert_eq!(button(Button::RightShoulder, true), Nav { next_tab: true, ..Default::default() });
        // Back+North is the screenshot, not a favourite.
        assert_eq!(button(Button::Y, true), Nav::default());
        assert_eq!(button(Button::Start, false), Nav { options: true, ..Default::default() });
        // Back+Start is the menu hold, not the options press.
        assert_eq!(button(Button::Start, true), Nav::default());
        assert_eq!(button(Button::DPadUp, false), Nav::default());

        let key = |sc: Scancode, shift: bool| {
            let mut n = Nav::default();
            nav_key(&mut n, sc, shift);
            n
        };
        assert_eq!(key(Scancode::Tab, false), Nav { next_tab: true, ..Default::default() });
        assert_eq!(key(Scancode::Tab, true), Nav { prev_tab: true, ..Default::default() });
        assert_eq!(key(Scancode::Space, false), Nav { options: true, ..Default::default() });
        assert_eq!(key(Scancode::Space, true), Nav { options: true, ..Default::default() });
        assert_eq!(key(Scancode::Application, false), Nav { options: true, ..Default::default() });
        assert_eq!(key(Scancode::F, false), Nav::default());
    }

    /// Needs SDL: run with `SDL_VIDEODRIVER=dummy SDL_AUDIODRIVER=dummy`, `--ignored` and
    /// `--test-threads=1` (SDL lives on one thread).
    #[test]
    #[ignore]
    fn input_virtual_pad_nav_presses_and_mega_drive_bits() {
        use sdl2::sys;
        let sdl = sdl2::init().unwrap();
        let mut input = Input::new(&sdl).unwrap();
        let mut pump = sdl.event_pump().unwrap();
        let id = unsafe {
            let index = sys::SDL_JoystickAttachVirtual(sys::SDL_JoystickType::SDL_JOYSTICK_TYPE_GAMECONTROLLER, 6, 15, 0);
            assert!(index >= 0);
            sys::SDL_JoystickGetDeviceInstanceID(index)
        };
        let mut poll = |input: &mut Input| input.poll(&mut pump, MS(16), |_| None);
        let press = |button: Button, down: bool| unsafe {
            let joy = sys::SDL_JoystickFromInstanceID(id);
            assert!(!joy.is_null());
            assert_eq!(sys::SDL_JoystickSetVirtualButton(joy, button as i32, down as u8), 0);
        };
        for _ in 0..20 {
            if !input.pads.is_empty() {
                break;
            }
            poll(&mut input);
        }
        assert_eq!(input.pads.len(), 1);

        // One press = one frame of the edge, however long the button stays down. The on-screen
        // keyboard's `PadPress` is filled from the same presses.
        for (button, want) in [
            (Button::Y, Nav { fav: true, ..Default::default() }),
            (Button::X, Nav { search: true, ..Default::default() }),
            (Button::LeftShoulder, Nav { prev_tab: true, ..Default::default() }),
            (Button::RightShoulder, Nav { next_tab: true, ..Default::default() }),
            (Button::Start, Nav { options: true, ..Default::default() }),
        ] {
            press(button, true);
            let f = poll(&mut input);
            assert_eq!(f.nav, want, "{button:?}");
            assert_eq!((f.pad.shift, f.pad.layout), (button == Button::Y, button == Button::X));
            assert_eq!(poll(&mut input).nav, Nav::default());
            press(button, false);
            assert_eq!(poll(&mut input).nav, Nav::default());
        }
        // Back+North: a screenshot and no favourite.
        press(Button::Back, true);
        poll(&mut input);
        press(Button::Y, true);
        let f = poll(&mut input);
        assert!(f.screenshot && !f.nav.fav && !f.pad.shift);
        press(Button::Y, false);
        // Back+Start is the menu hold: no options press.
        press(Button::Start, true);
        let f = poll(&mut input);
        assert!(!f.nav.options && !f.pad.start);
        let f = input.poll(&mut pump, MS(3000), |_| None);
        assert!(!f.menu, "suspend must not complete a hold");
        let mut poll = |input: &mut Input| input.poll(&mut pump, MS(16), |_| None);
        press(Button::Start, false);
        press(Button::Back, false);
        poll(&mut input);

        input.set_solo_shortcuts(true);
        press(Button::Back, true);
        poll(&mut input);
        press(Button::RightShoulder, true);
        let save = poll(&mut input);
        assert!(save.save_state && !save.load_state && !save.menu);
        assert_eq!(save.nav, Nav::default());
        assert!(!poll(&mut input).save_state);
        press(Button::Back, false);
        press(Button::RightShoulder, false);
        poll(&mut input);
        press(Button::Back, true);
        press(Button::LeftShoulder, true);
        let frames: Vec<_> = (0..60).map(|_| poll(&mut input)).collect();
        assert_eq!(frames.iter().filter(|f| f.load_state).count(), 1);
        assert!(frames.iter().any(|f| f.load_hold > 0.5));
        assert!(frames.iter().all(|f| !f.menu && !f.save_state && f.nav == Nav::default()));
        press(Button::Back, false);
        press(Button::LeftShoulder, false);
        poll(&mut input);
        input.set_solo_shortcuts(false);

        // Mega Drive: the same pad gives six-button bits, the shoulders are X and Z, no turbo.
        input.set_system(System::MegaDrive, &Profile::default());
        input.set_seating(true);
        for (button, bit) in [
            (Button::X, md_pad::A),
            (Button::A, md_pad::B),
            (Button::B, md_pad::C),
            (Button::LeftShoulder, md_pad::X),
            (Button::Y, md_pad::Y),
            (Button::RightShoulder, md_pad::Z),
            (Button::Start, md_pad::START),
            (Button::Back, md_pad::MODE),
            (Button::DPadUp, md_pad::UP),
            (Button::DPadDown, md_pad::DOWN),
            (Button::DPadLeft, md_pad::LEFT),
            (Button::DPadRight, md_pad::RIGHT),
        ] {
            press(button, true);
            let f = poll(&mut input);
            assert_eq!((f.pads, f.turbo, f.seated), ([bit, 0, 0, 0], [0; 4], 1), "{button:?}");
            assert_eq!(f.solo_pads(), f.pads);
            press(button, false);
            poll(&mut input);
        }
        // Mode+Start: the menu after 0.6 s, and the game sees neither meanwhile.
        press(Button::Back, true);
        press(Button::Start, true);
        let frames: Vec<InputFrame> = (0..60).map(|_| poll(&mut input)).collect();
        assert_eq!(frames.iter().filter(|f| f.menu).count(), 1);
        assert!(frames.iter().all(|f| f.pads == [0; 4]));
        press(Button::Start, false);
        assert_eq!(poll(&mut input).pads[0], md_pad::MODE);
        // Back to the NES: Back alone is Select again.
        input.set_system(System::Nes, &Profile::default());
        assert_eq!(poll(&mut input).pads[0], u16::from(pad::SELECT));
        press(Button::Back, false);
        poll(&mut input);

        use crate::app::remap::Action;
        let mut profile = Profile::default();
        profile.buttons[0] = Action::TurboB;
        input.set_system(System::Nes, &profile);
        press(Button::A, true);
        let f = poll(&mut input);
        assert!(f.nav.confirm);
        assert_eq!((f.pads[0], f.turbo[0]), (0, pad::B));
        press(Button::A, false);
        poll(&mut input);

        profile.buttons[0] = Action::Z;
        profile.buttons[3] = Action::A;
        profile.buttons[6] = Action::C;
        input.set_system(System::MegaDrive, &profile);
        press(Button::A, true);
        press(Button::Back, true);
        press(Button::Y, true);
        let f = poll(&mut input);
        assert!(f.screenshot && f.nav.confirm && !f.nav.fav);
        assert_eq!((f.pads[0], f.turbo[0]), (md_pad::Z, 0));
    }

    #[test]
    fn input_kind_steam_deck() {
        assert_eq!(kind_from("Steam Deck", Some(PadKind::Xbox), false), PadKind::SteamDeck);
        assert_eq!(kind_from("Steam Virtual Gamepad", Some(PadKind::Xbox), true), PadKind::SteamDeck);
        assert_eq!(kind_from("Steam Virtual Gamepad", Some(PadKind::Xbox), false), PadKind::Xbox);
        assert_eq!(kind_from("Foo", None, false), PadKind::Generic);
    }

    const DECK_INFO: &str = "[slot 0]\nname=Steam Deck Controller\nVID=0x28de\nPID=0x1205\nhandle=0x00000ff244308c2b\ntype=steam\n";

    #[test]
    fn input_steam_info_owner_sample() {
        let slots = parse_steam_info(DECK_INFO);
        assert_eq!(
            slots,
            [(0, SteamSlot { name: "Steam Deck Controller".into(), vid: 0x28de, pid: 0x1205, ty: "steam".into() })]
        );
        assert_eq!(steam_identity(&slots, 0), Some(("Steam Deck Controller".into(), PadKind::SteamDeck)));
    }

    #[test]
    fn input_steam_info_two_slots_with_ps4() {
        let text = format!(
            "{DECK_INFO}\r\n[slot 1]\r\nname=PS4 Controller\r\nVID=0x054c\r\nPID=0x09cc\r\nhandle=0x1\r\ntype=ps4\r\n"
        );
        let slots = parse_steam_info(&text);
        assert_eq!(slots.len(), 2);
        assert_eq!(
            slots[1],
            (1, SteamSlot { name: "PS4 Controller".into(), vid: 0x054c, pid: 0x09cc, ty: "ps4".into() })
        );
        assert_eq!(steam_identity(&slots, 1), Some(("PS4 Controller".into(), PadKind::PlayStation)));
        assert_eq!(steam_identity(&slots, 0), Some(("Steam Deck Controller".into(), PadKind::SteamDeck)));
        // The virtual pad in slot 1 shows the PS4; a real pad is never renamed.
        assert_eq!(
            pad_identity("Steam Virtual Gamepad", Some(PadKind::Xbox), true, steam_identity(&slots, 1)),
            ("PS4 Controller".to_owned(), PadKind::PlayStation)
        );
        assert_eq!(
            pad_identity("Xbox One Controller", Some(PadKind::Xbox), true, steam_identity(&slots, 1)),
            ("Xbox One Controller".to_owned(), PadKind::Xbox)
        );
    }

    #[test]
    fn input_steam_info_garbage_and_missing_slot() {
        let text = "name=before any section\nrubbish\n\n[slot x]\nname=bad section\n[other]\nname=nope\n\
                    [slot 2]\n = \nno equals here\ncolour=red\nVID=zz\nPID=2508\nname = Pro Controller \ntype=switchpro\n[slot 3]\nVID=0x045e\n";
        let slots = parse_steam_info(text);
        assert_eq!(
            slots,
            [
                (2, SteamSlot { name: "Pro Controller".into(), vid: 0, pid: 2508, ty: "switchpro".into() }),
                (3, SteamSlot { vid: 0x045e, ..Default::default() }),
            ]
        );
        assert_eq!(steam_identity(&slots, 2), Some(("Pro Controller".into(), PadKind::Nintendo)));
        // Not listed, and listed without a name: nothing to show.
        assert_eq!(steam_identity(&slots, 0), None);
        assert_eq!(steam_identity(&slots, 3), None);
        assert_eq!(parse_steam_info(""), []);
        assert_eq!(steam_identity(&parse_steam_info(DECK_INFO), 1), None);
    }

    #[test]
    fn input_steam_slot_from_joystick_name() {
        assert_eq!(steam_slot_from_joystick_name("Microsoft X-Box 360 pad 0"), Some(0));
        assert_eq!(steam_slot_from_joystick_name("Microsoft X-Box 360 pad 12"), Some(12));
        assert_eq!(steam_slot_from_joystick_name("X-Box 360 pad 3 (virtual)"), Some(3));
        assert_eq!(steam_slot_from_joystick_name("Microsoft X-Box 360 pad"), None);
        assert_eq!(steam_slot_from_joystick_name("Xbox 360 Controller"), None);
        assert_eq!(steam_slot_from_joystick_name(""), None);
    }

    #[test]
    fn input_steam_slot_kind_table() {
        use PadKind::*;
        for (ty, vid, kind) in [
            ("ps3", 0, PlayStation),
            ("ps4", 0x054c, PlayStation),
            ("ps5", 0x28de, PlayStation),
            ("", 0x054c, PlayStation),
            ("xbox360", 0, Xbox),
            ("xboxone", 0x045e, Xbox),
            ("unknown", 0x045e, Xbox),
            ("switchpro", 0, Nintendo),
            ("joyconleft", 0, Nintendo),
            ("joyconright", 0, Nintendo),
            ("joyconpair", 0, Nintendo),
            ("", 0x057e, Nintendo),
            ("steam", 0, SteamDeck),
            ("", 0x28de, SteamDeck),
            ("", 0, Generic),
            ("wheel", 0x046d, Generic),
        ] {
            assert_eq!(steam_slot_kind(ty, vid), kind, "{ty} {vid:#06x}");
        }
    }

    #[test]
    fn input_kind_steam_deck_without_steam_info() {
        for (name, ty, on_deck, kind) in [
            ("Steam Deck", Some(PadKind::Xbox), false, PadKind::SteamDeck),
            ("Steam Virtual Gamepad", Some(PadKind::Xbox), true, PadKind::SteamDeck),
            ("Steam Virtual Gamepad", Some(PadKind::Xbox), false, PadKind::Xbox),
            ("Foo", None, false, PadKind::Generic),
        ] {
            assert_eq!(pad_identity(name, ty, on_deck, None), (name.to_owned(), kind));
        }
    }
}
