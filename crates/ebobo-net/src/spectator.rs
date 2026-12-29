//! A spectator stays in the lobby and never participates in rollback. The running host
//! offers a stream to newcomers. Only an affirmative reply to a current offer can reserve
//! a seat. A fresh nonce per route/game excludes delayed replies from previous occupants.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{random_token, Packet, PeerId};

const OFFER: u8 = 0;
const REPLY: u8 = 1;
const STRIPE: u8 = 2;
const WAIT: u8 = 3;
const ENTER: u8 = 4;
const OFFER_INTERVAL: Duration = Duration::from_millis(350);
const LEASE: Duration = Duration::from_secs(2);
// Eight independent packets per frame, 10 fps max (~85 KiB/s per viewer). No retransmit,
// no backlog. Pace them between input packets, not one large burst on every tenth of a second.
const WIDTH: usize = 96;
const HEIGHT: usize = 88;
const PARTS: usize = 8;
const PIXELS: usize = WIDTH * HEIGHT;
const PART: usize = PIXELS / PARTS;
const FRAME_TIME: Duration = Duration::from_millis(100);
const SPACING: Duration = Duration::from_millis(6);

#[derive(Debug)]
pub struct WatchFrame {
    pub rgb: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub free: bool,
}

/// Shared by the lobby handle and its mesh, including during a running game.
#[derive(Clone, Default)]
pub struct Spectators(Arc<Mutex<Endpoint>>);

#[derive(Default)]
struct Endpoint {
    watching: bool,
    waiting: bool,
    admitted: bool,
    requested: bool,
    frame: Option<WatchFrame>,
    // Host: a single reusable RGB332 frame, only allocated once somebody subscribes.
    streaming: bool,
    free: Option<bool>,
    last: Option<Instant>,
    pixels: Vec<u8>,
    next: usize,
    seq: u32,
}

impl Spectators {
    pub(crate) fn set_watching(&self, watching: bool) {
        let mut ep = self.0.lock().unwrap();
        ep.watching = watching;
        ep.waiting = false;
        ep.admitted = !watching;
        ep.requested = false;
        ep.frame = None;
    }

    pub fn watching(&self) -> bool {
        self.0.lock().unwrap().watching
    }

    /// The host has acknowledged the watch connection, but is still in the room.
    pub fn waiting(&self) -> bool {
        self.0.lock().unwrap().waiting
    }

    pub fn requested(&self) -> bool {
        self.0.lock().unwrap().requested
    }

    pub fn take_frame(&self) -> Option<WatchFrame> {
        self.0.lock().unwrap().frame.take()
    }

    /// Repeated by the next offers until the host admits us or the seat is taken.
    pub fn request_seat(&self) {
        let mut ep = self.0.lock().unwrap();
        ep.requested = ep.watching;
    }

    /// Host, once per displayed game frame. Always update seat availability, but do not
    /// sample the console framebuffer until at least one viewer has answered an offer.
    pub fn broadcast(&self, rgba: &[u8], width: usize, height: usize, free: bool) {
        let mut ep = self.0.lock().unwrap();
        ep.free = Some(free);
        if !ep.streaming || ep.last.is_some_and(|t| t.elapsed() < FRAME_TIME || ep.next < PARTS) {
            return;
        }
        if width == 0 || height == 0 || width.checked_mul(height).is_none_or(|n| n > rgba.len() / 4) {
            return;
        }
        ep.pixels.resize(PIXELS, 0);
        for (y, row) in ep.pixels.chunks_exact_mut(WIDTH).enumerate() {
            let start = (y * height / HEIGHT) * width;
            for (x, pixel) in row.iter_mut().enumerate() {
                let i = (start + x * width / WIDTH) * 4;
                *pixel = (rgba[i] & 0xe0) | ((rgba[i + 1] >> 3) & 0x1c) | (rgba[i + 2] >> 6);
            }
        }
        ep.seq = ep.seq.wrapping_add(1);
        ep.last = Some(Instant::now());
        ep.next = 0;
    }
}

