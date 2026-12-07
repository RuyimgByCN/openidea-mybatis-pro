use crate::model::SqlDialect;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedSqlLogEntry {
    pub preparing: String,
    pub raw_parameters: String,
    pub parsed_params: Vec<String>,
    pub executable_sql: String,
    pub formatted_sql: String,
    pub total_rows: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlLogSummary {
    pub total: usize,
    pub select_count: usize,
    pub insert_count: usize,
    pub update_count: usize,
    pub delete_count: usize,
}

/// Computes statement counts across parsed SQL log entries.
pub fn summarize_sql_logs(entries: &[ParsedSqlLogEntry]) -> SqlLogSummary {
    let mut summary = SqlLogSummary {
        total: entries.len(),
        ..SqlLogSummary::default()
    };
    for e in entries {
        let up = e.executable_sql.trim_start().to_ascii_uppercase();
        if up.starts_with("SELECT") || up.starts_with("WITH") {
            summary.select_count += 1;
        } else if up.starts_with("INSERT") {
            summary.insert_count += 1;
        } else if up.starts_with("UPDATE") {
            summary.update_count += 1;
        } else if up.starts_with("DELETE") {
            summary.delete_count += 1;
        }
    }
    summary
}

/// Parses one or more MyBatis / MyBatis-Plus / Druid / P6Spy SQL log blocks into executable formatted SQL.
pub fn convert_mybatis_logs(raw_log: &str, dialect: SqlDialect) -> Vec<ParsedSqlLogEntry> {
    convert_mybatis_logs_filtered(raw_log, dialect, &[])
}

/// Parses SQL logs while filtering out statements touching any table in `ignored_tables`.
pub fn convert_mybatis_logs_filtered(
    raw_log: &str,
    dialect: SqlDialect,
    ignored_tables: &[String],
) -> Vec<ParsedSqlLogEntry> {
    let mut entries = Vec::new();
    let mut current_preparing: Option<String> = None;

    for line in raw_log.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(sql) = extract_preparing_line(trimmed) {
            current_preparing = Some(sql);
            continue;
        }
        if let Some(params_raw) = extract_parameters_line(trimmed) {
            if let Some(prep) = current_preparing.take() {
                let parsed_params = parse_typed_parameters(params_raw);
                let executable_sql = bind_sql_parameters(&prep, &parsed_params);
                let formatted_sql = format_sql_pretty(&executable_sql, dialect);
                entries.push(ParsedSqlLogEntry {
                    preparing: prep,
                    raw_parameters: params_raw.to_owned(),
                    parsed_params,
                    executable_sql,
                    formatted_sql,
                    total_rows: None,
                });
            }
            continue;
        }
        if let Some(total) = extract_total_line(trimmed)
            && let Some(last) = entries.last_mut()
            && last.total_rows.is_none()
        {
            last.total_rows = Some(total);
        }
    }

    // Also handle a single Preparing line without Parameters line
    if let Some(prep) = current_preparing {
        let formatted_sql = format_sql_pretty(&prep, dialect);
        entries.push(ParsedSqlLogEntry {
            preparing: prep.clone(),
            raw_parameters: String::new(),
            parsed_params: Vec::new(),
            executable_sql: prep,
            formatted_sql,
            total_rows: None,
        });
    }

    let filters: Vec<String> = ignored_tables
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if filters.is_empty() {
        return entries;
    }

    entries
        .into_iter()
        .filter(|e| !sql_references_any_table(&e.executable_sql, &filters))
        .collect()
}

fn sql_references_any_table(sql: &str, tables: &[String]) -> bool {
    let tokens: Vec<String> = sql
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .map(|t| t.to_ascii_lowercase())
        .collect();
    tables.iter().any(|t| tokens.iter().any(|tok| tok == t))
}

pub fn extract_preparing_line(line: &str) -> Option<String> {
    for marker in ["==>  Preparing:", "==> Preparing:", "Preparing:"] {
        if let Some(idx) = line.find(marker) {
            return Some(line[idx + marker.len()..].trim().to_owned());
        }
    }
    None
}

fn extract_parameters_line(line: &str) -> Option<&str> {
    for marker in ["==> Parameters:", "==>  Parameters:", "Parameters:"] {
        if let Some(idx) = line.find(marker) {
            return Some(line[idx + marker.len()..].trim());
        }
    }
    None
}

fn extract_total_line(line: &str) -> Option<u64> {
    for marker in ["<==      Total:", "<== Total:", "Total:", "<==    Updates:", "Updates:"] {
        if let Some(idx) = line.find(marker) {
            let num_str: String = line[idx + marker.len()..]
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = num_str.parse::<u64>() {
                return Some(n);
            }
        }
    }
    None
}

