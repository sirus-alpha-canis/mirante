//! An iOS Simulator in the side pane: frames from serve-sim's MJPEG stream, input to its
//! control WebSocket. The daemon starts serve-sim (`device.stream_start`, never in the
//! allowlist); its loopback port and token stay here, never in page script.
//!
//! - **Frames**: `GET /helper/<udid>/stream.mjpeg` (HTTP/1.0, `Authorization: Bearer`),
//!   parsed by [`Mjpeg`] with caps: headers [`MAX_HEADERS`], a frame [`MAX_FRAME`] (a larger
//!   one ends the stream). Only the latest frame is kept; it is handed over when the
//!   frontend has fewer than [`MAX_INFLIGHT`] frames not acked yet, at most one every
//!   [`MIN_GAP`] (30 fps). A hidden tab closes its stream (the daemon keeps serve-sim for
//!   its grace period), which is the pause.
//! - **Input**: a closed [`Input`] enum, validated here (coordinates in 0..1, a known key,
//!   text ≤ [`MAX_TEXT`] of US-keyboard characters, four buttons, four orientations),
//!   turned into serve-sim's binary control frames (tag byte + JSON; see the plan's S1) on
//!   `ws://127.0.0.1:<port>/helper/<udid>/ws`. The WebSocket client is a minimal RFC 6455
//!   one (client masking, the accept check, ping answered), with no new dependency.
//! - [`Devices::close`] lets go of the daemon's stream (`device.stream_stop`); a stream
//!   that ends by itself does the same, then calls `on_end`.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use mirante_ipc::types::{method, DeviceStreamGrant, DeviceStreamStart, DeviceStreamStop};
use mirante_ipc::Client;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::rpc::BridgeError;

/// Largest JPEG accepted; a larger part ends the stream.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;
/// Largest response or part header block.
pub const MAX_HEADERS: usize = 16 * 1024;
/// Frames handed to the frontend and not acked, past which only the latest is kept.
pub const MAX_INFLIGHT: usize = 2;
/// The shortest gap between two frames handed over (30 fps).
pub const MIN_GAP: Duration = Duration::from_millis(33);
/// Longest `text` input, in bytes.
pub const MAX_TEXT: usize = 1024;
/// Frames in flight and no ack for this long: the frontend is gone (a reload, a crash),
/// so the stream ends and lets go of the daemon's.
pub const ACK_TIMEOUT: Duration = Duration::from_secs(10);
/// Connecting to serve-sim.
const CONNECT: Duration = Duration::from_secs(3);
/// A control frame serve-sim sends us that is larger than this ends the socket.
const MAX_WS_IN: u64 = 1024 * 1024;

// ---------------------------------------------------------------------------------------
// MJPEG

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamError {
    /// A part announced more than [`MAX_FRAME`] bytes.
    Oversize(usize),
    /// A header block past [`MAX_HEADERS`].
    Headers,
    /// Something that is not serve-sim's MJPEG.
    Bad(String),
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamError::Oversize(n) => write!(f, "a frame of {n} bytes is past the {MAX_FRAME} byte cap"),
            StreamError::Headers => write!(f, "a header block past {MAX_HEADERS} bytes"),
            StreamError::Bad(m) => write!(f, "{m}"),
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A `multipart/x-mixed-replace` body cut into JPEG parts. Each part must carry a
/// `Content-Length` (serve-sim's do).
pub struct Mjpeg {
    delim: Vec<u8>,
    buf: Vec<u8>,
    /// The body length of the part being read.
    body: Option<usize>,
    /// How much of `buf` (a part's head, from its delimiter) was already searched for the
    /// head's end: a head arriving in small reads is not searched again from its start.
    scanned: usize,
}

impl Mjpeg {
    pub fn new(boundary: &str) -> Mjpeg {
        let b = boundary.trim_start_matches("--");
        Mjpeg { delim: format!("--{b}").into_bytes(), buf: Vec::new(), body: None, scanned: 0 }
    }

    /// Feeds bytes; returns the complete frames in them.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Vec<u8>>, StreamError> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            if let Some(n) = self.body {
                if self.buf.len() < n {
                    return Ok(out);
                }
                out.push(self.buf.drain(..n).collect());
                self.body = None;
                continue;
            }
            let Some(at) = find(&self.buf, &self.delim) else {
                // Nothing but the tail that may begin a delimiter is worth keeping.
                let keep = self.delim.len().min(self.buf.len());
                self.buf.drain(..self.buf.len() - keep);
                self.scanned = 0;
                return Ok(out);
            };
            // A head left incomplete starts `buf` (`at` is 0): search on from where the
            // last search stopped (less the 3 bytes a split `\r\n\r\n` may straddle).
            let from = if at == 0 { self.scanned.saturating_sub(3) } else { 0 };
            let Some(end) = find(&self.buf[at + from..], b"\r\n\r\n").map(|e| e + from) else {
                if self.buf.len() - at > MAX_HEADERS {
                    return Err(StreamError::Headers);
                }
                self.buf.drain(..at);
                self.scanned = self.buf.len();
                return Ok(out);
            };
            self.scanned = 0;
            if end > MAX_HEADERS {
                return Err(StreamError::Headers);
            }
            let head = String::from_utf8_lossy(&self.buf[at + self.delim.len()..at + end]).into_owned();
            let len = head
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                .ok_or_else(|| StreamError::Bad("an MJPEG part without Content-Length".into()))?;
            if len > MAX_FRAME {
                return Err(StreamError::Oversize(len));
            }
            self.buf.drain(..at + end + 4);
            self.body = Some(len);
        }
    }
}

/// An HTTP/1.1 chunked body, undone.
#[derive(Default)]
pub struct Dechunk {
    line: Vec<u8>,
    left: usize,
    /// `\r\n` bytes still to skip after a chunk.
    skip: usize,
    done: bool,
}

impl Dechunk {
    pub fn push(&mut self, mut bytes: &[u8]) -> Result<Vec<u8>, StreamError> {
        let mut out = Vec::new();
        while !bytes.is_empty() && !self.done {
            if self.skip > 0 {
                let n = self.skip.min(bytes.len());
                self.skip -= n;
                bytes = &bytes[n..];
            } else if self.left > 0 {
                let n = self.left.min(bytes.len());
                out.extend_from_slice(&bytes[..n]);
                self.left -= n;
                bytes = &bytes[n..];
                if self.left == 0 {
                    self.skip = 2;
                }
            } else {
                let (b, rest) = (bytes[0], &bytes[1..]);
                bytes = rest;
                self.line.push(b);
                if self.line.len() > 64 {
                    return Err(StreamError::Bad("a chunk size line past 64 bytes".into()));
                }
                if self.line.ends_with(b"\r\n") {
                    let s = String::from_utf8_lossy(&self.line[..self.line.len() - 2]).into_owned();
                    self.line.clear();
                    let hex = s.split(';').next().unwrap_or("").trim();
                    let n = usize::from_str_radix(hex, 16)
                        .map_err(|_| StreamError::Bad(format!("a bad chunk size {hex:?}")))?;
                    if n == 0 {
                        self.done = true;
                    }
                    self.left = n;
                }
            }
        }
        Ok(out)
    }
}