struct Viewer {
    id: PeerId,
    name: String,
    nonce: [u8; 8],
    offered: Option<Instant>,
    subscribed: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Audience {
    pub(super) endpoint: Spectators,
    pub(super) enabled: bool,
    viewers: Vec<Viewer>,
    reserved: Option<PeerId>,
    sent: Option<Instant>,
    // Guest reassembly: one bounded frame. A missing stripe costs only that frame.
    nonce: Option<[u8; 8]>,
    seq: Option<u32>,
    mask: u8,
    pixels: Vec<u8>,
    packet: Vec<u8>,
}

fn control(kind: u8, nonce: [u8; 8], flag: bool) -> Vec<u8> {
    let mut body = [0; 10];
    body[0] = kind;
    body[1..9].copy_from_slice(&nonce);
    body[9] = flag as u8;
    Packet::Watch(&body).to_vec()
}

impl Audience {
    pub(super) fn reset(&mut self) {
        self.viewers.clear();
        self.reserved = None;
        let mut ep = self.endpoint.0.lock().unwrap();
        ep.free = None;
        ep.streaming = false;
        ep.last = None;
    }

    pub(super) fn add(&mut self, id: PeerId) {
        if !self.contains(id) && self.reserved != Some(id) {
            self.viewers.push(Viewer {
                id, name: String::new(), nonce: random_token().to_le_bytes(), offered: None, subscribed: None,
            });
        }
    }

    /// Before assigning a lobby seat, distinguish a new player from a viewer. A waiting
    /// viewer stays connected through starts and regroups without receiving a game or ROM.
    pub(super) fn pending(&mut self, id: PeerId, name: &str) {
        self.add(id);
        if let Some(viewer) = self.viewers.iter_mut().find(|v| v.id == id) {
            viewer.name = name.to_owned();
        }
    }

    pub(super) fn lobby(&mut self, now: Instant, mut send: impl FnMut(PeerId, &[u8])) {
        for viewer in &mut self.viewers {
            if viewer.offered.is_none_or(|t| now.duration_since(t) >= OFFER_INTERVAL) {
                send(viewer.id, &control(WAIT, viewer.nonce, false));
                viewer.offered = Some(now);
            }
        }
    }

    pub(super) fn enter(&mut self, id: PeerId, body: &[u8]) -> Option<String> {
        if body.len() != 10 || body[0] != ENTER || body[9] != 1 {
            return None;
        }
        let index = self.viewers.iter().position(|v| {
            v.id == id && v.offered.is_some() && v.nonce == body[1..9]
        })?;
        Some(self.viewers.swap_remove(index).name)
    }

    pub(super) fn contains(&self, id: PeerId) -> bool {
        self.viewers.iter().any(|v| v.id == id)
    }

    pub(super) fn remove(&mut self, id: PeerId) {
        self.viewers.retain(|v| v.id != id);
        if self.reserved == Some(id) {
            self.reserved = None;
        }
        if self.viewers.is_empty() {
            self.endpoint.0.lock().unwrap().streaming = false;
        }
    }

    /// At most one promotion per regroup, even if several guests see the same last seat.
    pub(super) fn reply(&mut self, id: PeerId, body: &[u8], now: Instant) -> bool {
        let Some(v) = self.viewers.iter_mut().find(|v| v.id == id) else { return false };
        if body.len() != 10 || body[0] != REPLY || body[1..9] != v.nonce || body[9] > 1 || v.offered.is_none() {
            return false;
        }
        v.subscribed = Some(now);
        if body[9] == 1 && self.reserved.is_none() && self.endpoint.0.lock().unwrap().free == Some(true) {
            self.remove(id);
            self.reserved = Some(id);
            return true;
        }
        false
    }

