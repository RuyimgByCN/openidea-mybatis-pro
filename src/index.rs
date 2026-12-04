use crate::model::{FileFacts, MyBatisFramework, MyBatisProjectModel};
use crate::parser_ddl::{parse_ddl_tables, parse_spring_mybatis_config};
use crate::parser_java::{extract_mapper_scan_packages, parse_jvm_source};
use crate::parser_xml::{parse_mybatis_config_xml, parse_mybatis_xml};
use crate::text_util::{file_extension, path_within_root, strip_bom};
use openidea_plugin::indexing::{Alias, Anchor, Document as IndexDoc, Edges};
use openidea_plugin::{Project, host};
use std::collections::{BTreeMap, BTreeSet};

const MAX_SCAN_FILES_PER_GLOB: u32 = 800;
const MAX_TOTAL_SCAN_FILES: usize = 1500;
const MAX_SCAN_FILE_BYTES: usize = 512 * 1024;
const AUTO_TASK_THRESHOLD: usize = 25;

pub fn content_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in text.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn detect_language_from_path(path: &str) -> &'static str {
    match file_extension(path).to_ascii_lowercase().as_str() {
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "xml" => "xml",
        "sql" => "sql",
        "yml" | "yaml" => "yaml",
        "properties" => "properties",
        _ => "plaintext",
    }
}

