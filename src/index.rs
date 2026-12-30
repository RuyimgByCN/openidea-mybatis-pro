use crate::model::{FileFacts, MyBatisFramework, MyBatisProjectModel};
use crate::parser_ddl::{parse_ddl_tables, parse_spring_mybatis_config};
use crate::parser_java::{extract_mapper_scan_packages, parse_jvm_source, parse_jvm_source_filtered};
use crate::parser_xml::{parse_mybatis_config_xml, parse_mybatis_xml};
use crate::text_util::{file_extension, path_within_root, simple_name, strip_bom};
use openidea_plugin::indexing::{Alias, Anchor, Document as IndexDoc, Edges};
use openidea_plugin::{Project, TextQuery, host};
use std::collections::{BTreeMap, BTreeSet};

const MAX_SCAN_FILES_PER_GLOB: u32 = 1_500;
const MAX_TOTAL_SCAN_FILES: usize = 3_000;
const MAX_SCAN_FILE_BYTES: usize = 512 * 1024;
const MAX_CACHED_FILES: usize = 3_000;
const MAX_RAW_SOURCE_BYTES: usize = 64 * 1024;
const MAX_RAW_SOURCES: usize = 200;

pub const INDEX_CALL_BUDGET_MARGIN_MS: u32 = 300;

/// Returns true when the remaining host call budget is within `margin_ms` of either
/// the answer deadline or hard interrupt deadline (API 1.26).
pub fn call_budget_low(margin_ms: u32) -> bool {
    let budget = host::call_budget();
    if budget.interrupt_ms <= margin_ms {
        return true;
    }
    if let Some(answer_ms) = budget.answer_ms
        && answer_ms <= margin_ms
    {
        return true;
    }
    false
}

fn contains_ascii_ci(haystack: &str, needle: &[u8]) -> bool {
    let h = haystack.as_bytes();
    if needle.is_empty() || h.len() < needle.len() {
        return false;
    }
    h.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

fn starts_with_ascii_ci(s: &str, prefix: &[u8]) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

pub fn content_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in text.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn detect_language_from_path(path: &str) -> &'static str {
    let ext = file_extension(path);
    if ext.eq_ignore_ascii_case("java") {
        "java"
    } else if ext.eq_ignore_ascii_case("kt") || ext.eq_ignore_ascii_case("kts") {
        "kotlin"
    } else if ext.eq_ignore_ascii_case("xml") {
        "xml"
    } else if ext.eq_ignore_ascii_case("sql") {
        "sql"
    } else if ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml") {
        "yaml"
    } else if ext.eq_ignore_ascii_case("properties") {
        "properties"
    } else {
        "plaintext"
    }
}