/// The response head of the stream: status 200, the multipart boundary, chunked or not.
pub fn parse_head(head: &str) -> Result<(String, bool), StreamError> {
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or("");
    if status.split_whitespace().nth(1) != Some("200") {
        return Err(StreamError::Bad(format!("serve-sim answered {status:?}")));
    }
    let mut boundary = None;
    let mut chunked = false;
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        if k == "content-type" {
            if !v.to_ascii_lowercase().starts_with("multipart/x-mixed-replace") {
                return Err(StreamError::Bad(format!("not an MJPEG stream: {v}")));
            }
            boundary = v
                .split(';')
                .filter_map(|p| p.trim().split_once('='))
                .find(|(n, _)| n.trim().eq_ignore_ascii_case("boundary"))
                .map(|(_, b)| b.trim().trim_matches('"').to_string());
        } else if k == "transfer-encoding" && v.eq_ignore_ascii_case("chunked") {
            chunked = true;
        }
    }
    let b = boundary.filter(|b| !b.is_empty()).ok_or_else(|| StreamError::Bad("no multipart boundary".into()))?;
    Ok((b, chunked))
}

// ---------------------------------------------------------------------------------------
// Input

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Begin,
    Move,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Home,
    Lock,
    VolumeUp,
    VolumeDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

/// What the person does to the device, as the webview sends it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    /// A pointer on the screen, in 0..1 of its width and height.
    Touch {
        phase: Phase,
        x: f64,
        y: f64,
    },
    /// A key by its `KeyboardEvent.code`.
    Key {
        code: String,
        down: bool,
    },
    /// Text typed as key presses (US layout).
    Text {
        text: String,
    },
    Button {
        button: Button,
    },
    Rotate {
        orientation: Orientation,
    },
}

/// serve-sim's control frame tags.
const TAG_TOUCH: u8 = 0x03;
const TAG_BUTTON: u8 = 0x04;
const TAG_KEY: u8 = 0x06;
const TAG_ORIENTATION: u8 = 0x07;
/// HID keyboard usage of left Shift.
const SHIFT: u32 = 0xE1;

/// The HID keyboard usage (page 0x07) of a `KeyboardEvent.code`.
pub fn key_usage(code: &str) -> Option<u32> {
    if let Some(c) = code.strip_prefix("Key") {
        let b = c.as_bytes();
        if b.len() == 1 && b[0].is_ascii_uppercase() {
            return Some(0x04 + u32::from(b[0] - b'A'));
        }
        return None;
    }
    if let Some(d) = code.strip_prefix("Digit") {
        let b = d.as_bytes();
        if b.len() == 1 && b[0].is_ascii_digit() {
            return Some(if b[0] == b'0' { 0x27 } else { 0x1E + u32::from(b[0] - b'1') });
        }
        return None;
    }
    Some(match code {
        "Enter" | "NumpadEnter" => 0x28,
        "Escape" => 0x29,
        "Backspace" => 0x2A,
        "Tab" => 0x2B,
        "Space" => 0x2C,
        "Minus" => 0x2D,
        "Equal" => 0x2E,
        "BracketLeft" => 0x2F,
        "BracketRight" => 0x30,
        "Backslash" => 0x31,
        "Semicolon" => 0x33,
        "Quote" => 0x34,
        "Backquote" => 0x35,
        "Comma" => 0x36,
        "Period" => 0x37,
        "Slash" => 0x38,
        "CapsLock" => 0x39,
        "Home" => 0x4A,
        "PageUp" => 0x4B,
        "Delete" => 0x4C,
        "End" => 0x4D,
        "PageDown" => 0x4E,
        "ArrowRight" => 0x4F,
        "ArrowLeft" => 0x50,
        "ArrowDown" => 0x51,
        "ArrowUp" => 0x52,
        "ControlLeft" => 0xE0,
        "ShiftLeft" => 0xE1,
        "AltLeft" => 0xE2,
        "MetaLeft" => 0xE3,
        "ControlRight" => 0xE4,
        "ShiftRight" => 0xE5,
        "AltRight" => 0xE6,
        "MetaRight" => 0xE7,
        _ => return None,
    })
}

/// A character's key on a US keyboard: its usage and whether Shift is held.
pub fn char_key(c: char) -> Option<(u32, bool)> {
    let shifted = |code: &str| key_usage(code).map(|u| (u, true));
    let plain = |code: &str| key_usage(code).map(|u| (u, false));
    match c {
        'a'..='z' => Some((0x04 + (c as u32 - 'a' as u32), false)),
        'A'..='Z' => Some((0x04 + (c as u32 - 'A' as u32), true)),
        '1'..='9' => Some((0x1E + (c as u32 - '1' as u32), false)),
        '0' => Some((0x27, false)),
        ' ' => plain("Space"),
        '\n' => plain("Enter"),
        '\t' => plain("Tab"),
        '-' => plain("Minus"),
        '=' => plain("Equal"),
        '[' => plain("BracketLeft"),
        ']' => plain("BracketRight"),
        '\\' => plain("Backslash"),
        ';' => plain("Semicolon"),
        '\'' => plain("Quote"),
        '`' => plain("Backquote"),
        ',' => plain("Comma"),
        '.' => plain("Period"),
        '/' => plain("Slash"),
        '_' => shifted("Minus"),
        '+' => shifted("Equal"),
        '{' => shifted("BracketLeft"),
        '}' => shifted("BracketRight"),
        '|' => shifted("Backslash"),
        ':' => shifted("Semicolon"),
        '"' => shifted("Quote"),
        '~' => shifted("Backquote"),
        '<' => shifted("Comma"),
        '>' => shifted("Period"),
        '?' => shifted("Slash"),
        '!' => shifted("Digit1"),
        '@' => shifted("Digit2"),
        '#' => shifted("Digit3"),
        '$' => shifted("Digit4"),
        '%' => shifted("Digit5"),
        '^' => shifted("Digit6"),
        '&' => shifted("Digit7"),
        '*' => shifted("Digit8"),
        '(' => shifted("Digit9"),
        ')' => shifted("Digit0"),
        _ => None,
    }
}

fn frame(tag: u8, body: Value) -> Vec<u8> {
    let mut f = vec![tag];
    f.extend_from_slice(body.to_string().as_bytes());
    f
}

fn key_frame(usage: u32, down: bool) -> Vec<u8> {
    frame(TAG_KEY, json!({"type": if down { "down" } else { "up" }, "usage": usage}))
}

