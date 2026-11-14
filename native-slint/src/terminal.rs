use crate::backend::{Backend, segment};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::{net::TcpStream, num::NonZeroU16, sync::{Arc, Mutex, mpsc}, time::Duration};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

pub enum Command { Input(String), Paste(String), Resize(u16, u16), Scroll(i32), Stop }
pub struct TerminalState {
    pub parser: vt100::Parser,
    pub dirty: bool,
    pub status: String,
    pub active: bool,
}
impl TerminalState {
    pub fn new() -> Self {
        Self { parser: vt100::Parser::new(nz(24), nz(80), 2000), dirty: true, status: "Chưa mở phiên".into(), active: false }
    }
}
fn nz(n: u16) -> NonZeroU16 { NonZeroU16::new(n.max(1)).unwrap() }

// Always release a session created by this preview, including failed WS handshakes.
struct Session { backend: Backend, id: String }
impl Drop for Session {
    fn drop(&mut self) { let _ = self.backend.request(reqwest::Method::DELETE, &format!("/api/terminal-sessions/{}", segment(&self.id)), None); }
}

pub fn start(backend: Backend, agent: String, state: Arc<Mutex<TerminalState>>) -> mpsc::Sender<Command> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = run(backend, agent, &state, rx);
        let mut s = state.lock().unwrap();
        s.active = false;
        if let Err(error) = result { s.status = error.to_string(); }
        s.dirty = true;
    });
    tx
}

fn send(socket: &mut WebSocket<MaybeTlsStream<TcpStream>>, value: serde_json::Value) -> Result<()> {
    socket.send(Message::Text(value.to_string().into())).context("Mất kết nối terminal")
}

fn run(backend: Backend, agent: String, state: &Arc<Mutex<TerminalState>>, rx: mpsc::Receiver<Command>) -> Result<()> {
    let info = backend.request(reqwest::Method::POST, "/api/terminal-sessions", Some(&json!({"agent": agent})))?;
    let session = Session { backend: backend.clone(), id: info["id"].as_str().context("Thiếu ID phiên")?.into() };
    let (mut socket, _) = tungstenite::connect(backend.websocket_request(&session.id, 80, 24)?)
        .map_err(|_| anyhow::anyhow!("Không kết nối được WebSocket terminal"))?;
    if let MaybeTlsStream::Plain(stream) = socket.get_mut() {
        stream.set_read_timeout(Some(Duration::from_millis(20)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    }
    {
        let mut s = state.lock().unwrap();
        s.status = format!("Đã kết nối · {agent} · {}", info["cwd"].as_str().unwrap_or(""));
        s.dirty = true;
    }
    loop {
        loop {
            match rx.try_recv() {
                Ok(Command::Input(data)) => {
                    { let mut s = state.lock().unwrap(); s.parser.screen_mut().set_scrollback(0); s.dirty = true; }
                    send(&mut socket, json!({"t":"in", "d":data}))?;
                }
                Ok(Command::Paste(data)) => {
                    let s = state.lock().unwrap();
                    let data = if s.parser.screen().bracketed_paste() { format!("\x1b[200~{data}\x1b[201~") } else { data };
                    drop(s);
                    send(&mut socket, json!({"t":"in", "d":data}))?;
                }
                Ok(Command::Resize(cols, rows)) => {
                    { let mut s = state.lock().unwrap(); s.parser.set_size(nz(rows), nz(cols)); s.dirty = true; }
                    send(&mut socket, json!({"t":"resize", "cols":cols, "rows":rows}))?;
                }
                Ok(Command::Scroll(delta)) => {
                    let mut s = state.lock().unwrap();
                    let offset = if delta == 0 { 0 } else { (s.parser.screen().scrollback() as i32 + delta).max(0) as usize };
                    s.parser.screen_mut().set_scrollback(offset); s.dirty = true;
                }
                Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    state.lock().unwrap().status = "Đã dừng phiên".into();
                    return Ok(());
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        match socket.read() {
            Ok(Message::Text(text)) => {
                let value: serde_json::Value = serde_json::from_str(text.as_str())?;
                let mut s = state.lock().unwrap();
                if value["t"] == "out" {
                    if let Some(data) = value["d"].as_str() { s.parser.process(data.as_bytes()); s.dirty = true; }
                } else if value["t"] == "exit" {
                    s.status = format!("Phiên đã kết thúc · {}", value["code"]); return Ok(());
                }
            }
            Ok(Message::Close(_)) => bail!("Server đã ngắt terminal; bấm Mở để tạo phiên mới"),
            Ok(_) => { let _ = socket.flush(); }
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {},
            Err(_) => bail!("Mất kết nối terminal; bấm Mở để tạo phiên mới"),
        }
    }
}

pub fn key(text: &str, ctrl: bool, alt: bool, application: bool) -> Option<String> {
    use slint::platform::Key;
    let special = [(Key::UpArrow, "A"), (Key::DownArrow, "B"), (Key::RightArrow, "C"), (Key::LeftArrow, "D"), (Key::Home, "H"), (Key::End, "F")];
    for (key, suffix) in special {
        let value: slint::SharedString = key.into();
        if text == value.as_str() { return Some(format!("\x1b{}{suffix}", if application { "O" } else { "[" })); }
    }
    for (key, sequence) in [(Key::Delete, "\x1b[3~"), (Key::Insert, "\x1b[2~"), (Key::PageUp, "\x1b[5~"), (Key::PageDown, "\x1b[6~"), (Key::Backspace, "\x7f"), (Key::Return, "\r"), (Key::Tab, "\t"), (Key::Escape, "\x1b")] {
        let value: slint::SharedString = key.into();
        if text == value.as_str() { return Some(sequence.into()); }
    }
    if text == "\n" { return Some("\r".into()); }
    let c = text.chars().next()?;
    if c.is_control() && c != '\t' { return Some(text.into()); }
    if ('\u{e000}'..='\u{f8ff}').contains(&c) { return None; }
    if ctrl && c.is_ascii() { return Some(((c.to_ascii_uppercase() as u8 & 0x1f) as char).to_string()); }
    Some(if alt { format!("\x1b{text}") } else { text.into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_terminal_state_across_chunk_boundaries() {
        let mut p = vt100::Parser::new(nz(4), nz(20), 10);
        p.process(b"\x1b[3"); p.process(b"1mRED\x1b[0m\r\n");
        for byte in "Tiếng Việt".as_bytes() { p.process(&[*byte]); }
        assert!(p.screen().contents().contains("Tiếng Việt"));
        assert_eq!(p.screen().cell(0, 0).unwrap().fgcolor(), vt100::Color::Idx(1));
        p.process(b"\x1b[?1049hALT"); assert!(p.screen().alternate_screen());
        p.process(b"\x1b[?1049l"); assert!(p.screen().contents().contains("RED"));
        p.set_size(nz(6), nz(30)); assert_eq!(p.screen().size(), (nz(6), nz(30)));
    }
    #[test]
    fn maps_terminal_input_and_cursor_modes() {
        assert_eq!(key("c", true, false, false).as_deref(), Some("\x03"));
        let up: slint::SharedString = slint::platform::Key::UpArrow.into();
        assert_eq!(key(&up, false, false, true).as_deref(), Some("\x1bOA"));
        assert_eq!(key(&up, false, false, false).as_deref(), Some("\x1b[A"));
        assert_eq!(key("Tiếng Việt", false, false, false).as_deref(), Some("Tiếng Việt"));
    }
}
