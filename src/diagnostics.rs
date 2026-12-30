use crate::dynamic_sql::{
    extract_ognl_member_chains, normalize_ognl_segment, validate_ognl_expression,
};
use crate::model::{InspectionItem, MyBatisProjectModel, StatementKind};
use crate::text_util::{LineIndex, camel_to_snake, simple_name};
use openidea_plugin::{Diagnostic, Severity, host};
use std::collections::{BTreeMap, BTreeSet};

/// Runs all 14 MyBatisCodeHelperPro static inspections across one file or the entire project.
pub fn inspect_project(
    model: &mut MyBatisProjectModel,
    only_path: Option<&str>,
) -> Vec<InspectionItem> {
    model.ensure_config();
    if let Some(p) = only_path
        && !model.files.contains_key(p)
    {
        return Vec::new();
    }
    let warn_dollar = host::setting_bool("warnDollarInjection").unwrap_or(true);
    let map_underscore = model
        .merged_config
        .map_underscore_to_camel_case
        .or_else(|| host::setting_bool("mapUnderscoreToCamelCase"))
        .unwrap_or(true);

    let mut items = Vec::new();
    let mappers = if let Some(p) = only_path {
        model.file_mappers(p).to_vec()
    } else {
        model.all_mappers()
    };
    let xmls = if let Some(p) = only_path {
        model.file_xml(p).cloned().into_iter().collect()
    } else {
        model.all_xmls()
    };

    // 1. Inspect Mapper interfaces (Java / Kotlin)
    for mapper in &mappers {
        let matching_xmls: Vec<_> = model
            .xmls_for_namespace(&mapper.fqn)
            .into_iter()
            .cloned()
            .collect();

        // MB017: Missing @Mapper and outside @MapperScan packages
        if !model.merged_config.mapper_scan_packages.is_empty()
            && !mapper.has_mapper_annotation
            && !model.merged_config.mapper_scan_packages.iter().any(|pkg| {
                let clean = pkg.trim();
                !clean.is_empty()
                    && (mapper.package == clean
                        || mapper.package.starts_with(&format!("{clean}.")))
            })
        {
            items.push(InspectionItem {
                path: mapper.path.clone(),
                line: mapper.name_range.start.line,
                range: mapper.name_range,
                severity: "warning".into(),
                code: "MB017".into(),
                message: format!(
                    "Mapper `{}` has no @Mapper annotation and is outside configured @MapperScan packages ({})",
                    mapper.simple_name,
                    model.merged_config.mapper_scan_packages.join(", ")
                ),
            });
        }

        for method in &mapper.methods {
            if method.is_default_method {
                continue;
            }
            // MB001: Missing XML statement for unannotated method
            if method.sql_annotation.is_none() {
                let has_xml = matching_xmls
                    .iter()
                    .any(|x| x.statements.iter().any(|s| s.id == method.name));
                if !has_xml {
                    items.push(InspectionItem {
                        path: mapper.path.clone(),
                        line: method.line,
                        range: method.name_range,
                        severity: "error".into(),
                        code: "MB001".into(),
                        message: format!(
                            "Mapper method `{}` has no matching XML statement in `{}` and no @Select/@Insert/@Update/@Delete annotation",
                            method.name, mapper.fqn
                        ),
                    });
                }
            }

            // MB006: Multi-parameter method missing @Param
            if method.params.len() > 1 {
                for param in &method.params {
                    if param.param_annotation.is_none() {
                        items.push(InspectionItem {
                            path: mapper.path.clone(),
                            line: param.name_range.start.line,
                            range: param.name_range,
                            severity: "warning".into(),
                            code: "MB006".into(),
                            message: format!(
                                "Multi-parameter mapper method `{}` parameter `{}` is missing @Param(\"{}\")",
                                method.name, param.name, param.name
                            ),
                        });
                    }
                }
            }

            // MB007: ${...} inside annotation SQL
            if warn_dollar
                && let Some(ann) = &method.sql_annotation
                && ann.raw_sql.contains("${")
            {
                items.push(InspectionItem {
                    path: mapper.path.clone(),
                    line: ann.line,
                    range: ann.range,
                    severity: "warning".into(),
                    code: "MB007".into(),
                    message: format!(
                        "SQL annotation on `{}` uses `${{...}}` string interpolation (SQL injection risk); prefer `#{{...}}`",
                        method.name
                    ),
                });
            }
        }
    }

    // 2. Inspect XML Mappers
    for xml in &xmls {
        let matching_mappers: Vec<_> = model
            .mappers_for_fqn(&xml.namespace)
            .into_iter()
            .cloned()
            .collect();

        // MB004: Unresolved namespace
        if matching_mappers.is_empty() && model.has_any_mapper() {
            items.push(InspectionItem {
                path: xml.path.clone(),
                line: xml.namespace_range.start.line,
                range: xml.namespace_range,
                severity: "warning".into(),
                code: "MB004".into(),
                message: format!(
                    "Mapper XML namespace `{}` does not match any indexed Java/Kotlin Mapper interface",
                    xml.namespace
                ),
            });
        }

        // MB003: Duplicate statement IDs
        let mut seen_stmt_ids = BTreeSet::new();
        for stmt in &xml.statements {
            if !seen_stmt_ids.insert(stmt.id.clone()) {
                items.push(InspectionItem {
                    path: xml.path.clone(),
                    line: stmt.line,
                    range: stmt.id_range,
                    severity: "error".into(),
                    code: "MB003".into(),
                    message: format!(
                        "Duplicate MyBatis statement id `{}` in namespace `{}`",
                        stmt.id, xml.namespace
                    ),
                });
            }

            // MB002: Unused XML statement (no matching method on Mapper)
            let method_opt = matching_mappers
                .iter()
                .flat_map(|m| m.methods.iter())
                .find(|method| method.name == stmt.id);
            if !matching_mappers.is_empty() && method_opt.is_none() {
                items.push(InspectionItem {
                    path: xml.path.clone(),
                    line: stmt.line,
                    range: stmt.id_range,
                    severity: "warning".into(),
                    code: "MB002".into(),
                    message: format!(
                        "XML statement `{}` is not declared in Mapper interface `{}`",
                        stmt.id, xml.namespace
                    ),
                });
            }

            // MB008: Unresolved <include refid="...">
            for inc in &stmt.includes {
                let resolved = if let Some((ins, iid)) = inc.refid.rsplit_once('.') {
                    model
                        .xmls_for_namespace(ins)
                        .into_iter()
                        .any(|x| x.sql_fragments.iter().any(|f| f.id == iid))
                } else {
                    xml.sql_fragments.iter().any(|f| f.id == inc.refid)
                };
                if !resolved {
                    items.push(InspectionItem {
                        path: xml.path.clone(),
                        line: inc.range.start.line,
                        range: inc.range,
                        severity: "error".into(),
                        code: "MB008".into(),
                        message: format!("Unresolved <sql> fragment refid `{}`", inc.refid),
                    });
                }
            }

            // MB009: Unresolved resultMap reference
            if let (Some(rm_ref), Some(rm_range)) = (&stmt.result_map, stmt.result_map_range) {
                let resolved = if let Some((rns, rid)) = rm_ref.rsplit_once('.') {
                    model
                        .xmls_for_namespace(rns)
                        .into_iter()
                        .any(|x| x.result_maps.iter().any(|r| r.id == rid))
                } else {
                    xml.result_maps.iter().any(|r| r.id == *rm_ref)
                };
                if !resolved {
                    items.push(InspectionItem {
                        path: xml.path.clone(),
                        line: rm_range.start.line,
                        range: rm_range,
                        severity: "error".into(),
                        code: "MB009".into(),
                        message: format!("Unresolved resultMap `{rm_ref}`"),
                    });
                }
            }

            // MB015: Unresolved keyProperty on <insert>/<update>/<selectKey>
            let mut key_prop_checks: Vec<(&str, openidea_plugin::Range)> = Vec::new();
            if let (Some(kp), Some(kr)) = (&stmt.key_property, stmt.key_property_range) {
                key_prop_checks.push((kp.as_str(), kr));
            }
            for sk in &stmt.select_keys {
                if let Some(kr) = sk.key_property_range {
                    key_prop_checks.push((sk.key_property.as_str(), kr));
                }
            }
            if !key_prop_checks.is_empty() {
                let mapper_entity_type = matching_mappers
                    .first()
                    .and_then(|m| m.entity_type.as_deref())
                    .map(str::to_owned);
                for (kp_raw, kr) in key_prop_checks {
                    for part in kp_raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        let resolved_ok = check_key_property(
                            model,
                            stmt.parameter_type.as_deref(),
                            method_opt,
                            mapper_entity_type.as_deref(),
                            part,
                        );
                        if !resolved_ok {
                            items.push(InspectionItem {
                                path: xml.path.clone(),
                                line: kr.start.line,
                                range: kr,
                                severity: "warning".into(),
                                code: "MB015".into(),
                                message: format!(
                                    "keyProperty `{part}` on statement `{}` does not match any field of the target entity",
                                    stmt.id
                                ),
                            });
                        }
                    }
                }
            }

            // MB005 & MB007: Parameter validation & ${} SQL injection warning
            for param in &stmt.params {
                if warn_dollar && param.is_dollar {
                    items.push(InspectionItem {
                        path: xml.path.clone(),
                        line: param.range.start.line,
                        range: param.range,
                        severity: "warning".into(),
                        code: "MB007".into(),
                        message: format!(
                            "`{}` uses `${{...}}` interpolation (SQL injection risk); prefer `#{{{}}}`",
                            param.raw,
                            if param.property_path.is_empty() {
                                param.root_name.clone()
                            } else {
                                format!("{}.{}", param.root_name, param.property_path.join("."))
                            }
                        ),
                    });
                }

                if !param.root_name.is_empty()
                    && !param.in_foreach_vars.contains(&param.root_name)
                    && !param.in_bind_vars.contains(&param.root_name)
                    && !is_static_or_enum_param(param)
                {
                    if let Some(method) = method_opt {
                        if let Some(err_msg) = check_param_against_method(model, method, param) {
                            items.push(InspectionItem {
                                path: xml.path.clone(),
                                line: param.inner_range.start.line,
                                range: param.inner_range,
                                severity: "error".into(),
                                code: "MB005".into(),
                                message: err_msg,
                            });
                        }
                    } else if let Some(pt) = &stmt.parameter_type
                        && param.root_name != "_parameter"
                        && param.root_name != "_databaseId"
                        && let Some(entity) = model.resolve_entity(simple_name(pt))
                        && let Some(err_msg) = check_param_against_entity(model, &entity, param)
                    {
                        items.push(InspectionItem {
                            path: xml.path.clone(),
                            line: param.inner_range.start.line,
                            range: param.inner_range,
                            severity: "error".into(),
                            code: "MB005".into(),
                            message: err_msg,
                        });
                    }
                }
            }

            // MB012: OGNL syntax, chained getter/property check & single-char `'1'` trap
            for ognl in &stmt.ognl_exprs {
                let res = validate_ognl_expression(&ognl.expr);
                for err in res.errors {
                    items.push(InspectionItem {
                        path: xml.path.clone(),
                        line: ognl.range.start.line,
                        range: ognl.range,
                        severity: "error".into(),
                        code: "MB012".into(),
                        message: format!("Invalid OGNL in <{} ...>: {err}", ognl.tag),
                    });
                }
                for warn in res.warnings {
                    items.push(InspectionItem {
                        path: xml.path.clone(),
                        line: ognl.range.start.line,
                        range: ognl.range,
                        severity: "warning".into(),
                        code: "MB013".into(),
                        message: warn,
                    });
                }
                for chain in extract_ognl_member_chains(&ognl.expr) {
                    if chain.len() < 2 {
                        continue;
                    }
                    let root_seg = normalize_ognl_segment(&chain[0]);
                    if ognl.in_foreach_vars.contains(&root_seg)
                        || ognl.in_bind_vars.contains(&root_seg)
                    {
                        continue;
                    }
                    if let Some(err_msg) = validate_ognl_chain(
                        model,
                        method_opt,
                        stmt.parameter_type.as_deref(),
                        &chain,
                    ) {
                        items.push(InspectionItem {
                            path: xml.path.clone(),
                            line: ognl.range.start.line,
                            range: ognl.range,
                            severity: "warning".into(),
                            code: "MB012".into(),
                            message: err_msg,
                        });
                    }
                }
            }

            // MB019 & MB020: <foreach> missing attributes & raw WHERE before <if>/AND/OR
            if let Some(xml_text) = model.raw_source_for(&xml.path).map(str::to_owned) {
                inspect_statement_sql_errors(&xml.path, &xml_text, stmt, &mut items);
            }

            // MB021: <select> missing both resultMap and resultType
            if stmt.kind == StatementKind::Select
                && stmt.result_map.is_none()
                && stmt.result_type.is_none()
            {
                items.push(InspectionItem {
                    path: xml.path.clone(),
                    line: stmt.line,
                    range: stmt.id_range,
                    severity: "warning".into(),
                    code: "MB021".into(),
                    message: format!(
                        "<select id=\"{}\"> specifies neither resultMap nor resultType",
                        stmt.id
                    ),
                });
            }
        }

        // MB010 & MB011: ResultMap property check & unmapped DDL columns
        for rm in &xml.result_maps {
            if let Some(ext) = &rm.extends
                && let Some(ext_range) = rm.extends_range
            {
                let resolved = xml.result_maps.iter().any(|r| r.id == *ext);
                if !resolved {
                    items.push(InspectionItem {
                        path: xml.path.clone(),
                        line: ext_range.start.line,
                        range: ext_range,
                        severity: "error".into(),
                        code: "MB009".into(),
                        message: format!("resultMap `{}` extends unknown resultMap `{ext}`", rm.id),
                    });
                }
            }

            if !rm.type_name.is_empty()
                && let Some(entity) = model.resolve_entity(&rm.type_name)
            {
                let (entity_fields, fields_complete) = model.all_entity_fields_with_status(&entity);
                for entry in &rm.entries {
                    if entry.column_prefix.is_some() {
                        continue;
                    }
                    if !entry.property.is_empty()
                        && let Some(pr) = entry.property_range
                        && !entity_fields.is_empty()
                    {
                        let root_prop = entry.property.split('.').next().unwrap_or(&entry.property);
                        if !entity_fields.iter().any(|f| f.name == root_prop) && fields_complete {
                            items.push(InspectionItem {
                                path: xml.path.clone(),
                                line: pr.start.line,
                                range: pr,
                                severity: "error".into(),
                                code: "MB010".into(),
                                message: format!(
                                    "Property `{}` not found on entity `{}`",
                                    entry.property, entity.simple_name
                                ),
                            });
                        }
                    }
                }
                if let Some(tbl) = model.resolve_table(&entity.table_name) {
                    let mapped_cols: BTreeSet<String> = rm
                        .entries
                        .iter()
                        .chain(&rm.constructor_args)
                        .chain(&rm.discriminator_cases)
                        .map(|e| {
                            format!(
                                "{}{}",
                                e.column_prefix.as_deref().unwrap_or(""),
                                e.column
                            )
                            .to_ascii_lowercase()
                        })
                        .collect();
                    let missing: Vec<_> = tbl
                        .columns
                        .iter()
                        .filter(|c| !mapped_cols.contains(&c.name.to_ascii_lowercase()))
                        .map(|c| c.name.as_str())
                        .collect();
                    if !missing.is_empty() && !rm.entries.is_empty() {
                        items.push(InspectionItem {
                            path: xml.path.clone(),
                            line: rm.id_range.start.line,
                            range: rm.id_range,
                            severity: "info".into(),
                            code: "MB011".into(),
                            message: format!(
                                "resultMap `{}` has unmapped table `{}` columns: {}",
                                rm.id,
                                tbl.name,
                                missing.join(", ")
                            ),
                        });
                    }
                }
            }
        }

        // MB016: Unused XML mapper file (no matching Mapper interface and no cross-XML references)
        if matching_mappers.is_empty() && !is_xml_namespace_referenced(xml, model) {
            items.push(InspectionItem {
                path: xml.path.clone(),
                line: xml.namespace_range.start.line,
                range: xml.namespace_range,
                severity: "warning".into(),
                code: "MB016".into(),
                message: format!(
                    "Unused MyBatis XML mapper `{}`: no matching Mapper interface and no cross-XML references",
                    xml.namespace
                ),
            });
        }
    }

    // MB014: MyBatis-Plus entity field vs DDL column check
    let entities = if let Some(p) = only_path {
        model.file_entities(p).to_vec()
    } else {
        model.all_entities()
    };
    for entity in entities {
        if let Some(tbl) = model.resolve_table(&entity.table_name) {
            for field in entity.fields.iter().filter(|f| f.exist) {
                let expected_col = if field.explicit_column || map_underscore {
                    field.column_name.clone()
                } else {
                    camel_to_snake(&field.name)
                };
                if !tbl
                    .columns
                    .iter()
                    .any(|c| c.name.eq_ignore_ascii_case(&expected_col) || c.name.eq_ignore_ascii_case(&field.name))
                {
                    items.push(InspectionItem {
                        path: entity.path.clone(),
                        line: field.name_range.start.line,
                        range: field.name_range,
                        severity: "warning".into(),
                        code: "MB014".into(),
                        message: format!(
                            "Entity `{}` field `{}` maps to column `{}`, which was not found in DDL table `{}`",
                            entity.simple_name, field.name, expected_col, tbl.name
                        ),
                    });
                }
            }
        }
    }

    // MB018: MyBatis-Plus / MyBatis-Flex QueryWrapper/UpdateWrapper column string validation
    let wrapper_sources: Vec<(String, String)> = if let Some(p) = only_path {
        model
            .files
            .get(p)
            .filter(|f| (f.language == "java" || f.language == "kotlin") && f.raw_source.is_some())
            .and_then(|f| f.raw_source.as_ref().map(|s| vec![(p.to_owned(), s.clone())]))
            .unwrap_or_default()
    } else {
        model
            .files
            .iter()
            .filter(|(_, f)| {
                (f.language == "java" || f.language == "kotlin") && f.raw_source.is_some()
            })
            .filter_map(|(p, f)| f.raw_source.as_ref().map(|s| (p.clone(), s.clone())))
            .collect()
    };
    for (src_path, src_text) in wrapper_sources {
        inspect_query_wrapper_columns(model, &src_path, &src_text, &mut items);
    }

    items
}

