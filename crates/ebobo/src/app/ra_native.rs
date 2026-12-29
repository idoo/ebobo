//! Single-threaded rcheevos client. Only owned POST bodies and HTTP replies cross
//! threads. The C callbacks, their contexts and emulated memory stay on the SDL
//! thread, including when completing a request starts another one synchronously.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use ebobo_console::{Console, System};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    LoggedIn,
    LoginFailed,
    Loaded { title: String, unlocked: u32, total: u32 },
    UnknownGame,
    LoadFailed,
    Unlocked { title: String, points: u32 },
    ServerError,
    Disconnected,
    Reconnected,
}

type Callback = unsafe extern "C" fn(*const c_void, *mut c_void);
type Hash = [c_char; 33];

unsafe extern "C" {
    fn ebobo_ra_create(ctx: *mut c_void) -> *mut c_void;
    fn ebobo_ra_login(client: *mut c_void, username: *const c_char, password: *const c_char);
    fn ebobo_ra_hash(hash: *mut c_char, nes: c_int, data: *const u8, size: usize) -> c_int;
    fn ebobo_ra_load(client: *mut c_void, hash: *const c_char);
    fn ebobo_ra_respond(cb: Callback, data: *mut c_void, body: *const u8, len: usize, status: c_int);
    fn rc_client_get_load_game_state(client: *const c_void) -> c_int;
    fn rc_client_unload_game(client: *mut c_void);
    fn rc_client_reset(client: *mut c_void);
    fn rc_client_do_frame(client: *mut c_void);
    fn rc_client_idle(client: *mut c_void);
    fn rc_client_destroy(client: *mut c_void);
}

struct Pending {
    callback: Callback,
    data: *mut c_void,
}

impl Pending {
    fn finish(self, status: c_int, body: &CStr) {
        // SAFETY: consumed exactly once, before rc_client_destroy. The response is
        // borrowed only for this call and rcheevos frees its own callback data.
        unsafe {
            ebobo_ra_respond(self.callback, self.data, body.as_ptr().cast(), body.to_bytes().len(), status);
        }
    }
}

struct Reply {
    status: c_int,
    body: CString,
}

fn post(agent: &ureq::Agent, params: &[u8]) -> Option<Reply> {
    let mut response = agent.post("https://retroachievements.org/dorequest.php")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(params).ok()?;
    let status = response.status().as_u16().into();
    let bytes = response.body_mut().with_config().limit(16 * 1024 * 1024).read_to_vec().ok()?;
    Some(Reply { status, body: CString::new(bytes).ok()? })
}

// A single worker preserves callback order. Dropping the owner stops queued
// requests without joining a blocked TLS connection on the main thread.
fn worker(requests: mpsc::Receiver<Vec<u8>>, replies: mpsc::Sender<Reply>, alive: std::sync::Weak<()>) {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(concat!("ebobo/", env!("CARGO_PKG_VERSION"), " rcheevos/12.5.0"))
        .build().new_agent();
    for params in requests {
        if alive.strong_count() == 0 {
            break;
        }
        let reply = post(&agent, &params).unwrap_or_else(|| Reply {
            // RC_API_SERVER_RESPONSE_RETRYABLE_CLIENT_ERROR: let rcheevos
            // schedule its own retries for awards, not for passwords.
            status: -2,
            body: c"Network error".into(),
        });
        if replies.send(reply).is_err() {
            break;
        }
    }
}

struct Callbacks {
    requests: mpsc::Sender<Vec<u8>>,
    pending: RefCell<VecDeque<Pending>>,
    events: RefCell<VecDeque<Event>>,
    console: Cell<*const Console>,
    logged_in: Cell<bool>,
}

