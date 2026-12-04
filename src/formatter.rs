use crate::text_util::{LineIndex, strip_bom};
use openidea_plugin::language_features::FormatOptions;
use openidea_plugin::{Range, TextEdit};

const SQL_KEYWORDS: &[&str] = &[
    "SELECT", "DISTINCT", "FROM", "WHERE", "AND", "OR", "NOT", "IN", "IS", "NULL", "LIKE",
    "BETWEEN", "LEFT JOIN", "RIGHT JOIN", "INNER JOIN", "FULL JOIN", "CROSS JOIN", "JOIN", "ON",
    "GROUP BY", "HAVING", "ORDER BY", "ASC", "DESC", "LIMIT", "OFFSET", "UNION", "UNION ALL",
    "INSERT INTO", "VALUES", "UPDATE", "SET", "DELETE FROM", "CASE", "WHEN", "THEN", "ELSE",
    "END", "AS", "COUNT", "SUM", "AVG", "MIN", "MAX",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmlFormatMode {
    Full,
    IndentOnly,
    None,
}

impl XmlFormatMode {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "disabled" => Self::None,
            "indent-only" | "indent" => Self::IndentOnly,
            _ => Self::Full,
        }
    }
}

/// Formats a MyBatis Mapper XML document or selected range without breaking dynamic XML tags
/// (`<if>`, `<choose>`, `<where>`, `<set>`, `<trim>`, `<foreach>`, `<bind>`, `<include>`, `<selectKey>`, `<![CDATA[...]]>`).
pub fn format_mybatis_xml(
    text: &str,
    range: Option<Range>,
    options: FormatOptions,
) -> Vec<TextEdit> {
    format_mybatis_xml_with_mode(text, range, options, XmlFormatMode::Full)
}

/// Formats a MyBatis Mapper XML document or selected range with configurable [`XmlFormatMode`].
pub fn format_mybatis_xml_with_mode(
    text: &str,
    range: Option<Range>,
    options: FormatOptions,
    mode: XmlFormatMode,
) -> Vec<TextEdit> {
    if mode == XmlFormatMode::None {
        return Vec::new();
    }
    let (clean, bom_bytes) = strip_bom(text);
    if clean.trim().is_empty() {
        return Vec::new();
    }

    let indent_unit = if options.insert_spaces {
        " ".repeat(options.tab_size.clamp(1, 8) as usize)
    } else {
        "\t".to_owned()
    };
    let uppercase_kw = mode == XmlFormatMode::Full;
    let idx = LineIndex::new(text);

    if let Some(r) = range {
        let clean_idx = LineIndex::new(clean);
        let sel_start = clean_idx
            .offset(clean, openidea_plugin::Position::new(r.start.line, 0))
            .unwrap_or(0);
        let mut sel_end = clean_idx
            .offset(clean, openidea_plugin::Position::new(r.end.line + 1, 0))
            .unwrap_or(clean.len());
        if sel_end > sel_start && clean[sel_start..sel_end].ends_with('\n') {
            sel_end -= 1;
        }
        if sel_end > sel_start {
            let (init_depth, init_sql) = state_before_offset(&clean[..sel_start]);
            let mut formatted_slice = format_xml_slice(
                &clean[sel_start..sel_end],
                &indent_unit,
                init_depth,
                init_sql,
                uppercase_kw,
            );
            if formatted_slice.ends_with('\n') && !clean[sel_start..sel_end].ends_with('\n') {
                formatted_slice.pop();
            }
            if formatted_slice == clean[sel_start..sel_end] {
                return Vec::new();
            }
            return vec![TextEdit {
                range: idx.range(text, bom_bytes + sel_start, bom_bytes + sel_end),
                text: formatted_slice,
            }];
        }
    }

    let formatted = format_xml_slice(clean, &indent_unit, 0, false, uppercase_kw);
    let full_formatted = if text.starts_with('\u{FEFF}') {
        format!("\u{FEFF}{formatted}")
    } else {
        formatted
    };

    if full_formatted == text {
        return Vec::new();
    }

    let full_range = idx.range(text, 0, text.len());
    vec![TextEdit {
        range: full_range,
        text: full_formatted,
    }]
}