fn is_xml_namespace_referenced(
    xml: &crate::model::XmlMapper,
    model: &MyBatisProjectModel,
) -> bool {
    let ns_prefix = format!("{}.", xml.namespace);
    model
        .files
        .values()
        .filter_map(|f| f.xml_mapper.as_ref())
        .filter(|other| other.path != xml.path)
        .any(|other| {
            other.statements.iter().any(|s| {
                s.includes.iter().any(|inc| inc.refid.starts_with(&ns_prefix))
                    || s.result_map
                        .as_deref()
                        .is_some_and(|rm| rm.starts_with(&ns_prefix))
            }) || other.result_maps.iter().any(|rm| {
                rm.extends
                    .as_deref()
                    .is_some_and(|ext| ext.starts_with(&ns_prefix))
                    || rm.nested.iter().any(|n| {
                        n.select
                            .as_deref()
                            .is_some_and(|sel| sel.starts_with(&ns_prefix))
                            || n.result_map
                                .as_deref()
                                .is_some_and(|rm_ref| rm_ref.starts_with(&ns_prefix))
                    })
            })
        })
}

fn check_key_property(
    model: &mut MyBatisProjectModel,
    stmt_param_type: Option<&str>,
    method_opt: Option<&crate::model::MapperMethod>,
    mapper_entity_type: Option<&str>,
    key_prop_expr: &str,
) -> bool {
    let parts: Vec<&str> = key_prop_expr.split('.').map(str::trim).collect();
    if parts.is_empty() {
        return true;
    }
    let mut start_entity = stmt_param_type.and_then(|pt| model.resolve_entity(simple_name(pt)));
    let mut prop_path = parts.as_slice();

    if parts.len() > 1
        && let Some(method) = method_opt
        && let Some(p) = method
            .params
            .iter()
            .find(|p| p.effective_mybatis_name() == parts[0])
    {
        start_entity = model.resolve_entity(unwrap_param_java_type(&p.java_type));
        prop_path = &parts[1..];
    } else if start_entity.is_none()
        && let Some(method) = method_opt
        && method.params.len() == 1
    {
        start_entity = model.resolve_entity(unwrap_param_java_type(&method.params[0].java_type));
    }

    if start_entity.is_none() {
        start_entity = mapper_entity_type.and_then(|et| model.resolve_entity(simple_name(et)));
    }

    let Some(mut cur_entity) = start_entity else {
        return true;
    };

    for (idx, seg) in prop_path.iter().enumerate() {
        let (fields, complete) = model.all_entity_fields_with_status(&cur_entity);
        if fields.is_empty() {
            return true;
        }
        let Some(field) = fields.iter().find(|f| f.name == *seg) else {
            return !complete;
        };
        if idx + 1 < prop_path.len() {
            let next_ty = unwrap_param_java_type(&field.java_type);
            let Some(next_entity) = model.resolve_entity(next_ty) else {
                return true;
            };
            cur_entity = next_entity;
        }
    }
    true
}

