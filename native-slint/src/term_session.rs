use slint::platform::Key;
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroU16;

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// Zero-based line index counting from the top of scrollback (negative) or visible screen (0..rows).
    pub line_offset: isize,
    pub col_start: usize,
    pub col_len: usize,
    pub line_text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellPos {
    /// Line index where `0..rows` is the visible viewport at current scrollback offset.
    pub row: usize,
    pub col: usize,
}

/// Decoupled terminal screen + raw replay ring buffer that survives WS detach / tab switching.
pub struct TerminalBuffer {
    pub parser: vt100::Parser,
    raw_replay: VecDeque<u8>,
    max_replay_bytes: usize,
    cols: u16,
    rows: u16,
    pub dirty: bool,
}

impl TerminalBuffer {
    pub fn new(cols: u16, rows: u16, scrollback: usize, max_replay_bytes: usize) -> Self {
        Self {
            parser: vt100::Parser::new(nz(rows), nz(cols), scrollback),
            raw_replay: VecDeque::with_capacity(max_replay_bytes.min(64 * 1024)),
            max_replay_bytes,
            cols: cols.max(1),
            rows: rows.max(1),
            dirty: true,
        }
    }

    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// Resize only when dimensions actually change (ConPTY redraws whole TUI even on identical resize).
    pub fn resize_if_changed(&mut self, cols: u16, rows: u16) -> bool {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if self.cols == cols && self.rows == rows {
            return false;
        }
        self.cols = cols;
        self.rows = rows;
        self.parser.set_size(nz(rows), nz(cols));
        self.dirty = true;
        true
    }

    pub fn feed_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.parser.process(bytes);
        if self.max_replay_bytes > 0 {
            if bytes.len() >= self.max_replay_bytes {
                self.raw_replay.clear();
                self.raw_replay
                    .extend(&bytes[bytes.len() - self.max_replay_bytes..]);
            } else {
                let total = self.raw_replay.len() + bytes.len();
                if total > self.max_replay_bytes {
                    let drop_count = total - self.max_replay_bytes;
                    self.raw_replay.drain(..drop_count);
                }
                self.raw_replay.extend(bytes);
            }
        }
        self.dirty = true;
    }

    /// Snapshot buffered bytes for re-attaching a detached view/tab without losing output.
    pub fn replay_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.raw_replay.len());
        let (a, b) = self.raw_replay.as_slices();
        out.extend_from_slice(a);
        out.extend_from_slice(b);
        out
    }

    pub fn reset_replay(&mut self) {
        self.raw_replay.clear();
    }

    pub fn scroll_lines(&mut self, delta: i32) {
        let current = self.parser.screen().scrollback() as i32;
        let next = if delta == 0 {
            0
        } else {
            (current + delta).max(0) as usize
        };
        self.parser.screen_mut().set_scrollback(next);
        self.dirty = true;
    }

    pub fn extract_selection(&self, from: CellPos, to: CellPos) -> String {
        let (start, end) = if (from.row, from.col) <= (to.row, to.col) {
            (from, to)
        } else {
            (to, from)
        };
        let screen = self.parser.screen();
        let (rows, cols) = screen.size();
        let max_row = rows.get() as usize;
        let max_col = cols.get() as usize;
        if max_row == 0 || max_col == 0 || start.row >= max_row {
            return String::new();
        }
        let end_row = end.row.min(max_row - 1);
        let mut lines = Vec::with_capacity(end_row - start.row + 1);
        for row in start.row..=end_row {
            let col_lo = if row == start.row { start.col.min(max_col) } else { 0 };
            let col_hi = if row == end_row {
                (end.col + 1).min(max_col)
            } else {
                max_col
            };
            let mut line = String::new();
            for col in col_lo..col_hi {
                if let Some(cell) = screen.cell(row as u16, col as u16) {
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let text = cell.contents();
                    if text.is_empty() {
                        line.push(' ');
                    } else {
                        line.push_str(text);
                    }
                }
            }
            lines.push(line.trim_end().to_string());
        }
        lines.join("\n")
    }

    /// Searches across the current scrollback history and visible screen.
    pub fn search_visible_and_scrollback(&mut self, query: &str, case_sensitive: bool) -> Vec<SearchHit> {
        if query.is_empty() {
            return Vec::new();
        }
        let prev_scroll = self.parser.screen().scrollback();
        let needle = if case_sensitive {
            query.to_string()
        } else {
            query.to_lowercase()
        };

        // Measure max reachable scrollback dynamically by temporarily asking for usize::MAX.
        self.parser.screen_mut().set_scrollback(usize::MAX);
        let total_scrollback = self.parser.screen().scrollback();
        let (rows_u16, _) = self.parser.screen().size();
        let rows = rows_u16.get() as usize;

        let total_lines = total_scrollback + rows;
        let mut seen_rows: Vec<(isize, String)> = Vec::new();

        // Walk from oldest scrollback offset down to live screen line-by-line cleanly without duplicating overlap.
        let mut offset = total_scrollback;
        while offset > 0 {
            self.parser.screen_mut().set_scrollback(offset);
            let screen = self.parser.screen();
            let take = rows.min(offset);
            for r in 0..take {
                let line = row_text(screen, r as u16);
                let line_idx = -((offset - r) as isize);
                seen_rows.push((line_idx, line));
            }
            offset = offset.saturating_sub(take);
        }
        self.parser.screen_mut().set_scrollback(0);
        let live_screen = self.parser.screen();
        for r in 0..rows {
            seen_rows.push((r as isize, row_text(live_screen, r as u16)));
        }

        // Restore caller's viewport offset.
        self.parser.screen_mut().set_scrollback(prev_scroll);
        let _ = total_lines;

        let mut hits = Vec::new();
        for (line_offset, text) in seen_rows {
            if text.is_empty() {
                continue;
            }
            let hay = if case_sensitive { text.clone() } else { text.to_lowercase() };
            let mut pos = 0usize;
            while let Some(found) = hay[pos..].find(&needle) {
                let byte_idx = pos + found;
                hits.push(SearchHit {
                    line_offset,
                    col_start: text[..byte_idx].chars().count(),
                    col_len: query.chars().count(),
                    line_text: text.clone(),
                });
                pos = byte_idx + needle.len().max(1);
            }
        }
        hits
    }
}