pub fn should_index_path(path: &str) -> bool {
    if contains_ascii_ci(path, b"/target/")
        || contains_ascii_ci(path, b"/build/")
        || contains_ascii_ci(path, b"/node_modules/")
        || contains_ascii_ci(path, b"/.git/")
        || contains_ascii_ci(path, b"\\target\\")
        || contains_ascii_ci(path, b"\\build\\")
        || contains_ascii_ci(path, b"\\node_modules\\")
        || contains_ascii_ci(path, b"\\.git\\")
    {
        return false;
    }
    let ext = file_extension(path);
    ext.eq_ignore_ascii_case("java")
        || ext.eq_ignore_ascii_case("kt")
        || ext.eq_ignore_ascii_case("xml")
        || ext.eq_ignore_ascii_case("sql")
        || ext.eq_ignore_ascii_case("yml")
        || ext.eq_ignore_ascii_case("yaml")
        || ext.eq_ignore_ascii_case("properties")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavDocKind {
    Skip,
    XmlMapper,
    JvmMapperOnly,
    JvmEntityOnly,
    JvmBoth,
}

fn is_likely_entity_path(path: &str) -> bool {
    let dir_match = contains_ascii_ci(path, b"/entity/")
        || contains_ascii_ci(path, b"/entities/")
        || contains_ascii_ci(path, b"/model/")
        || contains_ascii_ci(path, b"/models/")
        || contains_ascii_ci(path, b"/domain/")
        || contains_ascii_ci(path, b"/pojo/")
        || contains_ascii_ci(path, b"/po/")
        || contains_ascii_ci(path, b"/do/")
        || contains_ascii_ci(path, b"/dto/")
        || contains_ascii_ci(path, b"/vo/")
        || contains_ascii_ci(path, b"/bo/")
        || contains_ascii_ci(path, b"/bean/")
        || contains_ascii_ci(path, b"\\entity\\")
        || contains_ascii_ci(path, b"\\model\\")
        || contains_ascii_ci(path, b"\\domain\\")
        || contains_ascii_ci(path, b"\\pojo\\")
        || contains_ascii_ci(path, b"\\dto\\")
        || contains_ascii_ci(path, b"\\vo\\");

    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
    for non_entity in [
        "Service",
        "ServiceImpl",
        "Controller",
        "Manager",
        "Util",
        "Utils",
        "Helper",
        "Config",
        "Configuration",
        "Handler",
        "Filter",
        "Interceptor",
        "Aspect",
        "Exception",
        "Client",
        "Feign",
        "Adapter",
        "Factory",
        "Builder",
        "Listener",
        "Task",
        "Job",
        "Consumer",
        "Producer",
        "Mapper",
        "Dao",
    ] {
        if stem.ends_with(non_entity) {
            return false;
        }
    }
    if dir_match {
        return true;
    }
    for suffix in ["Entity", "PO", "DO", "VO", "DTO", "BO", "Model", "Bean"] {
        if stem.ends_with(suffix) {
            return true;
        }
    }
    false
}

fn classify_navigation_doc(path: &str, lang: &str, text: &str) -> NavDocKind {
    if text.len() > MAX_SCAN_FILE_BYTES {
        return NavDocKind::Skip;
    }
    match lang {
        "xml" => {
            let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
            if file.eq_ignore_ascii_case("pom.xml")
                || starts_with_ascii_ci(file, b"logback")
                || starts_with_ascii_ci(file, b"log4j")
            {
                return NavDocKind::Skip;
            }
            if text.contains("<mapper") {
                NavDocKind::XmlMapper
            } else {
                NavDocKind::Skip
            }
        }
        "java" | "kotlin" => {
            let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
            if stem.ends_with("Test") || stem.ends_with("Tests") {
                return NavDocKind::Skip;
            }
            let has_mapper = text.contains("interface ")
                && (text.contains("@Mapper")
                    || text.contains("@Repository")
                    || text.contains("BaseMapper")
                    || text.contains("MPJBaseMapper")
                    || text.contains("Mapper")
                    || text.contains("Dao")
                    || text.contains("@Select")
                    || text.contains("@Insert")
                    || text.contains("@Update")
                    || text.contains("@Delete")
                    || text.contains("@Param")
                    || text.contains("ibatis")
                    || text.contains("mybatis"));
            let has_explicit_entity = text.contains("@TableName")
                || text.contains("@Table")
                || text.contains("@Entity")
                || text.contains("@MappedSuperclass")
                || text.contains("@Alias")
                || text.contains("@TableId")
                || text.contains("@TableField")
                || text.contains("@Column")
                || text.contains("com.baomidou")
                || text.contains("javax.persistence")
                || text.contains("jakarta.persistence");
            let has_model_pojo = !has_explicit_entity
                && is_likely_entity_path(path)
                && (text.contains("private ")
                    || text.contains("protected ")
                    || text.contains("data class ")
                    || text.contains("record "));
            let has_entity = has_explicit_entity || has_model_pojo;
            match (has_mapper, has_entity) {
                (true, true) => NavDocKind::JvmBoth,
                (true, false) => NavDocKind::JvmMapperOnly,
                (false, true) => NavDocKind::JvmEntityOnly,
                (false, false) => NavDocKind::Skip,
            }
        }
        _ => NavDocKind::Skip,
    }
}

pub fn is_provider_relevant(path: &str, language: &str, text: &str) -> bool {
    if !should_index_path(path) || text.len() > MAX_SCAN_FILE_BYTES {
        return false;
    }
    match language {
        "xml" => {
            let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
            if file.eq_ignore_ascii_case("pom.xml")
                || starts_with_ascii_ci(file, b"logback")
                || starts_with_ascii_ci(file, b"log4j")
            {
                return false;
            }
            text.contains("<mapper") || text.contains("<configuration")
        }
        "java" | "kotlin" => {
            classify_navigation_doc(path, language, text) != NavDocKind::Skip
                || text.contains("QueryWrapper")
                || text.contains("UpdateWrapper")
                || text.contains("Wrappers.")
                || text.contains("@MapperScan")
        }
        "sql" => contains_ascii_ci(text, b"CREATE TABLE") || contains_ascii_ci(text, b"ALTER TABLE"),
        "yaml" | "properties" => text.contains("mybatis") || text.contains("datasource"),
        _ => false,
    }
}

pub fn prefilter_relevant(language: &str, text: &str) -> bool {
    if text.len() > MAX_SCAN_FILE_BYTES {
        return false;
    }
    match language {
        "xml" => text.contains("<mapper") || text.contains("<configuration"),
        "java" | "kotlin" => {
            text.contains("@Mapper")
                || text.contains("Mapper")
                || text.contains("Dao")
                || text.contains("BaseMapper")
                || text.contains("QueryWrapper")
                || text.contains("UpdateWrapper")
                || text.contains("Wrappers.")
                || text.contains("@TableName")
                || text.contains("@Table")
                || text.contains("@Entity")
                || text.contains("@MappedSuperclass")
                || text.contains("@Data")
                || text.contains("@Getter")
                || text.contains("@Select")
                || text.contains("@Insert")
                || text.contains("@Update")
                || text.contains("@Delete")
                || text.contains("@Param")
                || text.contains("mybatis")
                || text.contains("private ")
                || text.contains("protected ")
                || text.contains("data class ")
                || text.contains("record ")
        }
        "sql" => contains_ascii_ci(text, b"CREATE TABLE") || contains_ascii_ci(text, b"ALTER TABLE"),
        "yaml" | "properties" => {
            text.contains("mybatis") || text.contains("datasource")
        }
        _ => false,
    }
}

pub fn parse_file(path: &str, language: &str, text: &str) -> FileFacts {
    let (clean, _) = strip_bom(text);
    let mut facts = FileFacts {
        path: path.to_owned(),
        language: language.to_owned(),
        ..FileFacts::default()
    };
    if !prefilter_relevant(language, clean) {
        return facts;
    }
    match language {
        "java" | "kotlin" => {
            let (mappers, entities) = parse_jvm_source(path, text, language);
            facts.mappers = mappers;
            facts.entities = entities;
            facts.mapper_scan_packages = extract_mapper_scan_packages(text);
            if text.len() <= MAX_RAW_SOURCE_BYTES
                && (text.contains("QueryWrapper")
                    || text.contains("UpdateWrapper")
                    || text.contains("Wrappers."))
            {
                facts.raw_source = Some(text.to_owned());
            }
        }
        "xml" => {
            if let Some(xml) = parse_mybatis_xml(path, text) {
                facts.xml_mapper = Some(xml);
                if text.len() <= MAX_RAW_SOURCE_BYTES {
                    facts.raw_source = Some(text.to_owned());
                }
            } else if let Some(cfg) = parse_mybatis_config_xml(text) {
                facts.mybatis_config = Some(cfg);
            }
        }
        "sql" => {
            facts.ddl_tables = parse_ddl_tables(text, Some(path), "project-sql");
        }
        "yaml" | "properties" => {
            facts.mybatis_config = parse_spring_mybatis_config(path, text);
        }
        _ => {}
    }
    facts
}

#[derive(Default)]
pub struct ProjectCache {
    pub projects: BTreeMap<String, MyBatisProjectModel>,
}

impl ProjectCache {
    pub fn get_or_init(&mut self, root: &str) -> &mut MyBatisProjectModel {
        self.projects
            .entry(root.to_owned())
            .or_insert_with(|| MyBatisProjectModel {
                root: root.to_owned(),
                lookup_dirty: true,
                ..MyBatisProjectModel::default()
            })
    }

    pub fn insert_file_facts(&mut self, root: &str, path: &str, hash: u64, mut facts: FileFacts) {
        let model = self.get_or_init(root);
        if facts.is_empty() {
            model.remove_file(path);
            if model.file_hashes.contains_key(path) || model.file_hashes.len() < MAX_CACHED_FILES * 2
            {
                model.file_hashes.insert(path.to_owned(), hash);
            }
            return;
        }
        let prev_had_raw = model.files.get(path).is_some_and(|f| f.raw_source.is_some());
        if facts.raw_source.is_some() && !prev_had_raw && model.raw_source_count >= MAX_RAW_SOURCES
        {
            facts.raw_source = None;
        }
        let is_core = !facts.mappers.is_empty()
            || facts.xml_mapper.is_some()
            || facts.mybatis_config.is_some()
            || !facts.ddl_tables.is_empty();
        if !model.files.contains_key(path) && model.files.len() >= MAX_CACHED_FILES && !is_core {
            return;
        }
        model.upsert_file(path.to_owned(), facts);
        model.file_hashes.insert(path.to_owned(), hash);
    }

    pub fn update_file_lazy(&mut self, root: &str, path: &str, language: &str, text: &str) {
        if !should_index_path(path) {
            return;
        }
        let hash = content_hash(text);
        if let Some(model) = self.projects.get(root)
            && model.file_hashes.get(path) == Some(&hash)
        {
            return;
        }
        let facts = parse_file(path, language, text);
        self.insert_file_facts(root, path, hash, facts);
    }

    pub fn invalidate_file_path(&mut self, root: &str, path: &str) {
        if let Some(model) = self.projects.get_mut(root) {
            model.remove_file(path);
            model.file_hashes.remove(path);
            model.attempted_counterparts.remove(path);
            let clean_root = root.trim_end_matches('/');
            if let Some(rel) = path
                .strip_prefix(clean_root)
                .and_then(|s| s.strip_prefix('/'))
            {
                model.remove_file(rel);
                model.file_hashes.remove(rel);
                model.attempted_counterparts.remove(rel);
            } else if !clean_root.is_empty() && !path.starts_with('/') {
                let abs = format!("{clean_root}/{path}");
                model.remove_file(&abs);
                model.file_hashes.remove(&abs);
                model.attempted_counterparts.remove(&abs);
            }
        }
    }

    pub fn resolve_root_for_doc(&self, doc_path: &str) -> String {
        self.projects
            .keys()
            .filter(|r| path_within_root(r, doc_path))
            .max_by_key(|r| r.len())
            .cloned()
            .unwrap_or_else(|| {
                doc_path
                    .rsplit_once(['/', '\\'])
                    .map(|(dir, _)| dir.to_owned())
                    .unwrap_or_else(|| "/".to_owned())
            })
    }
}

/// Strictly O(1) counterpart hydration for editor provider calls:
/// probes at most 4 deterministic file paths via `project.read_file` and never invokes
/// `find_files` or `search_text`.
pub fn hydrate_direct_counterpart(
    cache: &mut ProjectCache,
    project: &Project,
    root: &str,
    path: &str,
) {
    enum ProbeKind {
        XmlCandidates(Vec<String>),
        JvmCandidates(Vec<String>),
        EntityCandidates(Vec<String>),
    }

    let probe = {
        let model = cache.get_or_init(root);
        if model.scanned
            || model.attempted_counterparts.len() >= 1024
            || model.attempted_counterparts.contains(path)
        {
            return;
        }

        let missing_xml_mapper = model
            .file_mappers(path)
            .iter()
            .find(|m| !model.xml_paths_by_namespace.contains_key(&m.fqn))
            .map(|m| m.simple_name.clone());

        if let Some(simple) = missing_xml_mapper {
            model.attempted_counterparts.insert(path.to_owned());
            ProbeKind::XmlCandidates(build_xml_counterpart_candidates(path, &simple))
        } else if let Some(xml) = model.file_xml(path)
            && !xml.namespace.is_empty()
            && !model.mapper_paths_by_fqn.contains_key(&xml.namespace)
        {
            let ns = xml.namespace.clone();
            model.attempted_counterparts.insert(path.to_owned());
            ProbeKind::JvmCandidates(build_jvm_counterpart_candidates(root, path, &ns))
        } else if let Some(super_cands) = model.files.get(path).and_then(|f| {
            f.entities.iter().find_map(|ent| {
                let sc = ent.super_class.as_deref()?;
                if crate::model::is_fieldless_super_class(sc) || model.has_indexed_super_class(ent, sc) {
                    return None;
                }
                let fqn = if sc.contains('.') || ent.package.is_empty() {
                    sc.to_owned()
                } else {
                    format!("{}.{sc}", ent.package)
                };
                Some(build_jvm_counterpart_candidates(root, &ent.path, &fqn))
            })
        }) {
            model.attempted_counterparts.insert(path.to_owned());
            ProbeKind::EntityCandidates(super_cands)
        } else {
            return;
        }
    };

    match probe {
        ProbeKind::XmlCandidates(cands) => {
            for cand in cands.into_iter().take(4) {
                if let Ok(text) = project.read_file(&cand)
                    && text.len() <= MAX_SCAN_FILE_BYTES
                    && text.contains("<mapper")
                {
                    cache.update_file_lazy(root, &cand, "xml", &text);
                    break;
                }
            }
        }
        ProbeKind::JvmCandidates(cands) => {
            for cand in cands.into_iter().take(3) {
                if let Ok(text) = project.read_file(&cand)
                    && text.len() <= MAX_SCAN_FILE_BYTES
                {
                    let lang = detect_language_from_path(&cand);
                    cache.update_file_lazy(root, &cand, lang, &text);
                    if !cache.get_or_init(root).file_mappers(&cand).is_empty() {
                        break;
                    }
                }
            }
        }
        ProbeKind::EntityCandidates(cands) => {
            for cand in cands.into_iter().take(3) {
                if let Ok(text) = project.read_file(&cand)
                    && text.len() <= MAX_SCAN_FILE_BYTES
                {
                    let lang = detect_language_from_path(&cand);
                    cache.update_file_lazy(root, &cand, lang, &text);
                    if !cache
                        .get_or_init(root)
                        .files
                        .get(&cand)
                        .is_none_or(|f| f.entities.is_empty())
                    {
                        break;
                    }
                }
            }
        }
    }
}

fn build_xml_counterpart_candidates(mapper_path: &str, simple: &str) -> Vec<String> {
    let mut cands = Vec::new();
    for src_marker in ["/src/main/java/", "/src/main/kotlin/"] {
        if let Some((mod_prefix, tail)) = mapper_path.split_once(src_marker) {
            let tail_xml = tail
                .strip_suffix(".java")
                .or_else(|| tail.strip_suffix(".kt"))
                .map(|s| format!("{s}.xml"))
                .unwrap_or_else(|| format!("{tail}.xml"));
            cands.push(format!("{mod_prefix}/src/main/resources/{tail_xml}"));
            cands.push(format!("{mod_prefix}/src/main/resources/mapper/{simple}.xml"));
            cands.push(format!("{mod_prefix}/src/main/resources/mappers/{simple}.xml"));
            break;
        }
    }
    if let Some((dir, _)) = mapper_path.rsplit_once(['/', '\\']) {
        cands.push(format!("{dir}/{simple}.xml"));
    } else {
        cands.push(format!("{simple}.xml"));
    }
    cands.truncate(4);
    cands
}

fn build_jvm_counterpart_candidates(root: &str, xml_path: &str, namespace: &str) -> Vec<String> {
    let ns_rel = namespace.replace('.', "/");
    let simple = simple_name(namespace);
    let mut cands = Vec::new();
    if let Some((mod_prefix, _)) = xml_path.split_once("/src/main/resources/") {
        cands.push(format!("{mod_prefix}/src/main/java/{ns_rel}.java"));
        cands.push(format!("{mod_prefix}/src/main/kotlin/{ns_rel}.kt"));
    } else {
        let clean_root = root.trim_end_matches('/');
        if !clean_root.is_empty() && clean_root != "/" {
            cands.push(format!("{clean_root}/src/main/java/{ns_rel}.java"));
            cands.push(format!("{clean_root}/src/main/kotlin/{ns_rel}.kt"));
        } else {
            cands.push(format!("src/main/java/{ns_rel}.java"));
            cands.push(format!("src/main/kotlin/{ns_rel}.kt"));
        }
    }
    if let Some((dir, _)) = xml_path.rsplit_once(['/', '\\']) {
        cands.push(format!("{dir}/{simple}.java"));
    } else {
        cands.push(format!("{simple}.java"));
    }
    cands.truncate(3);
    cands
}

pub fn scan_project(cache: &mut ProjectCache, project: &Project) -> String {
    let root = project.root().unwrap_or_else(|_| "/".to_owned());
    let task = host::begin_task("Indexing MyBatis project", true);
    let mut paths: BTreeSet<String> = BTreeSet::new();
    let mut budget_yielded = false;
    let excludes: Vec<String> = vec![
        "**/target/**".into(),
        "**/build/**".into(),
        "**/node_modules/**".into(),
        "**/.git/**".into(),
    ];

    // Phase 1: Use host's parallel ripgrep index so 100k-file repos don't read non-MyBatis files.
    let search_specs: &[(&str, &[&str], bool, u32)] = &[
        ("<mapper", &["**/*.xml"], true, 4_000),
        ("<configuration", &["**/*.xml"], true, 100),
        ("@Mapper", &["**/*.java", "**/*.kt"], true, 4_000),
        ("BaseMapper", &["**/*.java", "**/*.kt"], true, 4_000),
        ("@Select", &["**/*.java", "**/*.kt"], true, 2_000),
        ("@TableName", &["**/*.java", "**/*.kt"], true, 2_000),
        ("@Entity", &["**/*.java", "**/*.kt"], true, 1_000),
        ("mybatis", &["**/*.yml", "**/*.yaml", "**/*.properties"], false, 200),
        ("CREATE TABLE", &["**/*.sql"], false, 300),
    ];
    for (idx_q, &(pattern, include, case_sensitive, limit)) in search_specs.iter().enumerate() {
        if task.is_cancelled() || paths.len() >= MAX_TOTAL_SCAN_FILES {
            break;
        }
        if call_budget_low(INDEX_CALL_BUDGET_MARGIN_MS) {
            budget_yielded = true;
            break;
        }
        task.report(idx_q as u32, None, Some("Searching MyBatis files"));
        let query = TextQuery {
            pattern: pattern.to_owned(),
            regex: false,
            case_sensitive,
            whole_word: false,
            include: include.iter().map(|s| (*s).to_owned()).collect(),
            exclude: excludes.clone(),
        };
        if let Ok(found) = project.search_text(&query, limit) {
            for m in found.matches {
                if should_index_path(&m.location.path) {
                    paths.insert(m.location.path);
                }
                if paths.len() >= MAX_TOTAL_SCAN_FILES {
                    break;
                }
            }
        }
    }

    // Phase 2: Targeted filename globs (covers convention-named Mappers/Entities even when search index isn't warm).
    if !budget_yielded {
        for glob in [
            "**/*Mapper.xml",
            "**/*mapper.xml",
            "**/*Dao.xml",
            "**/mybatis*.xml",
            "**/*Mapper.java",
            "**/*Dao.java",
            "**/*Mapper.kt",
            "**/*Dao.kt",
            "**/application*.yml",
            "**/application*.yaml",
            "**/application*.properties",
            "**/*.sql",
        ] {
            if task.is_cancelled() || paths.len() >= MAX_TOTAL_SCAN_FILES {
                break;
            }
            if call_budget_low(INDEX_CALL_BUDGET_MARGIN_MS) {
                budget_yielded = true;
                break;
            }
            task.report(0, None, Some("Scanning Mapper filenames"));
            if let Ok(found) = project.find_files(glob, MAX_SCAN_FILES_PER_GLOB) {
                for p in found {
                    if should_index_path(&p) {
                        paths.insert(p);
                    }
                    if paths.len() >= MAX_TOTAL_SCAN_FILES {
                        break;
                    }
                }
            }
        }
    }

    // Fallback for small repos or non-standard naming / mock hosts where search_text is unavailable.
    if !task.is_cancelled() && !budget_yielded && paths.len() < 100 {
        for (glob, limit) in [("**/*.java", 400u32), ("**/*.kt", 200u32), ("**/*.xml", 200u32)] {
            if task.is_cancelled() || paths.len() >= MAX_TOTAL_SCAN_FILES {
                break;
            }
            if call_budget_low(INDEX_CALL_BUDGET_MARGIN_MS) {
                budget_yielded = true;
                break;
            }
            if let Ok(found) = project.find_files(glob, limit) {
                for p in found {
                    if should_index_path(&p) && !p.ends_with("/pom.xml") && p != "pom.xml" {
                        paths.insert(p);
                    }
                    if paths.len() >= MAX_TOTAL_SCAN_FILES {
                        break;
                    }
                }
            }
        }
    }

    // Phase 3: Read & parse collected files with cancellation and call-budget support.
    let total = paths.len();
    for (idx_i, path) in paths.iter().enumerate() {
        if task.is_cancelled() {
            break;
        }
        if call_budget_low(INDEX_CALL_BUDGET_MARGIN_MS) {
            budget_yielded = true;
            break;
        }
        if idx_i % 20 == 0 {
            let msg = format!("Scanning {idx_i}/{total}");
            task.report(idx_i as u32, Some(total as u32), Some(&msg));
        }
        let Ok(text) = project.read_file(path) else {
            continue;
        };
        if text.len() > MAX_SCAN_FILE_BYTES {
            continue;
        }
        let lang = detect_language_from_path(path);
        cache.update_file_lazy(&root, path, lang, &text);
    }

    // Phase 4: Resolve Mapper/Entity pairs referenced by XMLs that weren't matched yet (up to 150 simple names).
    let missing_names: Vec<String> = if task.is_cancelled() || budget_yielded {
        Vec::new()
    } else {
        let model = cache.get_or_init(&root);
        let mut known_simples: BTreeSet<String> = BTreeSet::new();
        for f in model.files.values() {
            for m in &f.mappers {
                known_simples.insert(simple_name(&m.fqn).to_owned());
            }
            for e in &f.entities {
                known_simples.insert(e.simple_name.clone());
            }
        }
        let mut wanted: BTreeSet<String> = BTreeSet::new();
        for f in model.files.values() {
            if let Some(xml) = &f.xml_mapper {
                if !xml.namespace.is_empty() {
                    let s = simple_name(&xml.namespace);
                    if !s.is_empty() && !known_simples.contains(s) {
                        wanted.insert(s.to_owned());
                    }
                }
                for rm in &xml.result_maps {
                    if !rm.type_name.is_empty() {
                        let s = simple_name(&rm.type_name);
                        if !s.is_empty() && !known_simples.contains(s) && !is_primitive_like_name(s) {
                            wanted.insert(s.to_owned());
                        }
                    }
                }
                for st in &xml.statements {
                    if let Some(rt) = st.result_type.as_deref() {
                        let s = simple_name(rt);
                        if !s.is_empty() && !known_simples.contains(s) && !is_primitive_like_name(s) {
                            wanted.insert(s.to_owned());
                        }
                    }
                }
            }
        }
        wanted.into_iter().take(150).collect()
    };

    if !task.is_cancelled() && !budget_yielded && paths.len() < MAX_TOTAL_SCAN_FILES {
        let mut fetched_count = paths.len();
        for (idx_s, simple) in missing_names.into_iter().enumerate() {
            if task.is_cancelled() || fetched_count >= MAX_TOTAL_SCAN_FILES {
                break;
            }
            if call_budget_low(INDEX_CALL_BUDGET_MARGIN_MS) {
                budget_yielded = true;
                break;
            }
            if idx_s % 10 == 0 {
                task.report(total as u32, None, Some("Resolving XML references"));
            }
            let mut loaded_any = false;
            for ext in ["java", "kt"] {
                if let Ok(found) = project.find_files(&format!("**/{simple}.{ext}"), 4) {
                    for p in found {
                        if fetched_count >= MAX_TOTAL_SCAN_FILES {
                            break;
                        }
                        if paths.contains(&p) || !should_index_path(&p) {
                            continue;
                        }
                        if let Ok(text) = project.read_file(&p)
                            && text.len() <= MAX_SCAN_FILE_BYTES
                        {
                            let lang = detect_language_from_path(&p);
                            cache.update_file_lazy(&root, &p, lang, &text);
                            paths.insert(p);
                            fetched_count += 1;
                            loaded_any = true;
                        }
                    }
                }
                if loaded_any {
                    break;
                }
            }
        }

        // Phase 4b: Transitively resolve entity superclasses (e.g. BaseEntity / BaseModel) so
        // inherited fields are indexed even when base classes lack `@TableName` and aren't
        // directly named in any XML `<resultMap>`.
        let mut attempted_supers: BTreeSet<String> = BTreeSet::new();
        for _hop in 0..5 {
            if task.is_cancelled() || budget_yielded || fetched_count >= MAX_TOTAL_SCAN_FILES {
                break;
            }
            let missing_supers: Vec<String> = {
                let model = cache.get_or_init(&root);
                let mut wanted: BTreeSet<String> = BTreeSet::new();
                for f in model.files.values() {
                    for ent in &f.entities {
                        if let Some(sc) = ent.super_class.as_deref()
                            && !crate::model::is_fieldless_super_class(sc)
                            && !model.has_indexed_super_class(ent, sc)
                        {
                            let s = simple_name(
                                sc.split(['<', '(', '{']).next().unwrap_or(sc).trim(),
                            );
                            if !s.is_empty()
                                && !is_primitive_like_name(s)
                                && attempted_supers.insert(s.to_owned())
                            {
                                wanted.insert(s.to_owned());
                            }
                        }
                    }
                }
                wanted.into_iter().take(100).collect()
            };
            if missing_supers.is_empty() {
                break;
            }
            for simple in missing_supers {
                if task.is_cancelled() || fetched_count >= MAX_TOTAL_SCAN_FILES {
                    break;
                }
                if call_budget_low(INDEX_CALL_BUDGET_MARGIN_MS) {
                    budget_yielded = true;
                    break;
                }
                let mut loaded_any = false;
                for ext in ["java", "kt"] {
                    if let Ok(found) = project.find_files(&format!("**/{simple}.{ext}"), 4) {
                        for p in found {
                            if fetched_count >= MAX_TOTAL_SCAN_FILES {
                                break;
                            }
                            if paths.contains(&p) || !should_index_path(&p) {
                                continue;
                            }
                            if let Ok(text) = project.read_file(&p)
                                && text.len() <= MAX_SCAN_FILE_BYTES
                            {
                                let lang = detect_language_from_path(&p);
                                cache.update_file_lazy(&root, &p, lang, &text);
                                paths.insert(p);
                                fetched_count += 1;
                                loaded_any = true;
                            }
                        }
                    }
                    if loaded_any {
                        break;
                    }
                }
            }
        }
    }

    let stopped_early = task.is_cancelled() || budget_yielded;
    let frameworks = if stopped_early {
        Vec::new()
    } else {
        detect_frameworks_from_build(project)
    };
    let model = cache.get_or_init(&root);
    if !stopped_early {
        model.scanned = true;
        model.detected_frameworks = frameworks;
    }
    model.ensure_lookup();
    drop(task);
    root
}

fn is_primitive_like_name(s: &str) -> bool {
    matches!(
        s,
        "int"
            | "long"
            | "double"
            | "float"
            | "boolean"
            | "byte"
            | "short"
            | "char"
            | "void"
            | "Integer"
            | "Long"
            | "Double"
            | "Float"
            | "Boolean"
            | "String"
            | "Object"
            | "Map"
            | "HashMap"
            | "LinkedHashMap"
            | "List"
            | "ArrayList"
            | "Set"
            | "BigDecimal"
            | "Date"
            | "LocalDate"
            | "LocalDateTime"
            | "map"
            | "string"
            | "int32"
            | "int64"
            | "_int"
            | "_long"
    )
}

fn detect_frameworks_from_build(project: &Project) -> Vec<String> {
    let mut found = BTreeSet::new();
    if let Ok(deps) = project.build_dependencies(None) {
        for n in &deps {
            let group = n.group.to_ascii_lowercase();
            let artifact = n.artifact.to_ascii_lowercase();
            let combined = format!("{group}:{artifact}");
            if combined.contains("mybatis-plus") {
                found.insert(MyBatisFramework::MyBatisPlus.as_str().to_owned());
            } else if combined.contains("mybatis-flex") {
                found.insert(MyBatisFramework::MyBatisFlex.as_str().to_owned());
            } else if combined.contains("tk.mybatis") || combined.contains("mapper-spring") {
                found.insert(MyBatisFramework::TkMapper.as_str().to_owned());
            } else if combined.contains("mybatis") {
                found.insert(MyBatisFramework::MyBatis.as_str().to_owned());
            }
        }
    }
    found.into_iter().collect()
}

/// Publishes cross-file navigation, gutter markers, Find Usages, and Rename edges for a SINGLE document.
/// CRITICAL: Never calls `scan_project` so DocumentIndexer stays strictly within Wasmtime fuel limits.
pub fn build_document_index_edges(cache: &mut ProjectCache, doc: &IndexDoc) -> Edges {
    let mut edges = Edges::default();
    if !should_index_path(&doc.path) || doc.text.len() > MAX_SCAN_FILE_BYTES {
        return edges;
    }
    let lang = detect_language_from_path(&doc.path);
    let kind = classify_navigation_doc(&doc.path, lang, &doc.text);
    if kind == NavDocKind::Skip {
        if (lang == "java" || lang == "kotlin") && doc.text.contains("@MapperScan") {
            let pkgs = extract_mapper_scan_packages(&doc.text);
            if !pkgs.is_empty() {
                let root = host::project_of(&doc.path)
                    .and_then(|p| p.root().ok())
                    .unwrap_or_else(|| cache.resolve_root_for_doc(&doc.path));
                let facts = FileFacts {
                    path: doc.path.clone(),
                    language: lang.to_owned(),
                    mapper_scan_packages: pkgs,
                    ..FileFacts::default()
                };
                cache.insert_file_facts(&root, &doc.path, content_hash(&doc.text), facts);
            }
        }
        return edges;
    }

    let mut facts = FileFacts {
        path: doc.path.clone(),
        language: lang.to_owned(),
        ..FileFacts::default()
    };
    match kind {
        NavDocKind::Skip => return edges,
        NavDocKind::XmlMapper => {
            if let Some(xml) = parse_mybatis_xml(&doc.path, &doc.text) {
                facts.xml_mapper = Some(xml);
            } else {
                return edges;
            }
        }
        NavDocKind::JvmMapperOnly => {
            let (mappers, _) = parse_jvm_source_filtered(&doc.path, &doc.text, lang, true, false);
            facts.mappers = mappers;
            facts.mapper_scan_packages = extract_mapper_scan_packages(&doc.text);
        }
        NavDocKind::JvmEntityOnly => {
            let (_, entities) = parse_jvm_source_filtered(&doc.path, &doc.text, lang, false, true);
            facts.entities = entities;
        }
        NavDocKind::JvmBoth => {
            let (mappers, entities) = parse_jvm_source_filtered(&doc.path, &doc.text, lang, true, true);
            facts.mappers = mappers;
            facts.entities = entities;
            facts.mapper_scan_packages = extract_mapper_scan_packages(&doc.text);
        }
    }

    for mapper in &facts.mappers {
        // Class definition & marker to XML namespace
        edges.definitions.push(Anchor {
            key: format!("mb-java#ns:{}", mapper.fqn),
            range: mapper.name_range,
        });
        let xml_ns_key = format!("mb-xml#ns:{}", mapper.fqn);
        edges.references.push(Anchor {
            key: xml_ns_key,
            range: mapper.name_range,
        });

        for method in &mapper.methods {
            let java_key = format!("mb-java#{}::{}", mapper.fqn, method.name);
            let xml_key = format!("mb-xml#{}::{}", mapper.fqn, method.name);

            edges.definitions.push(Anchor {
                key: java_key,
                range: method.name_range,
            });
            // Clicking Go-to-Declaration on mapper method jumps to XML statement;
            // gutter icons are emitted exclusively by provide_line_markers to avoid duplicates.
            edges.references.push(Anchor {
                key: xml_key,
                range: method.name_range,
            });

            // Parameter definitions
            for p in &method.params {
                let pkey = format!(
                    "mb-param#{}::{}::{}",
                    mapper.fqn,
                    method.name,
                    p.effective_mybatis_name()
                );
                let target_range = p.param_annotation_range.unwrap_or(p.name_range);
                edges.definitions.push(Anchor {
                    key: pkey,
                    range: target_range,
                });
            }
        }
    }

    for entity in &facts.entities {
        let emit_simple = entity.type_alias.is_some() || !entity.table_name.is_empty();
        for field in &entity.fields {
            edges.definitions.push(Anchor {
                key: format!("mb-field#{}::{}", entity.fqn, field.name),
                range: field.name_range,
            });
            if emit_simple {
                edges.definitions.push(Anchor {
                    key: format!("mb-field-simple#{}::{}", entity.simple_name, field.name),
                    range: field.name_range,
                });
            }
        }
    }

    if let Some(xml) = &facts.xml_mapper {
        let ns = &xml.namespace;
        let java_ns_key = format!("mb-java#ns:{ns}");
        edges.definitions.push(Anchor {
            key: format!("mb-xml#ns:{ns}"),
            range: xml.namespace_range,
        });
        edges.references.push(Anchor {
            key: java_ns_key,
            range: xml.namespace_range,
        });

        for frag in &xml.sql_fragments {
            edges.definitions.push(Anchor {
                key: format!("mb-sql#{ns}::{}", frag.id),
                range: frag.id_range,
            });
            edges.definitions.push(Anchor {
                key: format!("mb-sql-local#{}::{}", xml.path, frag.id),
                range: frag.id_range,
            });
        }

        for rm in &xml.result_maps {
            edges.definitions.push(Anchor {
                key: format!("mb-rmap#{ns}::{}", rm.id),
                range: rm.id_range,
            });
            if let Some(ext) = &rm.extends
                && let Some(ext_range) = rm.extends_range
            {
                let ext_key = if let Some((ens, eid)) = ext.rsplit_once('.') {
                    format!("mb-rmap#{ens}::{eid}")
                } else {
                    format!("mb-rmap#{ns}::{ext}")
                };
                edges.references.push(Anchor {
                    key: ext_key.clone(),
                    range: ext_range,
                });
                edges.markers.push(Anchor {
                    key: ext_key,
                    range: ext_range,
                });
            }
            for entry in rm
                .entries
                .iter()
                .chain(&rm.constructor_args)
                .chain(&rm.discriminator_cases)
            {
                if let Some(pr) = entry.property_range
                    && !rm.type_name.is_empty()
                    && !entry.property.is_empty()
                    && entry.column_prefix.is_none()
                {
                    let key = if rm.type_name.contains('.') {
                        format!("mb-field#{}::{}", rm.type_name, entry.property)
                    } else {
                        format!("mb-field-simple#{}::{}", rm.type_name, entry.property)
                    };
                    edges.references.push(Anchor { key, range: pr });
                }
            }
            for nested in &rm.nested {
                if let (Some(sel), Some(sr)) = (&nested.select, nested.select_range) {
                    let target_key = if let Some((target_ns, target_id)) = sel.rsplit_once('.') {
                        format!("mb-xml#{target_ns}::{target_id}")
                    } else {
                        format!("mb-xml#{ns}::{sel}")
                    };
                    edges.references.push(Anchor {
                        key: target_key,
                        range: sr,
                    });
                }
            }
        }

        for stmt in &xml.statements {
            let xml_key = format!("mb-xml#{ns}::{}", stmt.id);
            let java_key = format!("mb-java#{ns}::{}", stmt.id);

            edges.definitions.push(Anchor {
                key: xml_key,
                range: stmt.id_range,
            });
            edges.references.push(Anchor {
                key: java_key,
                range: stmt.id_range,
            });

            if let Some(rm) = &stmt.result_map
                && let Some(rm_range) = stmt.result_map_range
            {
                let rm_key = if let Some((rns, rid)) = rm.rsplit_once('.') {
                    format!("mb-rmap#{rns}::{rid}")
                } else {
                    format!("mb-rmap#{ns}::{rm}")
                };
                edges.references.push(Anchor {
                    key: rm_key,
                    range: rm_range,
                });
            }

            for inc in &stmt.includes {
                let sql_key = if let Some((ins, iid)) = inc.refid.rsplit_once('.') {
                    format!("mb-sql#{ins}::{iid}")
                } else {
                    format!("mb-sql#{ns}::{}", inc.refid)
                };
                edges.references.push(Anchor {
                    key: sql_key.clone(),
                    range: inc.range,
                });
                edges.markers.push(Anchor {
                    key: sql_key,
                    range: inc.range,
                });
            }

            for param in &stmt.params {
                if !param.root_name.is_empty()
                    && !param.in_foreach_vars.contains(&param.root_name)
                    && !param.in_bind_vars.contains(&param.root_name)
                {
                    edges.references.push(Anchor {
                        key: format!("mb-param#{ns}::{}::{}", stmt.id, param.root_name),
                        range: param.inner_range,
                    });
                }
            }

            for ognl in &stmt.ognl_exprs {
                for root_var in crate::dynamic_sql::extract_ognl_root_vars(&ognl.expr) {
                    if !ognl.in_foreach_vars.contains(&root_var)
                        && !ognl.in_bind_vars.contains(&root_var)
                    {
                        edges.references.push(Anchor {
                            key: format!("mb-param#{ns}::{}::{root_var}", stmt.id),
                            range: ognl.range,
                        });
                    }
                }
            }

            let mut key_prop_refs: Vec<(&str, Option<openidea_plugin::Range>)> = Vec::new();
            if let Some(kp) = &stmt.key_property {
                key_prop_refs.push((kp.as_str(), stmt.key_property_range));
            }
            for sk in &stmt.select_keys {
                key_prop_refs.push((sk.key_property.as_str(), sk.key_property_range));
            }
            for (kp_raw, kp_range_opt) in key_prop_refs {
                let Some(kp_range) = kp_range_opt else {
                    continue;
                };
                for part in kp_raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    let field_name = part.rsplit('.').next().unwrap_or(part);
                    if let Some(pt) = &stmt.parameter_type {
                        let fkey = if pt.contains('.') {
                            format!("mb-field#{pt}::{field_name}")
                        } else {
                            format!("mb-field-simple#{pt}::{field_name}")
                        };
                        edges.references.push(Anchor {
                            key: fkey,
                            range: kp_range,
                        });
                    }
                    edges.references.push(Anchor {
                        key: format!("mb-param#{ns}::{}::{field_name}", stmt.id),
                        range: kp_range,
                    });
                }
            }
        }
    }

    sanitize_index_edges(&doc.text, &mut edges);
    let cache_relevant = !facts.mappers.is_empty()
        || facts.xml_mapper.is_some()
        || facts.mybatis_config.is_some()
        || !facts.mapper_scan_packages.is_empty()
        || facts.entities.iter().any(|e| {
            !e.comment.is_empty() || e.type_alias.is_some() || e.fields.iter().any(|f| f.is_pk)
        });
    if cache_relevant {
        let root = host::project_of(&doc.path)
            .and_then(|p| p.root().ok())
            .unwrap_or_else(|| cache.resolve_root_for_doc(&doc.path));
        cache.insert_file_facts(&root, &doc.path, content_hash(&doc.text), facts);
    }
    edges
}