pub(crate) fn strip_index_brackets(seg: &str) -> &str {
    seg.split('[').next().unwrap_or(seg).trim()
}

fn is_static_or_enum_param(param: &crate::model::ParamRef) -> bool {
    let trimmed = param.raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix("#{")
        .or_else(|| trimmed.strip_prefix("${"))
        .map(|s| s.trim_start())
        && inner.starts_with('@')
    {
        return true;
    }
    if param.root_name.starts_with('@') {
        return true;
    }
    if !param.property_path.is_empty() {
        let root_upper = param
            .root_name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase());
        let last_const = param.property_path.last().is_some_and(|last| {
            let clean = strip_index_brackets(last);
            !clean.is_empty()
                && clean
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        });
        if root_upper && last_const {
            return true;
        }
    }
    false
}

fn unwrap_param_java_type(raw: &str) -> &str {
    let mut t = raw.trim();
    if let Some(arr) = t.strip_suffix("[]") {
        t = arr.trim();
    }
    for wrapper in ["List<", "Collection<", "Set<", "Optional<", "ArrayList<", "Array<"] {
        if let Some(rest) = t.strip_prefix(wrapper)
            && let Some(inner) = rest.strip_suffix('>')
        {
            return simple_name(inner.trim());
        }
    }
    simple_name(t)
}