fn row_text(screen: &vt100::Screen, row: u16) -> String {
    let (_, cols) = screen.size();
    let mut line = String::new();
    for col in 0..cols.get() {
        if let Some(cell) = screen.cell(row, col) {
            if cell.is_wide_continuation() {
                continue;
            }
            let contents = cell.contents();
            if contents.is_empty() {
                line.push(' ');
            } else {
                line.push_str(contents);
            }
        }
    }
    line.trim_end().to_string()
}

/// Manages detached/active tab terminal states so switching tabs preserves state & scrollback cleanly.
pub struct TabTerminalRegistry {
    tabs: HashMap<String, TerminalBuffer>,
    active_tab: Option<String>,
}

impl Default for TabTerminalRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TabTerminalRegistry {
    pub fn new() -> Self {
        Self {
            tabs: HashMap::new(),
            active_tab: None,
        }
    }

    pub fn ensure_tab(&mut self, id: &str, cols: u16, rows: u16) -> &mut TerminalBuffer {
        if self.active_tab.is_none() {
            self.active_tab = Some(id.to_string());
        }
        self.tabs
            .entry(id.to_string())
            .or_insert_with(|| TerminalBuffer::new(cols, rows, 4000, 200 * 1024))
    }

    pub fn switch_tab(&mut self, id: &str) -> Option<&mut TerminalBuffer> {
        if self.tabs.contains_key(id) {
            self.active_tab = Some(id.to_string());
            self.tabs.get_mut(id)
        } else {
            None
        }
    }

