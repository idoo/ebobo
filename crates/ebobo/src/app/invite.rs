//! Room links are untrusted input, never a command line or a file name.

const PREFIX: &str = "ebobo://join/";
const MAX_LINK: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Invite {
    pub code: String,
    /// A link without an explicit server uses the player's configured server.
    pub server: Option<String>,
}

pub(crate) fn is_url(raw: &str) -> bool {
    raw.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("ebobo:"))
}

pub(crate) fn parse(raw: &str) -> Option<Invite> {
    if raw.len() > MAX_LINK || !raw.get(..PREFIX.len())?.eq_ignore_ascii_case(PREFIX) {
        return None;
    }
    let body = &raw[PREFIX.len()..];
    let (code, server) = match body.split_once('?') {
        None => (body, None),
        Some((code, query)) => {
            let url = decode(query.strip_prefix("server=")?)?;
            valid_server(&url).then_some(())?;
            (code, Some(url))
        }
    };
    if code.len() != ebobo_net::CODE_LEN || !code.is_ascii() {
        return None;
    }
    Some(Invite { code: ebobo_net::normalize_code(code)?, server })
}

/// Include even the public server: the recipient may normally play on a private one.
pub(super) fn link(code: &str, server: &str) -> Option<String> {
    use std::fmt::Write;
    let server = server.trim();
    if server.len() > MAX_LINK || !valid_server(server) {
        return None;
    }
    let code = ebobo_net::normalize_code(code)?;
    let mut link = format!("{PREFIX}{code}?server=");
    for byte in server.bytes() {
        if unreserved(byte) {
            link.push(char::from(byte));
        } else {
            write!(link, "%{byte:02X}").ok()?;
        }
    }
    (link.len() <= MAX_LINK).then_some(link)
}

fn decode(raw: &str) -> Option<String> {
    let mut bytes = raw.bytes();
    let mut url = String::with_capacity(raw.len());
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            (hi * 16 + lo) as u8
        } else {
            byte
        };
        if !byte.is_ascii() {
            return None;
        }
        url.push(char::from(byte));
    }
    Some(url)
}

fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

// The mesh appends /v1/room/CODE and its own query. Allow a reverse proxy prefix,
// but not userinfo, escapes, query strings, fragments, dot segments or empty ports.
fn valid_server(url: &str) -> bool {
    let Some(("https" | "http" | "wss" | "ws", rest)) = url.split_once("://") else {
        return false;
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if !path.split('/').all(|part| !matches!(part, "." | "..") && part.bytes().all(unreserved)) {
        return false;
    }
    let port = |p: &str| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n != 0);
    if let Some(ip) = authority.strip_prefix('[') {
        let Some((addr, suffix)) = ip.split_once(']') else { return false };
        return addr.parse::<std::net::Ipv6Addr>().is_ok() && (suffix.is_empty() || suffix.strip_prefix(':').is_some_and(port));
    }
    let host = match authority.split_once(':') {
        Some((host, p)) if port(p) => host,
        Some(_) => return false,
        None => authority,
    };
    host.len() <= 253 && host.split('.').all(|label| {
        (1..=63).contains(&label.len()) && !label.starts_with('-') && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Launch Services delivers GURL Apple events, not argv, even on a cold launch.
/// Install before SDL pumps its first Cocoa event; handle joins outside the callback.
#[cfg(target_os = "macos")]
pub(super) mod mac {
    use std::cell::RefCell;
    use std::ffi::c_void;

    thread_local! {
        static PENDING: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    type Handler = unsafe extern "C" fn(*const c_void, *mut c_void, *mut c_void) -> i16;

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn AEInstallEventHandler(class: u32, id: u32, handler: Handler, context: *mut c_void, system: u8) -> i16;
        fn AEGetParamPtr(event: *const c_void, key: u32, kind: u32, actual: *mut u32, data: *mut u8,
                         capacity: isize, size: *mut isize) -> i16;
    }

    pub fn install() {
        const URL: u32 = u32::from_be_bytes(*b"GURL");
        // The callback has process lifetime and needs no context pointer.
        let status = unsafe { AEInstallEventHandler(URL, URL, receive, std::ptr::null_mut(), 0) };
        if status != 0 {
            eprintln!("ebobo: cannot register invitation handler ({status})");
        }
    }

    unsafe extern "C" fn receive(event: *const c_void, _: *mut c_void, _: *mut c_void) -> i16 {
        let mut buf = [0; super::MAX_LINK];
        let mut size = 0;
        // Read only the direct object into a fixed buffer. AE may report the full
        // length of a truncated value, which must not be interpreted as a valid link.
        let status = unsafe {
            AEGetParamPtr(event, u32::from_be_bytes(*b"----"), u32::from_be_bytes(*b"utf8"),
                          std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as isize, &mut size)
        };
        if status != 0 {
            return status;
        }
        if let Some(url) = buf.get(..size as usize).and_then(|b| std::str::from_utf8(b).ok()) {
            PENDING.set(Some(url.to_owned()));
        }
        0
    }

    pub fn take() -> Option<String> {
        PENDING.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_servers_survive_transport() {
        for server in ["https://friends.example/games/", "http://192.168.1.5:8787", "ws://[::1]:8080", "wss://play.example"] {
            let text = link("abcde", server).unwrap();
            assert_eq!(parse(&text), Some(Invite { code: "ABCDE".into(), server: Some(server.into()) }));
        }
        assert_eq!(parse("EBOBO://Join/abcde").unwrap().server, None);
        assert_eq!(parse("ebobo://join/abcde?server=https://play.example").unwrap().server.as_deref(), Some("https://play.example"));
    }

    #[test]
    fn malformed_links_never_fall_back_to_the_default_server() {
        for server in ["", "file:///x", "https://", "https://a@b", "https://a:0", "https://a:65536", "https://a:-1",
                       "https://a/..", "https://a?role=host", "https://a#x", "https://a&server=https://b", "https://a/%",
                       "https://a/%2", "https://a/%GG", "https://a/%00", "https://a/%252e", "https://a/%0D%0A", "https://a\\b"] {
            assert!(parse(&format!("ebobo://join/ABCDE?server={server}")).is_none(), "{server}");
            assert!(link("ABCDE", server).is_none(), "{server}");
        }
        for path in ["ABCDE/", "ABCDE?", "ABCDE?name=Alice", "ABCDI", "ABCDE#", "AB CD E", "ABCDE\n", "ééé"] {
            assert!(parse(&format!("ebobo://join/{path}")).is_none(), "{path}");
        }
        assert!(link("ABCDE", &format!("https://a/{}", "/".repeat(MAX_LINK / 2))).is_none());
    }
}