fn sanitize_index_edges(text: &str, edges: &mut Edges) {
    if edges.definitions.is_empty()
        && edges.references.is_empty()
        && edges.markers.is_empty()
        && edges.aliases.is_empty()
    {
        return;
    }
    const MAX_HOST_EDGES: usize = 4096;
    const MAX_HOST_ALIASES: usize = 256;
    const MAX_HOST_OUTPUT_BYTES: usize = 200_000;

    // Match `crates/ide-host/src/plugins/navigation.rs:238,126-129`.
    let lines: Vec<usize> = text.split('\n').map(|l| l.encode_utf16().count()).collect();
    let valid_anchor = |a: &Anchor| {
        if a.key.is_empty() || a.key.len() > 1024 {
            return false;
        }
        let s = a.range.start;
        let e = a.range.end;
        let s_ok = lines.get(s.line as usize).is_some_and(|&len| (s.character as usize) <= len);
        let e_ok = lines.get(e.line as usize).is_some_and(|&len| (e.character as usize) <= len);
        s_ok && e_ok && (s.line, s.character) <= (e.line, e.character)
    };

    edges.definitions.retain(valid_anchor);
    edges.references.retain(valid_anchor);
    edges.markers.retain(valid_anchor);
    edges.aliases.retain(|a: &Alias| {
        a.prefix.ends_with('#')
            && a.target.ends_with('#')
            && a.prefix.len() <= 1024
            && a.target.len() <= 1024
    });

    edges.aliases.truncate(MAX_HOST_ALIASES);
    edges.definitions.truncate(MAX_HOST_EDGES);
    let rem_refs = MAX_HOST_EDGES.saturating_sub(edges.definitions.len());
    edges.references.truncate(rem_refs);
    edges.markers.truncate(MAX_HOST_EDGES);

    let mut bytes: usize = edges
        .definitions
        .iter()
        .chain(&edges.references)
        .chain(&edges.markers)
        .map(|a| a.key.len().saturating_add(32))
        .sum::<usize>()
        .saturating_add(
            edges
                .aliases
                .iter()
                .map(|a| a.prefix.len() + a.target.len())
                .sum::<usize>(),
        );
    while bytes > MAX_HOST_OUTPUT_BYTES {
        if let Some(a) = edges.references.pop() {
            bytes = bytes.saturating_sub(a.key.len().saturating_add(32));
        } else if let Some(a) = edges.markers.pop() {
            bytes = bytes.saturating_sub(a.key.len().saturating_add(32));
        } else if let Some(a) = edges.definitions.pop() {
            bytes = bytes.saturating_sub(a.key.len().saturating_add(32));
        } else {
            edges.aliases.clear();
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    fn assert_valid_host_edges(text: &str, edges: &Edges) {
        let lines: Vec<usize> = text.split('\n').map(|l| l.encode_utf16().count()).collect();
        let output_bytes: usize = edges
            .definitions
            .iter()
            .chain(&edges.references)
            .chain(&edges.markers)
            .map(|a| a.key.len().saturating_add(32))
            .sum::<usize>()
            .saturating_add(
                edges
                    .aliases
                    .iter()
                    .map(|a| a.prefix.len() + a.target.len())
                    .sum::<usize>(),
            );
        assert!(output_bytes <= 200_000, "output_bytes too large: {output_bytes}");
        assert!(edges.aliases.len() <= 256);
        for a in &edges.aliases {
            assert!(a.prefix.ends_with('#') && a.prefix.len() <= 1024);
            assert!(a.target.ends_with('#') && a.target.len() <= 1024);
        }
        assert!(edges.definitions.len() + edges.references.len() <= 4096);
        assert!(edges.markers.len() <= 4096);
        for a in edges
            .definitions
            .iter()
            .chain(&edges.references)
            .chain(&edges.markers)
        {
            assert!(!a.key.is_empty() && a.key.len() <= 1024);
            let s = a.range.start;
            let e = a.range.end;
            assert!(lines.get(s.line as usize).is_some_and(|&len| (s.character as usize) <= len));
            assert!(lines.get(e.line as usize).is_some_and(|&len| (e.character as usize) <= len));
            assert!((s.line, s.character) <= (e.line, e.character));
        }
    }

    #[test]
    fn document_indexer_emits_edges_without_scanning_project() {
        let _mock = MockHost::install();
        let mut cache = ProjectCache::default();
        let java_text = "\u{FEFF}package com.example;\r\nimport org.apache.ibatis.annotations.Mapper;\r\n// 中文注释 😀\r\n@Mapper\r\npublic interface UserMapper { User findById(Long id); }\r\n";
        let doc = IndexDoc {
            path: "/proj/src/main/java/com/example/UserMapper.java".into(),
            text: java_text.into(),
            symbols: Vec::new(),
        };
        let edges = build_document_index_edges(&mut cache, &doc);
        assert_valid_host_edges(&doc.text, &edges);
        assert!(edges.aliases.is_empty());
        assert!(edges.definitions.iter().any(|d| d.key == "mb-java#com.example.UserMapper::findById"));
        assert!(edges.references.iter().any(|r| r.key == "mb-xml#com.example.UserMapper::findById"));
        assert!(!edges.markers.iter().any(|m| m.key.starts_with("mb-xml#")));
        assert!(!cache.projects.values().next().unwrap().scanned);

        let xml_text = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<mapper namespace=\"com.example.UserMapper\">\r\n  <sql id=\"Cols\">id</sql>\r\n  <resultMap id=\"BaseMap\" type=\"com.example.User\" extends=\"OtherMap\">\r\n    <id column=\"id\" property=\"id\"/>\r\n  </resultMap>\r\n  <select id=\"findById\" resultMap=\"BaseMap\">SELECT <include refid=\"Cols\"/> FROM user WHERE id = #{id}</select>\r\n</mapper>\r\n";
        let xml_doc = IndexDoc {
            path: "/proj/src/main/resources/mapper/UserMapper.xml".into(),
            text: xml_text.into(),
            symbols: Vec::new(),
        };
        let xml_edges = build_document_index_edges(&mut cache, &xml_doc);
        assert_valid_host_edges(&xml_doc.text, &xml_edges);
        assert!(xml_edges.aliases.is_empty());
        assert!(xml_edges.definitions.iter().any(|d| d.key == "mb-xml#com.example.UserMapper::findById"));
        assert!(xml_edges.references.iter().any(|r| r.key == "mb-java#com.example.UserMapper::findById"));
        assert!(!xml_edges.markers.iter().any(|m| m.key.starts_with("mb-java#")));
        assert!(xml_edges.markers.iter().any(|m| m.key.starts_with("mb-sql#")));
        assert!(xml_edges.markers.iter().any(|m| m.key.starts_with("mb-rmap#")));

        // Large 300-method DAO stays well within host anchor limits and valid UTF-16 ranges.
        let mut big = String::from("package com.winchannel.dw.core;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface MetadataDao {\n");
        for i in 0..300 {
            big.push_str(&format!("    String findRow{i}(@org.apache.ibatis.annotations.Param(\"id\") Long id);\n"));
        }
        big.push_str("}\n");
        let big_doc = IndexDoc {
            path: "/proj/dw/src/main/java/com/winchannel/dw/core/MetadataDao.java".into(),
            text: big,
            symbols: Vec::new(),
        };
        let big_edges = build_document_index_edges(&mut cache, &big_doc);
        assert_valid_host_edges(&big_doc.text, &big_edges);
        assert!(big_edges.definitions.iter().any(|d| d.key == "mb-java#com.winchannel.dw.core.MetadataDao::findRow299"));

        // Non-java/kt/xml files emit zero edges cleanly.
        let sql_edges = build_document_index_edges(
            &mut cache,
            &IndexDoc {
                path: "/proj/schema.sql".into(),
                text: "CREATE TABLE t (id BIGINT);".into(),
                symbols: Vec::new(),
            },
        );
        assert!(sql_edges.definitions.is_empty() && sql_edges.references.is_empty() && sql_edges.markers.is_empty());

        // Memory-bounding stress test: 2,500 plain Java classes + 50 Mappers stays within MAX_CACHED_FILES with 0 raw_source.
        let mut stress_cache = ProjectCache::default();
        for i in 0..2500 {
            let pojo = format!("package com.big.dto;\npublic class Dto{i} {{\n    private String name;\n}}\n");
            let e = build_document_index_edges(
                &mut stress_cache,
                &IndexDoc {
                    path: format!("/project/src/Dto{i}.java"),
                    text: pojo.clone(),
                    symbols: Vec::new(),
                },
            );
            assert_valid_host_edges(&pojo, &e);
        }
        for i in 0..50 {
            let m = format!("package com.big.mapper;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface BigMapper{i} {{\n    String getOne(Long id);\n}}\n");
            let e = build_document_index_edges(
                &mut stress_cache,
                &IndexDoc {
                    path: format!("/project/src/BigMapper{i}.java"),
                    text: m.clone(),
                    symbols: Vec::new(),
                },
            );
            assert_valid_host_edges(&m, &e);
        }
        let model = stress_cache.projects.get("/project").expect("stress project model");
        assert!(model.files.len() <= MAX_CACHED_FILES, "cache grew too large: {}", model.files.len());
        assert_eq!(model.files.values().filter(|f| f.raw_source.is_some()).count(), 0);
        assert_eq!(model.files.len(), 50);
    }

    #[test]
    fn index_100k_files_speed_and_memory_budget() {
        let _mock = MockHost::install();
        let mut cache = ProjectCache::default();
        let started = std::time::Instant::now();
        let mut total_edges = 0usize;

        // 86,000 non-MyBatis Java classes (Services, Controllers, Utils, Configs, Tests)
        for i in 0..86_000 {
            let suffix = match i % 5 {
                0 => "ServiceImpl",
                1 => "Controller",
                2 => "Util",
                3 => "Config",
                _ => "Test",
            };
            let path = format!("/huge/mod-{}/src/main/java/com/corp/Item{i}{suffix}.java", i % 20);
            let text = format!(
                "package com.corp;\n// 中文注释 {}\npublic class Item{i}{suffix} {{\n    private String name;\n    public String getName() {{ return name; }}\n}}\n",
                i % 7
            );
            let e = build_document_index_edges(
                &mut cache,
                &IndexDoc { path, text, symbols: Vec::new() },
            );
            assert!(e.definitions.is_empty() && e.references.is_empty() && e.markers.is_empty());
        }

        // 10,000 non-MyBatis XML files
        for i in 0..10_000 {
            let path = if i % 10 == 0 {
                format!("/huge/mod-{i}/pom.xml")
            } else {
                format!("/huge/mod-{}/src/main/resources/spring-{i}.xml", i % 20)
            };
            let text = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- 中文配置注释 -->\n<beans><bean id=\"x\"/></beans>\n".to_owned();
            let e = build_document_index_edges(
                &mut cache,
                &IndexDoc { path, text, symbols: Vec::new() },
            );
            assert!(e.definitions.is_empty() && e.references.is_empty() && e.markers.is_empty());
        }

        // 2,000 Java Mappers
        for i in 0..2_000 {
            let path = format!("/huge/mod-{}/src/main/java/com/corp/mapper/Rec{i}Mapper.java", i % 20);
            let text = format!(
                "package com.corp.mapper;\nimport org.apache.ibatis.annotations.Mapper;\nimport org.apache.ibatis.annotations.Param;\n@Mapper\npublic interface Rec{i}Mapper {{\n    String findOne(@Param(\"id\") Long id, @Param(\"status\") String status);\n}}\n"
            );
            let e = build_document_index_edges(
                &mut cache,
                &IndexDoc { path, text, symbols: Vec::new() },
            );
            assert!(!e.definitions.is_empty() && !e.references.is_empty());
            total_edges += e.definitions.len() + e.references.len() + e.aliases.len() + e.markers.len();
        }

        // 2,000 MyBatis XML Mappers with UTF-8 BOM, Chinese comments, dynamic tags, and resultMap
        for i in 0..2_000 {
            let path = format!("/huge/mod-{}/src/main/resources/mapper/Rec{i}Mapper.xml", i % 20);
            let text = format!(
                "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- 中文映射 {i} -->\n<mapper namespace=\"com.corp.mapper.Rec{i}Mapper\">\n  <resultMap id=\"BaseMap\" type=\"com.corp.entity.Rec{i}\">\n    <id column=\"id\" property=\"id\"/>\n  </resultMap>\n  <sql id=\"Cols\">id, name</sql>\n  <select id=\"findOne\" resultMap=\"BaseMap\">SELECT <include refid=\"Cols\"/> FROM rec_{i} <where><if test=\"status != null\">AND status = '正常' AND name = #{{status}}</if></where></select>\n</mapper>\n"
            );
            let e = build_document_index_edges(
                &mut cache,
                &IndexDoc { path, text, symbols: Vec::new() },
            );
            assert!(!e.definitions.is_empty() && !e.references.is_empty());
            total_edges += e.definitions.len() + e.references.len() + e.aliases.len() + e.markers.len();
        }

        let elapsed = started.elapsed();
        let secs = elapsed.as_secs_f64().max(1e-6);
        eprintln!(
            "100k files indexed in {elapsed:?} ({:.0} files/sec, total_edges={total_edges})",
            100_000.0 / secs
        );

        assert!(total_edges < 200_000, "exceeded 200k global edge cap: {total_edges}");
        let total_cached: usize = cache.projects.values().map(|m| m.files.len()).sum();
        assert!(total_cached <= MAX_CACHED_FILES * cache.projects.len().max(1));
        assert_eq!(
            cache
                .projects
                .values()
                .flat_map(|m| m.files.values())
                .filter(|f| f.raw_source.is_some())
                .count(),
            0
        );
    }

    #[test]
    fn sanitize_index_edges_trims_oversized_edges_in_linear_time() {
        let mut text = String::new();
        for _ in 0..4096 {
            text.push_str("selectById\n");
        }
        let mut edges = Edges::default();
        let long_prefix = "x".repeat(120);
        for i in 0..4096u32 {
            let range = openidea_plugin::Range::new(
                openidea_plugin::Position::new(i, 0),
                openidea_plugin::Position::new(i, 10),
            );
            edges.definitions.push(Anchor {
                key: format!("mb-xml#{long_prefix}::{i}"),
                range,
            });
            edges.references.push(Anchor {
                key: format!("mb-java#{long_prefix}::{i}"),
                range,
            });
            edges.markers.push(Anchor {
                key: format!("mb-mark#{long_prefix}::{i}"),
                range,
            });
        }
        sanitize_index_edges(&text, &mut edges);
        assert_valid_host_edges(&text, &edges);
    }
}
