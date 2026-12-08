use crate::model::{DdlColumn, DdlTable, ForeignKeyRef, MyBatisConfig, SqlDialect};
use crate::text_util::{snake_to_camel, strip_bom};
use serde_yaml_ng::Value as YamlValue;

/// Parses all `CREATE TABLE` and `ALTER TABLE ... ADD [COLUMN]` statements in a `.sql` or pasted DDL text.
pub fn parse_ddl_tables(text: &str, path: Option<&str>, source: &str) -> Vec<DdlTable> {
    let (clean, _) = strip_bom(text);
    let dialect = detect_dialect_from_ddl(clean);
    let mut tables: Vec<DdlTable> = Vec::new();

    for stmt in split_sql_statements(clean) {
        let trimmed = strip_leading_sql_comments(stmt.trim());
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("CREATE TABLE") || upper.starts_with("CREATE TEMPORARY TABLE") {
            if let Some(tbl) = parse_create_table(trimmed, dialect, path, source) {
                tables.push(tbl);
            }
        } else if upper.starts_with("ALTER TABLE") {
            apply_alter_table(trimmed, &mut tables);
        }
    }

    tables
}

fn detect_dialect_from_ddl(sql: &str) -> SqlDialect {
    let upper = sql.to_ascii_uppercase();
    if upper.contains("AUTO_INCREMENT") || sql.contains('`') || upper.contains("ENGINE=") {
        SqlDialect::MySql
    } else if upper.contains("SERIAL") || upper.contains("BIGSERIAL") || upper.contains("::") {
        SqlDialect::PostgreSql
    } else if upper.contains("NVARCHAR2") || upper.contains("VARCHAR2") || upper.contains("NUMBER(") {
        SqlDialect::Oracle
    } else if upper.contains("IDENTITY(") || (sql.contains('[') && sql.contains(']')) {
        SqlDialect::SqlServer
    } else if upper.contains("AUTOINCREMENT") {
        SqlDialect::Sqlite
    } else {
        SqlDialect::MySql
    }
}

fn parse_create_table(
    stmt: &str,
    dialect: SqlDialect,
    path: Option<&str>,
    source: &str,
) -> Option<DdlTable> {
    let open_paren = stmt.find('(')?;
    let close_paren = find_matching_paren_sql(stmt, open_paren)?;
    let header = &stmt[..open_paren];
    let raw_name = extract_table_name_from_header(header)?;
    let (schema, name) = split_schema_and_name(&raw_name);
    let body = &stmt[open_paren + 1..close_paren];
    let tail = &stmt[close_paren + 1..];

    let table_comment = extract_comment_attr(tail).unwrap_or_default();
    let mut columns = Vec::new();
    let mut primary_keys = Vec::new();
    let mut foreign_keys = Vec::new();

    for item in split_top_level_commas_sql(body) {
        let line = strip_leading_sql_comments(item.trim());
        if line.is_empty() {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("PRIMARY KEY")
            || upper.starts_with("CONSTRAINT ") && upper.contains("PRIMARY KEY")
        {
            if let Some(cols) = extract_paren_ident_list(line) {
                primary_keys.extend(cols);
            }
            continue;
        }
        if upper.starts_with("FOREIGN KEY")
            || (upper.starts_with("CONSTRAINT ") && upper.contains("FOREIGN KEY"))
        {
            if let Some(fk) = parse_foreign_key_clause(line) {
                foreign_keys.push(fk);
            }
            continue;
        }
        if upper.starts_with("KEY ")
            || upper.starts_with("INDEX ")
            || upper.starts_with("UNIQUE ")
            || upper.starts_with("FULLTEXT ")
            || upper.starts_with("SPATIAL ")
            || upper.starts_with("CHECK ")
        {
            continue;
        }

        if let Some(col) = parse_column_def(line) {
            if col.is_pk && !primary_keys.iter().any(|p| p.eq_ignore_ascii_case(&col.name)) {
                primary_keys.push(col.name.clone());
            }
            columns.push(col);
        }
    }

    for col in &mut columns {
        if primary_keys.iter().any(|p| p.eq_ignore_ascii_case(&col.name)) {
            col.is_pk = true;
            col.nullable = false;
        }
    }

    Some(DdlTable {
        name,
        schema,
        source_id: None,
        catalog: None,
        dialect,
        comment: table_comment,
        source: source.to_owned(),
        path: path.map(|p| p.to_owned()),
        columns,
        primary_keys,
        foreign_keys,
    })
}

fn apply_alter_table(stmt: &str, tables: &mut Vec<DdlTable>) {
    let upper = stmt.to_ascii_uppercase();
    let Some(add_pos) = upper.find(" ADD ") else {
        return;
    };
    let Some(raw_tbl) = stmt.get("ALTER TABLE".len()..add_pos) else {
        return;
    };
    let raw_tbl = raw_tbl.trim();
    let (_, tbl_name) = split_schema_and_name(&unquote_ident(raw_tbl));
    let Some(table) = tables
        .iter_mut()
        .find(|t| t.name.eq_ignore_ascii_case(&tbl_name))
    else {
        return;
    };
    let mut rest = stmt[add_pos + 5..].trim();
    if rest.to_ascii_uppercase().starts_with("COLUMN ") {
        rest = rest[7..].trim();
    }
    if let Some(col) = parse_column_def(rest) {
        if !table
            .columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&col.name))
        {
            table.columns.push(col);
        }
    }
}