// SAFETY for all three entry points: ra_bridge.c only passes the userdata
// supplied to ebobo_ra_create. Its Rc allocation outlives rc_client_destroy.
#[unsafe(no_mangle)]
unsafe extern "C" fn ebobo_ra_read(ctx: *const Callbacks, address: u32, dst: *mut u8, size: u32) -> u32 {
    let callbacks = unsafe { &*ctx };
    // Only tick installs a console, and only for the synchronous C calls below.
    let Some(console) = (unsafe { callbacks.console.get().as_ref() }) else { return 0 };
    // C may pass uninitialized scratch space. Initialize it before exposing
    // it as a Rust slice; the caller owns size writable bytes for this call.
    let buffer = unsafe {
        dst.write_bytes(0, size as usize);
        std::slice::from_raw_parts_mut(dst, size as usize)
    };
    console.read_achievement_memory(address, buffer) as u32
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ebobo_ra_post(ctx: *const Callbacks, params: *const c_char, callback: Callback, data: *mut c_void) {
    let callbacks = unsafe { &*ctx };
    // The form is released immediately after this callback returns.
    let form = unsafe { CStr::from_ptr(params) }.to_bytes().to_vec();
    callbacks.pending.borrow_mut().push_back(Pending { callback, data });
    // A disconnected worker is handled by tick, outside the requesting C call.
    let _ = callbacks.requests.send(form);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ebobo_ra_notify(ctx: *const Callbacks, kind: c_int, title: *const c_char, a: u32, b: u32) {
    let callbacks = unsafe { &*ctx };
    // Only loaded and unlocked have a title. No server error text, token or
    // credential-bearing request can escape through the event queue.
    let title = || unsafe { CStr::from_ptr(title) }.to_string_lossy().into_owned();
    let event = match kind {
        0 => {
            callbacks.logged_in.set(true);
            Event::LoggedIn
        }
        1 => Event::LoginFailed,
        2 => Event::Loaded { title: title(), unlocked: a, total: b },
        3 => Event::UnknownGame,
        4 => Event::LoadFailed,
        5 => Event::Unlocked { title: title(), points: a },
        6 => Event::ServerError,
        7 => Event::Disconnected,
        8 => Event::Reconnected,
        _ => return,
    };
    callbacks.events.borrow_mut().push_back(event);
}

fn rom_hash(system: System, rom: &[u8]) -> Option<Hash> {
    if rom.is_empty() {
        return None;
    }
    // Hash the same bytes as the core even for interleaved SMD dumps.
    let rom = match system {
        System::Nes => std::borrow::Cow::Borrowed(rom),
        System::MegaDrive => ebobo_console::md::cart::plain_image(rom).ok()?,
    };
    let mut hash = [0; 33];
    // SAFETY: the native hash iterator is destroyed before returning, and
    // rcheevos writes exactly a 32-character digest and its terminator.
    let ok = unsafe {
        ebobo_ra_hash(hash.as_mut_ptr(), (system == System::Nes).into(), rom.as_ptr(), rom.len())
    };
    (ok != 0).then_some(hash)
}

pub(super) struct Client {
    raw: NonNull<c_void>,
    callbacks: Rc<Callbacks>,
    replies: mpsc::Receiver<Reply>,
    waiting: Option<Hash>,
    alive: Arc<()>,
}

impl Client {
    pub(super) fn new() -> Option<Self> {
        let (send, requests) = mpsc::channel();
        let (replies, receive) = mpsc::channel();
        let client = Self::with_transport(send, receive)?;
        let alive = Arc::downgrade(&client.alive);
        thread::Builder::new().name("retroachievements".into())
            .spawn(move || worker(requests, replies, alive)).ok()?;
        Some(client)
    }

    fn with_transport(requests: mpsc::Sender<Vec<u8>>, replies: mpsc::Receiver<Reply>) -> Option<Self> {
        let callbacks = Rc::new(Callbacks {
            requests,
            pending: RefCell::default(),
            events: RefCell::default(),
            console: Cell::new(ptr::null()),
            logged_in: Cell::new(false),
        });
        let ctx = Rc::as_ptr(&callbacks).cast_mut().cast();
        let raw = NonNull::new(unsafe { ebobo_ra_create(ctx) })?;
        Some(Self { raw, callbacks, replies, waiting: None, alive: Arc::new(()) })
    }

    pub(super) fn login(&mut self, username: &str, password: &str) {
        let (Ok(user), Ok(password)) = (CString::new(username), CString::new(password)) else {
            self.callbacks.events.borrow_mut().push_back(Event::LoginFailed);
            return;
        };
        // rcheevos synchronously constructs the form, then uses only its
        // session token. Neither password nor token goes into app settings.
        unsafe { ebobo_ra_login(self.raw.as_ptr(), user.as_ptr(), password.as_ptr()) };
    }

    pub(super) fn load(&mut self, system: System, rom: &[u8]) {
        self.unload();
        self.waiting = rom_hash(system, rom);
        if self.waiting.is_none() {
            self.callbacks.events.borrow_mut().push_back(Event::LoadFailed);
        }
    }

    pub(super) fn unload(&mut self) {
        self.waiting = None;
        unsafe { rc_client_unload_game(self.raw.as_ptr()) };
        self.callbacks.events.borrow_mut().retain(|e| !matches!(e,
            Event::Loaded { .. } | Event::Unlocked { .. } | Event::UnknownGame | Event::LoadFailed));
    }

    pub(super) fn reset(&mut self) {
        unsafe { rc_client_reset(self.raw.as_ptr()) };
    }

    pub(super) fn do_frame(&mut self, console: &Console) {
        self.tick(Some(console), true);
    }

    pub(super) fn idle(&mut self, console: Option<&Console>) {
        self.tick(console, false);
    }

    fn tick(&mut self, console: Option<&Console>, frame: bool) {
        // Session activation validates addresses immediately. A menu tick
        // without the machine must not permanently mark its RAM unsupported.
        if console.is_none() && unsafe { rc_client_get_load_game_state(self.raw.as_ptr()) } != 0 {
            return;
        }
        let cb = &self.callbacks;
        cb.console.set(console.map_or(ptr::null(), ptr::from_ref));
        while !cb.pending.borrow().is_empty() {
            let reply = match self.replies.try_recv() {
                Ok(reply) => reply,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.cancel_pending();
                    break;
                }
            };
            // Release the queue borrow before invoking a reentrant callback.
            let request = cb.pending.borrow_mut().pop_front().unwrap();
            request.finish(reply.status, &reply.body);
        }
        if cb.logged_in.get() && console.is_some() && let Some(hash) = self.waiting.take() {
            unsafe { ebobo_ra_load(self.raw.as_ptr(), hash.as_ptr()) };
        }
        // rc_client_do_frame calls rc_client_idle itself.
        unsafe {
            if frame {
                rc_client_do_frame(self.raw.as_ptr());
            } else {
                rc_client_idle(self.raw.as_ptr());
            }
        }
        cb.console.set(ptr::null());
    }

    pub(super) fn next_event(&mut self) -> Option<Event> {
        self.callbacks.events.borrow_mut().pop_front()
    }

    fn cancel_pending(&self) {
        loop {
            let request = self.callbacks.pending.borrow_mut().pop_front();
            let Some(request) = request else { break };
            request.finish(-1, c"Cancelled"); // RC_API_SERVER_RESPONSE_CLIENT_ERROR
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Release in-flight load and award contexts while the client is still
        // valid. Late replies hold no pointers and die with the channel.
        self.unload();
        self.cancel_pending();
        unsafe { rc_client_destroy(self.raw.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nes_ignores_ines_header() {
        let headered = b"NES\x1a\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00abc";
        let cartridge = rom_hash(System::Nes, b"abc").unwrap();
        assert_eq!(rom_hash(System::Nes, headered), Some(cartridge));
    }

    #[test]
    fn smd_copier_image_matches_plain_cartridge() {
        let mut plain = vec![0; 0x4000];
        plain[0x100..0x104].copy_from_slice(b"SEGA");
        let mut smd = vec![0; 512 + 0x4000];
        smd[512 + 0x80..512 + 0x82].copy_from_slice(b"EA");
        smd[512 + 0x2080..512 + 0x2082].copy_from_slice(b"SG");
        let hash = rom_hash(System::MegaDrive, &plain).unwrap();
        assert_eq!(rom_hash(System::MegaDrive, &smd), Some(hash));
    }

    fn test_client() -> (Client, mpsc::Receiver<Vec<u8>>, mpsc::Sender<Reply>) {
        let (send, requests) = mpsc::channel();
        let (replies, receive) = mpsc::channel();
        let client = Client::with_transport(send, receive).unwrap();
        (client, requests, replies)
    }

    fn request(requests: &mpsc::Receiver<Vec<u8>>) -> String {
        String::from_utf8(requests.try_recv().unwrap()).unwrap()
    }

    fn respond(replies: &mpsc::Sender<Reply>, body: &str) {
        replies.send(Reply { status: 200, body: CString::new(body).unwrap() }).unwrap();
    }

    #[test]
    fn rejected_login_does_not_send_game_identity() {
        let (mut client, requests, replies) = test_client();
        let mut rom = vec![0; 16 + 16384];
        rom[..5].copy_from_slice(b"NES\x1a\x01");
        let console = Console::new(&rom, None).unwrap();
        client.login("fixture", "a&b");
        client.load(System::Nes, &rom);
        let login = request(&requests);
        assert!(login.starts_with("r=login2&u=fixture&p=a%26b"));
        respond(&replies, r#"{"Success":false,"Error":"Credentials rejected"}"#);
        client.idle(Some(&console));
        assert_eq!(client.next_event(), Some(Event::LoginFailed));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn softcore_unlock_uses_live_ram_and_can_finish_after_close() {
        // NROM: write 61 to $01 and loop. No game files or network required.
        let mut rom = vec![0; 16 + 16384];
        rom[..5].copy_from_slice(b"NES\x1a\x01");
        rom[16..23].copy_from_slice(&[0xa9, 61, 0x85, 1, 0x4c, 4, 0x80]);
        rom[16 + 0x3ffd] = 0x80;
        let mut console = Console::new(&rom, None).unwrap();
        let (mut client, requests, replies) = test_client();
        client.login("fixture", "example");
        client.load(System::Nes, &rom);
        assert!(request(&requests).starts_with("r=login2&"));
        respond(&replies, r#"{"Success":true,"User":"fixture","Token":"session"}"#);
        client.idle(Some(&console));
        assert_eq!(client.next_event(), Some(Event::LoggedIn));
        assert!(request(&requests).starts_with("r=achievementsets&u=fixture&t=session&m="));
        respond(&replies, r#"{"Success":true,"GameId":42,"Title":"Test","ConsoleId":7,
            "ImageIconUrl":"https://example.org/1.png","RichPresenceGameId":42,"RichPresencePatch":"",
            "Sets":[{"AchievementSetId":42,"GameId":42,"Title":null,"Type":"core",
            "ImageIconUrl":"https://example.org/1.png","Leaderboards":[],"Achievements":[
            {"ID":17,"Title":"Write","Description":"RAM","Flags":3,"Points":5,"MemAddr":"0xH0001=61",
             "Author":"fixture","BadgeName":"00001","Created":1367266583,"Modified":1376929305}]}]}"#);
        client.idle(Some(&console));
        assert!(request(&requests).contains("&g=42&h=0&"));
        respond(&replies, r#"{"Success":true,"Unlocks":[],"HardcoreUnlocks":[]}"#);
        client.idle(None);
        assert_eq!(client.next_event(), None);
        client.do_frame(&console);
        assert_eq!(client.next_event(), Some(Event::Loaded {
            title: "Test".into(), unlocked: 0, total: 1,
        }));
        console.run_frame([0; 4]);
        client.do_frame(&console);
        assert_eq!(client.next_event(), Some(Event::Unlocked { title: "Write".into(), points: 5 }));
        assert!(request(&requests).starts_with("r=awardachievement&u=fixture&t=session&a=17&h=0&"));
        client.unload();
        respond(&replies, r#"{"Success":true,"AchievementID":17,"AchievementsRemaining":0}"#);
        client.idle(None);
        assert_eq!(client.next_event(), None);
    }
}
