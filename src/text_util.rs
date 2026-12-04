use openidea_plugin::{Position, Range};
use std::path::Path;

/// Strips leading UTF-8 BOM if present and returns `(clean_text, bom_bytes)`.
pub fn strip_bom(text: &str) -> (&str, usize) {
    if let Some(rest) = text.strip_prefix('\u{FEFF}') {
        (rest, 3)
    } else {
        (text, 0)
    }
}

/// Fast byte-offset <-> UTF-16 Position converter supporting multi-byte UTF-8 and BOM.
#[derive(Debug, Clone)]
pub struct LineIndex {
    line_starts: Vec<usize>,
    text_len: usize,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut line_starts = vec![0];
        for (idx, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(idx + 1);
            }
        }
        Self {
            line_starts,
            text_len: text.len(),
        }
    }

    pub fn position(&self, text: &str, byte_offset: usize) -> Position {
        let clamped = clamp_char_boundary(text, byte_offset.min(self.text_len));
        let line_idx = match self.line_starts.binary_search(&clamped) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx];
        let slice = &text[line_start..clamped];
        let mut col: u32 = 0;
        for ch in slice.chars() {
            // Line 0 skips a leading BOM if present when converting raw offsets.
            if line_idx == 0 && line_start == 0 && col == 0 && ch == '\u{FEFF}' {
                continue;
            }
            col += ch.len_utf16() as u32;
        }
        Position::new(line_idx as u32, col)
    }

    pub fn range(&self, text: &str, start_byte: usize, end_byte: usize) -> Range {
        Range::new(
            self.position(text, start_byte),
            self.position(text, end_byte.max(start_byte)),
        )
    }

    pub fn offset(&self, text: &str, pos: Position) -> Option<usize> {
        let line = pos.line as usize;
        let &line_start = self.line_starts.get(line)?;
        let line_end = self
            .line_starts
            .get(line + 1)
            .copied()
            .unwrap_or(self.text_len)
            .min(text.len());
        let line_slice = text.get(line_start..line_end)?;
        let mut utf16 = 0u32;
        for (rel_idx, ch) in line_slice.char_indices() {
            if line == 0 && rel_idx == 0 && ch == '\u{FEFF}' {
                continue;
            }
            if utf16 >= pos.character {
                return Some(line_start + rel_idx);
            }
            if ch == '\n' || ch == '\r' {
                return Some(line_start + rel_idx);
            }
            utf16 += ch.len_utf16() as u32;
        }
        Some(line_end)
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }
}

pub fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

pub fn floor_char_boundary(s: &str, idx: usize) -> usize {
    clamp_char_boundary(s, idx)
}

pub fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

pub fn position_contains(range: Range, pos: Position) -> bool {
    let after_start = pos.line > range.start.line
        || (pos.line == range.start.line && pos.character >= range.start.character);
    let before_end = pos.line < range.end.line
        || (pos.line == range.end.line && pos.character <= range.end.character);
    after_start && before_end
}

pub fn path_within_root(root: &str, path: &str) -> bool {
    let r = root.replace('\\', "/");
    let r = r.trim_end_matches('/');
    let p = path.replace('\\', "/");
    if r.is_empty() {
        return false;
    }
    p == r || p.starts_with(&format!("{r}/"))
}

pub fn relative_to_root(root: &str, path: &str) -> String {
    let r = root.replace('\\', "/");
    let r = r.trim_end_matches('/');
    let p = path.replace('\\', "/");
    if let Some(rel) = p.strip_prefix(&format!("{r}/")) {
        rel.to_owned()
    } else {
        p
    }
}

pub fn camel_to_snake(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 4);
    let chars: Vec<char> = input.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let prev_lower_or_digit =
                i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit());
            let next_lower = i + 1 < chars.len() && chars[i + 1].is_ascii_lowercase();
            let prev_upper = i > 0 && chars[i - 1].is_ascii_uppercase();
            if i > 0 && (prev_lower_or_digit || (prev_upper && next_lower)) {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn snake_to_camel(input: &str) -> String {
    let pascal = snake_to_pascal(input);
    let mut chars = pascal.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(pascal.len());
            out.push(first.to_ascii_lowercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

pub fn snake_to_pascal(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for part in input.split('_').filter(|s| !s.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            let rest = chars.as_str();
            if rest.chars().all(|c| !c.is_ascii_lowercase()) {
                out.push_str(&rest.to_ascii_lowercase());
            } else {
                out.push_str(rest);
            }
        }
    }
    out
}

pub fn simple_name(fqn: &str) -> &str {
    fqn.rsplit('.').next().unwrap_or(fqn)
}

pub fn escape_xml(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn escape_java_string(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "")
        .replace('\t', "\\t")
}

pub fn ident_word_at(text: &str, byte_offset: usize) -> Option<(usize, usize, &str)> {
    let idx = clamp_char_boundary(text, byte_offset);
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    let mut probe = idx;
    if probe >= bytes.len() || !is_ident(bytes[probe]) {
        if probe > 0 && is_ident(bytes[probe - 1]) {
            probe -= 1;
        } else {
            return None;
        }
    }
    let mut start = probe;
    while start > 0 && is_ident(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = probe + 1;
    while end < bytes.len() && is_ident(bytes[end]) {
        end += 1;
    }
    text.get(start..end).map(|s| (start, end, s))
}

pub fn file_extension(path: &str) -> &str {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_bom_and_cjk_positions_are_exact() {
        let src = "\u{FEFF}// 中文\nselectById";
        let idx = LineIndex::new(src);
        let offset = src.find("selectById").unwrap();
        let pos = idx.position(src, offset);
        assert_eq!(pos, Position::new(1, 0));
        assert_eq!(idx.offset(src, pos), Some(offset));
    }

    #[test]
    fn case_conversions_handle_acronyms() {
        assert_eq!(camel_to_snake("userId"), "user_id");
        assert_eq!(camel_to_snake("createdAt"), "created_at");
        assert_eq!(snake_to_camel("user_name"), "userName");
        assert_eq!(snake_to_pascal("sys_user_role"), "SysUserRole");
    }
}