fn parse_column_def(line: &str) -> Option<DdlColumn> {
    let (col_name, after_name) = read_sql_ident(line)?;
    let rest = after_name.trim();
    if rest.is_empty() {
        return None;
    }
    let (sql_type, length, scale, after_type) = read_sql_type(rest)?;
    let upper_tail = after_type.to_ascii_uppercase();
    let is_pk = upper_tail.contains("PRIMARY KEY");
    let auto_increment = upper_tail.contains("AUTO_INCREMENT")
        || upper_tail.contains("AUTOINCREMENT")
        || upper_tail.contains("IDENTITY")
        || upper_tail.contains("GENERATED ALWAYS AS IDENTITY")
        || upper_tail.contains("GENERATED BY DEFAULT AS IDENTITY")
        || upper_tail.contains("NEXTVAL(")
        || sql_type.eq_ignore_ascii_case("SERIAL")
        || sql_type.eq_ignore_ascii_case("SMALLSERIAL")
        || sql_type.eq_ignore_ascii_case("BIGSERIAL");
    let nullable = !is_pk && !upper_tail.contains("NOT NULL");
    let default_value = extract_default_attr(after_type);
    let comment = extract_comment_attr(after_type).unwrap_or_default();
    let java_type = sql_type_to_java(&sql_type, length, scale);
    let java_field = snake_to_camel(&col_name);

    Some(DdlColumn {
        name: col_name,
        sql_type,
        length,
        scale,
        nullable,
        is_pk,
        auto_increment,
        default_value,
        comment,
        java_type,
        java_field,
    })
}

pub fn parse_sql_type_str(raw: &str) -> (String, Option<u32>, Option<u32>) {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let normalized = if let Some(rest) = lower.strip_prefix("character varying") {
        format!("varchar{rest}")
    } else if let Some(rest) = lower.strip_prefix("double precision") {
        format!("double{rest}")
    } else if let Some(rest) = lower.strip_prefix("timestamp with time zone") {
        format!("timestamptz{rest}")
    } else if let Some(rest) = lower.strip_prefix("timestamp without time zone") {
        format!("timestamp{rest}")
    } else if let Some(rest) = lower.strip_prefix("time without time zone") {
        format!("time{rest}")
    } else {
        trimmed.to_owned()
    };
    if let Some((ty, len, scale, _)) = read_sql_type(&normalized) {
        (ty, len, scale)
    } else if trimmed.is_empty() {
        ("VARCHAR".into(), None, None)
    } else {
        (trimmed.to_owned(), None, None)
    }
}

pub fn sql_type_to_java(sql_type: &str, length: Option<u32>, _scale: Option<u32>) -> String {
    let t = sql_type.to_ascii_lowercase();
    match t.as_str() {
        "bigint" | "int8" | "bigserial" => "Long".into(),
        "int" | "integer" | "int4" | "mediumint" | "smallint" | "int2" | "serial"
        | "smallserial" => {
            "Integer".into()
        }
        "tinyint" => {
            if length == Some(1) {
                "Boolean".into()
            } else {
                "Integer".into()
            }
        }
        "bit" | "bool" | "boolean" => "Boolean".into(),
        "decimal" | "numeric" | "number" => "BigDecimal".into(),
        "float" | "real" | "float4" => "Float".into(),
        "double" | "float8" => "Double".into(),
        "date" => "LocalDate".into(),
        "time" => "LocalTime".into(),
        "datetime" | "timestamp" | "timestamptz" | "datetime2" => "LocalDateTime".into(),
        "blob" | "bytea" | "binary" | "varbinary" | "longblob" => "byte[]".into(),
        _ => "String".into(),
    }
}