fn state_before_offset(prefix: &str) -> (usize, bool) {
    let mut depth: usize = 0;
    let mut in_sql_stmt = false;
    for tok in tokenize_xml_and_text(prefix) {
        match tok {
            XmlTok::OpenTag { name, self_closing: false, .. } => {
                depth += 1;
                if matches!(name.as_str(), "select" | "insert" | "update" | "delete" | "sql") {
                    in_sql_stmt = true;
                }
            }
            XmlTok::CloseTag(name) => {
                depth = depth.saturating_sub(1);
                if matches!(name.as_str(), "select" | "insert" | "update" | "delete" | "sql") {
                    in_sql_stmt = false;
                }
            }
            _ => {}
        }
    }
    (depth, in_sql_stmt)
}

fn format_xml_slice(
    text: &str,
    indent_unit: &str,
    init_depth: usize,
    init_sql_stmt: bool,
    uppercase_kw: bool,
) -> String {
    let tokens = coalesce_inline_includes(tokenize_xml_and_text(text));
    let mut out = String::with_capacity(text.len() + 64);
    let mut depth: usize = init_depth;
    let mut in_sql_stmt = init_sql_stmt;

    for (i, tok) in tokens.iter().enumerate() {
        match tok {
            XmlTok::DeclOrComment(raw) => {
                push_line(&mut out, depth, indent_unit, raw.trim());
            }
            XmlTok::CData(raw) => {
                push_line(&mut out, depth, indent_unit, raw.trim());
            }
            XmlTok::OpenTag { name, raw, self_closing } => {
                let inline_pair = !self_closing
                    && matches!(
                        (tokens.get(i + 1), tokens.get(i + 2)),
                        (Some(XmlTok::Text(t)), Some(XmlTok::CloseTag(c)))
                            if c == name && t.lines().count() <= 1 && t.trim().len() <= 72
                    );
                if inline_pair {
                    // Keep short single-line tags such as `<if test="...">AND a = #{a}</if>` compact
                    if let Some(XmlTok::Text(inner)) = tokens.get(i + 1) {
                        let inner_fmt = if in_sql_stmt && uppercase_kw {
                            uppercase_sql_keywords(inner.trim())
                        } else {
                            inner.trim().to_owned()
                        };
                        push_line(
                            &mut out,
                            depth,
                            indent_unit,
                            &format!("{raw}{inner_fmt}</{name}>"),
                        );
                    }
                    continue;
                }
                push_line(&mut out, depth, indent_unit, raw.trim());
                if !self_closing {
                    depth += 1;
                    if matches!(name.as_str(), "select" | "insert" | "update" | "delete" | "sql") {
                        in_sql_stmt = true;
                    }
                }
            }
            XmlTok::CloseTag(name) => {
                // Skip close tag already consumed by inline_pair
                let was_inline = i >= 2
                    && matches!(
                        (&tokens[i - 2], &tokens[i - 1]),
                        (XmlTok::OpenTag { name: open_n, self_closing: false, .. }, XmlTok::Text(t))
                            if open_n == name && t.lines().count() <= 1 && t.trim().len() <= 72
                    );
                if was_inline {
                    continue;
                }
                depth = depth.saturating_sub(1);
                if matches!(name.as_str(), "select" | "insert" | "update" | "delete" | "sql") {
                    in_sql_stmt = false;
                }
                push_line(&mut out, depth, indent_unit, &format!("</{name}>"));
            }
            XmlTok::Text(raw) => {
                let is_inline = i >= 1
                    && i + 1 < tokens.len()
                    && matches!(
                        (&tokens[i - 1], &tokens[i + 1]),
                        (XmlTok::OpenTag { name: open_n, self_closing: false, .. }, XmlTok::CloseTag(close_n))
                            if open_n == close_n && raw.lines().count() <= 1 && raw.trim().len() <= 72
                    );
                if is_inline {
                    continue;
                }
                for line in raw.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let formatted_line = if in_sql_stmt && uppercase_kw {
                        uppercase_sql_keywords(trimmed)
                    } else {
                        trimmed.to_owned()
                    };
                    push_line(&mut out, depth, indent_unit, &formatted_line);
                }
            }
        }
    }

    if !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}