    pub(super) fn drive(&mut self, now: Instant, mut send: impl FnMut(PeerId, &[u8])) {
        if self.viewers.is_empty() {
            return;
        }
        let mut ep = self.endpoint.0.lock().unwrap();
        let Some(free) = ep.free else { return };
        let free = free && self.reserved.is_none();
        ep.streaming = false;
        for viewer in &mut self.viewers {
            if viewer.offered.is_none_or(|t| now.duration_since(t) >= OFFER_INTERVAL) {
                send(viewer.id, &control(OFFER, viewer.nonce, free));
                viewer.offered = Some(now);
            }
            if viewer.subscribed.is_some_and(|t| now.duration_since(t) >= LEASE) {
                viewer.subscribed = None;
            }
            ep.streaming |= viewer.subscribed.is_some();
        }
        if !ep.streaming {
            ep.last = None;
            return;
        }
        if ep.last.is_none() || ep.next >= PARTS || self.sent.is_some_and(|t| now.duration_since(t) < SPACING) {
            return;
        }
        self.sent = Some(now);
        let mut body = [0; 15 + PART];
        body[0] = STRIPE;
        body[9] = free as u8;
        body[10..14].copy_from_slice(&ep.seq.to_le_bytes());
        body[14] = ep.next as u8;
        body[15..].copy_from_slice(&ep.pixels[ep.next * PART..][..PART]);
        ep.next += 1;
        drop(ep);
        let packet = &mut self.packet;
        for viewer in self.viewers.iter().filter(|v| v.subscribed.is_some()) {
            body[1..9].copy_from_slice(&viewer.nonce);
            packet.clear();
            Packet::Watch(&body).encode(packet);
            send(viewer.id, packet);
        }
    }