pub fn java_type_to_sql(java_type: &str, dialect: SqlDialect) -> String {
    let simple = java_type.rsplit('.').next().unwrap_or(java_type).trim();
    match simple {
        "Long" | "long" | "BigInteger" => match dialect {
            SqlDialect::Oracle => "NUMBER(19)".into(),
            _ => "BIGINT".into(),
        },
        "Integer" | "int" | "Short" | "short" | "Byte" | "byte" => match dialect {
            SqlDialect::Oracle => "NUMBER(10)".into(),
            _ => "INT".into(),
        },
        "Boolean" | "boolean" => match dialect {
            SqlDialect::MySql => "TINYINT(1)".into(),
            SqlDialect::PostgreSql => "BOOLEAN".into(),
            SqlDialect::SqlServer => "BIT".into(),
            SqlDialect::Oracle => "NUMBER(1)".into(),
            _ => "INTEGER".into(),
        },
        "BigDecimal" => match dialect {
            SqlDialect::Oracle => "NUMBER(18, 4)".into(),
            _ => "DECIMAL(18, 4)".into(),
        },
        "Double" | "double" => "DOUBLE".into(),
        "Float" | "float" => "FLOAT".into(),
        "LocalDate" => "DATE".into(),
        "LocalTime" => "TIME".into(),
        "LocalDateTime" | "Date" | "Timestamp" | "Instant" => match dialect {
            SqlDialect::PostgreSql => "TIMESTAMP".into(),
            SqlDialect::SqlServer => "DATETIME2".into(),
            _ => "DATETIME".into(),
        },
        "byte[]" => match dialect {
            SqlDialect::PostgreSql => "BYTEA".into(),
            _ => "BLOB".into(),
        },
        _ => match dialect {
            SqlDialect::Oracle => "VARCHAR2(255)".into(),
            SqlDialect::SqlServer => "NVARCHAR(255)".into(),
            _ => "VARCHAR(255)".into(),
        },
    }
}

fn split_properties_kv(line: &str) -> Option<(&str, &str)> {
    let eq_pos = line.find('=');
    let colon_pos = line.find(':');
    let sep = match (eq_pos, colon_pos) {
        (Some(e), Some(c)) => e.min(c),
        (Some(e), None) => e,
        (None, Some(c)) => c,
        (None, None) => return None,
    };
    Some((&line[..sep], &line[sep + 1..]))
}

/// Extracts `mybatis.*`, `mybatis-plus.*`, and `spring.datasource.*` from application.yml/.yaml/.properties.
pub fn parse_spring_mybatis_config(path: &str, text: &str) -> Option<MyBatisConfig> {
    let (clean, _) = strip_bom(text);
    let lower_path = path.to_ascii_lowercase();
    let mut cfg = MyBatisConfig::default();
    let mut found = false;

    if lower_path.ends_with(".properties") {
        for line in clean.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') || t.starts_with('!') {
                continue;
            }
            if let Some((k, v)) = split_properties_kv(t) {
                found |= apply_config_kv(k.trim(), v.trim(), &mut cfg);
            }
        }
    } else if lower_path.ends_with(".yml") || lower_path.ends_with(".yaml") {
        if let Ok(doc) = serde_yaml_ng::from_str::<YamlValue>(clean) {
            flatten_yaml("", &doc, &mut |k, v| {
                found |= apply_config_kv(k, v, &mut cfg);
            });
        }
    }

    found.then_some(cfg)
}

fn apply_config_kv(key: &str, val: &str, cfg: &mut MyBatisConfig) -> bool {
    let k = key.to_ascii_lowercase();
    match k.as_str() {
        "mybatis.mapper-locations"
        | "mybatis.mapperlocations"
        | "mybatis-plus.mapper-locations"
        | "mybatis-plus.mapperlocations" => {
            for item in val.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                cfg.mapper_locations.push(item.to_owned());
            }
            true
        }
        "mybatis.type-aliases-package"
        | "mybatis.typealiasespackage"
        | "mybatis-plus.type-aliases-package"
        | "mybatis-plus.typealiasespackage" => {
            for item in val.split([',', ';']).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                cfg.type_aliases_packages.push(item.to_owned());
            }
            true
        }
        "mybatis.configuration.map-underscore-to-camel-case"
        | "mybatis-plus.configuration.map-underscore-to-camel-case" => {
            cfg.map_underscore_to_camel_case = Some(val.eq_ignore_ascii_case("true"));
            true
        }
        "spring.datasource.url" | "spring.datasource.jdbc-url" => {
            cfg.datasource_url = Some(val.to_owned());
            true
        }
        "spring.datasource.username" => {
            cfg.datasource_user = Some(val.to_owned());
            true
        }
        "spring.datasource.password" => {
            cfg.datasource_password = Some(val.to_owned());
            true
        }
        "spring.datasource.driver-class-name" => {
            cfg.datasource_driver = Some(val.to_owned());
            true
        }
        _ => false,
    }
}