/// The input, checked, as serve-sim control frames.
pub fn encode(ev: &Input) -> Result<Vec<Vec<u8>>, String> {
    Ok(match ev {
        Input::Touch { phase, x, y } => {
            let ok = |v: f64| v.is_finite() && (0.0..=1.0).contains(&v);
            if !ok(*x) || !ok(*y) {
                return Err(format!("touch ({x}, {y}) is outside the screen (0..1)"));
            }
            let t = match phase {
                Phase::Begin => "begin",
                Phase::Move => "move",
                Phase::End => "end",
            };
            vec![frame(TAG_TOUCH, json!({"type": t, "x": x, "y": y}))]
        }
        Input::Key { code, down } => {
            let u = key_usage(code).ok_or_else(|| format!("key {code:?} is not one Mirante sends"))?;
            vec![key_frame(u, *down)]
        }
        Input::Text { text } => {
            if text.len() > MAX_TEXT {
                return Err(format!("text of {} bytes is past the {MAX_TEXT} byte cap", text.len()));
            }
            let mut out = Vec::new();
            for c in text.chars() {
                let (u, shift) =
                    char_key(c).ok_or_else(|| format!("{c:?} cannot be typed on the simulator's keyboard"))?;
                if shift {
                    out.push(key_frame(SHIFT, true));
                }
                out.push(key_frame(u, true));
                out.push(key_frame(u, false));
                if shift {
                    out.push(key_frame(SHIFT, false));
                }
            }
            out
        }
        Input::Button { button } => vec![match button {
            Button::Home => frame(TAG_BUTTON, json!({"button": "home"})),
            Button::Lock => frame(TAG_BUTTON, json!({"button": "lock"})),
            // Consumer page (0x0C) volume usages.
            Button::VolumeUp => frame(TAG_BUTTON, json!({"page": 0x0C, "usage": 0xE9, "phase": "press"})),
            Button::VolumeDown => frame(TAG_BUTTON, json!({"page": 0x0C, "usage": 0xEA, "phase": "press"})),
        }],
        Input::Rotate { orientation } => {
            let o = match orientation {
                Orientation::Portrait => "portrait",
                Orientation::PortraitUpsideDown => "portrait_upside_down",
                Orientation::LandscapeLeft => "landscape_left",
                Orientation::LandscapeRight => "landscape_right",
            };
            vec![frame(TAG_ORIENTATION, json!({"orientation": o}))]
        }
    })
}

/// The webview's event, parsed into the closed enum and encoded (anything else refused).
pub fn check_input(v: Value) -> Result<Vec<Vec<u8>>, BridgeError> {
    let ev: Input =
        serde_json::from_value(v).map_err(|e| BridgeError::Protocol { message: format!("not a device input: {e}") })?;
    encode(&ev).map_err(|message| BridgeError::Protocol { message })
}

// ---------------------------------------------------------------------------------------
// A minimal WebSocket client (RFC 6455)

/// SHA-1 (for the handshake's accept key only).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n =
            (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        s.push(A[(n >> 18) as usize & 63] as char);
        s.push(A[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    s
}

/// The `Sec-WebSocket-Accept` a server must answer `key` with.
pub fn ws_accept(key: &str) -> String {
    base64(&sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()))
}

fn random<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut b = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b)
}

/// One masked client frame.
pub fn ws_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut f = vec![0x80 | opcode];
    let n = payload.len();
    if n < 126 {
        f.push(0x80 | n as u8);
    } else if n <= 0xFFFF {
        f.push(0x80 | 126);
        f.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        f.push(0x80 | 127);
        f.extend_from_slice(&(n as u64).to_be_bytes());
    }
    f.extend_from_slice(&mask);
    f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    f
}

/// Reads an HTTP head (to `\r\n\r\n`) one byte at a time (nothing past it is taken).
fn read_head(s: &mut TcpStream) -> Result<String, StreamError> {
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) => head.push(b[0]),
            _ => return Err(StreamError::Bad("serve-sim closed the connection".into())),
        }
        if head.len() > MAX_HEADERS {
            return Err(StreamError::Headers);
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn connect(port: u16) -> std::io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), CONNECT)?;
    s.set_nodelay(true)?;
    Ok(s)
}

/// The control socket: a writer, and a thread that answers pings and drops the rest.
struct Control {
    w: Arc<Mutex<TcpStream>>,
}