    /// Called only on a guest in the lobby, for packets from the routed host.
    pub(super) fn receive(&mut self, body: &[u8]) -> Option<Vec<u8>> {
        if body.len() < 10 || body[9] > 1 {
            return None;
        }
        let nonce = body[1..9].try_into().ok()?;
        let free = body[9] != 0;
        let mut ep = self.endpoint.0.lock().unwrap();
        if ep.admitted {
            return None;
        }
        if body[0] == WAIT && body.len() == 10 {
            if !ep.watching {
                return Some(control(ENTER, nonce, true));
            }
            ep.waiting = true;
            ep.frame = None;
            ep.requested = false;
            self.nonce = None;
            return None;
        }
        if body[0] == OFFER && body.len() == 10 {
            if self.nonce != Some(nonce) {
                self.nonce = Some(nonce);
                self.seq = None;
                self.mask = 0;
            }
            ep.waiting = false;
            if !free {
                ep.watching = true;
                ep.requested = false;
            }
            return Some(control(REPLY, nonce, free && (!ep.watching || ep.requested)));
        }
        if body[0] != STRIPE || body.len() != 15 + PART || self.nonce != Some(nonce) || !ep.watching {
            return None;
        }
        let seq = u32::from_le_bytes(body[10..14].try_into().ok()?);
        let index = usize::from(body[14]);
        if index >= PARTS || self.seq.is_some_and(|prev| (seq.wrapping_sub(prev) as i32) < 0) {
            return None;
        }
        if self.seq != Some(seq) {
            self.seq = Some(seq);
            self.mask = 0;
        }
        let bit = 1 << index;
        if self.mask & bit != 0 {
            return None;
        }
        self.mask |= bit;
        self.pixels.resize(PIXELS, 0);
        self.pixels[index * PART..][..PART].copy_from_slice(&body[15..]);
        if self.mask == u8::MAX {
            let mut rgb = ep.frame.take().map(|f| f.rgb).unwrap_or_else(|| Vec::with_capacity(3 * PIXELS));
            rgb.clear();
            for &p in &self.pixels {
                let r = p & 0xe0;
                let g = (p << 3) & 0xe0;
                rgb.extend_from_slice(&[r | r >> 3 | r >> 6, g | g >> 3 | g >> 6, (p & 3) * 85]);
            }
            ep.frame = Some(WatchFrame { rgb, width: WIDTH, height: HEIGHT, free });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch(packet: &[u8]) -> &[u8] {
        let Some(Packet::Watch(body)) = Packet::parse(packet) else { panic!("invalid spectator packet") };
        body
    }

    fn exchange(host: &mut Audience, guest: &mut Audience, now: Instant) -> bool {
        let mut reply = None;
        host.drive(now, |id, packet| {
            assert_eq!(id, PeerId(5));
            if let Some(response) = guest.receive(watch(packet)) {
                reply = Some(response);
            }
        });
        host.reply(PeerId(5), watch(&reply.unwrap()), now)
    }

    #[test]
    fn spectator_waits_in_pregame_lobby_without_becoming_a_player() {
        let mut host = Audience::default();
        let mut guest = Audience::default();
        guest.endpoint.set_watching(true);
        host.pending(PeerId(5), "Watcher");
        host.pending(PeerId(4), "Player");
        let mut enter = None;
        host.lobby(Instant::now(), |id, packet| {
            if id == PeerId(5) {
                assert!(guest.receive(watch(packet)).is_none());
            } else {
                enter = Audience::default().receive(watch(packet));
            }
        });
        assert!(guest.endpoint.waiting());
        let enter = enter.unwrap();
        assert_eq!(host.enter(PeerId(5), watch(&enter)), None);
        assert_eq!(host.enter(PeerId(4), watch(&enter)).as_deref(), Some("Player"));
        assert!(host.contains(PeerId(5)));
        host.reset();
        host.add(PeerId(5));
        host.endpoint.broadcast(&[], 0, 0, true);
        assert!(!exchange(&mut host, &mut guest, Instant::now()));
        assert!(!guest.endpoint.waiting());
        assert!(guest.endpoint.watching());
    }

    #[test]
    fn spectator_full_room_streams_then_waits_for_explicit_request() {
        let mut host = Audience::default();
        let mut guest = Audience::default();
        let start = Instant::now();
        host.add(PeerId(5));
        let rgba = [255, 0, 255, 255];
        host.endpoint.broadcast(&rgba, 1, 1, false);
        assert!(!exchange(&mut host, &mut guest, start));
        assert!(guest.endpoint.watching());
        host.drive(start, |_, _| panic!("no frame queued"));
        host.endpoint.broadcast(&rgba, 1, 1, true);
        let mut packets = Vec::new();
        for i in 0..PARTS {
            host.drive(start + SPACING * i as u32, |_, data| packets.push(data.to_vec()));
        }
        // Duplicates and reordering must not expose a torn frame.
        for packet in packets[1..].iter().rev() {
            guest.receive(watch(packet));
            guest.receive(watch(packet));
        }
        assert!(guest.endpoint.take_frame().is_none());
        guest.receive(watch(&packets[0]));
        let frame = guest.endpoint.take_frame().unwrap();
        assert!(frame.free);
        assert_eq!(frame.rgb, [255, 0, 255].repeat(WIDTH * HEIGHT));
        assert!(!exchange(&mut host, &mut guest, start + OFFER_INTERVAL));
        guest.endpoint.request_seat();
        assert!(exchange(&mut host, &mut guest, start + OFFER_INTERVAL * 2));
        assert!(!host.contains(PeerId(5)));
    }

    #[test]
    fn spectator_ordinary_join_and_explicit_watch_differ_on_free_seat() {
        let mut host = Audience::default();
        let mut guest = Audience::default();
        host.add(PeerId(5));
        host.endpoint.broadcast(&[], 0, 0, true);
        guest.endpoint.set_watching(true);
        assert!(!exchange(&mut host, &mut guest, Instant::now()));
        let mut ordinary = Audience::default();
        assert!(exchange(&mut host, &mut ordinary, Instant::now() + OFFER_INTERVAL));
    }

    #[test]
    fn spectator_rechecks_capacity_and_reserves_only_one_slot_per_round() {
        let mut host = Audience::default();
        let now = Instant::now();
        host.add(PeerId(4));
        host.add(PeerId(5));
        host.endpoint.broadcast(&[], 0, 0, true);
        let mut replies = Vec::new();
        host.drive(now, |id, packet| {
            replies.push((id, Audience::default().receive(watch(packet)).unwrap()));
        });
        let [(a, first), (b, second)] = replies.as_slice() else { panic!("expected two offers") };
        assert!(!host.reply(*a, watch(second), now));
        host.endpoint.broadcast(&[], 0, 0, false);
        assert!(!host.reply(*a, watch(first), now));
        host.endpoint.broadcast(&[], 0, 0, true);
        assert!(host.reply(*b, watch(second), now));
        assert!(!host.reply(*a, watch(first), now));
        assert!(host.contains(*a));
        host.reset();
        host.add(*a);
        host.endpoint.broadcast(&[], 0, 0, true);
        host.drive(now, |_, _| {});
        assert!(!host.reply(*a, watch(first), now));
    }
}