fn check_param_against_method(
    model: &mut MyBatisProjectModel,
    method: &crate::model::MapperMethod,
    param: &crate::model::ParamRef,
) -> Option<String> {
    let root_name = strip_index_brackets(param.root_name.as_str());
    if method.params.is_empty() {
        return Some(format!(
            "Parameter `{}` does not match any parameter or entity property of `{}`",
            root_name, method.name
        ));
    }
    if root_name.starts_with("param") && root_name[5..].chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if root_name == "arg0"
        || root_name == "arg1"
        || root_name == "collection"
        || root_name == "list"
        || root_name == "array"
    {
        if param.property_path.is_empty() || method.params.len() != 1 {
            return None;
        }
        let ent = model.resolve_entity(unwrap_param_java_type(&method.params[0].java_type));
        return validate_property_path(model, ent, root_name, &param.property_path);
    }

    let mut cur_entity = None;
    if let Some(matched_param) = method
        .params
        .iter()
        .find(|p| p.effective_mybatis_name() == root_name)
    {
        if param.property_path.is_empty() {
            return None;
        }
        cur_entity = model.resolve_entity(unwrap_param_java_type(&matched_param.java_type));
        return validate_property_path(model, cur_entity, root_name, &param.property_path);
    }

    // Single POJO/Map parameter exposes its fields directly at top-level in MyBatis
    if method.params.len() == 1 && method.params[0].param_annotation.is_none() {
        let ptype = unwrap_param_java_type(&method.params[0].java_type);
        if ptype.contains("Map") {
            return None;
        }
        if let Some(entity) = model.resolve_entity(ptype) {
            let (fields, complete) = model.all_entity_fields_with_status(&entity);
            if let Some(f) = fields.iter().find(|f| f.name == root_name) {
                if param.property_path.is_empty() {
                    return None;
                }
                cur_entity = model.resolve_entity(unwrap_param_java_type(&f.java_type));
                return validate_property_path(model, cur_entity, root_name, &param.property_path);
            }
            if !complete {
                return None;
            }
        } else if !matches!(
            ptype,
            "String"
                | "Long"
                | "long"
                | "Integer"
                | "int"
                | "Boolean"
                | "boolean"
                | "Double"
                | "Float"
                | "BigDecimal"
        ) {
            // Unknown external DTO type: avoid false positives
            return None;
        }
    }

    let _ = cur_entity;
    Some(format!(
        "Parameter `{}` does not match any parameter or entity property of `{}`",
        root_name, method.name
    ))
}

