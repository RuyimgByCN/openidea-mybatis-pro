pub mod codegen;
pub mod console_rules;
pub mod diagnostics;
pub mod dynamic_sql;
pub mod formatter;
pub mod index;
pub mod log_to_sql;
pub mod mcp;
pub mod method_name_sql;
pub mod model;
pub mod parser_ddl;
pub mod parser_java;
pub mod parser_xml;
pub mod providers;
pub mod runtime;
pub mod text_util;

use crate::codegen::{
    CrudGenConfig, CustomAnnotationRule, GeneratedArtifact, JoinTableSpec, build_join_query,
    diff_ddl_schemas, entity_diff_alter_ddl, entity_to_ddl, export_tables_ddl,
    export_tables_markdown, generate_crud, generate_mapper_testcase, generate_mbg_config_xml,
    generate_mock_inserts, generate_or_merge_shared_test_config, merge_incremental_entity,
    merge_incremental_xml, render_client_ai_skill, render_template, sql_to_mybatis,
};
use crate::console_rules::{mybatis_console_link_rules, mybatis_console_rules};
use crate::diagnostics::{inspect_project, to_host_diagnostics};
use crate::dynamic_sql::evaluate_dynamic_sql;
use crate::index::{
    ProjectCache, build_document_index_edges, detect_language_from_path,
    hydrate_direct_counterpart, is_provider_relevant, scan_project, should_index_path,
};
use crate::log_to_sql::{
    ParsedSqlLogEntry, convert_mybatis_logs, convert_mybatis_logs_filtered, extract_preparing_line,
    summarize_sql_logs,
};
use crate::method_name_sql::generate_sql_from_method_name;
use crate::model::{DdlTable, MyBatisFramework, MyBatisProjectModel, SqlDialect};
use crate::parser_ddl::{parse_ddl_tables, parse_sql_type_str, sql_type_to_java};
use crate::parser_java::{
    add_param_annotations_edit, annotation_to_xml_edit, insert_sql_annotation_edit,
    parse_jvm_source,
};
use crate::parser_xml::{insert_xml_statement_edit, xml_to_annotation_sql};
use crate::providers::{
    provide_code_actions, provide_code_lenses, provide_completion_list, provide_definition,
    provide_document_highlights, provide_document_links, provide_document_symbols,
    provide_file_actions, provide_folding, provide_gutter_actions, provide_hover,
    provide_hover_append, provide_inlay_hints, provide_injections, provide_inline_completions,
    provide_line_markers, provide_prepare_rename, provide_rename,
    provide_resolvable_completion_list, provide_selection_ranges, provide_signature_help,
    provide_type_definition, resolve_completion_item, resolve_mybatis_code_action,
    search_statements,
};
use crate::runtime::{
    build_explain_sql, execute_database_sql, inspect_database_table,
    is_unconnected_target_error, list_connected_sources, list_database_schemas,
    list_database_tables, open_database_console, open_database_table_data,
    resolve_semantic_type_summary, sync_connected_database_schemas, sync_datasource_to_openidea,
};
use crate::text_util::{ident_word_at, path_within_root, position_contains, snake_to_camel};

