use crate::codegen::{
    CrudGenConfig, CustomAnnotationRule, diff_ddl_schemas, entity_to_ddl, generate_crud,
    generate_mapper_testcase, generate_mock_inserts, generate_or_merge_shared_test_config,
    sql_to_mybatis,
};
use crate::diagnostics::inspect_project;
use crate::dynamic_sql::evaluate_dynamic_sql;
use crate::index::ProjectCache;
use crate::log_to_sql::convert_mybatis_logs;
use crate::method_name_sql::generate_sql_from_method_name;
use crate::model::{MyBatisFramework, SqlDialect};
use crate::parser_ddl::parse_ddl_tables;
use crate::runtime::{
    execute_database_sql, list_connected_sources, sync_connected_database_schemas,
};
use openidea_plugin::{Error, Invocation, Project, host};
use serde_json::{Value, json};

fn extract_sql_table_names(sql: &str) -> Vec<String> {
    let mut out = Vec::new();
    let tokens: Vec<&str> = sql
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '`'))
        .filter(|t| !t.is_empty())
        .collect();
    for pair in tokens.windows(2) {
        let kw = pair[0];
        if kw.eq_ignore_ascii_case("FROM")
            || kw.eq_ignore_ascii_case("JOIN")
            || kw.eq_ignore_ascii_case("INTO")
            || kw.eq_ignore_ascii_case("UPDATE")
        {
            let raw = pair[1].trim_matches('`');
            let table = raw.rsplit('.').next().unwrap_or(raw).trim_matches('`');
            if !table.is_empty() {
                out.push(table.to_ascii_lowercase());
            }
        }
    }
    out
}

fn resolve_mcp_project(root: &str, ctx: &Invocation) -> Option<Project> {
    if let Some(p) = ctx.project() {
        return Some(p);
    }
    host::projects()
        .ok()?
        .into_iter()
        .find(|p| p.root().ok().as_deref() == Some(root))
        .or_else(|| host::projects().ok().and_then(|l| l.into_iter().next()))
}