pub fn should_index_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.contains("/target/")
        || lower.contains("/build/")
        || lower.contains("/node_modules/")
        || lower.contains("/.git/")
    {
        return false;
    }
    matches!(
        file_extension(&lower),
        "java" | "kt" | "xml" | "sql" | "yml" | "yaml" | "properties"
    )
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
                || text.contains("@Select")
                || text.contains("@Insert")
                || text.contains("@Update")
                || text.contains("@Delete")
                || text.contains("@Param")
                || text.contains("mybatis")
                || text.contains("private ")
                || text.contains("data class ")
                || text.contains("record ")
        }
        "sql" => {
            let up = text.to_ascii_uppercase();
            up.contains("CREATE TABLE") || up.contains("ALTER TABLE")
        }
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
            if text.contains("QueryWrapper")
                || text.contains("UpdateWrapper")
                || text.contains("Wrappers.")
            {
                facts.raw_source = Some(text.to_owned());
            }
        }
        "xml" => {
            if let Some(xml) = parse_mybatis_xml(path, text) {
                facts.xml_mapper = Some(xml);
                facts.raw_source = Some(text.to_owned());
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

    pub fn insert_file_facts(&mut self, root: &str, path: &str, hash: u64, facts: FileFacts) {
        let model = self.get_or_init(root);
        model.files.insert(path.to_owned(), facts);
        model.file_hashes.insert(path.to_owned(), hash);
        model.lookup_dirty = true;
    }

    pub fn update_file_lazy(&mut self, root: &str, path: &str, language: &str, text: &str) {
        if !should_index_path(path) {
            return;
        }
        let hash = content_hash(text);
        if let Some(model) = self.projects.get(root)
            && model.file_hashes.get(path) == Some(&hash)
            && model.files.contains_key(path)
        {
            return;
        }
        let facts = parse_file(path, language, text);
        self.insert_file_facts(root, path, hash, facts);
    }

    pub fn invalidate_file_path(&mut self, root: &str, path: &str) {
        if let Some(model) = self.projects.get_mut(root) {
            model.files.remove(path);
            model.file_hashes.remove(path);
            let clean_root = root.trim_end_matches('/');
            if let Some(rel) = path
                .strip_prefix(clean_root)
                .and_then(|s| s.strip_prefix('/'))
            {
                model.files.remove(rel);
                model.file_hashes.remove(rel);
            } else if !clean_root.is_empty() && !path.starts_with('/') {
                let abs = format!("{clean_root}/{path}");
                model.files.remove(&abs);
                model.file_hashes.remove(&abs);
            }
            model.lookup_dirty = true;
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

pub fn scan_project(cache: &mut ProjectCache, project: &Project) -> String {
    let root = project.root().unwrap_or_else(|_| "/".to_owned());
    let mut paths: BTreeSet<String> = BTreeSet::new();
    for glob in [
        "**/*.java",
        "**/*.kt",
        "**/*Mapper.xml",
        "**/*mapper.xml",
        "**/*Dao.xml",
        "**/mybatis*.xml",
        "**/*.sql",
        "**/application*.yml",
        "**/application*.yaml",
        "**/application*.properties",
    ] {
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
        if paths.len() >= MAX_TOTAL_SCAN_FILES {
            break;
        }
    }
    // Also check any general XML files up to cap in case mapper XMLs don't follow *Mapper.xml naming
    if paths.len() < MAX_TOTAL_SCAN_FILES
        && let Ok(xmls) = project.find_files("**/*.xml", 300)
    {
        for p in xmls {
            if should_index_path(&p) && !p.ends_with("/pom.xml") && p != "pom.xml" {
                paths.insert(p);
            }
            if paths.len() >= MAX_TOTAL_SCAN_FILES {
                break;
            }
        }
    }

    let total = paths.len();
    let task = if total >= AUTO_TASK_THRESHOLD {
        Some(host::begin_task("Indexing MyBatis project", true))
    } else {
        None
    };

    for (idx_i, path) in paths.into_iter().enumerate() {
        if let Some(t) = &task {
            if t.is_cancelled() {
                break;
            }
            if idx_i % 20 == 0 {
                let msg = format!("Scanning {idx_i}/{total}");
                t.report(idx_i as u32, Some(total as u32), Some(&msg));
            }
        }
        let Ok(text) = project.read_file(&path) else {
            continue;
        };
        if text.len() > MAX_SCAN_FILE_BYTES {
            continue;
        }
        let lang = detect_language_from_path(&path);
        cache.update_file_lazy(&root, &path, lang, &text);
    }

    let frameworks = detect_frameworks_from_build(project);
    let model = cache.get_or_init(&root);
    model.scanned = true;
    model.detected_frameworks = frameworks;
    model.ensure_lookup();
    drop(task);
    root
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
    let root = host::project_of(&doc.path)
        .and_then(|p| p.root().ok())
        .unwrap_or_else(|| cache.resolve_root_for_doc(&doc.path));

    let facts = parse_file(&doc.path, lang, &doc.text);

    for mapper in &facts.mappers {
        // Class definition & marker to XML namespace
        edges.definitions.push(Anchor {
            key: format!("mb:ns:{}", mapper.fqn),
            range: mapper.name_range,
        });
        edges.markers.push(Anchor {
            key: format!("mb-xml#ns:{}", mapper.fqn),
            range: mapper.name_range,
        });
        edges.aliases.push(Alias {
            prefix: format!("mb-xml#ns:{}", mapper.fqn),
            target: format!("mb:xml-ns:{}", mapper.fqn),
        });

        for method in &mapper.methods {
            let java_key = format!("mb:java:{}#{}", mapper.fqn, method.name);
            let xml_key = format!("mb:xml:{}#{}", mapper.fqn, method.name);
            let marker_key = format!("mb-xml#{}#{}", mapper.fqn, method.name);

            edges.definitions.push(Anchor {
                key: java_key,
                range: method.name_range,
            });
            // Clicking Go-to-Declaration on mapper method or gutter marker jumps to XML statement
            edges.references.push(Anchor {
                key: xml_key.clone(),
                range: method.name_range,
            });
            edges.markers.push(Anchor {
                key: marker_key.clone(),
                range: method.name_range,
            });
            edges.aliases.push(Alias {
                prefix: marker_key,
                target: xml_key,
            });

            // Parameter definitions
            for p in &method.params {
                let pkey = format!(
                    "mb:param:{}#{}#{}",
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
        for field in &entity.fields {
            edges.definitions.push(Anchor {
                key: format!("mb:field:{}#{}", entity.fqn, field.name),
                range: field.name_range,
            });
            edges.definitions.push(Anchor {
                key: format!("mb:field-simple:{}#{}", entity.simple_name, field.name),
                range: field.name_range,
            });
        }
    }

    if let Some(xml) = &facts.xml_mapper {
        let ns = &xml.namespace;
        edges.definitions.push(Anchor {
            key: format!("mb:xml-ns:{ns}"),
            range: xml.namespace_range,
        });
        edges.references.push(Anchor {
            key: format!("mb:ns:{ns}"),
            range: xml.namespace_range,
        });
        edges.markers.push(Anchor {
            key: format!("mb-java#ns:{ns}"),
            range: xml.namespace_range,
        });
        edges.aliases.push(Alias {
            prefix: format!("mb-java#ns:{ns}"),
            target: format!("mb:ns:{ns}"),
        });

        for frag in &xml.sql_fragments {
            edges.definitions.push(Anchor {
                key: format!("mb:sql:{ns}#{}", frag.id),
                range: frag.id_range,
            });
            edges.definitions.push(Anchor {
                key: format!("mb:sql-local:{}#{}", xml.path, frag.id),
                range: frag.id_range,
            });
        }

        for rm in &xml.result_maps {
            edges.definitions.push(Anchor {
                key: format!("mb:rmap:{ns}#{}", rm.id),
                range: rm.id_range,
            });
            if let Some(ext) = &rm.extends
                && let Some(ext_range) = rm.extends_range
            {
                let ext_key = if ext.contains('.') {
                    format!("mb:rmap:{}", ext.replacen('.', "#", 1))
                } else {
                    format!("mb:rmap:{ns}#{ext}")
                };
                edges.references.push(Anchor {
                    key: ext_key.clone(),
                    range: ext_range,
                });
                edges.markers.push(Anchor {
                    key: format!("mb-rmap#{}", ext),
                    range: ext_range,
                });
                edges.aliases.push(Alias {
                    prefix: format!("mb-rmap#{}", ext),
                    target: ext_key,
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
                        format!("mb:field:{}#{}", rm.type_name, entry.property)
                    } else {
                        format!("mb:field-simple:{}#{}", rm.type_name, entry.property)
                    };
                    edges.references.push(Anchor { key, range: pr });
                }
            }
            for nested in &rm.nested {
                if let (Some(sel), Some(sr)) = (&nested.select, nested.select_range) {
                    let target_key = if let Some((target_ns, target_id)) = sel.rsplit_once('.') {
                        format!("mb:xml:{target_ns}#{target_id}")
                    } else {
                        format!("mb:xml:{ns}#{sel}")
                    };
                    edges.references.push(Anchor {
                        key: target_key,
                        range: sr,
                    });
                }
            }
        }

        for stmt in &xml.statements {
            let xml_key = format!("mb:xml:{ns}#{}", stmt.id);
            let java_key = format!("mb:java:{ns}#{}", stmt.id);
            let marker_key = format!("mb-java#{ns}#{}", stmt.id);

            edges.definitions.push(Anchor {
                key: xml_key,
                range: stmt.id_range,
            });
            edges.references.push(Anchor {
                key: java_key.clone(),
                range: stmt.id_range,
            });
            edges.markers.push(Anchor {
                key: marker_key.clone(),
                range: stmt.id_range,
            });
            edges.aliases.push(Alias {
                prefix: marker_key,
                target: java_key,
            });

            if let Some(rm) = &stmt.result_map
                && let Some(rm_range) = stmt.result_map_range
            {
                let rm_key = if let Some((rns, rid)) = rm.rsplit_once('.') {
                    format!("mb:rmap:{rns}#{rid}")
                } else {
                    format!("mb:rmap:{ns}#{rm}")
                };
                edges.references.push(Anchor {
                    key: rm_key,
                    range: rm_range,
                });
            }

            for inc in &stmt.includes {
                let sql_key = if let Some((ins, iid)) = inc.refid.rsplit_once('.') {
                    format!("mb:sql:{ins}#{iid}")
                } else {
                    format!("mb:sql:{ns}#{}", inc.refid)
                };
                edges.references.push(Anchor {
                    key: sql_key.clone(),
                    range: inc.range,
                });
                let mkey = format!("mb-sql#{}", inc.refid);
                edges.markers.push(Anchor {
                    key: mkey.clone(),
                    range: inc.range,
                });
                edges.aliases.push(Alias {
                    prefix: mkey,
                    target: sql_key,
                });
            }

            for param in &stmt.params {
                if !param.root_name.is_empty()
                    && !param.in_foreach_vars.contains(&param.root_name)
                    && !param.in_bind_vars.contains(&param.root_name)
                {
                    edges.references.push(Anchor {
                        key: format!("mb:param:{ns}#{}#{}", stmt.id, param.root_name),
                        range: param.inner_range,
                    });
                }
            }

            for ognl in &stmt.ognl_exprs {
                for root_var in crate::dynamic_sql::extract_ognl_root_vars(&ognl.expr) {
                    if !ognl.in_foreach_vars.contains(&root_var) {
                        edges.references.push(Anchor {
                            key: format!("mb:param:{ns}#{}#{root_var}", stmt.id),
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
                            format!("mb:field:{pt}#{field_name}")
                        } else {
                            format!("mb:field-simple:{pt}#{field_name}")
                        };
                        edges.references.push(Anchor {
                            key: fkey,
                            range: kp_range,
                        });
                    }
                    edges.references.push(Anchor {
                        key: format!("mb:param:{ns}#{}#{field_name}", stmt.id),
                        range: kp_range,
                    });
                }
            }
        }
    }

    cache.insert_file_facts(&root, &doc.path, content_hash(&doc.text), facts);
    edges
}

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn document_indexer_emits_edges_without_scanning_project() {
        let _mock = MockHost::install();
        let mut cache = ProjectCache::default();
        let doc = IndexDoc {
            path: "/proj/src/main/java/com/example/UserMapper.java".into(),
            text: "package com.example;\nimport org.apache.ibatis.annotations.Mapper;\n@Mapper\npublic interface UserMapper { User findById(Long id); }\n".into(),
            symbols: Vec::new(),
        };
        let edges = build_document_index_edges(&mut cache, &doc);
        assert!(!edges.definitions.is_empty());
        assert!(!edges.markers.is_empty());
        assert!(!cache.projects.values().next().unwrap().scanned);
    }
}
