use crate::model::XmlMapper;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Maximum XML nesting depth the evaluator descends before degrading gracefully. Deeper blocks
/// are skipped with a warning instead of recursing further — a pathological (agent-supplied or
/// generated) snippet must never overflow the WASM stack and trap the whole plugin.
pub const MAX_EVAL_DEPTH: usize = 64;

/// Maximum items a single `<foreach>` renders. Above this the block degrades to the open/close
/// placeholder with a warning: rendering millions of items (or nested-foreach products) would
/// blow the host call budget, and a truncated render would produce wrong SQL that could be
/// EXECUTED via `execute_mybatis_sql`.
pub const MAX_FOREACH_ITEMS: usize = 1000;

/// Maximum parenthesis nesting depth an OGNL expression may use. Deeper expressions yield `Null`
/// (the same value any unevaluable expression produces) instead of recursing to a stack overflow.
pub const MAX_OGNL_PAREN_DEPTH: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OgnlValidation {
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub referenced_vars: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OgnlIdentOccurrence {
    pub name: String,
    pub byte_start: usize,
    pub byte_end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OgnlBindingAnalysis {
    Complete(Vec<OgnlIdentOccurrence>),
    Unsafe(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicSqlResult {
    pub parameterized_sql: String,
    pub executable_sql: String,
    pub bound_values: Vec<String>,
    pub lint_warnings: Vec<String>,
    pub active_branches: Vec<String>,
}

/// Validates an OGNL expression used inside `<if test="...">`, `<when test="...">`, or `<bind value="...">`.
pub fn validate_ognl_expression(expr: &str) -> OgnlValidation {
    let trimmed = expr.trim();
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    if trimmed.is_empty() {
        errors.push("OGNL expression cannot be empty".into());
        return OgnlValidation {
            valid: false,
            errors,
            warnings,
            referenced_vars: Vec::new(),
        };
    }

    // Check balanced quotes and parentheses
    let mut paren = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && (in_single || in_double) {
            i += 2;
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
        } else if c == '"' && !in_single {
            in_double = !in_double;
        } else if !in_single && !in_double {
            if c == '(' {
                paren += 1;
            } else if c == ')' {
                paren -= 1;
                if paren < 0 {
                    errors.push("Unmatched closing parenthesis ')' in OGNL expression".into());
                    break;
                }
            } else if c == '@' {
                // Verify static OGNL ref syntax: @com.pkg.Cls@member
                let mut j = i + 1;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_' || chars[j] == '.' || chars[j] == '$') {
                    j += 1;
                }
                if j > i + 1 && j < chars.len() && chars[j] == '@' {
                    let m_start = j + 1;
                    let mut m_end = m_start;
                    while m_end < chars.len() && (chars[m_end].is_ascii_alphanumeric() || chars[m_end] == '_' || chars[m_end] == '$') {
                        m_end += 1;
                    }
                    if m_end > m_start {
                        i = m_end;
                        continue;
                    }
                }
                errors.push("Malformed OGNL static reference: expected `@package.Class@member`".into());
            }
        }
        i += 1;
    }
    if in_single || in_double {
        errors.push("Unclosed string/character literal in OGNL expression".into());
    }
    if paren > 0 {
        errors.push("Unclosed opening parenthesis '(' in OGNL expression".into());
    }

    // Detect single-char OGNL trap: `x == '1'` or `x != 'Y'` (parsed as char instead of String!)
    if contains_single_char_comparison(trimmed) {
        warnings.push(
            "MyBatis OGNL single-char pitfall: `'1'` is parsed as java.lang.Character, not String. Use `'1'.toString()` or `\"1\"`.".into(),
        );
    }

    let referenced_vars = extract_ognl_root_vars(trimmed);

    OgnlValidation {
        valid: errors.is_empty(),
        errors,
        warnings,
        referenced_vars,
    }
}

pub fn contains_single_char_comparison(expr: &str) -> bool {
    let bytes = expr.as_bytes();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == b'\'' && bytes[i + 1] != b'\'' && bytes[i + 1] != b'\\' && bytes[i + 2] == b'\'' {
            let before = expr[..i].trim_end();
            let after = expr[i + 3..].trim_start();
            if before.ends_with("==")
                || before.ends_with("!=")
                || after.starts_with("==")
                || after.starts_with("!=")
            {
                return true;
            }
        }
        i += 1;
    }
    false
}

pub fn extract_ognl_root_vars(expr: &str) -> Vec<String> {
    let mut vars = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 1 + expr[i + 1..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double && b == b'@' {
            // Skip `@com.pkg.Class@member` static reference so its segments aren't treated as root vars.
            let mut j = i + 1;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric()
                    || bytes[j] == b'_'
                    || bytes[j] == b'.'
                    || bytes[j] == b'$')
            {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'@' {
                j += 1;
                while j < bytes.len()
                    && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'$')
                {
                    j += 1;
                }
            }
            i = j.max(i + 1);
            continue;
        }
        if !in_single && !in_double && (b.is_ascii_alphabetic() || b == b'_') {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let ident = &expr[start..i];
            let preceded_by_dot = start > 0 && bytes[start - 1] == b'.';
            let followed_by_paren = expr[i..].trim_start().starts_with('(');
            if !preceded_by_dot
                && !followed_by_paren
                && !matches!(
                    ident,
                    "null" | "true" | "false" | "and" | "or" | "not" | "eq" | "neq" | "lt" | "lte" | "gt" | "gte" | "in" | "new" | "instanceof"
                )
            {
                if !vars.iter().any(|v| v == ident) {
                    vars.push(ident.to_owned());
                }
            }
            continue;
        }
        i += 1;
    }
    vars
}