    pub fn active_id(&self) -> Option<&str> {
        self.active_tab.as_deref()
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut TerminalBuffer> {
        self.tabs.get_mut(id)
    }

    pub fn close_tab(&mut self, id: &str) -> bool {
        let removed = self.tabs.remove(id).is_some();
        if self.active_tab.as_deref() == Some(id) {
            self.active_tab = self.tabs.keys().next().cloned();
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseWheelAction {
    ScrollViewport(i32),
    SendBytes(&'static str),
    SendOwned(u8, u16, u16, bool),
}

/// Converts a mouse wheel tick into either SGR mouse reporting (when active), alternate-screen pager arrows, or viewport scrollback.
pub fn mouse_wheel_bytes(
    mouse_mode: vt100::MouseProtocolMode,
    alternate_screen: bool,
    delta_lines: i32,
    col_1based: u16,
    row_1based: u16,
) -> Vec<u8> {
    if delta_lines == 0 {
        return Vec::new();
    }
    let up = delta_lines < 0;
    let count = delta_lines.unsigned_abs().min(12) as usize;
    match mouse_mode {
        vt100::MouseProtocolMode::None => {
            if alternate_screen {
                let arrow = if up { b"\x1b[A" } else { b"\x1b[B" };
                let mut out = Vec::with_capacity(count * 3);
                for _ in 0..count {
                    out.extend_from_slice(arrow);
                }
                out
            } else {
                Vec::new()
            }
        }
        _ => {
            // SGR 1006 wheel encoding: button 64 = wheel up, button 65 = wheel down.
            let code = if up { 64 } else { 65 };
            let col = col_1based.max(1);
            let row = row_1based.max(1);
            let mut out = Vec::new();
            for _ in 0..count {
                out.extend_from_slice(format!("\x1b[<{code};{col};{row}M").as_bytes());
            }
            out
        }
    }
}

/// Extended VT/ANSI key translation supporting F1-F12, Shift+Tab, AltGr/IME UTF-8 strings, and cursor application mode.
pub fn encode_key(text: &str, ctrl: bool, alt: bool, shift: bool, application_cursor: bool) -> Option<String> {
    let arrows = [
        (Key::UpArrow, "A"),
        (Key::DownArrow, "B"),
        (Key::RightArrow, "C"),
        (Key::LeftArrow, "D"),
        (Key::Home, "H"),
        (Key::End, "F"),
    ];
    for (k, suffix) in arrows {
        let s: slint::SharedString = k.into();
        if text == s.as_str() {
            return Some(format!("\x1b{}{suffix}", if application_cursor { "O" } else { "[" }));
        }
    }

    let tab_s: slint::SharedString = Key::Tab.into();
    if text == tab_s.as_str() {
        return Some(if shift { "\x1b[Z".into() } else { "\t".into() });
    }

    let fn_keys = [
        (Key::F1, "\x1bOP"),
        (Key::F2, "\x1bOQ"),
        (Key::F3, "\x1bOR"),
        (Key::F4, "\x1bOS"),
        (Key::F5, "\x1b[15~"),
        (Key::F6, "\x1b[17~"),
        (Key::F7, "\x1b[18~"),
        (Key::F8, "\x1b[19~"),
        (Key::F9, "\x1b[20~"),
        (Key::F10, "\x1b[21~"),
        (Key::F11, "\x1b[23~"),
        (Key::F12, "\x1b[24~"),
    ];
    for (k, seq) in fn_keys {
        let s: slint::SharedString = k.into();
        if text == s.as_str() {
            return Some(seq.into());
        }
    }

    let fixed = [
        (Key::Delete, "\x1b[3~"),
        (Key::Insert, "\x1b[2~"),
        (Key::PageUp, "\x1b[5~"),
        (Key::PageDown, "\x1b[6~"),
        (Key::Backspace, "\x7f"),
        (Key::Return, "\r"),
        (Key::Escape, "\x1b"),
    ];
    for (k, seq) in fixed {
        let s: slint::SharedString = k.into();
        if text == s.as_str() {
            return Some(seq.into());
        }
    }

    if text == "\n" {
        return Some("\r".into());
    }
    let first = text.chars().next()?;
    if first.is_control() && first != '\t' {
        return Some(text.into());
    }
    if ('\u{e000}'..='\u{f8ff}').contains(&first) {
        return None;
    }
    // Windows AltGr is reported as Ctrl+Alt; only treat pure Ctrl (without Alt) as C0 control code.
    if ctrl && !alt && first.is_ascii() {
        return Some(((first.to_ascii_uppercase() as u8 & 0x1f) as char).to_string());
    }
    Some(if alt && !ctrl {
        format!("\x1b{text}")
    } else {
        text.into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_replay_and_tab_switching_retain_output() {
        let mut reg = TabTerminalRegistry::new();
        {
            let b1 = reg.ensure_tab("term-1", 80, 24);
            b1.feed_bytes(b"first tab line 1\r\n");
        }
        reg.ensure_tab("term-2", 80, 24).feed_bytes(b"second tab output\r\n");
        assert_eq!(reg.switch_tab("term-1").unwrap().parser.screen().contents().contains("first tab"), true);
        let replay = reg.get_mut("term-1").unwrap().replay_bytes();
        assert_eq!(replay, b"first tab line 1\r\n");
        assert!(reg.close_tab("term-1"));
        assert_eq!(reg.active_id(), Some("term-2"));
        assert_eq!(reg.len(), 1);
    }

    #[test]
    fn selection_and_scrollback_search_handle_wide_vietnamese_and_bounds() {
        let mut buf = TerminalBuffer::new(40, 4, 20, 4096);
        for i in 0..8 {
            buf.feed_bytes(format!("Dòng số {i} · Tiếng Việt\r\n").as_bytes());
        }
        let hits = buf.search_visible_and_scrollback("tiếng việt", false);
        assert_eq!(hits.len(), 8);
        assert!(hits[0].line_offset < 0);
        // Extract first visible row text via selection
        let sel = buf.extract_selection(CellPos { row: 0, col: 0 }, CellPos { row: 0, col: 30 });
        assert!(sel.contains("Dòng số"));
    }

    #[test]
    fn resize_dedup_prevents_redundant_pty_resize() {
        let mut buf = TerminalBuffer::new(80, 24, 100, 1024);
        assert!(!buf.resize_if_changed(80, 24));
        assert!(buf.resize_if_changed(100, 30));
        assert!(!buf.resize_if_changed(100, 30));
    }

    #[test]
    fn extended_keys_and_mouse_wheel_modes() {
        let f5: slint::SharedString = Key::F5.into();
        let tab: slint::SharedString = Key::Tab.into();
        assert_eq!(encode_key(&f5, false, false, false, false).as_deref(), Some("\x1b[15~"));
        assert_eq!(encode_key(&tab, false, false, true, false).as_deref(), Some("\x1b[Z"));
        // Ctrl+Alt (AltGr character) preserves Unicode symbol rather than sending C0
        assert_eq!(encode_key("₫", true, true, false, false).as_deref(), Some("₫"));
        // SGR mouse wheel up/down vs alt screen arrow translation
        assert_eq!(mouse_wheel_bytes(vt100::MouseProtocolMode::AnyMotion, false, -2, 5, 10), b"\x1b[<64;5;10M\x1b[<64;5;10M");
        assert_eq!(mouse_wheel_bytes(vt100::MouseProtocolMode::None, true, 2, 1, 1), b"\x1b[B\x1b[B");
        assert_eq!(mouse_wheel_bytes(vt100::MouseProtocolMode::None, false, 2, 1, 1), b"");
    }

    #[test]
    fn high_throughput_vt_stream_completes_within_scrollback_cap() {
        let mut buf = TerminalBuffer::new(120, 40, 2000, 200 * 1024);
        let chunk = "0123456789 \x1b[32mTiếng Việt\x1b[0m line output payload padding!!\r\n".repeat(100);
        // Feed ~12 MiB of mixed VT + UTF-8 chunks rapidly and assert replay cap holds cleanly.
        let iterations = (12 * 1024 * 1024) / chunk.len();
        for _ in 0..iterations {
            buf.feed_bytes(chunk.as_bytes());
        }
        assert_eq!(buf.replay_bytes().len(), 200 * 1024);
        assert!(buf.parser.screen().contents().contains("Tiếng Việt"));
    }
}