fn flatten_yaml(prefix: &str, val: &YamlValue, cb: &mut impl FnMut(&str, &str)) {
    match val {
        YamlValue::Mapping(map) => {
            for (k, v) in map {
                if let Some(ks) = k.as_str() {
                    let next = if prefix.is_empty() {
                        ks.to_owned()
                    } else {
                        format!("{prefix}.{ks}")
                    };
                    flatten_yaml(&next, v, cb);
                }
            }
        }
        YamlValue::Sequence(seq) => {
            let items: Vec<String> = seq
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_owned()))
                .collect();
            if !items.is_empty() {
                cb(prefix, &items.join(","));
            }
        }
        YamlValue::String(s) => cb(prefix, s),
        YamlValue::Bool(b) => cb(prefix, if *b { "true" } else { "false" }),
        YamlValue::Number(n) => cb(prefix, &n.to_string()),
        _ => {}
    }
}

fn split_sql_statements(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' && !in_double {
            in_single = !in_single;
            current.push(c);
        } else if c == '"' && !in_single {
            in_double = !in_double;
            current.push(c);
        } else if c == ';' && !in_single && !in_double {
            if !current.trim().is_empty() {
                out.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        } else {
            current.push(c);
        }
        i += 1;
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn strip_leading_sql_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if s.starts_with("--") || s.starts_with('#') {
            if let Some(nl) = s.find('\n') {
                s = &s[nl + 1..];
                continue;
            }
            return "";
        }
        if s.starts_with("/*") {
            if let Some(end) = s[2..].find("*/") {
                s = &s[2 + end + 2..];
                continue;
            }
            return "";
        }
        return s;
    }
}

fn extract_table_name_from_header(header: &str) -> Option<String> {
    let tokens: Vec<&str> = header.split_whitespace().collect();
    let mut i = 0usize;
    while i < tokens.len() {
        if tokens[i].eq_ignore_ascii_case("TABLE") {
            i += 1;
            if i + 2 < tokens.len()
                && tokens[i].eq_ignore_ascii_case("IF")
                && tokens[i + 1].eq_ignore_ascii_case("NOT")
                && tokens[i + 2].eq_ignore_ascii_case("EXISTS")
            {
                i += 3;
            }
            return tokens.get(i).map(|t| unquote_ident(t));
        }
        i += 1;
    }
    None
}

fn split_schema_and_name(raw: &str) -> (Option<String>, String) {
    if let Some((s, n)) = raw.split_once('.') {
        (Some(unquote_ident(s)), unquote_ident(n))
    } else {
        (None, unquote_ident(raw))
    }
}

fn unquote_ident(s: &str) -> String {
    s.trim()
        .trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'))
        .to_owned()
}

fn read_sql_ident(line: &str) -> Option<(String, &str)> {
    let t = line.trim_start();
    let first = t.chars().next()?;
    if matches!(first, '`' | '"' | '[') {
        let close = if first == '[' { ']' } else { first };
        let rest = &t[first.len_utf8()..];
        let end = rest.find(close)?;
        return Some((rest[..end].to_owned(), &rest[end + close.len_utf8()..]));
    }
    let mut end = 0usize;
    for (i, ch) in t.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            end = i + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        None
    } else {
        Some((t[..end].to_owned(), &t[end..]))
    }
}

fn read_sql_type(rest: &str) -> Option<(String, Option<u32>, Option<u32>, &str)> {
    let t = rest.trim_start();
    let mut end = 0usize;
    for (i, ch) in t.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            end = i + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let type_name = t[..end].to_owned();
    let mut after = t[end..].trim_start();
    let mut length = None;
    let mut scale = None;
    if after.starts_with('(')
        && let Some(close) = after.find(')')
    {
        let inner = &after[1..close];
        let mut parts = inner.split(',').map(|s| s.trim().parse::<u32>().ok());
        length = parts.next().flatten();
        scale = parts.next().flatten();
        after = &after[close + 1..];
    }
    Some((type_name, length, scale, after))
}