pub fn handle_mcp_call(
    cache: &mut ProjectCache,
    root: &str,
    tool: &str,
    arguments: &str,
    ctx: &Invocation,
) -> Result<String, Error> {
    let args: Value =
        serde_json::from_str(arguments).map_err(|e| Error::Invalid(e.to_string()))?;
    let proj_opt = resolve_mcp_project(root, ctx);

    if tool == "get_mybatis_context" && args["syncLiveDatabase"].as_bool().unwrap_or(false)
        && let Some(proj) = &proj_opt
    {
        let report = sync_connected_database_schemas(proj, None, None, None, 100)?;
        let model = cache.get_or_init(root);
        if !report.tables.is_empty() {
            for tbl in report.tables {
                model
                    .live_db_tables
                    .insert(tbl.name.to_ascii_lowercase(), tbl);
            }
            model.lookup_dirty = true;
        }
    }

    let model = cache.get_or_init(root);
    model.ensure_lookup();

    match tool {
        "get_mybatis_context" => {
            let mapper_filter = args["mapper"].as_str().map(|s| s.to_ascii_lowercase());
            let table_filter = args["table"].as_str().map(|s| s.to_ascii_lowercase());
            let entity_filter = args["entity"].as_str().map(|s| s.to_ascii_lowercase());
            let include_stmts = args["includeStatements"].as_bool().unwrap_or(true);

            let matched_mappers: Vec<_> = model
                .all_mappers()
                .into_iter()
                .filter(|m| {
                    mapper_filter.as_ref().is_none_or(|f| {
                        m.fqn.to_ascii_lowercase().contains(f)
                            || m.path.to_ascii_lowercase().contains(f)
                    })
                })
                .collect();

            let matched_xmls: Vec<_> = model
                .all_xmls()
                .into_iter()
                .filter(|x| {
                    mapper_filter.as_ref().is_none_or(|f| {
                        x.namespace.to_ascii_lowercase().contains(f)
                            || x.path.to_ascii_lowercase().contains(f)
                    })
                })
                .collect();

            let mut related_entity_keys: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            let mut related_table_keys: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            if mapper_filter.is_some() {
                for m in &matched_mappers {
                    if let Some(et) = &m.entity_type {
                        related_entity_keys.insert(et.to_ascii_lowercase());
                        related_entity_keys
                            .insert(crate::text_util::simple_name(et).to_ascii_lowercase());
                    }
                    for mm in &m.methods {
                        if !mm.unwrapped_return_type.is_empty() {
                            related_entity_keys
                                .insert(mm.unwrapped_return_type.to_ascii_lowercase());
                            related_entity_keys.insert(
                                crate::text_util::simple_name(&mm.unwrapped_return_type)
                                    .to_ascii_lowercase(),
                            );
                        }
                    }
                }
                for x in &matched_xmls {
                    for rm in &x.result_maps {
                        if !rm.type_name.is_empty() {
                            related_entity_keys.insert(rm.type_name.to_ascii_lowercase());
                            related_entity_keys.insert(
                                crate::text_util::simple_name(&rm.type_name).to_ascii_lowercase(),
                            );
                        }
                    }
                    for st in &x.statements {
                        if let Some(rt) = &st.result_type {
                            related_entity_keys.insert(rt.to_ascii_lowercase());
                            related_entity_keys
                                .insert(crate::text_util::simple_name(rt).to_ascii_lowercase());
                        }
                        if let Some(pt) = &st.parameter_type {
                            related_entity_keys.insert(pt.to_ascii_lowercase());
                            related_entity_keys
                                .insert(crate::text_util::simple_name(pt).to_ascii_lowercase());
                        }
                        for tbl in extract_sql_table_names(&st.raw_body) {
                            related_table_keys.insert(tbl);
                        }
                    }
                }
            }

            let matched_entities: Vec<_> = model
                .all_entities()
                .into_iter()
                .filter(|e| {
                    let fqn_l = e.fqn.to_ascii_lowercase();
                    let simple_l = e.simple_name.to_ascii_lowercase();
                    let tbl_l = e.table_name.to_ascii_lowercase();
                    let path_l = e.path.to_ascii_lowercase();

                    if let Some(ef) = &entity_filter {
                        return fqn_l.contains(ef) || simple_l.contains(ef) || path_l.contains(ef);
                    }
                    if let Some(tf) = &table_filter {
                        return tbl_l.contains(tf) || fqn_l.contains(tf);
                    }
                    if let Some(mf) = &mapper_filter {
                        return related_entity_keys.contains(&fqn_l)
                            || related_entity_keys.contains(&simple_l)
                            || related_table_keys.contains(&tbl_l)
                            || fqn_l.contains(mf)
                            || tbl_l.contains(mf);
                    }
                    true
                })
                .collect();

            if mapper_filter.is_some() {
                for e in &matched_entities {
                    related_table_keys.insert(e.table_name.to_ascii_lowercase());
                }
            }

            let mappers: Vec<Value> = matched_mappers
                .into_iter()
                .map(|m| {
                    json!({
                        "fqn": m.fqn,
                        "path": m.path,
                        "framework": m.framework.as_str(),
                        "entityType": m.entity_type,
                        "methods": m.methods.iter().map(|mm| json!({
                            "name": mm.name,
                            "returnType": mm.return_type,
                            "params": mm.params.iter().map(|p| json!({
                                "name": p.effective_mybatis_name(),
                                "javaType": p.java_type,
                                "hasParamAnnotation": p.param_annotation.is_some(),
                            })).collect::<Vec<_>>()
                        })).collect::<Vec<_>>()
                    })
                })
                .collect();

            let xmls: Vec<Value> = matched_xmls
                .into_iter()
                .map(|x| {
                    json!({
                        "namespace": x.namespace,
                        "path": x.path,
                        "resultMaps": x.result_maps.iter().map(|r| json!({
                            "id": r.id,
                            "type": r.type_name,
                            "entries": r.entries.len(),
                        })).collect::<Vec<_>>(),
                        "sqlFragments": x.sql_fragments.iter().map(|f| f.id.clone()).collect::<Vec<_>>(),
                        "statements": if include_stmts {
                            x.statements.iter().map(|s| json!({
                                "id": s.id,
                                "kind": s.kind.tag_name(),
                                "resultMap": s.result_map,
                                "resultType": s.result_type,
                                "params": s.params.iter().map(|p| p.raw.clone()).collect::<Vec<_>>()
                            })).collect::<Vec<_>>()
                        } else {
                            Vec::new()
                        }
                    })
                })
                .collect();

            let tables: Vec<Value> = model
                .all_tables()
                .into_iter()
                .filter(|t| {
                    let name_l = t.name.to_ascii_lowercase();
                    if let Some(tf) = &table_filter {
                        return name_l.contains(tf);
                    }
                    if let Some(mf) = &mapper_filter {
                        return related_table_keys.contains(&name_l) || name_l.contains(mf);
                    }
                    if entity_filter.is_some() {
                        return matched_entities
                            .iter()
                            .any(|e| e.table_name.eq_ignore_ascii_case(&t.name));
                    }
                    true
                })
                .map(|t| serde_json::to_value(t).unwrap_or(Value::Null))
                .collect();

            let entities: Vec<Value> = matched_entities
                .into_iter()
                .map(|e| {
                    json!({
                        "fqn": e.fqn,
                        "tableName": e.table_name,
                        "path": e.path,
                        "fields": e.fields.iter().map(|f| json!({
                            "name": f.name,
                            "column": f.column_name,
                            "javaType": f.java_type,
                            "isPk": f.is_pk,
                        })).collect::<Vec<_>>()
                    })
                })
                .collect();

            let connected_sources = proj_opt
                .as_ref()
                .and_then(|p| list_connected_sources(p).ok())
                .unwrap_or_default();

            Ok(json!({
                "root": root,
                "connectedSources": connected_sources,
                "mappers": mappers,
                "xmlMappers": xmls,
                "tables": tables,
                "entities": entities,
                "config": model.merged_config.sanitized(),
            })
            .to_string())
        }

        "validate_mybatis_mapper" => {
            let path_filter = args["path"].as_str();
            let sev_filter = args["severity"].as_str().unwrap_or("all");
            let mut items = inspect_project(model, path_filter);
            if sev_filter == "error" {
                items.retain(|i| i.severity == "error");
            } else if sev_filter == "warning" {
                items.retain(|i| i.severity == "error" || i.severity == "warning");
            }
            Ok(json!({
                "total": items.len(),
                "issues": items,
            })
            .to_string())
        }

        "run_mybatis_sql" => {
            let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
            if let Some(snippet) = args["xmlSnippet"].as_str() {
                let res = evaluate_dynamic_sql(snippet, &params, None, &model.all_xmls());
                return Ok(serde_json::to_string(&res).unwrap_or_default());
            }
            let ns = args["namespace"]
                .as_str()
                .ok_or_else(|| Error::Invalid("Provide `namespace` + `statementId` or `xmlSnippet`".into()))?;
            let stmt_id = args["statementId"]
                .as_str()
                .ok_or_else(|| Error::Invalid("Provide `statementId`".into()))?;
            let all_xmls = model.all_xmls();
            let xml = all_xmls
                .iter()
                .find(|x| x.namespace == ns || x.namespace.ends_with(&format!(".{ns}")))
                .ok_or_else(|| Error::NotFound(format!("XML namespace `{ns}` not found")))?;
            let stmt = xml
                .statements
                .iter()
                .find(|s| s.id == stmt_id)
                .ok_or_else(|| Error::NotFound(format!("Statement `{stmt_id}` not found in `{ns}`")))?;
            let res = evaluate_dynamic_sql(&stmt.raw_body, &params, Some(xml), &all_xmls);
            Ok(serde_json::to_string(&res).unwrap_or_default())
        }

        "generate_mybatis_code" => {
            let mode = args["mode"]
                .as_str()
                .ok_or_else(|| Error::Invalid("Missing `mode`".into()))?;
            let framework = MyBatisFramework::from_str_loose(
                args["framework"].as_str().unwrap_or("mybatis-plus"),
            );
            let dialect =
                SqlDialect::from_str_loose(args["dialect"].as_str().unwrap_or("mysql"));
            let pkg = args["packageName"].as_str().unwrap_or("com.example");

            match mode {
                "crud" => {
                    let tbl = if let Some(ddl) = args["ddl"].as_str() {
                        parse_ddl_tables(ddl, None, "mcp")
                            .into_iter()
                            .next()
                            .ok_or_else(|| Error::Invalid("Failed to parse CREATE TABLE DDL".into()))?
                    } else if let Some(tname) = args["table"].as_str() {
                        model
                            .resolve_table(tname)
                            .ok_or_else(|| Error::NotFound(format!("Table `{tname}` not found")))?
                    } else {
                        return Err(Error::Invalid("Provide `ddl` or `table` for crud mode".into()));
                    };
                    let custom_annotations: Vec<CustomAnnotationRule> = args
                        .get("customAnnotations")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    let cfg = CrudGenConfig {
                        framework,
                        dialect,
                        package_name: pkg.to_owned(),
                        generate_controller: true,
                        custom_annotations,
                        ..CrudGenConfig::default()
                    };
                    let artifacts = generate_crud(&tbl, &cfg);
                    Ok(json!({ "artifacts": artifacts }).to_string())
                }
                "method_sql" => {
                    let method_name = args["methodName"]
                        .as_str()
                        .ok_or_else(|| Error::Invalid("Missing `methodName`".into()))?;
                    let entity = args["entityName"]
                        .as_str()
                        .and_then(|n| model.resolve_entity(n));
                    let table = entity
                        .as_ref()
                        .and_then(|e| model.resolve_table(&e.table_name))
                        .or_else(|| args["table"].as_str().and_then(|t| model.resolve_table(t)));
                    let with_if = args["withIfTest"].as_bool().unwrap_or(true);
                    let out = generate_sql_from_method_name(
                        method_name,
                        entity.as_ref(),
                        table.as_ref(),
                        with_if,
                    )
                    .ok_or_else(|| Error::Invalid(format!("Could not parse method name `{method_name}`")))?;
                    Ok(serde_json::to_string(&out).unwrap_or_default())
                }
                "java_to_ddl" => {
                    let ename = args["entityName"]
                        .as_str()
                        .ok_or_else(|| Error::Invalid("Missing `entityName`".into()))?;
                    let entity = model
                        .resolve_entity(ename)
                        .ok_or_else(|| Error::NotFound(format!("Entity `{ename}` not found")))?;
                    let ddl = entity_to_ddl(&entity, dialect);
                    Ok(json!({ "ddl": ddl }).to_string())
                }
                "sql_to_mybatis" => {
                    let sql = args["sql"]
                        .as_str()
                        .ok_or_else(|| Error::Invalid("Missing `sql`".into()))?;
                    let tables = model.all_tables();
                    let artifacts = sql_to_mybatis(sql, pkg, "QueryResultVO", &tables);
                    Ok(json!({ "artifacts": artifacts }).to_string())
                }
                "testcase" => {
                    let mname = args["mapper"]
                        .as_str()
                        .ok_or_else(|| Error::Invalid("Missing `mapper`".into()))?;
                    let mapper = model
                        .all_mappers()
                        .into_iter()
                        .find(|m| m.fqn == mname || m.simple_name == mname)
                        .ok_or_else(|| Error::NotFound(format!("Mapper `{mname}` not found")))?;
                    let method = args["methodName"]
                        .as_str()
                        .and_then(|mn| mapper.methods.iter().find(|mm| mm.name == mn));
                    let code = generate_mapper_testcase(&mapper, method, true);
                    let shared_config_xml = generate_or_merge_shared_test_config(
                        None,
                        &mapper.fqn,
                        None,
                        &model.merged_config.without_password(),
                    );
                    Ok(json!({ "testCase": code, "sharedConfigXml": shared_config_xml }).to_string())
                }
                "mock_data" => {
                    let tbl = if let Some(ddl) = args["ddl"].as_str() {
                        parse_ddl_tables(ddl, None, "mcp")
                            .into_iter()
                            .next()
                            .ok_or_else(|| Error::Invalid("Invalid DDL".into()))?
                    } else if let Some(tname) = args["table"].as_str() {
                        model
                            .resolve_table(tname)
                            .ok_or_else(|| Error::NotFound(format!("Table `{tname}` not found")))?
                    } else {
                        return Err(Error::Invalid("Provide `ddl` or `table`".into()));
                    };
                    let rows = args["rowCount"].as_u64().unwrap_or(5) as usize;
                    let sql = generate_mock_inserts(&tbl, rows, dialect);
                    Ok(json!({ "sql": sql }).to_string())
                }
                "schema_diff" => {
                    let old_ddl = args["oldDdl"]
                        .as_str()
                        .or_else(|| args["old_ddl"].as_str())
                        .ok_or_else(|| Error::Invalid("Missing `oldDdl`".into()))?;
                    let new_ddl = args["newDdl"]
                        .as_str()
                        .or_else(|| args["new_ddl"].as_str())
                        .ok_or_else(|| Error::Invalid("Missing `newDdl`".into()))?;
                    let diff_sql = diff_ddl_schemas(old_ddl, new_ddl, dialect);
                    Ok(json!({ "diffSql": diff_sql }).to_string())
                }
                other => Err(Error::Invalid(format!("Unsupported mode `{other}`"))),
            }
        }

        "convert_mybatis_log" => {
            let log = args["log"]
                .as_str()
                .ok_or_else(|| Error::Invalid("Missing `log`".into()))?;
            let dialect =
                SqlDialect::from_str_loose(args["dialect"].as_str().unwrap_or("mysql"));
            let entries = convert_mybatis_logs(log, dialect);
            Ok(json!({ "entries": entries }).to_string())
        }

        "execute_mybatis_sql" => {
            let proj = proj_opt
                .ok_or_else(|| Error::Invalid("Open a trusted project first".into()))?;
            let executed_sql = if let Some(raw_sql) = args["sql"].as_str()
                && !raw_sql.trim().is_empty()
            {
                raw_sql.trim().to_owned()
            } else {
                let params = args.get("params").cloned().unwrap_or_else(|| json!({}));
                let all_xmls = model.all_xmls();
                let res = if let Some(snippet) = args["xmlSnippet"].as_str()
                    && !snippet.trim().is_empty()
                {
                    evaluate_dynamic_sql(snippet, &params, None, &all_xmls)
                } else {
                    let ns = args["namespace"].as_str().ok_or_else(|| {
                        Error::Invalid(
                            "Provide `sql`, `xmlSnippet`, or `namespace` + `statementId`".into(),
                        )
                    })?;
                    let stmt_id = args["statementId"]
                        .as_str()
                        .ok_or_else(|| Error::Invalid("Provide `statementId`".into()))?;
                    let xml = all_xmls
                        .iter()
                        .find(|x| x.namespace == ns || x.namespace.ends_with(&format!(".{ns}")))
                        .ok_or_else(|| Error::NotFound(format!("XML namespace `{ns}` not found")))?;
                    let stmt = xml
                        .statements
                        .iter()
                        .find(|s| s.id == stmt_id)
                        .ok_or_else(|| {
                            Error::NotFound(format!("Statement `{stmt_id}` not found in `{ns}`"))
                        })?;
                    evaluate_dynamic_sql(&stmt.raw_body, &params, Some(xml), &all_xmls)
                };
                res.executable_sql
            };

            let source_id = if let Some(sid) = args["sourceId"].as_str().filter(|s| !s.trim().is_empty()) {
                sid.trim().to_owned()
            } else {
                let sources = list_connected_sources(&proj)?;
                match sources.len() {
                    0 => {
                        return Err(Error::Invalid(
                            "No connected data source in OpenIDEA Database tool window.".into(),
                        ));
                    }
                    1 => sources[0].source_id.clone(),
                    _ => {
                        return Err(Error::Invalid(
                            "Multiple connected data sources active; pass `sourceId` explicitly."
                                .into(),
                        ));
                    }
                }
            };

            let max_rows = args["maxRows"].as_u64().map(|n| n as u32);
            let result = execute_database_sql(&proj, &source_id, &executed_sql, max_rows)?;
            Ok(json!({
                "sourceId": source_id,
                "executedSql": executed_sql,
                "columns": result.columns,
                "rows": result.rows,
                "affected": result.affected,
                "hasMore": result.has_more,
                "elapsedMs": result.elapsed_ms,
            })
            .to_string())
        }

        _ => Err(Error::NotFound(tool.to_owned())),
    }
}