fn validate_property_path(
    model: &mut MyBatisProjectModel,
    start_entity: Option<crate::model::EntityClass>,
    root_name: &str,
    path: &[String],
) -> Option<String> {
    let mut cur_opt = start_entity;
    for (idx, raw_seg) in path.iter().enumerate() {
        let seg = strip_index_brackets(raw_seg);
        if seg.is_empty() {
            continue;
        }
        let Some(cur) = cur_opt else {
            return None;
        };
        let (fields, complete) = model.all_entity_fields_with_status(&cur);
        if fields.is_empty() {
            return None;
        }
        let Some(f) = fields.iter().find(|f| f.name == seg) else {
            if !complete {
                return None;
            }
            return Some(format!(
                "Property `{}` in `#{{{}.{}}}` not found on entity `{}`",
                seg,
                root_name,
                path.join("."),
                cur.simple_name
            ));
        };
        if idx + 1 < path.len() {
            cur_opt = model.resolve_entity(unwrap_param_java_type(&f.java_type));
        } else {
            cur_opt = None;
        }
    }
    None
}

fn check_param_against_entity(
    model: &mut MyBatisProjectModel,
    entity: &crate::model::EntityClass,
    param: &crate::model::ParamRef,
) -> Option<String> {
    let root = strip_index_brackets(&param.root_name);
    let (fields, complete) = model.all_entity_fields_with_status(entity);
    if fields.is_empty() {
        return None;
    }
    let Some(f) = fields.iter().find(|f| f.name == root) else {
        if !complete {
            return None;
        }
        return Some(format!(
            "Parameter `{}` does not match any field on parameterType `{}`",
            root, entity.simple_name
        ));
    };
    if param.property_path.is_empty() {
        return None;
    }
    let next_ent = model.resolve_entity(unwrap_param_java_type(&f.java_type));
    validate_property_path(model, next_ent, root, &param.property_path)
}