#[derive(Debug, Clone, Copy)]
struct DecodedOgnlChar {
    ch: char,
    raw_start: usize,
    raw_end: usize,
    from_entity: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OgnlBindingTokKind {
    Ident(String),
    StaticRef,
    Number,
    StringLit,
    Dot,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Op,
}

#[derive(Debug, Clone)]
struct OgnlBindingTok {
    kind: OgnlBindingTokKind,
    raw_start: usize,
    raw_end: usize,
    from_entity: bool,
}

fn decode_ognl_xml_chars(expr: &str) -> Vec<DecodedOgnlChar> {
    let mut out = Vec::with_capacity(expr.len());
    let mut i = 0usize;
    let bytes = expr.as_bytes();
    while i < expr.len() {
        if bytes[i] == b'&'
            && let Some(semi_rel) = expr[i + 1..].find(';')
            && semi_rel <= 12
        {
            let entity_body = &expr[i + 1..i + 1 + semi_rel];
            let decoded = match entity_body {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity_body.starts_with("#x") || entity_body.starts_with("#X") => {
                    let hex = &entity_body[2..];
                    if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else {
                        None
                    }
                }
                _ if entity_body.starts_with('#') => {
                    let dec = &entity_body[1..];
                    if !dec.is_empty() && dec.bytes().all(|b| b.is_ascii_digit()) {
                        dec.parse::<u32>().ok().and_then(char::from_u32)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                let raw_end = i + 1 + semi_rel + 1;
                out.push(DecodedOgnlChar {
                    ch,
                    raw_start: i,
                    raw_end,
                    from_entity: true,
                });
                i = raw_end;
                continue;
            }
        }
        let ch = expr[i..].chars().next().unwrap();
        let next = i + ch.len_utf8();
        out.push(DecodedOgnlChar {
            ch,
            raw_start: i,
            raw_end: next,
            from_entity: false,
        });
        i = next;
    }
    out
}

fn is_ognl_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "null"
            | "true"
            | "false"
            | "and"
            | "or"
            | "not"
            | "eq"
            | "neq"
            | "lt"
            | "lte"
            | "gt"
            | "gte"
            | "in"
            | "band"
            | "bor"
            | "xor"
            | "shl"
            | "shr"
            | "ushr"
            | "new"
            | "instanceof"
    )
}

/// Performs complete lexical & binding analysis of an OGNL expression for safe parameter rename.
/// Returns `Complete(occurrences)` with raw byte spans in `expr`, or `Unsafe(reason)` if the
/// expression uses dynamic/reflection constructs or invalid syntax that cannot be safely rewritten.
pub fn analyze_ognl_bound_identifiers(expr: &str) -> OgnlBindingAnalysis {
    let chars = decode_ognl_xml_chars(expr);
    if chars.iter().all(|c| c.ch.is_whitespace()) {
        return OgnlBindingAnalysis::Unsafe("OGNL expression is empty".into());
    }

    let mut tokens: Vec<OgnlBindingTok> = Vec::new();
    let mut delims: Vec<char> = Vec::new();
    let mut i = 0usize;

    while i < chars.len() {
        let c = chars[i];
        if c.ch.is_whitespace() {
            i += 1;
            continue;
        }

        // String / character literals `'...'` and `"..."`
        if c.ch == '\'' || c.ch == '"' {
            let quote = c.ch;
            let raw_start = c.raw_start;
            i += 1;
            let mut closed = false;
            while i < chars.len() {
                if chars[i].ch == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i].ch == quote {
                    let raw_end = chars[i].raw_end;
                    tokens.push(OgnlBindingTok {
                        kind: OgnlBindingTokKind::StringLit,
                        raw_start,
                        raw_end,
                        from_entity: false,
                    });
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return OgnlBindingAnalysis::Unsafe(
                    "Unclosed string/character literal in OGNL expression".into(),
                );
            }
            continue;
        }

        // Context variable / placeholder syntax `#root`, `#this`, `#_parameter`, `#{...}`
        if c.ch == '#' {
            return OgnlBindingAnalysis::Unsafe(
                "OGNL `#` context variable reference cannot be statically renamed".into(),
            );
        }

        // Static reference `@pkg.Class@member`
        if c.ch == '@' {
            let raw_start = c.raw_start;
            let mut j = i + 1;
            let cls_start = j;
            while j < chars.len()
                && (chars[j].ch.is_ascii_alphanumeric()
                    || chars[j].ch == '_'
                    || chars[j].ch == '.'
                    || chars[j].ch == '$')
            {
                j += 1;
            }
            let has_cls_ident = chars[cls_start..j]
                .iter()
                .any(|dc| dc.ch.is_ascii_alphabetic() || dc.ch == '_');
            if j == cls_start
                || !has_cls_ident
                || j >= chars.len()
                || chars[j].ch != '@'
            {
                return OgnlBindingAnalysis::Unsafe(
                    "Malformed OGNL static `@Class@member` reference".into(),
                );
            }
            j += 1;
            let mem_start = j;
            while j < chars.len()
                && (chars[j].ch.is_ascii_alphanumeric() || chars[j].ch == '_' || chars[j].ch == '$')
            {
                j += 1;
            }
            if j == mem_start {
                return OgnlBindingAnalysis::Unsafe(
                    "Malformed OGNL static `@Class@member` member name".into(),
                );
            }
            let raw_end = chars[j - 1].raw_end;
            tokens.push(OgnlBindingTok {
                kind: OgnlBindingTokKind::StaticRef,
                raw_start,
                raw_end,
                from_entity: false,
            });
            i = j;
            continue;
        }

        // Projection/selection/root-switching `.(` and `.{`
        if c.ch == '.' {
            if let Some(next_ch) = chars.get(i + 1).map(|dc| dc.ch) {
                if next_ch == '(' || next_ch == '{' {
                    return OgnlBindingAnalysis::Unsafe(format!(
                        "OGNL `.{next_ch}` dynamic evaluation changes binding root"
                    ));
                }
            }
            let prev_ok = tokens.last().is_some_and(|t| {
                matches!(
                    t.kind,
                    OgnlBindingTokKind::Ident(_)
                        | OgnlBindingTokKind::StaticRef
                        | OgnlBindingTokKind::StringLit
                        | OgnlBindingTokKind::RParen
                        | OgnlBindingTokKind::RBracket
                        | OgnlBindingTokKind::RBrace
                )
            });
            if !prev_ok {
                return OgnlBindingAnalysis::Unsafe("Unexpected `.` in OGNL expression".into());
            }
            tokens.push(OgnlBindingTok {
                kind: OgnlBindingTokKind::Dot,
                raw_start: c.raw_start,
                raw_end: c.raw_end,
                from_entity: c.from_entity,
            });
            i += 1;
            continue;
        }

        // Delimiters with OGNL projection/lambda guards
        match c.ch {
            '(' => {
                delims.push('(');
                tokens.push(OgnlBindingTok {
                    kind: OgnlBindingTokKind::LParen,
                    raw_start: c.raw_start,
                    raw_end: c.raw_end,
                    from_entity: c.from_entity,
                });
                i += 1;
                continue;
            }
            ')' => {
                if delims.pop() != Some('(') {
                    return OgnlBindingAnalysis::Unsafe(
                        "Unmatched closing `)` in OGNL expression".into(),
                    );
                }
                tokens.push(OgnlBindingTok {
                    kind: OgnlBindingTokKind::RParen,
                    raw_start: c.raw_start,
                    raw_end: c.raw_end,
                    from_entity: c.from_entity,
                });
                i += 1;
                continue;
            }
            '[' => {
                delims.push('[');
                tokens.push(OgnlBindingTok {
                    kind: OgnlBindingTokKind::LBracket,
                    raw_start: c.raw_start,
                    raw_end: c.raw_end,
                    from_entity: c.from_entity,
                });
                i += 1;
                continue;
            }
            ']' => {
                if delims.pop() != Some('[') {
                    return OgnlBindingAnalysis::Unsafe(
                        "Unmatched closing `]` in OGNL expression".into(),
                    );
                }
                tokens.push(OgnlBindingTok {
                    kind: OgnlBindingTokKind::RBracket,
                    raw_start: c.raw_start,
                    raw_end: c.raw_end,
                    from_entity: c.from_entity,
                });
                i += 1;
                continue;
            }
            '{' => {
                if let Some(next_ch) = chars.get(i + 1).map(|dc| dc.ch)
                    && matches!(next_ch, '?' | '^' | '$')
                {
                    return OgnlBindingAnalysis::Unsafe(format!(
                        "OGNL `{next_ch}` collection selection/projection cannot be safely renamed"
                    ));
                }
                delims.push('{');
                tokens.push(OgnlBindingTok {
                    kind: OgnlBindingTokKind::LBrace,
                    raw_start: c.raw_start,
                    raw_end: c.raw_end,
                    from_entity: c.from_entity,
                });
                i += 1;
                continue;
            }
            '}' => {
                if delims.pop() != Some('{') {
                    return OgnlBindingAnalysis::Unsafe(
                        "Unmatched closing `}` in OGNL expression".into(),
                    );
                }
                tokens.push(OgnlBindingTok {
                    kind: OgnlBindingTokKind::RBrace,
                    raw_start: c.raw_start,
                    raw_end: c.raw_end,
                    from_entity: c.from_entity,
                });
                i += 1;
                continue;
            }
            _ => {}
        }

        // Identifiers `[A-Za-z_][A-Za-z0-9_]*`
        if c.ch.is_ascii_alphabetic() || c.ch == '_' {
            let mut j = i;
            let mut name = String::new();
            let mut any_entity = false;
            while j < chars.len() && (chars[j].ch.is_ascii_alphanumeric() || chars[j].ch == '_') {
                any_entity |= chars[j].from_entity;
                name.push(chars[j].ch);
                j += 1;
            }
            if j < chars.len() && chars[j].ch == '$' {
                return OgnlBindingAnalysis::Unsafe(
                    "OGNL identifier containing `$` cannot be safely analyzed".into(),
                );
            }
            let raw_end = chars[j - 1].raw_end;
            tokens.push(OgnlBindingTok {
                kind: OgnlBindingTokKind::Ident(name),
                raw_start: c.raw_start,
                raw_end,
                from_entity: any_entity,
            });
            i = j;
            continue;
        }

        // Numeric literals
        if c.ch.is_ascii_digit() {
            let mut j = i;
            while j < chars.len() && chars[j].ch.is_ascii_digit() {
                j += 1;
            }
            if j + 1 < chars.len() && chars[j].ch == '.' && chars[j + 1].ch.is_ascii_digit() {
                j += 1;
                while j < chars.len() && chars[j].ch.is_ascii_digit() {
                    j += 1;
                }
            }
            if j < chars.len()
                && matches!(
                    chars[j].ch,
                    'L' | 'l' | 'f' | 'F' | 'd' | 'D' | 'b' | 'B' | 'h' | 'H'
                )
            {
                j += 1;
            }
            tokens.push(OgnlBindingTok {
                kind: OgnlBindingTokKind::Number,
                raw_start: c.raw_start,
                raw_end: chars[j - 1].raw_end,
                from_entity: false,
            });
            i = j;
            continue;
        }

        // Reject OGNL lambda `:[ ... ]`
        if c.ch == ':' && chars.get(i + 1).is_some_and(|dc| dc.ch == '[') {
            return OgnlBindingAnalysis::Unsafe(
                "OGNL lambda `:[...]` cannot be statically renamed".into(),
            );
        }

        // Operators (multi-char first)
        let next1 = chars.get(i + 1).map(|dc| dc.ch);
        let next2 = chars.get(i + 2).map(|dc| dc.ch);
        let op_len = match (c.ch, next1, next2) {
            ('>', Some('>'), Some('>')) => Some(3),
            ('=', Some('='), _)
            | ('!', Some('='), _)
            | ('<', Some('='), _)
            | ('>', Some('='), _)
            | ('&', Some('&'), _)
            | ('|', Some('|'), _)
            | ('<', Some('<'), _)
            | ('>', Some('>'), _) => Some(2),
            ('<', _, _)
            | ('>', _, _)
            | ('!', _, _)
            | ('+', _, _)
            | ('-', _, _)
            | ('*', _, _)
            | ('/', _, _)
            | ('%', _, _)
            | (',', _, _)
            | ('?', _, _)
            | (':', _, _)
            | ('&', _, _)
            | ('|', _, _)
            | ('^', _, _)
            | ('~', _, _)
            | ('=', _, _)
            | (';', _, _) => Some(1),
            _ => None,
        };
        if let Some(len) = op_len {
            tokens.push(OgnlBindingTok {
                kind: OgnlBindingTokKind::Op,
                raw_start: c.raw_start,
                raw_end: chars[i + len - 1].raw_end,
                from_entity: false,
            });
            i += len;
            continue;
        }

        return OgnlBindingAnalysis::Unsafe(format!(
            "Unsupported OGNL token `{}` in expression",
            c.ch
        ));
    }

    if !delims.is_empty() {
        return OgnlBindingAnalysis::Unsafe(
            "Unclosed delimiter `(`, `[`, or `{` in OGNL expression".into(),
        );
    }

    let mut occurrences = Vec::new();
    for (idx, tok) in tokens.iter().enumerate() {
        let OgnlBindingTokKind::Ident(ref name) = tok.kind else {
            continue;
        };
        if is_ognl_keyword(name) {
            continue;
        }
        let prev_is_dot = idx > 0 && tokens[idx - 1].kind == OgnlBindingTokKind::Dot;
        let prev_is_type_kw = idx > 0
            && matches!(
                &tokens[idx - 1].kind,
                OgnlBindingTokKind::Ident(kw) if kw == "new" || kw == "instanceof"
            );
        let next_is_lparen = tokens
            .get(idx + 1)
            .is_some_and(|t| t.kind == OgnlBindingTokKind::LParen);

        if prev_is_dot || prev_is_type_kw || next_is_lparen {
            continue;
        }
        if name == "_parameter" {
            return OgnlBindingAnalysis::Unsafe(
                "OGNL expression references implicit `_parameter` map/value".into(),
            );
        }
        if tok.from_entity {
            return OgnlBindingAnalysis::Unsafe(
                "OGNL identifier encoded via XML character entity cannot be safely rewritten".into(),
            );
        }
        occurrences.push(OgnlIdentOccurrence {
            name: name.clone(),
            byte_start: tok.raw_start,
            byte_end: tok.raw_end,
        });
    }

    OgnlBindingAnalysis::Complete(occurrences)
}

/// Evaluates an OGNL expression against a JSON parameter context.
pub fn eval_ognl(expr: &str, ctx: &Value) -> Value {
    let normalized = decode_xml_entities(expr.trim());
    let tokens = tokenize_ognl(&normalized);
    let mut parser = OgnlParser {
        tokens: &tokens,
        pos: 0,
        ctx,
    };
    parser.parse_or()
}

pub fn eval_ognl_bool(expr: &str, ctx: &Value) -> bool {
    to_bool(&eval_ognl(expr, ctx))
}

/// Evaluates MyBatis dynamic XML SQL tags (`<include>`, `<if>`, `<choose>/<when>/<otherwise>`, `<where>`, `<set>`, `<trim>`, `<foreach>`, `<bind>`).
pub fn evaluate_dynamic_sql(
    xml_body: &str,
    params: &Value,
    xml_mapper: Option<&XmlMapper>,
    all_xmls: &[XmlMapper],
) -> DynamicSqlResult {
    let mut ctx = match params {
        Value::Object(m) => m.clone(),
        _ => serde_json::Map::new(),
    };
    let mut active_branches = Vec::new();
    let mut dynamic_warnings = Vec::new();
    let expanded = expand_includes(xml_body, xml_mapper, all_xmls, 0);
    let mut pre_bound = PreBoundStore::for_input(&expanded, params);
    let rendered_template = eval_xml_nodes(
        &expanded,
        &mut ctx,
        &mut active_branches,
        &mut dynamic_warnings,
        &mut pre_bound,
        0,
    );
    let normalized = collapse_whitespace(&rendered_template);
    let collapsed = normalized.replace('\n', " ");

    let mut bound_values = Vec::new();
    let ctx_val = Value::Object(ctx);
    let (parameterized_sql, executable_sql) =
        bind_mybatis_placeholders(&collapsed, &ctx_val, &mut bound_values, Some(&pre_bound));
    let mut lint_warnings = lint_rendered_sql(&parameterized_sql);
    // Surface binding-time warnings (e.g. missing foreach collection) ahead of SQL-shape lints.
    if !dynamic_warnings.is_empty() {
        let mut merged = dynamic_warnings;
        merged.extend(lint_warnings);
        lint_warnings = merged;
    }

    DynamicSqlResult {
        parameterized_sql,
        executable_sql,
        bound_values,
        lint_warnings,
        active_branches,
    }
}

fn expand_includes(
    body: &str,
    current_xml: Option<&XmlMapper>,
    all_xmls: &[XmlMapper],
    depth: usize,
) -> String {
    if depth > 6 {
        return body.to_owned();
    }
    let mut out = String::with_capacity(body.len());
    let mut pos = 0usize;
    while pos < body.len() {
        if body[pos..].starts_with("<include")
            && let Some(end_gt) = body[pos..].find('>')
        {
            let tag_end = pos + end_gt + 1;
            let self_closing = body[pos..tag_end].trim_end().ends_with("/>");
            let close_end = if self_closing {
                tag_end
            } else if let Some(c) = body[tag_end..].find("</include>") {
                tag_end + c + "</include>".len()
            } else {
                tag_end
            };
            let attrs = &body[pos..tag_end];
            if let Some(refid) = extract_attr_simple(attrs, "refid") {
                let frag = resolve_sql_fragment(&refid, current_xml, all_xmls);
                if let Some(frag_body) = frag {
                    let expanded_frag = expand_includes(&frag_body, current_xml, all_xmls, depth + 1);
                    out.push_str(&expanded_frag);
                    pos = close_end;
                    continue;
                }
            }
        }
        let ch = body[pos..].chars().next().unwrap();
        out.push(ch);
        pos += ch.len_utf8();
    }
    out
}

fn resolve_sql_fragment(
    refid: &str,
    current_xml: Option<&XmlMapper>,
    all_xmls: &[XmlMapper],
) -> Option<String> {
    if let Some((ns, id)) = refid.rsplit_once('.') {
        for xml in all_xmls {
            if xml.namespace == ns
                && let Some(f) = xml.sql_fragments.iter().find(|f| f.id == id)
            {
                return Some(f.body.clone());
            }
        }
    }
    if let Some(cur) = current_xml
        && let Some(f) = cur.sql_fragments.iter().find(|f| f.id == refid)
    {
        return Some(f.body.clone());
    }
    None
}

struct PreBoundEntry {
    label: Option<String>,
    param_sql: String,
    exec_sql: String,
}

/// Stores already-bound placeholders emitted inside `<foreach>` iterations so the outer
/// binding pass expands them into `parameterized_sql`, `executable_sql`, and `bound_values`
/// in one pass without double-binding item values that contain `#{...}` or `${...}`.
struct PreBoundStore {
    prefix: String,
    entries: Vec<PreBoundEntry>,
}

impl PreBoundStore {
    fn for_input(expanded: &str, params: &Value) -> Self {
        let params_text = params.to_string();
        let mut prefix = "\u{001e}MBPB:".to_owned();
        while expanded.contains(&prefix) || params_text.contains(&prefix) {
            prefix.push('_');
        }
        Self {
            prefix,
            entries: Vec::new(),
        }
    }