fn push_line(out: &mut String, depth: usize, indent_unit: &str, content: &str) {
    for _ in 0..depth {
        out.push_str(indent_unit);
    }
    out.push_str(content);
    out.push('\n');
}

fn coalesce_inline_includes(tokens: Vec<XmlTok>) -> Vec<XmlTok> {
    let mut out: Vec<XmlTok> = Vec::with_capacity(tokens.len());
    for tok in tokens {
        match tok {
            XmlTok::OpenTag {
                ref name,
                ref raw,
                self_closing: true,
            } if name == "include" => {
                if let Some(XmlTok::Text(prev)) = out.last_mut()
                    && !prev.ends_with('\n')
                    && prev.lines().last().is_some_and(|l| !l.trim().is_empty())
                {
                    prev.push_str(raw.trim());
                    continue;
                }
                out.push(tok);
            }
            XmlTok::Text(ref next) if !next.starts_with('\n') => {
                if let Some(XmlTok::Text(prev)) = out.last_mut()
                    && !prev.ends_with('\n')
                {
                    prev.push_str(next);
                    continue;
                }
                out.push(tok);
            }
            other => out.push(other),
        }
    }
    out
}

#[derive(Debug)]
enum XmlTok {
    DeclOrComment(String),
    CData(String),
    OpenTag {
        name: String,
        raw: String,
        self_closing: bool,
    },
    CloseTag(String),
    Text(String),
}

fn tokenize_xml_and_text(text: &str) -> Vec<XmlTok> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut text_start = 0usize;
    let bytes = text.as_bytes();

    while pos < bytes.len() {
        if text[pos..].starts_with("<!--") {
            flush_text(&text[text_start..pos], &mut out);
            let end = text[pos + 4..]
                .find("-->")
                .map(|e| pos + 4 + e + 3)
                .unwrap_or(text.len());
            out.push(XmlTok::DeclOrComment(text[pos..end].to_owned()));
            pos = end;
            text_start = pos;
            continue;
        }
        if text[pos..].starts_with("<![CDATA[") {
            flush_text(&text[text_start..pos], &mut out);
            let end = text[pos + 9..]
                .find("]]>")
                .map(|e| pos + 9 + e + 3)
                .unwrap_or(text.len());
            out.push(XmlTok::CData(text[pos..end].to_owned()));
            pos = end;
            text_start = pos;
            continue;
        }
        if text[pos..].starts_with("<?") || text[pos..].starts_with("<!DOCTYPE") {
            flush_text(&text[text_start..pos], &mut out);
            let end = text[pos..]
                .find('>')
                .map(|e| pos + e + 1)
                .unwrap_or(text.len());
            out.push(XmlTok::DeclOrComment(text[pos..end].to_owned()));
            pos = end;
            text_start = pos;
            continue;
        }
        if bytes[pos] == b'<' {
            let next_b = bytes.get(pos + 1).copied().unwrap_or(0);
            if next_b == b'/' {
                flush_text(&text[text_start..pos], &mut out);
                let (end, name_end) = match text[pos..].find('>') {
                    Some(e) => (pos + e + 1, pos + e),
                    None => (text.len(), text.len()),
                };
                let name = text.get(pos + 2..name_end).unwrap_or("").trim().to_owned();
                out.push(XmlTok::CloseTag(name));
                pos = end;
                text_start = pos;
                continue;
            }
            if next_b.is_ascii_alphabetic() || next_b == b'_' {
                if let Some((tag_name, tag_end, self_closing)) = parse_open_tag(text, pos) {
                    flush_text(&text[text_start..pos], &mut out);
                    out.push(XmlTok::OpenTag {
                        name: tag_name,
                        raw: text[pos..tag_end].to_owned(),
                        self_closing,
                    });
                    pos = tag_end;
                    text_start = pos;
                    continue;
                }
            }
        }
        pos += text[pos..].chars().next().map_or(1, |c| c.len_utf8());
    }

    flush_text(&text[text_start..], &mut out);
    out
}