impl Control {
    fn open(port: u16, udid: &str, token: &str) -> Result<Control, String> {
        let mut s = connect(port).map_err(|e| format!("serve-sim's control socket: {e}"))?;
        s.set_read_timeout(Some(CONNECT)).map_err(|e| e.to_string())?;
        s.set_write_timeout(Some(CONNECT)).map_err(|e| e.to_string())?;
        let key = base64(&random::<16>().map_err(|e| e.to_string())?);
        let req = format!(
            "GET /helper/{udid}/ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\
             Authorization: Bearer {token}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
        let head = read_head(&mut s).map_err(|e| e.to_string())?;
        let status = head.lines().next().unwrap_or("");
        if status.split_whitespace().nth(1) != Some("101") {
            return Err(format!("serve-sim refused the control socket: {status}"));
        }
        let accept = head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("sec-websocket-accept"))
            .map(|(_, v)| v.trim().to_string());
        if accept.as_deref() != Some(ws_accept(&key).as_str()) {
            return Err("serve-sim's control socket answered a wrong accept key".into());
        }
        s.set_read_timeout(None).map_err(|e| e.to_string())?;
        let w = Arc::new(Mutex::new(s.try_clone().map_err(|e| e.to_string())?));
        let pong = Arc::clone(&w);
        std::thread::spawn(move || {
            let mut r = s;
            while let Some((op, payload)) = read_ws(&mut r, true) {
                match op {
                    0x8 => break,
                    0x9 => {
                        let Ok(mask) = random::<4>() else { break };
                        let mut w = pong.lock().unwrap_or_else(|e| e.into_inner());
                        if w.write_all(&ws_frame(0xA, &payload, mask)).is_err() {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let _ = r.shutdown(Shutdown::Both);
        });
        Ok(Control { w })
    }

    fn send(&self, frames: &[Vec<u8>]) -> std::io::Result<()> {
        let mut w = self.w.lock().unwrap_or_else(|e| e.into_inner());
        for f in frames {
            w.write_all(&ws_frame(0x2, f, random::<4>()?))?;
        }
        Ok(())
    }

    fn close(&self) {
        let w = self.w.lock().unwrap_or_else(|e| e.into_inner());
        let _ = w.shutdown(Shutdown::Both);
    }
}

/// One frame (opcode, payload); `None` at the end, past [`MAX_WS_IN`], or masked the
/// wrong way: a server's frames are never masked, a client's always are (RFC 6455 §5.1;
/// `from_server` says which side `r` reads).
fn read_ws(r: &mut impl Read, from_server: bool) -> Option<(u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    r.read_exact(&mut h).ok()?;
    let op = h[0] & 0x0F;
    let masked = h[1] & 0x80 != 0;
    if masked == from_server {
        return None;
    }
    let mut n = u64::from(h[1] & 0x7F);
    if n == 126 {
        let mut b = [0u8; 2];
        r.read_exact(&mut b).ok()?;
        n = u64::from(u16::from_be_bytes(b));
    } else if n == 127 {
        let mut b = [0u8; 8];
        r.read_exact(&mut b).ok()?;
        n = u64::from_be_bytes(b);
    }
    if n > MAX_WS_IN {
        return None;
    }
    let mut mask = [0u8; 4];
    if masked {
        r.read_exact(&mut mask).ok()?;
    }
    let mut p = vec![0u8; n as usize];
    r.read_exact(&mut p).ok()?;
    if masked {
        for (i, b) in p.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
    }
    Some((op, p))
}

// ---------------------------------------------------------------------------------------
// Streams

/// The latest frame and the frontend's window, shared by the reader, the sender and acks.
pub struct Slot {
    state: Mutex<SlotState>,
    ready: Condvar,
    /// Frames in flight with no ack for this long end the stream ([`ACK_TIMEOUT`]).
    ack_timeout: Duration,
}

struct SlotState {
    frame: Option<Vec<u8>>,
    inflight: usize,
    /// The last hand-over or ack.
    progress: Instant,
    /// Frames replaced before they were handed over.
    dropped: u64,
    ended: Option<String>,
}

impl Default for Slot {
    fn default() -> Self {
        Slot::new(ACK_TIMEOUT)
    }
}

impl Slot {
    pub fn new(ack_timeout: Duration) -> Slot {
        Slot {
            state: Mutex::new(SlotState {
                frame: None,
                inflight: 0,
                progress: Instant::now(),
                dropped: 0,
                ended: None,
            }),
            ready: Condvar::new(),
            ack_timeout,
        }
    }

    /// A new frame replaces one not handed over yet.
    pub fn put(&self, f: Vec<u8>) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.frame.replace(f).is_some() {
            s.dropped += 1;
        }
        self.ready.notify_all();
    }

    pub fn end(&self, why: String) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.ended.get_or_insert(why);
        self.ready.notify_all();
    }

    pub fn ack(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.inflight = s.inflight.saturating_sub(1);
        s.progress = Instant::now();
        self.ready.notify_all();
    }

    /// The next frame to hand over (counted in flight), or why the stream ended: frames in
    /// flight and no ack for the slot's ack timeout end it too.
    pub fn take(&self) -> Result<Vec<u8>, String> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(why) = &s.ended {
                return Err(why.clone());
            }
            if s.inflight < MAX_INFLIGHT {
                if let Some(f) = s.frame.take() {
                    s.inflight += 1;
                    s.progress = Instant::now();
                    return Ok(f);
                }
            }
            if s.inflight == 0 {
                s = self.ready.wait(s).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            let waited = s.progress.elapsed();
            if waited >= self.ack_timeout {
                let why = format!("the frontend acked no frame for {:?}", self.ack_timeout);
                s.ended = Some(why.clone());
                return Err(why);
            }
            s = self.ready.wait_timeout(s, self.ack_timeout - waited).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    pub fn dropped(&self) -> u64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).dropped
    }
}

struct Session {
    socket: PathBuf,
    grant: DeviceStreamGrant,
    slot: Arc<Slot>,
    /// The MJPEG connection (shut down to stop its reader).
    conn: TcpStream,
    control: Mutex<Option<Control>>,
}

impl Session {
    fn input(&self, frames: &[Vec<u8>]) -> Result<(), BridgeError> {
        let mut c = self.control.lock().unwrap_or_else(|e| e.into_inner());
        for attempt in 0..2 {
            if c.is_none() {
                *c = Some(
                    Control::open(self.grant.port, &self.grant.udid, &self.grant.token)
                        .map_err(|message| BridgeError::Protocol { message })?,
                );
            }
            match c.as_ref().expect("just opened").send(frames) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    if let Some(old) = c.take() {
                        old.close();
                    }
                    if attempt == 1 {
                        return Err(BridgeError::Protocol { message: format!("serve-sim's control socket: {e}") });
                    }
                }
            }
        }
        Ok(())
    }

    fn stop(&self) {
        self.slot.end("closed".into());
        let _ = self.conn.shutdown(Shutdown::Both);
        if let Some(c) = self.control.lock().unwrap_or_else(|e| e.into_inner()).take() {
            c.close();
        }
        let _ = daemon_call::<_, Value>(
            &self.socket,
            method::DEVICE_STREAM_STOP,
            &DeviceStreamStop { stream: self.grant.stream.clone() },
        );
    }
}

fn daemon_call<P: serde::Serialize, R: serde::de::DeserializeOwned>(
    socket: &Path,
    m: &str,
    p: &P,
) -> Result<R, BridgeError> {
    let mut c = Client::connect(socket).map_err(|e| BridgeError::Disconnected { message: e.to_string() })?;
    c.set_timeout(Some(Duration::from_secs(60))).map_err(|e| BridgeError::Disconnected { message: e.to_string() })?;
    let v = serde_json::to_value(p).map_err(|e| BridgeError::Protocol { message: e.to_string() })?;
    Ok(c.call(m, v)?)
}

/// Opens the MJPEG stream (its request sent).
fn open_mjpeg(g: &DeviceStreamGrant) -> Result<TcpStream, String> {
    let mut s = connect(g.port).map_err(|e| format!("serve-sim's stream: {e}"))?;
    s.set_write_timeout(Some(CONNECT)).map_err(|e| e.to_string())?;
    let req = format!(
        "GET /helper/{}/stream.mjpeg HTTP/1.0\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\r\n",
        g.udid, g.port, g.token
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    Ok(s)
}

/// Reads the stream into `slot` until it ends.
fn pump(mut s: TcpStream, slot: &Slot) -> String {
    let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
    let head = match read_head(&mut s) {
        Ok(h) => h,
        Err(e) => return e.to_string(),
    };
    let (boundary, chunked) = match parse_head(&head) {
        Ok(x) => x,
        Err(e) => return e.to_string(),
    };
    // A device whose screen does not change sends nothing for a while: no read timeout.
    let _ = s.set_read_timeout(None);
    let mut parser = Mjpeg::new(&boundary);
    let mut dechunk = chunked.then(Dechunk::default);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match s.read(&mut buf) {
            Ok(0) => return "serve-sim ended the stream".into(),
            Ok(n) => n,
            Err(e) => return format!("serve-sim's stream: {e}"),
        };
        let body = match &mut dechunk {
            Some(d) => match d.push(&buf[..n]) {
                Ok(b) => b,
                Err(e) => return e.to_string(),
            },
            None => buf[..n].to_vec(),
        };
        match parser.push(&body) {
            Ok(frames) => {
                for f in frames {
                    slot.put(f);
                }
            }
            Err(e) => return e.to_string(),
        }
    }
}

/// The open device streams, by id.
pub struct Devices {
    map: Arc<Mutex<HashMap<u32, Arc<Session>>>>,
    next: AtomicU32,
    ack_timeout: Duration,
}