    fn push(&mut self, label: Option<String>, param_sql: String, exec_sql: String) -> String {
        let idx = self.entries.len();
        self.entries.push(PreBoundEntry {
            label,
            param_sql,
            exec_sql,
        });
        format!("{}{idx}\u{001f}", self.prefix)
    }

    fn take_at(&self, s: &str) -> Option<(usize, &PreBoundEntry)> {
        let rest = s.strip_prefix(&self.prefix)?;
        let end = rest.find('\u{001f}')?;
        let idx = rest[..end].parse::<usize>().ok()?;
        let entry = self.entries.get(idx)?;
        Some((self.prefix.len() + end + 1, entry))
    }
}

fn eval_xml_nodes(
    body: &str,
    ctx: &mut serde_json::Map<String, Value>,
    branches: &mut Vec<String>,
    warnings: &mut Vec<String>,
    pre_bound: &mut PreBoundStore,
    depth: usize,
) -> String {
    if depth > MAX_EVAL_DEPTH {
        branches.push(format!("=> max dynamic SQL nesting depth ({MAX_EVAL_DEPTH}) exceeded, block skipped"));
        warnings.push(format!(
            "Dynamic SQL nesting deeper than {MAX_EVAL_DEPTH} levels — deeper blocks skipped to avoid a stack overflow"
        ));
        return String::new();
    }
    let mut out = String::new();
    let mut text_buf = String::new();
    let mut pos = 0usize;
    while pos < body.len() {
        if body[pos..].starts_with("<!--") {
            if !text_buf.is_empty() {
                out.push_str(&decode_xml_entities(&text_buf));
                text_buf.clear();
            }
            if let Some(end) = body[pos + 4..].find("-->") {
                pos += 4 + end + 3;
                continue;
            }
            break;
        }
        if body[pos..].starts_with("<![CDATA[") {
            if !text_buf.is_empty() {
                out.push_str(&decode_xml_entities(&text_buf));
                text_buf.clear();
            }
            if let Some(end) = body[pos + 9..].find("]]>") {
                out.push_str(&body[pos + 9..pos + 9 + end]);
                pos += 9 + end + 3;
                continue;
            }
        }
        if body.as_bytes()[pos] == b'<' && !body[pos..].starts_with("</") {
            if let Some((tag, attrs_str, inner_opt, next_pos)) = read_xml_element(body, pos) {
                if !text_buf.is_empty() {
                    out.push_str(&decode_xml_entities(&text_buf));
                    text_buf.clear();
                }
                match tag.as_str() {
                    "if" => {
                        if let Some(test) = extract_attr_simple(&attrs_str, "test") {
                            let ok = eval_ognl_bool(&test, &Value::Object(ctx.clone()));
                            branches.push(format!("<if test=\"{test}\"> => {ok}"));
                            if ok && let Some(inner) = inner_opt {
                                out.push_str(&eval_xml_nodes(&inner, ctx, branches, warnings, pre_bound, depth + 1));
                            }
                        }
                    }
                    "choose" => {
                        if let Some(inner) = inner_opt {
                            out.push_str(&eval_choose(&inner, ctx, branches, warnings, pre_bound, depth + 1));
                        }
                    }
                    "where" => {
                        if let Some(inner) = inner_opt {
                            let evaluated = eval_xml_nodes(&inner, ctx, branches, warnings, pre_bound, depth + 1);
                            let trimmed = apply_trim(&evaluated, "WHERE ", "", &["AND ", "OR ", "and ", "or "], &[]);
                            out.push_str(&trimmed);
                        }
                    }
                    "set" => {
                        if let Some(inner) = inner_opt {
                            let evaluated = eval_xml_nodes(&inner, ctx, branches, warnings, pre_bound, depth + 1);
                            let trimmed = apply_trim(&evaluated, "SET ", "", &[], &[","]);
                            out.push_str(&trimmed);
                        }
                    }
                    "trim" => {
                        if let Some(inner) = inner_opt {
                            let evaluated = eval_xml_nodes(&inner, ctx, branches, warnings, pre_bound, depth + 1);
                            let prefix = decode_xml_entities(
                                &extract_attr_simple(&attrs_str, "prefix").unwrap_or_default(),
                            );
                            let suffix = decode_xml_entities(
                                &extract_attr_simple(&attrs_str, "suffix").unwrap_or_default(),
                            );
                            let po = decode_xml_entities(
                                &extract_attr_simple(&attrs_str, "prefixOverrides").unwrap_or_default(),
                            );
                            let so = decode_xml_entities(
                                &extract_attr_simple(&attrs_str, "suffixOverrides").unwrap_or_default(),
                            );
                            let po_list: Vec<&str> = po.split('|').filter(|s| !s.is_empty()).collect();
                            let so_list: Vec<&str> = so.split('|').filter(|s| !s.is_empty()).collect();
                            out.push_str(&apply_trim(&evaluated, &prefix, &suffix, &po_list, &so_list));
                        }
                    }
                    "bind" => {
                        if let (Some(name), Some(val_expr)) = (
                            extract_attr_simple(&attrs_str, "name"),
                            extract_attr_simple(&attrs_str, "value"),
                        ) {
                            let val = eval_ognl(&val_expr, &Value::Object(ctx.clone()));
                            ctx.insert(name, val);
                        }
                    }
                    "foreach" => {
                        let inner = inner_opt.as_deref().unwrap_or("");
                        out.push_str(&eval_foreach(&attrs_str, inner, ctx, branches, warnings, pre_bound, depth + 1));
                    }
                    _ => {
                        if let Some(inner) = inner_opt {
                            out.push_str(&eval_xml_nodes(&inner, ctx, branches, warnings, pre_bound, depth + 1));
                        }
                    }
                }
                pos = next_pos;
                continue;
            }
        }
        let ch = body[pos..].chars().next().unwrap();
        text_buf.push(ch);
        pos += ch.len_utf8();
    }
    if !text_buf.is_empty() {
        out.push_str(&decode_xml_entities(&text_buf));
    }
    out
}

fn eval_choose(
    inner: &str,
    ctx: &mut serde_json::Map<String, Value>,
    branches: &mut Vec<String>,
    warnings: &mut Vec<String>,
    pre_bound: &mut PreBoundStore,
    depth: usize,
) -> String {
    let mut pos = 0usize;
    while pos < inner.len() {
        if inner[pos..].starts_with("<!--") {
            if let Some(end) = inner[pos + 4..].find("-->") {
                pos += 4 + end + 3;
                continue;
            }
            break;
        }
        if inner.as_bytes()[pos] == b'<' && !inner[pos..].starts_with("</") {
            if let Some((tag, attrs, body_opt, next)) = read_xml_element(inner, pos) {
                if tag == "when"
                    && let Some(test) = extract_attr_simple(&attrs, "test")
                {
                    let ok = eval_ognl_bool(&test, &Value::Object(ctx.clone()));
                    branches.push(format!("<when test=\"{test}\"> => {ok}"));
                    if ok && let Some(b) = body_opt {
                        return eval_xml_nodes(&b, ctx, branches, warnings, pre_bound, depth + 1);
                    }
                } else if tag == "otherwise"
                    && let Some(b) = body_opt
                {
                    branches.push("<otherwise> => true".into());
                    return eval_xml_nodes(&b, ctx, branches, warnings, pre_bound, depth + 1);
                }
                pos = next;
                continue;
            }
        }
        pos += inner[pos..].chars().next().map_or(1, char::len_utf8);
    }
    String::new()
}

fn eval_foreach(
    attrs: &str,
    inner: &str,
    ctx: &mut serde_json::Map<String, Value>,
    branches: &mut Vec<String>,
    warnings: &mut Vec<String>,
    pre_bound: &mut PreBoundStore,
    depth: usize,
) -> String {
    let coll_expr = extract_attr_simple(attrs, "collection").unwrap_or_default();
    let item_var = extract_attr_simple(attrs, "item").unwrap_or_else(|| "item".into());
    let index_var = extract_attr_simple(attrs, "index").unwrap_or_else(|| "index".into());
    let open = decode_xml_entities(&extract_attr_simple(attrs, "open").unwrap_or_default());
    let close = decode_xml_entities(&extract_attr_simple(attrs, "close").unwrap_or_default());
    let sep = decode_xml_entities(&extract_attr_simple(attrs, "separator").unwrap_or_default());

    // A foreach whose body yields nothing must still render open/close (e.g. `()`), otherwise the
    // surrounding SQL keeps a dangling `IN` with no right-hand operand. Real MyBatis applies
    // open/close even with zero items, so an empty collection renders `()` here too.
    let render_empty = format!("{open}{close}");
    let placeholder_desc = if render_empty.is_empty() {
        "rendered empty placeholder".to_owned()
    } else {
        format!("rendered empty {render_empty} placeholder")
    };

    if coll_expr.trim().is_empty() {
        branches.push("<foreach> => missing `collection` attribute".into());
        warnings.push(format!(
            "Foreach tag has no `collection` attribute; {placeholder_desc}"
        ));
        return render_empty;
    }

    let coll_val = eval_ognl(&coll_expr, &Value::Object(ctx.clone()));
    let items: Vec<(Value, Value)> = match coll_val {
        Value::Array(arr) => arr
            .into_iter()
            .enumerate()
            .map(|(i, v)| (Value::Number(serde_json::Number::from(i)), v))
            .collect(),
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| (Value::String(k), v))
            .collect(),
        Value::Null => {
            branches.push(format!(
                "<foreach collection=\"{coll_expr}\"> => collection not found in parameters"
            ));
            warnings.push(format!(
                "Foreach collection `{coll_expr}` was not found in the parameters (evaluates to null); {placeholder_desc} — real MyBatis would fail binding"
            ));
            return render_empty;
        }
        other => {
            branches.push(format!(
                "<foreach collection=\"{coll_expr}\"> => not a collection ({})",
                json_type_name(&other)
            ));
            warnings.push(format!(
                "Foreach collection `{coll_expr}` is not an array/map (got {}); {placeholder_desc} — real MyBatis would fail binding",
                json_type_name(&other)
            ));
            return render_empty;
        }
    };
    if items.is_empty() {
        branches.push(format!("<foreach collection=\"{coll_expr}\"> => 0 items"));
        return render_empty;
    }
    if items.len() > MAX_FOREACH_ITEMS {
        branches.push(format!(
            "<foreach collection=\"{coll_expr}\"> => {} items (over the {MAX_FOREACH_ITEMS}-item render limit, not rendered)",
            items.len()
        ));
        warnings.push(format!(
            "Foreach collection `{coll_expr}` has {} items, above the {MAX_FOREACH_ITEMS}-item render limit; {placeholder_desc} to keep evaluation bounded — narrow the parameter before executing",
            items.len()
        ));
        return render_empty;
    }
    branches.push(format!(
        "<foreach collection=\"{coll_expr}\"> => {} items",
        items.len()
    ));