fn extract_comment_attr(tail: &str) -> Option<String> {
    let upper = tail.to_ascii_uppercase();
    let idx = upper.find("COMMENT")?;
    let after = tail[idx + 7..].trim_start();
    let after = after.strip_prefix('=').unwrap_or(after).trim_start();
    read_single_quoted(after)
}

fn extract_default_attr(tail: &str) -> Option<String> {
    let upper = tail.to_ascii_uppercase();
    let idx = upper.find("DEFAULT")?;
    let after = tail[idx + 7..].trim_start();
    if after.starts_with('\'') {
        read_single_quoted(after)
    } else {
        after.split_whitespace().next().map(|s| s.to_owned())
    }
}

fn read_single_quoted(s: &str) -> Option<String> {
    let rest = s.strip_prefix('\'')?;
    let mut out = String::new();
    let chars: Vec<char> = rest.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '\'' {
            if i + 1 < chars.len() && chars[i + 1] == '\'' {
                out.push('\'');
                i += 2;
                continue;
            }
            return Some(out);
        }
        if chars[i] == '\\' && i + 1 < chars.len() {
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    None
}

fn extract_paren_ident_list(line: &str) -> Option<Vec<String>> {
    let open = line.find('(')?;
    let close = line[open + 1..].find(')')?;
    let cols = line[open + 1..open + 1 + close]
        .split(',')
        .map(unquote_ident)
        .filter(|s| !s.is_empty())
        .collect();
    Some(cols)
}

fn parse_foreign_key_clause(line: &str) -> Option<ForeignKeyRef> {
    let upper = line.to_ascii_uppercase();
    let fk_pos = upper.find("FOREIGN KEY")?;
    let cols = extract_paren_ident_list(&line[fk_pos..])?;
    let col = cols.into_iter().next()?;
    let ref_pos = upper.find("REFERENCES")?;
    let after_ref = line[ref_pos + "REFERENCES".len()..].trim_start();
    let (ref_table, after_tbl) = read_sql_ident(after_ref)?;
    let ref_cols = extract_paren_ident_list(after_tbl)?;
    let ref_column = ref_cols.into_iter().next()?;
    Some(ForeignKeyRef {
        column: col,
        ref_table,
        ref_column,
    })
}

fn find_matching_paren_sql(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_quote = false;
    for (i, ch) in s[open..].char_indices() {
        if ch == '\'' {
            in_quote = !in_quote;
        } else if !in_quote {
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
        }
    }
    None
}

fn split_top_level_commas_sql(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut in_single = false;
    let mut start = 0usize;
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut idx = 0usize;
    while idx < chars.len() {
        let (byte_i, ch) = chars[idx];
        if ch == '\'' {
            if in_single && idx + 1 < chars.len() && chars[idx + 1].1 == '\'' {
                idx += 2;
                continue;
            }
            in_single = !in_single;
        } else if !in_single {
            match ch {
                '(' => depth += 1,
                ')' => depth = (depth - 1).max(0),
                ',' if depth == 0 => {
                    out.push(&s[start..byte_i]);
                    start = byte_i + 1;
                }
                _ => {}
            }
        }
        idx += 1;
    }
    if start <= s.len() {
        out.push(&s[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mysql_create_table_and_alter_table() {
        let sql = r#"
CREATE TABLE `sys_user` (
  `id` bigint NOT NULL AUTO_INCREMENT COMMENT 'Primary Key',
  `user_name` varchar(64) NOT NULL COMMENT 'Login Name',
  `amount` decimal(12, 2) DEFAULT 0.00 COMMENT 'Balance',
  `deleted` tinyint(1) DEFAULT 0,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB COMMENT='System Users';
ALTER TABLE `sys_user` ADD COLUMN `email` varchar(128) COMMENT 'Email';
"#;
        let tables = parse_ddl_tables(sql, Some("/p/schema.sql"), "project-sql");
        assert_eq!(tables.len(), 1);
        let t = &tables[0];
        assert_eq!(t.name, "sys_user");
        assert_eq!(t.comment, "System Users");
        assert_eq!(t.columns.len(), 5);
        assert!(t.columns[0].is_pk);
        assert_eq!(t.columns[1].java_field, "userName");
        assert_eq!(t.columns[2].java_type, "BigDecimal");
        assert_eq!(t.columns[3].java_type, "Boolean");
        assert_eq!(t.columns[4].name, "email");
    }
}
