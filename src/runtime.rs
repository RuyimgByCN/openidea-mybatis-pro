use crate::index::call_budget_low;
use crate::model::{DdlColumn, DdlTable, ForeignKeyRef, MyBatisConfig, SqlDialect};

pub const DB_SYNC_CALL_BUDGET_MARGIN_MS: u32 = 300;
use crate::parser_ddl::{parse_sql_type_str, sql_type_to_java};
use crate::text_util::snake_to_camel;
use openidea_plugin::{
    ConnectedDataSource, DatabaseQueryResult, DatabaseTableRef, DatabaseTableSchema,
    DatabaseTableSummary, Error, NotificationLevel, PluginDataSource, Position, Project, host,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedSourceDto {
    pub source_id: String,
    pub name: String,
    pub driver: String,
    pub database: Option<String>,
}

impl From<ConnectedDataSource> for ConnectedSourceDto {
    fn from(s: ConnectedDataSource) -> Self {
        Self {
            source_id: s.source_id,
            name: s.name,
            driver: s.driver,
            database: s.database,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseTableSummaryDto {
    pub name: String,
    pub kind: String,
    pub comment: Option<String>,
}

impl From<DatabaseTableSummary> for DatabaseTableSummaryDto {
    fn from(t: DatabaseTableSummary) -> Self {
        Self {
            name: t.name,
            kind: t.kind,
            comment: t.comment,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseQueryColumnDto {
    pub name: String,
    pub type_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseQueryResultDto {
    pub columns: Vec<DatabaseQueryColumnDto>,
    pub rows: Vec<Vec<Option<String>>>,
    pub affected: Option<u64>,
    pub has_more: bool,
    pub elapsed_ms: u64,
}

impl From<DatabaseQueryResult> for DatabaseQueryResultDto {
    fn from(r: DatabaseQueryResult) -> Self {
        Self {
            columns: r
                .columns
                .into_iter()
                .map(|c| DatabaseQueryColumnDto {
                    name: c.name,
                    type_name: c.type_name,
                })
                .collect(),
            rows: r.rows,
            affected: r.affected,
            has_more: r.has_more,
            elapsed_ms: r.elapsed_ms,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbSyncReport {
    pub sources_scanned: usize,
    pub schemas_scanned: usize,
    pub tables: Vec<DdlTable>,
    pub truncated: bool,
}

pub fn driver_to_sql_dialect(driver: &str) -> SqlDialect {
    match driver.trim().to_ascii_lowercase().as_str() {
        "postgres" | "postgresql" => SqlDialect::PostgreSql,
        "oracle" => SqlDialect::Oracle,
        "sqlserver" | "mssql" => SqlDialect::SqlServer,
        "sqlite" => SqlDialect::Sqlite,
        _ => SqlDialect::MySql,
    }
}

fn is_system_schema(schema: &str) -> bool {
    matches!(
        schema.trim().to_ascii_lowercase().as_str(),
        "information_schema"
            | "pg_catalog"
            | "pg_toast"
            | "mysql"
            | "performance_schema"
            | "sys"
    )
}

pub fn table_schema_to_ddl_table(
    table_name: &str,
    schema_name: Option<&str>,
    driver: &str,
    source_label: &str,
    schema: &DatabaseTableSchema,
) -> DdlTable {
    let dialect = driver_to_sql_dialect(driver);
    let mut columns = Vec::with_capacity(schema.columns.len());
    let mut primary_keys = Vec::new();

    for col in &schema.columns {
        let (sql_type, length, scale) = parse_sql_type_str(&col.data_type);
        let java_type = sql_type_to_java(&sql_type, length, scale);
        let java_field = snake_to_camel(&col.name);
        if col.primary_key {
            primary_keys.push(col.name.clone());
        }
        let default_low = col
            .default_value
            .as_deref()
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let dtype_low = col.data_type.to_ascii_lowercase();
        let auto_increment = col.primary_key
            && (dtype_low.contains("serial")
                || dtype_low.contains("identity")
                || dtype_low.contains("autoincrement")
                || default_low.contains("nextval("));
        columns.push(DdlColumn {
            name: col.name.clone(),
            sql_type,
            length,
            scale,
            nullable: col.nullable && !col.primary_key,
            is_pk: col.primary_key,
            auto_increment,
            default_value: col.default_value.clone(),
            comment: col.comment.clone().unwrap_or_default(),
            java_type,
            java_field,
        });
    }

    let foreign_keys = schema
        .foreign_keys
        .iter()
        .filter_map(|fk| {
            let column = fk.columns.first()?.clone();
            let ref_column = fk.referenced_columns.first()?.clone();
            Some(ForeignKeyRef {
                column,
                ref_table: fk.referenced_table.clone(),
                ref_column,
            })
        })
        .collect();

    let source_id = (!source_label.trim().is_empty()).then(|| source_label.trim().to_owned());

    DdlTable {
        name: table_name.to_owned(),
        schema: schema_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        source_id,
        catalog: None,
        dialect,
        comment: schema.comment.clone().unwrap_or_default(),
        source: format!("live-db:{source_label}"),
        path: None,
        columns,
        primary_keys,
        foreign_keys,
    }
}

pub fn list_connected_sources(project: &Project) -> Result<Vec<ConnectedSourceDto>, Error> {
    let list = project.connected_data_sources()?;
    Ok(list.into_iter().map(Into::into).collect())
}

pub fn list_database_schemas(project: &Project, source_id: &str) -> Result<Vec<String>, Error> {
    project.database_schemas(source_id)
}

pub fn list_database_tables(
    project: &Project,
    source_id: &str,
    schema: &str,
) -> Result<Vec<DatabaseTableSummaryDto>, Error> {
    let list = project.database_tables(source_id, schema)?;
    Ok(list.into_iter().map(Into::into).collect())
}

pub fn inspect_database_table(
    project: &Project,
    table_ref: &DatabaseTableRef,
    driver: &str,
    source_label: &str,
) -> Result<DdlTable, Error> {
    let schema = project.database_table_schema(table_ref)?;
    let schema_name = if table_ref.schema.trim().is_empty() {
        None
    } else {
        Some(table_ref.schema.as_str())
    };
    let mut ddl = table_schema_to_ddl_table(
        &table_ref.table,
        schema_name,
        driver,
        source_label,
        &schema,
    );
    ddl.source_id = Some(table_ref.source_id.clone());
    ddl.catalog = table_ref.catalog.clone().filter(|c| !c.trim().is_empty());
    Ok(ddl)
}

/// Opens the IDE's native Query Console for `source_id` (API 1.21 `database.schema`).
pub fn open_database_console(
    project: &Project,
    source_id: &str,
    sql: Option<&str>,
    schema: Option<&str>,
) -> Result<(), Error> {
    project.database_open_console(source_id, sql, schema)
}

/// Opens the IDE's native table data viewer for `table_ref` (API 1.21 `database.query`).
pub fn open_database_table_data(
    project: &Project,
    table_ref: &DatabaseTableRef,
) -> Result<(), Error> {
    project.database_open_table_data(table_ref)
}

/// Queries read-only LSP hover Markdown at `(path, at)` (`code.semantics`, API 1.21).
/// Degrades gracefully to `None` if capability is denied or no language server responds.
pub fn query_semantic_hover(project: &Project, path: &str, at: Position) -> Option<String> {
    project
        .lsp_hover_info(path, at)
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Resolves the type/definition target (`path` or `jdt://` URI) and collects field/property symbols
/// (`code.semantics`, API 1.21). Degrades gracefully to `None` when denied or unavailable.
pub fn query_semantic_type_fields(
    project: &Project,
    path: &str,
    at: Position,
) -> Option<(String, Vec<String>)> {
    let target = project
        .lsp_type_definition(path, at)
        .ok()
        .and_then(|locs| locs.into_iter().next())
        .or_else(|| {
            project
                .lsp_definition(path, at)
                .ok()
                .and_then(|locs| locs.into_iter().next())
        })?;

    let syms = project.lsp_document_symbols(&target.path).ok()?;
    let mut fields = Vec::new();
    for sym in &syms {
        let kind_low = sym.kind.to_ascii_lowercase();
        if matches!(
            kind_low.as_str(),
            "field" | "property" | "enummember" | "constant" | "variable"
        ) && !sym.name.is_empty()
            && !fields.contains(&sym.name)
        {
            fields.push(sym.name.clone());
            if fields.len() >= 24 {
                break;
            }
        }
    }
    if fields.is_empty() {
        for sym in &syms {
            if !sym.name.is_empty() && !fields.contains(&sym.name) {
                fields.push(sym.name.clone());
                if fields.len() >= 16 {
                    break;
                }
            }
        }
    }
    if fields.is_empty() {
        None
    } else {
        Some((target.path, fields))
    }
}

/// Combines semantic LSP hover + type symbol inspection into an optional Markdown section.
pub fn resolve_semantic_type_summary(project: &Project, path: &str, at: Position) -> Option<String> {
    let hover = query_semantic_hover(project, path, at);
    let type_info = query_semantic_type_fields(project, path, at);
    if hover.is_none() && type_info.is_none() {
        return None;
    }
    let mut parts = Vec::new();
    if let Some(h) = hover {
        parts.push(h);
    }
    if let Some((target_path, fields)) = type_info {
        let field_list = fields
            .into_iter()
            .map(|f| format!("`{f}`"))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("**Semantic Target:** `{target_path}`\n**Members:** {field_list}"));
    }
    Some(parts.join("\n\n"))
}

pub fn sync_connected_database_schemas(
    project: &Project,
    source_id_filter: Option<&str>,
    schema_filter: Option<&str>,
    table_names_filter: Option<&[String]>,
    max_tables: usize,
) -> Result<DbSyncReport, Error> {
    let cap = max_tables.clamp(1, 200);
    let sources = project.connected_data_sources()?;
    let target_sources: Vec<_> = if let Some(sid) = source_id_filter.filter(|s| !s.trim().is_empty())
    {
        sources.into_iter().filter(|s| s.source_id == sid).collect()
    } else {
        sources
    };

    if target_sources.is_empty() {
        return Ok(DbSyncReport::default());
    }

    let name_filter_set: Option<BTreeSet<String>> = table_names_filter
        .filter(|arr| !arr.is_empty())
        .map(|arr| arr.iter().map(|n| n.trim().to_ascii_lowercase()).collect());

    let task = host::begin_task("Syncing live database schemas", true);
    let mut report = DbSyncReport::default();

    'sources: for src in &target_sources {
        if task.is_cancelled() || report.tables.len() >= cap {
            if report.tables.len() >= cap {
                report.truncated = true;
            }
            break;
        }
        if call_budget_low(DB_SYNC_CALL_BUDGET_MARGIN_MS) {
            report.truncated = true;
            break;
        }
        report.sources_scanned += 1;
        task.report(
            report.tables.len() as u32,
            Some(cap as u32),
            Some(&format!("Scanning source {}", src.name)),
        );

        let schemas: Vec<String> = if let Some(sf) = schema_filter.filter(|s| !s.trim().is_empty())
        {
            vec![sf.to_owned()]
        } else {
            let discovered = project.database_schemas(&src.source_id)?;
            if discovered.is_empty() {
                vec![String::new()]
            } else {
                let filtered: Vec<String> = discovered
                    .into_iter()
                    .filter(|s| !is_system_schema(s))
                    .collect();
                if filtered.is_empty() {
                    vec![String::new()]
                } else {
                    filtered
                }
            }
        };

        for schema_name in schemas {
            if task.is_cancelled() || report.tables.len() >= cap {
                if report.tables.len() >= cap {
                    report.truncated = true;
                }
                break 'sources;
            }
            if call_budget_low(DB_SYNC_CALL_BUDGET_MARGIN_MS) {
                report.truncated = true;
                break 'sources;
            }
            let summaries = match project.database_tables(&src.source_id, &schema_name) {
                Ok(v) => v,
                Err(_) if schema_name.is_empty() => {
                    match project.database_tables(&src.source_id, "main") {
                        Ok(v) => v,
                        Err(_) => continue,
                    }
                }
                Err(_) => continue,
            };
            report.schemas_scanned += 1;

            for summary in summaries {
                if task.is_cancelled() {
                    break 'sources;
                }
                if call_budget_low(DB_SYNC_CALL_BUDGET_MARGIN_MS) {
                    report.truncated = true;
                    break 'sources;
                }
                if report.tables.len() >= cap {
                    report.truncated = true;
                    break 'sources;
                }
                if !summary.kind.is_empty()
                    && !matches!(
                        summary.kind.as_str(),
                        "table" | "view" | "materializedView" | "TABLE" | "VIEW"
                    )
                {
                    continue;
                }
                if let Some(filter) = &name_filter_set
                    && !filter.contains(&summary.name.to_ascii_lowercase())
                {
                    continue;
                }
                let tbl_ref = DatabaseTableRef {
                    source_id: src.source_id.clone(),
                    catalog: src.database.clone(),
                    schema: schema_name.clone(),
                    table: summary.name.clone(),
                };
                if let Ok(mut ddl) =
                    inspect_database_table(project, &tbl_ref, &src.driver, &src.source_id)
                {
                    if ddl.comment.is_empty()
                        && let Some(c) = &summary.comment
                    {
                        ddl.comment = c.clone();
                    }
                    report.tables.push(ddl);
                }
                if report.tables.len() % 5 == 0 {
                    task.report(
                        report.tables.len() as u32,
                        Some(cap as u32),
                        Some(&format!("Synced {} tables", report.tables.len())),
                    );
                }
            }
        }
    }

    drop(task);
    Ok(report)
}

pub fn build_explain_sql(sql: &str, driver: &str) -> String {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"EXPLAIN") {
        return trimmed.to_owned();
    }
    match driver.trim().to_ascii_lowercase().as_str() {
        "sqlite" => format!("EXPLAIN QUERY PLAN {trimmed}"),
        "oracle" => format!("EXPLAIN PLAN FOR {trimmed}"),
        _ => format!("EXPLAIN {trimmed}"),
    }
}

/// MySQL SQLSTATE for "no default database selected".
const SQLSTATE_NO_DB_SELECTED: &str = "3D000";
/// Upper bound on how many schema names are embedded verbatim in the no-database hint.
const MAX_SCHEMAS_IN_HINT: usize = 15;

/// A per-database target (`<id>:<database>`) has no pooled connection yet — the host keeps
/// connection pools per target and only the Database tool window (or a native console) opens one.
pub fn is_unconnected_target_error(raw: &str) -> bool {
    raw.contains("Connect the data source in the Database tool window first")
}

pub fn execute_database_sql(
    project: &Project,
    source_id: &str,
    sql: &str,
    max_rows: Option<u32>,
) -> Result<DatabaseQueryResultDto, Error> {
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return Err(Error::Invalid("SQL statement cannot be empty".into()));
    }
    let limit = max_rows.unwrap_or(100).clamp(1, 1000);
    project
        .database_execute_query(source_id, trimmed, Some(limit))
        .map(Into::into)
        .map_err(|e| enrich_no_database_error(project, source_id, e))
}

/// Rewrites `[3D000] No database selected` failures into an actionable error when the target
/// data source has no default database configured, listing the schemas the user can qualify
/// table names with. Any other failure — or a source that does have a default database —
/// passes through untouched.
fn enrich_no_database_error(project: &Project, source_id: &str, err: Error) -> Error {
    let raw = err.to_string();
    if !is_no_database_error(&raw) {
        return err;
    }
    // A per-database target (`<id>:<database>`) is not the bare source id the data-source
    // registry knows — strip the database suffix before looking up source metadata.
    let bare_source = source_id
        .rsplit_once(':')
        .map(|(id, _)| id)
        .unwrap_or(source_id);
    let has_no_default_db = project
        .connected_data_sources()
        .ok()
        .and_then(|list| {
            list.into_iter()
                .find(|s| s.source_id == bare_source || s.source_id == source_id)
        })
        .map(|s| s.database.as_deref().map(str::trim).unwrap_or("").is_empty())
        .unwrap_or(false);
    if !has_no_default_db {
        return err;
    }
    let schemas = project
        .database_schemas(bare_source)
        .or_else(|_| project.database_schemas(source_id))
        .unwrap_or_default();
    Error::Invalid(build_no_database_message(&raw, &schemas))
}

/// Matches the MySQL "no default database selected" failure by standalone SQLSTATE token or
/// case-insensitive message text (avoiding substring false positives like `t_3D000`).
fn is_no_database_error(raw: &str) -> bool {
    if raw.to_ascii_lowercase().contains("no database selected") {
        return true;
    }
    contains_sqlstate_token(raw, SQLSTATE_NO_DB_SELECTED)
}

fn contains_sqlstate_token(raw: &str, code: &str) -> bool {
    let raw_bytes = raw.as_bytes();
    let code_bytes = code.as_bytes();
    if raw_bytes.len() < code_bytes.len() {
        return false;
    }
    for i in 0..=raw_bytes.len() - code_bytes.len() {
        if raw_bytes[i..i + code_bytes.len()].eq_ignore_ascii_case(code_bytes) {
            let prev_ok = i == 0
                || !(raw_bytes[i - 1].is_ascii_alphanumeric() || raw_bytes[i - 1] == b'_');
            let end = i + code_bytes.len();
            let next_ok = end == raw_bytes.len()
                || !(raw_bytes[end].is_ascii_alphanumeric() || raw_bytes[end] == b'_');
            if prev_ok && next_ok {
                return true;
            }
        }
    }
    false
}

/// Builds the actionable message shown when execution fails because the session has no default
/// database: keeps the original error, explains why, and lists schemas to qualify tables with.
fn build_no_database_message(raw: &str, schemas: &[String]) -> String {
    format!(
        "{raw}\nThis data source has no default database configured, so unqualified table names cannot be resolved. \
Fix either way: (1) set a default database on this data source in OpenIDEA Database tool window; \
(2) qualify table names with the schema, e.g. `mydb.sys_user`. Available schemas: {}",
        format_no_database_hint(schemas)
    )
}

/// Formats the schema list for the no-database hint: user schemas first (system schemas are
/// skipped unless nothing else exists), capped at [`MAX_SCHEMAS_IN_HINT`] entries.
fn format_no_database_hint(schemas: &[String]) -> String {
    let non_empty: Vec<&str> = schemas
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if non_empty.is_empty() {
        return "(schema list unavailable — connect the data source first)".into();
    }
    let user_schemas: Vec<&str> = non_empty
        .iter()
        .copied()
        .filter(|s| !is_system_schema(s))
        .collect();
    let shown: Vec<&str> = if user_schemas.is_empty() {
        non_empty
    } else {
        user_schemas
    };
    if shown.len() <= MAX_SCHEMAS_IN_HINT {
        shown.join(", ")
    } else {
        format!(
            "{}, … ({} more)",
            shown[..MAX_SCHEMAS_IN_HINT].join(", "),
            shown.len() - MAX_SCHEMAS_IN_HINT
        )
    }
}

pub fn sync_datasource_to_openidea(project: &Project, cfg: &MyBatisConfig) -> Result<String, openidea_plugin::Error> {
    let url = cfg
        .datasource_url
        .as_deref()
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| {
            openidea_plugin::Error::Invalid(
                "No spring.datasource.url found in application.yml/.properties".into(),
            )
        })?;
    let (driver, host_opt, port_opt, db_opt) = parse_jdbc_url(url);
    let ds_id = "mybatis-primary";
    let ds = PluginDataSource {
        id: ds_id.into(),
        name: "MyBatis Datasource".into(),
        driver: driver.into(),
        host: host_opt,
        port: port_opt,
        database: db_opt,
        user: cfg.datasource_user.clone(),
        url: None,
        options: Vec::new(),
    };
    project.upsert_data_source(&ds)?;
    if let Some(pw) = &cfg.datasource_password
        && !pw.is_empty()
    {
        let _ = project.set_data_source_credential(ds_id, pw);
    }
    project.connect_data_source(ds_id)?;
    host::notify(
        NotificationLevel::Info,
        "MyBatisCodeHelperPro",
        "Synced datasource to OpenIDEA Database tool window.",
    );
    Ok(ds_id.into())
}

fn split_host_port(host_port: &str) -> (Option<String>, Option<u16>) {
    let trimmed = host_port.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if trimmed.starts_with('[') {
        if let Some((h, p)) = trimmed.rsplit_once("]:") {
            return (Some(format!("{h}]")), p.parse::<u16>().ok());
        }
        return (Some(trimmed.to_owned()), None);
    }
    if let Some((h, p)) = trimmed.split_once(':') {
        let clean_h = h.trim();
        return (
            (!clean_h.is_empty()).then(|| clean_h.to_owned()),
            p.trim().parse::<u16>().ok(),
        );
    }
    (Some(trimmed.to_owned()), None)
}

fn extract_semicolon_db(tail: &str) -> Option<String> {
    for part in tail.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            let kl = k.trim().to_ascii_lowercase();
            if matches!(kl.as_str(), "databasename" | "database" | "db") {
                let clean = v.trim();
                if !clean.is_empty() {
                    return Some(clean.to_owned());
                }
            }
        }
    }
    None
}

pub(crate) fn parse_jdbc_url(
    url: &str,
) -> (&'static str, Option<String>, Option<u16>, Option<String>) {
    let lower = url.to_ascii_lowercase();
    let driver = if lower.contains(":postgresql:") {
        "postgres"
    } else if lower.contains(":sqlite:") {
        "sqlite"
    } else if lower.contains(":sqlserver:") {
        "sqlServer"
    } else if lower.contains(":oracle:") {
        "oracle"
    } else if lower.contains(":clickhouse:") {
        "clickhouse"
    } else {
        "mysql"
    };

    if driver == "sqlite" {
        let db = url
            .strip_prefix("jdbc:sqlite:")
            .unwrap_or(url)
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim();
        return (driver, None, None, (!db.is_empty()).then(|| db.to_owned()));
    }

    if let Some(idx) = url.find("://") {
        let after_scheme = &url[idx + 3..];
        let auth_end = after_scheme
            .find(['/', '?', ';', '#'])
            .unwrap_or(after_scheme.len());
        let raw_auth = &after_scheme[..auth_end];
        let tail = &after_scheme[auth_end..];
        let host_port = raw_auth.rsplit_once('@').map_or(raw_auth, |(_, hp)| hp);
        let (host, port) = split_host_port(host_port);
        let db = if let Some(after_slash) = tail.strip_prefix('/') {
            let d = after_slash.split(['?', ';', '#']).next().unwrap_or("").trim();
            if !d.is_empty() {
                Some(d.to_owned())
            } else {
                extract_semicolon_db(tail)
            }
        } else {
            extract_semicolon_db(tail)
        };
        return (driver, host, port, db);
    }

    if driver == "oracle"
        && let Some(at_pos) = url.find('@')
    {
        let after_at = url[at_pos + 1..]
            .split(['?', ';', '#'])
            .next()
            .unwrap_or("")
            .trim();
        if !after_at.is_empty() && !after_at.starts_with('(') {
            let (hp, slash_db) = match after_at.split_once('/') {
                Some((hp, d)) => (hp, Some(d.trim()).filter(|s| !s.is_empty()).map(str::to_owned)),
                None => (after_at, None),
            };
            let mut parts = hp.split(':');
            let host = parts
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let p1 = parts.next().map(str::trim).unwrap_or("");
            let p2 = parts.next().map(str::trim).unwrap_or("");
            if let Ok(port_num) = p1.parse::<u16>() {
                let db = slash_db.or_else(|| (!p2.is_empty()).then(|| p2.to_owned()));
                return (driver, host, Some(port_num), db);
            }
            let db = slash_db.or_else(|| (!p1.is_empty()).then(|| p1.to_owned()));
            return (driver, host, None, db);
        }
    }

    (driver, None, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_database_hint_lists_user_schemas_first() {
        let schemas = vec![
            "information_schema".to_string(),
            "mysql".to_string(),
            "baf".to_string(),
            "sys_user_db".to_string(),
        ];
        let hint = format_no_database_hint(&schemas);
        assert_eq!(hint, "baf, sys_user_db");
    }

    #[test]
    fn no_database_hint_falls_back_when_only_system_schemas() {
        let schemas = vec!["mysql".to_string(), "sys".to_string()];
        assert_eq!(format_no_database_hint(&schemas), "mysql, sys");
    }

    #[test]
    fn no_database_hint_caps_long_schema_lists() {
        let schemas: Vec<String> = (0..85).map(|i| format!("db_{i:02}")).collect();
        let hint = format_no_database_hint(&schemas);
        assert!(hint.starts_with("db_00, "));
        assert!(hint.contains("… (70 more)"));
        assert!(!hint.contains("db_84"));
    }

    #[test]
    fn no_database_hint_handles_empty_schema_list() {
        assert!(format_no_database_hint(&[]).contains("unavailable"));
    }

    #[test]
    fn no_database_error_matches_sqlstate_and_message() {
        assert!(is_no_database_error("[3D000] No database selected"));
        assert!(is_no_database_error("java.sql.SQLException: No database selected"));
        assert!(is_no_database_error("Error 1046 (3d000): no database selected"));
        assert!(!is_no_database_error("[42S02] Table 'app.t_3D000' doesn't exist"));
        assert!(!is_no_database_error("Duplicate entry '3D000123' for key 'PRIMARY'"));
        assert!(!is_no_database_error("[42S02] Table 'mydb.sys_user' doesn't exist"));
        assert!(!is_no_database_error("Access denied for user"));
    }

    #[test]
    fn no_database_hint_ignores_blank_schema_names() {
        let schemas = vec!["".to_string(), "   ".to_string(), "baf".to_string()];
        assert_eq!(format_no_database_hint(&schemas), "baf");
        assert!(format_no_database_hint(&["".to_string(), "  ".to_string()]).contains("unavailable"));
    }

    #[test]
    fn no_database_message_keeps_raw_error_and_lists_schemas() {
        let msg = build_no_database_message(
            "[3D000] No database selected",
            &["baf".to_string(), "report".to_string()],
        );
        assert!(msg.starts_with("[3D000] No database selected"));
        assert!(msg.contains("no default database configured"));
        assert!(msg.contains("mydb.sys_user"));
        assert!(msg.contains("baf, report"));
    }
}