    let prev_item = ctx.get(&item_var).cloned();
    let prev_index = ctx.get(&index_var).cloned();

    let mut rendered_items = Vec::new();
    for (idx_val, item_val) in items {
        ctx.insert(item_var.clone(), item_val);
        ctx.insert(index_var.clone(), idx_val);
        let part = eval_xml_nodes(inner, ctx, branches, warnings, pre_bound, depth + 1);
        let bound_part = prebind_foreach_placeholders(part.trim(), &Value::Object(ctx.clone()), pre_bound);
        if !bound_part.is_empty() {
            rendered_items.push(bound_part);
        }
    }

    match prev_item {
        Some(v) => {
            ctx.insert(item_var, v);
        }
        None => {
            ctx.remove(&item_var);
        }
    }
    match prev_index {
        Some(v) => {
            ctx.insert(index_var, v);
        }
        None => {
            ctx.remove(&index_var);
        }
    }

    format!("{open}{}{close}", rendered_items.join(&sep))
}

fn prebind_foreach_placeholders(sql: &str, ctx: &Value, pre_bound: &mut PreBoundStore) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < sql.len() {
        if sql[i..].starts_with("#{")
            && let Some(end) = sql[i + 2..].find('}')
        {
            let inner = sql[i + 2..i + 2 + end].trim();
            let expr = inner.split(',').next().unwrap_or(inner).trim();
            let val = resolve_ctx_path(ctx, expr);
            let lit = format_sql_literal(&val);
            out.push_str(&pre_bound.push(Some(format!("{expr} = {lit}")), "?".into(), lit));
            i += 2 + end + 1;
            continue;
        }
        if sql[i..].starts_with("${")
            && let Some(end) = sql[i + 2..].find('}')
        {
            let expr = sql[i + 2..i + 2 + end].trim();
            let val = resolve_ctx_path(ctx, expr);
            let raw = match &val {
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            out.push_str(&pre_bound.push(None, raw.clone(), raw));
            i += 2 + end + 1;
            continue;
        }
        let ch = sql[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Returns the serde_json type name of a value, used in foreach binding diagnostics.
fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn apply_trim(
    content: &str,
    prefix: &str,
    suffix: &str,
    prefix_overrides: &[&str],
    suffix_overrides: &[&str],
) -> String {
    let mut s = content.trim().to_owned();
    if s.is_empty() {
        return String::new();
    }
    for po in prefix_overrides {
        let p = po.trim_start();
        if !p.is_empty()
            && s.len() >= p.len()
            && s.is_char_boundary(p.len())
            && s[..p.len()].eq_ignore_ascii_case(p)
        {
            s = s[p.len()..].trim_start().to_owned();
            break;
        }
    }
    for so in suffix_overrides {
        let suf = so.trim_end();
        if !suf.is_empty()
            && s.len() >= suf.len()
            && s.is_char_boundary(s.len() - suf.len())
            && s[s.len() - suf.len()..].eq_ignore_ascii_case(suf)
        {
            let cut = s.len() - suf.len();
            s = s[..cut].trim_end().to_owned();
            break;
        }
    }
    if s.is_empty() {
        String::new()
    } else {
        format!(" {prefix}{s}{suffix} ")
    }
}

fn bind_mybatis_placeholders(
    sql: &str,
    ctx: &Value,
    bound_values: &mut Vec<String>,
    pre_bound: Option<&PreBoundStore>,
) -> (String, String) {
    let mut param_sql = String::with_capacity(sql.len());
    let mut exec_sql = String::with_capacity(sql.len() + 32);
    let mut i = 0usize;
    while i < sql.len() {
        if let Some(store) = pre_bound
            && let Some((consumed, entry)) = store.take_at(&sql[i..])
        {
            if let Some(label) = &entry.label {
                bound_values.push(label.clone());
            }
            param_sql.push_str(&entry.param_sql);
            exec_sql.push_str(&entry.exec_sql);
            i += consumed;
            continue;
        }
        if sql[i..].starts_with("#{")
            && let Some(end) = sql[i + 2..].find('}')
        {
            let inner = sql[i + 2..i + 2 + end].trim();
            let expr = inner.split(',').next().unwrap_or(inner).trim();
            let val = resolve_ctx_path(ctx, expr);
            let lit = format_sql_literal(&val);
            bound_values.push(format!("{expr} = {lit}"));
            param_sql.push('?');
            exec_sql.push_str(&lit);
            i += 2 + end + 1;
            continue;
        }
        if sql[i..].starts_with("${")
            && let Some(end) = sql[i + 2..].find('}')
        {
            let expr = sql[i + 2..i + 2 + end].trim();
            let val = resolve_ctx_path(ctx, expr);
            let raw = match &val {
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            param_sql.push_str(&raw);
            exec_sql.push_str(&raw);
            i += 2 + end + 1;
            continue;
        }
        let ch = sql[i..].chars().next().unwrap();
        param_sql.push(ch);
        exec_sql.push(ch);
        i += ch.len_utf8();
    }
    (param_sql, exec_sql)
}

fn resolve_ctx_path(ctx: &Value, path: &str) -> Value {
    let mut cur = ctx;
    for raw_seg in split_path_dot_outside_brackets(path) {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            continue;
        }
        let (base, mut rest) = if let Some(b) = seg.find('[') {
            (&seg[..b], &seg[b..])
        } else {
            (seg, "")
        };
        if !base.is_empty() {
            match cur {
                Value::Object(map) => {
                    if let Some(v) = map.get(base) {
                        cur = v;
                    } else {
                        return Value::Null;
                    }
                }
                _ => return Value::Null,
            }
        }
        while let Some(open) = rest.find('[') {
            let after_open = &rest[open + 1..];
            let Some(close) = after_open.find(']') else {
                return Value::Null;
            };
            let key_raw = after_open[..close].trim();
            rest = &after_open[close + 1..];
            if (key_raw.starts_with('\'') && key_raw.ends_with('\'') && key_raw.len() >= 2)
                || (key_raw.starts_with('"') && key_raw.ends_with('"') && key_raw.len() >= 2)
            {
                let key = &key_raw[1..key_raw.len() - 1];
                match cur {
                    Value::Object(map) => {
                        if let Some(v) = map.get(key) {
                            cur = v;
                        } else {
                            return Value::Null;
                        }
                    }
                    _ => return Value::Null,
                }
            } else if let Ok(idx) = key_raw.parse::<usize>() {
                match cur {
                    Value::Array(arr) => {
                        if let Some(v) = arr.get(idx) {
                            cur = v;
                        } else {
                            return Value::Null;
                        }
                    }
                    Value::Object(map) => {
                        if let Some(v) = map.get(key_raw) {
                            cur = v;
                        } else {
                            return Value::Null;
                        }
                    }
                    _ => return Value::Null,
                }
            } else if let Value::Object(map) = cur {
                if let Some(v) = map.get(key_raw) {
                    cur = v;
                } else {
                    return Value::Null;
                }
            } else {
                return Value::Null;
            }
        }
    }
    cur.clone()
}

fn split_path_dot_outside_brackets(path: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    for (idx, b) in path.bytes().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'[' if !in_single && !in_double => bracket_depth += 1,
            b']' if !in_single && !in_double => bracket_depth = bracket_depth.saturating_sub(1),
            b'.' if !in_single && !in_double && bracket_depth == 0 => {
                parts.push(&path[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&path[start..]);
    parts
}

fn format_sql_literal(v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => {
            if *b {
                "true".into()
            } else {
                "false".into()
            }
        }
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Array(arr) => arr
            .iter()
            .map(format_sql_literal)
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => format!("'{}'", v.to_string().replace('\'', "''")),
    }
}

pub fn lint_rendered_sql(sql: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        warnings.push("Evaluated SQL is empty".into());
        return warnings;
    }
    let upper = trimmed.to_ascii_uppercase();
    if upper.contains("WHERE AND ") || upper.contains("WHERE OR ") {
        warnings.push("Dangling AND/OR right after WHERE (consider wrapping in <where>)".into());
    }
    if upper.ends_with(" WHERE") || upper.ends_with(" SET") {
        warnings.push("SQL ends with dangling WHERE or SET keyword".into());
    }
    if contains_empty_in_clause(&upper) {
        warnings.push("Empty IN () clause detected (guard <foreach> with non-empty check)".into());
    }
    if upper.contains(", WHERE") || upper.contains(",\nWHERE") {
        warnings.push("Trailing comma before WHERE (consider wrapping in <set>)".into());
    }
    warnings
}

/// Detects an empty `IN ()` / `IN()` / `IN (  )` SQL clause outside single-quoted literals and
/// on a word boundary so identifiers/keywords like `MIN ()` or `JOIN ()` do not false-positive.
fn contains_empty_in_clause(upper: &str) -> bool {
    let bytes = upper.as_bytes();
    let mut i = 0usize;
    let mut in_single = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            if in_single && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                i += 2;
                continue;
            }
            in_single = !in_single;
            i += 1;
            continue;
        }
        if !in_single && b == b'I' && i + 1 < bytes.len() && bytes[i + 1] == b'N' {
            let prev_is_word =
                i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !prev_is_word {
                let mut j = i + 2;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b')' {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

fn collapse_whitespace(s: &str) -> String {
    s.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn decode_xml_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut pos = 0usize;
    while pos < s.len() {
        let rest = &s[pos..];
        if rest.starts_with('&')
            && let Some(semi) = rest[1..].find(';')
            && semi <= 12
        {
            let body = &rest[1..1 + semi];
            let decoded = match body {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "amp" => Some('&'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if body.starts_with("#x") || body.starts_with("#X") => {
                    u32::from_str_radix(&body[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if body.starts_with('#') => body[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                pos += semi + 2;
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        pos += ch.len_utf8();
    }
    out
}

fn read_xml_element(text: &str, start: usize) -> Option<(String, String, Option<String>, usize)> {
    let mut i = start + 1;
    let bytes = text.as_bytes();
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
    {
        i += 1;
    }
    if i == start + 1 {
        return None;
    }
    let tag = text[start + 1..i].to_owned();
    let mut j = i;
    let mut q: Option<u8> = None;
    while j < bytes.len() {
        if let Some(quote) = q {
            if bytes[j] == quote {
                q = None;
            }
        } else if bytes[j] == b'"' || bytes[j] == b'\'' {
            q = Some(bytes[j]);
        } else if bytes[j] == b'>' {
            break;
        }
        j += 1;
    }
    if j >= bytes.len() {
        return None;
    }
    let self_closing = j > start && bytes[j - 1] == b'/';
    let attrs = text[i..j].to_owned();
    let open_end = j + 1;
    if self_closing {
        return Some((tag, attrs, None, open_end));
    }
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let mut depth = 1i32;
    let mut cur = open_end;
    while cur < text.len() {
        if bytes[cur] == b'<' {
            let rest = &text[cur..];
            if rest.starts_with("<!--") {
                if let Some(end) = rest[4..].find("-->") {
                    cur += 4 + end + 3;
                    continue;
                }
                break;
            }
            if rest.starts_with("<![CDATA[") {
                if let Some(end) = rest[9..].find("]]>") {
                    cur += 9 + end + 3;
                    continue;
                }
                break;
            }
            if rest.starts_with(&close_pat) {
                depth -= 1;
                if depth == 0 {
                    let inner = text[open_end..cur].to_owned();
                    return Some((tag, attrs, Some(inner), cur + close_pat.len()));
                }
                cur += close_pat.len();
                continue;
            }
            if rest.starts_with(&open_pat) {
                let after = cur + open_pat.len();
                if after < bytes.len() && (bytes[after].is_ascii_whitespace() || bytes[after] == b'>') {
                    // Only increment depth if not self-closing
                    if let Some(gt) = text[after..].find('>') {
                        if !text[after..after + gt].trim_end().ends_with('/') {
                            depth += 1;
                        }
                        cur = after + gt + 1;
                        continue;
                    }
                }
            }
        }
        cur += text[cur..].chars().next().map_or(1, char::len_utf8);
    }
    Some((tag, attrs, Some(text[open_end..].to_owned()), text.len()))
}

fn extract_attr_simple(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let name_bytes = name.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let k_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric()
                || bytes[i] == b'_'
                || bytes[i] == b'-'
                || bytes[i] == b':')
        {
            i += 1;
        }
        if i == k_start {
            i += 1;
            continue;
        }
        let k_end = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let Some(&q) = bytes.get(i) else {
            return None;
        };
        if q != b'"' && q != b'\'' {
            continue;
        }
        i += 1;
        let v_start = i;
        while i < bytes.len() && bytes[i] != q {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        if &bytes[k_start..k_end] == name_bytes {
            return Some(attrs[v_start..i].to_owned());
        }
        i += 1;
    }
    None
}

// --- OGNL Expression Evaluator ---

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    LParen,
    RParen,
    Comma,
    Dot,
    Bang,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
    Plus,
    Ident(String),
    StaticRef(String, String),
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
}

fn tokenize_ognl(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    // Iterative parenthesis-depth pre-check: expressions nested deeper than MAX_OGNL_PAREN_DEPTH
    // would recurse the parser once per level, so bail out early and evaluate to Null (the same
    // value any unevaluable expression yields) instead of overflowing the stack.
    let mut paren_scan = 0i32;
    let mut quoted = false;
    let mut quote_byte = 0u8;
    let mut scan = 0usize;
    while scan < bytes.len() {
        let b = bytes[scan];
        if quoted {
            if b == b'\\' && scan + 1 < bytes.len() {
                scan += 2;
                continue;
            }
            if b == quote_byte {
                quoted = false;
            }
            scan += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => {
                quoted = true;
                quote_byte = b;
            }
            b'(' => paren_scan += 1,
            b')' => paren_scan -= 1,
            _ => {}
        }
        if paren_scan > MAX_OGNL_PAREN_DEPTH as i32 {
            return Vec::new();
        }
        scan += 1;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"&&") {
            out.push(Tok::And);
            i += 2;
            continue;
        }
        if bytes[i..].starts_with(b"||") {
            out.push(Tok::Or);
            i += 2;
            continue;
        }
        if bytes[i..].starts_with(b"==") {
            out.push(Tok::Eq);
            i += 2;
            continue;
        }
        if bytes[i..].starts_with(b"!=") {
            out.push(Tok::Neq);
            i += 2;
            continue;
        }
        if bytes[i..].starts_with(b"<=") {
            out.push(Tok::Lte);
            i += 2;
            continue;
        }
        if bytes[i..].starts_with(b">=") {
            out.push(Tok::Gte);
            i += 2;
            continue;
        }
        match bytes[i] {
            b'(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            b',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            b'.' => {
                out.push(Tok::Dot);
                i += 1;
            }
            b'@' => {
                let mut j = i + 1;
                while j < bytes.len()
                    && (bytes[j].is_ascii_alphanumeric()
                        || bytes[j] == b'_'
                        || bytes[j] == b'.'
                        || bytes[j] == b'$')
                {
                    j += 1;
                }
                let cls = s[i + 1..j].to_owned();
                if j < bytes.len() && bytes[j] == b'@' {
                    let m_start = j + 1;
                    let mut m_end = m_start;
                    while m_end < bytes.len()
                        && (bytes[m_end].is_ascii_alphanumeric()
                            || bytes[m_end] == b'_'
                            || bytes[m_end] == b'$')
                    {
                        m_end += 1;
                    }
                    let member = s[m_start..m_end].to_owned();
                    out.push(Tok::StaticRef(cls, member));
                    i = m_end;
                } else {
                    i = j.max(i + 1);
                }
            }
            b'!' => {
                out.push(Tok::Bang);
                i += 1;
            }
            b'<' => {
                out.push(Tok::Lt);
                i += 1;
            }
            b'>' => {
                out.push(Tok::Gt);
                i += 1;
            }
            b'+' => {
                out.push(Tok::Plus);
                i += 1;
            }
            b'\'' | b'"' => {
                let q = bytes[i] as char;
                i += 1;
                let mut val = String::new();
                while i < bytes.len() {
                    let ch = s[i..].chars().next().unwrap();
                    if ch == '\\' && i + 1 < bytes.len() {
                        let next = s[i + 1..].chars().next().unwrap();
                        val.push(next);
                        i += 1 + next.len_utf8();
                    } else if ch == q {
                        i += 1;
                        break;
                    } else {
                        val.push(ch);
                        i += ch.len_utf8();
                    }
                }
                out.push(Tok::Str(val));
            }
            b'0'..=b'9' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let n = s[start..i].parse::<f64>().unwrap_or(0.0);
                out.push(Tok::Num(n));
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &s[start..i];
                match word {
                    "and" => out.push(Tok::And),
                    "or" => out.push(Tok::Or),
                    "not" => out.push(Tok::Bang),
                    "eq" => out.push(Tok::Eq),
                    "neq" => out.push(Tok::Neq),
                    "lt" => out.push(Tok::Lt),
                    "lte" => out.push(Tok::Lte),
                    "gt" => out.push(Tok::Gt),
                    "gte" => out.push(Tok::Gte),
                    "true" => out.push(Tok::Bool(true)),
                    "false" => out.push(Tok::Bool(false)),
                    "null" => out.push(Tok::Null),
                    _ => out.push(Tok::Ident(word.to_owned())),
                }
            }
            _ => i += s[i..].chars().next().map_or(1, char::len_utf8),
        }
    }
    out
}

struct OgnlParser<'a> {
    tokens: &'a [Tok],
    pos: usize,
    ctx: &'a Value,
}

impl<'a> OgnlParser<'a> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn parse_or(&mut self) -> Value {
        let mut lhs = self.parse_and();
        while matches!(self.peek(), Some(Tok::Or)) {
            self.pos += 1;
            let rhs = self.parse_and();
            lhs = Value::Bool(to_bool(&lhs) || to_bool(&rhs));
        }
        lhs
    }

    fn parse_and(&mut self) -> Value {
        let mut lhs = self.parse_eq();
        while matches!(self.peek(), Some(Tok::And)) {
            self.pos += 1;
            let rhs = self.parse_eq();
            lhs = Value::Bool(to_bool(&lhs) && to_bool(&rhs));
        }
        lhs
    }

    fn parse_eq(&mut self) -> Value {
        let mut lhs = self.parse_cmp();
        while let Some(op) = self.peek().cloned() {
            match op {
                Tok::Eq => {
                    self.pos += 1;
                    let rhs = self.parse_cmp();
                    lhs = Value::Bool(ognl_eq(&lhs, &rhs));
                }
                Tok::Neq => {
                    self.pos += 1;
                    let rhs = self.parse_cmp();
                    lhs = Value::Bool(!ognl_eq(&lhs, &rhs));
                }
                _ => break,
            }
        }
        lhs
    }

    fn parse_cmp(&mut self) -> Value {
        let mut lhs = self.parse_add();
        while let Some(op) = self.peek().cloned() {
            match op {
                Tok::Lt | Tok::Lte | Tok::Gt | Tok::Gte => {
                    self.pos += 1;
                    let rhs = self.parse_add();
                    let cmp = compare_nums(&lhs, &rhs);
                    let res = match (cmp, op) {
                        (Some(c), Tok::Lt) => c < 0,
                        (Some(c), Tok::Lte) => c <= 0,
                        (Some(c), Tok::Gt) => c > 0,
                        (Some(c), Tok::Gte) => c >= 0,
                        _ => false,
                    };
                    lhs = Value::Bool(res);
                }
                _ => break,
            }
        }
        lhs
    }

    fn parse_add(&mut self) -> Value {
        let mut lhs = self.parse_unary();
        while matches!(self.peek(), Some(Tok::Plus)) {
            self.pos += 1;
            let rhs = self.parse_unary();
            lhs = match (&lhs, &rhs) {
                (Value::String(a), _) => Value::String(format!("{a}{}", value_as_str(&rhs))),
                (_, Value::String(b)) => Value::String(format!("{}{b}", value_as_str(&lhs))),
                _ => Value::Number(
                    serde_json::Number::from_f64(to_num(&lhs).unwrap_or(0.0) + to_num(&rhs).unwrap_or(0.0))
                        .unwrap_or_else(|| serde_json::Number::from(0)),
                ),
            };
        }
        lhs
    }

    fn parse_unary(&mut self) -> Value {
        if matches!(self.peek(), Some(Tok::Bang)) {
            self.pos += 1;
            let v = self.parse_unary();
            return Value::Bool(!to_bool(&v));
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Value {
        let mut val = self.parse_primary();
        while matches!(self.peek(), Some(Tok::Dot)) {
            self.pos += 1;
            let Some(Tok::Ident(member)) = self.peek().cloned() else {
                break;
            };
            self.pos += 1;
            if matches!(self.peek(), Some(Tok::LParen)) {
                let args = self.parse_arg_list();
                val = call_ognl_method(&val, &member, &args);
            } else {
                val = match (&val, member.as_str()) {
                    (Value::Object(map), m) => map.get(m).cloned().unwrap_or(Value::Null),
                    (Value::Array(arr), "size" | "length") => {
                        Value::Number(serde_json::Number::from(arr.len()))
                    }
                    (Value::String(s), "length") => {
                        Value::Number(serde_json::Number::from(s.len()))
                    }
                    _ => Value::Null,
                };
            }
        }
        val
    }

    fn parse_primary(&mut self) -> Value {
        let Some(tok) = self.peek().cloned() else {
            return Value::Null;
        };
        match tok {
            Tok::LParen => {
                self.pos += 1;
                let v = self.parse_or();
                if matches!(self.peek(), Some(Tok::RParen)) {
                    self.pos += 1;
                }
                v
            }
            Tok::Str(s) => {
                self.pos += 1;
                Value::String(s)
            }
            Tok::Num(n) => {
                self.pos += 1;
                serde_json::Number::from_f64(n)
                    .map(Value::Number)
                    .unwrap_or(Value::Null)
            }
            Tok::Bool(b) => {
                self.pos += 1;
                Value::Bool(b)
            }
            Tok::Null => {
                self.pos += 1;
                Value::Null
            }
            Tok::Ident(name) => {
                self.pos += 1;
                match self.ctx {
                    Value::Object(map) => map.get(&name).cloned().unwrap_or(Value::Null),
                    _ => Value::Null,
                }
            }
            Tok::StaticRef(cls, member) => {
                self.pos += 1;
                if matches!(self.peek(), Some(Tok::LParen)) {
                    let args = self.parse_arg_list();
                    eval_static_ognl(&cls, &member, &args)
                } else {
                    Value::String(member)
                }
            }
            _ => {
                self.pos += 1;
                Value::Null
            }
        }
    }

    fn parse_arg_list(&mut self) -> Vec<Value> {
        if !matches!(self.peek(), Some(Tok::LParen)) {
            return Vec::new();
        }
        self.pos += 1;
        let mut args = Vec::new();
        while !matches!(self.peek(), Some(Tok::RParen) | None) {
            args.push(self.parse_or());
            if matches!(self.peek(), Some(Tok::Comma)) {
                self.pos += 1;
            } else {
                break;
            }
        }
        if matches!(self.peek(), Some(Tok::RParen)) {
            self.pos += 1;
        }
        args
    }
}

fn eval_static_ognl(_cls: &str, method: &str, args: &[Value]) -> Value {
    let arg0 = args.first().unwrap_or(&Value::Null);
    match method {
        "isBlank" => Value::Bool(match arg0 {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            _ => false,
        }),
        "isNotBlank" => Value::Bool(!match arg0 {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            _ => false,
        }),
        "isEmpty" => Value::Bool(match arg0 {
            Value::Null => true,
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        }),
        "isNotEmpty" => Value::Bool(!match arg0 {
            Value::Null => true,
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        }),
        "isNull" => Value::Bool(matches!(arg0, Value::Null)),
        "nonNull" => Value::Bool(!matches!(arg0, Value::Null)),
        "equals" => {
            if args.len() >= 2 {
                Value::Bool(ognl_eq(&args[0], &args[1]))
            } else {
                Value::Bool(false)
            }
        }
        _ => Value::Null,
    }
}

fn call_ognl_method(recv: &Value, method: &str, args: &[Value]) -> Value {
    match (recv, method) {
        (Value::String(s), "length") => Value::Number(serde_json::Number::from(s.len())),
        (Value::String(s), "isEmpty") => Value::Bool(s.is_empty()),
        (Value::String(s), "isBlank") => Value::Bool(s.trim().is_empty()),
        (Value::String(s), "trim") => Value::String(s.trim().to_owned()),
        (Value::String(s), "toString") => Value::String(s.clone()),
        (Value::String(s), "toLowerCase") => Value::String(s.to_lowercase()),
        (Value::String(s), "toUpperCase") => Value::String(s.to_uppercase()),
        (Value::String(s), "contains") => {
            let needle = args.first().map(value_as_str).unwrap_or_default();
            Value::Bool(s.contains(&needle))
        }
        (Value::String(s), "equals") => {
            let other = args.first().map(value_as_str).unwrap_or_default();
            Value::Bool(s == &other)
        }
        (Value::String(s), "equalsIgnoreCase") => {
            let other = args.first().map(value_as_str).unwrap_or_default();
            Value::Bool(s.eq_ignore_ascii_case(&other))
        }
        (Value::String(s), "startsWith") => {
            let prefix = args.first().map(value_as_str).unwrap_or_default();
            Value::Bool(s.starts_with(&prefix))
        }
        (Value::String(s), "endsWith") => {
            let suffix = args.first().map(value_as_str).unwrap_or_default();
            Value::Bool(s.ends_with(&suffix))
        }
        (Value::String(s), "indexOf") => {
            let needle = args.first().map(value_as_str).unwrap_or_default();
            let idx = s.find(&needle).map(|i| i as i64).unwrap_or(-1);
            Value::Number(serde_json::Number::from(idx))
        }
        (Value::String(s), "substring") => {
            let start = args.first().and_then(to_num).unwrap_or(0.0).max(0.0) as usize;
            let chars: Vec<char> = s.chars().collect();
            let s_idx = start.min(chars.len());
            let e_idx = args
                .get(1)
                .and_then(to_num)
                .map(|n| (n.max(0.0) as usize).min(chars.len()))
                .unwrap_or(chars.len())
                .max(s_idx);
            Value::String(chars[s_idx..e_idx].iter().collect())
        }
        (Value::Array(arr), "size" | "length") => Value::Number(serde_json::Number::from(arr.len())),
        (Value::Array(arr), "isEmpty") => Value::Bool(arr.is_empty()),
        (Value::Object(map), "size") => Value::Number(serde_json::Number::from(map.len())),
        (Value::Object(map), "isEmpty") => Value::Bool(map.is_empty()),
        (Value::Object(map), "containsKey") => {
            let k = args.first().map(value_as_str).unwrap_or_default();
            Value::Bool(map.contains_key(&k))
        }
        (Value::Object(map), "get") => {
            let k = args.first().map(value_as_str).unwrap_or_default();
            map.get(&k).cloned().unwrap_or(Value::Null)
        }
        (Value::Object(map), m) if args.is_empty() && (m.starts_with("get") || m.starts_with("is")) => {
            let field = normalize_ognl_segment(m);
            map.get(&field).cloned().unwrap_or(Value::Null)
        }
        (Value::Null, "isEmpty") => Value::Bool(true),
        (Value::Null, "size") => Value::Number(serde_json::Number::from(0)),
        _ => Value::Null,
    }
}

/// Converts a JavaBean getter/method segment like `getUserName()` or `isActive()` into `userName` / `active`.
pub fn normalize_ognl_segment(seg: &str) -> String {
    let base = seg.split('(').next().unwrap_or(seg).trim();
    if let Some(rest) = base.strip_prefix("get")
        && let Some(first) = rest.chars().next()
        && first.is_ascii_uppercase()
    {
        let mut out = String::with_capacity(rest.len());
        out.push(first.to_ascii_lowercase());
        out.push_str(&rest[first.len_utf8()..]);
        return out;
    }
    if let Some(rest) = base.strip_prefix("is")
        && let Some(first) = rest.chars().next()
        && first.is_ascii_uppercase()
    {
        let mut out = String::with_capacity(rest.len());
        out.push(first.to_ascii_lowercase());
        out.push_str(&rest[first.len_utf8()..]);
        return out;
    }
    base.to_owned()
}

/// Extracts member access chains such as `user.getDept().getDeptName().trim()` from an OGNL expression.
pub fn extract_ognl_member_chains(expr: &str) -> Vec<Vec<String>> {
    let mut chains = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && (in_single || in_double) {
            i += 1 + expr[i + 1..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double && b == b'@' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'@' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$') {
                    i += 1;
                }
            }
            continue;
        }
        if !in_single && !in_double && (b.is_ascii_alphabetic() || b == b'_') {
            let mut segs = Vec::new();
            loop {
                let seg_start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let mut seg = expr[seg_start..i].to_owned();
                let mut ws = i;
                while ws < bytes.len() && bytes[ws].is_ascii_whitespace() {
                    ws += 1;
                }
                if ws < bytes.len() && bytes[ws] == b'(' {
                    // Consume matching (...) for chained method call
                    let mut depth = 0i32;
                    let mut j = ws;
                    while j < bytes.len() {
                        if bytes[j] == b'(' {
                            depth += 1;
                        } else if bytes[j] == b')' {
                            depth -= 1;
                            if depth == 0 {
                                j += 1;
                                break;
                            }
                        }
                        j += 1;
                    }
                    seg.push_str("()");
                    i = j;
                }
                segs.push(seg);
                if i < bytes.len() && bytes[i] == b'.' && i + 1 < bytes.len() && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_') {
                    i += 1;
                    continue;
                }
                break;
            }
            if !segs.is_empty()
                && !(segs.len() == 1
                    && matches!(
                        segs[0].as_str(),
                        "null" | "true" | "false" | "and" | "or" | "not" | "eq" | "neq" | "lt" | "lte" | "gt" | "gte" | "in" | "new" | "instanceof"
                    ))
            {
                chains.push(segs);
            }
            continue;
        }
        i += 1;
    }

    chains
}

fn value_as_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn to_bool(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(s) => !s.is_empty() && !s.eq_ignore_ascii_case("false"),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn to_num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

fn compare_nums(a: &Value, b: &Value) -> Option<i32> {
    let na = to_num(a)?;
    let nb = to_num(b)?;
    na.partial_cmp(&nb).map(|o| match o {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    })
}

fn ognl_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Null, _) | (_, Value::Null) => false,
        (Value::Number(_), Value::Number(_)) => compare_nums(a, b) == Some(0),
        (Value::String(sa), Value::String(sb)) => sa == sb,
        (Value::Bool(ba), Value::Bool(bb)) => ba == bb,
        _ => a == b,
    }
}

pub fn render_ognl_summary(ctx: &BTreeMap<String, Value>) -> String {
    serde_json::to_string(ctx).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn evaluates_dynamic_xml_with_where_if_and_foreach() {
        let xml = r#"
        SELECT * FROM sys_user
        <where>
            <if test="status != null and status != ''">
                AND status = #{status}
            </if>
            <if test="ids != null and ids.size() > 0">
                AND id IN
                <foreach collection="ids" item="id" open="(" separator="," close=")">
                    #{id}
                </foreach>
            </if>
        </where>
        "#;
        let res = evaluate_dynamic_sql(
            xml,
            &json!({ "status": "ACTIVE", "ids": [1, 2, 3] }),
            None,
            &[],
        );
        assert!(res.executable_sql.contains("WHERE status = 'ACTIVE'"));
        assert!(res.executable_sql.contains("AND id IN (1,2,3)"));
        assert!(res.lint_warnings.is_empty());
    }

    #[test]
    fn missing_foreach_collection_keeps_sql_structure_and_warns() {
        // Issue #9: params carry `ids` but the statement's foreach reads `orgIds` — the block
        // used to be dropped entirely, leaving a dangling `IN` with no right-hand operand.
        let xml = r#"
        SELECT boo.org_id FROM baf_org_organization boo
        WHERE boo.org_id IN
        <foreach item="id" collection="orgIds" open="(" separator="," close=")">
            #{id}
        </foreach>
        "#;
        let res = evaluate_dynamic_sql(
            xml,
            &json!({ "status": "ACTIVE", "ids": [1, 2, 3] }),
            None,
            &[],
        );
        assert!(
            res.executable_sql.contains("WHERE boo.org_id IN ()"),
            "expected intact `IN ()`, got: {}",
            res.executable_sql
        );
        assert!(
            res.parameterized_sql.contains("WHERE boo.org_id IN ()"),
            "parameterized SQL must keep the `()` placeholder too"
        );
        assert!(
            res.lint_warnings.iter().any(|w| w.contains("orgIds")),
            "expected a warning naming `orgIds`, got: {:?}",
            res.lint_warnings
        );
        assert!(
            res.active_branches
                .iter()
                .any(|b| b.contains("orgIds") && b.contains("not found")),
            "expected a branch entry marking the collection as not found, got: {:?}",
            res.active_branches
        );
    }

    #[test]
    fn empty_foreach_collection_renders_open_close_like_mybatis() {
        let xml = r#"
        SELECT id FROM sys_user WHERE id IN
        <foreach item="id" collection="ids" open="(" separator="," close=")">
            #{id}
        </foreach>
        "#;
        let res = evaluate_dynamic_sql(xml, &json!({ "ids": [] }), None, &[]);
        assert!(
            res.executable_sql.contains("id IN ()"),
            "real MyBatis applies open/close even with zero items, got: {}",
            res.executable_sql
        );
        assert!(res.lint_warnings.iter().any(|w| w.contains("IN ()")));
        assert!(!res.lint_warnings.iter().any(|w| w.contains("not found")));
    }

    #[test]
    fn non_collection_foreach_param_warns_with_type() {
        let xml = r#"
        SELECT id FROM sys_user WHERE id IN
        <foreach item="id" collection="ids" open="(" separator="," close=")">
            #{id}
        </foreach>
        "#;
        let res = evaluate_dynamic_sql(xml, &json!({ "ids": "1,2,3" }), None, &[]);
        assert!(res.executable_sql.contains("id IN ()"));
        assert!(
            res.lint_warnings
                .iter()
                .any(|w| w.contains("`ids`") && w.contains("string")),
            "expected a type-mismatch warning naming `ids` as string, got: {:?}",
            res.lint_warnings
        );
    }

    #[test]
    fn foreach_index_binds_as_number_for_arrays() {
        let xml = r#"
        SELECT * FROM sys_user
        <foreach item="u" index="i" collection="users" open="" separator=" UNION ALL " close="">
            SELECT #{i} AS idx, #{u} AS name
        </foreach>
        "#;
        let res = evaluate_dynamic_sql(
            xml,
            &json!({ "users": ["alice", "bob"] }),
            None,
            &[],
        );
        assert!(
            res.executable_sql.contains("SELECT 0 AS idx, 'alice' AS name"),
            "array index must bind unquoted like MyBatis Integer, got: {}",
            res.executable_sql
        );
        assert!(res.executable_sql.contains("SELECT 1 AS idx, 'bob' AS name"));
    }

    #[test]
    fn deep_xml_nesting_degrades_with_warning_instead_of_overflow() {
        // 200 levels of nested <if test="true"> — far beyond MAX_EVAL_DEPTH (64). The evaluator
        // must degrade with a warning instead of overflowing the WASM stack (issue #6 family).
        let mut xml = String::from("SELECT 1 AS base FROM t");
        for _ in 0..200 {
            xml.push_str(r#"<if test="true"><if test="false"></if>"#);
        }
        for _ in 0..200 {
            xml.push_str("</if>");
        }
        let res = evaluate_dynamic_sql(&xml, &json!({}), None, &[]);
        assert!(
            res.executable_sql.contains("SELECT 1 AS base"),
            "outer SQL must still render, got: {}",
            res.executable_sql
        );
        assert!(
            res.lint_warnings
                .iter()
                .any(|w| w.contains("nesting deeper than")),
            "expected a max-depth warning, got: {:?}",
            res.lint_warnings
        );
    }

    #[test]
    fn deeply_nested_ognl_parens_evaluate_falsy_without_overflow() {
        // 500 nested parens exceed MAX_OGNL_PAREN_DEPTH (100); the tokenizer bails out and the
        // expression evaluates falsy instead of recursing to a stack overflow.
        let mut test = String::new();
        for _ in 0..500 {
            test.push('(');
        }
        test.push_str("status != null");
        for _ in 0..500 {
            test.push(')');
        }
        let xml = format!(r#"SELECT 1 FROM t <if test="{test}">WHERE 1=1</if>"#);
        let res = evaluate_dynamic_sql(&xml, &json!({ "status": "A" }), None, &[]);
        assert!(
            !res.executable_sql.contains("WHERE 1=1"),
            "unparsable expression must evaluate falsy, got: {}",
            res.executable_sql
        );
    }

    #[test]
    fn normal_ognl_paren_depth_still_evaluates() {
        // Just below the limit: a legitimately deep-but-fine expression must keep working.
        let mut test = String::new();
        for _ in 0..90 {
            test.push('(');
        }
        test.push_str("status != null");
        for _ in 0..90 {
            test.push(')');
        }
        let xml = format!(r#"SELECT 1 FROM t <if test="{test}">WHERE 1=1</if>"#);
        let res = evaluate_dynamic_sql(&xml, &json!({ "status": "A" }), None, &[]);
        assert!(
            res.executable_sql.contains("WHERE 1=1"),
            "expressions within the depth limit must evaluate normally, got: {}",
            res.executable_sql
        );
    }

    #[test]
    fn foreach_over_render_limit_degrades_to_placeholder() {
        let ids: Vec<u32> = (0..1500).collect();
        let xml = r#"SELECT id FROM t WHERE id IN <foreach item="id" collection="ids" open="(" separator="," close=")">#{id}</foreach>"#;
        let res = evaluate_dynamic_sql(&xml, &json!({ "ids": ids }), None, &[]);
        assert!(
            res.executable_sql.contains("id IN ()"),
            "over-limit foreach must render the empty placeholder, got: {}",
            res.executable_sql
        );
        assert!(
            !res.executable_sql.contains("1499"),
            "no truncated item values may leak into the SQL, got: {}",
            res.executable_sql
        );
        assert!(
            res.lint_warnings
                .iter()
                .any(|w| w.contains("1000-item render limit")),
            "expected an over-limit warning, got: {:?}",
            res.lint_warnings
        );
    }

    #[test]
    fn missing_collection_attribute_warns() {
        let xml = r#"
        SELECT id FROM sys_user WHERE id IN
        <foreach item="id" open="(" separator="," close=")">
            #{id}
        </foreach>
        "#;
        let res = evaluate_dynamic_sql(xml, &json!({}), None, &[]);
        assert!(res.executable_sql.contains("id IN ()"));
        assert!(
            res.lint_warnings
                .iter()
                .any(|w| w.contains("no `collection` attribute")),
            "expected a missing-collection-attribute warning, got: {:?}",
            res.lint_warnings
        );
    }

    #[test]
    fn foreach_does_not_double_bind_item_placeholders_and_keeps_param_sql() {
        let xml = r#"
        SELECT id FROM sys_user WHERE name IN
        <foreach item="name" collection="names" open="(" separator="," close=")">
            #{name}
        </foreach>
        "#;
        let res = evaluate_dynamic_sql(
            xml,
            &json!({ "names": ["#{secret}", "${raw}", "bob"], "secret": "LEAK", "raw": "BAD" }),
            None,
            &[],
        );
        assert_eq!(res.parameterized_sql, "SELECT id FROM sys_user WHERE name IN (?,?,?)");
        assert_eq!(
            res.executable_sql,
            "SELECT id FROM sys_user WHERE name IN ('#{secret}','${raw}','bob')"
        );
        assert_eq!(
            res.bound_values,
            vec!["name = '#{secret}'", "name = '${raw}'", "name = 'bob'"]
        );
    }

    #[test]
    fn foreach_skips_empty_conditional_items_and_handles_self_closing() {
        let xml = r#"
        SELECT id FROM sys_user WHERE id IN
        <foreach item="id" collection="ids" open="(" separator="," close=")">
            <if test="id != null">#{id}</if>
        </foreach>
        "#;
        let res = evaluate_dynamic_sql(xml, &json!({ "ids": [null, 2, null, 4] }), None, &[]);
        assert!(res.executable_sql.contains("id IN (2,4)"), "got: {}", res.executable_sql);
        assert!(res.parameterized_sql.contains("id IN (?,?)"), "got: {}", res.parameterized_sql);

        let all_null = evaluate_dynamic_sql(xml, &json!({ "ids": [null, null] }), None, &[]);
        assert!(all_null.executable_sql.contains("id IN ()"));
        assert!(all_null.lint_warnings.iter().any(|w| w.contains("IN ()")));

        let self_closing = r#"SELECT id FROM sys_user WHERE id IN <foreach collection="ids" open="(" close=")"/>"#;
        let sc_res = evaluate_dynamic_sql(self_closing, &json!({}), None, &[]);
        assert!(sc_res.executable_sql.contains("id IN ()"));
        assert!(sc_res.lint_warnings.iter().any(|w| w.contains("`ids`")));
    }

    #[test]
    fn foreach_attr_parsing_ignores_substrings_and_handles_whitespace() {
        let xml = r#"
        SELECT id FROM sys_user WHERE id IN
        <foreach my_collection="wrong" note="open=WRONG" collection = "ids" item="id" open="(" separator="," close=")">
            #{id}
        </foreach>
        "#;
        let res = evaluate_dynamic_sql(xml, &json!({ "ids": [7, 8] }), None, &[]);
        assert!(res.executable_sql.contains("id IN (7,8)"), "got: {}", res.executable_sql);
        assert!(res.lint_warnings.is_empty(), "unexpected warnings: {:?}", res.lint_warnings);
    }

    #[test]
    fn foreach_empty_open_close_warning_omits_fake_parens() {
        let xml = r#"
        INSERT INTO sys_user(name) VALUES
        <foreach item="u" collection="users" separator=",">(#{u})</foreach>
        "#;
        let res = evaluate_dynamic_sql(xml, &json!({}), None, &[]);
        let warn = res
            .lint_warnings
            .iter()
            .find(|w| w.contains("`users`"))
            .expect("expected warning naming `users`");
        assert!(
            warn.contains("rendered empty placeholder"),
            "unexpected warning wording: {warn}"
        );
        assert!(!warn.contains("empty () placeholder"), "unexpected `()` in: {warn}");
    }

    #[test]
    fn lint_empty_in_clause_handles_spacing_and_word_boundaries() {
        assert!(!lint_rendered_sql("SELECT id FROM sys_user WHERE id IN()").is_empty());
        assert!(!lint_rendered_sql("SELECT id FROM sys_user WHERE id IN (   )").is_empty());
        assert!(lint_rendered_sql("SELECT MIN () FROM sys_user").is_empty());
        assert!(lint_rendered_sql("SELECT 'IN ()' FROM sys_user").is_empty());
    }

    #[test]
    fn detects_single_char_ognl_pitfall() {
        let v = validate_ognl_expression("flag == '1'");
        assert!(v.valid);
        assert!(!v.warnings.is_empty());
    }

    #[test]
    fn analyzes_ognl_bound_identifiers_with_entities_literals_and_unsafe_cases() {
        let expr = "status != null &amp;&amp; status.trim() != &quot;status&quot; and user.status != 'status' and @org.apache.commons.lang3.StringUtils@isNotBlank(status) and status in {'A', 'status'}";
        let res = analyze_ognl_bound_identifiers(expr);
        let OgnlBindingAnalysis::Complete(occs) = res else {
            panic!("expected complete analysis, got {res:?}");
        };
        let names: Vec<&str> = occs.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, vec!["status", "status", "user", "status", "status"]);
        for occ in &occs {
            assert_eq!(&expr[occ.byte_start..occ.byte_end], occ.name);
        }

        // Bracket, ternary, and CJK literal UTF-8 offsets
        let cjk_lit = "note == '状态status' ? map[status] : items[0].status";
        let OgnlBindingAnalysis::Complete(occs2) = analyze_ognl_bound_identifiers(cjk_lit) else {
            panic!("expected complete analysis for CJK string literal");
        };
        let names2: Vec<&str> = occs2.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names2, vec!["note", "map", "status", "items"]);
        for occ in &occs2 {
            assert_eq!(&cjk_lit[occ.byte_start..occ.byte_end], occ.name);
        }

        assert!(matches!(analyze_ognl_bound_identifiers("_parameter != null"), OgnlBindingAnalysis::Unsafe(_)));
        assert!(matches!(analyze_ognl_bound_identifiers("#root.status != null"), OgnlBindingAnalysis::Unsafe(_)));
        assert!(matches!(analyze_ognl_bound_identifiers("items.{id}.size() > 0"), OgnlBindingAnalysis::Unsafe(_)));
        assert!(matches!(analyze_ognl_bound_identifiers("status.(id) != null"), OgnlBindingAnalysis::Unsafe(_)));
        assert!(matches!(analyze_ognl_bound_identifiers("status == 'unclosed"), OgnlBindingAnalysis::Unsafe(_)));
        assert!(matches!(analyze_ognl_bound_identifiers("(status != null"), OgnlBindingAnalysis::Unsafe(_)));
        assert!(matches!(analyze_ognl_bound_identifiers("@BrokenStatic"), OgnlBindingAnalysis::Unsafe(_)));
    }

    #[test]
    fn unescapes_xml_entities_in_rendered_sql_and_preserves_cdata() {
        let xml = r#"
        SELECT * FROM t_hwt_bill
        <where>
            <if test="minTime != null">
                AND D_HANDLE_TIME &gt;= NOW() - INTERVAL 5 MINUTE
                AND I_COUNT &lt;= 100
                AND S_FLAG &lt;&gt; &apos;N&apos;
                AND S_TAG = &quot;A&amp;B&quot;
                AND S_RAW = &amp;gt;
                AND I_SCORE &#62;= &#x30;
            </if>
            <![CDATA[ AND S_NOTE <> '&gt;' ]]>
        </where>
        "#;
        let res = evaluate_dynamic_sql(xml, &json!({ "minTime": "2026-01-01" }), None, &[]);
        assert!(
            res.executable_sql.contains("D_HANDLE_TIME >= NOW() - INTERVAL 5 MINUTE"),
            "executable_sql: {}",
            res.executable_sql
        );
        assert!(res.parameterized_sql.contains("D_HANDLE_TIME >= NOW()"));
        assert!(res.executable_sql.contains("I_COUNT <= 100"));
        assert!(res.executable_sql.contains("S_FLAG <> 'N'"));
        assert!(res.executable_sql.contains("S_TAG = \"A&B\""));
        // Single-pass decoding: &amp;gt; becomes &gt;, not >
        assert!(res.executable_sql.contains("S_RAW = &gt;"));
        assert!(res.executable_sql.contains("I_SCORE >= 0"));
        // CDATA content stays literal without entity unescaping
        assert!(res.executable_sql.contains("AND S_NOTE <> '&gt;'"));
    }

    #[test]
    fn handles_chinese_utf8_in_dynamic_xml_without_char_boundary_panic() {
        let xml = r#"
        SELECT x.I_ID as id, -- 按「工单类型」统计
               x.S_TITLE as title
        FROM t_hwt_bill x
        <where>
            <if test="status != null">
                -- 「按省份」筛选有效工单
                AND x.S_STATUS = #{status}
                AND x.D_CREATE_TIME &gt;= #{since}
            </if>
            <choose>
                <!-- 中文注释「分支选择」 -->
                <when test="mode == 'urgent'">
                    AND x.S_LEVEL = '紧急「加急」'
                </when>
                <otherwise>
                    AND x.S_LEVEL != '已归档'
                </otherwise>
            </choose>
        </where>
        "#;
        let res = evaluate_dynamic_sql(
            xml,
            &json!({ "status": "处理中", "since": "2026-12-01", "mode": "urgent" }),
            None,
            &[],
        );
        assert!(res.executable_sql.contains("x.S_STATUS = '处理中'"));
        assert!(res.executable_sql.contains("x.D_CREATE_TIME >= '2026-12-01'"));
        assert!(res.executable_sql.contains("x.S_LEVEL = '紧急「加急」'"));
    }
}