fn validate_ognl_chain(
    model: &mut MyBatisProjectModel,
    method_opt: Option<&crate::model::MapperMethod>,
    stmt_param_type: Option<&str>,
    chain: &[String],
) -> Option<String> {
    let root_name = normalize_ognl_segment(&chain[0]);
    let mut rest_start = 1usize;
    let mut cur_ent = None;

    if let Some(method) = method_opt {
        if let Some(p) = method
            .params
            .iter()
            .find(|p| p.effective_mybatis_name() == root_name)
        {
            cur_ent = model.resolve_entity(unwrap_param_java_type(&p.java_type));
        } else if method.params.len() == 1
            && method.params[0].param_annotation.is_none()
            && let Some(ent) = model.resolve_entity(unwrap_param_java_type(&method.params[0].java_type))
        {
            cur_ent = Some(ent);
            rest_start = 0;
        }
    } else if let Some(pt) = stmt_param_type
        && let Some(ent) = model.resolve_entity(simple_name(pt))
    {
        cur_ent = Some(ent);
        rest_start = 0;
    }

    for seg in &chain[rest_start..] {
        if is_ognl_utility_method(seg) {
            return None;
        }
        let Some(ent) = cur_ent.take() else {
            return None;
        };
        let (fields, complete) = model.all_entity_fields_with_status(&ent);
        if fields.is_empty() {
            return None;
        }
        let norm = normalize_ognl_segment(seg);
        let Some(field) = fields.iter().find(|f| f.name == norm) else {
            if !complete {
                return None;
            }
            return Some(format!(
                "Property/getter `{seg}` in OGNL expression `{}` not found on entity `{}`",
                chain.join("."),
                ent.simple_name
            ));
        };
        cur_ent = model.resolve_entity(unwrap_param_java_type(&field.java_type));
    }
    None
}

fn is_ognl_utility_method(seg: &str) -> bool {
    matches!(
        seg.split('(').next().unwrap_or(seg),
        "trim"
            | "isEmpty"
            | "isBlank"
            | "length"
            | "size"
            | "toString"
            | "toLowerCase"
            | "toUpperCase"
            | "equals"
            | "equalsIgnoreCase"
            | "contains"
            | "containsKey"
            | "get"
            | "startsWith"
            | "endsWith"
            | "indexOf"
            | "substring"
    )
}