pub fn parse_typed_parameters(raw: &str) -> Vec<String> {
    let tokens = split_typed_param_tokens(raw);
    tokens.into_iter().map(|t| format_typed_token(&t)).collect()
}

fn split_typed_param_tokens(raw: &str) -> Vec<String> {
    let s = raw.trim();
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b',' && i + 1 < bytes.len() && bytes[i + 1] == b' ' {
            let candidate = s[start..i].trim();
            if is_complete_typed_param(candidate) {
                out.push(candidate.to_owned());
                start = i + 2;
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    if start <= s.len() {
        let tail = s[start..].trim();
        if !tail.is_empty() {
            out.push(tail.to_owned());
        }
    }
    out
}

fn is_complete_typed_param(token: &str) -> bool {
    if token.eq_ignore_ascii_case("null") {
        return true;
    }
    if !token.ends_with(')') {
        return false;
    }
    let Some(open) = token.rfind('(') else {
        return false;
    };
    if open == 0 {
        return false;
    }
    let ty = token[open + 1..token.len() - 1].trim();
    !ty.is_empty()
        && ty
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$'))
}

fn format_typed_token(token: &str) -> String {
    let t = token.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("null") {
        return "NULL".into();
    }
    if t.ends_with(')')
        && let Some(open) = t.rfind('(')
        && open > 0
    {
        let value = &t[..open];
        let ty = t[open + 1..t.len() - 1].trim().to_ascii_lowercase();
        if matches!(
            ty.as_str(),
            "int" | "integer" | "long" | "short" | "byte" | "double" | "float" | "bigdecimal" | "biginteger"
        ) {
            return value.trim().to_owned();
        }
        if ty == "boolean" {
            return value.trim().to_ascii_lowercase();
        }
        return format!("'{}'", value.replace('\'', "''"));
    }
    format!("'{}'", t.replace('\'', "''"))
}

pub fn bind_sql_parameters(sql: &str, params: &[String]) -> String {
    if params.is_empty() {
        return sql.to_owned();
    }
    let mut out = String::with_capacity(sql.len() + 64);
    let mut idx = 0usize;
    let mut in_single = false;
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            if in_single && i + 1 < chars.len() && chars[i + 1] == '\'' {
                out.push_str("''");
                i += 2;
                continue;
            }
            in_single = !in_single;
            out.push(c);
        } else if c == '?' && !in_single && idx < params.len() {
            out.push_str(&params[idx]);
            idx += 1;
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

pub fn format_sql_pretty(sql: &str, _dialect: SqlDialect) -> String {
    let mut s = sql.trim().to_owned();
    for kw in [
        " FROM ",
        " WHERE ",
        " LEFT JOIN ",
        " RIGHT JOIN ",
        " INNER JOIN ",
        " JOIN ",
        " GROUP BY ",
        " HAVING ",
        " ORDER BY ",
        " LIMIT ",
        " SET ",
        " VALUES ",
    ] {
        s = replace_ci_outside_quotes(&s, kw, &format!("\n{}", kw.trim_start()));
    }
    s = replace_ci_outside_quotes(&s, " AND ", "\n  AND ");
    s = replace_ci_outside_quotes(&s, " OR ", "\n   OR ");
    s
}

fn replace_ci_outside_quotes(input: &str, needle: &str, replacement: &str) -> String {
    let lower_needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len() + 16);
    let mut in_single = false;
    let mut i = 0usize;
    while i < input.len() {
        let ch = input[i..].chars().next().unwrap();
        if ch == '\'' {
            in_single = !in_single;
            out.push(ch);
            i += 1;
            continue;
        }
        if !in_single && i + needle.len() <= input.len() {
            if let Some(slice) = input.get(i..i + needle.len())
                && slice.to_ascii_lowercase() == lower_needle
            {
                out.push_str(replacement);
                i += needle.len();
                continue;
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_complex_params_with_commas_and_parens() {
        let log = "\
2026-12-04 11:00:00 DEBUG c.e.UserMapper.select - ==>  Preparing: SELECT * FROM sys_user WHERE id = ? AND note = ? AND deleted = ? AND score = ?
2026-12-04 11:00:00 DEBUG c.e.UserMapper.select - ==> Parameters: 99(Long), hello, world(v1)(String), false(Boolean), null
2026-12-04 11:00:00 DEBUG c.e.UserMapper.select - <==      Total: 1
";
        let res = convert_mybatis_logs(log, SqlDialect::MySql);
        assert_eq!(res.len(), 1);
        assert_eq!(
            res[0].executable_sql,
            "SELECT * FROM sys_user WHERE id = 99 AND note = 'hello, world(v1)' AND deleted = false AND score = NULL"
        );
        assert_eq!(res[0].total_rows, Some(1));
    }
}