use openidea_plugin::diagnostics::{DiagnosticsProvider, Document as DiagnosticsDoc};
use openidea_plugin::file_actions::{FileAction, FileActions};
use openidea_plugin::hover::{Document as HoverDoc, Hover, HoverProvider};
use openidea_plugin::hover_append::{HoverAppendProvider, HoverDocumentation};
use openidea_plugin::indexing::{Document as IndexDoc, DocumentIndexer, Edges};
use openidea_plugin::inlay_hints::{InlayHint, InlayHints};
use openidea_plugin::language_features::{
    CodeLens, Document as LangDoc, DocumentLink, DocumentSymbol, FoldRange, FormatOptions,
    GutterAction, Highlight, Injection, Injections, LanguageFeatures, SignatureHelp,
};
use openidea_plugin::providers::{
    CodeAction, CompletionItem, CompletionList, CompletionResolveProvider,
    Document as ProviderDoc, InlineSuggestion, LineMarker, PrepareRename, Providers,
    RenameProvider, ResolvableCompletionItem, ResolvableCompletionList,
};
use openidea_plugin::search::{SearchPage, SearchProvider};
use openidea_plugin::views::{TabBadge, TabPlacement, View, ViewEvent, Viewport, Views, WebTab};
use openidea_plugin::{
    ContentDiff, ContentTab, Context, DatabaseTableRef, Error, Event, EventKind, Invocation,
    Location, LogLevel, McpProvider, NewTask, NotificationLevel, PickItem, Plugin, Position,
    Project, Range, RunOutputEvent, StatusItem, TextEdit, host, register_plugin,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

const STORAGE_PASTED_TABLES: &str = "mybatis.pastedTables";
const STORAGE_CUSTOM_TEMPLATES: &str = "mybatis.customTemplates";
const STORAGE_AI_PROMPTS: &str = "mybatis.aiPrompts";
const STORAGE_CONSOLE_HIGHLIGHT: &str = "mybatis.consoleHighlightOverride";
const STATUS_BAR_ID: &str = "mybatis-status";
const JAVA_PROJECT_KEY: &str = "javaProject";
const VIEW_ID: &str = "mybatis-pro";
const VIEW_WEB_TAB: &str = "mybatis-tab";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomTemplate {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub body: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DbContextTableArg {
    source_id: String,
    catalog: Option<String>,
    schema: String,
    table: String,
    #[serde(default)]
    driver: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DbContextSourceArg {
    source_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    driver: String,
    #[serde(default)]
    read_only: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DbContextSchemaArg {
    source_id: String,
    #[serde(default)]
    catalog: Option<String>,
    schema: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    driver: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DbContextColumnArg {
    #[serde(default)]
    source_id: String,
    #[serde(default)]
    schema: String,
    table: String,
    column: String,
    #[serde(default)]
    type_name: String,
    #[serde(default)]
    nullable: bool,
    #[serde(default)]
    primary_key: bool,
    #[serde(default)]
    foreign_key: bool,
    #[serde(default)]
    driver: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveConsoleSqlEntry {
    pub run_id: String,
    pub config_id: Option<String>,
    pub preparing: String,
    pub raw_parameters: String,
    pub parsed_params: Vec<String>,
    pub executable_sql: String,
    pub formatted_sql: String,
    pub total_rows: Option<u64>,
}

const MAX_LIVE_RUNS: usize = 8;
const MAX_LIVE_LINES_PER_RUN: usize = 400;
const MAX_LIVE_SQL_ENTRIES: usize = 100;

#[derive(Default)]
pub struct MyBatisPlugin {
    cache: ProjectCache,
    live_db_tables: Vec<DdlTable>,
    live_db_tables_version: u64,
    pasted_tables: Vec<DdlTable>,
    pasted_tables_version: u64,
    custom_templates: Vec<CustomTemplate>,
    ai_prompts: Vec<CustomTemplate>,
    console_highlight_override: Option<bool>,
    live_console_runs: BTreeMap<String, VecDeque<String>>,
    live_console_entries: VecDeque<LiveConsoleSqlEntry>,
    pending_panel_action: Option<Value>,
    pending_web_tab_actions: BTreeMap<String, Value>,
    last_error_count: usize,
    panel_ready: bool,
    open_web_tabs: Vec<String>,
    transient_view_states: HashMap<(String, String), Value>,
    last_project_root: Option<String>,
    java_project_root: Option<String>,
    cancelled_tasks: BTreeSet<String>,
    storage_loaded: bool,
}

fn effective_locale() -> String {
    match host::setting_string("language").as_deref() {
        Some("zh-CN") => "zh-CN".to_owned(),
        Some("en") => "en".to_owned(),
        _ => host::locale(),
    }
}

fn default_codegen_templates() -> Vec<CustomTemplate> {
    vec![
        CustomTemplate {
            id: "entity-mybatis-plus".into(),
            name: "MyBatis-Plus Entity".into(),
            kind: "codegen".into(),
            body: "@Data\n@TableName(\"{{tableName}}\")\npublic class {{entityName}} {\n{{#each tableColumns}}    @TableField(\"{{columnName}}\")\n    private {{javaType}} {{fieldName}};\n{{/each}}\n}".into(),
        },
        CustomTemplate {
            id: "dto-record".into(),
            name: "Java Record DTO".into(),
            kind: "codegen".into(),
            body: "public record {{entityName}}DTO(\n{{#each tableColumns}}    {{javaType}} {{fieldName}},\n{{/each}}) {}".into(),
        },
    ]
}

fn default_ai_prompts() -> Vec<CustomTemplate> {
    vec![
        CustomTemplate {
            id: "crud-prompt".into(),
            name: "Generate Complete MyBatis-Plus CRUD & Tests".into(),
            kind: "prompt".into(),
            body: "Using table `{{tableName}}` ({{tableComment}}):\nColumns:\n{{#each tableColumns}}- {{columnName}} ({{sqlType}}, {{javaType}}, nullable={{nullable}}) // {{comment}}\n{{/each}}\nGenerate MyBatis-Plus Entity, Mapper, XML (<resultMap> + dynamic <where>), Service, and JUnit 5 tests.".into(),
        },
        CustomTemplate {
            id: "mock-sql-prompt".into(),
            name: "Generate Realistic Mock Data & Complex Query".into(),
            kind: "prompt".into(),
            body: "Target table: `{{tableName}}`.\nSchema:\n{{currentTableInfo}}\nGenerate 10 realistic INSERT rows and a paginated MyBatis XML query with dynamic <if> filters.".into(),
        },
    ]
}

fn crud_gen_config_from_params(params: &Value) -> CrudGenConfig {
    let custom_annotations: Vec<CustomAnnotationRule> = params
        .get("customAnnotations")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    CrudGenConfig {
        framework: MyBatisFramework::from_str_loose(
            params["framework"].as_str().unwrap_or("mybatis-plus"),
        ),
        dialect: SqlDialect::from_str_loose(params["dialect"].as_str().unwrap_or("mysql")),
        package_name: params["packageName"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("com.example")
            .to_owned(),
        author: params["author"].as_str().unwrap_or("OpenIDEA").to_owned(),
        kotlin: params["kotlin"].as_bool().unwrap_or(false),
        lombok: params["lombok"].as_bool().unwrap_or(true),
        generate_entity: params["generateEntity"].as_bool().unwrap_or(true),
        generate_mapper: params["generateMapper"].as_bool().unwrap_or(true),
        generate_xml: params["generateXml"].as_bool().unwrap_or(true),
        generate_service: params["generateService"].as_bool().unwrap_or(true),
        generate_controller: params["generateController"].as_bool().unwrap_or(false),
        swagger_annotations: params["swaggerMode"].as_str().is_some_and(|s| !s.is_empty()),
        swagger_mode: params["swaggerMode"].as_str().unwrap_or("").to_owned(),
        incremental_merge: params["incrementalMerge"].as_bool().unwrap_or(true),
        generate_json_column_list: params["generateJsonColumnList"].as_bool().unwrap_or(true),
        custom_annotations,
    }
}

fn read_project_file_any(proj: &Project, rel_path: &str) -> Option<String> {
    if let Ok(text) = proj.read_file(rel_path) {
        return Some(text);
    }
    let root = proj.root().ok()?;
    let abs = format!("{}/{}", root.trim_end_matches('/'), rel_path.trim_start_matches('/'));
    proj.read_file(&abs).ok()
}

fn apply_incremental_merge(
    proj: &Project,
    table: &DdlTable,
    cfg: &CrudGenConfig,
    artifacts: &mut [GeneratedArtifact],
) {
    if !cfg.incremental_merge {
        return;
    }
    for art in artifacts {
        if let Some(existing) = read_project_file_any(proj, &art.path) {
            if art.kind == "xml" {
                art.content = merge_incremental_xml(&existing, &art.content);
            } else if art.kind == "entity" && !cfg.kotlin {
                art.content = merge_incremental_entity(&existing, table);
            } else {
                // Preserve existing Mapper/Service/Controller/Kotlin Entity files instead of overwriting custom code.
                art.content = existing;
            }
        }
    }
}

fn is_safe_relative_project_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return false;
    }
    !path
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

impl MyBatisPlugin {
    fn ensure_storage(&mut self) {
        if self.storage_loaded {
            return;
        }
        self.storage_loaded = true;
        if let Ok(Some(raw)) = host::storage::get(STORAGE_PASTED_TABLES)
            && let Ok(tbls) = serde_json::from_str::<Vec<DdlTable>>(&raw)
        {
            if !tbls.is_empty() {
                self.pasted_tables_version = self.pasted_tables_version.wrapping_add(1);
            }
            self.pasted_tables = tbls;
        }
        if let Ok(Some(raw)) = host::storage::get(STORAGE_CUSTOM_TEMPLATES)
            && let Ok(tpls) = serde_json::from_str::<Vec<CustomTemplate>>(&raw)
        {
            self.custom_templates = tpls;
        }
        if self.custom_templates.is_empty() {
            self.custom_templates = default_codegen_templates();
        }
        if let Ok(Some(raw)) = host::storage::get(STORAGE_AI_PROMPTS)
            && let Ok(prompts) = serde_json::from_str::<Vec<CustomTemplate>>(&raw)
        {
            self.ai_prompts = prompts;
        }
        if self.ai_prompts.is_empty() {
            self.ai_prompts = default_ai_prompts();
        }
        if let Ok(Some(raw)) = host::storage::get(STORAGE_CONSOLE_HIGHLIGHT) {
            self.console_highlight_override = match raw.as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
        }
    }

    fn persist_pasted_tables(&self) {
        if let Ok(s) = serde_json::to_string(&self.pasted_tables) {
            let _ = host::storage::set(STORAGE_PASTED_TABLES, &s);
        }
    }

    fn persist_templates(&self) {
        if let Ok(s) = serde_json::to_string(&self.custom_templates) {
            let _ = host::storage::set(STORAGE_CUSTOM_TEMPLATES, &s);
        }
        if let Ok(s) = serde_json::to_string(&self.ai_prompts) {
            let _ = host::storage::set(STORAGE_AI_PROMPTS, &s);
        }
    }

    fn is_console_highlighting_enabled(&self) -> bool {
        self.console_highlight_override
            .unwrap_or_else(|| host::setting_bool("consoleHighlighting").unwrap_or(true))
    }

    fn sync_console_rules(&self) {
        if self.is_console_highlighting_enabled() {
            let _ = host::set_console_rules(&mybatis_console_rules());
            let _ = host::set_console_links(&mybatis_console_link_rules());
        } else {
            let _ = host::set_console_rules(&[]);
            let _ = host::set_console_links(&[]);
        }
    }

    fn capture_run_output_chunk(&mut self, ev: RunOutputEvent) {
        let run_id = if ev.run_id.trim().is_empty() {
            "default".to_owned()
        } else {
            ev.run_id.clone()
        };
        if !self.live_console_runs.contains_key(&run_id)
            && self.live_console_runs.len() >= MAX_LIVE_RUNS
            && let Some(oldest) = self.live_console_runs.keys().next().cloned()
        {
            self.live_console_runs.remove(&oldest);
        }
        let buf = self.live_console_runs.entry(run_id.clone()).or_default();
        let mut saw_mybatis_line = false;
        for line in ev.text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if buf.len() >= MAX_LIVE_LINES_PER_RUN {
                buf.pop_front();
            }
            buf.push_back(line.to_owned());
            if trimmed.contains("Preparing:")
                || trimmed.contains("Parameters:")
                || trimmed.contains("Total:")
                || trimmed.contains("Updates:")
            {
                saw_mybatis_line = true;
            }
        }
        if !saw_mybatis_line {
            return;
        }
        let joined = buf.iter().cloned().collect::<Vec<_>>().join("\n");
        let parsed = convert_mybatis_logs(&joined, SqlDialect::MySql);
        let mut inserted_new = false;
        for item in parsed {
            if item.raw_parameters.is_empty() {
                continue;
            }
            if let Some(existing) = self.live_console_entries.iter_mut().rfind(|e| {
                e.run_id == run_id
                    && e.preparing == item.preparing
                    && e.raw_parameters == item.raw_parameters
            }) {
                if existing.total_rows.is_none() && item.total_rows.is_some() {
                    existing.total_rows = item.total_rows;
                }
                continue;
            }
            if self.live_console_entries.len() >= MAX_LIVE_SQL_ENTRIES {
                self.live_console_entries.pop_front();
            }
            self.live_console_entries.push_back(LiveConsoleSqlEntry {
                run_id: run_id.clone(),
                config_id: ev.config_id.clone(),
                preparing: item.preparing,
                raw_parameters: item.raw_parameters,
                parsed_params: item.parsed_params,
                executable_sql: item.executable_sql,
                formatted_sql: item.formatted_sql,
                total_rows: item.total_rows,
            });
            inserted_new = true;
        }
        if inserted_new {
            let root = self.last_project_root.clone().unwrap_or_else(|| "/".into());
            self.update_status_bar(&root);
        }
    }

    fn resolve_project(&mut self, ctx: Option<&Invocation<'_>>) -> Option<Project> {
        if let Some(c) = ctx
            && let Some(p) = c.project()
        {
            if let Ok(r) = p.root() {
                self.last_project_root = Some(r);
            }
            return Some(p);
        }
        if let Some(c) = ctx
            && let Some(ed) = c.editor()
            && let Some(p) = host::project_of(&ed.path())
        {
            if let Ok(r) = p.root() {
                self.last_project_root = Some(r);
            }
            return Some(p);
        }
        if let Ok(list) = host::projects()
            && let Some(first) = list.into_iter().next()
        {
            if let Ok(r) = first.root() {
                self.last_project_root = Some(r);
            }
            return Some(first);
        }
        None
    }

    fn refresh_open_line_markers(&mut self, ctx: Option<&Invocation<'_>>) {
        if let Some(proj) = self.resolve_project(ctx) {
            let _ = proj.refresh_line_markers(None);
        }
    }

    fn ensure_project_scanned(&mut self, ctx: Option<&Invocation<'_>>) -> String {
        self.ensure_storage();
        if let Some(project) = self.resolve_project(ctx) {
            let root = project.root().unwrap_or_else(|_| "/".into());
            let already_scanned = self.cache.projects.get(&root).is_some_and(|m| m.scanned);
            if !already_scanned {
                scan_project(&mut self.cache, &project);
                let _ = project.refresh_line_markers(None);
            }
            self.sync_pasted_tables_into_model(&root);
            return root;
        }
        let root = self
            .last_project_root
            .clone()
            .unwrap_or_else(|| "/".to_owned());
        self.sync_pasted_tables_into_model(&root);
        root
    }

    fn sync_pasted_tables_into_model(&mut self, root: &str) {
        let model = self.cache.get_or_init(root);
        if model.synced_live_db_version != self.live_db_tables_version {
            model.live_db_tables.clear();
            for t in &self.live_db_tables {
                model
                    .live_db_tables
                    .insert(t.name.to_ascii_lowercase(), t.clone());
            }
            model.synced_live_db_version = self.live_db_tables_version;
            model.lookup_dirty = true;
        }
        if model.synced_pasted_version != self.pasted_tables_version {
            model.pasted_tables.clear();
            for t in &self.pasted_tables {
                model
                    .pasted_tables
                    .insert(t.name.to_ascii_lowercase(), t.clone());
            }
            model.synced_pasted_version = self.pasted_tables_version;
            model.lookup_dirty = true;
        }
    }

    fn upsert_live_db_tables(&mut self, root: &str, tables: Vec<DdlTable>) {
        if tables.is_empty() {
            return;
        }
        for t in tables {
            self.live_db_tables
                .retain(|existing| !existing.name.eq_ignore_ascii_case(&t.name));
            self.live_db_tables.push(t);
        }
        self.live_db_tables_version = self.live_db_tables_version.wrapping_add(1);
        self.sync_pasted_tables_into_model(root);
    }

    fn project_for_root(&self, root: &str) -> Option<Project> {
        host::projects()
            .ok()?
            .into_iter()
            .find(|p| p.root().ok().as_deref() == Some(root))
    }

    fn resolve_source_id_for_query(
        &self,
        proj: &Project,
        explicit_source_id: Option<&str>,
    ) -> Result<String, Error> {
        if let Some(sid) = explicit_source_id.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(sid.to_owned());
        }
        let sources = list_connected_sources(proj)?;
        match sources.len() {
            0 => Err(Error::Invalid(
                "No connected data source in OpenIDEA Database tool window. Connect a data source first.".into(),
            )),
            1 => Ok(sources[0].source_id.clone()),
            _ => Err(Error::Invalid(
                "Multiple connected data sources found; select a target `sourceId` first.".into(),
            )),
        }
    }

    fn resolve_fast_root(&self, path: &str) -> Option<String> {
        if let Some(last) = &self.last_project_root
            && path_within_root(last, path)
        {
            return Some(last.clone());
        }
        None
    }

    /// Updates ONLY the current file (plus at most 1 direct counterpart probe) so editor
    /// provider calls stay strictly bounded far below the host's 500ms edit_hard limit.
    fn ensure_doc_model(&mut self, path: &str, language: &str, text: &str) -> String {
        self.ensure_storage();
        if !is_provider_relevant(path, language, text) {
            let root = self
                .resolve_fast_root(path)
                .or_else(|| host::project_of(path).and_then(|p| p.root().ok()))
                .unwrap_or_else(|| self.cache.resolve_root_for_doc(path));
            if self
                .cache
                .projects
                .get(&root)
                .is_some_and(|m| m.files.contains_key(path))
            {
                self.cache.invalidate_file_path(&root, path);
            }
            return root;
        }
        let proj = host::project_of(path);
        let root = proj
            .as_ref()
            .and_then(|p| p.root().ok())
            .or_else(|| self.resolve_fast_root(path))
            .unwrap_or_else(|| self.cache.resolve_root_for_doc(path));
        if self.last_project_root.is_none() {
            self.last_project_root = Some(root.clone());
        }
        self.cache.update_file_lazy(&root, path, language, text);
        self.sync_pasted_tables_into_model(&root);
        if let Some(proj) = proj {
            hydrate_direct_counterpart(&mut self.cache, &proj, &root, path);
        }
        root
    }

    /// The `mybatis-pro` view is gated on `when` in plugin.toml; this sets the `javaProject`
    /// context key for projects without pom.xml/build.gradle. Re-checked per project root.
    fn refresh_java_project(&mut self, ctx: Option<&Invocation<'_>>) {
        let Some(project) = self.resolve_project(ctx) else {
            return;
        };
        let Ok(root) = project.root() else {
            return;
        };
        if self.java_project_root.as_deref() == Some(root.as_str()) {
            return;
        }
        let is_java = ["**/*.java", "**/*.kt"]
            .iter()
            .any(|glob| project.find_files(glob, 1).is_ok_and(|found| !found.is_empty()));
        self.java_project_root = Some(root);
        let _ = host::set_context(JAVA_PROJECT_KEY, is_java);
    }

    fn update_status_bar(&mut self, root: &str) {
        let model = self.cache.get_or_init(root);
        let m_count = model.mapper_count();
        let x_count = model.xml_count();
        let clamp_count = |n: usize| {
            if n > 99 {
                "99+".to_owned()
            } else {
                n.to_string()
            }
        };
        let badge = (self.last_error_count > 0).then(|| clamp_count(self.last_error_count));
        let _ = host::set_view_badge(VIEW_ID, badge.as_deref());
        let tab_tooltip = if self.last_error_count > 0 {
            Some(format!("{} MyBatis inspection error(s)", self.last_error_count))
        } else {
            None
        };
        let sql_count = self.live_console_entries.len();
        let sql_badge = (sql_count > 0).then(|| clamp_count(sql_count));
        let sql_tooltip = (sql_count > 0).then(|| format!("{sql_count} captured SQL log(s)"));
        for key in &self.open_web_tabs {
            if self.last_error_count > 0 {
                let _ = host::set_web_tab_badge(
                    VIEW_WEB_TAB,
                    key,
                    TabBadge::Danger,
                    badge.as_deref(),
                    tab_tooltip.as_deref(),
                );
            } else if sql_count > 0 {
                let _ = host::set_web_tab_badge(
                    VIEW_WEB_TAB,
                    key,
                    TabBadge::Accent,
                    sql_badge.as_deref(),
                    sql_tooltip.as_deref(),
                );
            } else {
                let _ = host::set_web_tab_badge(VIEW_WEB_TAB, key, TabBadge::None, None, None);
            }
        }
        host::set_status_item(
            STATUS_BAR_ID,
            &StatusItem {
                text: String::new(),
                tooltip: Some(format!(
                    "MyBatisCodeHelperPro — {m_count} Mappers, {x_count} XML files"
                )),
                command: Some("open".into()),
            },
        );
    }

    fn refresh_error_badge(&mut self, root: &str) {
        let model = self.cache.get_or_init(root);
        if model.scanned {
            self.last_error_count = inspect_project(model, None)
                .into_iter()
                .filter(|i| i.severity == "error")
                .count();
        } else {
            self.last_error_count = 0;
        }
        self.update_status_bar(root);
    }

    fn build_snapshot(&mut self, root: &str) -> Value {
        const MAX_SNAPSHOT_ITEMS: usize = 400;
        const MAX_BODY_CHARS: usize = 2048;

        fn truncate_text(s: &str, max_bytes: usize) -> String {
            if s.len() <= max_bytes {
                return s.to_owned();
            }
            let cut = s.floor_char_boundary(max_bytes);
            format!("{}...", &s[..cut])
        }

        let model = self.cache.get_or_init(root);
        let mut issues = inspect_project(model, None);
        self.last_error_count = issues.iter().filter(|i| i.severity == "error").count();
        issues.truncate(MAX_SNAPSHOT_ITEMS);

        let mappers: Vec<Value> = model
            .all_mappers()
            .into_iter()
            .take(MAX_SNAPSHOT_ITEMS)
            .map(|m| {
                json!({
                    "fqn": m.fqn,
                    "simpleName": m.simple_name,
                    "path": m.path,
                    "language": m.language,
                    "framework": m.framework.as_str(),
                    "entityType": m.entity_type,
                    "line": m.line,
                    "nameRange": m.name_range,
                    "methods": m.methods.into_iter().map(|mm| json!({
                        "name": mm.name,
                        "line": mm.line,
                        "returnType": mm.return_type,
                        "nameRange": mm.name_range,
                        "params": mm.params.into_iter().map(|p| json!({
                            "name": p.name,
                            "paramAnnotation": p.param_annotation,
                            "javaType": p.java_type,
                        })).collect::<Vec<_>>(),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();

        let xmls: Vec<Value> = model
            .all_xmls()
            .into_iter()
            .take(MAX_SNAPSHOT_ITEMS)
            .map(|x| {
                json!({
                    "path": x.path,
                    "namespace": x.namespace,
                    "statements": x.statements.into_iter().map(|s| json!({
                        "id": s.id,
                        "kind": s.kind.tag_name(),
                        "line": s.line,
                        "idRange": s.id_range,
                        "resultMap": s.result_map,
                        "resultType": s.result_type,
                        "rawBody": truncate_text(&s.raw_body, MAX_BODY_CHARS),
                    })).collect::<Vec<_>>(),
                    "resultMaps": x.result_maps.into_iter().map(|r| json!({
                        "id": r.id,
                        "typeName": r.type_name,
                    })).collect::<Vec<_>>(),
                    "sqlFragments": x.sql_fragments.into_iter().map(|f| json!({
                        "id": f.id,
                        "body": truncate_text(&f.body, MAX_BODY_CHARS),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();

        let entities: Vec<Value> = model
            .all_entities()
            .into_iter()
            .take(MAX_SNAPSHOT_ITEMS)
            .map(|e| {
                json!({
                    "fqn": e.fqn,
                    "simpleName": e.simple_name,
                    "path": e.path,
                    "tableName": e.table_name,
                    "fields": e.fields.into_iter().map(|f| json!({
                        "name": f.name,
                        "columnName": f.column_name,
                        "javaType": f.java_type,
                        "isPk": f.is_pk,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();

        let tables: Vec<Value> = model
            .all_tables()
            .into_iter()
            .take(MAX_SNAPSHOT_ITEMS)
            .map(|t| {
                json!({
                    "name": t.name,
                    "schema": t.schema,
                    "sourceId": t.source_id,
                    "catalog": t.catalog,
                    "dialect": t.dialect,
                    "comment": t.comment,
                    "source": t.source,
                    "columns": t.columns.into_iter().map(|c| json!({
                        "name": c.name,
                        "sqlType": c.sql_type,
                        "javaType": c.java_type,
                        "javaField": c.java_field,
                        "isPk": c.is_pk,
                        "nullable": c.nullable,
                        "comment": c.comment,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();

        let config = model.merged_config.sanitized();
        let detected_frameworks = model.detected_frameworks.clone();
        let connected_sources = self
            .project_for_root(root)
            .and_then(|p| list_connected_sources(&p).ok())
            .unwrap_or_default();

        let mcp_stdio = host::mcp_stdio_command();

        json!({
            "root": root,
            "detectedFrameworks": detected_frameworks,
            "connectedSources": connected_sources,
            "mappers": mappers,
            "xmlMappers": xmls,
            "entities": entities,
            "tables": tables,
            "issues": issues,
            "config": config,
            "templates": self.custom_templates,
            "aiPrompts": self.ai_prompts,
            "mcpStdioCommand": mcp_stdio,
            "defaultFramework": host::setting_string("defaultFramework").unwrap_or_else(|| "auto".into()),
            "defaultDialect": host::setting_string("defaultDialect").unwrap_or_else(|| "mysql".into()),
        })
    }

    fn post_panel_init_with_consume(&mut self, root: &str, consume_pending: bool) {
        let snapshot = self.build_snapshot(root);
        let pending = if consume_pending {
            self.pending_panel_action.take()
        } else {
            self.pending_panel_action.clone()
        };
        let payload = json!({
            "op": "init",
            "locale": effective_locale(),
            "pending": pending,
            "snapshot": snapshot,
        })
        .to_string();
        let _ = host::post_view_message(VIEW_ID, &payload);
        for key in &self.open_web_tabs {
            let _ = host::post_tab_message(VIEW_WEB_TAB, key, &payload);
        }
    }

    fn post_panel_init(&mut self, root: &str) {
        self.post_panel_init_with_consume(root, true);
    }

    fn open_panel_tab(&mut self, tab: &str, payload: Option<Value>, ctx: &Invocation) {
        self.pending_panel_action = Some(json!({
            "tab": tab,
            "payload": payload,
        }));
        let _ = host::reveal_view(VIEW_ID);
        let root = self.ensure_project_scanned(Some(ctx));
        let consume = self.panel_ready;
        self.post_panel_init_with_consume(&root, consume);
    }

    fn open_web_tab_view(
        &mut self,
        tab_key: &str,
        initial_tab: Option<&str>,
        ctx: &Invocation,
    ) -> Result<(), Error> {
        let was_open = self.open_web_tabs.iter().any(|k| k == tab_key);
        let mut wt = WebTab::new(VIEW_WEB_TAB, tab_key, "MyBatisCodeHelperPro");
        wt.placement = TabPlacement::BesideRight;
        if let Some(sub_tab) = initial_tab.filter(|s| !s.is_empty()) {
            wt.params = Some(json!({ "tab": sub_tab }).to_string());
            self.pending_web_tab_actions.insert(
                tab_key.to_owned(),
                json!({ "tab": sub_tab, "payload": Value::Null }),
            );
        }
        host::open_web_tab(&wt)?;
        if !was_open {
            self.open_web_tabs.push(tab_key.to_owned());
        }
        let root = self.ensure_project_scanned(Some(ctx));
        self.refresh_error_badge(&root);
        if was_open {
            let snapshot = self.build_snapshot(&root);
            let pending = self.pending_web_tab_actions.remove(tab_key);
            let payload = json!({
                "op": "init",
                "locale": effective_locale(),
                "pending": pending,
                "snapshot": snapshot,
            })
            .to_string();
            let _ = host::post_tab_message(VIEW_WEB_TAB, tab_key, &payload);
        }
        Ok(())
    }

    fn handle_rpc(&mut self, method: &str, params: &Value, ctx: &Invocation) -> Result<Value, Error> {
        let root = self.ensure_project_scanned(Some(ctx));
        match method {
            "getSnapshot" => Ok(self.build_snapshot(&root)),

            "refreshIndex" => {
                if let Some(proj) = self.resolve_project(Some(ctx)) {
                    scan_project(&mut self.cache, &proj);
                    let _ = proj.refresh_line_markers(None);
                }
                self.sync_pasted_tables_into_model(&root);
                self.refresh_error_badge(&root);
                Ok(self.build_snapshot(&root))
            }

            "openLocation" => {
                let path = params["path"]
                    .as_str()
                    .ok_or_else(|| Error::Invalid("Missing path".into()))?;
                let line = params["line"].as_u64().unwrap_or(0) as u32;
                let col = params["character"].as_u64().unwrap_or(0) as u32;
                host::open_location(path, line, col)?;
                Ok(json!({ "opened": true }))
            }

            "parseDdl" => {
                let ddl = params["ddl"]
                    .as_str()
                    .ok_or_else(|| Error::Invalid("Missing ddl".into()))?;
                let parsed = parse_ddl_tables(ddl, None, "pasted-ddl");
                if parsed.is_empty() {
                    return Err(Error::Invalid("No CREATE TABLE statements found in DDL".into()));
                }
                for t in &parsed {
                    self.pasted_tables
                        .retain(|x| !x.name.eq_ignore_ascii_case(&t.name));
                    self.pasted_tables.push(t.clone());
                }
                self.pasted_tables_version = self.pasted_tables_version.wrapping_add(1);
                self.persist_pasted_tables();
                self.sync_pasted_tables_into_model(&root);
                Ok(json!({ "tables": parsed, "allTables": self.cache.get_or_init(&root).all_tables() }))
            }

            "removePastedTable" => {
                let name = params["name"].as_str().unwrap_or_default();
                self.pasted_tables
                    .retain(|t| !t.name.eq_ignore_ascii_case(name));
                self.pasted_tables_version = self.pasted_tables_version.wrapping_add(1);
                self.persist_pasted_tables();
                self.sync_pasted_tables_into_model(&root);
                Ok(json!({ "tables": self.cache.get_or_init(&root).all_tables() }))
            }

            "generateCrud" => {
                let table_name = params["tableName"].as_str().unwrap_or_default();
                let ddl_opt = params["ddl"].as_str();
                let table = if let Some(ddl) = ddl_opt.filter(|s| !s.trim().is_empty()) {
                    parse_ddl_tables(ddl, None, "pasted-ddl")
                        .into_iter()
                        .next()
                        .ok_or_else(|| Error::Invalid("Invalid CREATE TABLE DDL".into()))?
                } else {
                    self.cache
                        .get_or_init(&root)
                        .resolve_table(table_name)
                        .ok_or_else(|| Error::NotFound(format!("Table `{table_name}` not found")))?
                };
                let cfg = crud_gen_config_from_params(params);
                let mut artifacts = generate_crud(&table, &cfg);
                if cfg.incremental_merge
                    && let Some(proj) = self.resolve_project(Some(ctx))
                {
                    apply_incremental_merge(&proj, &table, &cfg, &mut artifacts);
                }
                Ok(json!({ "artifacts": artifacts }))
            }

            "generateBatchCrud" => {
                let table_names: Vec<String> = params["tableNames"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default();
                let cfg = crud_gen_config_from_params(params);
                let all_tbls = self.cache.get_or_init(&root).all_tables();
                let selected: Vec<DdlTable> = if table_names.is_empty() {
                    all_tbls
                } else {
                    all_tbls
                        .into_iter()
                        .filter(|t| table_names.iter().any(|n| n.eq_ignore_ascii_case(&t.name)))
                        .collect()
                };
                let proj_opt = if cfg.incremental_merge {
                    self.resolve_project(Some(ctx))
                } else {
                    None
                };
                let mut artifacts = Vec::new();
                for tbl in &selected {
                    let mut table_artifacts = generate_crud(tbl, &cfg);
                    if let Some(proj) = &proj_opt {
                        apply_incremental_merge(proj, tbl, &cfg, &mut table_artifacts);
                    }
                    artifacts.extend(table_artifacts);
                }
                Ok(json!({ "artifacts": artifacts }))
            }

            "exportSchemaDocs" => {
                let mode = params["mode"].as_str().unwrap_or("markdown");
                let dialect = SqlDialect::from_str_loose(
                    params["dialect"].as_str().unwrap_or("mysql"),
                );
                let pkg = params["packageName"].as_str().unwrap_or("com.example");
                let model = self.cache.get_or_init(&root);
                let tables = model.all_tables();
                let mb_cfg = model.merged_config.without_password();
                let cfg = CrudGenConfig {
                    dialect,
                    package_name: pkg.to_owned(),
                    ..CrudGenConfig::default()
                };
                let content = match mode {
                    "ddl" => export_tables_ddl(&tables, dialect),
                    "mbg" => generate_mbg_config_xml(&tables, &cfg, &mb_cfg),
                    _ => export_tables_markdown(&tables),
                };
                Ok(json!({ "content": content, "tableCount": tables.len() }))
            }

            "writeArtifacts" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let arr = params["artifacts"]
                    .as_array()
                    .ok_or_else(|| Error::Invalid("Missing artifacts array".into()))?;
                let mut written = Vec::new();
                for item in arr {
                    let path = item["path"]
                        .as_str()
                        .ok_or_else(|| Error::Invalid("Artifact missing path".into()))?;
                    let content = item["content"]
                        .as_str()
                        .ok_or_else(|| Error::Invalid("Artifact missing content".into()))?;
                    if !is_safe_relative_project_path(path) {
                        return Err(Error::Invalid(format!("Unsafe path `{path}`")));
                    }
                    proj.write_file(path, content)?;
                    written.push(path.to_owned());
                }
                scan_project(&mut self.cache, &proj);
                self.sync_pasted_tables_into_model(&root);
                Ok(json!({ "written": written }))
            }

            "previewDiff" => {
                let path = params["path"].as_str().unwrap_or("Mapper.xml");
                let new_text = params["content"].as_str().unwrap_or("");
                let old_text = self
                    .resolve_project(Some(ctx))
                    .and_then(|p| p.read_file(path).ok())
                    .unwrap_or_default();
                host::open_diff(
                    &ContentDiff {
                        title: Some(format!("MyBatis Preview: {path}")),
                        left: old_text,
                        right: new_text.to_owned(),
                        left_label: Some("Existing".into()),
                        right_label: Some("Generated".into()),
                    },
                    Some(path),
                )?;
                Ok(json!({ "opened": true }))
            }

            "generateMethodSql" => {
                let method_name = params["methodName"].as_str().unwrap_or("");
                let entity_name = params["entityName"].as_str().unwrap_or("");
                let table_name = params["tableName"].as_str().unwrap_or("");
                let with_if = params["withIfTest"].as_bool().unwrap_or(true);
                let model = self.cache.get_or_init(&root);
                let entity = if entity_name.is_empty() {
                    None
                } else {
                    model.resolve_entity(entity_name)
                };
                let table = if !table_name.is_empty() {
                    model.resolve_table(table_name)
                } else {
                    entity
                        .as_ref()
                        .and_then(|e| model.resolve_table(&e.table_name))
                };
                let out = generate_sql_from_method_name(
                    method_name,
                    entity.as_ref(),
                    table.as_ref(),
                    with_if,
                )
                .ok_or_else(|| Error::Invalid(format!("Cannot parse method name `{method_name}`")))?;
                Ok(serde_json::to_value(out).unwrap_or(Value::Null))
            }

            "entityToDdl" => {
                let ename = params["entityName"].as_str().unwrap_or("");
                let dialect = SqlDialect::from_str_loose(
                    params["dialect"].as_str().unwrap_or("mysql"),
                );
                let model = self.cache.get_or_init(&root);
                let entity = model
                    .resolve_entity(ename)
                    .ok_or_else(|| Error::NotFound(format!("Entity `{ename}` not found")))?;
                let create_ddl = entity_to_ddl(&entity, dialect);
                let alter_ddl = model
                    .resolve_table(&entity.table_name)
                    .map(|t| entity_diff_alter_ddl(&entity, &t, dialect))
                    .unwrap_or_default();
                Ok(json!({ "createDdl": create_ddl, "alterDdl": alter_ddl }))
            }

            "schemaDiff" => {
                let old_ddl = params["oldDdl"].as_str().unwrap_or("");
                let new_ddl = params["newDdl"].as_str().unwrap_or("");
                let dialect = SqlDialect::from_str_loose(
                    params["dialect"].as_str().unwrap_or("mysql"),
                );
                let diff_sql = diff_ddl_schemas(old_ddl, new_ddl, dialect);
                Ok(json!({ "diffSql": diff_sql }))
            }

            "sqlToMybatis" => {
                let sql = params["sql"].as_str().unwrap_or("");
                let pkg = params["packageName"].as_str().unwrap_or("com.example");
                let result_name = params["resultName"].as_str().unwrap_or("QueryResultVO");
                let tables = self.cache.get_or_init(&root).all_tables();
                let artifacts = sql_to_mybatis(sql, pkg, result_name, &tables);
                Ok(json!({ "artifacts": artifacts }))
            }

            "buildJoinQuery" => {
                let spec = JoinTableSpec {
                    main_table: params["mainTable"].as_str().unwrap_or("sys_user").into(),
                    main_alias: params["mainAlias"].as_str().unwrap_or("u").into(),
                    join_table: params["joinTable"].as_str().unwrap_or("sys_role").into(),
                    join_alias: params["joinAlias"].as_str().unwrap_or("r").into(),
                    join_type: params["joinType"].as_str().unwrap_or("LEFT JOIN").into(),
                    on_left_col: params["onLeftCol"].as_str().unwrap_or("role_id").into(),
                    on_right_col: params["onRightCol"].as_str().unwrap_or("id").into(),
                    relation: params["relation"].as_str().unwrap_or("association").into(),
                    property_name: params["propertyName"].as_str().unwrap_or("role").into(),
                    dialect: params["dialect"].as_str().map(SqlDialect::from_str_loose),
                };
                let pkg = params["packageName"].as_str().unwrap_or("com.example");
                let model = self.cache.get_or_init(&root);
                let mt = model.resolve_table(&spec.main_table);
                let jt = model.resolve_table(&spec.join_table);
                let xml = build_join_query(&spec, mt.as_ref(), jt.as_ref(), pkg);
                Ok(json!({ "xml": xml }))
            }

            "generateTestCase" => {
                let mapper_fqn = params["mapperFqn"].as_str().unwrap_or("");
                let method_name = params["methodName"].as_str();
                let pure_mybatis = params["pureMybatis"].as_bool().unwrap_or(true);
                let shared_config = params["sharedConfig"].as_bool().unwrap_or(true);
                let proj = self.resolve_project(Some(ctx));
                let shared_cfg_path = "src/test/resources/mybatisTestConfiguration.xml";
                let existing_shared = proj
                    .as_ref()
                    .and_then(|p| p.read_file(shared_cfg_path).ok());
                let model = self.cache.get_or_init(&root);
                let mapper = model
                    .all_mappers()
                    .into_iter()
                    .find(|m| m.fqn == mapper_fqn || m.simple_name == mapper_fqn)
                    .ok_or_else(|| Error::NotFound(format!("Mapper `{mapper_fqn}` not found")))?;
                let xml_resource = model
                    .all_xmls()
                    .into_iter()
                    .find(|x| x.namespace == mapper.fqn)
                    .map(|x| {
                        x.path
                            .split("src/main/resources/")
                            .nth(1)
                            .unwrap_or(&x.path)
                            .to_owned()
                    });
                let cfg = model.merged_config.without_password();
                let method = method_name.and_then(|mn| mapper.methods.iter().find(|mm| mm.name == mn));
                let code = generate_mapper_testcase(&mapper, method, pure_mybatis);
                let shared_config_xml = if pure_mybatis && shared_config {
                    Some(generate_or_merge_shared_test_config(
                        existing_shared.as_deref(),
                        &mapper.fqn,
                        xml_resource.as_deref(),
                        &cfg,
                    ))
                } else {
                    None
                };
                Ok(json!({
                    "code": code,
                    "sharedConfigPath": shared_cfg_path,
                    "sharedConfigXml": shared_config_xml
                }))
            }

            "exportAiSkill" => {
                let client = params["client"].as_str().unwrap_or("codex");
                let write = params["write"].as_bool().unwrap_or(false);
                let (rel_path, content) = {
                    let model = self.cache.get_or_init(&root);
                    render_client_ai_skill(client, model)
                };
                if write
                    && let Some(proj) = self.resolve_project(Some(ctx))
                {
                    proj.write_file(&rel_path, &content)?;
                }
                Ok(json!({ "path": rel_path, "content": content, "written": write }))
            }

            "generateMockData" => {
                let tname = params["tableName"].as_str().unwrap_or("");
                let rows = params["rowCount"].as_u64().unwrap_or(5) as usize;
                let dialect = SqlDialect::from_str_loose(
                    params["dialect"].as_str().unwrap_or("mysql"),
                );
                let model = self.cache.get_or_init(&root);
                let tbl = model
                    .resolve_table(tname)
                    .ok_or_else(|| Error::NotFound(format!("Table `{tname}` not found")))?;
                let sql = generate_mock_inserts(&tbl, rows, dialect);
                Ok(json!({ "sql": sql }))
            }

            "convertSqlLog" => {
                let log = params["log"].as_str().unwrap_or("");
                let dialect = SqlDialect::from_str_loose(
                    params["dialect"].as_str().unwrap_or("mysql"),
                );
                let ignored_raw = params["ignoredTables"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| host::setting_string("ignoredLogTables"))
                    .unwrap_or_default();
                let ignored: Vec<String> = ignored_raw
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                let entries = convert_mybatis_logs_filtered(log, dialect, &ignored);
                let summary = summarize_sql_logs(&entries);
                Ok(json!({ "entries": entries, "summary": summary }))
            }

            "readClipboardLog" => {
                let clip = host::read_clipboard()?;
                let text = clip.text.unwrap_or_default();
                let dialect = SqlDialect::from_str_loose(
                    params["dialect"].as_str().unwrap_or("mysql"),
                );
                let ignored_raw = params["ignoredTables"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| host::setting_string("ignoredLogTables"))
                    .unwrap_or_default();
                let ignored: Vec<String> = ignored_raw
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                let entries = convert_mybatis_logs_filtered(&text, dialect, &ignored);
                let summary = summarize_sql_logs(&entries);
                Ok(json!({ "raw": text, "entries": entries, "summary": summary }))
            }

            "pollAgentLogs" => {
                // Legacy RPC kept as a compatibility alias for IDE-private `run.output` live SQL capture.
                let entries: Vec<Value> = self
                    .live_console_entries
                    .iter()
                    .enumerate()
                    .map(|(idx, e)| {
                        json!({
                            "id": idx + 1,
                            "preparing": e.preparing,
                            "parameters": e.raw_parameters,
                            "executableSql": e.executable_sql,
                            "totalRows": e.total_rows,
                        })
                    })
                    .collect();
                Ok(json!({ "entries": entries }))
            }

            "clearAgentLogs" => {
                let had = usize::from(!self.live_console_entries.is_empty());
                self.live_console_entries.clear();
                self.live_console_runs.clear();
                self.update_status_bar(&root);
                Ok(json!({ "clearedPorts": had }))
            }

            "evaluateDynamicSql" => {
                let ns = params["namespace"].as_str().unwrap_or("");
                let stmt_id = params["statementId"].as_str().unwrap_or("");
                let snippet = params["xmlSnippet"].as_str();
                let eval_params = params.get("params").cloned().unwrap_or_else(|| json!({}));
                let model = self.cache.get_or_init(&root);
                let all_xmls = model.all_xmls();
                let res = if let Some(raw) = snippet.filter(|s| !s.trim().is_empty()) {
                    evaluate_dynamic_sql(raw, &eval_params, None, &all_xmls)
                } else {
                    let xml = all_xmls
                        .iter()
                        .find(|x| x.namespace == ns)
                        .ok_or_else(|| Error::NotFound(format!("XML `{ns}` not found")))?;
                    let st = xml
                        .statements
                        .iter()
                        .find(|s| s.id == stmt_id)
                        .ok_or_else(|| Error::NotFound(format!("Statement `{stmt_id}` not found")))?;
                    evaluate_dynamic_sql(&st.raw_body, &eval_params, Some(xml), &all_xmls)
                };
                Ok(serde_json::to_value(res).unwrap_or(Value::Null))
            }

            "renderAiPrompt" => {
                let template_id = params["templateId"].as_str().unwrap_or("");
                let table_name = params["tableName"].as_str().unwrap_or("");
                let custom_body = params["body"].as_str();
                let model = self.cache.get_or_init(&root);
                let tbl = model
                    .resolve_table(table_name)
                    .ok_or_else(|| Error::NotFound(format!("Table `{table_name}` not found")))?;
                let tpl_body = if let Some(b) = custom_body {
                    b.to_owned()
                } else {
                    self.ai_prompts
                        .iter()
                        .chain(self.custom_templates.iter())
                        .find(|t| t.id == template_id)
                        .map(|t| t.body.clone())
                        .unwrap_or_default()
                };
                let cols_json: Vec<Value> = tbl
                    .columns
                    .iter()
                    .map(|c| {
                        json!({
                            "columnName": c.name,
                            "fieldName": c.java_field,
                            "sqlType": c.sql_type,
                            "javaType": c.java_type,
                            "nullable": c.nullable,
                            "isPk": c.is_pk,
                            "comment": c.comment,
                        })
                    })
                    .collect();
                let table_info = tbl
                    .columns
                    .iter()
                    .map(|c| format!("{} {} ({})", c.name, c.sql_type, c.comment))
                    .collect::<Vec<_>>()
                    .join("\n");
                let ctx_val = json!({
                    "tableName": tbl.name,
                    "entityName": crate::text_util::snake_to_pascal(&tbl.name),
                    "tableComment": tbl.comment,
                    "tableColumns": cols_json,
                    "currentTableInfo": table_info,
                });
                let rendered = render_template(&tpl_body, &ctx_val);
                Ok(json!({ "rendered": rendered }))
            }

            "saveTemplate" => {
                let id = params["id"].as_str().unwrap_or("").trim().to_owned();
                let name = params["name"].as_str().unwrap_or("Custom Template").to_owned();
                let kind = params["kind"].as_str().unwrap_or("codegen").to_owned();
                let body = params["body"].as_str().unwrap_or("").to_owned();
                if id.is_empty() {
                    return Err(Error::Invalid("Template id cannot be empty".into()));
                }
                let item = CustomTemplate { id: id.clone(), name, kind: kind.clone(), body };
                let target_vec = if kind == "prompt" {
                    &mut self.ai_prompts
                } else {
                    &mut self.custom_templates
                };
                if let Some(existing) = target_vec.iter_mut().find(|t| t.id == id) {
                    *existing = item;
                } else {
                    target_vec.push(item);
                }
                self.persist_templates();
                Ok(json!({ "templates": self.custom_templates, "aiPrompts": self.ai_prompts }))
            }

            "copyText" => {
                let text = params["text"].as_str().unwrap_or("");
                host::copy_to_clipboard(text)?;
                Ok(json!({ "copied": true }))
            }

            "syncDatasource" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let cfg = self.cache.get_or_init(&root).merged_config.clone();
                let ds_id = sync_datasource_to_openidea(&proj, &cfg)?;
                Ok(json!({ "id": ds_id }))
            }

            "listConnectedSources" => {
                let Some(proj) = self.resolve_project(Some(ctx)) else {
                    return Ok(json!({ "sources": [] }));
                };
                match list_connected_sources(&proj) {
                    Ok(sources) => Ok(json!({ "sources": sources })),
                    Err(Error::Denied(msg)) => Ok(json!({
                        "sources": [],
                        "denied": true,
                        "message": msg,
                    })),
                    Err(e) => Err(e),
                }
            }

            "listDatabaseSchemas" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let source_id = params["sourceId"]
                    .as_str()
                    .ok_or_else(|| Error::Invalid("Missing `sourceId`".into()))?;
                let schemas = list_database_schemas(&proj, source_id)?;
                Ok(json!({ "schemas": schemas }))
            }

            "listDatabaseTables" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let source_id = params["sourceId"]
                    .as_str()
                    .ok_or_else(|| Error::Invalid("Missing `sourceId`".into()))?;
                let schema = params["schema"].as_str().unwrap_or("");
                let tables = list_database_tables(&proj, source_id, schema)?;
                Ok(json!({ "tables": tables }))
            }

            "syncLiveSchemas" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let source_id = params["sourceId"].as_str();
                let schema = params["schema"].as_str();
                let table_names: Option<Vec<String>> = params
                    .get("tableNames")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    });
                let max_tables = params["maxTables"].as_u64().unwrap_or(100) as usize;
                let report = sync_connected_database_schemas(
                    &proj,
                    source_id,
                    schema,
                    table_names.as_deref(),
                    max_tables,
                )?;
                let synced_count = report.tables.len();
                self.upsert_live_db_tables(&root, report.tables);
                Ok(json!({
                    "syncedCount": synced_count,
                    "sourcesScanned": report.sources_scanned,
                    "schemasScanned": report.schemas_scanned,
                    "truncated": report.truncated,
                    "snapshot": self.build_snapshot(&root),
                }))
            }

            "executeSql" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let raw_sql = params["sql"]
                    .as_str()
                    .ok_or_else(|| Error::Invalid("Missing `sql`".into()))?;
                let source_id =
                    self.resolve_source_id_for_query(&proj, params["sourceId"].as_str())?;
                let schema = params["schema"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(db) = schema
                    && db.contains(':')
                {
                    return Err(Error::Invalid(
                        "Invalid schema name (must be a database from the data source)".into(),
                    ));
                }
                let explain = params["explain"].as_bool().unwrap_or(false);
                let final_sql = if explain {
                    let driver = list_connected_sources(&proj)
                        .ok()
                        .and_then(|list| {
                            list.into_iter()
                                .find(|s| s.source_id == source_id)
                                .map(|s| s.driver)
                        })
                        .unwrap_or_else(|| "mysql".into());
                    build_explain_sql(raw_sql, &driver)
                } else {
                    raw_sql.trim().to_owned()
                };
                let max_rows = params["maxRows"].as_u64().map(|n| n as u32);
                // `<source_id>:<database>` is the host's per-database connection target
                // (ide_db splits it back into source + database and selects the database on
                // the connection), so a MySQL source without a default database can still run.
                let exec_source = match schema {
                    Some(db) => format!("{source_id}:{db}"),
                    None => source_id.clone(),
                };
                let result = match execute_database_sql(&proj, &exec_source, &final_sql, max_rows) {
                    Ok(result) => result,
                    Err(e) if schema.is_some() && is_unconnected_target_error(&e.to_string()) => {
                        // The per-database target has no live connection yet — open the IDE's
                        // native query console with the database selected and the SQL prefilled.
                        open_database_console(&proj, &source_id, Some(&final_sql), schema)?;
                        let mut val = json!({
                            "columns": [],
                            "rows": [],
                            "affected": null,
                            "hasMore": false,
                            "elapsedMs": 0,
                            "openedInConsole": true,
                        });
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("executedSql".into(), json!(final_sql));
                            obj.insert("sourceId".into(), json!(exec_source));
                            if let Some(db) = schema {
                                obj.insert("schema".into(), json!(db));
                            }
                        }
                        return Ok(val);
                    }
                    Err(e) => return Err(e),
                };
                let mut val = serde_json::to_value(result).unwrap_or(Value::Null);
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("executedSql".into(), json!(final_sql));
                    obj.insert("sourceId".into(), json!(exec_source));
                    if let Some(db) = schema {
                        obj.insert("schema".into(), json!(db));
                    }
                }
                Ok(val)
            }

            "listDbSchemas" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let source_id = params["sourceId"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::Invalid("Missing `sourceId`".into()))?;
                let mut schemas = list_database_schemas(&proj, source_id)?;
                schemas.truncate(500);
                Ok(json!({ "schemas": schemas }))
            }

            "sendToOutput" => {
                let channel = params["channel"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("MyBatis SQL Log");
                let text = params["text"].as_str().unwrap_or("");
                if params["clear"].as_bool().unwrap_or(true) {
                    let _ = host::output_clear(channel);
                }
                host::output_append(channel, text)?;
                let _ = host::output_reveal(channel);
                Ok(json!({ "channel": channel, "sent": true }))
            }

            "syncEntityWithDb" => {
                let ename = params["entityName"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::Invalid("Missing `entityName`".into()))?;
                let dialect = SqlDialect::from_str_loose(
                    params["dialect"].as_str().unwrap_or("mysql"),
                );
                let proj_opt = self.resolve_project(Some(ctx));
                let model = self.cache.get_or_init(&root);
                let entity = model
                    .resolve_entity(ename)
                    .ok_or_else(|| Error::NotFound(format!("Entity `{ename}` not found")))?;
                let target_table_name = params["tableName"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&entity.table_name);
                let table = model.resolve_table(target_table_name).ok_or_else(|| {
                    Error::NotFound(format!(
                        "Table `{target_table_name}` not found (sync Live DB schemas or import DDL first)"
                    ))
                })?;

                let existing_src = proj_opt
                    .as_ref()
                    .and_then(|p| p.read_file(&entity.path).ok())
                    .or_else(|| model.raw_source_for(&entity.path).map(str::to_owned))
                    .unwrap_or_default();
                let merged_entity = if existing_src.is_empty() {
                    String::new()
                } else {
                    merge_incremental_entity(&existing_src, &table)
                };
                let alter_ddl = entity_diff_alter_ddl(&entity, &table, dialect);

                let missing_in_entity: Vec<String> = table
                    .columns
                    .iter()
                    .filter(|col| {
                        !entity.fields.iter().any(|f| {
                            f.column_name.eq_ignore_ascii_case(&col.name)
                                || f.name.eq_ignore_ascii_case(&col.java_field)
                        })
                    })
                    .map(|col| format!("{} ({})", col.name, col.java_type))
                    .collect();
                let missing_in_db: Vec<String> = entity
                    .fields
                    .iter()
                    .filter(|f| f.exist)
                    .filter(|f| {
                        !table.columns.iter().any(|col| {
                            col.name.eq_ignore_ascii_case(&f.column_name)
                                || col.name.eq_ignore_ascii_case(&f.name)
                        })
                    })
                    .map(|f| format!("{} -> {}", f.name, f.column_name))
                    .collect();

                if params["openDiff"].as_bool().unwrap_or(false) && !merged_entity.is_empty() {
                    let _ = host::open_diff(
                        &ContentDiff {
                            title: Some(format!("{} ↔ DB `{}`", entity.simple_name, table.name)),
                            left: existing_src,
                            right: merged_entity.clone(),
                            left_label: Some("Current Entity".into()),
                            right_label: Some("Merged with DB Schema".into()),
                        },
                        Some(&entity.path),
                    );
                }

                Ok(json!({
                    "entityPath": entity.path,
                    "entityName": entity.simple_name,
                    "tableName": table.name,
                    "tableSource": table.source,
                    "missingInEntity": missing_in_entity,
                    "missingInDb": missing_in_db,
                    "mergedEntity": merged_entity,
                    "alterDdl": alter_ddl,
                }))
            }

            "getLiveConsoleLogs" => {
                let dialect = SqlDialect::from_str_loose(
                    params["dialect"].as_str().unwrap_or("mysql"),
                );
                let ignored: Vec<String> = params["ignoredTables"]
                    .as_str()
                    .unwrap_or("")
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                let mut entries = Vec::new();
                for e in self.live_console_entries.iter().rev() {
                    let raw = format!(
                        "==>  Preparing: {}\n==> Parameters: {}",
                        e.preparing, e.raw_parameters
                    );
                    if let Some(mut conv) =
                        convert_mybatis_logs_filtered(&raw, dialect, &ignored).into_iter().next()
                    {
                        conv.total_rows = e.total_rows;
                        let mut val = serde_json::to_value(&conv).unwrap_or(Value::Null);
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert("runId".into(), json!(e.run_id));
                            if let Some(cid) = &e.config_id {
                                obj.insert("configId".into(), json!(cid));
                            }
                        }
                        entries.push(val);
                    }
                }
                Ok(json!({
                    "entries": entries,
                    "runCount": self.live_console_runs.len(),
                }))
            }

            "clearLiveConsoleLogs" => {
                self.live_console_runs.clear();
                self.live_console_entries.clear();
                let root = self.last_project_root.clone().unwrap_or_else(|| "/".into());
                self.update_status_bar(&root);
                Ok(json!({ "cleared": true }))
            }

            "openInDbConsole" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let source_id =
                    self.resolve_source_id_for_query(&proj, params["sourceId"].as_str())?;
                let sql = params["sql"].as_str().map(str::trim).filter(|s| !s.is_empty());
                let schema = params["schema"].as_str().map(str::trim).filter(|s| !s.is_empty());
                open_database_console(&proj, &source_id, sql, schema)?;
                Ok(json!({ "opened": true, "sourceId": source_id }))
            }

            "openDbTableData" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let table = params["table"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::Invalid("Missing `table`".into()))?;
                let explicit_source_id = params["sourceId"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let cached_live = if let Some(sid) = explicit_source_id {
                    self.live_db_tables.iter().find(|t| {
                        t.name.eq_ignore_ascii_case(table)
                            && t.source_id.as_deref() == Some(sid)
                    })
                } else {
                    self.live_db_tables
                        .iter()
                        .find(|t| t.name.eq_ignore_ascii_case(table))
                };
                let source_id = self.resolve_source_id_for_query(
                    &proj,
                    explicit_source_id
                        .or_else(|| cached_live.and_then(|t| t.source_id.as_deref())),
                )?;
                let matching_live = cached_live
                    .filter(|t| t.source_id.as_deref() == Some(source_id.as_str()));
                let catalog = params["catalog"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| matching_live.and_then(|t| t.catalog.clone()));
                let schema = params["schema"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| matching_live.and_then(|t| t.schema.clone()))
                    .unwrap_or_default();
                let tbl_ref = DatabaseTableRef {
                    source_id: source_id.clone(),
                    catalog,
                    schema,
                    table: table.to_owned(),
                };
                open_database_table_data(&proj, &tbl_ref)?;
                Ok(json!({ "opened": true, "sourceId": source_id, "table": table }))
            }

            "openInTab" => {
                let tab = params["tab"].as_str();
                self.open_web_tab_view("main", tab, ctx)?;
                Ok(json!({ "opened": true }))
            }

            "startAgentTask" => {
                let prompt = params["prompt"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::Invalid("Missing `prompt`".into()))?;
                let mut candidates: Vec<String> = Vec::new();
                if let Some(explicit) = params["provider"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    candidates.push(explicit.to_owned());
                }
                if let Some(configured) = host::setting_string("agentProvider")
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    && !candidates.iter().any(|c| c == &configured)
                {
                    candidates.push(configured);
                }
                for fallback in ["claude", "codex", "gemini", "opencode"] {
                    if !candidates.iter().any(|c| c == fallback) {
                        candidates.push(fallback.to_owned());
                    }
                }

                let mut last_err: Option<String> = None;
                for candidate in candidates {
                    let task = NewTask {
                        provider: candidate.clone(),
                        prompt: prompt.to_owned(),
                        fork: None,
                    };
                    match host::start_agent_task(&task) {
                        Ok(task_id) => {
                            return Ok(json!({
                                "started": true,
                                "taskId": task_id,
                                "provider": candidate,
                                "copiedFallback": false,
                            }));
                        }
                        Err(Error::Denied(msg)) => {
                            let _ = host::copy_to_clipboard(prompt);
                            let _ = host::open_permissions();
                            return Ok(json!({
                                "started": false,
                                "copiedFallback": true,
                                "permissionDenied": true,
                                "error": format!("Denied({msg})"),
                            }));
                        }
                        Err(Error::Invalid(reason)) => {
                            last_err = Some(reason);
                        }
                        Err(other) => {
                            last_err = Some(format!("{other:?}"));
                            break;
                        }
                    }
                }
                let _ = host::copy_to_clipboard(prompt);
                Ok(json!({
                    "started": false,
                    "copiedFallback": true,
                    "error": last_err.unwrap_or_else(|| "unavailable".into()),
                }))
            }

            _ => Err(Error::NotFound(format!("Unknown RPC method `{method}`"))),
        }
    }
}

impl Plugin for MyBatisPlugin {
    fn activate(&mut self, _ctx: &Context) -> Result<(), Error> {
        self.ensure_storage();
        let _ = host::subscribe(EventKind::FilesChanged);
        let _ = host::subscribe(EventKind::FileSaved);
        let _ = host::subscribe(EventKind::SettingsChanged);
        let _ = host::subscribe(EventKind::EditorFocused);
        let _ = host::subscribe(EventKind::RunOutput);
        let _ = host::subscribe(EventKind::BuildSynced);
        let _ = host::subscribe(EventKind::JavaClassesRedefined);
        let _ = host::subscribe(EventKind::ProjectClosed);
        self.sync_console_rules();
        self.refresh_java_project(None);
        if let Some(root) = self.last_project_root.clone() {
            self.update_status_bar(&root);
        }
        Ok(())
    }

    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        self.ensure_storage();
        match id {
            "open" | "open-mappers" => {
                self.open_panel_tab("mappers", None, ctx);
                Ok(None)
            }
            "open-in-tab" => {
                self.open_web_tab_view("main", None, ctx)?;
                Ok(None)
            }
            "open-codegen" | "generate-crud" => {
                self.open_panel_tab("codegen", None, ctx);
                Ok(None)
            }
            "open-sql-log" => {
                self.open_panel_tab("sqllog", None, ctx);
                Ok(None)
            }
            "open-dynamic-sql" => {
                self.open_panel_tab("dynamicsql", None, ctx);
                Ok(None)
            }
            "open-ai-mcp" => {
                self.open_panel_tab("aimcp", None, ctx);
                Ok(None)
            }
            "refresh-index" => {
                if let Some(proj) = self.resolve_project(Some(ctx)) {
                    let root = scan_project(&mut self.cache, &proj);
                    self.sync_pasted_tables_into_model(&root);
                    self.refresh_error_badge(&root);
                    let _ = proj.refresh_line_markers(None);
                    host::notify(
                        NotificationLevel::Info,
                        "MyBatisCodeHelperPro",
                        "Refreshed MyBatis project index.",
                    );
                }
                Ok(None)
            }
            "generate-sql-from-method" => {
                let editor = ctx
                    .editor()
                    .ok_or_else(|| Error::Invalid("Focus a Mapper Java/Kotlin file first".into()))?;
                let doc = editor.document()?;
                let ed_path = editor.path();
                let sels = editor.selections()?;
                let caret = sels
                    .first()
                    .map(|s| s.start)
                    .unwrap_or(Position::new(0, 0));
                let root = self.ensure_project_scanned(Some(ctx));
                let model = self.cache.get_or_init(&root);
                let mapper = model
                    .all_mappers()
                    .into_iter()
                    .find(|m| m.path == ed_path)
                    .ok_or_else(|| Error::Invalid("Current file is not a MyBatis Mapper".into()))?;
                let method = mapper
                    .methods
                    .iter()
                    .find(|m| position_contains(m.full_range, caret) || m.line == caret.line)
                    .cloned();
                let method_name = if let Some(m) = &method {
                    m.name.clone()
                } else if let Some((_, _, word)) = {
                    let li = crate::text_util::LineIndex::new(&doc.text);
                    li.offset(&doc.text, caret)
                        .and_then(|off| ident_word_at(&doc.text, off))
                } {
                    word.to_owned()
                } else {
                    return Err(Error::Invalid("Place caret on a Mapper method name".into()));
                };
                let entity = mapper
                    .entity_type
                    .as_deref()
                    .and_then(|et| model.resolve_entity(et));
                let table = entity
                    .as_ref()
                    .and_then(|e| model.resolve_table(&e.table_name));
                let out = generate_sql_from_method_name(
                    &method_name,
                    entity.as_ref(),
                    table.as_ref(),
                    true,
                )
                .ok_or_else(|| Error::Invalid(format!("Cannot derive SQL from `{method_name}`")))?;

                if let Some(xml) = model.xmls_for_namespace(&mapper.fqn).into_iter().next().cloned()
                    && let Some(proj) = self.resolve_project(Some(ctx))
                    && let Ok(xml_text) = proj.read_file(&xml.path)
                    && let Some(edit) = insert_xml_statement_edit(&xml_text, &xml, &out.xml_statement)
                {
                    let updated = apply_single_edit(&xml_text, &edit);
                    let _ = host::open_diff(
                        &ContentDiff {
                            title: Some(format!("Generate XML for {method_name}")),
                            left: xml_text,
                            right: updated,
                            left_label: Some("Current XML".into()),
                            right_label: Some("With Generated Statement".into()),
                        },
                        Some(&xml.path),
                    );
                } else {
                    let _ = host::open_content_tab(&ContentTab {
                        key: format!("mybatis-method-sql-{method_name}"),
                        title: format!("{method_name}.xml"),
                        file_name: Some(format!("{method_name}.xml")),
                        language: Some("xml".into()),
                        content: format!("{}\n\n{}", out.java_signature, out.xml_statement),
                        read_only: false,
                        actions: Vec::new(),
                    });
                }
                Ok(None)
            }
            "generate-ddl-from-entity" => {
                let editor = ctx
                    .editor()
                    .ok_or_else(|| Error::Invalid("Focus an Entity Java/Kotlin file first".into()))?;
                let doc = editor.document()?;
                let ed_path = editor.path();
                let ed_lang = editor.language();
                let root = self.ensure_doc_model(&ed_path, &ed_lang, &doc.text);
                let dialect = SqlDialect::from_str_loose(
                    host::setting_string("defaultDialect")
                        .as_deref()
                        .unwrap_or("mysql"),
                );
                let model = self.cache.get_or_init(&root);
                let entity = model
                    .file_entities(&ed_path)
                    .first()
                    .cloned()
                    .or_else(|| {
                        let (_, entities) = parse_jvm_source(&ed_path, &doc.text, &ed_lang);
                        entities.into_iter().next()
                    })
                    .ok_or_else(|| Error::Invalid("No Entity class found in current file".into()))?;
                let ddl = entity_to_ddl(&entity, dialect);
                let _ = host::copy_to_clipboard(&ddl);
                host::open_content_tab(&ContentTab {
                    key: format!("mybatis-ddl-{}", entity.simple_name),
                    title: format!("{}.sql", entity.table_name),
                    file_name: Some(format!("{}.sql", entity.table_name)),
                    language: Some("sql".into()),
                    content: ddl,
                    read_only: false,
                    actions: Vec::new(),
                })?;
                Ok(None)
            }
            "sql-to-mybatis" => {
                self.open_panel_tab(
                    "codegen",
                    Some(json!({ "subTab": "sql2mybatis", "sql": arg })),
                    ctx,
                );
                Ok(None)
            }
            "generate-testcase" => {
                let editor = ctx
                    .editor()
                    .ok_or_else(|| Error::Invalid("Focus a Mapper file first".into()))?;
                let ed_path = editor.path();
                let root = self.ensure_project_scanned(Some(ctx));
                let model = self.cache.get_or_init(&root);
                let mapper = model
                    .file_mappers(&ed_path)
                    .first()
                    .cloned()
                    .ok_or_else(|| Error::Invalid("Current file is not a Mapper".into()))?;
                let code = generate_mapper_testcase(&mapper, None, true);
                host::open_content_tab(&ContentTab {
                    key: format!("mybatis-test-{}", mapper.simple_name),
                    title: format!("{}Test.java", mapper.simple_name),
                    file_name: Some(format!("{}Test.java", mapper.simple_name)),
                    language: Some("java".into()),
                    content: code,
                    read_only: false,
                    actions: Vec::new(),
                })?;
                Ok(None)
            }
            "convert-clipboard-log" => {
                let clip = host::read_clipboard()?;
                let raw = clip.text.unwrap_or_default();
                let dialect = SqlDialect::from_str_loose(
                    host::setting_string("defaultDialect")
                        .as_deref()
                        .unwrap_or("mysql"),
                );
                let entries = convert_mybatis_logs(&raw, dialect);
                if entries.is_empty() {
                    self.open_panel_tab("sqllog", Some(json!({ "rawLog": raw })), ctx);
                    return Ok(None);
                }
                let combined = entries
                    .iter()
                    .map(|e| format!("-- Rows: {}\n{};", e.total_rows.map(|r| r.to_string()).unwrap_or_else(|| "?".into()), e.formatted_sql))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let _ = host::copy_to_clipboard(&combined);
                host::open_content_tab(&ContentTab {
                    key: "mybatis-restored-sql".into(),
                    title: "Restored SQL.sql".into(),
                    file_name: Some("RestoredSQL.sql".into()),
                    language: Some("sql".into()),
                    content: combined,
                    read_only: false,
                    actions: Vec::new(),
                })?;
                Ok(None)
            }
            "evaluate-statement-at-caret" => {
                if let Some(a) = arg
                    && let Some((ns, sid)) = a.split_once('#')
                {
                    let root = self.ensure_project_scanned(Some(ctx));
                    let stmt_body = {
                        let model = self.cache.get_or_init(&root);
                        model
                            .all_xmls()
                            .into_iter()
                            .find(|x| x.namespace == ns || x.namespace.ends_with(&format!(".{ns}")))
                            .and_then(|xml| {
                                xml.statements
                                    .into_iter()
                                    .find(|s| s.id == sid)
                                    .map(|s| s.raw_body)
                            })
                    };
                    let mut payload = json!({ "namespace": ns, "statementId": sid });
                    if let Some(body) = stmt_body {
                        payload["xmlSnippet"] = json!(body);
                    }
                    self.open_panel_tab("dynamicsql", Some(payload), ctx);
                    return Ok(None);
                }
                if let Some(editor) = ctx.editor()
                    && let Ok(doc) = editor.document()
                    && let Ok(sels) = editor.selections()
                {
                    let ed_path = editor.path();
                    let ed_lang = editor.language();
                    let caret = sels.first().map(|s| s.start).unwrap_or(Position::new(0, 0));
                    let root = self.ensure_doc_model(&ed_path, &ed_lang, &doc.text);
                    let target_stmt = {
                        let model = self.cache.get_or_init(&root);
                        model.file_xml(&ed_path).and_then(|xml| {
                            xml.statements
                                .iter()
                                .find(|s| position_contains(s.full_range, caret))
                                .map(|stmt| {
                                    (
                                        xml.namespace.clone(),
                                        stmt.id.clone(),
                                        stmt.raw_body.clone(),
                                    )
                                })
                        })
                    };
                    if let Some((ns, stmt_id, raw_body)) = target_stmt {
                        self.open_panel_tab(
                            "dynamicsql",
                            Some(json!({
                                "namespace": ns,
                                "statementId": stmt_id,
                                "xmlSnippet": raw_body,
                            })),
                            ctx,
                        );
                        return Ok(None);
                    }
                }
                self.open_panel_tab("dynamicsql", None, ctx);
                Ok(None)
            }
            "add-param-annotations" => {
                let editor = ctx
                    .editor()
                    .ok_or_else(|| Error::Invalid("Focus a Mapper file first".into()))?;
                let doc = editor.document()?;
                let ed_path = editor.path();
                let ed_lang = editor.language();
                let sels = editor.selections()?;
                let caret = sels.first().map(|s| s.start).unwrap_or(Position::new(0, 0));
                let root = self.ensure_doc_model(&ed_path, &ed_lang, &doc.text);
                let model = self.cache.get_or_init(&root);
                let mapper = model
                    .file_mappers(&ed_path)
                    .first()
                    .ok_or_else(|| Error::Invalid("Current file is not a Mapper".into()))?;
                let method = mapper
                    .methods
                    .iter()
                    .find(|m| position_contains(m.full_range, caret) || m.line == caret.line)
                    .ok_or_else(|| Error::Invalid("Place caret inside a Mapper method".into()))?;
                if let Some(edits) =
                    add_param_annotations_edit(&doc.text, method, ed_lang == "kotlin")
                {
                    editor.apply_edits(doc.version, &edits)?;
                }
                Ok(None)
            }
            "format-mapper-xml" => {
                let mode = host::setting_string("xmlFormatMode")
                    .map(|s| crate::formatter::XmlFormatMode::from_str_loose(&s))
                    .unwrap_or(crate::formatter::XmlFormatMode::Full);
                let ctx_paths = resolve_context_paths(ctx, arg);
                let focused_path = ctx.editor().map(|e| e.path());
                if let Some(target_path) = ctx_paths.first()
                    && focused_path.as_deref() != Some(target_path.as_str())
                {
                    if detect_language_from_path(target_path) != "xml" {
                        return Err(Error::Invalid("Selected file is not an XML file".into()));
                    }
                    let proj = self
                        .resolve_project(Some(ctx))
                        .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                    let text = proj.read_file(target_path)?;
                    let edits = crate::formatter::format_mybatis_xml_with_mode(
                        &text,
                        None,
                        FormatOptions {
                            tab_size: 4,
                            insert_spaces: true,
                        },
                        mode,
                    );
                    if let Some(edit) = edits.into_iter().next() {
                        let updated = apply_single_edit(&text, &edit);
                        proj.write_file(target_path, &updated)?;
                    }
                    return Ok(None);
                }

                let editor = ctx
                    .editor()
                    .ok_or_else(|| Error::Invalid("Focus a Mapper XML file first".into()))?;
                let doc = editor.document()?;
                if editor.language() != "xml" {
                    return Err(Error::Invalid("Active editor is not a Mapper XML file".into()));
                }
                let sel_range = editor
                    .selections()
                    .ok()
                    .and_then(|sels| sels.into_iter().next())
                    .filter(|r| r.start != r.end);
                let edits = crate::formatter::format_mybatis_xml_with_mode(
                    &doc.text,
                    sel_range,
                    FormatOptions {
                        tab_size: 4,
                        insert_spaces: true,
                    },
                    mode,
                );
                if !edits.is_empty() {
                    editor.apply_edits(doc.version, &edits)?;
                }
                Ok(None)
            }
            "migrate-annotation-xml" => {
                let editor = ctx
                    .editor()
                    .ok_or_else(|| Error::Invalid("Focus a Mapper file first".into()))?;
                let doc = editor.document()?;
                let ed_path = editor.path();
                let ed_lang = editor.language();
                let sels = editor.selections()?;
                let caret = sels.first().map(|s| s.start).unwrap_or(Position::new(0, 0));
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self.resolve_project(Some(ctx));

                if ed_lang == "xml" {
                    let (stmt_opt, xml_ns) = {
                        let model = self.cache.get_or_init(&root);
                        let xml = model
                            .all_xmls()
                            .into_iter()
                            .find(|x| x.path == ed_path)
                            .ok_or_else(|| Error::Invalid("Active XML is not a parsed MyBatis Mapper".into()))?;
                        let st = xml
                            .statements
                            .iter()
                            .find(|s| position_contains(s.full_range, caret) || s.line == caret.line)
                            .cloned()
                            .ok_or_else(|| Error::Invalid("Place caret inside an XML statement".into()))?;
                        (st, xml.namespace)
                    };
                    let clean_sql = xml_to_annotation_sql(&stmt_opt).ok_or_else(|| {
                        Error::Invalid(
                            "Dynamic XML statement with <if>/<where>/<foreach>/<include> cannot be migrated to annotation"
                                .into(),
                        )
                    })?;
                    let mapper = {
                        let model = self.cache.get_or_init(&root);
                        model
                            .all_mappers()
                            .into_iter()
                            .find(|m| m.fqn == xml_ns)
                            .ok_or_else(|| {
                                Error::Invalid(format!("Mapper interface `{xml_ns}` not found"))
                            })?
                    };
                    let method = mapper
                        .methods
                        .iter()
                        .find(|m| m.name == stmt_opt.id)
                        .ok_or_else(|| {
                            Error::Invalid(format!("Method `{}` not found on {}", stmt_opt.id, mapper.simple_name))
                        })?;
                    let m_text = proj
                        .as_ref()
                        .and_then(|p| p.read_file(&mapper.path).ok())
                        .ok_or_else(|| Error::Invalid(format!("Cannot read {}", mapper.path)))?;
                    let ann_edit = insert_sql_annotation_edit(
                        &m_text,
                        method,
                        stmt_opt.kind,
                        &clean_sql,
                        mapper.language == "kotlin",
                    )
                    .ok_or_else(|| Error::Invalid("Method already has an SQL annotation".into()))?;
                    let updated_mapper = apply_single_edit(&m_text, &ann_edit);
                    if let Some(p) = &proj {
                        p.write_file(&mapper.path, &updated_mapper)?;
                    } else {
                        let _ = host::copy_to_clipboard(&ann_edit.text);
                    }
                    editor.apply_edits(
                        doc.version,
                        &[openidea_plugin::TextEdit {
                            range: stmt_opt.full_range,
                            text: String::new(),
                        }],
                    )?;
                    host::notify(
                        NotificationLevel::Info,
                        "MyBatisCodeHelperPro",
                        &format!(
                            "Moved `{}` from XML to annotation on `{}`.",
                            stmt_opt.id, mapper.simple_name
                        ),
                    );
                    return Ok(None);
                }

                let model = self.cache.get_or_init(&root);
                let mapper = model
                    .all_mappers()
                    .into_iter()
                    .find(|m| m.path == ed_path)
                    .ok_or_else(|| Error::Invalid("Focus a Java/Kotlin Mapper method with @Select/@Insert/@Update/@Delete".into()))?;
                let method = mapper
                    .methods
                    .iter()
                    .find(|m| position_contains(m.full_range, caret) || m.line == caret.line)
                    .ok_or_else(|| Error::Invalid("Place caret on a Mapper method".into()))?;
                let (edit, stmt_xml) = annotation_to_xml_edit(&doc.text, method).ok_or_else(|| {
                    Error::Invalid("Method has no inline @Select/@Insert/@Update/@Delete SQL".into())
                })?;
                editor.apply_edits(doc.version, &[edit])?;
                let _ = host::copy_to_clipboard(&stmt_xml);
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisCodeHelperPro",
                    "Removed SQL annotation and copied generated XML statement to clipboard.",
                );
                Ok(None)
            }
            "sync-datasource" => {
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let cfg = self.cache.get_or_init(&root).merged_config.clone();
                sync_datasource_to_openidea(&proj, &cfg)?;
                Ok(None)
            }
            "sync-database-schemas" => {
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a trusted project first".into()))?;
                let report = sync_connected_database_schemas(&proj, None, None, None, 100)?;
                let count = report.tables.len();
                self.upsert_live_db_tables(&root, report.tables);
                self.post_panel_init(&root);
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisCodeHelperPro",
                    &if count == 0 {
                        "No connected database tables found. Connect a data source in the Database tool window first.".into()
                    } else {
                        format!(
                            "Synced {count} live table schema(s) from {} source(s).",
                            report.sources_scanned
                        )
                    },
                );
                Ok(None)
            }
            "import-db-table-schema" | "generate-crud-from-db-table" => {
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a trusted project first".into()))?;
                let raw = arg.ok_or_else(|| {
                    Error::Invalid("Select one or more tables from the Database tool window".into())
                })?;
                let parsed: Value =
                    serde_json::from_str(raw).map_err(|e| Error::Invalid(e.to_string()))?;
                let entries: Vec<DbContextTableArg> =
                    serde_json::from_value(parsed["tables"].clone())
                        .map_err(|e| Error::Invalid(e.to_string()))?;
                if entries.is_empty() {
                    return Err(Error::Invalid("No database tables selected".into()));
                }
                let mut imported = Vec::with_capacity(entries.len());
                for entry in &entries {
                    let tbl_ref = DatabaseTableRef {
                        source_id: entry.source_id.clone(),
                        catalog: entry.catalog.clone(),
                        schema: entry.schema.clone(),
                        table: entry.table.clone(),
                    };
                    let tbl = inspect_database_table(
                        &proj,
                        &tbl_ref,
                        &entry.driver,
                        &entry.source_id,
                    )?;
                    imported.push(tbl);
                }
                let table_names: Vec<String> = imported.iter().map(|t| t.name.clone()).collect();
                let first_name = table_names[0].clone();
                let first_dialect = imported[0].dialect.as_str().to_owned();
                let count = imported.len();
                self.upsert_live_db_tables(&root, imported);
                if id == "generate-crud-from-db-table" {
                    self.open_panel_tab(
                        "codegen",
                        Some(json!({
                            "subTab": "crud",
                            "selectedTable": first_name,
                            "selectedTables": table_names,
                            "dialect": first_dialect,
                        })),
                        ctx,
                    );
                } else {
                    self.post_panel_init(&root);
                    host::notify(
                        NotificationLevel::Info,
                        "MyBatisCodeHelperPro",
                        &format!("Imported {count} database table schema(s) into MyBatis index."),
                    );
                }
                Ok(None)
            }
            "sync-entity-with-db" => {
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let ctx_paths = resolve_context_paths(ctx, arg);
                let (ed_path, ed_text, ed_lang) = if let Some(p) = ctx_paths.first() {
                    let text = proj.read_file(p)?;
                    (p.clone(), text, detect_language_from_path(p).to_owned())
                } else {
                    let editor = ctx
                        .editor()
                        .ok_or_else(|| Error::Invalid("Focus an Entity Java/Kotlin file first".into()))?;
                    let doc = editor.document()?;
                    (editor.path(), doc.text, editor.language())
                };
                self.cache.update_file_lazy(&root, &ed_path, &ed_lang, &ed_text);
                let model = self.cache.get_or_init(&root);
                let entity = model
                    .file_entities(&ed_path)
                    .first()
                    .cloned()
                    .or_else(|| {
                        let (_, entities) = parse_jvm_source(&ed_path, &ed_text, &ed_lang);
                        entities.into_iter().next()
                    })
                    .ok_or_else(|| Error::Invalid("No Entity class found in target file".into()))?;
                let tbl = model.resolve_table(&entity.table_name).ok_or_else(|| {
                    Error::NotFound(format!(
                        "No live DB or DDL schema found for table `{}`; sync Live DB schemas first",
                        entity.table_name
                    ))
                })?;
                let dialect = tbl.dialect;
                let merged = merge_incremental_entity(&ed_text, &tbl);
                let alter_ddl = entity_diff_alter_ddl(&entity, &tbl, dialect);
                if merged != ed_text {
                    let _ = host::open_diff(
                        &ContentDiff {
                            title: Some(format!("{} ↔ DB `{}`", entity.simple_name, tbl.name)),
                            left: ed_text,
                            right: merged,
                            left_label: Some("Current Entity".into()),
                            right_label: Some("Merged DB Columns".into()),
                        },
                        Some(&ed_path),
                    );
                }
                if !alter_ddl.trim().is_empty() && !alter_ddl.trim_start().starts_with("--") {
                    let _ = host::output_clear("MyBatis Schema Diff");
                    let _ = host::output_append("MyBatis Schema Diff", &format!("{alter_ddl}\n"));
                    let _ = host::output_reveal("MyBatis Schema Diff");
                }
                Ok(None)
            }
            "generate-crud-from-sql-file" => {
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let ctx_paths = resolve_context_paths(ctx, arg);
                let sql_path = ctx_paths
                    .into_iter()
                    .find(|p| detect_language_from_path(p) == "sql")
                    .or_else(|| {
                        ctx.editor()
                            .filter(|e| e.language() == "sql")
                            .map(|e| e.path())
                    })
                    .ok_or_else(|| Error::Invalid("Select or open a .sql DDL file first".into()))?;
                let text = proj.read_file(&sql_path)?;
                let parsed = parse_ddl_tables(&text, Some(&sql_path), "project-sql");
                if parsed.is_empty() {
                    return Err(Error::Invalid(format!(
                        "No CREATE TABLE statements found in `{sql_path}`"
                    )));
                }
                let table_names: Vec<String> = parsed.iter().map(|t| t.name.clone()).collect();
                let first_name = table_names[0].clone();
                let first_dialect = parsed[0].dialect.as_str().to_owned();
                for t in &parsed {
                    self.pasted_tables
                        .retain(|x| !x.name.eq_ignore_ascii_case(&t.name));
                    self.pasted_tables.push(t.clone());
                }
                self.pasted_tables_version = self.pasted_tables_version.wrapping_add(1);
                self.persist_pasted_tables();
                self.sync_pasted_tables_into_model(&root);
                self.open_panel_tab(
                    "codegen",
                    Some(json!({
                        "subTab": "crud",
                        "selectedTable": first_name,
                        "selectedTables": table_names,
                        "dialect": first_dialect,
                    })),
                    ctx,
                );
                Ok(None)
            }
            "toggle-console-highlight" => {
                self.ensure_storage();
                let next = !self.is_console_highlighting_enabled();
                self.console_highlight_override = Some(next);
                let _ = host::storage::set(
                    STORAGE_CONSOLE_HIGHLIGHT,
                    if next { "true" } else { "false" },
                );
                self.sync_console_rules();
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisCodeHelperPro",
                    if next {
                        "MyBatis SQL console highlighting enabled."
                    } else {
                        "MyBatis SQL console highlighting disabled."
                    },
                );
                Ok(None)
            }
            "export-ai-skill" => {
                let client = arg.unwrap_or("codex");
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a project first".into()))?;
                let (rel_path, content) = {
                    let model = self.cache.get_or_init(&root);
                    render_client_ai_skill(client, model)
                };
                proj.write_file(&rel_path, &content)?;
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisCodeHelperPro",
                    &format!("Exported AI Skill to `{rel_path}`."),
                );
                Ok(Some(rel_path))
            }
            "jump-to-counterpart" => {
                if let Some(a) = arg
                    && let Some((_kind, rest)) = a.split_once(':')
                    && let Some((path, line_s)) = rest.rsplit_once('#')
                {
                    let line = line_s.parse::<u32>().unwrap_or(0);
                    host::open_location(path, line, 0)?;
                    return Ok(None);
                }
                let ctx_paths = resolve_context_paths(ctx, arg);
                if let Some(target_path) = ctx_paths.first()
                    && ctx.editor().map(|e| e.path()).as_deref() != Some(target_path.as_str())
                    && let Some(proj) = self.resolve_project(Some(ctx))
                    && let Ok(text) = proj.read_file(target_path)
                {
                    let lang = detect_language_from_path(target_path).to_owned();
                    let root = self.ensure_doc_model(target_path, &lang, &text);
                    let model = self.cache.get_or_init(&root);
                    let target = if lang == "xml" {
                        model.file_xml(target_path).and_then(|x| {
                            model
                                .mappers_for_fqn(&x.namespace)
                                .into_iter()
                                .next()
                                .map(|m| (m.path.clone(), m.line))
                        })
                    } else {
                        model.file_mappers(target_path).first().and_then(|m| {
                            model
                                .xmls_for_namespace(&m.fqn)
                                .into_iter()
                                .next()
                                .map(|x| (x.path.clone(), x.namespace_range.start.line))
                        })
                    };
                    if let Some((dest_path, dest_line)) = target {
                        host::open_location(&dest_path, dest_line, 0)?;
                    }
                    return Ok(None);
                }
                if let Some(editor) = ctx.editor()
                    && let Ok(doc) = editor.document()
                    && let Ok(sels) = editor.selections()
                {
                    let ed_path = editor.path();
                    let ed_lang = editor.language();
                    let caret = sels.first().map(|s| s.start).unwrap_or(Position::new(0, 0));
                    let root = self.ensure_doc_model(&ed_path, &ed_lang, &doc.text);
                    let model = self.cache.get_or_init(&root);
                    let pdoc = ProviderDoc {
                        path: ed_path.clone(),
                        language: ed_lang.clone(),
                        version: doc.version,
                        text: doc.text,
                    };
                    if let Some(loc) = provide_definition(model, &pdoc, caret).into_iter().next() {
                        host::open_location(&loc.path, loc.range.start.line, loc.range.start.character)?;
                    } else {
                        let fallback = if ed_lang == "xml" {
                            model.file_xml(&ed_path).and_then(|x| {
                                model
                                    .mappers_for_fqn(&x.namespace)
                                    .into_iter()
                                    .next()
                                    .map(|m| (m.path.clone(), m.line))
                            })
                        } else {
                            model.file_mappers(&ed_path).first().and_then(|m| {
                                model
                                    .xmls_for_namespace(&m.fqn)
                                    .into_iter()
                                    .next()
                                    .map(|x| (x.path.clone(), x.namespace_range.start.line))
                            })
                        };
                        if let Some((dest_path, dest_line)) = fallback {
                            host::open_location(&dest_path, dest_line, 0)?;
                        }
                    }
                }
                Ok(None)
            }
            "console-link-restore-sql" => {
                let clicked_val = arg
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .unwrap_or(Value::Null);
                let matched_text = clicked_val["text"]
                    .as_str()
                    .or_else(|| clicked_val["line"].as_str())
                    .or(arg)
                    .unwrap_or("")
                    .trim();
                let clicked_prep = extract_preparing_line(matched_text)
                    .unwrap_or_else(|| matched_text.to_owned());

                let matched_entry = self
                    .live_console_entries
                    .iter()
                    .rev()
                    .find(|e| {
                        !clicked_prep.is_empty()
                            && (e.preparing == clicked_prep
                                || e.preparing.contains(&clicked_prep)
                                || clicked_prep.contains(&e.preparing))
                    })
                    .cloned();

                let (raw_log, entries): (String, Vec<ParsedSqlLogEntry>) =
                    if let Some(e) = matched_entry {
                        let raw = format!(
                            "==>  Preparing: {}\n==> Parameters: {}",
                            e.preparing, e.raw_parameters
                        );
                        let converted = convert_mybatis_logs(&raw, SqlDialect::MySql);
                        (raw, converted)
                    } else if !clicked_prep.is_empty() {
                        let raw = format!("==>  Preparing: {clicked_prep}");
                        let converted = convert_mybatis_logs(&raw, SqlDialect::MySql);
                        (raw, converted)
                    } else {
                        (String::new(), Vec::new())
                    };

                self.open_panel_tab(
                    "sqllog",
                    Some(json!({
                        "rawLog": raw_log,
                        "entries": entries,
                        "source": "console-link",
                    })),
                    ctx,
                );
                Ok(None)
            }
            "console-link-jump-statement" => {
                let clicked_val = arg
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .unwrap_or(Value::Null);
                let matched_text = clicked_val["text"]
                    .as_str()
                    .or(arg)
                    .unwrap_or("")
                    .trim();
                let (ns, stmt_id) = matched_text.rsplit_once('.').ok_or_else(|| {
                    Error::Invalid(format!(
                        "Expected `<MapperFQN>.<method>` console link text, got `{matched_text}`"
                    ))
                })?;
                let root = self.ensure_project_scanned(Some(ctx));
                let model = self.cache.get_or_init(&root);
                if let Some(xml) = model.xmls_for_namespace(ns).into_iter().next()
                    && let Some(stmt) = xml.statements.iter().find(|s| s.id == stmt_id)
                {
                    host::open_location(&xml.path, stmt.id_range.start.line, stmt.id_range.start.character)?;
                    return Ok(None);
                }
                if let Some(mapper) = model.mappers_for_fqn(ns).into_iter().next()
                    && let Some(method) = mapper.methods.iter().find(|m| m.name == stmt_id)
                {
                    host::open_location(
                        &mapper.path,
                        method.name_range.start.line,
                        method.name_range.start.character,
                    )?;
                    return Ok(None);
                }
                Err(Error::NotFound(format!(
                    "No MyBatis statement or method found for `{ns}.{stmt_id}`"
                )))
            }
            "sync-db-source-schemas" | "open-db-console-for-source" => {
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a trusted project first".into()))?;
                let raw = arg.ok_or_else(|| {
                    Error::Invalid("Select a data source from the Database tool window".into())
                })?;
                let parsed: Value =
                    serde_json::from_str(raw).map_err(|e| Error::Invalid(e.to_string()))?;
                let sources: Vec<DbContextSourceArg> =
                    serde_json::from_value(parsed["sources"].clone())
                        .map_err(|e| Error::Invalid(e.to_string()))?;
                let first = sources.first().ok_or_else(|| {
                    Error::Invalid("No database data source selected".into())
                })?;
                if id == "open-db-console-for-source" {
                    open_database_console(&proj, &first.source_id, None, None)?;
                    return Ok(None);
                }
                let report = sync_connected_database_schemas(
                    &proj,
                    Some(&first.source_id),
                    None,
                    None,
                    100,
                )?;
                let table_count = report.tables.len();
                self.upsert_live_db_tables(&root, report.tables);
                self.post_panel_init(&root);
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisCodeHelperPro",
                    &format!("Synced {table_count} table(s) from data source `{}`.", first.name),
                );
                Ok(None)
            }
            "sync-db-schema-tables" | "open-db-console-for-schema" => {
                let root = self.ensure_project_scanned(Some(ctx));
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a trusted project first".into()))?;
                let raw = arg.ok_or_else(|| {
                    Error::Invalid("Select a schema from the Database tool window".into())
                })?;
                let parsed: Value =
                    serde_json::from_str(raw).map_err(|e| Error::Invalid(e.to_string()))?;
                let schemas: Vec<DbContextSchemaArg> =
                    serde_json::from_value(parsed["schemas"].clone())
                        .map_err(|e| Error::Invalid(e.to_string()))?;
                let first = schemas.first().ok_or_else(|| {
                    Error::Invalid("No database schema selected".into())
                })?;
                if id == "open-db-console-for-schema" {
                    open_database_console(
                        &proj,
                        &first.source_id,
                        None,
                        (!first.schema.is_empty()).then_some(first.schema.as_str()),
                    )?;
                    return Ok(None);
                }
                let report = sync_connected_database_schemas(
                    &proj,
                    Some(&first.source_id),
                    Some(&first.schema),
                    None,
                    100,
                )?;
                let table_count = report.tables.len();
                self.upsert_live_db_tables(&root, report.tables);
                self.post_panel_init(&root);
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisCodeHelperPro",
                    &format!("Synced {table_count} table(s) from schema `{}`.", first.schema),
                );
                Ok(None)
            }
            "open-db-table-data" | "open-db-console-for-table" => {
                let proj = self
                    .resolve_project(Some(ctx))
                    .ok_or_else(|| Error::Invalid("Open a trusted project first".into()))?;
                let raw = arg.ok_or_else(|| {
                    Error::Invalid("Select a table from the Database tool window".into())
                })?;
                let parsed: Value =
                    serde_json::from_str(raw).map_err(|e| Error::Invalid(e.to_string()))?;
                let entries: Vec<DbContextTableArg> =
                    serde_json::from_value(parsed["tables"].clone())
                        .map_err(|e| Error::Invalid(e.to_string()))?;
                let first = entries.first().ok_or_else(|| {
                    Error::Invalid("No database table selected".into())
                })?;
                if id == "open-db-table-data" {
                    let tbl_ref = DatabaseTableRef {
                        source_id: first.source_id.clone(),
                        catalog: first.catalog.clone(),
                        schema: first.schema.clone(),
                        table: first.table.clone(),
                    };
                    open_database_table_data(&proj, &tbl_ref)?;
                } else {
                    let sql = if first.schema.is_empty() {
                        format!("SELECT * FROM {} LIMIT 100;", first.table)
                    } else {
                        format!("SELECT * FROM {}.{} LIMIT 100;", first.schema, first.table)
                    };
                    open_database_console(
                        &proj,
                        &first.source_id,
                        Some(&sql),
                        (!first.schema.is_empty()).then_some(first.schema.as_str()),
                    )?;
                }
                Ok(None)
            }
            "copy-db-column-result-mapping" => {
                let raw = arg.ok_or_else(|| {
                    Error::Invalid("Select one or more columns from the Database tool window".into())
                })?;
                let parsed: Value =
                    serde_json::from_str(raw).map_err(|e| Error::Invalid(e.to_string()))?;
                let columns: Vec<DbContextColumnArg> =
                    serde_json::from_value(parsed["columns"].clone())
                        .map_err(|e| Error::Invalid(e.to_string()))?;
                if columns.is_empty() {
                    return Err(Error::Invalid("No database columns selected".into()));
                }
                let lines: Vec<String> = columns
                    .iter()
                    .map(|c| {
                        let tag = if c.primary_key { "id" } else { "result" };
                        let prop = snake_to_camel(&c.column);
                        let (sql_ty, _, _) = parse_sql_type_str(&c.type_name);
                        let _ = sql_type_to_java(&sql_ty, None, None);
                        let jdbc_ty = sql_type_to_mybatis_jdbc_type(&sql_ty);
                        format!(
                            "<{tag} column=\"{}\" property=\"{prop}\" jdbcType=\"{jdbc_ty}\"/>",
                            c.column
                        )
                    })
                    .collect();
                let xml_snippet = lines.join("\n");
                let _ = host::copy_to_clipboard(&xml_snippet);
                host::notify(
                    NotificationLevel::Info,
                    "MyBatisCodeHelperPro",
                    &format!(
                        "Copied {} MyBatis <result> mapping line(s) for `{}`.",
                        lines.len(),
                        columns[0].table
                    ),
                );
                Ok(Some(xml_snippet))
            }
            _ => Err(Error::NotFound(format!("Unknown command `{id}`"))),
        }
    }

    fn handle_events(&mut self, events: &[Event], ctx: &Invocation) {
        self.ensure_storage();
        for ev in events {
            match ev {
                Event::Other { kind, .. } if kind == "settings-changed" => {
                    self.sync_console_rules();
                    self.refresh_open_line_markers(Some(ctx));
                    if let Some(root) = self.last_project_root.clone() {
                        self.post_panel_init(&root);
                    }
                }
                Event::Other { kind, data } if kind == "run-output" => {
                    if let Ok(run_ev) = serde_json::from_str::<RunOutputEvent>(data) {
                        self.capture_run_output_chunk(run_ev);
                    }
                }
                Event::Other { kind, data }
                    if kind == "build-synced" || kind == "java-classes-redefined" =>
                {
                    let sync_failed = kind == "build-synced"
                        && serde_json::from_str::<Value>(data)
                            .ok()
                            .and_then(|v| v.get("ok").and_then(Value::as_bool))
                            == Some(false);
                    if sync_failed {
                        continue;
                    }
                    if let Some(proj) = self.resolve_project(Some(ctx))
                        && let Ok(root) = proj.root()
                    {
                        if let Some(m) = self.cache.projects.get_mut(&root) {
                            m.scanned = false;
                        }
                        let scanned_root = scan_project(&mut self.cache, &proj);
                        self.sync_pasted_tables_into_model(&scanned_root);
                        self.refresh_error_badge(&scanned_root);
                        let _ = proj.refresh_line_markers(None);
                        self.post_panel_init(&scanned_root);
                    } else if let Some(root) = self.last_project_root.clone() {
                        if let Some(m) = self.cache.projects.get_mut(&root) {
                            m.scanned = false;
                        }
                        self.refresh_error_badge(&root);
                        self.post_panel_init(&root);
                    }
                }
                Event::FileSaved(path) => {
                    if should_index_path(path)
                        && let Some(proj) = self.resolve_project(Some(ctx))
                        && let Ok(root) = proj.root()
                        && let Ok(text) = proj.read_file(path)
                    {
                        self.cache.update_file_lazy(
                            &root,
                            path,
                            detect_language_from_path(path),
                            &text,
                        );
                        self.sync_pasted_tables_into_model(&root);
                        self.update_status_bar(&root);
                    }
                }
                Event::FilesChanged(fc) => {
                    let root = self
                        .resolve_project(Some(ctx))
                        .and_then(|p| p.root().ok())
                        .or_else(|| self.last_project_root.clone())
                        .unwrap_or_else(|| "/".into());
                    let total = fc.created.len() + fc.modified.len() + fc.removed.len();
                    if total > 50 {
                        for p in fc.created.iter().chain(&fc.modified).chain(&fc.removed) {
                            self.cache.invalidate_file_path(&root, p);
                        }
                        if let Some(m) = self.cache.projects.get_mut(&root) {
                            m.scanned = false;
                        }
                    } else {
                        for p in &fc.removed {
                            self.cache.invalidate_file_path(&root, p);
                        }
                        if let Some(proj) = self.resolve_project(Some(ctx)) {
                            for p in fc.created.iter().chain(&fc.modified) {
                                if should_index_path(p)
                                    && let Ok(text) = proj.read_file(p)
                                {
                                    self.cache.update_file_lazy(
                                        &root,
                                        p,
                                        detect_language_from_path(p),
                                        &text,
                                    );
                                }
                            }
                        }
                        self.sync_pasted_tables_into_model(&root);
                    }
                    self.update_status_bar(&root);
                }
                Event::ProjectClosed(closed_root) => {
                    self.transient_view_states
                        .retain(|(root, _), _| root != closed_root);
                    if self.java_project_root.as_deref() == Some(closed_root.as_str()) {
                        self.java_project_root = None;
                    }
                }
                Event::EditorFocused(Some(path)) => {
                    if let Some(p) = host::project_of(path)
                        && let Ok(root) = p.root()
                    {
                        self.last_project_root = Some(root.clone());
                        self.refresh_java_project(Some(ctx));
                        self.update_status_bar(&root);
                    }
                }
                Event::Other { kind, data } if kind == "task-cancelled" => {
                    let task_id = serde_json::from_str::<String>(data)
                        .unwrap_or_else(|_| data.trim().trim_matches('"').to_owned());
                    if !task_id.is_empty() {
                        self.cancelled_tasks.insert(task_id.clone());
                        host::log(
                            LogLevel::Info,
                            &format!("MyBatis background task cancelled: {task_id}"),
                        );
                        if let Some(root) = self.last_project_root.clone() {
                            self.update_status_bar(&root);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

impl Views for MyBatisPlugin {
    fn render(
        &mut self,
        _view: &str,
        _viewport: Option<Viewport>,
        _ctx: &Invocation,
    ) -> Result<View, Error> {
        Ok(View::message("MyBatisCodeHelperPro"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        if view == VIEW_ID {
            if let ViewEvent::Message(raw) = event
                && let Ok(msg) = serde_json::from_str::<Value>(&raw)
            {
                let op = msg["op"].as_str().unwrap_or("");
                if op == "ready" {
                    self.panel_ready = true;
                    let had_pending = self.pending_panel_action.is_some();
                    let root = self.ensure_project_scanned(Some(ctx));
                    self.post_panel_init(&root);
                    if !had_pending
                        && let Some(state) = self
                            .transient_view_states
                            .get(&(root, VIEW_ID.to_owned()))
                    {
                        let _ = host::post_view_message(
                            VIEW_ID,
                            &json!({ "op": "restore", "state": state }).to_string(),
                        );
                    }
                } else if op == "state" {
                    if let Some(state) = msg.get("state").filter(|v| v.is_object())
                        && state.to_string().len() <= 16_384
                    {
                        let root = self
                            .resolve_project(Some(ctx))
                            .and_then(|p| p.root().ok())
                            .or_else(|| self.last_project_root.clone())
                            .unwrap_or_else(|| "/".into());
                        self.transient_view_states
                            .insert((root, VIEW_ID.to_owned()), state.clone());
                    }
                } else if op == "rpc" {
                    let id = msg["id"].as_u64().unwrap_or(0);
                    let method = msg["method"].as_str().unwrap_or("");
                    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                    let reply = match self.handle_rpc(method, &params, ctx) {
                        Ok(data) => json!({ "op": "rpc-result", "id": id, "ok": true, "data": data }),
                        Err(e) => {
                            json!({ "op": "rpc-result", "id": id, "ok": false, "error": format!("{e}") })
                        }
                    };
                    let _ = host::post_view_message(VIEW_ID, &reply.to_string());
                }
            }
            return Ok(());
        }
        if view == VIEW_WEB_TAB {
            if let Some(closed_key) = event.tab_closed() {
                self.open_web_tabs.retain(|k| k != &closed_key);
                self.pending_web_tab_actions.remove(&closed_key);
                let view_key = format!("{VIEW_WEB_TAB}:{closed_key}");
                self.transient_view_states.retain(|(_, vk), _| vk != &view_key);
                return Ok(());
            }
            if let Some(vis) = event.tab_visibility() {
                if vis.visible && !self.open_web_tabs.iter().any(|k| k == &vis.key) {
                    self.open_web_tabs.push(vis.key);
                }
                if vis.visible && let Some(root) = self.last_project_root.clone() {
                    self.update_status_bar(&root);
                }
                return Ok(());
            }
            if let Some(tm) = event.tab_message()
                && let Ok(msg) = serde_json::from_str::<Value>(&tm.text)
            {
                if !self.open_web_tabs.iter().any(|k| k == &tm.key) {
                    self.open_web_tabs.push(tm.key.clone());
                }
                let op = msg["op"].as_str().unwrap_or("");
                if op == "ready" {
                    let root = self.ensure_project_scanned(Some(ctx));
                    let snapshot = self.build_snapshot(&root);
                    let pending = self.pending_web_tab_actions.remove(&tm.key);
                    let has_pending = pending.is_some();
                    let payload = json!({
                        "op": "init",
                        "locale": effective_locale(),
                        "pending": pending,
                        "snapshot": snapshot,
                    });
                    let _ = host::post_tab_message(VIEW_WEB_TAB, &tm.key, &payload.to_string());
                    self.update_status_bar(&root);
                    let view_key = format!("{VIEW_WEB_TAB}:{}", tm.key);
                    if !has_pending
                        && let Some(state) = self.transient_view_states.get(&(root, view_key))
                    {
                        let _ = host::post_tab_message(
                            VIEW_WEB_TAB,
                            &tm.key,
                            &json!({ "op": "restore", "state": state }).to_string(),
                        );
                    }
                } else if op == "state" {
                    if let Some(state) = msg.get("state").filter(|v| v.is_object())
                        && state.to_string().len() <= 16_384
                    {
                        let root = self
                            .resolve_project(Some(ctx))
                            .and_then(|p| p.root().ok())
                            .or_else(|| self.last_project_root.clone())
                            .unwrap_or_else(|| "/".into());
                        self.transient_view_states
                            .insert((root, format!("{VIEW_WEB_TAB}:{}", tm.key)), state.clone());
                    }
                } else if op == "rpc" {
                    let id = msg["id"].as_u64().unwrap_or(0);
                    let method = msg["method"].as_str().unwrap_or("");
                    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                    let reply = match self.handle_rpc(method, &params, ctx) {
                        Ok(data) => json!({ "op": "rpc-result", "id": id, "ok": true, "data": data }),
                        Err(e) => {
                            json!({ "op": "rpc-result", "id": id, "ok": false, "error": format!("{e}") })
                        }
                    };
                    let _ = host::post_tab_message(VIEW_WEB_TAB, &tm.key, &reply.to_string());
                }
            }
        }
        Ok(())
    }
}

impl DocumentIndexer for MyBatisPlugin {
    fn index(&mut self, doc: &IndexDoc) -> Edges {
        build_document_index_edges(&mut self.cache, doc)
    }
}

impl Providers for MyBatisPlugin {
    fn completion(
        &mut self,
        doc: &ProviderDoc,
        at: Position,
        _trigger: Option<&str>,
    ) -> Vec<CompletionItem> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_completion_list(model, doc, at).items
    }

    fn completion_list(
        &mut self,
        doc: &ProviderDoc,
        at: Position,
        _trigger: Option<&str>,
    ) -> CompletionList {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_completion_list(model, doc, at)
    }

    fn inline_completions(&mut self, doc: &ProviderDoc, at: Position) -> Vec<InlineSuggestion> {
        if !is_provider_relevant(&doc.path, &doc.language, &doc.text) {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_inline_completions(model, doc, at)
    }

    fn definition(&mut self, doc: &ProviderDoc, at: Position) -> Vec<Location> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_definition(model, doc, at)
    }

    fn line_markers(&mut self, doc: &ProviderDoc) -> Vec<LineMarker> {
        if !host::setting_bool("gutterNavigationIcons").unwrap_or(true) {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_line_markers(model, doc)
    }

    fn code_actions(&mut self, doc: &ProviderDoc, selection: Range) -> Vec<CodeAction> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_code_actions(model, doc, selection)
    }

    fn resolve_code_action(&mut self, doc: &ProviderDoc, action: CodeAction) -> Result<CodeAction, Error> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        resolve_mybatis_code_action(model, doc, &action)
    }
}

impl FileActions for MyBatisPlugin {
    fn file_actions(&mut self, doc: &ProviderDoc, selection: Range) -> Vec<FileAction> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_file_actions(model, doc, selection)
    }
}

impl HoverProvider for MyBatisPlugin {
    fn hover(&mut self, doc: &HoverDoc, at: Position) -> Option<Hover> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let mut hover = {
            let model = self.cache.get_or_init(&root);
            provide_hover(model, &pdoc, at)
        };
        if (doc.language == "java" || doc.language == "kotlin")
            && let Some(proj) = host::project_of(&doc.path)
            && let Some(sem) = resolve_semantic_type_summary(&proj, &doc.path, at)
        {
            hover = Some(match hover {
                Some(mut existing) => {
                    existing.markdown = format!(
                        "{}\n\n---\n### Semantic Info (LSP)\n{sem}",
                        existing.markdown
                    );
                    existing
                }
                None => Hover::new(format!("### Semantic Info (LSP)\n{sem}")),
            });
        }
        hover
    }
}

impl HoverAppendProvider for MyBatisPlugin {
    fn append_hover(&mut self, doc: &HoverDocumentation) -> Option<String> {
        let root = self
            .last_project_root
            .clone()
            .or_else(|| {
                host::projects()
                    .ok()
                    .and_then(|mut ps| ps.pop())
                    .and_then(|p| p.root().ok())
            })
            .or_else(|| self.cache.projects.keys().next().cloned())?;
        self.sync_pasted_tables_into_model(&root);
        let model = self.cache.get_or_init(&root);
        provide_hover_append(model, doc)
    }
}

impl CompletionResolveProvider for MyBatisPlugin {
    fn completion(
        &mut self,
        doc: &ProviderDoc,
        at: Position,
        _trigger: Option<&str>,
    ) -> ResolvableCompletionList {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_resolvable_completion_list(model, doc, at)
    }

    fn resolve(
        &mut self,
        doc: &ProviderDoc,
        item: ResolvableCompletionItem,
    ) -> Result<CompletionItem, Error> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let semantic = if (doc.language == "java" || doc.language == "kotlin")
            && let Some(proj) = host::project_of(&doc.path)
        {
            let pos = item
                .item
                .replace
                .map(|r| r.start)
                .unwrap_or_else(|| Position::new(0, 0));
            resolve_semantic_type_summary(&proj, &doc.path, pos)
        } else {
            None
        };
        let model = self.cache.get_or_init(&root);
        Ok(resolve_completion_item(model, doc, item, semantic.as_deref()))
    }
}

impl RenameProvider for MyBatisPlugin {
    fn prepare_rename(&mut self, doc: &ProviderDoc, at: Position) -> Option<PrepareRename> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_prepare_rename(model, doc, at)
    }

    fn rename(
        &mut self,
        doc: &ProviderDoc,
        at: Position,
        new_name: &str,
    ) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        provide_rename(model, doc, at, new_name)
    }
}

impl InlayHints for MyBatisPlugin {
    fn inlay_hints(&mut self, doc: &HoverDoc, range: Range) -> Vec<InlayHint> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_inlay_hints(model, &pdoc, range)
    }
}

impl DiagnosticsProvider for MyBatisPlugin {
    fn diagnostics(&mut self, doc: &DiagnosticsDoc) -> Vec<openidea_plugin::Diagnostic> {
        if !host::setting_bool("diagnosticsEnabled").unwrap_or(true) {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let model = self.cache.get_or_init(&root);
        let items = inspect_project(model, Some(&doc.path));
        to_host_diagnostics(&items)
    }
}

impl LanguageFeatures for MyBatisPlugin {
    fn format(
        &mut self,
        doc: &LangDoc,
        range: Option<Range>,
        options: FormatOptions,
    ) -> Result<Vec<openidea_plugin::TextEdit>, Error> {
        if doc.language == "xml" && doc.text.contains("<mapper") {
            let mode = host::setting_string("xmlFormatMode")
                .map(|s| crate::formatter::XmlFormatMode::from_str_loose(&s))
                .unwrap_or(crate::formatter::XmlFormatMode::Full);
            Ok(crate::formatter::format_mybatis_xml_with_mode(
                &doc.text,
                range,
                options,
                mode,
            ))
        } else {
            Ok(Vec::new())
        }
    }

    fn document_symbols(&mut self, doc: &LangDoc) -> Vec<DocumentSymbol> {
        if doc.language != "xml" || !doc.text.contains("<mapper") {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_document_symbols(model, &pdoc)
    }

    fn folding(&mut self, doc: &LangDoc) -> Vec<FoldRange> {
        if doc.language != "xml" || !doc.text.contains("<mapper") {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_folding(model, &pdoc)
    }

    fn document_highlights(&mut self, doc: &LangDoc, at: Position) -> Vec<Highlight> {
        if doc.language != "xml" || !doc.text.contains("<mapper") {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_document_highlights(model, &pdoc, at)
    }

    fn implementation(&mut self, doc: &LangDoc, at: Position) -> Vec<Location> {
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_definition(model, &pdoc, at)
    }

    fn document_links(&mut self, doc: &LangDoc) -> Vec<DocumentLink> {
        if doc.language != "xml"
            || (!doc.text.contains("<mapper") && !doc.text.contains("<configuration"))
        {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_document_links(model, &pdoc)
    }

    fn gutter_actions(&mut self, doc: &LangDoc) -> Vec<GutterAction> {
        if doc.language != "xml" || !doc.text.contains("<mapper") {
            return Vec::new();
        }
        if !host::setting_bool("gutterEvaluateSqlIcon").unwrap_or(true) {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_gutter_actions(model, &pdoc)
    }

    fn code_lenses(&mut self, doc: &LangDoc) -> Vec<CodeLens> {
        if !is_provider_relevant(&doc.path, &doc.language, &doc.text) {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_code_lenses(model, &pdoc)
    }

    fn type_definition(&mut self, doc: &LangDoc, at: Position) -> Vec<Location> {
        if doc.language != "xml" || !doc.text.contains("<mapper") {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_type_definition(model, &pdoc, at)
    }

    fn signature_help(&mut self, doc: &LangDoc, at: Position) -> Option<SignatureHelp> {
        if !is_provider_relevant(&doc.path, &doc.language, &doc.text) {
            return None;
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_signature_help(model, &pdoc, at)
    }

    fn selection_ranges(&mut self, doc: &LangDoc, at: Position) -> Vec<Range> {
        if doc.language != "xml" || !doc.text.contains("<mapper") {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_selection_ranges(model, &pdoc, at)
    }
}

impl Injections for MyBatisPlugin {
    fn injections(&mut self, doc: &LangDoc) -> Vec<Injection> {
        if !is_provider_relevant(&doc.path, &doc.language, &doc.text) {
            return Vec::new();
        }
        let root = self.ensure_doc_model(&doc.path, &doc.language, &doc.text);
        let pdoc = ProviderDoc {
            path: doc.path.clone(),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let model = self.cache.get_or_init(&root);
        provide_injections(model, &pdoc)
    }
}

impl SearchProvider for MyBatisPlugin {
    fn search(
        &mut self,
        category: &str,
        query: &str,
        limit: u32,
        ctx: &Invocation,
    ) -> Result<SearchPage, Error> {
        if category != "mybatis-statements" {
            return Ok(SearchPage::default());
        }
        let _ = self.ensure_project_scanned(Some(ctx));
        Ok(search_statements(&mut self.cache, query, limit))
    }
}

impl McpProvider for MyBatisPlugin {
    fn call(&mut self, tool: &str, arguments: &str, ctx: &Invocation) -> Result<String, Error> {
        let root = self.ensure_project_scanned(Some(ctx));
        let out = mcp::handle_mcp_call(&mut self.cache, &root, tool, arguments, ctx)?;
        if let Ok(args) = serde_json::from_str::<Value>(arguments)
            && args["revealUi"].as_bool().unwrap_or(false)
        {
            match tool {
                "validate_mybatis_mapper" => self.open_panel_tab("mappers", None, ctx),
                "run_mybatis_sql" => {
                    // namespace/statementId mode: resolve the statement body so the Dynamic SQL
                    // tab opens with the snippet filled in, matching the gutter-click behavior.
                    let mut payload = json!({
                        "xmlSnippet": args["xmlSnippet"],
                        "namespace": args["namespace"],
                        "statementId": args["statementId"],
                        "params": args["params"],
                    });
                    let has_snippet = args["xmlSnippet"]
                        .as_str()
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false);
                    if !has_snippet
                        && let (Some(ns), Some(sid)) =
                            (args["namespace"].as_str(), args["statementId"].as_str())
                    {
                        let stmt_body = {
                            let model = self.cache.get_or_init(&root);
                            model
                                .all_xmls()
                                .into_iter()
                                .find(|x| {
                                    x.namespace == ns || x.namespace.ends_with(&format!(".{ns}"))
                                })
                                .and_then(|xml| {
                                    xml.statements
                                        .into_iter()
                                        .find(|s| s.id == sid)
                                        .map(|s| s.raw_body)
                                })
                        };
                        if let Some(body) = stmt_body {
                            payload["xmlSnippet"] = json!(body);
                        }
                    }
                    self.open_panel_tab("dynamicsql", Some(payload), ctx)
                }
                "convert_mybatis_log" => {
                    self.open_panel_tab("sqllog", Some(json!({ "rawLog": args["log"] })), ctx)
                }
                _ => {}
            }
        }
        Ok(out)
    }
}

fn apply_single_edit(text: &str, edit: &openidea_plugin::TextEdit) -> String {
    let idx = crate::text_util::LineIndex::new(text);
    let Some(s) = idx.offset(text, edit.range.start) else {
        return text.to_owned();
    };
    let Some(e) = idx.offset(text, edit.range.end) else {
        return text.to_owned();
    };
    let mut out = text.to_owned();
    out.replace_range(s..e, &edit.text);
    out
}

fn sql_type_to_mybatis_jdbc_type(sql_type: &str) -> &'static str {
    let base = sql_type
        .split('(')
        .next()
        .unwrap_or(sql_type)
        .trim()
        .to_ascii_uppercase();
    match base.as_str() {
        "INT" | "INT4" | "INTEGER" | "MEDIUMINT" => "INTEGER",
        "BIGINT" | "INT8" => "BIGINT",
        "SMALLINT" | "INT2" => "SMALLINT",
        "TINYINT" => "TINYINT",
        "BIT" | "BOOL" | "BOOLEAN" => "BIT",
        "DECIMAL" | "NUMERIC" | "NUMBER" => "DECIMAL",
        "DOUBLE" | "DOUBLE PRECISION" | "FLOAT8" => "DOUBLE",
        "FLOAT" | "FLOAT4" | "REAL" => "FLOAT",
        "DATE" => "DATE",
        "TIME" => "TIME",
        "DATETIME" | "TIMESTAMP" | "TIMESTAMPTZ" => "TIMESTAMP",
        "TEXT" | "LONGTEXT" | "MEDIUMTEXT" | "TINYTEXT" => "LONGVARCHAR",
        "CLOB" => "CLOB",
        "BLOB" | "LONGBLOB" | "MEDIUMBLOB" | "BYTEA" | "VARBINARY" | "BINARY" => "BLOB",
        "CHAR" | "NCHAR" => "CHAR",
        "NVARCHAR" | "NCHAR VARYING" => "NVARCHAR",
        "VARCHAR" | "VARCHAR2" | "CHARACTER VARYING" | "JSON" | "JSONB" => "VARCHAR",
        _ => "VARCHAR",
    }
}

fn resolve_context_paths(ctx: &Invocation, arg: Option<&str>) -> Vec<String> {
    let mut out = parse_context_paths(arg);
    for p in ctx.selected_paths() {
        if !p.trim().is_empty() && !out.iter().any(|x| x == &p) {
            out.push(p);
        }
    }
    out
}

fn parse_context_paths(arg: Option<&str>) -> Vec<String> {
    let Some(raw) = arg.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        let mut out = Vec::new();
        if let Some(p) = val["path"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            out.push(p.to_owned());
        }
        if let Some(arr) = val["paths"].as_array() {
            for item in arr {
                if let Some(p) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                    && !out.iter().any(|x| x == p)
                {
                    out.push(p.to_owned());
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    vec![raw.to_owned()]
}

#[allow(dead_code)]
fn _keep_unused(_: (BTreeMap<String, MyBatisProjectModel>, &dyn Fn(&str, &str) -> bool)) {
    let _ = path_within_root;
    let _ = PickItem::new("", "");
}

register_plugin!(
    MyBatisPlugin,
    views,
    indexing,
    file_actions,
    hover,
    hover_append,
    inlay_hints,
    diagnostics,
    language_features,
    injections,
    search,
    mcp,
    providers,
    completion_list,
    inline_completions,
    completion_resolve,
    rename
);

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    const SAMPLE_MAPPER_JAVA: &str = "package com.example.mapper;\nimport org.apache.ibatis.annotations.Mapper;\nimport org.apache.ibatis.annotations.Param;\nimport com.baomidou.mybatisplus.core.mapper.BaseMapper;\nimport com.example.entity.SysUser;\nimport java.util.List;\n@Mapper\npublic interface SysUserMapper extends BaseMapper<SysUser> {\n  List<SysUser> selectByStatus(@Param(\"status\") String status);\n  SysUser findByUserName(String userName);\n}";

    const SAMPLE_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.SysUserMapper\">\n  <resultMap id=\"BaseResultMap\" type=\"com.example.entity.SysUser\">\n    <id column=\"id\" property=\"id\"/>\n    <result column=\"user_name\" property=\"userName\"/>\n  </resultMap>\n  <sql id=\"Base_Column_List\">id, user_name, status</sql>\n  <select id=\"selectByStatus\" resultMap=\"BaseResultMap\">\n    SELECT <include refid=\"Base_Column_List\"/> FROM sys_user\n    <where>\n      <if test=\"status != null and status != ''\">\n        AND status = #{status}\n      </if>\n      <if test=\"flag == '1'\">\n        AND status != ${rawOrder}\n      </if>\n    </where>\n  </select>\n</mapper>";

    fn seed_mybatis_project(mock: &MockHost) {
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/src/main/resources/schema.sql",
            "CREATE TABLE sys_user (\n  id BIGINT PRIMARY KEY AUTO_INCREMENT,\n  user_name VARCHAR(64) NOT NULL,\n  status VARCHAR(16),\n  created_at DATETIME\n);",
        );
        mock.add_file(
            "/project/src/main/java/com/example/entity/SysUser.java",
            "package com.example.entity;\nimport com.baomidou.mybatisplus.annotation.*;\n@TableName(\"sys_user\")\npublic class SysUser {\n  @TableId(type = IdType.AUTO)\n  private Long id;\n  @TableField(\"user_name\")\n  private String userName;\n  private String status;\n  private java.time.LocalDateTime createdAt;\n}",
        );
        mock.add_file(
            "/project/src/main/java/com/example/mapper/SysUserMapper.java",
            SAMPLE_MAPPER_JAVA,
        );
        mock.add_file(
            "/project/src/main/resources/mapper/SysUserMapper.xml",
            SAMPLE_XML,
        );
    }

    #[test]
    fn java_project_context_key_is_false_for_a_non_java_project() {
        let mock = MockHost::install().with_capabilities(&["project.read", "editor.read", "clipboard", "ui.notify"]);
        mock.set_project_root(Some("/goapp"));
        mock.add_file("/goapp/main.go", "package main\n\nfunc main() {}\n");
        mock.add_file("/goapp/config.yaml", "app:\n  name: demo\n");
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        assert_eq!(
            mock.context_keys().get(JAVA_PROJECT_KEY),
            Some(&openidea_plugin::ContextValue::Flag(false)),
            "the mybatis-pro view must stay hidden in a Go project"
        );
    }

    #[test]
    fn java_project_context_key_is_true_for_a_java_project() {
        let mock = MockHost::install().with_capabilities(&["project.read", "editor.read", "clipboard", "ui.notify"]);
        seed_mybatis_project(&mock);
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        assert_eq!(
            mock.context_keys().get(JAVA_PROJECT_KEY),
            Some(&openidea_plugin::ContextValue::Flag(true))
        );
    }

    #[test]
    fn end_to_end_navigation_diagnostics_completion_and_mcp() {
        let mock = MockHost::install();
        seed_mybatis_project(&mock);
        let mut plugin = MyBatisPlugin::default();
        let inv = mock.invocation();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();

        // 1. WebView ready -> init snapshot
        plugin
            .handle("mybatis-pro", ViewEvent::Message(r#"{"op":"ready"}"#.into()), &inv)
            .unwrap();
        let msgs = mock.view_messages();
        assert!(msgs.iter().any(|(v, m)| v == "mybatis-pro" && m.contains("SysUserMapper")));

        // 2. Diagnostics detect missing XML for findByUserName, OGNL single-char, and ${} injection
        let mapper_text = SAMPLE_MAPPER_JAVA.to_owned();
        let diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/java/com/example/mapper/SysUserMapper.java".into(),
            language: "java".into(),
            version: 1,
            text: mapper_text.clone(),
        });
        assert!(diags.iter().any(|d| d.code.as_deref() == Some("MB001")));

        let xml_diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/resources/mapper/SysUserMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: SAMPLE_XML.into(),
        });
        assert!(xml_diags.iter().any(|d| d.code.as_deref() == Some("MB007")));
        assert!(xml_diags.iter().any(|d| d.code.as_deref() == Some("MB013")));

        // 3. Dynamic method-name completion_list
        let cl = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/java/com/example/mapper/SysUserMapper.java".into(),
                language: "java".into(),
                version: 1,
                text: mapper_text.replace("findByUserName", "findByUser"),
            },
            Position::new(9, 20),
            None,
        );
        assert!(cl.incomplete);
        assert!(cl.items.iter().any(|i| i.label == "findByUserName"));

        // 4. Bidirectional Go to Definition
        let line_idx = crate::text_util::LineIndex::new(&mapper_text);
        let off = mapper_text.find("selectByStatus").unwrap() + 2;
        let defs = plugin.definition(
            &ProviderDoc {
                path: "/project/src/main/java/com/example/mapper/SysUserMapper.java".into(),
                language: "java".into(),
                version: 1,
                text: mapper_text.clone(),
            },
            line_idx.position(&mapper_text, off),
        );
        assert_eq!(defs.len(), 1);
        assert!(defs[0].path.ends_with("SysUserMapper.xml"));

        // 5. Code actions: ${} -> #{} and OGNL single-char fix
        let dollar_pos = crate::text_util::LineIndex::new(SAMPLE_XML)
            .position(SAMPLE_XML, SAMPLE_XML.find("${rawOrder}").unwrap() + 2);
        let xml_actions = plugin.code_actions(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/SysUserMapper.xml".into(),
                language: "xml".into(),
                version: 1,
                text: SAMPLE_XML.into(),
            },
            Range::new(dollar_pos, dollar_pos),
        );
        assert!(xml_actions.iter().any(|a| a.title.contains("#{rawOrder}")));

        // 6. All 5 MCP tools
        let ctx_res = plugin
            .call("get_mybatis_context", r#"{"mapper":"SysUserMapper"}"#, &inv)
            .unwrap();
        assert!(ctx_res.contains("SysUserMapper"));

        let sql_res = plugin
            .call(
                "run_mybatis_sql",
                r#"{"namespace":"com.example.mapper.SysUserMapper","statementId":"selectByStatus","params":{"status":"ACTIVE"}}"#,
                &inv,
            )
            .unwrap();
        assert!(sql_res.contains("WHERE status = 'ACTIVE'"));

        let val_res = plugin
            .call("validate_mybatis_mapper", r#"{"severity":"error"}"#, &inv)
            .unwrap();
        assert!(val_res.contains("MB001"));

        let gen_crud = plugin
            .call(
                "generate_mybatis_code",
                r#"{"mode":"crud","table":"sys_user","framework":"mybatis-plus"}"#,
                &inv,
            )
            .unwrap();
        assert!(gen_crud.contains("BaseResultMap"));

        let gen_ddl = plugin
            .call(
                "generate_mybatis_code",
                r#"{"mode":"java_to_ddl","entityName":"SysUser"}"#,
                &inv,
            )
            .unwrap();
        assert!(gen_ddl.contains("CREATE TABLE"));

        let gen_sql2mb = plugin
            .call(
                "generate_mybatis_code",
                r#"{"mode":"sql_to_mybatis","sql":"SELECT id, user_name FROM sys_user"}"#,
                &inv,
            )
            .unwrap();
        assert!(gen_sql2mb.contains("QueryResultVO"));

        let gen_tc = plugin
            .call(
                "generate_mybatis_code",
                r#"{"mode":"testcase","mapper":"SysUserMapper","methodName":"selectByStatus"}"#,
                &inv,
            )
            .unwrap();
        assert!(gen_tc.contains("SqlSessionFactoryBuilder"));

        let gen_mock = plugin
            .call(
                "generate_mybatis_code",
                r#"{"mode":"mock_data","table":"sys_user","rowCount":3}"#,
                &inv,
            )
            .unwrap();
        assert!(gen_mock.contains("INSERT INTO"));

        let log_res = plugin
            .call(
                "convert_mybatis_log",
                r#"{"log":"==>  Preparing: SELECT * FROM sys_user WHERE id = ?\n==> Parameters: 7(Long)"}"#,
                &inv,
            )
            .unwrap();
        assert!(log_res.contains("id = 7"));

        // 7. Search Everywhere & WebView RPCs
        let sp = plugin
            .search("mybatis-statements", "selectByStatus", 20, &inv)
            .unwrap();
        assert!(!sp.items.is_empty());

        plugin
            .handle(
                "mybatis-pro",
                ViewEvent::Message(r#"{"op":"rpc","id":1,"method":"buildJoinQuery","params":{"mainTable":"sys_user","joinTable":"sys_role"}}"#.into()),
                &inv,
            )
            .unwrap();
        assert!(mock.view_messages().iter().any(|(_, m)| m.contains("selectSysUserWithSysRole")));
    }

    #[test]
    fn formats_xml_and_provides_java_kotlin_sql_injections() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        let kt_src = "package com.example.mapper\nimport org.apache.ibatis.annotations.Select\ninterface KotlinUserMapper {\n  @Select(\"select id, user_name from sys_user where id = #{id}\")\n  fun findOne(id: Long): SysUser?\n}\n";
        let java_src = "package com.example.mapper;\nimport org.apache.ibatis.annotations.Select;\npublic interface AnnUserMapper {\n  @Select(\"select id from sys_user where status = #{status}\")\n  Long countOne(String status);\n}\n";
        mock.add_file("/project/src/main/kotlin/com/example/mapper/KotlinUserMapper.kt", kt_src);
        mock.add_file("/project/src/main/java/com/example/mapper/AnnUserMapper.java", java_src);

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();

        // 1. LanguageFeatures::format
        let raw_xml = "<mapper namespace=\"a.B\">\n<select id=\"q\">\nselect id from sys_user where age &lt; #{age} <![CDATA[and x <= 10]]>\n</select>\n</mapper>";
        let fmt_edits = plugin
            .format(
                &LangDoc {
                    path: "/project/src/main/resources/mapper/A.xml".into(),
                    language: "xml".into(),
                    version: 1,
                    text: raw_xml.into(),
                },
                None,
                FormatOptions {
                    tab_size: 4,
                    insert_spaces: true,
                },
            )
            .unwrap();
        assert!(!fmt_edits.is_empty());
        assert!(fmt_edits[0].text.contains("    <select id=\"q\">"));
        assert!(fmt_edits[0].text.contains("SELECT id FROM sys_user"));
        assert!(fmt_edits[0].text.contains("<![CDATA[and x <= 10]]>"));

        // 2. Java & Kotlin @Select SQL injections
        let j_inj = plugin.injections(&LangDoc {
            path: "/project/src/main/java/com/example/mapper/AnnUserMapper.java".into(),
            language: "java".into(),
            version: 1,
            text: java_src.into(),
        });
        assert_eq!(j_inj.len(), 1);
        assert_eq!(j_inj[0].language, "sql");

        let k_inj = plugin.injections(&LangDoc {
            path: "/project/src/main/kotlin/com/example/mapper/KotlinUserMapper.kt".into(),
            language: "kotlin".into(),
            version: 1,
            text: kt_src.into(),
        });
        assert_eq!(k_inj.len(), 1);
        assert_eq!(k_inj[0].language, "sql");
    }

    #[test]
    fn bidirectional_xml_annotation_migration_and_inheritance_diagnostics() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/src/main/java/com/example/entity/BaseEntity.java",
            "package com.example.entity;\npublic class BaseEntity {\n  private Long id;\n  private String createdBy;\n}",
        );
        mock.add_file(
            "/project/src/main/java/com/example/entity/Dept.java",
            "package com.example.entity;\nimport org.apache.ibatis.type.Alias;\n@Alias(\"deptAlias\")\npublic class Dept {\n  private Long id;\n  private String deptName;\n}",
        );
        mock.add_file(
            "/project/src/main/java/com/example/entity/Emp.java",
            "package com.example.entity;\nimport com.baomidou.mybatisplus.annotation.TableName;\n@TableName(\"t_emp\")\npublic class Emp extends BaseEntity {\n  private String empName;\n  private Dept dept;\n}",
        );
        let emp_mapper = "package com.example.mapper;\nimport org.apache.ibatis.annotations.Param;\nimport com.example.entity.Emp;\npublic interface EmpMapper {\n  Emp findSimple(@Param(\"emp\") Emp emp);\n  int insertEmp(Emp emp);\n}\n";
        let emp_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.EmpMapper\">\n  <resultMap id=\"EmpMap\" type=\"com.example.entity.Emp\">\n    <id column=\"id\" property=\"id\"/>\n    <result column=\"emp_name\" property=\"empName\"/>\n    <association property=\"dept\" javaType=\"deptAlias\" columnPrefix=\"d_\">\n      <result column=\"dept_name\" property=\"deptName\"/>\n    </association>\n  </resultMap>\n  <select id=\"findSimple\" resultMap=\"EmpMap\">\n    SELECT id, emp_name FROM t_emp WHERE emp_name = #{emp.empName} AND dept_name = #{emp.dept.missingField} AND created_by = #{emp.createdBy}\n  </select>\n  <insert id=\"insertEmp\" keyProperty=\"noSuchKey\">\n    INSERT INTO t_emp(emp_name) VALUES(#{empName})\n  </insert>\n</mapper>";
        let unused_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.OrphanMapper\">\n  <select id=\"x\">SELECT 1</select>\n</mapper>";
        mock.add_file("/project/src/main/java/com/example/mapper/EmpMapper.java", emp_mapper);
        mock.add_file("/project/src/main/resources/mapper/EmpMapper.xml", emp_xml);
        mock.add_file("/project/src/main/resources/mapper/OrphanMapper.xml", unused_xml);

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let root = plugin.ensure_project_scanned(None);
        {
            let model = plugin.cache.get_or_init(&root);
            // @Alias + entity-inferred fallback table + inherited fields
            let dept = model.resolve_entity("deptAlias").expect("resolve @Alias");
            assert_eq!(dept.simple_name, "Dept");
            let tbl = model.resolve_table("t_emp").expect("entity-inferred DDL table");
            assert!(tbl.columns.iter().any(|c| c.name == "created_by"));
        }

        // Diagnostics: nested #{emp.dept.missingField} -> MB005, inherited #{emp.createdBy} ok, keyProperty -> MB015
        let diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/resources/mapper/EmpMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: emp_xml.into(),
        });
        assert!(diags.iter().any(|d| d.code.as_deref() == Some("MB005") && d.message.contains("missingField")));
        assert!(!diags.iter().any(|d| d.code.as_deref() == Some("MB005") && d.message.contains("createdBy")));
        assert!(!diags.iter().any(|d| d.code.as_deref() == Some("MB010")));
        assert!(diags.iter().any(|d| d.code.as_deref() == Some("MB015")));

        // MB016 + FileAction Delete on unused XML
        let orphan_diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/resources/mapper/OrphanMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: unused_xml.into(),
        });
        assert!(orphan_diags.iter().any(|d| d.code.as_deref() == Some("MB016")));
        let f_actions = plugin.file_actions(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/OrphanMapper.xml".into(),
                language: "xml".into(),
                version: 1,
                text: unused_xml.into(),
            },
            Range::new(Position::new(1, 0), Position::new(1, 10)),
        );
        assert!(f_actions.iter().any(|a| matches!(a.operations.first(), Some(openidea_plugin::file_actions::FileOperation::Delete { .. }))));

        // XML -> Annotation SQL extraction & edit generation
        let xml_parsed = crate::parser_xml::parse_mybatis_xml("EmpMapper.xml", emp_xml).unwrap();
        let simple_sql = crate::parser_xml::xml_to_annotation_sql(&xml_parsed.statements[0]).unwrap();
        assert!(simple_sql.contains("SELECT id, emp_name FROM t_emp"));
        let (java_mappers, _) = crate::parser_java::parse_jvm_source("EmpMapper.java", emp_mapper, "java");
        let ann_edit = crate::parser_java::insert_sql_annotation_edit(
            emp_mapper,
            &java_mappers[0].methods[0],
            crate::model::StatementKind::Select,
            &simple_sql,
            false,
        )
        .unwrap();
        assert!(ann_edit.text.contains("@Select("));
        let dyn_xml = crate::parser_xml::parse_mybatis_xml(
            "D.xml",
            "<mapper namespace=\"a.B\"><select id=\"q\">SELECT 1 <if test=\"a != null\">AND a=1</if></select></mapper>",
        )
        .unwrap();
        assert!(crate::parser_xml::xml_to_annotation_sql(&dyn_xml.statements[0]).is_none());
    }

    #[test]
    fn ognl_static_calls_alias_completion_wrappers_and_typed_sql_to_mybatis() {
        // 1. OGNL @Class@method + enum ref
        let v = crate::dynamic_sql::validate_ognl_expression(
            "@org.apache.commons.lang3.StringUtils@isNotBlank(name) && status == @com.example.Status@ACTIVE",
        );
        assert!(v.valid);
        assert!(!v.referenced_vars.contains(&"org".to_owned()));
        assert!(v.referenced_vars.contains(&"name".to_owned()));
        assert!(crate::dynamic_sql::eval_ognl_bool(
            "@org.apache.commons.lang3.StringUtils@isNotBlank(name) && status == @com.example.Status@ACTIVE",
            &json!({"name": "alice", "status": "ACTIVE"}),
        ));
        assert!(!crate::dynamic_sql::eval_ognl_bool(
            "@org.apache.commons.lang3.StringUtils@isNotBlank(name)",
            &json!({"name": "   "}),
        ));

        // 2. Method-name-to-SQL pagination, batch update, upsert & Wrappers
        let mock = MockHost::install();
        seed_mybatis_project(&mock);
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let root = plugin.ensure_project_scanned(None);
        {
            let model = plugin.cache.get_or_init(&root);
            let ent = model.resolve_entity("SysUser").unwrap();
            let tbl = model.resolve_table("sys_user").unwrap();
            let page_out = generate_sql_from_method_name("findPageByStatus", Some(&ent), Some(&tbl), false).unwrap();
            assert!(page_out.java_signature.contains("IPage<SysUser>"));
            assert!(page_out.mp_wrapper.contains("LambdaQueryWrapper<SysUser>"));
            assert!(page_out.mp_wrapper.contains("SysUser::getStatus"));
            assert!(page_out.flex_wrapper.contains("QueryWrapper.create()"));

            let ub = generate_sql_from_method_name("updateBatch", Some(&ent), Some(&tbl), true).unwrap();
            assert!(ub.xml_statement.contains("<foreach collection=\"list\""));
            let iou = generate_sql_from_method_name("insertOrUpdate", Some(&ent), Some(&tbl), false).unwrap();
            assert!(iou.xml_statement.contains("ON DUPLICATE KEY UPDATE"));

            // 3. DDL-typed sql_to_mybatis with @Param extraction
            let artifacts = sql_to_mybatis(
                "SELECT u.id, u.user_name, u.created_at FROM sys_user u WHERE u.status = #{status} AND u.id > ?",
                "com.example",
                "UserRowVO",
                &[tbl],
            );
            let vo = &artifacts[0].content;
            let method_sig = &artifacts[2].content;
            assert!(vo.contains("private Long id;"));
            assert!(vo.contains("private LocalDateTime createdAt;"));
            assert!(method_sig.contains("@Param(\"status\") String status"));
            assert!(method_sig.contains("@Param(\"id\") Long id"));
        }

        // 4. SQL table-alias `u.` completion & CDATA wrap code action
        let alias_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.SysUserMapper\">\n  <select id=\"selectByStatus\">\n    SELECT u. FROM sys_user u WHERE u.id < #{id}\n  </select>\n</mapper>";
        let caret_line = 3u32;
        let caret_col = "    SELECT u.".encode_utf16().count() as u32;
        let comp = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/SysUserMapper.xml".into(),
                language: "xml".into(),
                version: 2,
                text: alias_xml.into(),
            },
            Position::new(caret_line, caret_col),
            None,
        );
        assert!(comp.items.iter().any(|i| i.label == "user_name"));

        let actions = plugin.code_actions(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/SysUserMapper.xml".into(),
                language: "xml".into(),
                version: 2,
                text: alias_xml.into(),
            },
            Range::new(Position::new(caret_line, caret_col), Position::new(caret_line, caret_col)),
        );
        assert!(actions.iter().any(|a| a.title.contains("CDATA")));
    }

    #[test]
    fn postfix_sql_standalone_xml_ognl_chains_and_mapperscan() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/src/main/java/com/example/App.java",
            "package com.example;\n@MapperScan({\"com.example.mapper\"})\npublic class App {}",
        );
        mock.add_file(
            "/project/src/main/java/com/example/entity/Dept.java",
            "package com.example.entity;\npublic class Dept {\n  private Long id;\n  private String deptName;\n}",
        );
        mock.add_file(
            "/project/src/main/java/com/example/entity/User.java",
            "package com.example.entity;\nimport com.baomidou.mybatisplus.annotation.TableName;\n@TableName(\"sys_user\")\npublic class User {\n  private Long id;\n  private String userName;\n  private Dept dept;\n}",
        );
        let user_mapper = "package com.example.mapper;\nimport com.example.entity.User;\npublic interface UserMapper {\n  findByUserName.sql\n}\n";
        let outlier_mapper = "package com.other.dao;\npublic interface OutlierMapper {\n  long countAll();\n}\n";
        let standalone_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.standalone.UserQuery\">\n  <select id=\"searchUsers\" parameterType=\"com.example.entity.User\">\n    SELECT * FROM sys_user WHERE user_name = #{userName} AND id = #{missingStandalone}\n    <if test=\"dept.getDeptName().trim().length() > 0\">\n      AND dept_name = #{dept.deptName}\n    </if>\n    <if test=\"dept.getBadField() != null\">\n      AND 1=1\n    </if>\n  </select>\n</mapper>";
        let cfg_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<configuration>\n  <mappers>\n    <mapper resource=\"mapper/UserQuery.xml\"/>\n  </mappers>\n</configuration>";

        mock.add_file("/project/src/main/java/com/example/mapper/UserMapper.java", user_mapper);
        mock.add_file("/project/src/main/java/com/other/dao/OutlierMapper.java", outlier_mapper);
        mock.add_file("/project/src/main/resources/mapper/UserQuery.xml", standalone_xml);
        mock.add_file("/project/src/main/resources/mybatis-config.xml", cfg_xml);

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        plugin
            .run_command("refresh-index", &mock.invocation(), None)
            .unwrap();

        // 1. `.sql` postfix completion
        let postfix_col = "  findByUserName.sql".encode_utf16().count() as u32;
        let cl = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/java/com/example/mapper/UserMapper.java".into(),
                language: "java".into(),
                version: 1,
                text: user_mapper.into(),
            },
            Position::new(3, postfix_col),
            None,
        );
        assert!(cl.items.iter().any(|i| i.label == "findByUserName.sql" && i.insert_text.contains("findByUserName(")));

        // 2. Standalone XML `parameterType` completion & MB005 validation + OGNL chained getters
        let xml_diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/resources/mapper/UserQuery.xml".into(),
            language: "xml".into(),
            version: 1,
            text: standalone_xml.into(),
        });
        assert!(xml_diags.iter().any(|d| d.code.as_deref() == Some("MB005") && d.message.contains("missingStandalone")));
        assert!(!xml_diags.iter().any(|d| d.code.as_deref() == Some("MB005") && d.message.contains("userName")));
        assert!(xml_diags.iter().any(|d| d.code.as_deref() == Some("MB012") && d.message.contains("getBadField")));
        assert!(!xml_diags.iter().any(|d| d.code.as_deref() == Some("MB012") && d.message.contains("getDeptName")));

        // Evaluate OGNL chained getters
        assert!(crate::dynamic_sql::eval_ognl_bool(
            "user.getDept().getDeptName().trim().equalsIgnoreCase('eng')",
            &json!({"user": {"dept": {"deptName": "  ENG "}}}),
        ));

        // 3. @MapperScan MB017 check
        let outlier_diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/java/com/other/dao/OutlierMapper.java".into(),
            language: "java".into(),
            version: 1,
            text: outlier_mapper.into(),
        });
        assert!(outlier_diags.iter().any(|d| d.code.as_deref() == Some("MB017")));
        let ok_mapper_diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/java/com/example/mapper/UserMapper.java".into(),
            language: "java".into(),
            version: 1,
            text: "package com.example.mapper;\npublic interface UserMapper {}\n".into(),
        });
        assert!(!ok_mapper_diags.iter().any(|d| d.code.as_deref() == Some("MB017")));

        // 4. mybatis-config.xml document links
        let links = plugin.document_links(&LangDoc {
            path: "/project/src/main/resources/mybatis-config.xml".into(),
            language: "xml".into(),
            version: 1,
            text: cfg_xml.into(),
        });
        assert!(links.iter().any(|l| l.target.ends_with("UserQuery.xml")));
    }

    #[test]
    fn json_agg_custom_annotations_shared_test_config_formatter_modes_and_skill_export() {
        let ddl = "CREATE TABLE sys_user (\n  id BIGINT PRIMARY KEY AUTO_INCREMENT,\n  user_name VARCHAR(64) NOT NULL,\n  created_at DATETIME\n);\nCREATE TABLE sys_order (\n  id BIGINT PRIMARY KEY AUTO_INCREMENT,\n  user_id BIGINT,\n  amount DECIMAL(12,2)\n);";
        let tables = crate::parser_ddl::parse_ddl_tables(ddl, None, "test");
        let user_tbl = &tables[0];
        let order_tbl = &tables[1];

        // 1. Custom annotations (column + jdbctype + any with dedup) & Json_Column_List
        let cfg = CrudGenConfig {
            dialect: SqlDialect::PostgreSql,
            custom_annotations: vec![
                CustomAnnotationRule {
                    matcher: "jdbctype:TIMESTAMP".into(),
                    annotation: "@JsonFormat(pattern = \"yyyy-MM-dd HH:mm:ss\")".into(),
                    import_fqn: Some("com.fasterxml.jackson.annotation.JsonFormat".into()),
                },
                CustomAnnotationRule {
                    matcher: "column:created_at".into(),
                    annotation: "@JsonFormat(pattern = \"yyyy-MM-dd HH:mm:ss\")".into(),
                    import_fqn: Some("com.fasterxml.jackson.annotation.JsonFormat".into()),
                },
            ],
            ..CrudGenConfig::default()
        };
        let arts = generate_crud(user_tbl, &cfg);
        let entity = arts.iter().find(|a| a.kind == "entity").unwrap();
        assert_eq!(entity.content.matches("@JsonFormat").count(), 1);
        assert_eq!(entity.content.matches("import com.fasterxml.jackson.annotation.JsonFormat;").count(), 1);
        let xml = arts.iter().find(|a| a.kind == "xml").unwrap();
        assert!(xml.content.contains("<sql id=\"Json_Column_List\">"));
        assert!(xml.content.contains("json_build_object"));

        // 2. JSON aggregation join query (MySQL & PostgreSQL)
        let pg_join = build_join_query(
            &JoinTableSpec {
                main_table: "sys_user".into(),
                main_alias: "u".into(),
                join_table: "sys_order".into(),
                join_alias: "o".into(),
                join_type: "LEFT JOIN".into(),
                on_left_col: "id".into(),
                on_right_col: "user_id".into(),
                relation: "json-collection".into(),
                property_name: "orders".into(),
                dialect: Some(SqlDialect::PostgreSql),
            },
            Some(user_tbl),
            Some(order_tbl),
            "com.example",
        );
        assert!(pg_join.contains("json_agg(json_build_object("));
        assert!(pg_join.contains("JacksonTypeHandler"));

        // 3. Shared mybatisTestConfiguration.xml incremental merge
        let cfg_model = crate::model::MyBatisConfig::default();
        let first = generate_or_merge_shared_test_config(None, "com.example.mapper.SysUserMapper", Some("mapper/SysUserMapper.xml"), &cfg_model);
        assert!(first.contains("mapper/SysUserMapper.xml"));
        let second = generate_or_merge_shared_test_config(Some(&first), "com.example.mapper.SysOrderMapper", Some("mapper/SysOrderMapper.xml"), &cfg_model);
        assert!(second.contains("mapper/SysUserMapper.xml"));
        assert!(second.contains("mapper/SysOrderMapper.xml"));
        let dedup = generate_or_merge_shared_test_config(Some(&second), "com.example.mapper.SysOrderMapper", Some("mapper/SysOrderMapper.xml"), &cfg_model);
        assert_eq!(dedup, second);

        // 4. Formatter modes (None, IndentOnly, selection Range preserving manual newlines)
        let src = "<mapper namespace=\"a.B\">\n  <select id=\"q\">\n  select id,\n  user_name\n  from sys_user\n  </select>\n</mapper>\n";
        assert!(crate::formatter::format_mybatis_xml_with_mode(src, None, FormatOptions { tab_size: 4, insert_spaces: true }, crate::formatter::XmlFormatMode::None).is_empty());
        let indent_only = crate::formatter::format_mybatis_xml_with_mode(src, None, FormatOptions { tab_size: 4, insert_spaces: true }, crate::formatter::XmlFormatMode::IndentOnly);
        assert!(indent_only[0].text.contains("        select id,\n        user_name\n"));
        let range_only = crate::formatter::format_mybatis_xml_with_mode(
            src,
            Some(Range::new(Position::new(2, 0), Position::new(4, 15))),
            FormatOptions { tab_size: 4, insert_spaces: true },
            crate::formatter::XmlFormatMode::Full,
        );
        assert_eq!(range_only.len(), 1);
        assert_eq!(range_only[0].range.start.line, 2);
        assert!(range_only[0].text.contains("SELECT id,\n"));

        // 5. One-click AI skill export (Codex, Claude Code, Cursor)
        let mut proj_model = crate::model::MyBatisProjectModel::default();
        let (codex_path, codex_body) = render_client_ai_skill("codex", &mut proj_model);
        assert_eq!(codex_path, ".agents/skills/mybatis-code-helper/SKILL.md");
        assert!(codex_body.contains("get_mybatis_context"));
        let (claude_path, _) = render_client_ai_skill("claude", &mut proj_model);
        assert_eq!(claude_path, ".claude/skills/mybatis-code-helper/SKILL.md");
        let (cursor_path, cursor_body) = render_client_ai_skill("cursor", &mut proj_model);
        assert_eq!(cursor_path, ".cursor/rules/mybatis-code-helper.mdc");
        assert!(cursor_body.contains("globs:"));
    }

    #[test]
    fn swagger_comments_filtered_logs_composite_pk_batch_xml_refactors_and_symbols() {
        // 1. Swagger / OpenAPI comment extraction -> entity_to_ddl & entity Swagger gen
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        let sw_entity = "package com.example.entity;\nimport io.swagger.v3.oas.annotations.media.Schema;\nimport com.baomidou.mybatisplus.annotation.TableName;\n@Schema(description = \"Order Entity\")\n@TableName(\"t_order\")\npublic class OrderItem {\n  @Schema(description = \"Tenant Key\")\n  private Long tenantId;\n  private Long orderId;\n  @ApiModelProperty(value = \"Item Price\")\n  private java.math.BigDecimal amount;\n}";
        let multi_mapper = "package com.example.mapper;\nimport org.apache.ibatis.annotations.Param;\nimport com.example.entity.OrderItem;\npublic interface OrderMapper {\n  OrderItem findByTenant(Long tenantId);\n  int countByFilter(String a, String b);\n}";
        let multi_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.OrderMapper\">\n  <sql id=\"Cols\">tenant_id, amount</sql>\n  <select id=\"findByTenant\" resultType=\"com.example.entity.OrderItem\">\n    SELECT <include refid=\"Cols\"/>, extra FROM t_order\n    WHERE tenant_id = #{tenantId} AND missing_p = #{newParam}\n  </select>\n  <select id=\"selectStar\">\n    SELECT * FROM t_order\n  </select>\n</mapper>";
        mock.add_file("/project/src/main/java/com/example/entity/OrderItem.java", sw_entity);
        mock.add_file("/project/src/main/java/com/example/mapper/OrderMapper.java", multi_mapper);
        mock.add_file("/project/src/main/resources/mapper/OrderMapper.xml", multi_xml);
        mock.add_file(
            "/project/src/main/resources/schema.sql",
            "CREATE TABLE t_order (tenant_id BIGINT NOT NULL, order_id BIGINT NOT NULL, amount DECIMAL(12,2), PRIMARY KEY (tenant_id, order_id));",
        );

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let root = plugin.ensure_project_scanned(None);
        {
            let model = plugin.cache.get_or_init(&root);
            let ent = model.resolve_entity("OrderItem").unwrap();
            assert_eq!(ent.comment, "Order Entity");
            let ddl = entity_to_ddl(&ent, SqlDialect::MySql);
            assert!(ddl.contains("COMMENT 'Tenant Key'"));
            assert!(ddl.contains("COMMENT 'Item Price'"));

            let tbl = model.resolve_table("t_order").unwrap();
            // 2. Composite PK + Swagger OpenAPI3 CrudGen + Batch CRUD + Exports
            let cfg = CrudGenConfig {
                swagger_mode: "openapi3".into(),
                ..CrudGenConfig::default()
            };
            let batch_arts = crate::codegen::generate_batch_crud(&[tbl.clone()], &cfg);
            assert!(batch_arts.iter().any(|a| a.kind == "entity" && a.content.contains("@Schema(description =")));
            assert!(batch_arts.iter().any(|a| a.kind == "xml" && a.content.contains("WHERE tenant_id = #{tenantId} AND order_id = #{orderId}")));

            let ub_sel = generate_sql_from_method_name("updateBatchSelective", Some(&ent), Some(&tbl), true).unwrap();
            assert!(ub_sel.xml_statement.contains("<if test=\"list != null and list.size() > 0\">"));
            assert!(ub_sel.xml_statement.contains("WHERE tenant_id = #{item.tenantId} AND order_id = #{item.orderId}"));

            let iou_sel = generate_sql_from_method_name("insertOrUpdateSelective", Some(&ent), Some(&tbl), true).unwrap();
            assert!(iou_sel.xml_statement.contains("ON DUPLICATE KEY UPDATE"));

            let batch_dup = generate_sql_from_method_name("batchInsertOnDuplicate", Some(&ent), Some(&tbl), true).unwrap();
            assert!(batch_dup.xml_statement.contains("ON DUPLICATE KEY UPDATE"));

            let ph = generate_sql_from_method_name("findPageHelperByTenantId", Some(&ent), Some(&tbl), false).unwrap();
            assert!(ph.java_signature.contains("PageInfo<OrderItem>"));

            let md = export_tables_markdown(&[tbl.clone()]);
            assert!(md.contains("| `tenant_id` |"));
            let ddl_all = export_tables_ddl(&[tbl.clone()], SqlDialect::MySql);
            assert!(ddl_all.contains("CREATE TABLE `t_order`"));
            let mbg = generate_mbg_config_xml(&[tbl], &cfg, &model.merged_config);
            assert!(mbg.contains("<generatorConfiguration>") && mbg.contains("tableName=\"t_order\""));
        }

        // 3. Filtered SQL Logs & Summary
        let log_raw = "==>  Preparing: SELECT * FROM sys_audit_log WHERE id = ?\n==> Parameters: 1(Long)\n==>  Preparing: INSERT INTO t_order(id) VALUES(?)\n==> Parameters: 9(Long)\n";
        let filtered = convert_mybatis_logs_filtered(log_raw, SqlDialect::MySql, &["sys_audit_log".into()]);
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].executable_sql.contains("t_order"));
        let summary = summarize_sql_logs(&filtered);
        assert_eq!(summary.insert_count, 1);

        // 4. typeHandler & resultType completions + XML code actions (Inline include, Expand *, ResultMap, Sync param)
        let rt_line = "  <select id=\"findByTenant\" resultType=\"";
        let comp_rt = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/OrderMapper.xml".into(),
                language: "xml".into(),
                version: 1,
                text: format!("{rt_line}\"></select>"),
            },
            Position::new(0, rt_line.encode_utf16().count() as u32),
            None,
        );
        assert!(comp_rt.items.iter().any(|i| i.label == "com.example.entity.OrderItem"));

        let th_line = "  <result column=\"ext\" typeHandler=\"";
        let comp_th = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/OrderMapper.xml".into(),
                language: "xml".into(),
                version: 1,
                text: format!("{th_line}\"/>"),
            },
            Position::new(0, th_line.encode_utf16().count() as u32),
            None,
        );
        assert!(comp_th.items.iter().any(|i| i.label.contains("JacksonTypeHandler")));

        let inc_col = multi_xml.lines().nth(4).unwrap().find("Cols").unwrap() as u32 + 1;
        let acts_inc = plugin.code_actions(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/OrderMapper.xml".into(),
                language: "xml".into(),
                version: 1,
                text: multi_xml.into(),
            },
            Range::new(Position::new(4, inc_col), Position::new(4, inc_col)),
        );
        assert!(acts_inc.iter().any(|a| a.title.contains("Inline")));
        assert!(acts_inc.iter().any(|a| a.title.contains("Add missing parameter")));

        let star_acts = plugin.code_actions(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/OrderMapper.xml".into(),
                language: "xml".into(),
                version: 1,
                text: multi_xml.into(),
            },
            Range::new(Position::new(8, 10), Position::new(8, 10)),
        );
        assert!(star_acts.iter().any(|a| a.title.contains("Expand `SELECT *`")));
        assert!(star_acts.iter().any(|a| a.title.contains("Generate `<resultMap>`")));

        // 5. Structural XML LanguageFeatures: document_symbols, folding, document_highlights
        let xml_lang_doc = LangDoc {
            path: "/project/src/main/resources/mapper/OrderMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: multi_xml.into(),
        };
        let syms = plugin.document_symbols(&xml_lang_doc);
        assert!(syms.len() >= 4);
        assert_eq!(syms[0].kind, "namespace");
        let folds = plugin.folding(&xml_lang_doc);
        assert!(folds.iter().any(|f| f.end_line > f.start_line));
        let hl = plugin.document_highlights(&xml_lang_doc, Position::new(4, inc_col));
        assert_eq!(hl.len(), 2);
    }

    #[test]
    fn v050_full_parity_features_work_end_to_end() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        let ddl = "CREATE TABLE sys_user (\n  id SMALLSERIAL PRIMARY KEY,\n  user_name VARCHAR(64) NOT NULL,\n  email VARCHAR(128) GENERATED BY DEFAULT AS IDENTITY\n);";
        let user_java = "package com.example.entity;\nimport com.baomidou.mybatisplus.annotation.TableName;\n@TableName(\"sys_user\")\npublic class User {\n  private Long id;\n  private String userName;\n  private String email;\n}";
        let dept_java = "package com.example.entity;\nimport com.baomidou.mybatisplus.annotation.TableName;\n@TableName(\"sys_dept\")\npublic class Dept {\n  private Long id;\n  private String deptName;\n}";
        let mapper_java = "package com.example.mapper;\nimport com.example.entity.User;\nimport java.util.List;\npublic interface UserMapper {\n  User findById(Long id);\n  int batchInsert(List<User> list);\n  findByEmail.sql\n}";
        let service_java = "package com.example.service;\nimport com.example.entity.User;\nimport com.example.mapper.UserMapper;\nimport com.baomidou.mybatisplus.core.conditions.query.QueryWrapper;\npublic class UserService {\n  private final UserMapper userMapper;\n  public void demo() {\n    QueryWrapper<User> qw = new QueryWrapper<User>();\n    qw.eq(\"nonexistent_col\", \"x\");\n    qw.eq(\"user_\");\n    userMapper.findBy\n  }\n}";
        let xml_doc = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.UserMapper\">\n  <resultMap id=\"BaseResultMap\" type=\"com.example.entity.User\">\n    <id column=\"id\" property=\"id\"/>\n  </resultMap>\n  <select id=\"findById\" resultType=\"com.example.entity.User\">\n    SELECT id, user_name FROM sys_user WHERE id = #{id}\n  </select>\n  <select id=\"selectDynamic\" parameterType=\"java.util.List\">\n    SELECT * FROM sys_user\n    WHERE\n    <if test=\"list != null\">id = #{list[0].id} AND status = ${@com.example.Status@ACTIVE} AND st = #{Status.ACTIVE}</if>\n    <foreach open=\"(\" close=\")\">#{x}</foreach>\n  </select>\n</mapper>";

        mock.add_file("/project/src/main/resources/schema.sql", ddl);
        mock.add_file("/project/src/main/java/com/example/entity/User.java", user_java);
        mock.add_file("/project/src/main/java/com/example/entity/Dept.java", dept_java);
        mock.add_file("/project/src/main/java/com/example/mapper/UserMapper.java", mapper_java);
        mock.add_file("/project/src/main/java/com/example/service/UserService.java", service_java);
        mock.add_file("/project/src/main/resources/mapper/UserMapper.xml", xml_doc);

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let root = plugin.ensure_project_scanned(None);

        // 1. PostgreSQL SMALLSERIAL & GENERATED BY DEFAULT AS IDENTITY
        {
            let model = plugin.cache.get_or_init(&root);
            let tbl = model.resolve_table("sys_user").unwrap();
            assert!(tbl.columns.iter().find(|c| c.name == "id").unwrap().auto_increment);
            assert!(tbl.columns.iter().find(|c| c.name == "email").unwrap().auto_increment);
        }

        // 2. Indexed dynamic SQL & OGNL resolve_ctx_path: list[0].userName & map['k'].name
        let eval_res = evaluate_dynamic_sql(
            "SELECT * FROM sys_user WHERE user_name = #{list[0].userName} AND email = #{map['primary'].email}",
            &json!({
                "list": [{ "userName": "alice" }],
                "map": { "primary": { "email": "a@example.com" } }
            }),
            None,
            &[],
        );
        assert!(eval_res.executable_sql.contains("'alice'"));
        assert!(eval_res.executable_sql.contains("'a@example.com'"));

        // 3. Diagnostics: MB018 (QueryWrapper), MB019 (<foreach>), MB020 (raw WHERE + <if>), MB021 (<select> missing resultMap/resultType)
        // Also verifies indexed list[0].id and static/enum @com.example.Status@ACTIVE / Status.ACTIVE do NOT false-positive MB005!
        let srv_diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/java/com/example/service/UserService.java".into(),
            language: "java".into(),
            version: 1,
            text: service_java.into(),
        });
        assert!(srv_diags.iter().any(|d| d.code.as_deref() == Some("MB018")));

        let xml_diags = plugin.diagnostics(&DiagnosticsDoc {
            path: "/project/src/main/resources/mapper/UserMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: xml_doc.into(),
        });
        assert!(xml_diags.iter().any(|d| d.code.as_deref() == Some("MB019")));
        assert!(xml_diags.iter().any(|d| d.code.as_deref() == Some("MB020")));
        assert!(xml_diags.iter().any(|d| d.code.as_deref() == Some("MB021")));
        assert!(!xml_diags.iter().any(|d| d.code.as_deref() == Some("MB005")));

        // Quick fixes for MB019, MB020, MB021
        let foreach_acts = plugin.code_actions(
            &ProviderDoc {
                path: "/project/src/main/resources/mapper/UserMapper.xml".into(),
                language: "xml".into(),
                version: 1,
                text: xml_doc.into(),
            },
            Range::new(Position::new(12, 8), Position::new(12, 8)),
        );
        assert!(foreach_acts.iter().any(|a| a.title.contains("<foreach>")));
        assert!(foreach_acts.iter().any(|a| a.title.contains("<where>")));
        assert!(foreach_acts.iter().any(|a| a.title.contains("resultMap/resultType")));

        // 4. Caller-site Mapper completion + QueryWrapper string-column completion
        let qw_col = service_java.lines().nth(9).unwrap().find("user_").unwrap() as u32 + 5;
        let qw_cl = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/java/com/example/service/UserService.java".into(),
                language: "java".into(),
                version: 1,
                text: service_java.into(),
            },
            Position::new(9, qw_col),
            None,
        );
        assert!(qw_cl.items.iter().any(|i| i.label == "user_name"));

        let caller_col = service_java.lines().nth(10).unwrap().find("findBy").unwrap() as u32 + 6;
        let caller_cl = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/java/com/example/service/UserService.java".into(),
                language: "java".into(),
                version: 1,
                text: service_java.into(),
            },
            Position::new(10, caller_col),
            None,
        );
        assert!(caller_cl.items.iter().any(|i| i.label.starts_with("findById") && i.sort_text.as_deref() == Some("0000")));
        assert!(caller_cl.items.iter().any(|i| i.label == "findByEmail" && i.sort_text.as_deref().is_some_and(|s| s.starts_with('1'))));
        assert!(!caller_cl.items.iter().any(|i| i.label == "findById" && i.sort_text.as_deref().is_some_and(|s| s.starts_with('1'))));

        // 5. CodeLens + type_definition
        let lenses_xml = plugin.code_lenses(&LangDoc {
            path: "/project/src/main/resources/mapper/UserMapper.xml".into(),
            language: "xml".into(),
            version: 1,
            text: xml_doc.into(),
        });
        assert!(lenses_xml.iter().any(|l| l.command == "evaluate-statement-at-caret"));
        assert!(lenses_xml.iter().any(|l| l.command == "jump-to-counterpart"));

        let lenses_java = plugin.code_lenses(&LangDoc {
            path: "/project/src/main/java/com/example/mapper/UserMapper.java".into(),
            language: "java".into(),
            version: 1,
            text: mapper_java.into(),
        });
        assert!(lenses_java.iter().any(|l| l.command == "generate-testcase"));

        let rt_pos_col = xml_doc.lines().nth(5).unwrap().find("com.example.entity.User").unwrap() as u32 + 2;
        let tdefs = plugin.type_definition(
            &LangDoc {
                path: "/project/src/main/resources/mapper/UserMapper.xml".into(),
                language: "xml".into(),
                version: 1,
                text: xml_doc.into(),
            },
            Position::new(5, rt_pos_col),
        );
        assert_eq!(tdefs.len(), 1);
        assert!(tdefs[0].path.ends_with("User.java"));

        // 6. FileActions: atomic .sql expansion, TestCase generation, Entity -> Mapper + XML + DDL
        let fa_mapper = plugin.file_actions(
            &ProviderDoc {
                path: "/project/src/main/java/com/example/mapper/UserMapper.java".into(),
                language: "java".into(),
                version: 1,
                text: mapper_java.into(),
            },
            Range::new(Position::new(6, 4), Position::new(6, 4)),
        );
        assert!(fa_mapper.iter().any(|a| a.title.contains("Expand `findByEmail.sql`") && a.edits.len() == 2));
        assert!(fa_mapper.iter().any(|a| a.title.contains("Generate TestCase") && a.operations.len() == 2));

        let fa_entity = plugin.file_actions(
            &ProviderDoc {
                path: "/project/src/main/java/com/example/entity/Dept.java".into(),
                language: "java".into(),
                version: 1,
                text: dept_java.into(),
            },
            Range::new(Position::new(3, 13), Position::new(3, 13)),
        );
        assert!(fa_entity.iter().any(|a| a.title.contains("Generate Mapper + XML + DDL") && a.operations.len() == 3));

        // 7. DDL Schema Diff + MCP schema_diff
        let old_schema = "CREATE TABLE sys_user (id BIGINT PRIMARY KEY, user_name VARCHAR(64));";
        let new_schema = "CREATE TABLE sys_user (id BIGINT PRIMARY KEY, user_name VARCHAR(128) NOT NULL, email VARCHAR(128));";
        let diff = diff_ddl_schemas(old_schema, new_schema, SqlDialect::MySql);
        assert!(diff.contains("MODIFY COLUMN `user_name` VARCHAR(128) NOT NULL"));
        assert!(diff.contains("ADD COLUMN `email` VARCHAR(128) NULL"));

        let mcp_diff = plugin
            .call(
                "generate_mybatis_code",
                &json!({
                    "mode": "schema_diff",
                    "oldDdl": old_schema,
                    "newDdl": new_schema,
                    "dialect": "mysql"
                })
                .to_string(),
                &mock.invocation(),
            )
            .unwrap();
        assert!(mcp_diff.contains("ADD COLUMN `email`"));

        // 8. Spring application.yml & application.properties completion
        let yml_cl = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/resources/application.yml".into(),
                language: "yaml".into(),
                version: 1,
                text: "mybatis-plus".into(),
            },
            Position::new(0, 12),
            None,
        );
        assert!(yml_cl.items.iter().any(|i| i.label == "mybatis-plus.mapper-locations"));

        let prop_cl = plugin.completion_list(
            &ProviderDoc {
                path: "/project/src/main/resources/application.properties".into(),
                language: "properties".into(),
                version: 1,
                text: "mybatis.conf".into(),
            },
            Position::new(0, 12),
            None,
        );
        assert!(prop_cl.items.iter().any(|i| i.insert_text.contains("mybatis.configuration.map-underscore-to-camel-case=true")));

        // 9. Formatter preserves trailing SQL comments (-- and /* */) without uppercasing keywords inside comments
        let fmt_edits = crate::formatter::format_mybatis_xml(
            "<mapper namespace=\"a\">\n<select id=\"q\">\nselect id -- select from where inside comment\n, /* select from */ user_name\nfrom t\n</select>\n</mapper>",
            None,
            FormatOptions { tab_size: 2, insert_spaces: true },
        );
        let fmt_text = &fmt_edits[0].text;
        assert!(fmt_text.contains("SELECT id -- select from where inside comment"));
        assert!(fmt_text.contains(", /* select from */ user_name"));
    }

    #[test]
    fn single_and_batch_crud_preserve_existing_custom_entity_and_xml_code() {
        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "project.write",
            "storage",
            "events",
        ]);
        mock.set_project_root(Some("/project"));
        let schema_sql = "CREATE TABLE sys_user (id BIGINT PRIMARY KEY, user_name VARCHAR(64), email VARCHAR(128));";
        let existing_entity = "package com.example.entity;\n\npublic class SysUser {\n    private Long id;\n    private String userName;\n\n    public boolean customRule() {\n        return true;\n    }\n}\n";
        let existing_xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.SysUserMapper\">\n    <resultMap id=\"BaseResultMap\" type=\"com.example.entity.SysUser\">\n        <id column=\"id\" property=\"id\"/>\n        <result column=\"user_name\" property=\"userName\"/>\n    </resultMap>\n    <sql id=\"Base_Column_List\">id, user_name</sql>\n    <select id=\"findCustomActive\" resultMap=\"BaseResultMap\">\n        SELECT 1\n    </select>\n</mapper>\n";

        mock.add_file("schema.sql", schema_sql);
        mock.add_file("src/main/java/com/example/entity/SysUser.java", existing_entity);
        mock.add_file("src/main/resources/mapper/SysUserMapper.xml", existing_xml);

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        let call_rpc = |p: &mut MyBatisPlugin, id: u64, method: &str, params: Value| -> Value {
            let msg = json!({ "op": "rpc", "id": id, "method": method, "params": params }).to_string();
            p.handle("mybatis-pro", ViewEvent::Message(msg), &inv).unwrap();
            let msgs = mock.view_messages();
            let (_, raw) = msgs.last().expect("expected rpc-result message");
            let parsed: Value = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed["id"], id);
            assert_eq!(parsed["ok"], true, "rpc `{method}` failed: {parsed}");
            parsed["data"].clone()
        };

        // 1. Single-table CRUD incremental merge + writeArtifacts
        let single_res = call_rpc(
            &mut plugin,
            1,
            "generateCrud",
            json!({
                "tableName": "sys_user",
                "packageName": "com.example",
                "incrementalMerge": true
            }),
        );
        let written_single = call_rpc(
            &mut plugin,
            2,
            "writeArtifacts",
            json!({ "artifacts": single_res["artifacts"] }),
        );
        assert!(!written_single["written"].as_array().unwrap().is_empty());

        let proj = host::projects().unwrap().into_iter().next().unwrap();
        let single_entity = proj
            .read_file("src/main/java/com/example/entity/SysUser.java")
            .unwrap();
        assert!(single_entity.contains("customRule()"), "single CRUD dropped custom method");
        assert!(single_entity.contains("private String email;"), "single CRUD missing merged field");
        let single_xml = proj
            .read_file("src/main/resources/mapper/SysUserMapper.xml")
            .unwrap();
        assert!(single_xml.contains("findCustomActive"), "single XML dropped custom query");
        assert!(single_xml.contains("email"), "single XML missing merged column");

        // 2. Restore original custom files and test batch CRUD with omitted (default true) incrementalMerge
        proj.write_file("src/main/java/com/example/entity/SysUser.java", existing_entity)
            .unwrap();
        proj.write_file("src/main/resources/mapper/SysUserMapper.xml", existing_xml)
            .unwrap();

        let batch_res = call_rpc(
            &mut plugin,
            3,
            "generateBatchCrud",
            json!({
                "tableNames": ["sys_user"],
                "packageName": "com.example"
            }),
        );
        call_rpc(
            &mut plugin,
            4,
            "writeArtifacts",
            json!({ "artifacts": batch_res["artifacts"] }),
        );

        let batch_entity = proj
            .read_file("src/main/java/com/example/entity/SysUser.java")
            .unwrap();
        assert!(batch_entity.contains("customRule()"), "batch CRUD (default) dropped custom method: {batch_entity}");
        assert!(batch_entity.contains("private String email;"), "batch CRUD (default) missing merged field");
        let batch_xml = proj
            .read_file("src/main/resources/mapper/SysUserMapper.xml")
            .unwrap();
        assert!(batch_xml.contains("findCustomActive"), "batch XML dropped custom query: {batch_xml}");
        assert!(batch_xml.contains("email"), "batch XML missing merged column");

        // 3. Explicit incrementalMerge = false generates fresh artifacts without preserving customRule()
        let fresh_batch = call_rpc(
            &mut plugin,
            5,
            "generateBatchCrud",
            json!({
                "tableNames": ["sys_user"],
                "packageName": "com.example",
                "incrementalMerge": false
            }),
        );
        let fresh_entity = fresh_batch["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["kind"] == "entity")
            .unwrap()["content"]
            .as_str()
            .unwrap();
        assert!(!fresh_entity.contains("customRule()"));
    }

    #[test]
    fn mcp_context_testcase_and_snapshot_do_not_expose_datasource_password() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/src/main/resources/application.properties",
            "spring.datasource.url=jdbc:mysql://appuser:INLINE_AUTH_SECRET@localhost:3306/app?useUnicode=true&password=URL_INLINE_FAKE_SECRET\nspring.datasource.username=demo\nspring.datasource.password=REGISTRY_FAKE_DB_PASSWORD\nspring.datasource.driver-class-name=com.mysql.cj.jdbc.Driver\n",
        );
        mock.add_file(
            "/project/src/main/java/com/example/mapper/UserMapper.java",
            "package com.example.mapper;\npublic interface UserMapper {\n    int countAll();\n}\n",
        );

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        // 1. MCP get_mybatis_context must never expose datasourcePassword or inline URL passwords
        let ctx_raw = plugin.call("get_mybatis_context", "{}", &inv).unwrap();
        assert!(!ctx_raw.contains("REGISTRY_FAKE_DB_PASSWORD"), "leaked password in MCP context: {ctx_raw}");
        assert!(!ctx_raw.contains("URL_INLINE_FAKE_SECRET"), "leaked query password in MCP context: {ctx_raw}");
        assert!(!ctx_raw.contains("INLINE_AUTH_SECRET"), "leaked authority password in MCP context: {ctx_raw}");
        assert!(!ctx_raw.contains("datasourcePassword"), "serialized datasourcePassword field: {ctx_raw}");
        let ctx_json: Value = serde_json::from_str(&ctx_raw).unwrap();
        assert_eq!(ctx_json["config"]["datasourceUser"], "demo");
        assert_eq!(ctx_json["config"]["hasDatasourcePassword"], true);
        assert!(
            ctx_json["config"]["datasourceUrl"]
                .as_str()
                .unwrap()
                .contains("password=***"),
            "expected masked password in URL: {ctx_json}"
        );

        // 2. MCP generate_mybatis_code (testcase) must not embed real datasource password into sharedConfigXml
        let tc_raw = plugin
            .call(
                "generate_mybatis_code",
                r#"{"mode":"testcase","mapper":"UserMapper"}"#,
                &inv,
            )
            .unwrap();
        assert!(!tc_raw.contains("REGISTRY_FAKE_DB_PASSWORD"), "leaked password in MCP testcase: {tc_raw}");
        assert!(!tc_raw.contains("URL_INLINE_FAKE_SECRET"), "leaked query password in MCP testcase: {tc_raw}");
        assert!(!tc_raw.contains("INLINE_AUTH_SECRET"), "leaked auth password in MCP testcase: {tc_raw}");

        // 3. View snapshot RPC must also expose only sanitized config
        let snap_msg = json!({ "op": "rpc", "id": 1, "method": "getSnapshot", "params": {} }).to_string();
        plugin
            .handle("mybatis-pro", ViewEvent::Message(snap_msg), &inv)
            .unwrap();
        let (_, snap_raw) = mock.view_messages().last().cloned().unwrap();
        assert!(!snap_raw.contains("REGISTRY_FAKE_DB_PASSWORD"), "leaked password in view snapshot");
        assert!(!snap_raw.contains("URL_INLINE_FAKE_SECRET"), "leaked query password in view snapshot");
        assert!(!snap_raw.contains("INLINE_AUTH_SECRET"), "leaked auth password in view snapshot");
        assert!(!snap_raw.contains("datasourcePassword"), "serialized datasourcePassword in view snapshot");
    }

    #[test]
    fn mcp_context_redacts_oracle_and_jdbc_url_credentials() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/src/main/resources/application.properties",
            "spring.datasource.url=jdbc:oracle:thin:demo/ORACLE_FAKE_SECRET@localhost:1521:xe\nspring.datasource.username=demo\n",
        );

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        // Public MCP entry point must mask Oracle inline user/password@host credentials.
        let ctx_raw = plugin.call("get_mybatis_context", "{}", &inv).unwrap();
        assert!(!ctx_raw.contains("ORACLE_FAKE_SECRET"), "leaked Oracle password in MCP context: {ctx_raw}");
        assert!(!ctx_raw.contains("datasourcePassword"), "serialized datasourcePassword in Oracle context: {ctx_raw}");
        let ctx_json: Value = serde_json::from_str(&ctx_raw).unwrap();
        assert_eq!(
            ctx_json["config"]["datasourceUrl"],
            "jdbc:oracle:thin:demo/***@localhost:1521:xe"
        );
        assert_eq!(ctx_json["config"]["datasourceUser"], "demo");
        assert_eq!(ctx_json["config"]["hasDatasourcePassword"], true);

        // Public View snapshot RPC must also mask Oracle credentials.
        let snap_msg = json!({ "op": "rpc", "id": 2, "method": "getSnapshot", "params": {} }).to_string();
        plugin
            .handle("mybatis-pro", ViewEvent::Message(snap_msg), &inv)
            .unwrap();
        let (_, snap_raw) = mock.view_messages().last().cloned().unwrap();
        assert!(!snap_raw.contains("ORACLE_FAKE_SECRET"), "leaked Oracle password in view snapshot");

        // Coverage across Oracle EasyConnect / TNS / OCI and SQL Server / H2 / DB2 URL syntaxes.
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag(
                "jdbc:oracle:thin:demo/ORACLE_FAKE_SECRET@//localhost:1521/orclpdb1?sslKeyStorePassword=KS_SECRET"
            ),
            (
                "jdbc:oracle:thin:demo/***@//localhost:1521/orclpdb1?sslKeyStorePassword=***".into(),
                true
            )
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag(
                "jdbc:oracle:thin:demo/ORACLE_FAKE_SECRET@(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=db)(PORT=1521)))"
            ),
            (
                "jdbc:oracle:thin:demo/***@(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=db)(PORT=1521)))".into(),
                true
            )
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag("jdbc:oracle:oci:demo/ORACLE_FAKE_SECRET@my_tns"),
            ("jdbc:oracle:oci:demo/***@my_tns".into(), true)
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag("jdbc:oracle:thin:@//demo:ORACLE_AUTH_SECRET@localhost:1521/orcl"),
            ("jdbc:oracle:thin:@//demo:***@localhost:1521/orcl".into(), true)
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag("jdbc:oracle:thin:@localhost:1521:xe"),
            ("jdbc:oracle:thin:@localhost:1521:xe".into(), false)
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag(
                "jdbc:sqlserver://localhost:1433;databaseName=app;user=sa;pwd=MSSQL_SECRET"
            ),
            (
                "jdbc:sqlserver://localhost:1433;databaseName=app;user=sa;pwd=***".into(),
                true
            )
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag("jdbc:h2:mem:test;USER=sa;PASSWORD=H2_SECRET"),
            ("jdbc:h2:mem:test;USER=sa;PASSWORD=***".into(), true)
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag("jdbc:db2://host:50000/db:password=DB2_SECRET;user=u;"),
            ("jdbc:db2://host:50000/db:password=***;user=u;".into(), true)
        );
    }

    #[test]
    fn mcp_context_redacts_escaped_sqlserver_and_quoted_jdbc_passwords() {
        let cases = [
            (
                "jdbc:sqlserver://localhost:1433;databaseName=demo;user=review;password={PREFIX_FAKE;SUFFIX_FAKE_SECRET}",
                "jdbc:sqlserver://localhost:1433;databaseName=demo;user=review;password=***",
                &["PREFIX_FAKE", "SUFFIX_FAKE_SECRET"][..],
            ),
            (
                "jdbc:sqlserver://localhost:1433;databaseName=demo;user=review;password={PREFIX_FAKE}}MID;SUFFIX_FAKE_SECRET};encrypt=true",
                "jdbc:sqlserver://localhost:1433;databaseName=demo;user=review;password=***;encrypt=true",
                &["PREFIX_FAKE", "MID", "SUFFIX_FAKE_SECRET"][..],
            ),
            (
                "jdbc:sqlserver://localhost:1433;databaseName=demo;user=review;password={BRACED_ONLY_SECRET};encrypt=true",
                "jdbc:sqlserver://localhost:1433;databaseName=demo;user=review;password=***;encrypt=true",
                &["BRACED_ONLY_SECRET"][..],
            ),
            (
                "jdbc:sqlserver://localhost:1433;databaseName=demo;user=review;password=PLAIN_SQLSERVER_SECRET;encrypt=true",
                "jdbc:sqlserver://localhost:1433;databaseName=demo;user=review;password=***;encrypt=true",
                &["PLAIN_SQLSERVER_SECRET"][..],
            ),
        ];

        for (raw_url, expected_url, forbidden_tokens) in cases {
            let mock = MockHost::install();
            mock.set_project_root(Some("/project"));
            mock.add_file(
                "/project/src/main/resources/application.properties",
                &format!("spring.datasource.url={raw_url}\nspring.datasource.username=review\n"),
            );

            let mut plugin = MyBatisPlugin::default();
            plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
            let inv = mock.invocation();

            let ctx_raw = plugin.call("get_mybatis_context", "{}", &inv).unwrap();
            for tok in forbidden_tokens {
                assert!(!ctx_raw.contains(tok), "leaked `{tok}` in MCP context: {ctx_raw}");
            }
            let ctx_json: Value = serde_json::from_str(&ctx_raw).unwrap();
            assert_eq!(ctx_json["config"]["datasourceUrl"], expected_url);
            assert_eq!(ctx_json["config"]["hasDatasourcePassword"], true);

            let snap_msg = json!({ "op": "rpc", "id": 1, "method": "getSnapshot", "params": {} }).to_string();
            plugin
                .handle("mybatis-pro", ViewEvent::Message(snap_msg), &inv)
                .unwrap();
            let (_, snap_raw) = mock.view_messages().last().cloned().unwrap();
            for tok in forbidden_tokens {
                assert!(!snap_raw.contains(tok), "leaked `{tok}` in view snapshot");
            }
        }

        // Unclosed brace, quoted values with semicolons/escapes, and p6spy Oracle wrapper URLs.
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag(
                "jdbc:sqlserver://localhost:1433;password={UNCLOSED_FAKE;TAIL_SECRET"
            ),
            ("jdbc:sqlserver://localhost:1433;password=***".into(), true)
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag(
                "jdbc:mysql://localhost/db?password='QUOTED;SECRET\\'END'&user=u"
            ),
            ("jdbc:mysql://localhost/db?password=***&user=u".into(), true)
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag(
                "jdbc:mysql://localhost/db?password=\"DQ;SECRET\"&user=u"
            ),
            ("jdbc:mysql://localhost/db?password=***&user=u".into(), true)
        );
        assert_eq!(
            crate::model::sanitize_datasource_url_with_flag(
                "jdbc:p6spy:oracle:thin:demo/WRAPPER_SECRET@localhost:1521:xe"
            ),
            ("jdbc:p6spy:oracle:thin:demo/***@localhost:1521:xe".into(), true)
        );
    }

    #[test]
    fn audit_fixes_preserve_existing_layers_sanitize_exports_runtime_and_edge_cases() {
        // 1. Incremental merge preserves existing Mapper/Service/Kotlin Entity & initialized fields without duplication,
        // and writeArtifacts rejects traversal/absolute/Windows-drive/backslash paths.
        {
            let mock = MockHost::install().with_capabilities(&[
                "project.read",
                "project.write",
                "storage",
                "events",
            ]);
            mock.set_project_root(Some("/project"));
            mock.add_file(
                "schema.sql",
                "CREATE TABLE sys_user (id BIGINT PRIMARY KEY, user_name VARCHAR(64), email VARCHAR(128));",
            );
            mock.add_file(
                "src/main/java/com/example/entity/SysUser.java",
                "package com.example.entity;\npublic class SysUser {\n    private Long id;\n    private String userName = \"\";\n    public void customEntityMethod() {}\n}\n",
            );
            mock.add_file(
                "src/main/java/com/example/mapper/SysUserMapper.java",
                "package com.example.mapper;\npublic interface SysUserMapper {\n    int customMapperMethod();\n}\n",
            );
            mock.add_file(
                "src/main/java/com/example/service/SysUserService.java",
                "package com.example.service;\npublic interface SysUserService {\n    void customServiceMethod();\n}\n",
            );
            mock.add_file(
                "src/main/kotlin/com/example/entity/SysUser.kt",
                "package com.example.entity\ndata class SysUser(val id: Long) {\n    fun customKt(): Boolean = true\n}\n",
            );

            let mut plugin = MyBatisPlugin::default();
            plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
            let inv = mock.invocation();

            let call_rpc = |p: &mut MyBatisPlugin, id: u64, method: &str, params: Value| -> Value {
                let msg = json!({ "op": "rpc", "id": id, "method": method, "params": params }).to_string();
                p.handle("mybatis-pro", ViewEvent::Message(msg), &inv).unwrap();
                let msgs = mock.view_messages();
                let (_, raw) = msgs.last().unwrap();
                serde_json::from_str(raw).unwrap()
            };

            let batch = call_rpc(
                &mut plugin,
                1,
                "generateBatchCrud",
                json!({ "tableNames": ["sys_user"], "packageName": "com.example", "generateService": true }),
            );
            assert_eq!(batch["ok"], true);
            let wr = call_rpc(
                &mut plugin,
                2,
                "writeArtifacts",
                json!({ "artifacts": batch["data"]["artifacts"] }),
            );
            assert_eq!(wr["ok"], true);

            let proj = host::projects().unwrap().into_iter().next().unwrap();
            let entity_java = proj
                .read_file("src/main/java/com/example/entity/SysUser.java")
                .unwrap();
            assert!(entity_java.contains("customEntityMethod()"));
            assert_eq!(entity_java.matches("userName").count(), 1, "initialized field duplicated: {entity_java}");
            assert!(entity_java.contains("private String email;"));

            let mapper_java = proj
                .read_file("src/main/java/com/example/mapper/SysUserMapper.java")
                .unwrap();
            assert!(mapper_java.contains("customMapperMethod()"));
            let service_java = proj
                .read_file("src/main/java/com/example/service/SysUserService.java")
                .unwrap();
            assert!(service_java.contains("customServiceMethod()"));

            let kt_crud = call_rpc(
                &mut plugin,
                3,
                "generateCrud",
                json!({ "tableName": "sys_user", "packageName": "com.example", "kotlin": true }),
            );
            assert_eq!(kt_crud["ok"], true);
            call_rpc(
                &mut plugin,
                4,
                "writeArtifacts",
                json!({ "artifacts": kt_crud["data"]["artifacts"] }),
            );
            let kt_entity = proj
                .read_file("src/main/kotlin/com/example/entity/SysUser.kt")
                .unwrap();
            assert!(kt_entity.contains("customKt()"));

            for bad_path in ["/etc/passwd", "C:/evil.java", "src\\evil.java", "src/../evil.java"] {
                let err_res = call_rpc(
                    &mut plugin,
                    5,
                    "writeArtifacts",
                    json!({ "artifacts": [{ "path": bad_path, "content": "x" }] }),
                );
                assert_eq!(err_res["ok"], false, "path `{bad_path}` must be rejected");
            }
        }

        // 2. MBG export, generateTestCase RPC, FileAction TestCase, delimiter-aware URLs, and properties colon-kv.
        {
            let mock = MockHost::install().with_capabilities(&[
                "project.read",
                "database.sources",
                "storage",
                "events",
            ]);
            mock.set_project_root(Some("/project"));
            mock.add_file(
                "src/main/resources/application.properties",
                "spring.datasource.url: jdbc:mysql://localhost:3306/app?user=demo&password=PRE;SUF)TAIL&useSSL=false\nspring.datasource.username=demo\nspring.datasource.password=AUDIT_FAKE_DB_PASSWORD\n",
            );
            let mapper_src = "package com.example.mapper;\npublic interface AuditMapper {\n    int countAll();\n}\n";
            mock.add_file(
                "src/main/java/com/example/mapper/AuditMapper.java",
                mapper_src,
            );
            mock.add_file("schema.sql", "CREATE TABLE sys_audit (id BIGINT PRIMARY KEY);");

            let mut plugin = MyBatisPlugin::default();
            plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
            let inv = mock.invocation();

            // Colon-separated properties parsed & delimiter-aware query password masked cleanly.
            let mcp_ctx = plugin.call("get_mybatis_context", "{}", &inv).unwrap();
            assert!(!mcp_ctx.contains("AUDIT_FAKE_DB_PASSWORD"));
            assert!(!mcp_ctx.contains("PRE;SUF)TAIL"));
            assert!(!mcp_ctx.contains("SUF)TAIL"));
            let ctx_json: Value = serde_json::from_str(&mcp_ctx).unwrap();
            assert_eq!(
                ctx_json["config"]["datasourceUrl"],
                "jdbc:mysql://localhost:3306/app?user=demo&password=***&useSSL=false"
            );

            // Semicolon and Teradata comma URL sanitization controls.
            assert_eq!(
                crate::model::sanitize_datasource_url_with_flag(
                    "jdbc:sqlserver://localhost:1433;user=sa;password=PRE&SUF)TAIL;encrypt=true"
                ),
                (
                    "jdbc:sqlserver://localhost:1433;user=sa;password=***;encrypt=true".into(),
                    true
                )
            );
            assert_eq!(
                crate::model::sanitize_datasource_url_with_flag(
                    "jdbc:teradata://dbhost/DATABASE=demo,USER=u,PASSWORD=TD_SECRET,CHARSET=UTF8"
                ),
                (
                    "jdbc:teradata://dbhost/DATABASE=demo,USER=u,PASSWORD=***,CHARSET=UTF8".into(),
                    true
                )
            );

            // exportSchemaDocs(mode="mbg") & generateTestCase RPC do not leak AUDIT_FAKE_DB_PASSWORD.
            let mbg_msg = json!({ "op": "rpc", "id": 10, "method": "exportSchemaDocs", "params": { "mode": "mbg" } }).to_string();
            plugin.handle("mybatis-pro", ViewEvent::Message(mbg_msg), &inv).unwrap();
            let (_, mbg_raw) = mock.view_messages().last().cloned().unwrap();
            assert!(!mbg_raw.contains("AUDIT_FAKE_DB_PASSWORD"));
            assert!(!mbg_raw.contains("PRE;SUF)TAIL"));

            let tc_msg = json!({ "op": "rpc", "id": 11, "method": "generateTestCase", "params": { "mapperFqn": "com.example.mapper.AuditMapper" } }).to_string();
            plugin.handle("mybatis-pro", ViewEvent::Message(tc_msg), &inv).unwrap();
            let (_, tc_raw) = mock.view_messages().last().cloned().unwrap();
            assert!(!tc_raw.contains("AUDIT_FAKE_DB_PASSWORD"));
            assert!(!tc_raw.contains("PRE;SUF)TAIL"));

            // FileActions TestCase generator does not embed AUDIT_FAKE_DB_PASSWORD.
            let fa = plugin.file_actions(
                &ProviderDoc {
                    path: "src/main/java/com/example/mapper/AuditMapper.java".into(),
                    language: "java".into(),
                    version: 1,
                    text: mapper_src.into(),
                },
                Range::new(Position::new(2, 4), Position::new(2, 4)),
            );
            let tc_act = fa
                .iter()
                .find(|a| a.title.contains("Generate TestCase"))
                .expect("expected TestCase action");
            let shared_cfg_op = tc_act
                .operations
                .iter()
                .find_map(|op| match op {
                    openidea_plugin::file_actions::FileOperation::Create { path, text, .. }
                        if path.ends_with("mybatisTestConfiguration.xml") =>
                    {
                        Some(text)
                    }
                    _ => None,
                })
                .expect("expected mybatisTestConfiguration.xml op");
            assert!(!shared_cfg_op.contains("AUDIT_FAKE_DB_PASSWORD"));
            assert!(!shared_cfg_op.contains("PRE;SUF)TAIL"));

            // 3. runtime.rs parse_jdbc_url never leaks credentials into host & parse_port_range caps span.
            let (drv1, h1, p1, db1) = crate::runtime::parse_jdbc_url(
                "jdbc:sqlserver://localhost;databaseName=demo;user=sa;password=SYNC_SECRET",
            );
            assert_eq!(drv1, "sqlServer");
            assert_eq!(h1.as_deref(), Some("localhost"));
            assert_eq!(p1, None);
            assert_eq!(db1.as_deref(), Some("demo"));

            let (drv2, h2, p2, db2) = crate::runtime::parse_jdbc_url(
                "jdbc:mysql://appuser:SYNC_SECRET@db.internal:3307/orders?useSSL=false",
            );
            assert_eq!(drv2, "mysql");
            assert_eq!(h2.as_deref(), Some("db.internal"));
            assert_eq!(p2, Some(3307));
            assert_eq!(db2.as_deref(), Some("orders"));

            let (drv3, h3, p3, db3) = crate::runtime::parse_jdbc_url(
                "jdbc:oracle:thin:demo/ORACLE_SEC@ora.internal:1521/orclpdb1",
            );
            assert_eq!(drv3, "oracle");
            assert_eq!(h3.as_deref(), Some("ora.internal"));
            assert_eq!(p3, Some(1521));
            assert_eq!(db3.as_deref(), Some("orclpdb1"));
        }

        // 4. sql_to_mybatis does not panic when FROM appears before SELECT.
        let non_select_arts = sql_to_mybatis(
            "DELETE FROM t WHERE id IN (SELECT id FROM t2)",
            "com.example",
            "DelResult",
            &[],
        );
        assert!(!non_select_arts.is_empty());

        // 5. migrate-annotation-xml does not delete XML statement when project.write is denied.
        {
            let mock = MockHost::install().with_capabilities(&[
                "project.read",
                "editor.read",
                "editor.write",
                "storage",
                "events",
            ]);
            mock.set_project_root(Some("/project"));
            let mapper_src = "package com.example.mapper;\npublic interface MigMapper {\n    String findName(Long id);\n}\n";
            let xml_src = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.MigMapper\">\n    <select id=\"findName\" resultType=\"string\">SELECT name FROM t WHERE id = #{id}</select>\n</mapper>\n";
            mock.add_file("/project/src/main/java/com/example/mapper/MigMapper.java", mapper_src);
            mock.add_file("/project/src/main/resources/mapper/MigMapper.xml", xml_src);
            mock.open_editor(
                "/project/src/main/resources/mapper/MigMapper.xml",
                "xml",
                xml_src,
                &[(2, 10, 2, 10)],
            );

            let mut plugin = MyBatisPlugin::default();
            plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
            let inv = mock.invocation();
            let err = plugin.run_command("migrate-annotation-xml", &inv, None).unwrap_err();
            assert!(matches!(err, Error::Denied(_)), "expected Denied error: {err:?}");
            assert_eq!(mock.editor_text(), xml_src, "XML editor must remain intact if write_file fails");
        }
    }

    #[test]
    fn non_ascii_filenames_and_utf8_edge_cases_never_panic() {
        let _mock = MockHost::install();
        let mut plugin = MyBatisPlugin::default();

        // 1. Public SDK entry point `DocumentIndexer::index` with non-ASCII filenames at prefix lengths >=7, 5..6, and <5.
        for (path, ns, expected_key) in [
            (
                "/project/用户映射.xml",
                "com.example.UserMapper",
                "mb-xml#com.example.UserMapper::get",
            ),
            (
                "/project/日志配置.xml",
                "com.example.LogMapper",
                "mb-xml#com.example.LogMapper::get",
            ),
            (
                "/project/中.xml",
                "com.example.ShortMapper",
                "mb-xml#com.example.ShortMapper::get",
            ),
        ] {
            let xml = format!(
                "<mapper namespace=\"{ns}\"><select id=\"get\">SELECT 1</select></mapper>"
            );
            let edges = plugin.index(&IndexDoc {
                path: path.into(),
                text: xml,
                symbols: Vec::new(),
            });
            assert!(
                edges.definitions.iter().any(|d| d.key == expected_key),
                "missing definition {expected_key} for {path}: {:?}",
                edges.definitions
            );
        }

        // Case-insensitive ASCII logback/log4j XML exclusion still skips cleanly.
        for ignored_xml in ["/project/logback-spring.xml", "/project/LOG4J2.XML"] {
            let edges = plugin.index(&IndexDoc {
                path: ignored_xml.into(),
                text: "<mapper namespace=\"com.example.Ignored\"><select id=\"x\">SELECT 1</select></mapper>".into(),
                symbols: Vec::new(),
            });
            assert!(edges.definitions.is_empty() && edges.references.is_empty() && edges.markers.is_empty());
        }

        // Non-ASCII Java Mapper filename through public `DocumentIndexer::index`.
        let java_edges = plugin.index(&IndexDoc {
            path: "/project/用户Mapper.java".into(),
            text: "package com.example;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface UserMapper { String get(Long id); }\n".into(),
            symbols: Vec::new(),
        });
        assert!(
            java_edges
                .definitions
                .iter()
                .any(|d| d.key == "mb-java#com.example.UserMapper::get")
        );

        // 2. Formatter handles unclosed non-ASCII closing tags without panicking.
        let _ = crate::formatter::format_mybatis_xml(
            "<mapper></用户",
            None,
            FormatOptions {
                tab_size: 4,
                insert_spaces: true,
            },
        );

        // 3. Method-name SQL generator handles non-ASCII method substrings without panicking.
        let _ = crate::method_name_sql::generate_sql_from_method_name(
            "findBy名称AndStatus",
            None,
            None,
            false,
        );

        // 4. OGNL root var extraction handles escaped multi-byte UTF-8 chars cleanly.
        let vars = crate::dynamic_sql::extract_ognl_root_vars("status == '\\中文' and id != null");
        assert_eq!(vars, vec!["status".to_owned(), "id".to_owned()]);

        // 5. CRUD codegen handles non-ASCII entity names cleanly without panicking.
        let mut tbl = crate::parser_ddl::parse_ddl_tables(
            "CREATE TABLE sys_user (id BIGINT PRIMARY KEY AUTO_INCREMENT);",
            None,
            "test",
        )
        .into_iter()
        .next()
        .unwrap();
        tbl.name = "用户".into();
        let mut cfg = crate::codegen::CrudGenConfig::default();
        cfg.framework = MyBatisFramework::MyBatis;
        let arts = crate::codegen::generate_crud(&tbl, &cfg);
        assert!(!arts.is_empty());
    }

    #[test]
    fn editor_providers_never_scan_project_and_hydrate_direct_counterpart() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));

        let mapper_path = "/project/src/main/java/com/example/mapper/UserMapper.java";
        let xml_path = "/project/src/main/resources/mapper/UserMapper.xml";
        let mapper_src = "package com.example.mapper;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface UserMapper {\n    String findUser(Long id);\n}\n";
        let xml_src = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.mapper.UserMapper\">\n    <select id=\"findUser\" resultType=\"string\">SELECT name FROM t_user WHERE id = #{id}</select>\n</mapper>\n";

        mock.add_file(mapper_path, mapper_src);
        mock.add_file(xml_path, xml_src);
        for i in 0..200 {
            mock.add_file(
                &format!("/project/src/main/java/com/example/service/Dummy{i}Service.java"),
                &format!("package com.example.service;\npublic class Dummy{i}Service {{\n    private int val = {i};\n}}\n"),
            );
        }

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();

        let java_pdoc = ProviderDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: mapper_src.into(),
        };
        let xml_pdoc = ProviderDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: xml_src.into(),
        };
        let java_ldoc = LangDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: mapper_src.into(),
        };
        let xml_ldoc = LangDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: xml_src.into(),
        };

        let markers = plugin.line_markers(&java_pdoc);
        assert!(
            markers
                .iter()
                .any(|m| m.target.as_ref().is_some_and(|t| t.path == xml_path)),
            "expected line marker from UserMapper.java to hydrated UserMapper.xml: {markers:?}"
        );
        let defs = plugin.definition(&java_pdoc, Position::new(4, 13));
        assert!(
            defs.iter().any(|l| l.path == xml_path),
            "expected definition jump to hydrated UserMapper.xml: {defs:?}"
        );
        let _ = plugin.inlay_hints(
            &HoverDoc {
                path: mapper_path.into(),
                language: "java".into(),
                version: 1,
                text: mapper_src.into(),
            },
            Range::new(Position::new(0, 0), Position::new(10, 0)),
        );
        let _ = plugin.hover(
            &HoverDoc {
                path: mapper_path.into(),
                language: "java".into(),
                version: 1,
                text: mapper_src.into(),
            },
            Position::new(4, 13),
        );
        let _ = plugin.diagnostics(&DiagnosticsDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: mapper_src.into(),
        });
        let _ = plugin.injections(&java_ldoc);
        let _ = plugin.code_lenses(&java_ldoc);
        let _ = plugin.document_symbols(&xml_ldoc);
        let _ = plugin.folding(&xml_ldoc);
        let xml_markers = plugin.line_markers(&xml_pdoc);
        assert!(
            xml_markers
                .iter()
                .any(|m| m.target.as_ref().is_some_and(|t| t.path == mapper_path))
        );

        let model = plugin
            .cache
            .projects
            .get("/project")
            .expect("project model initialized");
        assert!(
            !model.scanned,
            "editor providers must never trigger full scan_project"
        );
    }

    #[test]
    fn editor_provider_burst_under_50ms_with_3000_cached_files() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();

        for i in 0..1000 {
            let m_path = format!("/project/src/main/java/com/corp/mapper/Item{i}Mapper.java");
            let m_src = format!(
                "package com.corp.mapper;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface Item{i}Mapper {{\n    String findOne(Long id);\n}}\n"
            );
            plugin.cache.update_file_lazy("/project", &m_path, "java", &m_src);

            let x_path = format!("/project/src/main/resources/mapper/Item{i}Mapper.xml");
            let x_src = format!(
                "<mapper namespace=\"com.corp.mapper.Item{i}Mapper\"><select id=\"findOne\" resultType=\"string\">SELECT name FROM item_{i} WHERE id = #{{id}}</select></mapper>"
            );
            plugin.cache.update_file_lazy("/project", &x_path, "xml", &x_src);

            let e_path = format!("/project/src/main/java/com/corp/entity/Item{i}.java");
            let e_src = format!(
                "package com.corp.entity;\nimport com.baomidou.mybatisplus.annotation.TableName;\n@TableName(\"item_{i}\")\npublic class Item{i} {{\n    private Long id;\n    private String name;\n}}\n"
            );
            plugin.cache.update_file_lazy("/project", &e_path, "java", &e_src);
        }

        // Dirty the cache with one more Mapper right before timing the provider burst.
        let focus_mapper_path = "/project/src/main/java/com/corp/mapper/Item0Mapper.java";
        let focus_mapper_src = "package com.corp.mapper;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface Item0Mapper {\n    String findOne(Long id);\n    String extra();\n}\n";
        let focus_xml_path = "/project/src/main/resources/mapper/Item0Mapper.xml";
        let focus_xml_src = "<mapper namespace=\"com.corp.mapper.Item0Mapper\"><select id=\"findOne\" resultType=\"string\">SELECT name FROM item_0 WHERE id = #{id}</select></mapper>";
        let service_path = "/project/src/main/java/com/corp/service/OrderServiceImpl.java";
        let service_src = "package com.corp.service;\npublic class OrderServiceImpl {\n    private String x;\n    public String getX() { return x; }\n}\n";

        let started = std::time::Instant::now();
        let m_markers = plugin.line_markers(&ProviderDoc {
            path: focus_mapper_path.into(),
            language: "java".into(),
            version: 2,
            text: focus_mapper_src.into(),
        });
        assert!(!m_markers.is_empty());
        let _ = plugin.inlay_hints(
            &HoverDoc {
                path: focus_mapper_path.into(),
                language: "java".into(),
                version: 2,
                text: focus_mapper_src.into(),
            },
            Range::new(Position::new(0, 0), Position::new(10, 0)),
        );
        let _ = plugin.diagnostics(&DiagnosticsDoc {
            path: focus_mapper_path.into(),
            language: "java".into(),
            version: 2,
            text: focus_mapper_src.into(),
        });
        let _ = plugin.hover(
            &HoverDoc {
                path: focus_mapper_path.into(),
                language: "java".into(),
                version: 2,
                text: focus_mapper_src.into(),
            },
            Position::new(4, 13),
        );
        let _ = plugin.definition(
            &ProviderDoc {
                path: focus_mapper_path.into(),
                language: "java".into(),
                version: 2,
                text: focus_mapper_src.into(),
            },
            Position::new(4, 13),
        );

        let x_ldoc = LangDoc {
            path: focus_xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: focus_xml_src.into(),
        };
        let _ = plugin.injections(&x_ldoc);
        let _ = plugin.code_lenses(&x_ldoc);
        let _ = plugin.document_symbols(&x_ldoc);
        let _ = plugin.folding(&x_ldoc);
        let _ = plugin.gutter_actions(&x_ldoc);
        let _ = plugin.document_links(&x_ldoc);

        // Non-MyBatis ServiceImpl burst must also be instantaneous and skipped from cache.
        let s_pdoc = ProviderDoc {
            path: service_path.into(),
            language: "java".into(),
            version: 1,
            text: service_src.into(),
        };
        let s_ldoc = LangDoc {
            path: service_path.into(),
            language: "java".into(),
            version: 1,
            text: service_src.into(),
        };
        assert!(plugin.line_markers(&s_pdoc).is_empty());
        assert!(plugin.diagnostics(&DiagnosticsDoc {
            path: service_path.into(),
            language: "java".into(),
            version: 1,
            text: service_src.into(),
        }).is_empty());
        assert!(plugin.injections(&s_ldoc).is_empty());
        assert!(plugin.code_lenses(&s_ldoc).is_empty());
        assert!(plugin.document_symbols(&s_ldoc).is_empty());
        assert!(plugin.folding(&s_ldoc).is_empty());
        assert!(plugin.gutter_actions(&s_ldoc).is_empty());
        assert!(plugin.document_links(&s_ldoc).is_empty());

        let elapsed = started.elapsed();
        eprintln!("3000-file provider burst completed in {elapsed:?}");
        assert!(
            elapsed < std::time::Duration::from_millis(50),
            "3000-file provider burst took too long: {elapsed:?}"
        );
        assert!(
            !plugin
                .cache
                .projects
                .get("/project")
                .unwrap()
                .files
                .contains_key(service_path),
            "non-MyBatis ServiceImpl should not be inserted into project files"
        );
    }

    #[test]
    fn api21_live_database_schema_discovery_sync_and_table_context_commands() {
        use openidea_plugin::{
            ConnectedDataSource, DatabaseColumn, DatabaseForeignKey, DatabaseTableSchema,
            DatabaseTableSummary,
        };

        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "database.schema",
            "storage",
            "events",
        ]);
        mock.set_project_root(Some("/project"));
        let entity_path = "/project/src/main/java/com/example/entity/OrderRecord.java";
        let entity_src = "package com.example.entity;\nimport com.baomidou.mybatisplus.annotation.TableName;\n@TableName(\"t_orders\")\npublic class OrderRecord {\n    private Long id;\n    private String orderNo;\n    private String missingCol;\n}\n";
        mock.add_file(entity_path, entity_src);

        mock.set_connected_data_sources(
            "/project",
            vec![ConnectedDataSource {
                source_id: "pg:main".into(),
                name: "Primary PG".into(),
                driver: "postgres".into(),
                database: Some("shop".into()),
            }],
        );
        mock.set_database_schemas(
            "/project",
            "pg:main",
            vec!["information_schema".into(), "public".into()],
        );
        mock.set_database_tables(
            "/project",
            "pg:main",
            "public",
            vec![DatabaseTableSummary {
                name: "t_orders".into(),
                kind: "table".into(),
                comment: Some("Live Orders".into()),
            }],
        );
        let tbl_ref = DatabaseTableRef {
            source_id: "pg:main".into(),
            catalog: Some("shop".into()),
            schema: "public".into(),
            table: "t_orders".into(),
        };
        mock.set_database_table_schema(
            "/project",
            &tbl_ref,
            DatabaseTableSchema {
                comment: Some("Live Orders".into()),
                columns: vec![
                    DatabaseColumn {
                        name: "id".into(),
                        data_type: "BIGINT".into(),
                        nullable: false,
                        default_value: Some("nextval('t_orders_id_seq')".into()),
                        primary_key: true,
                        comment: Some("Order ID".into()),
                    },
                    DatabaseColumn {
                        name: "order_no".into(),
                        data_type: "character varying(64)".into(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        comment: Some("Order Number".into()),
                    },
                    DatabaseColumn {
                        name: "user_id".into(),
                        data_type: "BIGINT".into(),
                        nullable: true,
                        default_value: None,
                        primary_key: false,
                        comment: None,
                    },
                ],
                indexes: Vec::new(),
                foreign_keys: vec![DatabaseForeignKey {
                    columns: vec!["user_id".into()],
                    referenced_schema: "public".into(),
                    referenced_table: "sys_user".into(),
                    referenced_columns: vec!["id".into()],
                }],
            },
        );

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        let call_rpc = |p: &mut MyBatisPlugin, id: u64, method: &str, params: Value| -> Result<Value, String> {
            let msg = json!({ "op": "rpc", "id": id, "method": method, "params": params }).to_string();
            p.handle("mybatis-pro", ViewEvent::Message(msg), &inv).unwrap();
            let (_, raw) = mock.view_messages().last().cloned().unwrap();
            let parsed: Value = serde_json::from_str(&raw).unwrap();
            if parsed["ok"] == true {
                Ok(parsed["data"].clone())
            } else {
                Err(parsed["error"].as_str().unwrap_or("").to_owned())
            }
        };

        // 1. Discover sources & schemas via RPC
        let sources_res = call_rpc(&mut plugin, 1, "listConnectedSources", json!({})).unwrap();
        assert_eq!(sources_res["sources"][0]["sourceId"], "pg:main");
        let schemas_res = call_rpc(&mut plugin, 2, "listDatabaseSchemas", json!({ "sourceId": "pg:main" })).unwrap();
        assert_eq!(schemas_res["schemas"].as_array().unwrap().len(), 2);

        // 2. Sync live schemas (automatically skips information_schema and imports t_orders)
        let sync_res = call_rpc(&mut plugin, 3, "syncLiveSchemas", json!({})).unwrap();
        assert_eq!(sync_res["syncedCount"], 1);
        assert_eq!(sync_res["schemasScanned"], 1);
        let snap_tables = sync_res["snapshot"]["tables"].as_array().unwrap();
        let live_orders = snap_tables.iter().find(|t| t["name"] == "t_orders").unwrap();
        assert_eq!(live_orders["source"], "live-db:pg:main");
        assert_eq!(live_orders["dialect"], "postgresql");
        assert_eq!(live_orders["columns"][1]["javaType"], "String");

        // 3. Entity vs live DB table diagnostics (MB014 catches `missingCol`)
        let diags = plugin.diagnostics(&DiagnosticsDoc {
            path: entity_path.into(),
            language: "java".into(),
            version: 1,
            text: entity_src.into(),
        });
        assert!(
            diags.iter().any(|d| d.code.as_deref() == Some("MB014") && d.message.contains("missingCol")),
            "expected MB014 for missingCol against live DB t_orders: {diags:?}"
        );

        // 4. Database table context menu command (`generate-crud-from-db-table`)
        let ctx_arg = json!({
            "tables": [{
                "sourceId": "pg:main",
                "catalog": "shop",
                "schema": "public",
                "table": "t_orders",
                "kind": "table",
                "driver": "postgres"
            }]
        })
        .to_string();
        plugin
            .run_command("generate-crud-from-db-table", &inv, Some(&ctx_arg))
            .unwrap();
        let (_, view_raw) = mock.view_messages().last().cloned().unwrap();
        let init_msg: Value = serde_json::from_str(&view_raw).unwrap();
        assert_eq!(init_msg["pending"]["tab"], "codegen");
        assert_eq!(init_msg["pending"]["payload"]["selectedTable"], "t_orders");
        assert_eq!(init_msg["pending"]["payload"]["dialect"], "postgresql");

        // 5. `database.schema` alone must be denied from executing SQL
        let denied = call_rpc(
            &mut plugin,
            4,
            "executeSql",
            json!({ "sourceId": "pg:main", "sql": "SELECT 1" }),
        )
        .unwrap_err();
        assert!(
            denied.contains("permission denied") && denied.contains("database.query"),
            "expected permission denied without database.query: {denied}"
        );
        let mcp_denied = plugin
            .call(
                "execute_mybatis_sql",
                r#"{"sourceId":"pg:main","sql":"SELECT 1"}"#,
                &inv,
            )
            .unwrap_err();
        assert!(matches!(mcp_denied, Error::Denied(_)));
    }

    #[test]
    fn api21_execute_sql_rpc_and_mcp_tool() {
        use openidea_plugin::{
            ConnectedDataSource, DatabaseColumn, DatabaseQueryColumn, DatabaseQueryResult,
            DatabaseTableSchema, DatabaseTableSummary,
        };

        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "database.schema",
            "database.query",
            "storage",
            "events",
        ]);
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/src/main/resources/mapper/UserMapper.xml",
            "<mapper namespace=\"com.example.UserMapper\"><select id=\"findActive\">SELECT id, user_name FROM sys_user <where><if test=\"status != null\">AND status = #{status}</if></where></select></mapper>",
        );
        mock.set_connected_data_sources(
            "/project",
            vec![ConnectedDataSource {
                source_id: "mysql:dev".into(),
                name: "Dev MySQL".into(),
                driver: "mysql".into(),
                database: Some("app".into()),
            }],
        );
        mock.set_database_schemas("/project", "mysql:dev", vec!["app".into()]);
        mock.set_database_tables(
            "/project",
            "mysql:dev",
            "app",
            vec![DatabaseTableSummary {
                name: "sys_user".into(),
                kind: "table".into(),
                comment: Some("Users".into()),
            }],
        );
        mock.set_database_table_schema(
            "/project",
            &DatabaseTableRef {
                source_id: "mysql:dev".into(),
                catalog: Some("app".into()),
                schema: "app".into(),
                table: "sys_user".into(),
            },
            DatabaseTableSchema {
                comment: Some("Users".into()),
                columns: vec![
                    DatabaseColumn {
                        name: "id".into(),
                        data_type: "BIGINT".into(),
                        nullable: false,
                        default_value: None,
                        primary_key: true,
                        comment: None,
                    },
                    DatabaseColumn {
                        name: "user_name".into(),
                        data_type: "VARCHAR(64)".into(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        comment: None,
                    },
                ],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        mock.set_database_query_result(
            "/project",
            "mysql:dev",
            "SELECT id, user_name FROM sys_user",
            DatabaseQueryResult {
                columns: vec![
                    DatabaseQueryColumn {
                        name: "id".into(),
                        type_name: "BIGINT".into(),
                    },
                    DatabaseQueryColumn {
                        name: "user_name".into(),
                        type_name: "VARCHAR".into(),
                    },
                ],
                rows: vec![
                    vec![Some("1".into()), Some("alice".into())],
                    vec![Some("2".into()), Some("bob".into())],
                ],
                affected: None,
                has_more: false,
                elapsed_ms: 4,
            },
        );
        let expected_eval_sql = crate::dynamic_sql::evaluate_dynamic_sql(
            "SELECT id, user_name FROM sys_user <where><if test=\"status != null\">AND status = #{status}</if></where>",
            &json!({ "status": "ACTIVE" }),
            None,
            &[],
        )
        .executable_sql;
        mock.set_database_query_result(
            "/project",
            "mysql:dev",
            &expected_eval_sql,
            DatabaseQueryResult {
                columns: vec![
                    DatabaseQueryColumn {
                        name: "id".into(),
                        type_name: "BIGINT".into(),
                    },
                    DatabaseQueryColumn {
                        name: "user_name".into(),
                        type_name: "VARCHAR".into(),
                    },
                ],
                rows: vec![vec![Some("1".into()), Some("alice".into())]],
                affected: None,
                has_more: false,
                elapsed_ms: 2,
            },
        );

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        // 1. WebView RPC `executeSql` (with implicit single source + maxRows clamping)
        let msg = json!({
            "op": "rpc",
            "id": 10,
            "method": "executeSql",
            "params": { "sql": "SELECT id, user_name FROM sys_user", "maxRows": 1 }
        })
        .to_string();
        plugin.handle("mybatis-pro", ViewEvent::Message(msg), &inv).unwrap();
        let (_, raw) = mock.view_messages().last().cloned().unwrap();
        let rpc_res: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(rpc_res["ok"], true, "executeSql RPC failed: {rpc_res}");
        assert_eq!(rpc_res["data"]["rows"].as_array().unwrap().len(), 1);
        assert_eq!(rpc_res["data"]["hasMore"], true);
        assert_eq!(rpc_res["data"]["columns"][1]["name"], "user_name");

        // 2. MCP `get_mybatis_context` with `syncLiveDatabase: true`
        let ctx_raw = plugin
            .call("get_mybatis_context", r#"{"syncLiveDatabase":true}"#, &inv)
            .unwrap();
        let ctx_val: Value = serde_json::from_str(&ctx_raw).unwrap();
        assert_eq!(ctx_val["connectedSources"][0]["sourceId"], "mysql:dev");
        assert!(
            ctx_val["tables"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "sys_user" && t["source"] == "live-db:mysql:dev")
        );

        // 3. MCP `execute_mybatis_sql` evaluating XML statement `com.example.UserMapper.findActive`
        let mcp_raw = plugin
            .call(
                "execute_mybatis_sql",
                r#"{"namespace":"com.example.UserMapper","statementId":"findActive","params":{"status":"ACTIVE"}}"#,
                &inv,
            )
            .unwrap();
        let mcp_val: Value = serde_json::from_str(&mcp_raw).unwrap();
        assert_eq!(mcp_val["sourceId"], "mysql:dev");
        assert_eq!(mcp_val["executedSql"], expected_eval_sql);
        assert_eq!(mcp_val["rows"][0][1], "alice");
    }

    #[test]
    fn idea_parity_entity_annotations_resultmap_fix_signature_help_and_selection_ranges() {
        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "project.write",
            "database.schema",
            "storage",
            "events",
        ]);
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/sql/schema.sql",
            "CREATE TABLE sys_user (id BIGINT PRIMARY KEY, user_name VARCHAR(64), email VARCHAR(128));",
        );

        let entity_path = "/project/src/main/java/com/example/entity/User.java";
        let entity_src = concat!(
            "package com.example.entity;\n",
            "import com.baomidou.mybatisplus.annotation.*;\n",
            "@TableName(\"sys_\")\n",
            "public class User {\n",
            "    private Long id;\n",
            "    @TableField(\"user_\")\n",
            "    private String userName;\n",
            "}\n",
        );
        let mapper_path = "/project/src/main/java/com/example/mapper/UserMapper.java";
        let mapper_src = concat!(
            "package com.example.mapper;\n",
            "import com.baomidou.mybatisplus.core.conditions.query.QueryWrapper;\n",
            "public interface UserMapper {\n",
            "    default void q(QueryWrapper<Object> wrapper) {\n",
            "        wrapper.between(\"id\", 1, );\n",
            "    }\n",
            "}\n",
        );
        let xml_path = "/project/src/main/resources/mapper/UserMapper.xml";
        let xml_src = concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<mapper namespace=\"com.example.mapper.UserMapper\">\n",
            "    <resultMap id=\"BaseResultMap\" type=\"com.example.entity.User\">\n",
            "        <id column=\"id\" property=\"id\"/>\n",
            "    </resultMap>\n",
            "    <select id=\"find\" resultMap=\"BaseResultMap\">\n",
            "        SELECT id, user_name FROM sys_user WHERE user_name = #{userName, jdbcType=VARCHAR}\n",
            "    </select>\n",
            "</mapper>\n",
        );

        mock.add_file(entity_path, entity_src);
        mock.add_file(mapper_path, mapper_src);
        mock.add_file(xml_path, xml_src);

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();
        let root = plugin.ensure_project_scanned(Some(&inv));
        assert_eq!(root, "/project");

        // 1. Entity @TableName & @TableField completions
        let entity_pdoc = ProviderDoc {
            path: entity_path.into(),
            language: "java".into(),
            version: 1,
            text: entity_src.into(),
        };
        let table_comp = Providers::completion(&mut plugin, &entity_pdoc, Position::new(2, 16), None);
        assert!(
            table_comp.iter().any(|i| i.label == "sys_user"),
            "expected @TableName completion for sys_user: {:?}",
            table_comp.iter().map(|i| &i.label).collect::<Vec<_>>()
        );
        let col_entity_src = entity_src.replacen("@TableName(\"sys_\")", "@TableName(\"sys_user\")", 1);
        let col_entity_pdoc = ProviderDoc {
            path: entity_path.into(),
            language: "java".into(),
            version: 2,
            text: col_entity_src,
        };
        let col_comp = Providers::completion(&mut plugin, &col_entity_pdoc, Position::new(5, 22), None);
        assert!(
            col_comp.iter().any(|i| i.label == "user_name"),
            "expected @TableField completion for user_name: {:?}",
            col_comp.iter().map(|i| &i.label).collect::<Vec<_>>()
        );

        // 2. MB011 <resultMap> quick fix preserves existing entity field `userName`
        let xml_pdoc = ProviderDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: xml_src.into(),
        };
        let rm_actions = plugin.code_actions(&xml_pdoc, Range::new(Position::new(2, 8), Position::new(2, 8)));
        let mb011 = rm_actions
            .iter()
            .find(|a| a.title.contains("to resultMap `BaseResultMap`"))
            .expect("expected MB011 resultMap quick fix");
        let edit_text = &mb011.edits[0].1[0].text;
        assert!(
            edit_text.contains("<result column=\"user_name\" property=\"userName\"/>"),
            "expected entity field `userName` in MB011 fix: {edit_text}"
        );
        assert!(
            edit_text.contains("<result column=\"email\" property=\"email\"/>"),
            "expected email column in MB011 fix: {edit_text}"
        );

        // 3. Signature help in XML #{...} and Java QueryWrapper.between(...)
        let xml_ldoc = LangDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: xml_src.into(),
        };
        let xml_sig = plugin
            .signature_help(&xml_ldoc, Position::new(6, 75))
            .expect("expected signature help inside #{userName, ...}");
        assert_eq!(xml_sig.active_parameter, 1);

        let mapper_ldoc = LangDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: mapper_src.into(),
        };
        let java_sig = plugin
            .signature_help(&mapper_ldoc, Position::new(4, 32))
            .expect("expected signature help inside wrapper.between(\"id\", 1, )");
        assert!(java_sig.signatures[0].label.starts_with("between("));
        assert_eq!(java_sig.active_parameter, 2);

        // 4. Selection ranges inside XML #{...}
        let sel_ranges = plugin.selection_ranges(&xml_ldoc, Position::new(6, 63));
        assert!(
            sel_ranges.len() >= 3,
            "expected >= 3 nested selection ranges inside #{{...}}: {sel_ranges:?}"
        );
        let inner = &sel_ranges[0];
        let outer = sel_ranges.last().unwrap();
        assert!(
            outer.end.line >= inner.end.line,
            "selection ranges should go innermost -> outermost: {sel_ranges:?}"
        );
    }

    #[test]
    fn idea_parity_resolve_code_action_explain_entity_db_sync_and_sql_file_command() {
        use openidea_plugin::{
            ConnectedDataSource, DatabaseColumn, DatabaseQueryColumn, DatabaseQueryResult,
            DatabaseTableRef, DatabaseTableSchema, DatabaseTableSummary,
        };

        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "project.write",
            "database.schema",
            "database.query",
            "ui.output",
            "ui.notify",
            "ui.diff",
            "ui.prompt",
            "storage",
            "mcp",
            "events",
        ]);
        mock.set_project_root(Some("/project"));
        mock.add_file(
            "/project/sql/order.sql",
            "CREATE TABLE sys_order (id BIGINT PRIMARY KEY, order_no VARCHAR(64));",
        );
        let entity_path = "/project/src/main/java/com/example/entity/User.java";
        let entity_src = concat!(
            "package com.example.entity;\n",
            "import com.baomidou.mybatisplus.annotation.TableName;\n",
            "@TableName(\"sys_user\")\n",
            "public class User {\n",
            "    private Long id;\n",
            "    private String userName;\n",
            "    private String legacyCode;\n",
            "}\n",
        );
        let mapper_path = "/project/src/main/java/com/example/mapper/UserMapper.java";
        let mapper_src = concat!(
            "package com.example.mapper;\n",
            "import java.util.List;\n",
            "public interface UserMapper {\n",
            "    List<com.example.entity.User> findByUserName(String userName);\n",
            "}\n",
        );
        let xml_path = "/project/src/main/resources/mapper/UserMapper.xml";
        let xml_src = concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<mapper namespace=\"com.example.mapper.UserMapper\">\n",
            "    <select id=\"findAll\" resultType=\"com.example.entity.User\">\n",
            "        SELECT id, user_name FROM sys_user\n",
            "    </select>\n",
            "</mapper>\n",
        );
        mock.add_file(entity_path, entity_src);
        mock.add_file(mapper_path, mapper_src);
        mock.add_file(xml_path, xml_src);

        mock.set_connected_data_sources(
            "/project",
            vec![ConnectedDataSource {
                source_id: "mysql:dev".into(),
                name: "Dev MySQL".into(),
                driver: "mysql".into(),
                database: Some("app".into()),
            }],
        );
        mock.set_database_schemas("/project", "mysql:dev", vec!["app".into()]);
        mock.set_database_tables(
            "/project",
            "mysql:dev",
            "app",
            vec![DatabaseTableSummary {
                name: "sys_user".into(),
                kind: "table".into(),
                comment: None,
            }],
        );
        mock.set_database_table_schema(
            "/project",
            &DatabaseTableRef {
                source_id: "mysql:dev".into(),
                catalog: Some("app".into()),
                schema: "app".into(),
                table: "sys_user".into(),
            },
            DatabaseTableSchema {
                comment: None,
                columns: vec![
                    DatabaseColumn {
                        name: "id".into(),
                        data_type: "BIGINT".into(),
                        nullable: false,
                        default_value: None,
                        primary_key: true,
                        comment: None,
                    },
                    DatabaseColumn {
                        name: "user_name".into(),
                        data_type: "VARCHAR(64)".into(),
                        nullable: false,
                        default_value: None,
                        primary_key: false,
                        comment: None,
                    },
                    DatabaseColumn {
                        name: "email".into(),
                        data_type: "VARCHAR(128)".into(),
                        nullable: true,
                        default_value: None,
                        primary_key: false,
                        comment: None,
                    },
                ],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
            },
        );
        mock.set_database_query_result(
            "/project",
            "mysql:dev",
            "EXPLAIN SELECT id FROM sys_user",
            DatabaseQueryResult {
                columns: vec![DatabaseQueryColumn {
                    name: "type".into(),
                    type_name: "VARCHAR".into(),
                }],
                rows: vec![vec![Some("index".into())]],
                affected: None,
                has_more: false,
                elapsed_ms: 1,
            },
        );

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        // Sync live DB schema first so entity-vs-DB uses live DB columns
        plugin
            .handle(
                "mybatis-pro",
                ViewEvent::Message(r#"{"op":"rpc","id":1,"method":"syncLiveSchemas","params":{"sourceId":"mysql:dev","schema":"app"}}"#.into()),
                &inv,
            )
            .unwrap();

        // 1. Lazy CodeAction: extract-sql-custom
        let xml_pdoc = ProviderDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: xml_src.into(),
        };
        let xml_actions = plugin.code_actions(&xml_pdoc, Range::new(Position::new(3, 15), Position::new(3, 28)));
        let custom_action = xml_actions
            .into_iter()
            .find(|a| a.data.as_deref().is_some_and(|d| d.starts_with("extract-sql-custom:")))
            .expect("expected lazy extract-sql-custom code action");
        mock.answer_next_prompt(Some(&["Custom_Cols"]));
        let resolved_custom = plugin.resolve_code_action(&xml_pdoc, custom_action).unwrap();
        let joined_custom: String = resolved_custom.edits[0]
            .1
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined_custom.contains("<include refid=\"Custom_Cols\"/>"));
        assert!(joined_custom.contains("<sql id=\"Custom_Cols\">"));

        // 2. Lazy CodeAction: gen-xml-style
        let mapper_pdoc = ProviderDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: mapper_src.into(),
        };
        let java_actions = plugin.code_actions(&mapper_pdoc, Range::new(Position::new(3, 35), Position::new(3, 35)));
        let style_action = java_actions
            .into_iter()
            .find(|a| a.data.as_deref().is_some_and(|d| d.starts_with("gen-xml-style:")))
            .expect("expected lazy gen-xml-style code action");
        mock.answer_next_prompt(Some(&["dynamic-if"]));
        let resolved_style = plugin.resolve_code_action(&mapper_pdoc, style_action).unwrap();
        assert_eq!(resolved_style.edits[0].0, xml_path);
        assert!(resolved_style.edits[0].1[0].text.contains("id=\"findByUserName\""));

        // 3. RPC `executeSql` with `explain: true`
        let explain_msg = json!({
            "op": "rpc",
            "id": 2,
            "method": "executeSql",
            "params": { "sql": "SELECT id FROM sys_user", "explain": true }
        })
        .to_string();
        plugin.handle("mybatis-pro", ViewEvent::Message(explain_msg), &inv).unwrap();
        let (_, raw_explain) = mock.view_messages().last().cloned().unwrap();
        let explain_res: Value = serde_json::from_str(&raw_explain).unwrap();
        assert_eq!(explain_res["ok"], true, "explain RPC failed: {explain_res}");
        assert_eq!(explain_res["data"]["executedSql"], "EXPLAIN SELECT id FROM sys_user");
        assert_eq!(explain_res["data"]["rows"][0][0], "index");

        // 4. RPC `sendToOutput`
        let out_msg = json!({
            "op": "rpc",
            "id": 3,
            "method": "sendToOutput",
            "params": { "channel": "MyBatis SQL Log", "text": "SELECT id FROM sys_user;" }
        })
        .to_string();
        plugin.handle("mybatis-pro", ViewEvent::Message(out_msg), &inv).unwrap();
        let output_map = mock.output();
        assert!(
            output_map
                .get("MyBatis SQL Log")
                .is_some_and(|s| s.contains("SELECT id FROM sys_user;")),
            "expected SQL written to Output channel: {output_map:?}"
        );

        // 5. RPC `syncEntityWithDb`
        let sync_msg = json!({
            "op": "rpc",
            "id": 4,
            "method": "syncEntityWithDb",
            "params": { "entityName": "com.example.entity.User", "dialect": "mysql" }
        })
        .to_string();
        plugin.handle("mybatis-pro", ViewEvent::Message(sync_msg), &inv).unwrap();
        let (_, raw_sync) = mock.view_messages().last().cloned().unwrap();
        let sync_res: Value = serde_json::from_str(&raw_sync).unwrap();
        assert_eq!(sync_res["ok"], true, "syncEntityWithDb RPC failed: {sync_res}");
        let missing_entity = sync_res["data"]["missingInEntity"].as_array().unwrap();
        assert!(missing_entity.iter().any(|v| v.as_str().unwrap().contains("email")));
        let missing_db = sync_res["data"]["missingInDb"].as_array().unwrap();
        assert!(missing_db.iter().any(|v| v.as_str().unwrap().contains("legacyCode")));
        assert!(!sync_res["data"]["mergedEntity"].as_str().unwrap().is_empty());
        assert!(!sync_res["data"]["alterDdl"].as_str().unwrap().is_empty());

        // 6. Command `generate-crud-from-sql-file` with JSON `{ "path": ... }` context arg
        plugin
            .run_command(
                "generate-crud-from-sql-file",
                &inv,
                Some(r#"{"path":"/project/sql/order.sql"}"#),
            )
            .unwrap();
        let (_, open_tab_raw) = mock.view_messages().last().cloned().unwrap();
        let open_tab_val: Value = serde_json::from_str(&open_tab_raw).unwrap();
        assert_eq!(open_tab_val["pending"]["payload"]["selectedTable"], "sys_order");
        assert_eq!(open_tab_val["pending"]["payload"]["selectedTables"][0], "sys_order");
    }

    #[test]
    fn api_1_21_rename_completion_resolve_semantics_console_links_db_and_manifest() {
        use openidea_plugin::{
            ConnectedDataSource, DatabaseColumn, DatabaseTableSchema, SymbolInfo,
        };

        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "project.write",
            "editor.read",
            "editor.write",
            "storage",
            "events",
            "clipboard",
            "database.schema",
            "database.query",
            "code.semantics",
            "run.output",
        ]);
        seed_mybatis_project(&mock);
        mock.on_own_command("console-link-restore-sql", |_| Ok(None));
        mock.on_own_command("console-link-jump-statement", |_| Ok(None));

        let mut plugin = MyBatisPlugin::default();
        let inv = mock.invocation();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        plugin
            .handle("mybatis-pro", ViewEvent::Message(r#"{"op":"ready"}"#.into()), &inv)
            .unwrap();

        // 1. run.output subscription + clickable console link rules registered on activation
        assert!(
            mock.subscriptions().contains(&EventKind::RunOutput),
            "expected EventKind::RunOutput subscription"
        );
        let link_rules = mock.console_links();
        assert_eq!(link_rules.len(), 2);
        let manifest_toml = include_str!("../plugin.toml");
        for lr in &link_rules {
            let needle = format!("id = \"{}\"", lr.command);
            assert!(
                manifest_toml.contains(&needle),
                "console link command {} must be declared in plugin.toml",
                lr.command
            );
        }
        assert!(manifest_toml.contains("\"code.semantics\""));
        assert!(manifest_toml.contains("\"run.output\""));
        assert!(manifest_toml.contains("\"rename\""));
        assert!(manifest_toml.contains("resourceExtname == .sql && !resourceIsDir"));
        assert!(manifest_toml.contains("database.source.context"));
        assert!(manifest_toml.contains("database.schema.context"));
        assert!(manifest_toml.contains("database.column.context"));

        // 2. RenameProvider: Mapper method <-> XML <select id>, <sql id> <-> <include refid>,
        //    <resultMap id> <-> resultMap="...", and @Param("status") <-> #{status}
        let mapper_path = "/project/src/main/java/com/example/mapper/SysUserMapper.java";
        let xml_path = "/project/src/main/resources/mapper/SysUserMapper.xml";
        let mapper_doc = ProviderDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: SAMPLE_MAPPER_JAVA.into(),
        };
        let xml_doc = ProviderDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: SAMPLE_XML.into(),
        };

        let mapper_idx = crate::text_util::LineIndex::new(SAMPLE_MAPPER_JAVA);
        let method_pos = mapper_idx.position(
            SAMPLE_MAPPER_JAVA,
            SAMPLE_MAPPER_JAVA.find("selectByStatus").unwrap() + 2,
        );
        let prep_m = plugin.prepare_rename(&mapper_doc, method_pos).unwrap();
        assert_eq!(prep_m.placeholder.as_deref(), Some("selectByStatus"));
        let rename_m = plugin.rename(&mapper_doc, method_pos, "selectActiveUsers").unwrap();
        assert_eq!(rename_m.len(), 2);
        assert!(rename_m.iter().any(|(p, edits)| p == mapper_path && edits[0].text == "selectActiveUsers"));
        assert!(rename_m.iter().any(|(p, edits)| p == xml_path && edits[0].text == "selectActiveUsers"));

        let param_pos = mapper_idx.position(
            SAMPLE_MAPPER_JAVA,
            SAMPLE_MAPPER_JAVA.find("@Param(\"status\")").unwrap() + 8,
        );
        let prep_p = plugin.prepare_rename(&mapper_doc, param_pos).unwrap();
        assert_eq!(prep_p.placeholder.as_deref(), Some("status"));
        let rename_p = plugin.rename(&mapper_doc, param_pos, "userStatus").unwrap();
        let renamed_mapper_src = apply_text_edits(
            SAMPLE_MAPPER_JAVA,
            &rename_p
                .iter()
                .find(|(p, _)| p == mapper_path)
                .unwrap()
                .1,
        );
        let renamed_xml_src = apply_text_edits(
            SAMPLE_XML,
            &rename_p.iter().find(|(p, _)| p == xml_path).unwrap().1,
        );
        assert!(renamed_mapper_src.contains("@Param(\"userStatus\")"));
        assert!(renamed_xml_src.contains("<if test=\"userStatus != null and userStatus != ''\">"));
        assert!(renamed_xml_src.contains("AND status = #{userStatus}"));

        let xml_idx = crate::text_util::LineIndex::new(SAMPLE_XML);
        let inc_pos = xml_idx.position(SAMPLE_XML, SAMPLE_XML.find("Base_Column_List").unwrap() + 2);
        let rename_sql = plugin.rename(&xml_doc, inc_pos, "User_Columns").unwrap();
        assert_eq!(rename_sql[0].0, xml_path);
        assert_eq!(rename_sql[0].1.len(), 2);

        let rmap_pos = xml_idx.position(SAMPLE_XML, SAMPLE_XML.find("BaseResultMap").unwrap() + 2);
        let rename_rm = plugin.rename(&xml_doc, rmap_pos, "UserResultMap").unwrap();
        assert_eq!(rename_rm[0].0, xml_path);
        assert_eq!(rename_rm[0].1.len(), 2);

        // 3. CompletionResolveProvider: preserves incomplete + opaque data and enriches doc/detail/additional_edits
        let typed_mapper = SAMPLE_MAPPER_JAVA.replace("findByUserName", "findByUser");
        let comp_doc = ProviderDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: typed_mapper.clone(),
        };
        let comp_list = plugin.completion_list(&comp_doc, Position::new(9, 20), None);
        assert!(comp_list.incomplete);
        let resolvable = <MyBatisPlugin as CompletionResolveProvider>::completion(
            &mut plugin,
            &comp_doc,
            Position::new(9, 20),
            None,
        );
        assert!(resolvable.incomplete);
        let candidate = resolvable
            .items
            .iter()
            .find(|i| i.item.label == "findByUserName")
            .cloned()
            .expect("expected resolvable findByUserName item");
        assert!(candidate.data.as_deref().is_some_and(|d| d.starts_with("mb:method:")));

        // Seed code.semantics mock responses (including jdt:// external URI)
        mock.set_lsp_hover("/project", mapper_path, Position::new(9, 10), "`SysUser` — external JAR docs");
        mock.set_lsp_type_definition(
            "/project",
            mapper_path,
            Position::new(9, 10),
            vec![Location {
                path: "jdt://contents/demo.jar/com.example.entity/SysUser.class".into(),
                range: Range::new(Position::new(0, 0), Position::new(0, 1)),
            }],
        );
        mock.set_lsp_document_symbols(
            "/project",
            "jdt://contents/demo.jar/com.example.entity/SysUser.class",
            vec![SymbolInfo {
                name: "userName".into(),
                kind: "field".into(),
                container: Some("SysUser".into()),
                location: Location {
                    path: "jdt://contents/demo.jar/com.example.entity/SysUser.class".into(),
                    range: Range::new(Position::new(1, 2), Position::new(1, 10)),
                },
            }],
        );
        let orig_label = candidate.item.label.clone();
        let orig_insert = candidate.item.insert_text.clone();
        let orig_replace = candidate.item.replace;
        let resolved = plugin.resolve(&comp_doc, candidate).unwrap();
        assert_eq!(resolved.label, orig_label);
        assert_eq!(resolved.insert_text, orig_insert);
        assert_eq!(resolved.replace, orig_replace);
        assert!(resolved.documentation.as_deref().is_some_and(|d| d.contains("sys_user")));
        assert!(resolved.documentation.as_deref().is_some_and(|d| d.contains("jdt://")));

        // 4. code.semantics Hover fallback when denied
        let hover_some = plugin.hover(
            &HoverDoc {
                path: mapper_path.into(),
                language: "java".into(),
                version: 1,
                text: SAMPLE_MAPPER_JAVA.into(),
            },
            method_pos,
        );
        assert!(hover_some.is_some());

        // 5. RunOutput event buffering + getLiveConsoleLogs RPC + console-link-restore-sql & console-link-jump-statement
        let chunk1 = RunOutputEvent {
            run_id: "run-1".into(),
            config_id: Some("boot-app".into()),
            stream: "stdout".into(),
            text: "==>  Preparing: SELECT id, status FROM sys_user WHERE status = ?\n==> Parameters: ACTIVE(String)\n<==      Total: 2\n".into(),
        };
        plugin.handle_events(
            &[Event::Other {
                kind: "run-output".into(),
                data: serde_json::to_string(&chunk1).unwrap(),
            }],
            &inv,
        );
        plugin
            .handle(
                "mybatis-pro",
                ViewEvent::Message(
                    json!({
                        "op": "rpc",
                        "id": 10,
                        "method": "getLiveConsoleLogs",
                        "params": { "dialect": "mysql" }
                    })
                    .to_string(),
                ),
                &inv,
            )
            .unwrap();
        let (_, live_raw) = mock.view_messages().last().cloned().unwrap();
        let live_json: Value = serde_json::from_str(&live_raw).unwrap();
        assert_eq!(live_json["ok"], true);
        assert_eq!(live_json["data"]["entries"].as_array().unwrap().len(), 1);
        assert!(live_json["data"]["entries"][0]["executableSql"].as_str().unwrap().contains("'ACTIVE'"));

        plugin
            .run_command(
                "console-link-restore-sql",
                &inv,
                Some(r#"{"text":"==>  Preparing: SELECT id, status FROM sys_user WHERE status = ?","line":"==>  Preparing: SELECT id, status FROM sys_user WHERE status = ?"}"#),
            )
            .unwrap();
        let (_, restored_msg) = mock.view_messages().last().cloned().unwrap();
        assert!(restored_msg.contains("sqllog"));
        assert!(restored_msg.contains("ACTIVE"));

        plugin
            .run_command(
                "console-link-jump-statement",
                &inv,
                Some(r#"{"text":"com.example.mapper.SysUserMapper.selectByStatus"}"#),
            )
            .unwrap();
        assert!(mock.opened_locations().iter().any(|(p, _, _)| p == xml_path));

        // 6. Database granular context commands & open-console / open-table-data APIs
        mock.set_connected_data_sources(
            "/project",
            vec![ConnectedDataSource {
                source_id: "mysql-1".into(),
                name: "LocalMySQL".into(),
                driver: "mysql".into(),
                database: Some("app".into()),
            }],
        );
        mock.set_database_schemas("/project", "mysql-1", vec!["app".into()]);
        mock.set_database_tables(
            "/project",
            "mysql-1",
            "app",
            vec![openidea_plugin::DatabaseTableSummary {
                name: "sys_user".into(),
                kind: "table".into(),
                comment: Some("Users".into()),
            }],
        );
        mock.set_database_table_schema(
            "/project",
            &DatabaseTableRef {
                source_id: "mysql-1".into(),
                catalog: None,
                schema: "app".into(),
                table: "sys_user".into(),
            },
            DatabaseTableSchema {
                columns: vec![DatabaseColumn {
                    name: "id".into(),
                    data_type: "BIGINT".into(),
                    nullable: false,
                    primary_key: true,
                    default_value: None,
                    comment: Some("PK".into()),
                }],
                indexes: Vec::new(),
                foreign_keys: vec![],
                comment: Some("Users".into()),
            },
        );

        plugin
            .run_command(
                "sync-db-source-schemas",
                &inv,
                Some(r#"{"sources":[{"sourceId":"mysql-1","name":"LocalMySQL","driver":"mysql","readOnly":false}]}"#),
            )
            .unwrap();
        plugin
            .run_command(
                "open-db-console-for-schema",
                &inv,
                Some(r#"{"schemas":[{"sourceId":"mysql-1","catalog":null,"schema":"app","kind":"schema","driver":"mysql"}]}"#),
            )
            .unwrap();
        plugin
            .run_command(
                "open-db-table-data",
                &inv,
                Some(r#"{"tables":[{"sourceId":"mysql-1","catalog":null,"schema":"app","table":"sys_user","driver":"mysql"}]}"#),
            )
            .unwrap();
        plugin
            .run_command(
                "copy-db-column-result-mapping",
                &inv,
                Some(r#"{"columns":[{"sourceId":"mysql-1","catalog":null,"schema":"app","table":"sys_user","column":"user_name","typeName":"VARCHAR","nullable":false,"primaryKey":false,"foreignKey":false,"driver":"mysql"}]}"#),
            )
            .unwrap();
        assert_eq!(mock.opened_db_consoles().len(), 1);
        assert_eq!(mock.opened_db_tables().len(), 1);
        assert!(mock.clipboard().unwrap().contains("<result column=\"user_name\" property=\"userName\" jdbcType=\"VARCHAR\"/>"));

        // 7. WebView RPCs `openInDbConsole` and `openDbTableData`
        plugin
            .handle(
                "mybatis-pro",
                ViewEvent::Message(
                    json!({
                        "op": "rpc",
                        "id": 11,
                        "method": "openInDbConsole",
                        "params": { "sourceId": "mysql-1", "sql": "SELECT 1;" }
                    })
                    .to_string(),
                ),
                &inv,
            )
            .unwrap();
        plugin
            .handle(
                "mybatis-pro",
                ViewEvent::Message(
                    json!({
                        "op": "rpc",
                        "id": 12,
                        "method": "openDbTableData",
                        "params": { "sourceId": "mysql-1", "schema": "app", "table": "sys_user" }
                    })
                    .to_string(),
                ),
                &inv,
            )
            .unwrap();
        assert_eq!(mock.opened_db_consoles().len(), 2);
        assert_eq!(mock.opened_db_tables().len(), 2);
    }

    #[test]
    fn api_1_21_code_semantics_graceful_degradation_when_denied() {
        let mock = MockHost::install().with_capabilities(&["project.read", "editor.read"]);
        seed_mybatis_project(&mock);
        let mapper_path = "/project/src/main/java/com/example/mapper/SysUserMapper.java";
        mock.set_lsp_hover("/project", mapper_path, Position::new(8, 18), "should not leak when denied");

        let mut plugin = MyBatisPlugin::default();
        let idx = crate::text_util::LineIndex::new(SAMPLE_MAPPER_JAVA);
        let pos = idx.position(
            SAMPLE_MAPPER_JAVA,
            SAMPLE_MAPPER_JAVA.find("selectByStatus").unwrap() + 2,
        );
        let h = plugin.hover(
            &HoverDoc {
                path: mapper_path.into(),
                language: "java".into(),
                version: 1,
                text: SAMPLE_MAPPER_JAVA.into(),
            },
            pos,
        );
        assert!(h.is_some());
        assert!(
            !h.unwrap().markdown.contains("Semantic Info (LSP)"),
            "hover must degrade cleanly without LSP section when code.semantics is denied"
        );
    }

    fn apply_text_edits(text: &str, edits: &[TextEdit]) -> String {
        let idx = crate::text_util::LineIndex::new(text);
        let mut byte_edits: Vec<(usize, usize, &str)> = edits
            .iter()
            .map(|e| {
                let s = idx.offset(text, e.range.start).expect("valid start offset");
                let end = idx.offset(text, e.range.end).expect("valid end offset");
                assert!(s <= end);
                (s, end, e.text.as_str())
            })
            .collect();
        byte_edits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for w in byte_edits.windows(2) {
            assert!(
                w[1].1 <= w[0].0,
                "overlapping rename edits: {:?} vs {:?}",
                w[1],
                w[0]
            );
        }
        let mut out = text.to_owned();
        for (s, end, rep) in byte_edits {
            out.replace_range(s..end, rep);
        }
        out
    }

    #[test]
    fn rename_param_updates_dynamic_sql_ognl_respects_scopes_and_declines_unsafe() {
        let mock = MockHost::install().with_capabilities(&["project.read", "editor.read", "events"]);
        mock.set_project_root(Some("/proj"));
        let mapper_path = "/proj/src/main/java/com/example/UserMapper.java";
        let xml_path = "/proj/src/main/resources/UserMapper.xml";

        let mapper_src = r#"package com.example;
import org.apache.ibatis.annotations.Mapper;
import org.apache.ibatis.annotations.Param;
import java.util.List;
@Mapper
public interface UserMapper {
    List<Integer> selectByStatus(@Param("status") String status, @Param("user") Object user);
}"#;

        // 1. Reviewer exact reproduction via public RenameProvider
        let repro_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.example.UserMapper">
  <select id="selectByStatus" resultType="int">
    SELECT id FROM sys_user
    <where><if test="status != null">status = #{status}</if></where>
  </select>
</mapper>"#;

        mock.add_file(mapper_path, mapper_src);
        mock.add_file(xml_path, repro_xml);

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let mapper_doc = ProviderDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: mapper_src.into(),
        };
        let mut xml_doc = ProviderDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: repro_xml.into(),
        };
        let _ = <MyBatisPlugin as DocumentIndexer>::index(
            &mut plugin,
            &IndexDoc {
                path: mapper_path.into(),
                text: mapper_src.into(),
                symbols: Vec::new(),
            },
        );
        let _ = <MyBatisPlugin as DocumentIndexer>::index(
            &mut plugin,
            &IndexDoc {
                path: xml_path.into(),
                text: repro_xml.into(),
                symbols: Vec::new(),
            },
        );

        let m_idx = crate::text_util::LineIndex::new(mapper_src);
        let p_pos = m_idx.position(mapper_src, mapper_src.find("@Param(\"status\")").unwrap() + 8);
        let prep = plugin.prepare_rename(&mapper_doc, p_pos).unwrap();
        assert_eq!(prep.placeholder.as_deref(), Some("status"));
        let edits = plugin.rename(&mapper_doc, p_pos, "userStatus").unwrap();
        let new_mapper = apply_text_edits(
            mapper_src,
            &edits.iter().find(|(p, _)| p == mapper_path).unwrap().1,
        );
        let new_repro_xml = apply_text_edits(
            repro_xml,
            &edits.iter().find(|(p, _)| p == xml_path).unwrap().1,
        );
        assert!(new_mapper.contains("@Param(\"userStatus\")"));
        assert!(
            new_repro_xml.contains("<if test=\"userStatus != null\">status = #{userStatus}</if>"),
            "unexpected XML after rename: {new_repro_xml}"
        );

        // 2. Complex OGNL, XML entities, string literals, static call, <foreach>, self-shadowing <bind>, and XML-initiated OGNL rename
        let complex_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.example.UserMapper">
  <select id="selectByStatus" resultType="int">
    SELECT id FROM sys_user
    <where>
      <if test="status != null &amp;&amp; status.trim() != &quot;status&quot; and user.status != 'status'">
        AND status = #{status}
      </if>
      <choose>
        <when test="@org.apache.commons.lang3.StringUtils@isNotBlank(status)">
          AND status = #{status}
        </when>
      </choose>
      <foreach collection="status" item="status" index="idx" open="(" separator="," close=")">
        <if test="status != null">#{status}</if>
      </foreach>
      <bind name="status" value="'%' + status + '%'"/>
      <if test="status != null">AND pattern = #{status}</if>
    </where>
  </select>
</mapper>"#;

        mock.add_file(xml_path, complex_xml);
        let mut plugin2 = MyBatisPlugin::default();
        plugin2.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let _ = <MyBatisPlugin as DocumentIndexer>::index(
            &mut plugin2,
            &IndexDoc {
                path: mapper_path.into(),
                text: mapper_src.into(),
                symbols: Vec::new(),
            },
        );
        let _ = <MyBatisPlugin as DocumentIndexer>::index(
            &mut plugin2,
            &IndexDoc {
                path: xml_path.into(),
                text: complex_xml.into(),
                symbols: Vec::new(),
            },
        );
        xml_doc.text = complex_xml.into();

        // Initiate rename directly from `status` inside `<when test="...@isNotBlank(status)">`
        let x_idx = crate::text_util::LineIndex::new(complex_xml);
        let ognl_status_off = complex_xml.find("isNotBlank(status)").unwrap() + "isNotBlank(".len() + 2;
        let ognl_pos = x_idx.position(complex_xml, ognl_status_off);
        let prep_xml = plugin2.prepare_rename(&xml_doc, ognl_pos).unwrap();
        assert_eq!(prep_xml.placeholder.as_deref(), Some("status"));
        let edits2 = plugin2.rename(&xml_doc, ognl_pos, "userStatus").unwrap();
        let updated_complex_xml = apply_text_edits(
            complex_xml,
            &edits2.iter().find(|(p, _)| p == xml_path).unwrap().1,
        );
        assert!(updated_complex_xml.contains("test=\"userStatus != null &amp;&amp; userStatus.trim() != &quot;status&quot; and user.status != 'status'\""));
        assert!(updated_complex_xml.contains("AND status = #{userStatus}"));
        assert!(updated_complex_xml.contains("@org.apache.commons.lang3.StringUtils@isNotBlank(userStatus)"));
        assert!(updated_complex_xml.contains("<foreach collection=\"userStatus\" item=\"status\" index=\"idx\""));
        assert!(updated_complex_xml.contains("<if test=\"status != null\">#{status}</if>"));
        assert!(updated_complex_xml.contains("<bind name=\"status\" value=\"'%' + userStatus + '%'\"/>"));
        assert!(updated_complex_xml.contains("<if test=\"status != null\">AND pattern = #{status}</if>"));

        // 3. Unsafe scenarios MUST be declined
        let unsafe_xml_cases = [
            // Malformed OGNL
            r#"<select id="selectByStatus">SELECT 1 <if test="status == 'unclosed">#{status}</if></select>"#,
            // Implicit _parameter in OGNL
            r#"<select id="selectByStatus">SELECT 1 <if test="_parameter.containsKey('status')">#{status}</if></select>"#,
            // Projection `.{`
            r#"<select id="selectByStatus">SELECT 1 <if test="status.{id}.size() > 0">#{status}</if></select>"#,
            // Unresolved include
            r#"<select id="selectByStatus"><include refid="MissingFrag"/> WHERE status = #{status}</select>"#,
            // Included fragment referencing `status`
            r#"<sql id="Frag">AND status = #{status}</sql><select id="selectByStatus"><include refid="Frag"/></select>"#,
            // Capture by foreach item `userStatus`
            r#"<select id="selectByStatus"><foreach collection="user.items" item="userStatus">#{status}</foreach></select>"#,
            // Conditional <bind name="status"> inside <if> followed by later reference
            r#"<select id="selectByStatus"><if test="user != null"><bind name="status" value="'X'"/></if><if test="status != null">#{status}</if></select>"#,
        ];

        for body in unsafe_xml_cases {
            let full_xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mapper namespace=\"com.example.UserMapper\">\n{body}\n</mapper>"
            );
            mock.add_file(xml_path, &full_xml);
            let mut p = MyBatisPlugin::default();
            p.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
            let _ = <MyBatisPlugin as DocumentIndexer>::index(
                &mut p,
                &IndexDoc {
                    path: mapper_path.into(),
                    text: mapper_src.into(),
                    symbols: Vec::new(),
                },
            );
            let _ = <MyBatisPlugin as DocumentIndexer>::index(
                &mut p,
                &IndexDoc {
                    path: xml_path.into(),
                    text: full_xml,
                    symbols: Vec::new(),
                },
            );
            assert!(
                p.rename(&mapper_doc, p_pos, "userStatus").is_err(),
                "expected unsafe rename to be declined for XML case: {body}"
            );
        }

        // Mapper-side collision & inline SQL annotation decline
        let colliding_mapper = r#"package com.example;
import org.apache.ibatis.annotations.*;
@Mapper
public interface UserMapper {
    List<Integer> selectByStatus(@Param("status") String status, @Param("userStatus") String userStatus);
}"#;
        mock.add_file(mapper_path, colliding_mapper);
        mock.add_file(xml_path, repro_xml);
        let mut p_col = MyBatisPlugin::default();
        p_col.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let _ = <MyBatisPlugin as DocumentIndexer>::index(
            &mut p_col,
            &IndexDoc {
                path: mapper_path.into(),
                text: colliding_mapper.into(),
                symbols: Vec::new(),
            },
        );
        let c_idx = crate::text_util::LineIndex::new(colliding_mapper);
        let c_pos = c_idx.position(colliding_mapper, colliding_mapper.find("@Param(\"status\")").unwrap() + 8);
        assert!(p_col.rename(&ProviderDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: colliding_mapper.into(),
        }, c_pos, "userStatus").is_err());

        let annotated_mapper = r#"package com.example;
import org.apache.ibatis.annotations.*;
@Mapper
public interface UserMapper {
    @Select("SELECT id FROM sys_user WHERE status = #{status}")
    List<Integer> selectByStatus(@Param("status") String status);
}"#;
        mock.add_file(mapper_path, annotated_mapper);
        let mut p_ann = MyBatisPlugin::default();
        p_ann.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let _ = <MyBatisPlugin as DocumentIndexer>::index(
            &mut p_ann,
            &IndexDoc {
                path: mapper_path.into(),
                text: annotated_mapper.into(),
                symbols: Vec::new(),
            },
        );
        let a_idx = crate::text_util::LineIndex::new(annotated_mapper);
        let a_pos = a_idx.position(annotated_mapper, annotated_mapper.find("@Param(\"status\")").unwrap() + 8);
        assert!(p_ann.rename(&ProviderDoc {
            path: mapper_path.into(),
            language: "java".into(),
            version: 1,
            text: annotated_mapper.into(),
        }, a_pos, "userStatus").is_err());
    }

    #[test]
    fn status_bar_icon_only_jdbctype_mapping_jump_fallback_and_cold_panel_pending() {
        let manifest = include_str!("../plugin.toml");
        let sb_section = manifest
            .split("[[contributes.statusBar]]")
            .nth(1)
            .and_then(|s| s.split("\n[").next())
            .expect("statusBar section");
        assert!(sb_section.contains("icon = \"icons/mybatis.svg\""));
        assert!(sb_section.contains("iconDark = \"icons/mybatis_dark.svg\""));
        assert!(!sb_section.contains("\ntext ="));
        assert!(manifest.contains("menu = \"runConsole.toolbar\""));

        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "editor.read",
            "clipboard",
            "ui.notify",
        ]);
        seed_mybatis_project(&mock);
        let mapper_path = "/project/src/main/java/com/example/mapper/SysUserMapper.java";
        let xml_path = "/project/src/main/resources/mapper/SysUserMapper.xml";
        mock.open_editor(mapper_path, "java", SAMPLE_MAPPER_JAVA, &[(0, 0, 0, 0)]);

        let mut plugin = MyBatisPlugin::default();
        let inv = mock.invocation();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();

        let sb = mock.status_items().get(STATUS_BAR_ID).cloned().expect("status item");
        assert_eq!(sb.text, "", "status bar item must stay icon-only with empty text");
        assert!(sb.tooltip.as_deref().is_some_and(|t| t.contains("MyBatisCodeHelperPro")));

        // Cold panel open_panel_tab retains pending_panel_action until View `ready`
        plugin
            .run_command(
                "console-link-restore-sql",
                &inv,
                Some(r#"{"text":"==>  Preparing: SELECT 1 FROM sys_user"}"#),
            )
            .unwrap();
        assert!(plugin.pending_panel_action.is_some());
        plugin
            .handle("mybatis-pro", ViewEvent::Message(r#"{"op":"ready"}"#.into()), &inv)
            .unwrap();
        assert!(plugin.pending_panel_action.is_none());
        let (_, init_raw) = mock.view_messages().last().cloned().unwrap();
        let init_val: Value = serde_json::from_str(&init_raw).unwrap();
        assert_eq!(init_val["pending"]["tab"], "sqllog");
        assert!(
            init_val["pending"]["payload"]["rawLog"]
                .as_str()
                .is_some_and(|s| s.contains("SELECT 1 FROM sys_user"))
        );

        // `jump-to-counterpart` falls back to counterpart file when caret is on line 0
        plugin.run_command("jump-to-counterpart", &inv, None).unwrap();
        assert!(mock.opened_locations().iter().any(|(p, _, _)| p == xml_path));

        // `copy-db-column-result-mapping` maps INT -> INTEGER and DATETIME -> TIMESTAMP
        plugin
            .run_command(
                "copy-db-column-result-mapping",
                &inv,
                Some(
                    r#"{"columns":[
                        {"sourceId":"mysql-1","schema":"app","table":"sys_user","column":"age","typeName":"INT(11)","nullable":true,"primaryKey":false,"foreignKey":false,"driver":"mysql"},
                        {"sourceId":"mysql-1","schema":"app","table":"sys_user","column":"created_at","typeName":"DATETIME","nullable":true,"primaryKey":false,"foreignKey":false,"driver":"mysql"}
                    ]}"#,
                ),
            )
            .unwrap();
        let clip = mock.clipboard().unwrap();
        assert!(clip.contains("jdbcType=\"INTEGER\""), "unexpected mapping: {clip}");
        assert!(clip.contains("jdbcType=\"TIMESTAMP\""), "unexpected mapping: {clip}");
    }

    #[test]
    fn open_db_table_data_preserves_table_source_id_catalog_and_schema_across_multiple_sources() {
        use openidea_plugin::{
            ConnectedDataSource, DatabaseColumn, DatabaseTableSchema, DatabaseTableSummary,
        };

        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "database.schema",
            "database.query",
            "storage",
            "events",
        ]);
        mock.set_project_root(Some("/project"));
        mock.set_connected_data_sources(
            "/project",
            vec![
                ConnectedDataSource {
                    source_id: "src-a".into(),
                    name: "SourceA".into(),
                    driver: "mysql".into(),
                    database: Some("shop_a".into()),
                },
                ConnectedDataSource {
                    source_id: "src-b".into(),
                    name: "SourceB".into(),
                    driver: "postgresql".into(),
                    database: Some("shop_b".into()),
                },
            ],
        );
        mock.set_database_schemas("/project", "src-a", vec!["public_a".into()]);
        mock.set_database_tables("/project", "src-a", "public_a", vec![]);
        mock.set_database_schemas("/project", "src-b", vec!["app".into()]);
        mock.set_database_tables(
            "/project",
            "src-b",
            "app",
            vec![DatabaseTableSummary {
                name: "orders".into(),
                kind: "table".into(),
                comment: Some("Orders".into()),
            }],
        );
        mock.set_database_table_schema(
            "/project",
            &DatabaseTableRef {
                source_id: "src-b".into(),
                catalog: Some("shop_b".into()),
                schema: "app".into(),
                table: "orders".into(),
            },
            DatabaseTableSchema {
                columns: vec![DatabaseColumn {
                    name: "id".into(),
                    data_type: "BIGINT".into(),
                    nullable: false,
                    primary_key: true,
                    default_value: None,
                    comment: Some("PK".into()),
                }],
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                comment: Some("Orders".into()),
            },
        );

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        plugin
            .handle(
                "mybatis-pro",
                ViewEvent::Message(
                    json!({ "op": "rpc", "id": 1, "method": "syncLiveSchemas", "params": {} })
                        .to_string(),
                ),
                &inv,
            )
            .unwrap();
        let (_, raw_sync) = mock.view_messages().last().cloned().unwrap();
        let sync_res: Value = serde_json::from_str(&raw_sync).unwrap();
        assert_eq!(sync_res["ok"], true, "syncLiveSchemas failed: {sync_res}");
        let snap_tables = sync_res["data"]["snapshot"]["tables"].as_array().unwrap();
        let orders = snap_tables.iter().find(|t| t["name"] == "orders").unwrap();
        assert_eq!(orders["sourceId"], "src-b");
        assert_eq!(orders["catalog"], "shop_b");
        assert_eq!(orders["schema"], "app");
        assert_eq!(orders["source"], "live-db:src-b");

        // Omitting `sourceId` falls back to `orders`'s own cached `source_id` / `catalog` / `schema`
        // rather than failing due to multiple connected sources or picking `src-a`.
        plugin
            .handle(
                "mybatis-pro",
                ViewEvent::Message(
                    json!({
                        "op": "rpc",
                        "id": 2,
                        "method": "openDbTableData",
                        "params": { "table": "orders" }
                    })
                    .to_string(),
                ),
                &inv,
            )
            .unwrap();
        plugin
            .handle(
                "mybatis-pro",
                ViewEvent::Message(
                    json!({
                        "op": "rpc",
                        "id": 3,
                        "method": "openDbTableData",
                        "params": { "sourceId": "src-b", "schema": "app", "table": "orders" }
                    })
                    .to_string(),
                ),
                &inv,
            )
            .unwrap();

        let opened = mock.opened_db_tables();
        assert_eq!(opened.len(), 2);
        for (root, tbl_ref) in &opened {
            assert_eq!(root, "/project");
            assert_eq!(tbl_ref.source_id, "src-b");
            assert_eq!(tbl_ref.catalog.as_deref(), Some("shop_b"));
            assert_eq!(tbl_ref.schema, "app");
            assert_eq!(tbl_ref.table, "orders");
        }
    }

    #[test]
    fn api_123_webtab_events_agent_task_and_mcp_reveal_ui() {
        let mock = MockHost::install();
        seed_mybatis_project(&mock);
        let mut plugin = MyBatisPlugin::default();
        let inv = mock.invocation();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();

        // 1. Open editor WebTab and roundtrip ready/rpc via tab-message + tab-closed
        plugin.run_command("open-in-tab", &inv, None).unwrap();
        assert!(plugin.open_web_tabs.iter().any(|k| k == "main"));

        plugin
            .handle(
                VIEW_WEB_TAB,
                ViewEvent::from_tab_message("main", r#"{"op":"ready"}"#),
                &inv,
            )
            .unwrap();
        plugin
            .handle(
                VIEW_WEB_TAB,
                ViewEvent::from_tab_message(
                    "main",
                    json!({ "op": "rpc", "id": 11, "method": "getSnapshot", "params": {} })
                        .to_string(),
                ),
                &inv,
            )
            .unwrap();

        // 2. BuildSynced & JavaClassesRedefined events refresh index & status cleanly
        plugin.handle_events(
            &[
                Event::Other { kind: "build-synced".into(), data: "{}".into() },
                Event::Other {
                    kind: "java-classes-redefined".into(),
                    data: r#"{"classes":["com.example.entity.SysUser"]}"#.into(),
                },
            ],
            &inv,
        );

        // 3. startAgentTask RPC works (or gracefully falls back to clipboard in headless mock)
        let agent_res = plugin
            .handle_rpc(
                "startAgentTask",
                &json!({ "prompt": "Generate CRUD for sys_user" }),
                &inv,
            )
            .unwrap();
        assert!(
            agent_res["started"].as_bool().unwrap_or(false)
                || agent_res["copiedFallback"].as_bool().unwrap_or(false)
        );

        // 4. MCP tool with revealUi=true triggers panel tab reveal without failing
        let mcp_out = McpProvider::call(
            &mut plugin,
            "validate_mybatis_mapper",
            &json!({ "severity": "all", "revealUi": true }).to_string(),
            &inv,
        )
        .unwrap();
        let mcp_json: Value = serde_json::from_str(&mcp_out).unwrap();
        assert!(mcp_json["issues"].is_array());

        // 5. Closing WebTab removes key from open_web_tabs
        plugin
            .handle(VIEW_WEB_TAB, ViewEvent::from_tab_closed("main"), &inv)
            .unwrap();
        assert!(plugin.open_web_tabs.is_empty());
    }

    #[test]
    fn gutter_icons_deduplicate_mapper_xml_and_respect_settings() {
        let mock = MockHost::install();
        mock.set_project_root(Some("/project"));
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();

        let java_path = "/project/src/main/java/com/example/UserMapper.java";
        let java_src = "package com.example;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface UserMapper {\n    String findById(Long id);\n}\n";
        let xml_path = "/project/src/main/resources/mapper/UserMapper.xml";
        let xml_src = "<mapper namespace=\"com.example.UserMapper\">\n  <select id=\"findById\" resultType=\"string\">SELECT name FROM user WHERE id = #{id}</select>\n</mapper>\n";

        plugin.cache.update_file_lazy("/project", java_path, "java", java_src);
        plugin.cache.update_file_lazy("/project", xml_path, "xml", xml_src);

        let java_edges = plugin.index(&IndexDoc {
            path: java_path.into(),
            text: java_src.into(),
            symbols: Vec::new(),
        });
        let xml_edges = plugin.index(&IndexDoc {
            path: xml_path.into(),
            text: xml_src.into(),
            symbols: Vec::new(),
        });
        assert!(!java_edges.markers.iter().any(|m| m.key.starts_with("mb-xml#")));
        assert!(!xml_edges.markers.iter().any(|m| m.key.starts_with("mb-java#")));

        let java_pdoc = ProviderDoc {
            path: java_path.into(),
            language: "java".into(),
            version: 1,
            text: java_src.into(),
        };
        let xml_pdoc = ProviderDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: xml_src.into(),
        };
        let xml_ldoc = LangDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: xml_src.into(),
        };

        assert!(!plugin.line_markers(&java_pdoc).is_empty());
        assert!(!plugin.line_markers(&xml_pdoc).is_empty());
        assert!(!plugin.gutter_actions(&xml_ldoc).is_empty());

        mock.set_setting("gutterNavigationIcons", "false");
        assert!(plugin.line_markers(&java_pdoc).is_empty());
        assert!(plugin.line_markers(&xml_pdoc).is_empty());
        assert!(!plugin.gutter_actions(&xml_ldoc).is_empty());

        mock.set_setting("gutterNavigationIcons", "true");
        mock.set_setting("gutterEvaluateSqlIcon", "false");
        assert!(!plugin.line_markers(&java_pdoc).is_empty());
        assert!(!plugin.line_markers(&xml_pdoc).is_empty());
        assert!(plugin.gutter_actions(&xml_ldoc).is_empty());
    }

    #[test]
    fn api_124_refreshes_line_markers_and_syncs_web_tab_error_badge() {
        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "editor.read",
            "storage",
            "events",
        ]);
        mock.set_project_root(Some("/project"));
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        // Trigger refresh-index, build-synced, and settings-changed -> line markers refresh.
        plugin.run_command("refresh-index", &inv, None).unwrap();
        plugin.handle_events(
            &[
                Event::Other { kind: "build-synced".into(), data: r#"{"ok":true}"#.into() },
                Event::Other { kind: "settings-changed".into(), data: "{}".into() },
            ],
            &inv,
        );
        assert_eq!(mock.line_marker_refreshes().len(), 3);
        assert!(mock.line_marker_refreshes().iter().all(|(r, p)| r == "/project" && p.is_none()));

        // WebTab badge syncs error count pill and clears when error count drops to 0.
        plugin.open_web_tab_view("main", None, &inv).unwrap();
        plugin.last_error_count = 3;
        plugin.update_status_bar("/project");
        assert_eq!(
            mock.web_tab_badge_texts().get(&(VIEW_WEB_TAB.to_owned(), "main".to_owned())).map(String::as_str),
            Some("3")
        );

        plugin.last_error_count = 0;
        plugin.update_status_bar("/project");
        assert!(!mock.web_tab_badge_texts().contains_key(&(VIEW_WEB_TAB.to_owned(), "main".to_owned())));

        // Captured SQL log entries display Accent pill when inspection error count is 0.
        let sql_chunk = RunOutputEvent {
            run_id: "r1".into(),
            config_id: Some("boot-app".into()),
            stream: "stdout".into(),
            text: "==>  Preparing: SELECT id FROM user WHERE id = ?\n==> Parameters: 42(Long)\n<==      Total: 1\n".into(),
        };
        plugin.handle_events(
            &[Event::Other {
                kind: "run-output".into(),
                data: serde_json::to_string(&sql_chunk).unwrap(),
            }],
            &inv,
        );
        assert_eq!(
            mock.web_tab_badge_texts().get(&(VIEW_WEB_TAB.to_owned(), "main".to_owned())).map(String::as_str),
            Some("1")
        );

        // Inspection errors take priority over SQL log count.
        plugin.last_error_count = 2;
        plugin.update_status_bar("/project");
        assert_eq!(
            mock.web_tab_badge_texts().get(&(VIEW_WEB_TAB.to_owned(), "main".to_owned())).map(String::as_str),
            Some("2")
        );

        // Transient view state cached across Detach/Re-dock and cleared on ProjectClosed.
        plugin
            .handle(
                VIEW_ID,
                ViewEvent::Message(r#"{"op":"state","state":{"version":1,"activeTab":"sqllog"}}"#.into()),
                &inv,
            )
            .unwrap();
        plugin
            .handle(
                VIEW_WEB_TAB,
                ViewEvent::from_tab_message("main", r#"{"op":"state","state":{"version":1,"activeTab":"dynamicsql"}}"#),
                &inv,
            )
            .unwrap();
        plugin
            .handle(VIEW_ID, ViewEvent::Message(r#"{"op":"ready"}"#.into()), &inv)
            .unwrap();
        assert!(mock.view_messages().iter().any(|(v, m)| v == VIEW_ID && m.contains(r#""op":"restore""#) && m.contains("sqllog")));

        plugin
            .handle(VIEW_WEB_TAB, ViewEvent::from_tab_message("main", r#"{"op":"ready"}"#), &inv)
            .unwrap();
        assert!(mock.tab_messages().iter().any(|(v, k, m)| v == VIEW_WEB_TAB && k == "main" && m.contains(r#""op":"restore""#) && m.contains("dynamicsql")));

        // `pending` navigation suppresses `restore` so explicit tab commands aren't overwritten.
        plugin.pending_panel_action = Some(json!({ "tab": "codegen" }));
        let restore_before = mock.view_messages().iter().filter(|(v, m)| v == VIEW_ID && m.contains(r#""op":"restore""#)).count();
        plugin.handle(VIEW_ID, ViewEvent::Message(r#"{"op":"ready"}"#.into()), &inv).unwrap();
        let restore_after = mock.view_messages().iter().filter(|(v, m)| v == VIEW_ID && m.contains(r#""op":"restore""#)).count();
        assert_eq!(restore_before, restore_after);

        // Large error counts clamp cleanly to "99+" instead of exceeding 4 chars.
        plugin.last_error_count = 12_345;
        plugin.update_status_bar("/project");
        assert_eq!(
            mock.web_tab_badge_texts().get(&(VIEW_WEB_TAB.to_owned(), "main".to_owned())).map(String::as_str),
            Some("99+")
        );

        // Closing WebTab clears its transient state, and refreshIndex RPC refreshes line markers.
        let lm_before = mock.line_marker_refreshes().len();
        plugin.handle(VIEW_ID, ViewEvent::Message(r#"{"op":"rpc","id":99,"method":"refreshIndex","params":{}}"#.into()), &inv).unwrap();
        assert!(mock.line_marker_refreshes().len() > lm_before);

        plugin.handle(VIEW_WEB_TAB, ViewEvent::from_tab_closed("main"), &inv).unwrap();
        assert!(!plugin.transient_view_states.contains_key(&("/project".into(), format!("{VIEW_WEB_TAB}:main"))));

        plugin.handle_events(&[Event::ProjectClosed("/project".into())], &inv);
        assert!(plugin.transient_view_states.is_empty());
    }

    #[test]
    fn start_agent_task_uses_configured_or_default_provider_and_handles_denied() {
        let mock = MockHost::install().with_capabilities(&["project.read", "clipboard", "agents"]);
        mock.set_project_root(Some("/project"));
        let inv = mock.invocation();
        let mut plugin = MyBatisPlugin::default();

        // 1. Default provider is "claude"
        let res_default = plugin
            .handle_rpc(
                "startAgentTask",
                &json!({ "prompt": "Refactor UserMapper" }),
                &inv,
            )
            .unwrap();
        assert_eq!(res_default["started"], true);
        assert_eq!(res_default["provider"], "claude");
        assert_eq!(mock.agent_tasks().last().map(|t| t.provider.as_str()), Some("claude"));

        // 2. Setting `agentProvider` overrides default
        mock.set_setting("agentProvider", "\"codex\"");
        let res_setting = plugin
            .handle_rpc(
                "startAgentTask",
                &json!({ "prompt": "Optimize order SQL" }),
                &inv,
            )
            .unwrap();
        assert_eq!(res_setting["started"], true);
        assert_eq!(res_setting["provider"], "codex");
        assert_eq!(mock.agent_tasks().last().map(|t| t.provider.as_str()), Some("codex"));

        // 3. Explicit `params.provider` takes priority over setting
        let res_explicit = plugin
            .handle_rpc(
                "startAgentTask",
                &json!({ "prompt": "Add index hint", "provider": "gemini" }),
                &inv,
            )
            .unwrap();
        assert_eq!(res_explicit["started"], true);
        assert_eq!(res_explicit["provider"], "gemini");
        assert_eq!(mock.agent_tasks().last().map(|t| t.provider.as_str()), Some("gemini"));

        // 4. Denied capability copies prompt and flags `permissionDenied`
        let mock_denied = MockHost::install().with_capabilities(&["project.read", "clipboard"]);
        mock_denied.set_project_root(Some("/project"));
        let inv_denied = mock_denied.invocation();
        let mut plugin_denied = MyBatisPlugin::default();
        let res_denied = plugin_denied
            .handle_rpc(
                "startAgentTask",
                &json!({ "prompt": "Inspect N+1 query" }),
                &inv_denied,
            )
            .unwrap();
        assert_eq!(res_denied["started"], false);
        assert_eq!(res_denied["copiedFallback"], true);
        assert_eq!(res_denied["permissionDenied"], true);
        assert!(mock_denied.agent_tasks().is_empty());
        assert_eq!(mock_denied.clipboard().as_deref(), Some("Inspect N+1 query"));
    }

    #[test]
    fn hover_append_augments_mapper_method_and_entity_table_column() {
        let mock = MockHost::install();
        seed_mybatis_project(&mock);
        let mut plugin = MyBatisPlugin::default();
        let inv = mock.invocation();
        plugin.ensure_project_scanned(Some(&inv));

        // 1. Native hover on Mapper method appends XML <select> preview
        let method_doc = HoverDocumentation {
            language: "java".into(),
            kind: "markdown".into(),
            value: "```java\nList<SysUser> com.example.mapper.SysUserMapper.selectByStatus(String status)\n```".into(),
        };
        let appended = plugin
            .append_hover(&method_doc)
            .expect("expected hover append for SysUserMapper.selectByStatus");
        assert!(appended.contains("selectByStatus"), "got: {appended}");
        assert!(appended.contains("<select>"), "got: {appended}");
        assert!(appended.contains("sys_user"), "got: {appended}");

        // 2. Native hover on Entity class appends table schema
        let entity_doc = HoverDocumentation {
            language: "java".into(),
            kind: "markdown".into(),
            value: "```java\npublic class com.example.entity.SysUser\n```".into(),
        };
        let entity_appended = plugin
            .append_hover(&entity_doc)
            .expect("expected hover append for SysUser entity");
        assert!(entity_appended.contains("sys_user"), "got: {entity_appended}");
        assert!(entity_appended.contains("user_name"), "got: {entity_appended}");

        // 3. Native hover on Entity field appends column schema
        let field_doc = HoverDocumentation {
            language: "java".into(),
            kind: "markdown".into(),
            value: "```java\nString com.example.entity.SysUser.userName\n```".into(),
        };
        let field_appended = plugin
            .append_hover(&field_doc)
            .expect("expected hover append for SysUser.userName");
        assert!(field_appended.contains("sys_user.user_name"), "got: {field_appended}");

        // 4. Unrelated hover returns None
        let unrelated = HoverDocumentation {
            language: "java".into(),
            kind: "markdown".into(),
            value: "```java\njava.lang.String\n```".into(),
        };
        assert!(plugin.append_hover(&unrelated).is_none());
    }

    #[test]
    fn inline_completions_provides_ranked_variants_for_params_tags_and_skeletons() {
        let mock = MockHost::install();
        seed_mybatis_project(&mock);
        let mut plugin = MyBatisPlugin::default();
        let inv = mock.invocation();
        plugin.ensure_project_scanned(Some(&inv));

        // 1. Inside #{... parameter expression inside selectByStatus
        let xml_param = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.example.mapper.SysUserMapper">
  <select id="selectByStatus" resultType="com.example.entity.SysUser">
    SELECT * FROM sys_user WHERE status = #{st
  </select>
</mapper>"#;
        let doc_param = ProviderDoc {
            path: "/project/src/main/resources/mapper/SysUserMapper.xml".into(),
            language: "xml".into(),
            version: 2,
            text: xml_param.into(),
        };
        let param_suggestions = plugin.inline_completions(&doc_param, Position::new(3, 46));
        assert!(
            param_suggestions.len() >= 2,
            "expected multi-variant param suggestions, got: {param_suggestions:?}"
        );
        assert_eq!(param_suggestions[0].insert_text, "atus}");
        assert!(
            param_suggestions[1].insert_text.contains("jdbcType="),
            "expected jdbcType variant, got: {:?}",
            param_suggestions[1]
        );

        // 2. Inside statement typing `<if`
        let xml_tag = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.example.mapper.SysUserMapper">
  <select id="selectByStatus" resultType="com.example.entity.SysUser">
    SELECT * FROM sys_user
    <if
  </select>
</mapper>"#;
        let doc_tag = ProviderDoc {
            path: "/project/src/main/resources/mapper/SysUserMapper.xml".into(),
            language: "xml".into(),
            version: 3,
            text: xml_tag.into(),
        };
        let tag_suggestions = plugin.inline_completions(&doc_tag, Position::new(4, 7));
        assert!(
            tag_suggestions.len() >= 2,
            "expected multiple <if> variants, got: {tag_suggestions:?}"
        );
        assert!(
            tag_suggestions[0].insert_text.contains("test=\"status != null"),
            "got: {:?}",
            tag_suggestions[0]
        );

        // 3. At <mapper> top level: suggests unimplemented findByUserName skeleton + tag variants
        let xml_top = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.example.mapper.SysUserMapper">
  <select id="selectByStatus" resultType="com.example.entity.SysUser">
    SELECT * FROM sys_user WHERE status = #{status}
  </select>
  
</mapper>"#;
        let doc_top = ProviderDoc {
            path: "/project/src/main/resources/mapper/SysUserMapper.xml".into(),
            language: "xml".into(),
            version: 4,
            text: xml_top.into(),
        };
        let top_suggestions = plugin.inline_completions(&doc_top, Position::new(5, 2));
        assert!(
            !top_suggestions.is_empty() && top_suggestions.len() <= 8,
            "expected 1..=8 top-level variants, got: {top_suggestions:?}"
        );
        assert!(
            top_suggestions[0].insert_text.contains("findByUserName"),
            "expected unimplemented mapper method first, got: {:?}",
            top_suggestions[0]
        );
    }

    #[test]
    fn call_budget_and_task_cancelled_handled_cleanly() {
        let mock = MockHost::install();
        seed_mybatis_project(&mock);

        // 1. Low call budget causes scan_project to yield cleanly without marking scanned = true
        mock.set_call_budget(Some(50), 100);
        let mut cache = ProjectCache::default();
        let proj = host::projects().unwrap().into_iter().next().unwrap();
        let root = scan_project(&mut cache, &proj);
        assert!(
            !cache.get_or_init(&root).scanned,
            "scan_project should yield cleanly when call_budget is below safety margin"
        );

        // 2. Ample call budget completes scan_project
        mock.set_call_budget(None, 5000);
        let root_ok = scan_project(&mut cache, &proj);
        assert!(
            cache.get_or_init(&root_ok).scanned,
            "scan_project should complete when call_budget is ample"
        );

        // 3. Low call budget causes sync_connected_database_schemas to yield with truncated = true
        mock.set_connected_data_sources("/project", vec![openidea_plugin::ConnectedDataSource {
            source_id: "ds-1".into(),
            name: "Local MySQL".into(),
            driver: "mysql".into(),
            database: Some("app".into()),
        }]);
        mock.set_call_budget(None, 100);
        let report = sync_connected_database_schemas(&proj, None, None, None, 50).unwrap();
        assert!(
            report.truncated,
            "DB schema sync should mark truncated = true when call_budget is low"
        );
        assert_eq!(report.sources_scanned, 0);

        // 4. `task-cancelled` Event::Other is handled cleanly in handle_events
        mock.set_call_budget(None, 5000);
        let mut plugin = MyBatisPlugin::default();
        plugin.last_project_root = Some(root_ok);
        let inv = mock.invocation();
        plugin.handle_events(
            &[Event::Other {
                kind: "task-cancelled".into(),
                data: "\"mybatis-index-project\"".into(),
            }],
            &inv,
        );
        assert!(plugin.cancelled_tasks.contains("mybatis-index-project"));
    }

    #[test]
    fn issues_4_6_7_and_3_regression_end_to_end() {
        let manifest = include_str!("../plugin.toml");
        let sb_section = manifest
            .split("[[contributes.statusBar]]")
            .nth(1)
            .and_then(|s| s.split("\n[").next())
            .expect("statusBar section");
        assert!(
            sb_section.contains("when = \"workspaceContains:pom.xml"),
            "statusBar should declare Java-project when condition (API 1.26)"
        );

        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "editor.read",
            "storage",
            "events",
        ]);
        mock.add_file("/project/pom.xml", "<project/>");
        let po_src = r#"package com.cttnet.microservice.task.entity.po;
import com.baomidou.mybatisplus.annotation.TableField;
import com.baomidou.mybatisplus.annotation.TableId;
import com.baomidou.mybatisplus.annotation.TableName;
import lombok.Data;

/**
 * 全省工单管控记录日志表
 */
@TableName(value = "t_hwt_bill_control_log")
@Data
public class BillControlLog extends BaseInfoModel {
    private static final long serialVersionUID = 1L;

    /**
     * 主键ID
     */
    @TableId(value = "S_ID")
    private String id;

    /**
     * 工单状态 (0-待处理, 1-已完成)
     */
    @TableField(value = "S_STATUS")
    private Integer status;
}
"#;
        let other_po_src = r#"package com.cttnet.microservice.task.entity.po;
import com.baomidou.mybatisplus.annotation.TableName;
import com.baomidou.mybatisplus.annotation.TableField;
import lombok.Data;

@TableName("t_unrelated")
@Data
public class UnrelatedPo {
    @TableField("S_NAME")
    private String name;
}
"#;
        let mapper_src = r#"package com.cttnet.microservice.task.mapper;
import com.github.yulichang.base.MPJBaseMapper;
import com.cttnet.microservice.task.entity.po.BillControlLog;

public interface BillControlLogMapper extends MPJBaseMapper<BillControlLog> {
}
"#;
        let feign_src = r#"package com.cttnet.microservice.task.feign;
import com.baomidou.mybatisplus.core.metadata.IPage;
import org.springframework.cloud.openfeign.FeignClient;

@FeignClient("bill-service")
public interface BillFeignClient {
    IPage<String> listBills();
}
"#;
        let service_src = r#"package com.cttnet.microservice.task.service;
import com.baomidou.mybatisplus.extension.service.IService;
import com.cttnet.microservice.task.entity.po.BillControlLog;

public interface BillControlLogService extends IService<BillControlLog> {}
"#;
        let xml_src = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.cttnet.microservice.task.mapper.BillControlLogMapper">
  <select id="selectRecent" resultType="com.cttnet.microservice.task.entity.po.BillControlLog">
    SELECT x.S_ID as id, -- 按「工单」统计
           x.S_STATUS as status
    FROM t_hwt_bill_control_log x
    WHERE
      <if test="status != null">
        -- 「按状态」筛选
        AND x.S_STATUS = #{status}
        AND x.D_HANDLE_TIME &gt;= NOW() - INTERVAL 5 MINUTE
      </if>
  </select>
</mapper>"#;

        mock.add_file("/project/src/main/java/com/cttnet/microservice/task/entity/po/BillControlLog.java", po_src);
        mock.add_file("/project/src/main/java/com/cttnet/microservice/task/entity/po/UnrelatedPo.java", other_po_src);
        mock.add_file("/project/src/main/java/com/cttnet/microservice/task/mapper/BillControlLogMapper.java", mapper_src);
        mock.add_file("/project/src/main/java/com/cttnet/microservice/task/feign/BillFeignClient.java", feign_src);
        mock.add_file("/project/src/main/java/com/cttnet/microservice/task/service/BillControlLogService.java", service_src);
        let xml_path = "/project/src/main/resources/mapper/BillControlLogMapper.xml";
        mock.add_file(xml_path, xml_src);

        let mut plugin = MyBatisPlugin::default();
        let inv = mock.invocation();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();

        // Issue #4: FeignClient and IService excluded; PO fields parsed; mapper filter narrows entities
        let ctx_raw = plugin
            .call(
                "get_mybatis_context",
                r#"{"mapper":"BillControlLogMapper","includeStatements":false}"#,
                &inv,
            )
            .unwrap();
        let ctx_val: Value = serde_json::from_str(&ctx_raw).unwrap();
        let mappers = ctx_val["mappers"].as_array().unwrap();
        assert_eq!(mappers.len(), 1);
        assert_eq!(
            mappers[0]["fqn"],
            "com.cttnet.microservice.task.mapper.BillControlLogMapper"
        );
        let entities = ctx_val["entities"].as_array().unwrap();
        assert_eq!(entities.len(), 1, "mapper filter must narrow entities: {entities:?}");
        assert_eq!(entities[0]["fields"].as_array().unwrap().len(), 2);

        // Full unfiltered context still excludes Feign & IService from mappers
        let all_ctx_raw = plugin
            .call("get_mybatis_context", r#"{"includeStatements":false}"#, &inv)
            .unwrap();
        let all_ctx: Value = serde_json::from_str(&all_ctx_raw).unwrap();
        assert_eq!(all_ctx["mappers"].as_array().unwrap().len(), 1);
        assert_eq!(all_ctx["entities"].as_array().unwrap().len(), 2);

        // Issue #4: java_to_ddl emits full columns + Javadoc comments
        let ddl_raw = plugin
            .call(
                "generate_mybatis_code",
                r#"{"mode":"java_to_ddl","entityName":"com.cttnet.microservice.task.entity.po.BillControlLog","dialect":"mysql"}"#,
                &inv,
            )
            .unwrap();
        let ddl_val: Value = serde_json::from_str(&ddl_raw).unwrap();
        let ddl = ddl_val["ddl"].as_str().unwrap();
        assert!(ddl.contains("`S_ID`"), "DDL missing S_ID: {ddl}");
        assert!(ddl.contains("`S_STATUS`"), "DDL missing S_STATUS: {ddl}");
        assert!(ddl.contains("主键ID"), "DDL missing Javadoc comment: {ddl}");

        // Issues #6 & #7: run_mybatis_sql handles Chinese UTF-8 cleanly and unescapes &gt;= -> >=
        let sql_raw = plugin
            .call(
                "run_mybatis_sql",
                r#"{"namespace":"com.cttnet.microservice.task.mapper.BillControlLogMapper","statementId":"selectRecent","params":{"status":1}}"#,
                &inv,
            )
            .unwrap();
        let sql_val: Value = serde_json::from_str(&sql_raw).unwrap();
        let exec_sql = sql_val["executableSql"].as_str().unwrap();
        assert!(
            exec_sql.contains("D_HANDLE_TIME >= NOW() - INTERVAL 5 MINUTE"),
            "expected unescaped >= in executableSql: {exec_sql}"
        );
        assert!(!exec_sql.contains("&gt;="), "unexpected raw entity in executableSql: {exec_sql}");

        // Issue #6: providers raw_where_to_tag_quickfix does not panic on Chinese UTF-8 SQL
        let xml_doc = ProviderDoc {
            path: xml_path.into(),
            language: "xml".into(),
            version: 1,
            text: xml_src.into(),
        };
        let actions = plugin.code_actions(&xml_doc, Range::new(Position::new(6, 4), Position::new(6, 9)));
        assert!(
            actions.iter().any(|a| a.title.contains("<where>")),
            "expected raw WHERE quickfix on Chinese SQL without panic: {actions:?}"
        );
    }

    #[test]
    fn no_unauthenticated_loopback_agent_and_live_logs_stay_on_private_run_output() {
        let manifest = include_str!("../plugin.toml");
        assert!(
            !manifest.contains("[[contributes.javaAgents]]"),
            "plugin must not declare unauthenticated loopback javaAgents"
        );
        assert!(
            !manifest.contains("\"net:127.0.0.1\"") && !manifest.contains("\"net:localhost\""),
            "plugin must not request loopback HTTP capabilities"
        );

        let mock = MockHost::install().with_capabilities(&["project.read", "run.output", "events"]);
        mock.on_fetch(|req| panic!("unexpected outbound HTTP request to {}", req.url));

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();
        plugin.handle_events(
            &[Event::Other {
                kind: "run-output".into(),
                data: serde_json::json!({
                    "runId": "run-1",
                    "configId": "app",
                    "stream": "stdout",
                    "text": "==>  Preparing: SELECT id FROM sys_user WHERE status = ?\n==> Parameters: ACTIVE(String)\n<==      Total: 1\n"
                })
                .to_string(),
            }],
            &inv,
        );

        let polled = plugin
            .handle_rpc("pollAgentLogs", &serde_json::json!({}), &inv)
            .unwrap();
        let entries = polled["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0]["executableSql"]
            .as_str()
            .unwrap()
            .contains("'ACTIVE'"));

        plugin
            .handle_rpc("clearAgentLogs", &serde_json::json!({}), &inv)
            .unwrap();
        let polled_after = plugin
            .handle_rpc("pollAgentLogs", &serde_json::json!({}), &inv)
            .unwrap();
        assert!(polled_after["entries"].as_array().unwrap().is_empty());
    }

    #[test]
    fn mcp_namespace_suffix_ambiguity_lists_candidates_and_exact_match_wins() {
        let mock = MockHost::install().with_capabilities(&["project.read", "editor.read"]);
        seed_mybatis_project(&mock);
        // A second mapper XML whose namespace shares the same simple-name suffix.
        mock.add_file(
            "/project/src/main/resources/mapper/OtherSysUserMapper.xml",
            &SAMPLE_XML.replace(
                "com.example.mapper.SysUserMapper",
                "com.other.module.SysUserMapper",
            ),
        );
        // A third mapper with a unique simple-name suffix (backwards-compat path).
        mock.add_file(
            "/project/src/main/resources/mapper/BillingMapper.xml",
            &SAMPLE_XML.replace(
                "com.example.mapper.SysUserMapper",
                "com.example.mapper.BillingMapper",
            ),
        );
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();

        // 1. Short-name lookup is ambiguous now: it must FAIL with both candidates instead of
        //    silently evaluating (and potentially executing) the first match's SQL.
        let err = plugin
            .call(
                "run_mybatis_sql",
                r#"{"namespace":"SysUserMapper","statementId":"selectByStatus"}"#,
                &inv,
            )
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("ambiguous"), "expected ambiguity error: {msg}");
        assert!(msg.contains("com.example.mapper.SysUserMapper"), "{msg}");
        assert!(msg.contains("com.other.module.SysUserMapper"), "{msg}");

        // 2. The fully qualified namespace keeps working.
        let ok = plugin
            .call(
                "run_mybatis_sql",
                r#"{"namespace":"com.example.mapper.SysUserMapper","statementId":"selectByStatus","params":{"status":"ACTIVE"}}"#,
                &inv,
            )
            .unwrap();
        assert!(ok.contains("selectByStatus") || ok.contains("executableSql"), "{ok}");

        // 3. A unique suffix still resolves (backwards compatibility).
        let unique = plugin
            .call(
                "run_mybatis_sql",
                r#"{"namespace":"BillingMapper","statementId":"selectByStatus"}"#,
                &inv,
            )
            .unwrap();
        assert!(unique.contains("executableSql"), "{unique}");
        // 4. The ambiguous short name must also fail for execution, not only evaluation.
        let exec_err = plugin
            .call(
                "execute_mybatis_sql",
                r#"{"namespace":"SysUserMapper","statementId":"selectByStatus","params":{"status":"ACTIVE"},"sourceId":"mysql:dev"}"#,
                &inv,
            )
            .unwrap_err();
        assert!(exec_err.to_string().contains("ambiguous"), "{exec_err}");
    }

    #[test]
    fn mcp_convert_mybatis_log_caps_entries_and_reports_truncation() {
        let mock = MockHost::install().with_capabilities(&["project.read", "editor.read"]);
        seed_mybatis_project(&mock);
        let mut log = String::new();
        for i in 0..501 {
            log.push_str(&format!(
                "==>  Preparing: SELECT id FROM sys_user WHERE id = ?\n==> Parameters: {i}(Integer)\n"
            ));
        }
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();
        let raw = plugin
            .call(
                "convert_mybatis_log",
                &serde_json::json!({ "log": log }).to_string(),
                &inv,
            )
            .unwrap();
        let res: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(res["totalEntries"], 501);
        assert_eq!(res["returned"], 500);
        assert_eq!(res["truncated"], true);
        assert_eq!(res["entries"].as_array().unwrap().len(), 500);
    }

    #[test]
    fn mcp_mock_data_row_count_is_clamped() {
        let mock = MockHost::install().with_capabilities(&["project.read", "editor.read"]);
        seed_mybatis_project(&mock);
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();
        let raw = plugin
            .call(
                "generate_mybatis_code",
                r#"{"mode":"mock_data","table":"sys_user","rowCount":100000}"#,
                &inv,
            )
            .unwrap();
        let res: Value = serde_json::from_str(&raw).unwrap();
        let sql = res["sql"].as_str().unwrap();
        let inserts = sql.matches("INSERT INTO").count()
            + sql.matches("insert into").count();
        assert!(
            (1..=500).contains(&inserts),
            "rowCount must be clamped to 1..=500, got {inserts} inserts"
        );
    }

    #[test]
    fn evaluate_statement_gutter_click_pastes_snippet_into_dynamic_sql_tab() {
        let mock = MockHost::install().with_capabilities(&[
            "project.read",
            "editor.read",
            "clipboard",
            "ui.notify",
        ]);
        seed_mybatis_project(&mock);
        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();
        plugin
            .run_command(
                "evaluate-statement-at-caret",
                &inv,
                Some("com.example.mapper.SysUserMapper#selectByStatus"),
            )
            .unwrap();
        let (_, view_raw) = mock.view_messages().last().cloned().unwrap();
        let msg: Value = serde_json::from_str(&view_raw).unwrap();
        let payload = &msg["pending"]["payload"];
        assert_eq!(payload["namespace"], "com.example.mapper.SysUserMapper");
        assert_eq!(payload["statementId"], "selectByStatus");
        let snippet = payload["xmlSnippet"].as_str().unwrap_or_default();
        assert!(
            !snippet.trim().is_empty(),
            "gutter click must paste the statement XML into the snippet payload"
        );
        assert!(
            snippet.contains("sys_user"),
            "snippet must carry the statement body, got: {snippet}"
        );
    }

    #[test]
    fn issue_12_result_map_resolves_generic_protected_and_external_superclass_fields() {
        let mock = MockHost::install().with_capabilities(&["project.read", "editor.read"]);

        // 1. Multi-level parent hierarchy with protected fields in a different package,
        //    plus >= 100 dummy files so scan_project must use Phase 4b superclass resolution
        //    rather than the small-repo fallback.
        mock.add_file(
            "/project/src/main/java/com/example/common/AuditBase.java",
            r#"package com.example.common;
import java.time.LocalDateTime;
public abstract class AuditBase {
    protected LocalDateTime createTime;
    protected LocalDateTime updateTime;
}"#,
        );
        mock.add_file(
            "/project/src/main/java/com/example/common/BaseEntity.java",
            r#"package com.example.common;
public abstract class BaseEntity<ID> extends AuditBase {
    protected ID id;
    protected Boolean valid;
}"#,
        );
        mock.add_file(
            "/project/src/main/java/com/example/entity/TransportDriverQuote.java",
            r#"package com.example.entity;
import com.baomidou.mybatisplus.annotation.TableName;
import com.example.common.BaseEntity;
@TableName("transport_driver_quote")
public class TransportDriverQuote extends BaseEntity<Long> {
    private String driverName;
}"#,
        );
        // External / JAR superclass whose source file does not exist in the workspace.
        mock.add_file(
            "/project/src/main/java/com/example/entity/ExternalParentQuote.java",
            r#"package com.example.entity;
import com.baomidou.mybatisplus.annotation.TableName;
import com.thirdparty.core.JarBaseEntity;
@TableName("external_quote")
public class ExternalParentQuote extends JarBaseEntity<Long> {
    private String driverName;
}"#,
        );
        for i in 0..105 {
            mock.add_file(
                &format!("/project/src/main/resources/mapper/Filler{i}Mapper.xml"),
                &format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.example.filler.Filler{i}Mapper">
  <select id="ping" resultType="int">SELECT 1</select>
</mapper>"#
                ),
            );
        }
        let xml_path = "/project/src/main/resources/mapper/TransportDriverQuoteMapper.xml";
        let xml_text = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.example.mapper.TransportDriverQuoteMapper">
  <resultMap id="BaseResultMap" type="com.example.entity.TransportDriverQuote">
    <id column="id" property="id"/>
    <result column="driver_name" property="driverName"/>
    <result column="valid" property="valid"/>
    <result column="create_time" property="createTime"/>
    <result column="update_time" property="updateTime"/>
    <result column="typo_col" property="nonExistentTypo"/>
  </resultMap>
  <resultMap id="ExternalResultMap" type="com.example.entity.ExternalParentQuote">
    <id column="id" property="id"/>
    <result column="valid" property="valid"/>
    <result column="create_time" property="createTime"/>
    <result column="driver_name" property="driverName"/>
  </resultMap>
</mapper>"#;
        mock.add_file(xml_path, xml_text);

        let mut plugin = MyBatisPlugin::default();
        plugin.activate(&mock.context("ruyimg.mybatis-pro")).unwrap();
        let inv = mock.invocation();
        let proj = inv.project().unwrap();
        scan_project(&mut plugin.cache, &proj);

        let root = proj.root().unwrap();
        let model = plugin.cache.get_or_init(&root);
        let diags = crate::diagnostics::inspect_project(model, Some(xml_path));
        let mb010: Vec<&str> = diags
            .iter()
            .filter(|d| d.code == "MB010")
            .map(|d| d.message.as_str())
            .collect();

        // Inherited fields from BaseEntity<Long> -> AuditBase (protected) must NOT trigger MB010,
        // and external JAR superclass fields must NOT false-positive either.
        assert!(
            !mb010.iter().any(|m| m.contains("`id`")
                || m.contains("`valid`")
                || m.contains("`createTime`")
                || m.contains("`updateTime`")),
            "inherited superclass fields must not report MB010: {mb010:?}"
        );
        // A real typo on a fully resolved hierarchy MUST still be reported!
        assert!(
            mb010.iter().any(|m| m.contains("`nonExistentTypo`")),
            "real missing property on resolved hierarchy must still trigger MB010: {mb010:?}"
        );
    }
}