impl Default for Devices {
    fn default() -> Self {
        Devices::with_ack_timeout(ACK_TIMEOUT)
    }
}

impl Devices {
    /// Streams that end when frames go unacked for `ack_timeout` (tests shorten it).
    pub fn with_ack_timeout(ack_timeout: Duration) -> Devices {
        Devices { map: Arc::default(), next: AtomicU32::new(0), ack_timeout }
    }

    /// Starts (or shares) the device's serve-sim through the daemon and streams its frames
    /// into `on_frame` (JPEG bytes), each to be acked ([`Devices::ack`]); `on_end` runs once
    /// with why it ended (not after [`Devices::close`]). The stream ends by itself when
    /// `on_frame` fails (the frontend's channel is gone) or frames go unacked for the ack
    /// timeout ([`ACK_TIMEOUT`]); either way it lets go of the daemon's stream.
    pub fn open(
        &self,
        socket: &Path,
        udid: &str,
        task: Option<String>,
        on_frame: impl FnMut(Vec<u8>) -> Result<(), String> + Send + 'static,
        on_end: impl FnOnce(String) + Send + 'static,
    ) -> Result<u32, BridgeError> {
        let grant: DeviceStreamGrant =
            daemon_call(socket, method::DEVICE_STREAM_START, &DeviceStreamStart { udid: udid.to_string(), task })?;
        let stop = |g: &DeviceStreamGrant| {
            let _ = daemon_call::<_, Value>(
                socket,
                method::DEVICE_STREAM_STOP,
                &DeviceStreamStop { stream: g.stream.clone() },
            );
        };
        let conn = match open_mjpeg(&grant) {
            Ok(c) => c,
            Err(message) => {
                stop(&grant);
                return Err(BridgeError::Protocol { message });
            }
        };
        let reader = match conn.try_clone() {
            Ok(r) => r,
            Err(e) => {
                let _ = conn.shutdown(Shutdown::Both);
                stop(&grant);
                return Err(BridgeError::Protocol { message: e.to_string() });
            }
        };
        let slot = Arc::new(Slot::new(self.ack_timeout));
        let id = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        let session = Arc::new(Session {
            socket: socket.to_path_buf(),
            grant,
            slot: Arc::clone(&slot),
            conn,
            control: Mutex::new(None),
        });
        self.map.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::clone(&session));
        let r_slot = Arc::clone(&slot);
        std::thread::spawn(move || {
            let why = pump(reader, &r_slot);
            r_slot.end(why);
        });
        let me = Arc::clone(&session);
        let map = Arc::clone(&self.map);
        std::thread::spawn(move || {
            let mut on_frame = on_frame;
            let mut last: Option<Instant> = None;
            let why = loop {
                if let Some(t) = last {
                    let since = t.elapsed();
                    if since < MIN_GAP {
                        std::thread::sleep(MIN_GAP - since);
                    }
                }
                match me.slot.take() {
                    Ok(f) => {
                        last = Some(Instant::now());
                        if let Err(e) = on_frame(f) {
                            me.slot.end(format!("the frontend is gone: {e}"));
                        }
                    }
                    Err(why) => break why,
                }
            };
            if why != "closed" {
                // Ended by itself: it leaves the map and lets go of the daemon's stream.
                map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                me.stop();
                on_end(why);
            }
        });
        Ok(id)
    }

    /// The frontend drew one more frame.
    pub fn ack(&self, id: u32) {
        if let Some(s) = self.get(id) {
            s.slot.ack();
        }
    }

    /// A validated input event to the device.
    pub fn input(&self, id: u32, ev: Value) -> Result<(), BridgeError> {
        let frames = check_input(ev)?;
        let s = self.get(id).ok_or_else(|| BridgeError::Protocol { message: format!("no device stream {id}") })?;
        s.input(&frames)
    }

    pub fn close(&self, id: u32) {
        let s = self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        if let Some(s) = s {
            s.stop();
        }
    }

    pub fn close_all(&self) {
        for s in self.take_all() {
            s.stop();
        }
    }

    /// [`Devices::close_all`] without waiting: the streams leave the map now (a stream
    /// opened afterwards is not touched), the daemon hears of it from another thread. For
    /// callers that must not block (a page load, on the main thread).
    pub fn close_all_detached(&self) {
        let all = self.take_all();
        if !all.is_empty() {
            std::thread::spawn(move || all.iter().for_each(|s| s.stop()));
        }
    }

    fn take_all(&self) -> Vec<Arc<Session>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).drain().map(|(_, s)| s).collect()
    }

    fn get(&self, id: u32) -> Option<Arc<Session>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned()
    }

    /// Frames replaced before the frontend took them (tests, diagnostics).
    pub fn dropped(&self, id: u32) -> Option<u64> {
        self.get(id).map(|s| s.slot.dropped())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeDaemon;
    use mirante_ipc::test_dir::TestDir;
    use std::net::TcpListener;
    use std::sync::mpsc;

    const UDID: &str = "5B8E9D9C-0F0A-4A6B-9D0E-1C2B3A4D5E6F";

    fn fixture() -> Vec<u8> {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/serve-sim-3frames.mjpeg")).unwrap()
    }

    fn part(jpeg: &[u8]) -> Vec<u8> {
        let mut p =
            format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", jpeg.len()).into_bytes();
        p.extend_from_slice(jpeg);
        p.extend_from_slice(b"\r\n");
        p
    }

    /// A token-shaped value made at run time (no secret-looking literal in the source).
    fn token() -> String {
        base64(&random::<24>().unwrap())
    }

    #[test]
    fn mjpeg_fixture_splits_into_its_frames_at_any_cut() {
        let body = fixture();
        for cut in [1, 2, 7, 64, 1000, body.len()] {
            let mut p = Mjpeg::new("frame");
            let mut frames = Vec::new();
            for c in body.chunks(cut) {
                frames.extend(p.push(c).unwrap());
            }
            let sizes: Vec<usize> = frames.iter().map(Vec::len).collect();
            assert_eq!(sizes, [26, 306, 7006], "cut {cut}");
            assert!(frames.iter().all(|f| f.starts_with(&[0xFF, 0xD8]) && f.ends_with(&[0xFF, 0xD9])));
        }
    }

    #[test]
    fn oversize_frame_drops_stream() {
        let mut p = Mjpeg::new("frame");
        let head = format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", MAX_FRAME + 1);
        assert_eq!(p.push(head.as_bytes()), Err(StreamError::Oversize(MAX_FRAME + 1)));
        // Exactly the cap passes.
        let mut p = Mjpeg::new("frame");
        let head = format!("--frame\r\nContent-Length: {MAX_FRAME}\r\n\r\n");
        assert_eq!(p.push(head.as_bytes()).unwrap(), Vec::<Vec<u8>>::new());
        // Endless headers and a part without a length end it too.
        let mut p = Mjpeg::new("frame");
        let mut long = b"--frame\r\nX: ".to_vec();
        long.extend(std::iter::repeat_n(b'a', MAX_HEADERS + 10));
        assert_eq!(p.push(&long), Err(StreamError::Headers));
        let mut p = Mjpeg::new("frame");
        assert!(matches!(p.push(b"--frame\r\nContent-Type: image/jpeg\r\n\r\nxx"), Err(StreamError::Bad(_))));
        // Junk without a delimiter keeps no more than a delimiter's worth.
        let mut p = Mjpeg::new("frame");
        assert!(p.push(&vec![b'x'; 100_000]).unwrap().is_empty());
        assert!(p.buf.len() <= "--frame".len());
    }

    #[test]
    fn response_head_and_chunked_bodies() {
        let (b, chunked) = parse_head(
            "HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\nTransfer-Encoding: chunked\r\n\r\n",
        )
        .unwrap();
        assert_eq!((b.as_str(), chunked), ("frame", true));
        assert_eq!(
            parse_head("HTTP/1.0 200 OK\r\nContent-Type: multipart/x-mixed-replace;boundary=\"x\"\r\n\r\n").unwrap().0,
            "x"
        );
        assert!(parse_head("HTTP/1.1 401 Unauthorized\r\n\r\n").is_err());
        assert!(parse_head("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n").is_err());
        assert!(parse_head("HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace\r\n\r\n").is_err());
        let body = fixture();
        let mut chunked = Vec::new();
        for c in body.chunks(1000) {
            chunked.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
            chunked.extend_from_slice(c);
            chunked.extend_from_slice(b"\r\n");
        }
        chunked.extend_from_slice(b"0\r\n\r\n");
        let mut d = Dechunk::default();
        let mut out = Vec::new();
        for c in chunked.chunks(13) {
            out.extend(d.push(c).unwrap());
        }
        assert_eq!(out, body);
        assert!(Dechunk::default().push(b"zz\r\n").is_err());
    }

    #[test]
    fn a_head_in_small_reads_is_searched_once() {
        // A part's head arriving a byte at a time: each push searches on from where the last
        // one stopped, and the frame still comes out whole.
        let p = part(&[0xFF, 0xD8, 1, 2, 0xFF, 0xD9]);
        let head_end = find(&p, b"\r\n\r\n").unwrap();
        let mut m = Mjpeg::new("frame");
        let mut frames = Vec::new();
        for (i, b) in p.iter().enumerate() {
            frames.extend(m.push(std::slice::from_ref(b)).unwrap());
            // Once the delimiter is in, until the head's end.
            if i + 1 >= b"--frame".len() && i < head_end + 3 {
                assert_eq!(m.scanned, i + 1, "byte {i}");
            }
        }
        assert_eq!(frames, [vec![0xFF, 0xD8, 1, 2, 0xFF, 0xD9]]);
        // A head past the cap still fails, a byte at a time.
        let mut m = Mjpeg::new("frame");
        let big = format!("--frame\r\nX: {}", "a".repeat(MAX_HEADERS + 10));
        let failed = big.as_bytes().chunks(1).any(|c| m.push(c).is_err());
        assert!(failed);
    }

    #[test]
    fn a_masked_server_frame_is_refused() {
        let unmasked = [0x82, 2, b'{', b'}'];
        let masked = ws_frame(0x2, b"{}", [1, 2, 3, 4]);
        assert_eq!(read_ws(&mut std::io::Cursor::new(unmasked), true), Some((0x2, b"{}".to_vec())));
        assert_eq!(read_ws(&mut std::io::Cursor::new(masked.clone()), true), None);
        // And the other way round for what a client sends.
        assert_eq!(read_ws(&mut std::io::Cursor::new(masked), false), Some((0x2, b"{}".to_vec())));
        assert_eq!(read_ws(&mut std::io::Cursor::new(unmasked), false), None);
    }

    #[test]
    fn frames_unacked_past_the_timeout_end_the_slot() {
        let s = Arc::new(Slot::new(Duration::from_millis(200)));
        // Nothing in flight: no timeout, however long nothing comes.
        let t = {
            let s = Arc::clone(&s);
            std::thread::spawn(move || s.take())
        };
        std::thread::sleep(Duration::from_millis(500));
        s.put(vec![1]);
        assert_eq!(t.join().unwrap().unwrap(), [1]);
        // Acked in time: still going.
        std::thread::sleep(Duration::from_millis(100));
        s.ack();
        s.put(vec![2]);
        assert_eq!(s.take().unwrap(), [2]);
        // In flight and never acked: it ends, and stays ended.
        let t0 = Instant::now();
        let why = s.take().unwrap_err();
        assert!(why.contains("acked no frame"), "{why}");
        assert!(t0.elapsed() >= Duration::from_millis(150), "{:?}", t0.elapsed());
        s.ack();
        s.put(vec![3]);
        assert!(s.take().is_err());
    }

    #[test]
    fn latest_frame_wins() {
        let s = Slot::default();
        s.put(vec![1]);
        s.put(vec![2]);
        assert_eq!(s.take().unwrap(), [2]);
        s.put(vec![3]);
        assert_eq!(s.take().unwrap(), [3]);
        // Both in flight: new frames replace each other until an ack makes room.
        s.put(vec![4]);
        s.put(vec![5]);
        s.put(vec![6]);
        assert_eq!(s.dropped(), 3);
        s.ack();
        assert_eq!(s.take().unwrap(), [6]);
        s.end("gone".into());
        assert_eq!(s.take(), Err("gone".into()));
    }

    #[test]
    fn text_over_1k_refused() {
        let ok = "a".repeat(MAX_TEXT);
        assert_eq!(check_input(json!({"type": "text", "text": ok})).unwrap().len(), 2 * MAX_TEXT);
        let long = "a".repeat(MAX_TEXT + 1);
        assert!(check_input(json!({"type": "text", "text": long})).is_err());
        // Characters the US keyboard cannot type are refused, not dropped.
        assert!(check_input(json!({"type": "text", "text": "olá"})).is_err());
        let f = check_input(json!({"type": "text", "text": "A!"})).unwrap();
        let keys: Vec<Value> = f
            .iter()
            .map(|f| {
                assert_eq!(f[0], TAG_KEY);
                serde_json::from_slice(&f[1..]).unwrap()
            })
            .collect();
        assert_eq!(
            keys,
            [
                json!({"type": "down", "usage": 0xE1}),
                json!({"type": "down", "usage": 0x04}),
                json!({"type": "up", "usage": 0x04}),
                json!({"type": "up", "usage": 0xE1}),
                json!({"type": "down", "usage": 0xE1}),
                json!({"type": "down", "usage": 0x1E}),
                json!({"type": "up", "usage": 0x1E}),
                json!({"type": "up", "usage": 0xE1}),
            ]
        );
    }

    #[test]
    fn coords_outside_0_1_refused() {
        for (x, y) in [(-0.01, 0.5), (0.5, 1.01), (2.0, 2.0)] {
            assert!(check_input(json!({"type": "touch", "phase": "begin", "x": x, "y": y})).is_err(), "{x},{y}");
        }
        assert!(encode(&Input::Touch { phase: Phase::Move, x: f64::NAN, y: 0.5 }).is_err());
        let f = check_input(json!({"type": "touch", "phase": "end", "x": 0.0, "y": 1.0})).unwrap();
        assert_eq!(f[0][0], TAG_TOUCH);
        assert_eq!(serde_json::from_slice::<Value>(&f[0][1..]).unwrap(), json!({"type": "end", "x": 0.0, "y": 1.0}));
        // The enum is closed: other shapes, keys and fields are refused.
        for bad in [
            json!({"type": "command", "command": "ls"}),
            json!({"type": "touch", "phase": "tap", "x": 0.5, "y": 0.5}),
            json!({"type": "touch", "phase": "begin", "x": 0.5, "y": 0.5, "edge": 1}),
            json!({"type": "key", "code": "F13", "down": true}),
            json!({"type": "button", "button": "siri"}),
            json!({"type": "rotate", "orientation": "sideways"}),
            json!("text"),
        ] {
            assert!(check_input(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn buttons_rotation_and_keys_encode_as_serve_sim_expects() {
        let one = |v: Value| {
            let f = check_input(v).unwrap();
            assert_eq!(f.len(), 1);
            (f[0][0], serde_json::from_slice::<Value>(&f[0][1..]).unwrap())
        };
        assert_eq!(one(json!({"type": "button", "button": "home"})), (TAG_BUTTON, json!({"button": "home"})));
        assert_eq!(one(json!({"type": "button", "button": "lock"})), (TAG_BUTTON, json!({"button": "lock"})));
        assert_eq!(
            one(json!({"type": "button", "button": "volume_up"})),
            (TAG_BUTTON, json!({"page": 12, "usage": 0xE9, "phase": "press"}))
        );
        assert_eq!(
            one(json!({"type": "rotate", "orientation": "landscape_left"})),
            (TAG_ORIENTATION, json!({"orientation": "landscape_left"}))
        );
        assert_eq!(
            one(json!({"type": "key", "code": "Enter", "down": true})),
            (TAG_KEY, json!({"type": "down", "usage": 0x28}))
        );
        assert_eq!(key_usage("KeyZ"), Some(0x1D));
        assert_eq!(key_usage("Digit0"), Some(0x27));
        assert_eq!(key_usage("Digit1"), Some(0x1E));
        assert_eq!(key_usage("Keyz"), None);
    }

    #[test]
    fn websocket_handshake_pieces() {
        // RFC 6455 §1.3's example.
        assert_eq!(ws_accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        let hex: String = sha1(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
        let f = ws_frame(0x2, &[1, 2, 3], [9, 8, 7, 6]);
        assert_eq!(f, [0x82, 0x83, 9, 8, 7, 6, 1 ^ 9, 2 ^ 8, 3 ^ 7]);
        assert_eq!(&ws_frame(0x2, &[0; 300], [0; 4])[..4], [0x82, 0x80 | 126, 1, 44]);
    }

    /// A stand-in for serve-sim on loopback: the MJPEG stream gets the parts sent on
    /// `frames`; the control socket's decoded frames (and each request's head) come back.
    struct FakeSim {
        port: u16,
        frames: mpsc::Sender<Vec<u8>>,
        heads: mpsc::Receiver<String>,
        control: mpsc::Receiver<Vec<u8>>,
    }

    fn fake_sim() -> FakeSim {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (ftx, frx) = mpsc::channel::<Vec<u8>>();
        let (htx, hrx) = mpsc::channel();
        let (ctx, crx) = mpsc::channel();
        let frx = Arc::new(Mutex::new(frx));
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let (frx, htx, ctx) = (Arc::clone(&frx), htx.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let mut c = c;
                    let Ok(head) = read_head(&mut c) else { return };
                    let _ = htx.send(head.clone());
                    if head.contains("stream.mjpeg") {
                        let _ = c.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\n\r\n",
                        );
                        let frx = frx.lock().unwrap();
                        while let Ok(p) = frx.recv() {
                            if c.write_all(&p).is_err() {
                                return;
                            }
                        }
                    } else if head.contains("/ws") {
                        let key = head
                            .lines()
                            .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
                            .unwrap()
                            .trim()
                            .to_string();
                        let resp = format!(
                            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                            ws_accept(&key)
                        );
                        let _ = c.write_all(resp.as_bytes());
                        // A server frame first (serve-sim's config), unmasked.
                        let _ = c.write_all(&[0x82, 3, 0x82, b'{', b'}']);
                        while let Some((op, p)) = read_ws(&mut c, false) {
                            if op == 0x2 {
                                let _ = ctx.send(p);
                            }
                        }
                    }
                });
            }
        });
        FakeSim { port, frames: ftx, heads: hrx, control: crx }
    }

    fn setup() -> (TestDir, FakeDaemon, FakeSim, String) {
        let d = TestDir::new();
        let daemon = FakeDaemon::start(&d.path().join("d.sock"));
        let sim = fake_sim();
        let tok = token();
        daemon.set_device_grant(sim.port, &tok);
        (d, daemon, sim, tok)
    }

    #[test]
    fn a_stream_sends_the_bearer_draws_frames_and_lets_go_on_close() {
        let (_d, daemon, sim, tok) = setup();
        let devices = Devices::default();
        let (tx, rx) = mpsc::channel();
        let id = devices
            .open(
                &daemon.socket,
                UDID,
                Some("t1".into()),
                move |f| tx.send(f).map_err(|e| e.to_string()),
                |_| panic!("ended"),
            )
            .unwrap();
        let start = daemon.calls().into_iter().find(|(m, _)| m == method::DEVICE_STREAM_START).unwrap();
        assert_eq!(start.1, json!({"udid": UDID, "task": "t1"}));
        let head = sim.heads.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(head.starts_with(&format!("GET /helper/{UDID}/stream.mjpeg HTTP/1.0\r\n")), "{head}");
        assert!(head.contains(&format!("Authorization: Bearer {tok}\r\n")), "{head}");
        sim.frames.send(fixture()).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(first.starts_with(&[0xFF, 0xD8]));
        devices.ack(id);
        devices.close(id);
        assert!(daemon.wait_calls(method::DEVICE_STREAM_STOP, 1, Duration::from_secs(5)));
        let stop = daemon.calls().into_iter().find(|(m, _)| m == method::DEVICE_STREAM_STOP).unwrap();
        assert_eq!(stop.1, json!({"stream": "s1"}));
        assert!(devices.input(id, json!({"type": "button", "button": "home"})).is_err());
    }

    #[test]
    fn an_oversize_frame_ends_the_stream_and_lets_go() {
        let (_d, daemon, sim, _tok) = setup();
        let devices = Devices::default();
        let (etx, erx) = mpsc::channel();
        devices.open(&daemon.socket, UDID, None, |_| Ok(()), move |why| etx.send(why).unwrap()).unwrap();
        let big = format!("--frame\r\nContent-Length: {}\r\n\r\n", MAX_FRAME * 2);
        sim.frames.send(big.into_bytes()).unwrap();
        let why = erx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(why.contains("cap"), "{why}");
        assert!(daemon.wait_calls(method::DEVICE_STREAM_STOP, 1, Duration::from_secs(5)));
    }

    #[test]
    fn a_frontend_behind_gets_the_latest_frame_at_most_30_a_second() {
        let (_d, daemon, sim, _tok) = setup();
        let devices = Arc::new(Devices::default());
        let (tx, rx) = mpsc::channel::<(Vec<u8>, Instant)>();
        let id = devices
            .open(&daemon.socket, UDID, None, move |f| tx.send((f, Instant::now())).map_err(|e| e.to_string()), |_| {})
            .unwrap();
        // Two frames fill the window (nothing acked).
        for n in 1..=2u8 {
            sim.frames.send(part(&[n; 10])).unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, [n; 10]);
        }
        for n in 3..=6u8 {
            sim.frames.send(part(&[n; 10])).unwrap();
        }
        std::thread::sleep(Duration::from_millis(200));
        assert!(rx.try_recv().is_err(), "a frame went past the window");
        devices.ack(id);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().0, [6; 10], "not the latest");
        assert_eq!(devices.dropped(id), Some(3));
        // Acked at once, a burst still comes no faster than one frame per MIN_GAP.
        devices.ack(id);
        devices.ack(id);
        let pacer = {
            let devices = Arc::clone(&devices);
            std::thread::spawn(move || {
                let mut times = Vec::new();
                while let Ok((_, t)) = rx.recv_timeout(Duration::from_millis(500)) {
                    devices.ack(id);
                    times.push(t);
                }
                times
            })
        };
        for n in 0..40u8 {
            sim.frames.send(part(&[n; 10])).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        let times = pacer.join().unwrap();
        assert!(times.len() >= 2, "{}", times.len());
        for w in times.windows(2) {
            assert!(w[1] - w[0] >= MIN_GAP - Duration::from_millis(2), "{:?}", w[1] - w[0]);
        }
        devices.close(id);
    }

    #[test]
    fn a_frontend_gone_ends_the_stream_and_lets_go() {
        // The webview's channel is gone (a reload): the first failed send ends the stream.
        let (_d, daemon, sim, _tok) = setup();
        let devices = Devices::default();
        let (etx, erx) = mpsc::channel();
        let id = devices
            .open(&daemon.socket, UDID, None, |_| Err("channel closed".into()), move |why| etx.send(why).unwrap())
            .unwrap();
        sim.frames.send(part(&[1; 10])).unwrap();
        let why = erx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(why.contains("frontend is gone"), "{why}");
        assert!(daemon.wait_calls(method::DEVICE_STREAM_STOP, 1, Duration::from_secs(5)));
        assert!(devices.input(id, json!({"type": "button", "button": "home"})).is_err(), "still in the map");
    }

    #[test]
    fn a_frontend_that_stops_acking_ends_the_stream_and_lets_go() {
        let (_d, daemon, sim, _tok) = setup();
        let devices = Devices::with_ack_timeout(Duration::from_millis(300));
        let (etx, erx) = mpsc::channel();
        let id = devices.open(&daemon.socket, UDID, None, |_| Ok(()), move |why| etx.send(why).unwrap()).unwrap();
        sim.frames.send(part(&[1; 10])).unwrap();
        let why = erx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(why.contains("acked no frame"), "{why}");
        assert!(daemon.wait_calls(method::DEVICE_STREAM_STOP, 1, Duration::from_secs(5)));
        assert!(devices.dropped(id).is_none(), "still in the map");
    }

    #[test]
    fn input_goes_over_the_control_socket() {
        let (_d, daemon, sim, tok) = setup();
        let devices = Devices::default();
        let id = devices.open(&daemon.socket, UDID, None, |_| Ok(()), |_| {}).unwrap();
        let _ = sim.heads.recv_timeout(Duration::from_secs(5)).unwrap();
        devices.input(id, json!({"type": "touch", "phase": "begin", "x": 0.25, "y": 0.75})).unwrap();
        let head = sim.heads.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(head.starts_with(&format!("GET /helper/{UDID}/ws HTTP/1.1\r\n")), "{head}");
        assert!(head.contains(&format!("Origin: http://127.0.0.1:{}\r\n", sim.port)), "{head}");
        assert!(head.contains(&format!("Authorization: Bearer {tok}\r\n")), "{head}");
        let f = sim.control.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(f[0], TAG_TOUCH);
        assert_eq!(serde_json::from_slice::<Value>(&f[1..]).unwrap(), json!({"type": "begin", "x": 0.25, "y": 0.75}));
        devices.input(id, json!({"type": "rotate", "orientation": "portrait"})).unwrap();
        assert_eq!(sim.control.recv_timeout(Duration::from_secs(5)).unwrap()[0], TAG_ORIENTATION);
        // A refused event sends nothing.
        assert!(devices.input(id, json!({"type": "text", "text": "x".repeat(2000)})).is_err());
        assert!(sim.control.recv_timeout(Duration::from_millis(200)).is_err());
        devices.close_all();
    }

    #[test]
    fn a_stream_that_cannot_connect_lets_go_of_the_daemons_stream() {
        // The daemon granted a stream, but nothing answers on its port: the open fails and
        // the daemon's stream ref is released (else serve-sim would stay up as if viewed).
        let d = TestDir::new();
        let daemon = FakeDaemon::start(&d.path().join("d.sock"));
        let dead = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        daemon.set_device_grant(dead, &token());
        let devices = Devices::default();
        let r = devices.open(&daemon.socket, UDID, None, |_| Ok(()), |_| panic!("ended"));
        assert!(matches!(r, Err(BridgeError::Protocol { .. })), "{r:?}");
        assert!(daemon.wait_calls(method::DEVICE_STREAM_STOP, 1, Duration::from_secs(5)));
        let stop = daemon.calls().into_iter().find(|(m, _)| m == method::DEVICE_STREAM_STOP).unwrap();
        assert_eq!(stop.1, json!({"stream": "s1"}));
    }

    #[test]
    fn close_all_detached_lets_go_without_waiting() {
        let (_d, daemon, _sim, _tok) = setup();
        let devices = Devices::default();
        let a = devices.open(&daemon.socket, UDID, None, |_| Ok(()), |_| panic!("ended")).unwrap();
        devices.close_all_detached();
        assert!(devices.dropped(a).is_none(), "left the map at once");
        assert!(daemon.wait_calls(method::DEVICE_STREAM_STOP, 1, Duration::from_secs(5)));
        // A stream opened afterwards is not touched.
        let b = devices.open(&daemon.socket, UDID, None, |_| Ok(()), |_| {}).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(devices.dropped(b).is_some());
        devices.close_all();
    }
}