fn inspect_statement_sql_errors(
    xml_path: &str,
    xml_text: &str,
    stmt: &crate::model::XmlStatement,
    items: &mut Vec<InspectionItem>,
) {
    let idx = LineIndex::new(xml_text);
    let Some(body_start) = idx.offset(xml_text, stmt.body_range.start) else {
        return;
    };
    let Some(body_end) = idx.offset(xml_text, stmt.body_range.end) else {
        return;
    };
    if body_end <= body_start || body_end > xml_text.len() {
        return;
    }
    let body = &xml_text[body_start..body_end];

    let mut pos = 0usize;
    let mut where_tag_depth = 0usize;
    let bytes = body.as_bytes();
    while let Some(rel) = bytes[pos..]
        .iter()
        .position(|&b| matches!(b, b'<' | b'w' | b'W'))
    {
        pos += rel;
        if bytes[pos..].starts_with(b"<!--") {
            pos = bytes[pos + 4..]
                .windows(3)
                .position(|w| w == b"-->")
                .map(|e| pos + 4 + e + 3)
                .unwrap_or(bytes.len());
            continue;
        }
        if bytes[pos..].starts_with(b"<![CDATA[") {
            pos = bytes[pos + 9..]
                .windows(3)
                .position(|w| w == b"]]>")
                .map(|e| pos + 9 + e + 3)
                .unwrap_or(bytes.len());
            continue;
        }
        if bytes[pos..].starts_with(b"<where")
            && bytes.get(pos + 6).is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
        {
            where_tag_depth += 1;
            if let Some(gt) = bytes[pos..].iter().position(|&b| b == b'>') {
                pos += gt + 1;
                continue;
            }
        } else if bytes[pos..].starts_with(b"</where>") {
            where_tag_depth = where_tag_depth.saturating_sub(1);
            pos += "</where>".len();
            continue;
        } else if bytes[pos..].starts_with(b"<foreach")
            && bytes.get(pos + 8).is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
            && let Some(gt) = bytes[pos..].iter().position(|&b| b == b'>')
        {
            let attrs = &body[pos..pos + gt + 1];
            let has_collection = attrs.contains("collection=") || attrs.contains("collection =");
            let has_item = attrs.contains("item=") || attrs.contains("item =");
            if !has_collection || !has_item {
                let mut missing = Vec::new();
                if !has_collection {
                    missing.push("collection");
                }
                if !has_item {
                    missing.push("item");
                }
                let r = idx.range(xml_text, body_start + pos, body_start + pos + gt + 1);
                items.push(InspectionItem {
                    path: xml_path.to_owned(),
                    line: r.start.line,
                    range: r,
                    severity: "error".into(),
                    code: "MB019".into(),
                    message: format!(
                        "<foreach> in statement `{}` is missing required attribute(s): {}",
                        stmt.id,
                        missing.join(", ")
                    ),
                });
            }
            pos += gt + 1;
            continue;
        } else if bytes[pos] == b'<' {
            if let Some(gt) = bytes[pos..].iter().position(|&b| b == b'>') {
                pos += gt + 1;
                continue;
            }
        }

        if where_tag_depth == 0
            && let Some(cand) = bytes.get(pos..pos + 5)
            && cand.eq_ignore_ascii_case(b"WHERE")
        {
            let prev_ok = pos == 0 || (!bytes[pos - 1].is_ascii_alphanumeric() && bytes[pos - 1] != b'_');
            let next_ok = bytes
                .get(pos + 5)
                .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
            if prev_ok && next_ok && body.is_char_boundary(pos) && body.is_char_boundary(pos + 5) {
                let after = body[pos + 5..].trim_start();
                let up_after = after.to_ascii_uppercase();
                let bad_trailing = after.starts_with("<if")
                    || up_after.starts_with("AND ")
                    || up_after.starts_with("OR ")
                    || up_after.starts_with("AND\n")
                    || up_after.starts_with("OR\n");
                if bad_trailing {
                    let r = idx.range(xml_text, body_start + pos, body_start + pos + 5);
                    items.push(InspectionItem {
                        path: xml_path.to_owned(),
                        line: r.start.line,
                        range: r,
                        severity: "warning".into(),
                        code: "MB020".into(),
                        message: format!(
                            "Raw WHERE followed by <if> or leading AND/OR in `{}`; replace with <where>...</where>",
                            stmt.id
                        ),
                    });
                }
                pos += 5;
                continue;
            }
        }
        pos += 1;
    }
}

pub(crate) const WRAPPER_COLUMN_METHODS: &[&str] = &[
    "eq",
    "ne",
    "gt",
    "ge",
    "lt",
    "le",
    "like",
    "notLike",
    "likeLeft",
    "likeRight",
    "in",
    "notIn",
    "orderByAsc",
    "orderByDesc",
    "groupBy",
    "isNull",
    "isNotNull",
    "between",
    "notBetween",
    "set",
    "select",
];

pub(crate) fn extract_wrapper_var_bindings(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        for marker in [
            "LambdaQueryWrapper<",
            "LambdaUpdateWrapper<",
            "QueryWrapper<",
            "UpdateWrapper<",
            "MPJLambdaWrapper<",
        ] {
            if let Some(m_pos) = trimmed.find(marker) {
                let after_lt = &trimmed[m_pos + marker.len()..];
                if let Some(gt) = after_lt.find('>') {
                    let entity_raw = after_lt[..gt].trim();
                    let entity_simple = simple_name(entity_raw).to_owned();
                    let before = trimmed[..m_pos].trim_end();
                    let after_gt = after_lt[gt + 1..].trim_start();
                    if let Some(var_name) = after_gt
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                        .find(|s| !s.is_empty())
                        && !trimmed[..m_pos].contains('=')
                    {
                        map.insert(var_name.to_owned(), entity_simple.clone());
                    } else if before.ends_with('=') {
                        // Kotlin/Java: val qw = QueryWrapper<User>()
                        let lhs = before.trim_end_matches('=').trim();
                        if let Some(var_name) = lhs
                            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                            .rfind(|s| !s.is_empty())
                        {
                            map.insert(var_name.to_owned(), entity_simple.clone());
                        }
                    } else if before.ends_with(':') {
                        // Kotlin: val qw: QueryWrapper<User> = ...
                        let lhs = before.trim_end_matches(':').trim();
                        if let Some(var_name) = lhs
                            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                            .rfind(|s| !s.is_empty())
                        {
                            map.insert(var_name.to_owned(), entity_simple.clone());
                        }
                    }
                }
            }
        }
        // Wrappers.<User>query() assigned to var
        if let Some(wp) = trimmed.find("Wrappers.<")
            && let Some(eq) = trimmed[..wp].rfind('=')
        {
            let after = &trimmed[wp + "Wrappers.<".len()..];
            if let Some(gt) = after.find('>') {
                let entity_simple = simple_name(after[..gt].trim()).to_owned();
                let lhs = trimmed[..eq].trim();
                if let Some(var_name) = lhs
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .rfind(|s| !s.is_empty())
                {
                    map.insert(var_name.to_owned(), entity_simple);
                }
            }
        }
    }
    map
}

