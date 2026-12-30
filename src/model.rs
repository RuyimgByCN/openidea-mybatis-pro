use openidea_plugin::Range;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MyBatisFramework {
    MyBatis,
    MyBatisPlus,
    MyBatisFlex,
    TkMapper,
}

impl MyBatisFramework {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MyBatis => "mybatis",
            Self::MyBatisPlus => "mybatis-plus",
            Self::MyBatisFlex => "mybatis-flex",
            Self::TkMapper => "tk-mapper",
        }
    }

    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "mybatis-plus" | "mybatisplus" | "mp" => Self::MyBatisPlus,
            "mybatis-flex" | "mybatisflex" | "flex" => Self::MyBatisFlex,
            "tk-mapper" | "tkmapper" | "tk" => Self::TkMapper,
            _ => Self::MyBatis,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SqlDialect {
    MySql,
    PostgreSql,
    Oracle,
    SqlServer,
    Sqlite,
    H2,
}

impl SqlDialect {
    pub fn from_str_loose(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" | "pg" => Self::PostgreSql,
            "oracle" => Self::Oracle,
            "sqlserver" | "mssql" => Self::SqlServer,
            "sqlite" | "sqlite3" => Self::Sqlite,
            "h2" => Self::H2,
            _ => Self::MySql,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MySql => "mysql",
            Self::PostgreSql => "postgresql",
            Self::Oracle => "oracle",
            Self::SqlServer => "sqlserver",
            Self::Sqlite => "sqlite",
            Self::H2 => "h2",
        }
    }

    pub fn quote_ident(self, ident: &str) -> String {
        match self {
            Self::MySql | Self::H2 => format!("`{ident}`"),
            Self::PostgreSql | Self::Oracle | Self::Sqlite => format!("\"{ident}\""),
            Self::SqlServer => format!("[{ident}]"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatementKind {
    Select,
    Insert,
    Update,
    Delete,
}

impl StatementKind {
    pub fn tag_name(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        match tag.to_ascii_lowercase().as_str() {
            "select" => Some(Self::Select),
            "insert" => Some(Self::Insert),
            "update" => Some(Self::Update),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlAnnotation {
    pub kind: StatementKind,
    pub is_provider: bool,
    pub sql_chunks: Vec<String>,
    #[serde(default)]
    pub sql_literal_ranges: Vec<Range>,
    pub raw_sql: String,
    pub range: Range,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MethodParam {
    pub name: String,
    pub param_annotation: Option<String>,
    pub java_type: String,
    pub range: Range,
    pub name_range: Range,
    pub param_annotation_range: Option<Range>,
}

impl MethodParam {
    pub fn effective_mybatis_name(&self) -> &str {
        self.param_annotation.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapperMethod {
    pub name: String,
    pub name_range: Range,
    pub full_range: Range,
    pub line: u32,
    pub return_type: String,
    pub unwrapped_return_type: String,
    pub params: Vec<MethodParam>,
    pub sql_annotation: Option<SqlAnnotation>,
    pub result_map_annotation: Option<String>,
    pub is_default_method: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapperInterface {
    pub fqn: String,
    pub simple_name: String,
    pub package: String,
    pub path: String,
    pub language: String,
    pub line: u32,
    pub name_range: Range,
    pub body_end_offset: usize,
    pub framework: MyBatisFramework,
    pub entity_type: Option<String>,
    pub super_interfaces: Vec<String>,
    pub methods: Vec<MapperMethod>,
    pub has_mapper_annotation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityField {
    pub name: String,
    pub name_range: Range,
    pub java_type: String,
    pub column_name: String,
    pub explicit_column: bool,
    pub is_pk: bool,
    pub pk_type: Option<String>,
    pub exist: bool,
    pub nullable: bool,
    pub comment: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityClass {
    pub fqn: String,
    pub simple_name: String,
    pub package: String,
    pub path: String,
    pub language: String,
    pub line: u32,
    pub name_range: Range,
    pub table_name: String,
    pub explicit_table_name: bool,
    #[serde(default)]
    pub type_alias: Option<String>,
    pub super_class: Option<String>,
    pub fields: Vec<EntityField>,
    pub is_lombok: bool,
    pub is_record: bool,
    pub is_kotlin_data: bool,
    pub comment: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamRef {
    pub raw: String,
    pub root_name: String,
    pub property_path: Vec<String>,
    pub is_dollar: bool,
    pub jdbc_type: Option<String>,
    pub type_handler: Option<String>,
    pub range: Range,
    pub inner_range: Range,
    pub in_foreach_vars: Vec<String>,
    pub in_bind_vars: Vec<String>,
    #[serde(default)]
    pub maybe_bind_vars: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncludeRef {
    pub refid: String,
    pub range: Range,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OgnlExpr {
    pub expr: String,
    pub tag: String,
    pub range: Range,
    pub in_foreach_vars: Vec<String>,
    pub in_bind_vars: Vec<String>,
    #[serde(default)]
    pub maybe_bind_vars: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectKeyDef {
    pub key_property: String,
    pub key_property_range: Option<Range>,
    pub result_type: Option<String>,
    pub order: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XmlStatement {
    pub id: String,
    pub id_range: Range,
    pub kind: StatementKind,
    pub line: u32,
    pub full_range: Range,
    pub body_range: Range,
    pub result_map: Option<String>,
    pub result_map_range: Option<Range>,
    pub result_type: Option<String>,
    pub result_type_range: Option<Range>,
    pub parameter_type: Option<String>,
    #[serde(default)]
    pub key_property: Option<String>,
    #[serde(default)]
    pub key_property_range: Option<Range>,
    #[serde(default)]
    pub select_keys: Vec<SelectKeyDef>,
    pub raw_body: String,
    pub params: Vec<ParamRef>,
    pub includes: Vec<IncludeRef>,
    pub ognl_exprs: Vec<OgnlExpr>,
    pub sql_text_ranges: Vec<Range>,
    #[serde(default)]
    pub unsafe_dynamic_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultMapEntry {
    pub is_id: bool,
    pub column: String,
    pub column_range: Option<Range>,
    pub property: String,
    pub property_range: Option<Range>,
    pub jdbc_type: Option<String>,
    #[serde(default)]
    pub column_prefix: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NestedMapping {
    pub is_collection: bool,
    pub property: String,
    pub property_range: Option<Range>,
    pub target_type: Option<String>,
    pub result_map: Option<String>,
    pub select: Option<String>,
    pub select_range: Option<Range>,
    pub column_prefix: Option<String>,
    pub column: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XmlResultMap {
    pub id: String,
    pub id_range: Range,
    pub type_name: String,
    pub type_range: Option<Range>,
    pub extends: Option<String>,
    pub extends_range: Option<Range>,
    pub entries: Vec<ResultMapEntry>,
    #[serde(default)]
    pub constructor_args: Vec<ResultMapEntry>,
    #[serde(default)]
    pub discriminator_cases: Vec<ResultMapEntry>,
    pub nested: Vec<NestedMapping>,
    pub full_range: Range,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XmlSqlFragment {
    pub id: String,
    pub id_range: Range,
    pub body: String,
    pub full_range: Range,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XmlMapper {
    pub path: String,
    pub namespace: String,
    pub namespace_range: Range,
    pub statements: Vec<XmlStatement>,
    pub result_maps: Vec<XmlResultMap>,
    pub sql_fragments: Vec<XmlSqlFragment>,
    pub cache_ref: Option<String>,
    pub close_mapper_offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DdlColumn {
    pub name: String,
    pub sql_type: String,
    pub length: Option<u32>,
    pub scale: Option<u32>,
    pub nullable: bool,
    pub is_pk: bool,
    pub auto_increment: bool,
    pub default_value: Option<String>,
    pub comment: String,
    pub java_type: String,
    pub java_field: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignKeyRef {
    pub column: String,
    pub ref_table: String,
    pub ref_column: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DdlTable {
    pub name: String,
    pub schema: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub catalog: Option<String>,
    pub dialect: SqlDialect,
    pub comment: String,
    pub source: String,
    pub path: Option<String>,
    pub columns: Vec<DdlColumn>,
    pub primary_keys: Vec<String>,
    pub foreign_keys: Vec<ForeignKeyRef>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MyBatisConfig {
    pub mapper_locations: Vec<String>,
    #[serde(default)]
    pub mapper_scan_packages: Vec<String>,
    pub type_aliases: BTreeMap<String, String>,
    pub type_aliases_packages: Vec<String>,
    pub map_underscore_to_camel_case: Option<bool>,
    pub datasource_url: Option<String>,
    pub datasource_user: Option<String>,
    #[serde(default, skip_serializing)]
    pub datasource_password: Option<String>,
    pub datasource_driver: Option<String>,
}

/// Non-secret configuration projection safe to return to UI snapshots and MCP tools.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SanitizedMyBatisConfig {
    pub mapper_locations: Vec<String>,
    #[serde(default)]
    pub mapper_scan_packages: Vec<String>,
    pub type_aliases: BTreeMap<String, String>,
    pub type_aliases_packages: Vec<String>,
    pub map_underscore_to_camel_case: Option<bool>,
    pub datasource_url: Option<String>,
    pub datasource_user: Option<String>,
    pub datasource_driver: Option<String>,
    pub has_datasource_password: bool,
}

impl MyBatisConfig {
    pub fn sanitized(&self) -> SanitizedMyBatisConfig {
        let (datasource_url, url_had_secret) = match self.datasource_url.as_deref() {
            Some(url) => {
                let (sanitized, had) = sanitize_datasource_url_with_flag(url);
                (Some(sanitized), had)
            }
            None => (None, false),
        };
        SanitizedMyBatisConfig {
            mapper_locations: self.mapper_locations.clone(),
            mapper_scan_packages: self.mapper_scan_packages.clone(),
            type_aliases: self.type_aliases.clone(),
            type_aliases_packages: self.type_aliases_packages.clone(),
            map_underscore_to_camel_case: self.map_underscore_to_camel_case,
            datasource_url,
            datasource_user: self.datasource_user.clone(),
            datasource_driver: self.datasource_driver.clone(),
            has_datasource_password: self
                .datasource_password
                .as_deref()
                .is_some_and(|p| !p.is_empty())
                || url_had_secret,
        }
    }

    pub fn without_password(&self) -> Self {
        Self {
            mapper_locations: self.mapper_locations.clone(),
            mapper_scan_packages: self.mapper_scan_packages.clone(),
            type_aliases: self.type_aliases.clone(),
            type_aliases_packages: self.type_aliases_packages.clone(),
            map_underscore_to_camel_case: self.map_underscore_to_camel_case,
            datasource_url: self.datasource_url.as_deref().map(sanitize_datasource_url),
            datasource_user: self.datasource_user.clone(),
            datasource_password: None,
            datasource_driver: self.datasource_driver.clone(),
        }
    }
}

fn is_secret_param_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "pwd" | "pass" | "pw" | "apikey" | "api_key" | "api-key" | "credential" | "passphrase"
    ) || lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("secret")
        || lower.contains("token")
}

fn find_param_value_end(s: &str, val_start: usize, open_delim: char) -> usize {
    let bytes = s.as_bytes();
    let mut i = val_start;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    if i >= bytes.len() {
        return bytes.len();
    }
    // JDBC brace escaping (e.g. SQL Server `{PREFIX;SUFFIX}` with `}}` escaping a literal `}`).
    if bytes[i] == b'{' {
        i += 1;
        while i < bytes.len() {
            if bytes[i] == b'}' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'}' {
                    i += 2;
                    continue;
                }
                return i + 1;
            }
            i += 1;
        }
        return bytes.len();
    }
    // Quoted parameter values (honoring backslash escapes and doubled quotes).
    if bytes[i] == b'\'' || bytes[i] == b'"' {
        let q = bytes[i];
        i += 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                if i + 1 < bytes.len() {
                    i += 1 + s[i + 1..].chars().next().map_or(1, char::len_utf8);
                    continue;
                }
                return bytes.len();
            }
            if bytes[i] == q {
                if i + 1 < bytes.len() && bytes[i + 1] == q {
                    i += 2;
                    continue;
                }
                return i + 1;
            }
            i += 1;
        }
        return bytes.len();
    }
    // Match stop delimiters to the syntax introduced by `open_delim`.
    s[i..]
        .find(|c: char| {
            if c.is_ascii_whitespace() || c == '#' {
                return true;
            }
            match open_delim {
                '?' | '&' => c == '&',
                ';' | ':' => c == ';',
                '(' => c == ')',
                ',' | '/' => matches!(c, ',' | '&' | ';'),
                _ => matches!(c, '&' | ';'),
            }
        })
        .map_or(s.len(), |rel| i + rel)
}

/// Redacts inline passwords across JDBC URL forms and returns `(sanitized_url, redacted)`.
pub fn sanitize_datasource_url_with_flag(url: &str) -> (String, bool) {
    let mut out = url.to_owned();
    let mut redacted = false;

    // 1. Oracle JDBC inline credentials: `jdbc:[<wrapper>:]oracle:<driver>:<user>/<pass>@<target>`.
    let lower = out.to_ascii_lowercase();
    if lower.starts_with("jdbc:")
        && let Some(oracle_rel) = lower.find(":oracle:")
    {
        let after_oracle = oracle_rel + ":oracle:".len();
        if let Some(driver_colon_rel) = out[after_oracle..].find(':') {
            let cred_start = after_oracle + driver_colon_rel + 1;
            if cred_start < out.len()
                && !out[cred_start..].starts_with('@')
                && !out[cred_start..].starts_with("//")
            {
                let query_start = out[cred_start..]
                    .find(['?', '#'])
                    .map_or(out.len(), |r| cred_start + r);
                let at_rel = out[cred_start..query_start]
                    .find("@//")
                    .or_else(|| out[cred_start..query_start].find("@("))
                    .or_else(|| out[cred_start..query_start].rfind('@'));
                if let Some(at_rel) = at_rel {
                    let at_pos = cred_start + at_rel;
                    let cred_part = &out[cred_start..at_pos];
                    if let Some(sep_rel) = cred_part.find('/').or_else(|| cred_part.find(':')) {
                        let secret_start = cred_start + sep_rel + 1;
                        if secret_start < at_pos && &out[secret_start..at_pos] != "***" {
                            out.replace_range(secret_start..at_pos, "***");
                            redacted = true;
                        }
                    }
                }
            }
        }
    }

    // 2. Standard URI authority `//user:secret@host` (MySQL, PostgreSQL, Oracle `@//...`, etc.).
    if let Some(auth_start) = out.find("//").map(|i| i + 2) {
        let auth_end = out[auth_start..]
            .find(['/', '?', '#'])
            .map_or(out.len(), |rel| auth_start + rel);
        if let Some(at_rel) = out[auth_start..auth_end].rfind('@') {
            let at_pos = auth_start + at_rel;
            if let Some(colon_rel) = out[auth_start..at_pos].find(':') {
                let secret_start = auth_start + colon_rel + 1;
                if secret_start < at_pos && &out[secret_start..at_pos] != "***" {
                    out.replace_range(secret_start..at_pos, "***");
                    redacted = true;
                }
            }
        }
    }

    // 3. Key-value credential parameters after `?`, `&`, `;`, `:`, `(`, `#`, `,`, or `/`.
    let mut scan_from = 0usize;
    while scan_from < out.len() {
        let Some(delim_rel) = out[scan_from..].find(['?', '&', ';', ':', '(', '#', ',', '/']) else {
            break;
        };
        let delim_pos = scan_from + delim_rel;
        let open_delim = out[delim_pos..].chars().next().unwrap_or(';');
        let bytes = out.as_bytes();
        let after_delim = delim_pos + 1;
        let mut key_start = after_delim;
        while key_start < bytes.len() && matches!(bytes[key_start], b' ' | b'\t') {
            key_start += 1;
        }
        let mut key_end = key_start;
        while key_end < bytes.len()
            && (bytes[key_end].is_ascii_alphanumeric()
                || matches!(bytes[key_end], b'.' | b'_' | b'-'))
        {
            key_end += 1;
        }
        let mut eq_pos = key_end;
        while eq_pos < bytes.len() && matches!(bytes[eq_pos], b' ' | b'\t') {
            eq_pos += 1;
        }
        if key_end > key_start && eq_pos < bytes.len() && bytes[eq_pos] == b'=' {
            let key = &out[key_start..key_end];
            if is_secret_param_key(key) {
                let val_start = eq_pos + 1;
                let replace_start = val_start
                    + out[val_start..]
                        .bytes()
                        .take_while(|&b| matches!(b, b' ' | b'\t'))
                        .count();
                let val_end = find_param_value_end(&out, val_start, open_delim);
                if replace_start < val_end && &out[replace_start..val_end] != "***" {
                    out.replace_range(replace_start..val_end, "***");
                    redacted = true;
                    scan_from = replace_start + 3;
                    continue;
                }
            }
        }
        scan_from = after_delim;
    }

    (out, redacted)
}

/// Redacts inline passwords in JDBC/datasource URLs.
pub fn sanitize_datasource_url(url: &str) -> String {
    sanitize_datasource_url_with_flag(url).0
}

#[derive(Debug, Clone, Default)]
pub struct FileFacts {
    pub path: String,
    pub language: String,
    pub mappers: Vec<MapperInterface>,
    pub entities: Vec<EntityClass>,
    pub xml_mapper: Option<XmlMapper>,
    pub ddl_tables: Vec<DdlTable>,
    pub mybatis_config: Option<MyBatisConfig>,
    pub mapper_scan_packages: Vec<String>,
    pub raw_source: Option<String>,
}

impl FileFacts {
    pub fn is_empty(&self) -> bool {
        self.mappers.is_empty()
            && self.entities.is_empty()
            && self.xml_mapper.is_none()
            && self.ddl_tables.is_empty()
            && self.mybatis_config.is_none()
            && self.mapper_scan_packages.is_empty()
            && self.raw_source.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectionItem {
    pub path: String,
    pub line: u32,
    pub range: Range,
    pub severity: String,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct MyBatisProjectModel {
    pub root: String,
    pub scanned: bool,
    pub files: BTreeMap<String, FileFacts>,
    pub file_hashes: BTreeMap<String, u64>,
    pub live_db_tables: BTreeMap<String, DdlTable>,
    pub synced_live_db_version: u64,
    pub pasted_tables: BTreeMap<String, DdlTable>,
    pub synced_pasted_version: u64,
    pub detected_frameworks: Vec<String>,
    pub lookup_dirty: bool,
    pub config_dirty: bool,
    pub mapper_paths_by_fqn: BTreeMap<String, BTreeSet<String>>,
    pub mapper_paths_by_simple: BTreeMap<String, BTreeSet<String>>,
    pub xml_paths_by_namespace: BTreeMap<String, BTreeSet<String>>,
    pub entity_paths_by_fqn: BTreeMap<String, BTreeSet<String>>,
    pub entity_paths_by_simple: BTreeMap<String, BTreeSet<String>>,
    pub entity_fqn_by_alias: BTreeMap<String, String>,
    pub raw_source_count: usize,
    pub mapper_total: usize,
    pub xml_total: usize,
    pub attempted_counterparts: BTreeSet<String>,
    pub tables_by_name: BTreeMap<String, DdlTable>,
    pub merged_config: MyBatisConfig,
}

impl MyBatisProjectModel {
    fn index_file_paths(&mut self, path: &str, facts: &FileFacts) {
        if facts.raw_source.is_some() {
            self.raw_source_count += 1;
        }
        self.mapper_total += facts.mappers.len();
        for mapper in &facts.mappers {
            self.mapper_paths_by_fqn
                .entry(mapper.fqn.clone())
                .or_default()
                .insert(path.to_owned());
            self.mapper_paths_by_simple
                .entry(mapper.simple_name.clone())
                .or_default()
                .insert(path.to_owned());
        }
        if let Some(xml) = &facts.xml_mapper {
            self.xml_total += 1;
            self.xml_paths_by_namespace
                .entry(xml.namespace.clone())
                .or_default()
                .insert(path.to_owned());
        }
        for entity in &facts.entities {
            self.entity_paths_by_fqn
                .entry(entity.fqn.clone())
                .or_default()
                .insert(path.to_owned());
            self.entity_paths_by_simple
                .entry(entity.simple_name.clone())
                .or_default()
                .insert(path.to_owned());
            if let Some(alias) = &entity.type_alias
                && !alias.is_empty()
            {
                self.entity_fqn_by_alias
                    .insert(alias.clone(), entity.fqn.clone());
            }
        }
    }

    fn unindex_file_paths(&mut self, path: &str, facts: &FileFacts) {
        if facts.raw_source.is_some() {
            self.raw_source_count = self.raw_source_count.saturating_sub(1);
        }
        self.mapper_total = self.mapper_total.saturating_sub(facts.mappers.len());
        for mapper in &facts.mappers {
            if let Some(set) = self.mapper_paths_by_fqn.get_mut(&mapper.fqn) {
                set.remove(path);
                if set.is_empty() {
                    self.mapper_paths_by_fqn.remove(&mapper.fqn);
                }
            }
            if let Some(set) = self.mapper_paths_by_simple.get_mut(&mapper.simple_name) {
                set.remove(path);
                if set.is_empty() {
                    self.mapper_paths_by_simple.remove(&mapper.simple_name);
                }
            }
        }
        if let Some(xml) = &facts.xml_mapper {
            self.xml_total = self.xml_total.saturating_sub(1);
            if let Some(set) = self.xml_paths_by_namespace.get_mut(&xml.namespace) {
                set.remove(path);
                if set.is_empty() {
                    self.xml_paths_by_namespace.remove(&xml.namespace);
                }
            }
        }
        for entity in &facts.entities {
            if let Some(set) = self.entity_paths_by_fqn.get_mut(&entity.fqn) {
                set.remove(path);
                if set.is_empty() {
                    self.entity_paths_by_fqn.remove(&entity.fqn);
                }
            }
            if let Some(set) = self.entity_paths_by_simple.get_mut(&entity.simple_name) {
                set.remove(path);
                if set.is_empty() {
                    self.entity_paths_by_simple.remove(&entity.simple_name);
                }
            }
            if let Some(alias) = &entity.type_alias
                && !alias.is_empty()
                && self.entity_fqn_by_alias.get(alias).map(String::as_str) == Some(entity.fqn.as_str())
            {
                self.entity_fqn_by_alias.remove(alias);
            }
        }
    }

    pub fn upsert_file(&mut self, path: String, facts: FileFacts) {
        let mut table_relevant = !facts.ddl_tables.is_empty()
            || !facts.entities.is_empty()
            || !facts.mappers.is_empty()
            || facts.xml_mapper.is_some();
        let mut config_relevant = facts.mybatis_config.is_some()
            || !facts.mapper_scan_packages.is_empty()
            || facts.entities.iter().any(|e| e.type_alias.is_some());

        if let Some(prev) = self.files.remove(&path) {
            table_relevant |= !prev.ddl_tables.is_empty()
                || !prev.entities.is_empty()
                || !prev.mappers.is_empty()
                || prev.xml_mapper.is_some();
            config_relevant |= prev.mybatis_config.is_some()
                || !prev.mapper_scan_packages.is_empty()
                || prev.entities.iter().any(|e| e.type_alias.is_some());
            self.unindex_file_paths(&path, &prev);
        }
        self.index_file_paths(&path, &facts);
        self.files.insert(path, facts);
        if table_relevant {
            self.lookup_dirty = true;
        }
        if config_relevant {
            self.config_dirty = true;
            self.lookup_dirty = true;
        }
    }

    pub fn remove_file(&mut self, path: &str) -> bool {
        let Some(prev) = self.files.remove(path) else {
            return false;
        };
        let table_relevant = !prev.ddl_tables.is_empty()
            || !prev.entities.is_empty()
            || !prev.mappers.is_empty()
            || prev.xml_mapper.is_some();
        let config_relevant = prev.mybatis_config.is_some()
            || !prev.mapper_scan_packages.is_empty()
            || prev.entities.iter().any(|e| e.type_alias.is_some());
        self.unindex_file_paths(path, &prev);
        if table_relevant {
            self.lookup_dirty = true;
        }
        if config_relevant {
            self.config_dirty = true;
            self.lookup_dirty = true;
        }
        true
    }

    pub fn file_mappers(&self, path: &str) -> &[MapperInterface] {
        self.files.get(path).map_or(&[], |f| f.mappers.as_slice())
    }

    pub fn file_xml(&self, path: &str) -> Option<&XmlMapper> {
        self.files.get(path).and_then(|f| f.xml_mapper.as_ref())
    }

    pub fn file_entities(&self, path: &str) -> &[EntityClass] {
        self.files.get(path).map_or(&[], |f| f.entities.as_slice())
    }

    pub fn mapper_count(&self) -> usize {
        self.mapper_total
    }

    pub fn xml_count(&self) -> usize {
        self.xml_total
    }

    pub fn has_any_mapper(&self) -> bool {
        self.mapper_total > 0
    }

    pub fn mappers_for_fqn(&self, fqn: &str) -> Vec<&MapperInterface> {
        let Some(paths) = self.mapper_paths_by_fqn.get(fqn) else {
            return Vec::new();
        };
        paths
            .iter()
            .filter_map(|p| self.files.get(p))
            .flat_map(|f| f.mappers.iter().filter(|m| m.fqn == fqn))
            .collect()
    }

    pub fn mappers_for_name(&self, name_or_fqn: &str) -> Vec<&MapperInterface> {
        let by_fqn = self.mappers_for_fqn(name_or_fqn);
        if !by_fqn.is_empty() {
            return by_fqn;
        }
        let simple = crate::text_util::simple_name(name_or_fqn);
        let Some(paths) = self.mapper_paths_by_simple.get(simple) else {
            return Vec::new();
        };
        paths
            .iter()
            .filter_map(|p| self.files.get(p))
            .flat_map(|f| {
                f.mappers
                    .iter()
                    .filter(move |m| m.simple_name == simple || m.fqn == name_or_fqn)
            })
            .collect()
    }

    pub fn xmls_for_namespace(&self, ns: &str) -> Vec<&XmlMapper> {
        let Some(paths) = self.xml_paths_by_namespace.get(ns) else {
            return Vec::new();
        };
        paths
            .iter()
            .filter_map(|p| self.files.get(p).and_then(|f| f.xml_mapper.as_ref()))
            .filter(|x| x.namespace == ns)
            .collect()
    }

    pub fn ensure_config(&mut self) {
        if !self.config_dirty {
            return;
        }
        self.merged_config = MyBatisConfig::default();
        for facts in self.files.values() {
            for pkg in &facts.mapper_scan_packages {
                if !self.merged_config.mapper_scan_packages.contains(pkg) {
                    self.merged_config.mapper_scan_packages.push(pkg.clone());
                }
            }
            if let Some(cfg) = &facts.mybatis_config {
                self.merged_config
                    .mapper_locations
                    .extend(cfg.mapper_locations.clone());
                self.merged_config
                    .type_aliases
                    .extend(cfg.type_aliases.clone());
                self.merged_config
                    .type_aliases_packages
                    .extend(cfg.type_aliases_packages.clone());
                if cfg.map_underscore_to_camel_case.is_some() {
                    self.merged_config.map_underscore_to_camel_case =
                        cfg.map_underscore_to_camel_case;
                }
                if cfg.datasource_url.is_some() {
                    self.merged_config.datasource_url = cfg.datasource_url.clone();
                }
                if cfg.datasource_user.is_some() {
                    self.merged_config.datasource_user = cfg.datasource_user.clone();
                }
                if cfg.datasource_password.is_some() {
                    self.merged_config.datasource_password = cfg.datasource_password.clone();
                }
                if cfg.datasource_driver.is_some() {
                    self.merged_config.datasource_driver = cfg.datasource_driver.clone();
                }
            }
        }
        for (alias, fqn) in &self.entity_fqn_by_alias {
            self.merged_config
                .type_aliases
                .entry(alias.clone())
                .or_insert_with(|| fqn.clone());
        }
        self.config_dirty = false;
    }

    pub fn ensure_lookup(&mut self) {
        self.ensure_config();
        if !self.lookup_dirty {
            return;
        }
        self.tables_by_name.clear();

        for facts in self.files.values() {
            for table in &facts.ddl_tables {
                self.tables_by_name
                    .insert(table.name.to_ascii_lowercase(), table.clone());
            }
        }
        for (k, t) in &self.live_db_tables {
            self.tables_by_name.insert(k.to_ascii_lowercase(), t.clone());
        }
        for (k, t) in &self.pasted_tables {
            self.tables_by_name.insert(k.to_ascii_lowercase(), t.clone());
        }
        // Synthesize fallback DDL tables from entities whose table_name has no SQL/DB DDL.
        // Cap synthesized tables and prioritize entities referenced by Mappers or XMLs so large monorepos stay bounded.
        const MAX_SYNTH_TABLES: usize = 500;
        let referenced_names: std::collections::HashSet<String> = self
            .files
            .values()
            .flat_map(|f| {
                f.mappers
                    .iter()
                    .filter_map(|m| {
                        m.entity_type
                            .as_deref()
                            .map(|et| crate::text_util::simple_name(et).to_ascii_lowercase())
                    })
                    .chain(f.xml_mapper.iter().flat_map(|x| {
                        x.result_maps
                            .iter()
                            .map(|r| crate::text_util::simple_name(&r.type_name).to_ascii_lowercase())
                            .chain(
                                x.statements
                                    .iter()
                                    .filter_map(|s| s.result_type.as_deref())
                                    .map(|rt| {
                                        crate::text_util::simple_name(rt).to_ascii_lowercase()
                                    }),
                            )
                    }))
            })
            .collect();
        let mut prioritized_entities: Vec<&EntityClass> = Vec::new();
        let mut secondary_entities: Vec<&EntityClass> = Vec::new();
        for f in self.files.values() {
            for e in &f.entities {
                if referenced_names.contains(&e.simple_name.to_ascii_lowercase()) {
                    prioritized_entities.push(e);
                } else {
                    secondary_entities.push(e);
                }
            }
        }
        prioritized_entities.extend(secondary_entities);

        let mut synth_count = 0usize;
        for entity in &prioritized_entities {
            if synth_count >= MAX_SYNTH_TABLES {
                break;
            }
            let key = entity.table_name.to_ascii_lowercase();
            if key.is_empty() || self.tables_by_name.contains_key(&key) {
                continue;
            }
            let (all_fields, _) = collect_entity_fields_from_index(
                entity,
                &self.files,
                &self.entity_paths_by_fqn,
                &self.entity_paths_by_simple,
            );
            let mut columns = Vec::new();
            let mut primary_keys = Vec::new();
            for f in &all_fields {
                if !f.exist {
                    continue;
                }
                if f.is_pk {
                    primary_keys.push(f.column_name.clone());
                }
                columns.push(DdlColumn {
                    name: f.column_name.clone(),
                    sql_type: crate::parser_ddl::java_type_to_sql(&f.java_type, SqlDialect::MySql),
                    length: None,
                    scale: None,
                    nullable: f.nullable && !f.is_pk,
                    is_pk: f.is_pk,
                    auto_increment: f.pk_type.as_deref().is_some_and(|p| p.contains("AUTO")),
                    default_value: None,
                    comment: f.comment.clone(),
                    java_type: f.java_type.clone(),
                    java_field: f.name.clone(),
                });
            }
            if !columns.is_empty() {
                synth_count += 1;
                self.tables_by_name.insert(
                    key,
                    DdlTable {
                        name: entity.table_name.clone(),
                        schema: None,
                        source_id: None,
                        catalog: None,
                        dialect: SqlDialect::MySql,
                        comment: entity.comment.clone(),
                        source: "entity-inferred".to_string(),
                        path: Some(entity.path.clone()),
                        columns,
                        primary_keys,
                        foreign_keys: Vec::new(),
                    },
                );
            }
        }
        self.lookup_dirty = false;
    }

    pub fn entity_by_fqn(&self, fqn: &str) -> Option<&EntityClass> {
        let path = self.entity_paths_by_fqn.get(fqn)?.iter().next()?;
        self.files
            .get(path)?
            .entities
            .iter()
            .find(|e| e.fqn == fqn)
    }

    pub fn resolve_entity_ref(&self, name_or_fqn: &str) -> Option<&EntityClass> {
        let clean = name_or_fqn.trim();
        if clean.is_empty() {
            return None;
        }
        if let Some(e) = self.entity_by_fqn(clean) {
            return Some(e);
        }
        if let Some(alias_target) = self
            .entity_fqn_by_alias
            .get(clean)
            .or_else(|| self.merged_config.type_aliases.get(clean))
            && let Some(e) = self.entity_by_fqn(alias_target)
        {
            return Some(e);
        }
        let simple = clean.rsplit('.').next().unwrap_or(clean);
        let path = self.entity_paths_by_simple.get(simple)?.iter().next()?;
        self.files
            .get(path)?
            .entities
            .iter()
            .find(|e| e.simple_name == simple)
    }

    /// Returns all fields of `entity` including inherited fields along `super_class`, deduplicated child-first.
    pub fn all_entity_fields(&mut self, entity: &EntityClass) -> Vec<EntityField> {
        self.all_entity_fields_with_status(entity).0
    }

    /// Returns `(fields, complete)` where `complete` is `false` when the entity's inheritance chain
    /// terminates at an unresolved non-JDK superclass (for example a `BaseEntity` in an external
    /// dependency JAR or unindexed module) that may define additional inherited fields.
    pub fn all_entity_fields_with_status(
        &mut self,
        entity: &EntityClass,
    ) -> (Vec<EntityField>, bool) {
        collect_entity_fields_from_index(
            entity,
            &self.files,
            &self.entity_paths_by_fqn,
            &self.entity_paths_by_simple,
        )
    }

    /// Returns true if `super_name` resolves to an entity currently present in the project index.
    pub fn has_indexed_super_class(&self, cls: &EntityClass, super_name: &str) -> bool {
        find_entity_in_index(
            &self.files,
            &self.entity_paths_by_fqn,
            &self.entity_paths_by_simple,
            cls,
            super_name,
        )
        .is_some()
    }

    pub fn resolve_entity(&mut self, name_or_fqn: &str) -> Option<EntityClass> {
        self.ensure_config();
        self.resolve_entity_ref(name_or_fqn).cloned()
    }

    pub fn resolve_table(&mut self, table_name: &str) -> Option<DdlTable> {
        let key = table_name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }
        if !self.lookup_dirty {
            return self.tables_by_name.get(&key).cloned();
        }
        if let Some(t) = self.pasted_tables.get(&key) {
            return Some(t.clone());
        }
        if let Some(t) = self.live_db_tables.get(&key) {
            return Some(t.clone());
        }
        self.ensure_lookup();
        self.tables_by_name.get(&key).cloned()
    }

    pub fn all_mappers(&mut self) -> Vec<MapperInterface> {
        self.files
            .values()
            .flat_map(|f| f.mappers.iter().cloned())
            .collect()
    }

    pub fn all_xmls(&mut self) -> Vec<XmlMapper> {
        self.files
            .values()
            .filter_map(|f| f.xml_mapper.clone())
            .collect()
    }

    pub fn all_entities(&mut self) -> Vec<EntityClass> {
        self.files
            .values()
            .flat_map(|f| f.entities.iter().cloned())
            .collect()
    }

    pub fn all_tables(&mut self) -> Vec<DdlTable> {
        self.ensure_lookup();
        self.tables_by_name.values().cloned().collect()
    }

    pub fn raw_source_for(&self, path: &str) -> Option<&str> {
        self.files.get(path).and_then(|f| f.raw_source.as_deref())
    }
}

/// Returns true for known root/framework superclasses that never declare persistent entity fields
/// (so failing to find their source file in the workspace does not make field checking incomplete).
pub fn is_fieldless_super_class(super_name: &str) -> bool {
    let base = super_name
        .split(['<', '(', '{'])
        .next()
        .unwrap_or(super_name)
        .trim();
    if base.is_empty() {
        return true;
    }
    let simple = base.rsplit('.').next().unwrap_or(base);
    matches!(
        base,
        "java.lang.Object"
            | "java.lang.Record"
            | "kotlin.Any"
            | "com.baomidou.mybatisplus.extension.activerecord.Model"
    ) || matches!(simple, "Object" | "Record" | "Any" | "Model")
}

fn find_entity_in_index<'a>(
    files: &'a BTreeMap<String, FileFacts>,
    paths_by_fqn: &BTreeMap<String, BTreeSet<String>>,
    paths_by_simple: &BTreeMap<String, BTreeSet<String>>,
    cls: &EntityClass,
    super_name: &str,
) -> Option<&'a EntityClass> {
    let clean = super_name
        .split(['<', '(', '{'])
        .next()
        .unwrap_or(super_name)
        .trim();
    if clean.is_empty() {
        return None;
    }
    if let Some(path) = paths_by_fqn.get(clean).and_then(|s| s.iter().next())
        && let Some(found) = files
            .get(path)
            .and_then(|f| f.entities.iter().find(|e| e.fqn == clean))
    {
        return Some(found);
    }
    if !clean.contains('.') {
        let same_pkg = if cls.package.is_empty() {
            clean.to_string()
        } else {
            format!("{}.{}", cls.package, clean)
        };
        if let Some(path) = paths_by_fqn.get(&same_pkg).and_then(|s| s.iter().next())
            && let Some(found) = files
                .get(path)
                .and_then(|f| f.entities.iter().find(|e| e.fqn == same_pkg))
        {
            return Some(found);
        }
    }
    let simple = clean.rsplit('.').next().unwrap_or(clean);
    let path = paths_by_simple.get(simple)?.iter().next()?;
    files
        .get(path)?
        .entities
        .iter()
        .find(|e| e.simple_name == simple)
}

fn collect_entity_fields_from_index(
    root: &EntityClass,
    files: &BTreeMap<String, FileFacts>,
    paths_by_fqn: &BTreeMap<String, BTreeSet<String>>,
    paths_by_simple: &BTreeMap<String, BTreeSet<String>>,
) -> (Vec<EntityField>, bool) {
    let mut out = Vec::new();
    let mut seen_fields = std::collections::HashSet::new();
    let mut visited_classes = std::collections::HashSet::new();
    let mut current: Option<&EntityClass> = Some(root);
    let mut complete = true;

    while let Some(cls) = current {
        if !visited_classes.insert(cls.fqn.clone()) {
            break;
        }
        for f in &cls.fields {
            if seen_fields.insert(f.name.clone()) {
                out.push(f.clone());
            }
        }
        current = match cls.super_class.as_deref() {
            Some(sc) if !is_fieldless_super_class(sc) => {
                match find_entity_in_index(files, paths_by_fqn, paths_by_simple, cls, sc) {
                    Some(parent) => Some(parent),
                    None => {
                        complete = false;
                        None
                    }
                }
            }
            _ => None,
        };
    }

    (out, complete)
}