fn flush_text(slice: &str, out: &mut Vec<XmlTok>) {
    if !slice.trim().is_empty() {
        out.push(XmlTok::Text(slice.to_owned()));
    }
}

fn parse_open_tag(text: &str, start: usize) -> Option<(String, usize, bool)> {
    let bytes = text.as_bytes();
    let mut name_end = start + 1;
    while name_end < bytes.len()
        && (bytes[name_end].is_ascii_alphanumeric()
            || bytes[name_end] == b'_'
            || bytes[name_end] == b'-')
    {
        name_end += 1;
    }
    let name = text[start + 1..name_end].to_owned();
    let mut i = name_end;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            let self_closing = i > start && bytes[i - 1] == b'/';
            return Some((name, i + 1, self_closing));
        }
        i += 1;
    }
    None
}

/// Uppercases SQL keywords outside single-quoted strings and `#{...}` / `${...}` placeholders.
pub fn uppercase_sql_keywords(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    let bytes = line.as_bytes();
    let mut in_single = false;

    while i < bytes.len() {
        if bytes[i] == b'\'' {
            in_single = !in_single;
            out.push('\'');
            i += 1;
            continue;
        }
        if !in_single && line[i..].starts_with("--") {
            out.push_str(&line[i..]);
            break;
        }
        if !in_single && line[i..].starts_with("/*") {
            let end = line[i + 2..]
                .find("*/")
                .map(|e| i + 2 + e + 2)
                .unwrap_or(line.len());
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }
        if !in_single && line[i..].starts_with('<') {
            if let Some(gt) = line[i + 1..].find('>') {
                let end = i + 1 + gt + 1;
                out.push_str(&line[i..end]);
                i = end;
                continue;
            }
        }
        if !in_single && (line[i..].starts_with("#{") || line[i..].starts_with("${")) {
            let end = line[i + 2..]
                .find('}')
                .map(|e| i + 2 + e + 1)
                .unwrap_or(line.len());
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }
        if !in_single {
            let prev_boundary = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
            if prev_boundary {
                let mut matched_kw: Option<&str> = None;
                for &kw in SQL_KEYWORDS {
                    if line.len() >= i + kw.len() {
                        if let Some(candidate) = line.get(i..i + kw.len())
                            && candidate.eq_ignore_ascii_case(kw)
                        {
                            let after = i + kw.len();
                            let next_boundary = after == bytes.len()
                                || (!bytes[after].is_ascii_alphanumeric() && bytes[after] != b'_');
                            if next_boundary {
                                matched_kw = Some(kw);
                                break;
                            }
                        }
                    }
                }
                if let Some(kw) = matched_kw {
                    out.push_str(kw);
                    i += kw.len();
                    continue;
                }
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dynamic_xml_and_preserves_cdata_and_cjk_comments() {
        let raw = "<?xml version=\"1.0\"?>\n<mapper namespace=\"com.example.UserMapper\">\n<select id=\"list\" resultMap=\"BaseResultMap\">\nselect <include refid=\"Base_Column_List\"/> from sys_user\n<where>\n<if test=\"name != null\">and user_name = #{name}</if>\n<!-- 中文注释 -->\n<![CDATA[ and age <= #{maxAge} ]]>\n<foreach collection=\"ids\" item=\"id\" open=\"(\" separator=\",\" close=\")\">\n#{id}\n</foreach>\n</where>\n</select>\n</mapper>";
        let edits = format_mybatis_xml(
            raw,
            None,
            FormatOptions {
                tab_size: 4,
                insert_spaces: true,
            },
        );
        assert_eq!(edits.len(), 1);
        let fmt = &edits[0].text;
        assert!(fmt.contains("    <select id=\"list\" resultMap=\"BaseResultMap\">"));
        assert!(fmt.contains("        SELECT <include refid=\"Base_Column_List\"/> FROM sys_user"));
        assert!(fmt.contains("            <if test=\"name != null\">AND user_name = #{name}</if>"));
        assert!(fmt.contains("<!-- 中文注释 -->"));
        assert!(fmt.contains("<![CDATA[ and age <= #{maxAge} ]]>"));
    }
}