pub(crate) fn infer_wrapper_entity_before(
    text: &str,
    dot_offset: usize,
    bindings: &BTreeMap<String, String>,
) -> Option<String> {
    let stmt_start = text[..dot_offset].rfind(';').map(|p| p + 1).unwrap_or(0);
    let prefix = &text[stmt_start..dot_offset];
    let expr_start = prefix
        .rfind('=')
        .map(|p| p + 1)
        .unwrap_or(0);
    let expr = prefix[expr_start..].trim();

    for marker in [
        "LambdaQueryWrapper<",
        "LambdaUpdateWrapper<",
        "QueryWrapper<",
        "UpdateWrapper<",
        "MPJLambdaWrapper<",
        "Wrappers.<",
    ] {
        if let Some(pos) = expr.rfind(marker) {
            let after = &expr[pos + marker.len()..];
            if let Some(gt) = after.find('>') {
                let name = simple_name(after[..gt].trim());
                if !name.is_empty() {
                    return Some(name.to_owned());
                }
            }
        }
    }

    let first_tok = expr
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .find(|s| !s.is_empty())?;
    bindings.get(first_tok).cloned()
}

fn inspect_query_wrapper_columns(
    model: &mut MyBatisProjectModel,
    path: &str,
    text: &str,
    items: &mut Vec<InspectionItem>,
) {
    let bindings = extract_wrapper_var_bindings(text);
    let idx = LineIndex::new(text);
    let bytes = text.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        if bytes[pos] == b'.' {
            let mut m_end = pos + 1;
            while m_end < bytes.len() && (bytes[m_end].is_ascii_alphanumeric() || bytes[m_end] == b'_') {
                m_end += 1;
            }
            let method = &text[pos + 1..m_end];
            if WRAPPER_COLUMN_METHODS.contains(&method) {
                let after_method = &text[m_end..];
                let ws_len = after_method.len() - after_method.trim_start().len();
                let paren_pos = m_end + ws_len;
                if bytes.get(paren_pos) == Some(&b'(') {
                    let inside = &text[paren_pos + 1..];
                    let ws2 = inside.len() - inside.trim_start().len();
                    let quote_pos = paren_pos + 1 + ws2;
                    if bytes.get(quote_pos) == Some(&b'"')
                        && let Some(end_q_rel) = text[quote_pos + 1..].find('"')
                    {
                        let col = text[quote_pos + 1..quote_pos + 1 + end_q_rel].trim();
                        if !col.is_empty()
                            && col.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            && let Some(entity_name) = infer_wrapper_entity_before(text, pos, &bindings)
                            && let Some(entity) = model.resolve_entity(&entity_name)
                            && let Some(tbl) = model.resolve_table(&entity.table_name)
                            && !tbl.columns.is_empty()
                        {
                            let fields = model.all_entity_fields(&entity);
                            let known = tbl.columns.iter().any(|c| c.name.eq_ignore_ascii_case(col))
                                || fields.iter().any(|f| f.column_name.eq_ignore_ascii_case(col));
                            if !known {
                                let r = idx.range(text, quote_pos + 1, quote_pos + 1 + end_q_rel);
                                items.push(InspectionItem {
                                    path: path.to_owned(),
                                    line: r.start.line,
                                    range: r,
                                    severity: "warning".into(),
                                    code: "MB018".into(),
                                    message: format!(
                                        "Column `{col}` not found in table `{}` for Wrapper<{}>",
                                        tbl.name, entity.simple_name
                                    ),
                                });
                            }
                        }
                        pos = quote_pos + 1 + end_q_rel + 1;
                        continue;
                    }
                }
            }
        }
        pos += 1;
    }
}

pub fn to_host_diagnostics(items: &[InspectionItem]) -> Vec<Diagnostic> {
    items
        .iter()
        .map(|it| {
            let sev = match it.severity.as_str() {
                "error" => Severity::Error,
                "warning" => Severity::Warning,
                _ => Severity::Info,
            };
            Diagnostic::new(it.range, sev, &it.message).code(&it.code)
        })
        .collect()
}
