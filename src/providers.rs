use crate::codegen::{
    CrudGenConfig, entity_to_ddl, generate_crud, generate_mapper_testcase,
    generate_or_merge_shared_test_config, merge_incremental_xml, render_mapper_xml, sql_to_mybatis,
};
use crate::diagnostics::{
    WRAPPER_COLUMN_METHODS, extract_wrapper_var_bindings, infer_wrapper_entity_before,
    inspect_project, strip_index_brackets,
};
use crate::dynamic_sql::{
    OgnlBindingAnalysis, analyze_ognl_bound_identifiers, normalize_ognl_segment,
};
use crate::index::ProjectCache;
use crate::method_name_sql::{complete_method_name, generate_sql_from_method_name};
use crate::model::{
    DdlTable, EntityClass, MapperInterface, MyBatisProjectModel, SqlDialect, StatementKind,
    XmlMapper,
};
use crate::parser_java::{
    add_param_annotations_edit, annotation_to_xml_edit, insert_mapper_method_edit,
    insert_sql_annotation_edit,
};
use crate::parser_xml::{
    insert_result_map_entries_edit, insert_xml_statement_edit, scan_xml_fragment_body,
    wrap_cdata_comparison_edits, xml_to_annotation_sql,
};
use crate::text_util::{LineIndex, ident_word_at, position_contains, simple_name, snake_to_camel};
use openidea_plugin::file_actions::{FileAction, FileOperation};
use openidea_plugin::hover::Hover;
use openidea_plugin::hover_append::HoverDocumentation;
use openidea_plugin::inlay_hints::{InlayHint, InlayKind};
use openidea_plugin::language_features::{
    CodeLens, DocumentLink, DocumentSymbol, FoldRange, GutterAction, Highlight, Injection,
    Parameter, ParameterLabel, Signature, SignatureHelp,
};
use openidea_plugin::providers::{
    CodeAction, CompletionItem, CompletionKind, CompletionList, Document as ProviderDoc,
    InlineSuggestion, LineMarker, PrepareRename, ResolvableCompletionItem,
    ResolvableCompletionList,
};
use openidea_plugin::search::{SearchItem, SearchPage, SearchTarget};
use openidea_plugin::{Error, Location, PickItem, Position, Range, TextEdit, host};

/// Resolves completion list (API 1.16 `incomplete = true` for dynamic method names in Java/Kotlin,
/// plus MyBatis XML completions for #{}, ${}, OGNL, resultMap, refid, and DDL columns/tables).
pub fn provide_completion_list(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> CompletionList {
    let idx = LineIndex::new(&doc.text);
    let Some(offset) = idx.offset(&doc.text, at) else {
        return CompletionList::default();
    };

    if doc.language == "xml" {
        model.ensure_config();
        let items = provide_xml_completions(model, doc, &idx, offset, at);
        return CompletionList {
            items,
            incomplete: false,
        };
    }

    if doc.language == "java" || doc.language == "kotlin" {
        model.ensure_config();
        return provide_jvm_completions(model, doc, &idx, offset, at);
    }

    if doc.language == "yaml" || doc.language == "properties" {
        return CompletionList {
            items: provide_spring_config_completions(doc, &idx, offset),
            incomplete: false,
        };
    }

    CompletionList::default()
}

fn provide_jvm_completions(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    idx: &LineIndex,
    offset: usize,
    at: Position,
) -> CompletionList {
    let mut items = Vec::new();
    let mut incomplete = false;

    // Check if caret is inside a Mapper interface
    let mapper_opt = model.file_mappers(&doc.path).first().cloned();

    let line_start = doc.text[..offset].rfind('\n').map(|n| n + 1).unwrap_or(0);
    let before_caret = &doc.text[line_start..offset];

    // 0. Entity annotation completion: @TableName("..."), @Table(name="..."), @TableField("..."), @TableId("..."), @Column(name="...")
    if let Some(q_open) = before_caret.rfind('"')
        && !before_caret[q_open + 1..].contains('"')
    {
        let before_quote = before_caret[..q_open].trim_end();
        let typed_low = before_caret[q_open + 1..].trim_start().to_ascii_lowercase();
        let replace_range = idx.range(&doc.text, line_start + q_open + 1, offset);

        let is_table_ann = before_quote.ends_with("@TableName(")
            || before_quote.ends_with("@Table(name =")
            || before_quote.ends_with("@Table(name=")
            || before_quote.ends_with("@TableName(value =")
            || before_quote.ends_with("@TableName(value=");
        if is_table_ann {
            for (order, tbl) in model.all_tables().into_iter().enumerate() {
                if !typed_low.is_empty() && !tbl.name.to_ascii_lowercase().starts_with(&typed_low) {
                    continue;
                }
                let mut ci = CompletionItem::new(&tbl.name, CompletionKind::Struct);
                ci.insert_text = tbl.name.clone();
                ci.replace = Some(replace_range);
                ci.detail = Some(if tbl.comment.is_empty() {
                    format!("{} ({} cols) [{}]", tbl.dialect.as_str(), tbl.columns.len(), tbl.source)
                } else {
                    format!("{} — {} [{}]", tbl.comment, tbl.columns.len(), tbl.source)
                });
                ci.sort_text = Some(format!("0{order:03}"));
                items.push(ci);
            }
            if !items.is_empty() {
                return CompletionList {
                    items,
                    incomplete: false,
                };
            }
        }

        let is_col_ann = before_quote.ends_with("@TableField(")
            || before_quote.ends_with("@TableField(value =")
            || before_quote.ends_with("@TableField(value=")
            || before_quote.ends_with("@TableId(")
            || before_quote.ends_with("@TableId(value =")
            || before_quote.ends_with("@TableId(value=")
            || before_quote.ends_with("@Column(name =")
            || before_quote.ends_with("@Column(name=");
        if is_col_ann {
            let inferred_tbl_name = model
                .file_entities(&doc.path)
                .first()
                .map(|e| e.table_name.clone())
                .or_else(|| infer_table_name_from_entity_text(&doc.path, &doc.text));
            let tbl_opt = inferred_tbl_name
                .as_deref()
                .and_then(|n| model.resolve_table(n))
                .or_else(|| model.all_tables().into_iter().next());
            if let Some(tbl) = tbl_opt {
                for (order, col) in tbl.columns.iter().enumerate() {
                    if !typed_low.is_empty()
                        && !col.name.to_ascii_lowercase().starts_with(&typed_low)
                    {
                        continue;
                    }
                    let mut ci = CompletionItem::new(&col.name, CompletionKind::Field);
                    ci.insert_text = col.name.clone();
                    ci.replace = Some(replace_range);
                    let pk_badge = if col.is_pk { " [PK]" } else { "" };
                    ci.detail = Some(if col.comment.is_empty() {
                        format!("{}{pk_badge} ({})", col.sql_type, tbl.name)
                    } else {
                        format!("{}{pk_badge} — {} ({})", col.sql_type, col.comment, tbl.name)
                    });
                    ci.sort_text = Some(format!("0{order:03}"));
                    items.push(ci);
                }
                return CompletionList {
                    items,
                    incomplete: false,
                };
            }
        }
    }

    // 0a. QueryWrapper / UpdateWrapper string column completion: e.g. `.eq("user_`
    if let Some(q_open) = before_caret.rfind('"')
        && !before_caret[q_open + 1..].contains('"')
    {
        let before_quote = before_caret[..q_open].trim_end();
        if let Some(before_paren) = before_quote.strip_suffix('(') {
            let trimmed_m = before_paren.trim_end();
            if let Some(dot_rel) = trimmed_m.rfind('.') {
                let m_name = trimmed_m[dot_rel + 1..].trim();
                if WRAPPER_COLUMN_METHODS.contains(&m_name) {
                    let abs_dot = line_start + dot_rel;
                    let bindings = extract_wrapper_var_bindings(&doc.text);
                    let ent_opt = infer_wrapper_entity_before(&doc.text, abs_dot, &bindings)
                        .and_then(|en| model.resolve_entity(&en));
                    let tbl_opt = ent_opt
                        .as_ref()
                        .and_then(|e| model.resolve_table(&e.table_name))
                        .or_else(|| model.all_tables().into_iter().next());
                    if let Some(tbl) = tbl_opt {
                        let typed = before_caret[q_open + 1..].trim_start().to_ascii_lowercase();
                        let replace_range = idx.range(&doc.text, line_start + q_open + 1, offset);
                        for (order, col) in tbl.columns.iter().enumerate() {
                            if !typed.is_empty()
                                && !col.name.to_ascii_lowercase().starts_with(&typed)
                            {
                                continue;
                            }
                            let mut ci = CompletionItem::new(&col.name, CompletionKind::Field);
                            ci.insert_text = col.name.clone();
                            ci.replace = Some(replace_range);
                            ci.detail = Some(if col.comment.is_empty() {
                                format!("{} ({})", col.sql_type, tbl.name)
                            } else {
                                format!("{} — {} ({})", col.sql_type, col.comment, tbl.name)
                            });
                            ci.sort_text = Some(format!("0{order:03}"));
                            items.push(ci);
                        }
                        return CompletionList {
                            items,
                            incomplete: false,
                        };
                    }
                }
            }
        }
    }

    // 0b. Caller-site Mapper completion: e.g. `userMapper.findBy...` in Service/Controller/Test
    if mapper_opt.is_none()
        && let Some((recv, partial, part_start_abs)) = extract_member_call_at(before_caret, line_start)
        && let Some(type_name) = infer_local_or_field_type(&doc.text, recv)
        && let Some(target_mapper) = model.mappers_for_name(&type_name).into_iter().next().cloned()
    {
        let replace_range = idx.range(&doc.text, part_start_abs, offset);
        let partial_low = partial.to_ascii_lowercase();
        let mut existing_names = std::collections::BTreeSet::new();
        for (order, m) in target_mapper.methods.iter().enumerate() {
            existing_names.insert(m.name.clone());
            if !partial_low.is_empty() && !m.name.to_ascii_lowercase().starts_with(&partial_low) {
                continue;
            }
            let args_sig = m
                .params
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let mut it = CompletionItem::new(
                &format!("{}({args_sig})", m.name),
                CompletionKind::Method,
            );
            it.insert_text = format!("{}({})", m.name, if m.params.is_empty() { "" } else { "$0" });
            it.snippet = !m.params.is_empty();
            it.replace = Some(replace_range);
            it.detail = Some(format!(
                "Existing {} method -> {}",
                target_mapper.simple_name, m.return_type
            ));
            it.sort_text = Some(format!("0{order:03}"));
            items.push(it);
        }

        if !partial.is_empty() {
            let inferred_name = target_mapper
                .simple_name
                .trim_end_matches("Mapper")
                .trim_end_matches("Dao");
            let entity = target_mapper
                .entity_type
                .as_deref()
                .and_then(|et| model.resolve_entity(et))
                .or_else(|| model.resolve_entity(inferred_name));
            let table = entity
                .as_ref()
                .and_then(|e| model.resolve_table(&e.table_name))
                .or_else(|| model.all_tables().into_iter().next());
            let dynamic = complete_method_name(partial, entity.as_ref(), table.as_ref());
            for (order, (label, _sig, detail)) in dynamic.into_iter().enumerate() {
                if existing_names.contains(&label) {
                    continue;
                }
                let mut it = CompletionItem::new(&label, CompletionKind::Method);
                it.insert_text = format!("{label}($0)");
                it.snippet = true;
                it.replace = Some(replace_range);
                it.detail = Some(format!(
                    "Generate in {} -> {}",
                    target_mapper.simple_name, detail
                ));
                it.sort_text = Some(format!("1{order:03}"));
                items.push(it);
            }
        }
        return CompletionList {
            items,
            incomplete: !partial.is_empty(),
        };
    }

    // Check `<methodStem>.sql` postfix shortcut inside Mapper interface (Java / Kotlin)
    if let Some(m) = &mapper_opt {
        let entity = m
            .entity_type
            .as_deref()
            .and_then(|et| model.resolve_entity(et));
        let table = entity
            .as_ref()
            .and_then(|e| model.resolve_table(&e.table_name))
            .or_else(|| model.all_tables().into_iter().next());
        let tail = before_caret
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '{' | ';' | ',' | '<' | '>'))
            .last()
            .unwrap_or("");
        if let Some((stem, sub)) = tail.split_once('.')
            && !stem.is_empty()
            && "sql".starts_with(sub)
            && let Some(out) = generate_sql_from_method_name(stem, entity.as_ref(), table.as_ref(), true)
        {
            let stem_start = offset - tail.len();
            let replace_range = idx.range(&doc.text, stem_start, offset);
            let mut it = CompletionItem::new(&format!("{stem}.sql"), CompletionKind::Snippet);
            it.insert_text = if doc.language == "kotlin" {
                out.kotlin_signature.clone()
            } else {
                out.java_signature.clone()
            };
            it.replace = Some(replace_range);
            it.detail = Some(format!("Postfix .sql -> {} method + XML", out.method_name));
            it.documentation = Some(out.xml_statement);
            it.sort_text = Some("000".into());
            items.push(it);
            return CompletionList {
                items,
                incomplete: false,
            };
        }
    }

    if let Some((word_start, word_end, word)) = ident_word_at(&doc.text, offset) {
        let entity = mapper_opt
            .as_ref()
            .and_then(|m| m.entity_type.as_deref())
            .and_then(|et| model.resolve_entity(et));
        let table = entity
            .as_ref()
            .and_then(|e| model.resolve_table(&e.table_name))
            .or_else(|| model.all_tables().into_iter().next());

        let dynamic = complete_method_name(word, entity.as_ref(), table.as_ref());
        if !dynamic.is_empty() {
            incomplete = true;
            let replace_range = idx.range(&doc.text, word_start, word_end);
            for (order, (label, insert_text, detail)) in dynamic.into_iter().enumerate() {
                let mut item = CompletionItem::new(&label, CompletionKind::Method);
                item.insert_text = insert_text;
                item.detail = Some(detail);
                item.replace = Some(replace_range);
                item.sort_text = Some(format!("{order:03}"));
                items.push(item);
            }
        }
    }

    // Also offer @Param / @Select snippets inside Mapper files
    if mapper_opt.is_some() && items.is_empty() {
        let line_start = doc.text[..offset].rfind('\n').map(|n| n + 1).unwrap_or(0);
        let prefix = doc.text[line_start..offset].trim();
        if prefix.starts_with('@') {
            for (lbl, ins, doc_s) in [
                ("@Param(\"\")", "@Param(\"${1:name}\") $0", "MyBatis parameter binding name"),
                ("@Select(\"\")", "@Select(\"SELECT * FROM ${1:table} WHERE ${2:id} = #{${3:id}}\")$0", "MyBatis @Select SQL"),
                ("@Insert(\"\")", "@Insert(\"INSERT INTO ${1:table} (${2:col}) VALUES (#{${3:val}})\")$0", "MyBatis @Insert SQL"),
                ("@Update(\"\")", "@Update(\"UPDATE ${1:table} SET ${2:col} = #{${3:val}} WHERE id = #{id}\")$0", "MyBatis @Update SQL"),
                ("@Delete(\"\")", "@Delete(\"DELETE FROM ${1:table} WHERE id = #{id}\")$0", "MyBatis @Delete SQL"),
                ("@ResultMap(\"\")", "@ResultMap(\"${1:BaseResultMap}\")$0", "Bind method to XML resultMap"),
            ] {
                let mut it = CompletionItem::new(lbl, CompletionKind::Snippet);
                it.insert_text = ins.into();
                it.snippet = true;
                it.detail = Some(doc_s.into());
                items.push(it);
            }
        }
        let _ = at;
    }

    CompletionList {
        items,
        incomplete,
    }
}

fn provide_xml_completions(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    _idx: &LineIndex,
    offset: usize,
    at: Position,
) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let xml = model.file_xml(&doc.path).cloned();
    let ns = xml.as_ref().map(|x| x.namespace.as_str()).unwrap_or("");
    let mapper = if ns.is_empty() {
        None
    } else {
        model.mappers_for_fqn(ns).into_iter().next().cloned()
    };

    let line_start = doc.text[..offset].rfind('\n').map(|n| n + 1).unwrap_or(0);
    let before_caret = &doc.text[line_start..offset];

    // 1. Inside #{...} or ${...}
    if let Some(open_idx) = before_caret.rfind("#{").or_else(|| before_caret.rfind("${"))
        && !before_caret[open_idx..].contains('}')
    {
        let typed_param = before_caret[open_idx + 2..].trim_start();
        let stmt = xml
            .as_ref()
            .and_then(|x| x.statements.iter().find(|s| position_contains(s.full_range, at)));
        let method_opt = mapper
            .as_ref()
            .and_then(|m| stmt.and_then(|st| m.methods.iter().find(|mm| mm.name == st.id)));
        let standalone_ent = stmt
            .and_then(|st| st.parameter_type.as_deref())
            .and_then(|pt| model.resolve_entity(simple_name(pt)));

        if let Some((path_prefix, _partial)) = typed_param.rsplit_once('.') {
            let segs: Vec<&str> = path_prefix.split('.').collect();
            if let Some(ChainTarget::Entity(ent)) = resolve_chain_target(
                model,
                method_opt,
                standalone_ent.as_ref(),
                &segs,
            ) {
                for f in model.all_entity_fields(&ent) {
                    let mut fi = CompletionItem::new(&f.name, CompletionKind::Field);
                    fi.detail = Some(format!("{} -> {}", f.java_type, f.column_name));
                    items.push(fi);
                }
                return items;
            }
        }

        if let Some(method) = method_opt {
            for p in &method.params {
                let pname = p.effective_mybatis_name();
                let mut it = CompletionItem::new(pname, CompletionKind::Variable);
                it.detail = Some(format!("Param `{}`", p.java_type));
                items.push(it);
                if let Some(ent) = model.resolve_entity(simple_name(&p.java_type)) {
                    for f in model.all_entity_fields(&ent) {
                        let label = if method.params.len() == 1 && p.param_annotation.is_none() {
                            f.name.clone()
                        } else {
                            format!("{pname}.{}", f.name)
                        };
                        let mut fi = CompletionItem::new(&label, CompletionKind::Field);
                        fi.detail = Some(format!("{} -> {}", f.java_type, f.column_name));
                        items.push(fi);
                    }
                }
            }
        } else if let Some(ent) = &standalone_ent {
            for f in model.all_entity_fields(ent) {
                let mut fi = CompletionItem::new(&f.name, CompletionKind::Field);
                fi.detail = Some(format!("parameterType {} -> {}", ent.simple_name, f.column_name));
                items.push(fi);
            }
        }

        if let Some(st) = stmt {
            for pr in &st.params {
                for fv in &pr.in_foreach_vars {
                    let mut fi = CompletionItem::new(fv, CompletionKind::Variable);
                    fi.detail = Some("<foreach> item var".into());
                    items.push(fi);
                }
                for bv in &pr.in_bind_vars {
                    let mut fi = CompletionItem::new(bv, CompletionKind::Variable);
                    fi.detail = Some("<bind> variable".into());
                    items.push(fi);
                }
            }
        }

        for opt in [
            "jdbcType=VARCHAR",
            "jdbcType=BIGINT",
            "jdbcType=INTEGER",
            "jdbcType=DECIMAL",
            "jdbcType=TIMESTAMP",
            "typeHandler=org.apache.ibatis.type.EnumTypeHandler",
            "typeHandler=org.apache.ibatis.type.EnumOrdinalTypeHandler",
            "typeHandler=com.baomidou.mybatisplus.extension.handlers.JacksonTypeHandler",
        ] {
            let mut it = CompletionItem::new(opt, CompletionKind::Property);
            it.detail = Some("MyBatis parameter option".into());
            items.push(it);
        }
        return items;
    }

    // 1c. Inside typeHandler="..." attribute
    if let Some(th_idx) = before_caret.rfind("typeHandler=\"")
        && !before_caret[th_idx + "typeHandler=\"".len()..].contains('"')
    {
        for (fqn, desc) in [
            ("com.baomidou.mybatisplus.extension.handlers.JacksonTypeHandler", "MyBatis-Plus Jackson JSON TypeHandler"),
            ("com.baomidou.mybatisplus.extension.handlers.FastjsonTypeHandler", "MyBatis-Plus Fastjson TypeHandler"),
            ("com.baomidou.mybatisplus.extension.handlers.GsonTypeHandler", "MyBatis-Plus Gson TypeHandler"),
            ("org.apache.ibatis.type.EnumTypeHandler", "MyBatis Enum Name TypeHandler"),
            ("org.apache.ibatis.type.EnumOrdinalTypeHandler", "MyBatis Enum Ordinal TypeHandler"),
            ("org.apache.ibatis.type.LocalDateTimeTypeHandler", "MyBatis LocalDateTime TypeHandler"),
            ("org.apache.ibatis.type.LocalDateTypeHandler", "MyBatis LocalDate TypeHandler"),
            ("org.apache.ibatis.type.BlobTypeHandler", "MyBatis BLOB TypeHandler"),
            ("org.apache.ibatis.type.ClobTypeHandler", "MyBatis CLOB TypeHandler"),
        ] {
            let mut it = CompletionItem::new(fqn, CompletionKind::Class);
            it.detail = Some(desc.into());
            items.push(it);
        }
        for ent in model.all_entities() {
            if ent.simple_name.ends_with("TypeHandler") {
                let mut it = CompletionItem::new(&ent.fqn, CompletionKind::Class);
                it.detail = Some("Project TypeHandler".into());
                items.push(it);
            }
        }
        return items;
    }

    // 1d. Inside resultType="..." / parameterType="..." / ofType="..." / javaType="..."
    if ["resultType=\"", "parameterType=\"", "ofType=\"", "javaType=\""]
        .iter()
        .any(|attr| {
            before_caret
                .rfind(attr)
                .is_some_and(|idx_a| !before_caret[idx_a + attr.len()..].contains('"'))
        })
    {
        for ent in model.all_entities() {
            let mut it = CompletionItem::new(&ent.fqn, CompletionKind::Class);
            it.detail = Some(format!("Entity (table `{}`)", ent.table_name));
            items.push(it);
            if let Some(alias) = &ent.type_alias {
                let mut ai = CompletionItem::new(alias, CompletionKind::Class);
                ai.detail = Some(format!("@Alias -> {}", ent.fqn));
                items.push(ai);
            }
        }
        for (alias, target) in &model.merged_config.type_aliases {
            let mut ai = CompletionItem::new(alias, CompletionKind::Class);
            ai.detail = Some(format!("TypeAlias -> {target}"));
            items.push(ai);
        }
        for builtin in [
            "string", "long", "int", "integer", "boolean", "decimal", "date", "map", "hashmap",
        ] {
            let mut bi = CompletionItem::new(builtin, CompletionKind::Keyword);
            bi.detail = Some("MyBatis built-in TypeAlias".into());
            items.push(bi);
        }
        return items;
    }

    // 1b. Inside keyProperty="..."
    if let Some(kp_idx) = before_caret.rfind("keyProperty=\"")
        && !before_caret[kp_idx + "keyProperty=\"".len()..].contains('"')
    {
        let stmt = xml
            .as_ref()
            .and_then(|x| x.statements.iter().find(|s| position_contains(s.full_range, at)));
        let method = mapper.as_ref().and_then(|m| {
            stmt.and_then(|st| m.methods.iter().find(|mm| mm.name == st.id))
        });
        let target_ent = stmt
            .and_then(|st| st.parameter_type.as_deref())
            .and_then(|pt| model.resolve_entity(simple_name(pt)))
            .or_else(|| {
                method.and_then(|mm| {
                    mm.params
                        .first()
                        .and_then(|p| model.resolve_entity(simple_name(&p.java_type)))
                })
            })
            .or_else(|| {
                mapper
                    .as_ref()
                    .and_then(|m| m.entity_type.as_deref())
                    .and_then(|et| model.resolve_entity(simple_name(et)))
            });
        if let Some(ent) = target_ent {
            for f in model.all_entity_fields(&ent) {
                let mut it = CompletionItem::new(&f.name, CompletionKind::Field);
                it.detail = Some(format!("keyProperty -> {} ({})", f.column_name, f.java_type));
                items.push(it);
            }
        }
        return items;
    }

    // 2. Inside refid="..."
    if before_caret.contains("refid=\"") && !before_caret.ends_with('"') {
        if let Some(x) = &xml {
            for frag in &x.sql_fragments {
                let mut it = CompletionItem::new(&frag.id, CompletionKind::Reference);
                it.detail = Some("<sql> fragment in current XML".into());
                items.push(it);
            }
        }
        return items;
    }

    // 3. Inside resultMap="..."
    if before_caret.contains("resultMap=\"") && !before_caret.ends_with('"') {
        if let Some(x) = &xml {
            for rm in &x.result_maps {
                let mut it = CompletionItem::new(&rm.id, CompletionKind::Class);
                it.detail = Some(format!("type={}", rm.type_name));
                items.push(it);
            }
        }
        return items;
    }

    // 4. Inside test="..." OGNL expression
    if let Some(test_idx) = before_caret.rfind("test=\"")
        && !before_caret[test_idx + "test=\"".len()..].contains('"')
    {
        let ognl_typed = &before_caret[test_idx + "test=\"".len()..];
        let token_tail = ognl_typed
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | '!' | '&' | '|'))
            .last()
            .unwrap_or("");
        let stmt = xml
            .as_ref()
            .and_then(|x| x.statements.iter().find(|s| position_contains(s.full_range, at)));
        let method_opt = mapper
            .as_ref()
            .and_then(|m| stmt.and_then(|st| m.methods.iter().find(|mm| mm.name == st.id)));
        let standalone_ent = stmt
            .and_then(|st| st.parameter_type.as_deref())
            .and_then(|pt| model.resolve_entity(simple_name(pt)));

        // Dotted OGNL property/getter completion e.g. test="user.getDept().
        if let Some((path_prefix, _)) = token_tail.rsplit_once('.') {
            let segs: Vec<&str> = path_prefix.split('.').collect();
            match resolve_chain_target(model, method_opt, standalone_ent.as_ref(), &segs) {
                Some(ChainTarget::Entity(cur_ent)) => {
                    for f in model.all_entity_fields(&cur_ent) {
                        let mut fi = CompletionItem::new(&f.name, CompletionKind::Field);
                        fi.detail = Some(format!("OGNL field ({})", f.java_type));
                        items.push(fi);
                        let mut chars = f.name.chars();
                        if let Some(first) = chars.next() {
                            let getter = format!("get{}{}()", first.to_ascii_uppercase(), chars.as_str());
                            let mut gi = CompletionItem::new(&getter, CompletionKind::Method);
                            gi.detail = Some(format!("OGNL getter -> {}", f.java_type));
                            items.push(gi);
                        }
                    }
                    return items;
                }
                Some(ChainTarget::LeafType(jty)) => {
                    let s = simple_name(&jty);
                    if s == "String" {
                        for mname in ["trim()", "isEmpty()", "isBlank()", "length()", "equals('')", "startsWith('')"] {
                            let mut mi = CompletionItem::new(mname, CompletionKind::Method);
                            mi.detail = Some("String OGNL method".into());
                            items.push(mi);
                        }
                    } else if s.starts_with("List") || s.starts_with("Set") || s.starts_with("Collection") {
                        for mname in ["size()", "isEmpty()"] {
                            let mut mi = CompletionItem::new(mname, CompletionKind::Method);
                            mi.detail = Some("Collection OGNL method".into());
                            items.push(mi);
                        }
                    }
                    return items;
                }
                None => {}
            }
        }

        if let Some(method) = method_opt {
            for p in &method.params {
                let pname = p.effective_mybatis_name();
                let mut it = CompletionItem::new(&format!("{pname} != null"), CompletionKind::Snippet);
                it.detail = Some(format!("OGNL null check ({})", p.java_type));
                items.push(it);
                if simple_name(&p.java_type) == "String" {
                    let mut s2 = CompletionItem::new(
                        &format!("{pname} != null and {pname} != ''"),
                        CompletionKind::Snippet,
                    );
                    s2.detail = Some("OGNL non-empty String check".into());
                    items.push(s2);
                }
                if let Some(ent) = model.resolve_entity(simple_name(&p.java_type)) {
                    for f in model.all_entity_fields(&ent) {
                        let expr = if method.params.len() == 1 && p.param_annotation.is_none() {
                            format!("{} != null", f.name)
                        } else {
                            format!("{pname}.{} != null", f.name)
                        };
                        let mut fi = CompletionItem::new(&expr, CompletionKind::Field);
                        fi.detail = Some(format!("OGNL field check ({})", f.java_type));
                        items.push(fi);
                    }
                }
            }
        } else if let Some(ent) = &standalone_ent {
            for f in model.all_entity_fields(ent) {
                let expr = if simple_name(&f.java_type) == "String" {
                    format!("{n} != null and {n} != ''", n = f.name)
                } else {
                    format!("{} != null", f.name)
                };
                let mut fi = CompletionItem::new(&expr, CompletionKind::Field);
                fi.detail = Some(format!("parameterType {} OGNL field", ent.simple_name));
                items.push(fi);
            }
        }
        return items;
    }

    // 5. Inside <resultMap> property="..." or column="..."
    if let Some(x) = &xml
        && let Some(rm) = x.result_maps.iter().find(|r| position_contains(r.full_range, at))
        && let Some(ent) = model.resolve_entity(&rm.type_name)
    {
        if before_caret.contains("property=\"") {
            for f in model.all_entity_fields(&ent) {
                let mut it = CompletionItem::new(&f.name, CompletionKind::Field);
                it.detail = Some(format!("{} -> {}", f.java_type, f.column_name));
                items.push(it);
            }
            return items;
        }
        if before_caret.contains("column=\"")
            && let Some(tbl) = model.resolve_table(&ent.table_name)
        {
            for c in &tbl.columns {
                let mut it = CompletionItem::new(&c.name, CompletionKind::Field);
                it.detail = Some(format!("{} {}", c.sql_type, c.comment));
                items.push(it);
            }
            return items;
        }
    }

    // 5b. SQL table-alias completion (`SELECT u. FROM sys_user u ...`)
    if let Some(x) = &xml
        && let Some(st) = x.statements.iter().find(|s| position_contains(s.full_range, at))
    {
        let alias_tail = before_caret
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | '=' | '<' | '>'))
            .last()
            .unwrap_or("");
        if let Some((alias, _partial)) = alias_tail.rsplit_once('.')
            && !alias.is_empty()
        {
            let aliases = parse_sql_table_aliases(&st.raw_body);
            if let Some(tbl_name) = aliases.get(&alias.to_ascii_lowercase())
                && let Some(tbl) = model.resolve_table(tbl_name)
            {
                for col in &tbl.columns {
                    let mut ci = CompletionItem::new(&col.name, CompletionKind::Field);
                    ci.detail = Some(format!("{alias}.{} -> {}.{} ({})", col.name, tbl.name, col.name, col.sql_type));
                    items.push(ci);
                }
                return items;
            }
        }
    }

    // 6. General DDL table & column completions inside SQL bodies
    for tbl in model.all_tables() {
        let mut ti = CompletionItem::new(&tbl.name, CompletionKind::Struct);
        ti.detail = Some(format!("Table ({} cols) {}", tbl.columns.len(), tbl.comment));
        items.push(ti);
        for col in &tbl.columns {
            let mut ci = CompletionItem::new(&col.name, CompletionKind::Field);
            ci.detail = Some(format!("{}.{} ({})", tbl.name, col.name, col.sql_type));
            items.push(ci);
        }
    }

    items
}

pub fn provide_definition(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> Vec<Location> {
    let mut locs = Vec::new();
    if doc.language == "java" || doc.language == "kotlin" {
        for mapper in model.file_mappers(&doc.path) {
            for method in &mapper.methods {
                if position_contains(method.name_range, at) {
                    for xml in model.xmls_for_namespace(&mapper.fqn) {
                        if let Some(st) = xml.statements.iter().find(|s| s.id == method.name) {
                            locs.push(Location {
                                path: xml.path.clone(),
                                range: st.id_range,
                            });
                        }
                    }
                }
            }
        }
    } else if doc.language == "xml" {
        if let Some(xml) = model.file_xml(&doc.path) {
            for stmt in &xml.statements {
                if position_contains(stmt.id_range, at) {
                    for mapper in model.mappers_for_fqn(&xml.namespace) {
                        if let Some(m) = mapper.methods.iter().find(|mm| mm.name == stmt.id) {
                            locs.push(Location {
                                path: mapper.path.clone(),
                                range: m.name_range,
                            });
                        }
                    }
                }
                for inc in &stmt.includes {
                    if position_contains(inc.range, at)
                        && let Some(frag) = xml.sql_fragments.iter().find(|f| f.id == inc.refid)
                    {
                        locs.push(Location {
                            path: xml.path.clone(),
                            range: frag.id_range,
                        });
                    }
                }
                if let Some(rm_range) = stmt.result_map_range
                    && position_contains(rm_range, at)
                    && let Some(rm_id) = &stmt.result_map
                    && let Some(rm) = xml.result_maps.iter().find(|r| r.id == *rm_id)
                {
                    locs.push(Location {
                        path: xml.path.clone(),
                        range: rm.id_range,
                    });
                }
            }
        }
    }
    locs
}

pub fn provide_line_markers(model: &mut MyBatisProjectModel, doc: &ProviderDoc) -> Vec<LineMarker> {
    let mut markers = Vec::new();

    if doc.language == "java" || doc.language == "kotlin" {
        for mapper in model.file_mappers(&doc.path) {
            if let Some(xml) = model.xmls_for_namespace(&mapper.fqn).into_iter().next() {
                markers.push(LineMarker {
                    line: mapper.line,
                    icon: Some("icons/marker_to_xml.svg".into()),
                    tooltip: format!("Jump to XML mapper {}", xml.path),
                    target: Some(Location {
                        path: xml.path.clone(),
                        range: xml.namespace_range,
                    }),
                });
                for method in &mapper.methods {
                    if let Some(st) = xml.statements.iter().find(|s| s.id == method.name) {
                        markers.push(LineMarker {
                            line: method.line,
                            icon: Some("icons/marker_to_xml.svg".into()),
                            tooltip: format!("Jump to <{} id=\"{}\">", st.kind.tag_name(), st.id),
                            target: Some(Location {
                                path: xml.path.clone(),
                                range: st.id_range,
                            }),
                        });
                    }
                }
            }
        }
    } else if doc.language == "xml" {
        if let Some(xml) = model.file_xml(&doc.path) {
            if let Some(mapper) = model.mappers_for_fqn(&xml.namespace).into_iter().next() {
                markers.push(LineMarker {
                    line: xml.namespace_range.start.line,
                    icon: Some("icons/marker_to_java.svg".into()),
                    tooltip: format!("Jump to Mapper {}", mapper.simple_name),
                    target: Some(Location {
                        path: mapper.path.clone(),
                        range: mapper.name_range,
                    }),
                });
                for stmt in &xml.statements {
                    if let Some(method) = mapper.methods.iter().find(|m| m.name == stmt.id) {
                        markers.push(LineMarker {
                            line: stmt.line,
                            icon: Some("icons/marker_to_java.svg".into()),
                            tooltip: format!("Jump to {}.{}()", mapper.simple_name, method.name),
                            target: Some(Location {
                                path: mapper.path.clone(),
                                range: method.name_range,
                            }),
                        });
                    }
                }
            }
        }
    }
    markers
}

pub fn provide_gutter_actions(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
) -> Vec<GutterAction> {
    let mut actions = Vec::new();
    if doc.language == "xml"
        && let Some(xml) = model.file_xml(&doc.path)
    {
        for stmt in &xml.statements {
            actions.push(GutterAction {
                line: stmt.line,
                icon: Some("icons/marker_sql.svg".into()),
                tooltip: format!("Evaluate dynamic SQL for `{}`", stmt.id),
                command: "evaluate-statement-at-caret".into(),
                argument: Some(format!("{}#{}", xml.namespace, stmt.id)),
            });
        }
    }
    actions
}

pub fn provide_hover(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> Option<Hover> {
    if doc.language == "java" || doc.language == "kotlin" {
        let mappers = model.file_mappers(&doc.path).to_vec();
        for mapper in &mappers {
            for method in &mapper.methods {
                if position_contains(method.name_range, at) {
                    if let Some(xml) = model.xmls_for_namespace(&mapper.fqn).into_iter().next()
                        && let Some(stmt) = xml.statements.iter().find(|s| s.id == method.name)
                    {
                        return Some(
                            Hover::new(format!(
                                "**MyBatis `<{}>` `{}`**\n\n```xml\n{}\n```",
                                stmt.kind.tag_name(),
                                stmt.id,
                                stmt.raw_body.trim()
                            ))
                            .range(method.name_range),
                        );
                    }
                    let entity = mapper
                        .entity_type
                        .as_deref()
                        .and_then(|et| model.resolve_entity(et));
                    let table = entity
                        .as_ref()
                        .and_then(|e| model.resolve_table(&e.table_name));
                    if let Some(generated) = generate_sql_from_method_name(
                        &method.name,
                        entity.as_ref(),
                        table.as_ref(),
                        true,
                    ) {
                        return Some(
                            Hover::new(format!(
                                "**MyBatisCodeHelperPro Method-Name SQL Preview**\n\n```xml\n{}\n```",
                                generated.xml_statement.trim()
                            ))
                            .range(method.name_range),
                        );
                    }
                }
            }
        }
    } else if doc.language == "xml" {
        if let Some(xml) = model.file_xml(&doc.path) {
            for stmt in &xml.statements {
                for inc in &stmt.includes {
                    if position_contains(inc.range, at)
                        && let Some(frag) = xml.sql_fragments.iter().find(|f| f.id == inc.refid)
                    {
                        return Some(
                            Hover::new(format!(
                                "**`<sql id=\"{}\">`**\n\n```sql\n{}\n```",
                                frag.id, frag.body
                            ))
                            .range(inc.range),
                        );
                    }
                }
                for param in &stmt.params {
                    if position_contains(param.range, at) {
                        let kind = if param.is_dollar {
                            "${...} string interpolation (unsafe for user input)"
                        } else {
                            "#{...} prepared statement parameter"
                        };
                        return Some(
                            Hover::new(format!(
                                "**MyBatis Parameter `{}`**\n\n- Binding: `{}`\n- Mode: {kind}",
                                param.root_name, param.raw
                            ))
                            .range(param.range),
                        );
                    }
                }
            }
        }
    }
    None
}

pub fn provide_inlay_hints(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    range: Range,
) -> Vec<InlayHint> {
    if !host::setting_bool("inlayHintsEnabled").unwrap_or(true) {
        return Vec::new();
    }
    let mut hints = Vec::new();

    if doc.language == "java" || doc.language == "kotlin" {
        for mapper in model.file_mappers(&doc.path) {
            let xml_opt = model.xmls_for_namespace(&mapper.fqn).into_iter().next();
            for method in &mapper.methods {
                if method.line < range.start.line || method.line > range.end.line {
                    continue;
                }
                if let Some(xml) = xml_opt
                    && let Some(st) = xml.statements.iter().find(|s| s.id == method.name)
                {
                    hints.push(
                        InlayHint::new(
                            method.name_range.end,
                            format!(" -> XML <{}>", st.kind.tag_name()),
                        )
                        .kind(InlayKind::Other)
                        .padding_left()
                        .tooltip(&xml.path),
                    );
                }
            }
        }
    } else if doc.language == "xml" {
        if let Some(xml) = model.file_xml(&doc.path) {
            let mapper_opt = model.mappers_for_fqn(&xml.namespace).into_iter().next();
            for stmt in &xml.statements {
                if stmt.line < range.start.line || stmt.line > range.end.line {
                    continue;
                }
                if let Some(mapper) = mapper_opt
                    && let Some(method) = mapper.methods.iter().find(|m| m.name == stmt.id)
                {
                    for param in &stmt.params {
                        if let Some(mp) = method
                            .params
                            .iter()
                            .find(|p| p.effective_mybatis_name() == param.root_name)
                        {
                            hints.push(
                                InlayHint::new(
                                    param.range.end,
                                    format!(": {}", simple_name(&mp.java_type)),
                                )
                                .kind(InlayKind::Type)
                                .padding_left(),
                            );
                        }
                    }
                }
            }
        }
    }

    hints
}

pub fn provide_injections(model: &mut MyBatisProjectModel, doc: &ProviderDoc) -> Vec<Injection> {
    let mut out = Vec::new();
    if doc.language == "xml" {
        if let Some(xml) = model.file_xml(&doc.path) {
            for stmt in &xml.statements {
                for r in &stmt.sql_text_ranges {
                    out.push(Injection {
                        range: *r,
                        language: "sql".into(),
                    });
                }
            }
        }
    } else if doc.language == "java" || doc.language == "kotlin" {
        for mapper in model.file_mappers(&doc.path) {
            for method in &mapper.methods {
                if let Some(ann) = &method.sql_annotation {
                    for r in &ann.sql_literal_ranges {
                        out.push(Injection {
                            range: *r,
                            language: "sql".into(),
                        });
                    }
                }
            }
        }
    }
    out
}

pub fn provide_document_links(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
) -> Vec<DocumentLink> {
    model.ensure_config();
    let mut links = Vec::new();
    if doc.language == "xml" {
        if let Some(xml) = model.file_xml(&doc.path)
            && let Some(mapper) = model.mappers_for_fqn(&xml.namespace).into_iter().next()
        {
            links.push(DocumentLink {
                range: xml.namespace_range,
                target: mapper.path.clone(),
            });
        }
        if doc.text.contains("<configuration") {
            let idx = LineIndex::new(&doc.text);
            // Link <mapper resource="mapper/UserMapper.xml"/> and <typeAlias ... type="..."/>
            let mut pos = 0usize;
            while let Some(rel) = doc.text[pos..].find("resource=\"") {
                let val_start = pos + rel + "resource=\"".len();
                if let Some(end_rel) = doc.text[val_start..].find('"') {
                    let res = &doc.text[val_start..val_start + end_rel];
                    let slash_res = format!("/{res}");
                    if let Some(target_xml) = model
                        .files
                        .values()
                        .filter_map(|f| f.xml_mapper.as_ref())
                        .find(|x| x.path.ends_with(res) || x.path.ends_with(&slash_res))
                    {
                        links.push(DocumentLink {
                            range: idx.range(&doc.text, val_start, val_start + end_rel),
                            target: target_xml.path.clone(),
                        });
                    }
                    pos = val_start + end_rel + 1;
                } else {
                    break;
                }
            }
            pos = 0;
            while let Some(rel) = doc.text[pos..].find("type=\"") {
                let val_start = pos + rel + "type=\"".len();
                if let Some(end_rel) = doc.text[val_start..].find('"') {
                    let ty = &doc.text[val_start..val_start + end_rel];
                    if let Some(ent) = model.resolve_entity_ref(ty) {
                        links.push(DocumentLink {
                            range: idx.range(&doc.text, val_start, val_start + end_rel),
                            target: ent.path.clone(),
                        });
                    }
                    pos = val_start + end_rel + 1;
                } else {
                    break;
                }
            }
        }
    }
    links
}

pub fn provide_code_actions(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    selection: Range,
) -> Vec<CodeAction> {
    model.ensure_config();
    let mut actions = Vec::new();

    if doc.language == "java" || doc.language == "kotlin" {
        let is_kt = doc.language == "kotlin";
        let mappers = model.file_mappers(&doc.path).to_vec();
        for mapper in mappers {
            let xml_opt = model
                .xmls_for_namespace(&mapper.fqn)
                .into_iter()
                .next()
                .cloned();

            for method in &mapper.methods {
                if !position_contains(method.full_range, selection.start)
                    && method.line != selection.start.line
                {
                    continue;
                }

                // 1. Add @Param annotations
                if method.params.iter().any(|p| p.param_annotation.is_none())
                    && let Some(edits) = add_param_annotations_edit(&doc.text, method, is_kt)
                {
                    actions.push(CodeAction {
                        title: format!("MyBatis: Add @Param annotations to `{}`", method.name),
                        kind: Some("quickfix".into()),
                        preferred: false,
                        edits: vec![(doc.path.clone(), edits)],
                        data: None,
                    });
                }

                // 2. Generate XML statement into matching XML file
                if method.sql_annotation.is_none()
                    && let Some(xml) = &xml_opt
                    && !xml.statements.iter().any(|s| s.id == method.name)
                {
                    let entity = mapper
                        .entity_type
                        .as_deref()
                        .and_then(|et| model.resolve_entity(et));
                    let table = entity
                        .as_ref()
                        .and_then(|e| model.resolve_table(&e.table_name));
                    let stmt_xml = generate_sql_from_method_name(
                        &method.name,
                        entity.as_ref(),
                        table.as_ref(),
                        true,
                    )
                    .map(|g| g.xml_statement)
                    .unwrap_or_else(|| {
                        format!(
                            "    <select id=\"{}\" resultMap=\"BaseResultMap\">\n        SELECT * FROM table_name\n    </select>",
                            method.name
                        )
                    });
                    if let Some(xml_text) = read_doc_text(model, &xml.path)
                        && let Some(edit) = insert_xml_statement_edit(&xml_text, xml, &stmt_xml)
                    {
                        actions.push(CodeAction {
                            title: format!(
                                "MyBatis: Generate XML statement for `{}`",
                                method.name
                            ),
                            kind: Some("quickfix".into()),
                            preferred: true,
                            edits: vec![(xml.path.clone(), vec![edit])],
                            data: None,
                        });
                    }
                    actions.push(CodeAction {
                        title: format!(
                            "MyBatis: Generate XML statement for `{}` (choose style)...",
                            method.name
                        ),
                        kind: Some("refactor".into()),
                        preferred: false,
                        edits: Vec::new(),
                        data: Some(format!("gen-xml-style:{}::{}", mapper.fqn, method.name)),
                    });
                }

                // 3. Convert @Select/@Insert/@Update/@Delete annotation to XML
                if let Some(xml) = &xml_opt
                    && let Some((java_edit, stmt_xml)) = annotation_to_xml_edit(&doc.text, method)
                    && let Some(xml_text) = read_doc_text(model, &xml.path)
                    && let Some(xml_edit) = insert_xml_statement_edit(&xml_text, xml, &stmt_xml)
                {
                    actions.push(CodeAction {
                        title: format!(
                            "MyBatis: Move @{} SQL of `{}` to XML",
                            method.sql_annotation.as_ref().unwrap().kind.tag_name(),
                            method.name
                        ),
                        kind: Some("refactor".into()),
                        preferred: false,
                        edits: vec![
                            (doc.path.clone(), vec![java_edit]),
                            (xml.path.clone(), vec![xml_edit]),
                        ],
                        data: None,
                    });
                }
            }

            // 3b. Batch add @Param annotations to ALL methods in this Mapper missing them
            let mut all_mapper_param_edits = Vec::new();
            for m in &mapper.methods {
                if m.params.len() > 1
                    && m.params.iter().any(|p| p.param_annotation.is_none())
                    && let Some(ed) = add_param_annotations_edit(&doc.text, m, is_kt)
                {
                    all_mapper_param_edits.extend(ed);
                }
            }
            if !all_mapper_param_edits.is_empty() {
                actions.push(CodeAction {
                    title: format!("MyBatis: Batch add @Param to all methods in `{}`", mapper.simple_name),
                    kind: Some("quickfix".into()),
                    preferred: false,
                    edits: vec![(doc.path.clone(), all_mapper_param_edits)],
                    data: None,
                });
            }
        }
    } else if doc.language == "xml" {
        if let Some(xml) = model.file_xml(&doc.path).cloned() {
            let mapper_opt = model
                .mappers_for_fqn(&xml.namespace)
                .into_iter()
                .next()
                .cloned();

            for stmt in &xml.statements {
                if !position_contains(stmt.full_range, selection.start) {
                    continue;
                }

                // 4. Create missing Mapper method for XML statement
                if let Some(mapper) = &mapper_opt
                    && !mapper.methods.iter().any(|m| m.name == stmt.id)
                    && let Some(m_text) = read_doc_text(model, &mapper.path)
                {
                    let ret = stmt
                        .result_type
                        .as_deref()
                        .map(simple_name)
                        .unwrap_or("Object");
                    let sig = if mapper.language == "kotlin" {
                        format!("fun {}(): List<{ret}>", stmt.id)
                    } else {
                        format!("List<{ret}> {}();", stmt.id)
                    };
                    let edit = insert_mapper_method_edit(&m_text, mapper, &sig);
                    actions.push(CodeAction {
                        title: format!("MyBatis: Add method `{}` to {}", stmt.id, mapper.simple_name),
                        kind: Some("quickfix".into()),
                        preferred: true,
                        edits: vec![(mapper.path.clone(), vec![edit])],
                        data: None,
                    });
                }

                // 5. Fix ${...} -> #{...}
                for param in &stmt.params {
                    if param.is_dollar && position_contains(param.range, selection.start) {
                        let fixed = format!("#{}", &param.raw[1..]);
                        actions.push(CodeAction {
                            title: format!("MyBatis: Replace `{}` with safe `{fixed}`", param.raw),
                            kind: Some("quickfix".into()),
                            preferred: true,
                            edits: vec![(
                                doc.path.clone(),
                                vec![TextEdit {
                                    range: param.range,
                                    text: fixed,
                                }],
                            )],
                            data: None,
                        });
                    }
                }

                // 6. Fix OGNL single-char pitfall `'1'` -> `'1'.toString()`
                for ognl in &stmt.ognl_exprs {
                    if position_contains(ognl.range, selection.start)
                        && crate::dynamic_sql::contains_single_char_comparison(&ognl.expr)
                    {
                        let fixed = fix_single_char_ognl(&ognl.expr);
                        actions.push(CodeAction {
                            title: "MyBatis: Fix OGNL single-char comparison (`'x'` -> `'x'.toString()`)".into(),
                            kind: Some("quickfix".into()),
                            preferred: true,
                            edits: vec![(
                                doc.path.clone(),
                                vec![TextEdit {
                                    range: ognl.range,
                                    text: fixed,
                                }],
                            )],
                            data: None,
                        });
                    }
                }

                // 7. Delete unused XML statement
                if let Some(mapper) = &mapper_opt
                    && !mapper.methods.iter().any(|m| m.name == stmt.id)
                {
                    actions.push(CodeAction {
                        title: format!("MyBatis: Remove unused XML statement `{}`", stmt.id),
                        kind: Some("quickfix".into()),
                        preferred: false,
                        edits: vec![(
                            doc.path.clone(),
                            vec![TextEdit {
                                range: stmt.full_range,
                                text: String::new(),
                            }],
                        )],
                        data: None,
                    });
                }

                // 7b. XML statement -> Java/Kotlin @Select/@Insert/@Update/@Delete annotation
                if let Some(mapper) = &mapper_opt
                    && let Some(method) = mapper.methods.iter().find(|m| m.name == stmt.id)
                    && method.sql_annotation.is_none()
                    && let Some(clean_sql) = xml_to_annotation_sql(stmt)
                    && let Some(m_text) = read_doc_text(model, &mapper.path)
                    && let Some(ann_edit) = insert_sql_annotation_edit(
                        &m_text,
                        method,
                        stmt.kind,
                        &clean_sql,
                        mapper.language == "kotlin",
                    )
                {
                    let ann_name = match stmt.kind {
                        StatementKind::Select => "@Select",
                        StatementKind::Insert => "@Insert",
                        StatementKind::Update => "@Update",
                        StatementKind::Delete => "@Delete",
                    };
                    actions.push(CodeAction {
                        title: format!(
                            "MyBatis: Move `{}` to {ann_name} annotation in {}",
                            stmt.id, mapper.simple_name
                        ),
                        kind: Some("refactor".into()),
                        preferred: false,
                        edits: vec![
                            (
                                doc.path.clone(),
                                vec![TextEdit {
                                    range: stmt.full_range,
                                    text: String::new(),
                                }],
                            ),
                            (mapper.path.clone(), vec![ann_edit]),
                        ],
                        data: None,
                    });
                }

                // 7c. Wrap unescaped < / <= comparison operators with <![CDATA[...]]>
                let cdata_edits = wrap_cdata_comparison_edits(&doc.text, stmt);
                if !cdata_edits.is_empty() {
                    actions.push(CodeAction {
                        title: format!("MyBatis: Wrap comparison `<` with `<![CDATA[...]]>` in `{}`", stmt.id),
                        kind: Some("quickfix".into()),
                        preferred: true,
                        edits: vec![(doc.path.clone(), cdata_edits)],
                        data: None,
                    });
                }

                // 7d. Generate dynamic <where>/<set> <if test> clauses for entity fields
                if matches!(stmt.kind, StatementKind::Select | StatementKind::Update)
                    && let Some(ent) = stmt
                        .parameter_type
                        .as_deref()
                        .or_else(|| stmt.result_type.as_deref())
                        .and_then(|t| model.resolve_entity(simple_name(t)))
                        .or_else(|| {
                            mapper_opt
                                .as_ref()
                                .and_then(|m| m.entity_type.as_deref())
                                .and_then(|et| model.resolve_entity(simple_name(et)))
                        })
                {
                    let fields = model.all_entity_fields(&ent);
                    if !fields.is_empty() {
                        let snippet = build_dynamic_if_clause_snippet(stmt.kind, &fields);
                        if !snippet.is_empty() {
                            let label = if stmt.kind == StatementKind::Update {
                                "<set> <if test>"
                            } else {
                                "<where> <if test>"
                            };
                            actions.push(CodeAction {
                                title: format!("MyBatis: Generate dynamic {label} clauses in `{}`", stmt.id),
                                kind: Some("refactor".into()),
                                preferred: false,
                                edits: vec![(
                                    doc.path.clone(),
                                    vec![TextEdit {
                                        range: Range::new(stmt.body_range.end, stmt.body_range.end),
                                        text: snippet,
                                    }],
                                )],
                                data: None,
                            });
                        }
                    }
                }

                // 7e. Extract selected SQL text inside statement to `<sql id="..."/>`
                if selection.start != selection.end
                    && position_contains(stmt.body_range, selection.start)
                    && position_contains(stmt.body_range, selection.end)
                {
                    let idx = LineIndex::new(&doc.text);
                    if let (Some(s_off), Some(e_off)) = (
                        idx.offset(&doc.text, selection.start),
                        idx.offset(&doc.text, selection.end),
                    ) && e_off > s_off
                    {
                        let selected = doc.text[s_off..e_off].trim();
                        if !selected.is_empty() && !selected.contains("<sql") {
                            let frag_id = format!("{}_fragment", stmt.id);
                            let frag_xml = format!(
                                "    <sql id=\"{frag_id}\">\n        {selected}\n    </sql>"
                            );
                            if let Some(insert_edit) = insert_xml_statement_edit(&doc.text, &xml, &frag_xml) {
                                actions.push(CodeAction {
                                    title: format!("MyBatis: Extract selection to `<sql id=\"{frag_id}\">`"),
                                    kind: Some("refactor".into()),
                                    preferred: false,
                                    edits: vec![(
                                        doc.path.clone(),
                                        vec![
                                            TextEdit {
                                                range: selection,
                                                text: format!("<include refid=\"{frag_id}\"/>"),
                                            },
                                            insert_edit,
                                        ],
                                    )],
                                    data: None,
                                });
                                actions.push(CodeAction {
                                    title: "MyBatis: Extract selection to <sql> fragment (custom ID)..."
                                        .into(),
                                    kind: Some("refactor".into()),
                                    preferred: false,
                                    edits: Vec::new(),
                                    data: Some(format!(
                                        "extract-sql-custom:{}:{}:{}:{}",
                                        selection.start.line,
                                        selection.start.character,
                                        selection.end.line,
                                        selection.end.character
                                    )),
                                });
                            }
                        }
                    }
                }

                // 7f. Inline `<include refid="..."/>` at caret
                for inc in &stmt.includes {
                    if position_contains(inc.range, selection.start) {
                        let frag_body = if let Some((ins, iid)) = inc.refid.rsplit_once('.') {
                            model
                                .all_xmls()
                                .into_iter()
                                .find(|x| x.namespace == ins)
                                .and_then(|x| {
                                    x.sql_fragments
                                        .into_iter()
                                        .find(|f| f.id == iid)
                                        .map(|f| f.body)
                                })
                        } else {
                            xml.sql_fragments
                                .iter()
                                .find(|f| f.id == inc.refid)
                                .map(|f| f.body.clone())
                        };
                        if let Some(body) = frag_body {
                            let idx = LineIndex::new(&doc.text);
                            if let Some(ref_off) = idx.offset(&doc.text, inc.range.start)
                                && let Some(tag_start) = doc.text[..ref_off].rfind("<include")
                                && let Some(tag_end_rel) = doc.text[tag_start..].find('>')
                            {
                                let tag_end = tag_start + tag_end_rel + 1;
                                actions.push(CodeAction {
                                    title: format!("MyBatis: Inline `<include refid=\"{}\"/>`", inc.refid),
                                    kind: Some("refactor".into()),
                                    preferred: false,
                                    edits: vec![(
                                        doc.path.clone(),
                                        vec![TextEdit {
                                            range: idx.range(&doc.text, tag_start, tag_end),
                                            text: body,
                                        }],
                                    )],
                                    data: None,
                                });
                            }
                        }
                    }
                }

                // 7g. Expand `SELECT *` / `SELECT alias.*` to explicit columns or `<include refid="Base_Column_List"/>`
                if stmt.kind == StatementKind::Select
                    && let Some(star_edit) = expand_select_star_edit(model, &xml, &doc.text, stmt)
                {
                    actions.push(CodeAction {
                        title: format!("MyBatis: Expand `SELECT *` columns in `{}`", stmt.id),
                        kind: Some("refactor".into()),
                        preferred: false,
                        edits: vec![(doc.path.clone(), vec![star_edit])],
                        data: None,
                    });
                }

                // 7h. Generate `<resultMap>` from `<select>` SQL statement at caret
                if stmt.kind == StatementKind::Select && stmt.result_map.is_none() {
                    let vo_name = format!("{}ResultMapVO", stmt.id);
                    let tables = model.all_tables();
                    let arts = sql_to_mybatis(&stmt.raw_body, "com.example", &vo_name, &tables);
                    if let Some(xml_art) = arts.iter().find(|a| a.kind == "xml")
                        && let Some(rm_end) = xml_art.content.find("</resultMap>")
                    {
                        let rm_block = xml_art.content[..rm_end + "</resultMap>".len()].trim_end();
                        if let Some(insert_edit) = insert_xml_statement_edit(&doc.text, &xml, rm_block) {
                            actions.push(CodeAction {
                                title: format!("MyBatis: Generate `<resultMap>` from `{}` SQL", stmt.id),
                                kind: Some("refactor".into()),
                                preferred: false,
                                edits: vec![(doc.path.clone(), vec![insert_edit])],
                                data: None,
                            });
                        }
                    }
                }

                // 7i. Sync missing `#{param}` from XML back to Java/Kotlin Mapper method signature
                if let Some(mapper) = &mapper_opt
                    && let Some(method) = mapper.methods.iter().find(|m| m.name == stmt.id)
                    && let Some(m_text) = read_doc_text(model, &mapper.path)
                {
                    let mut missing_params = Vec::new();
                    for pr in &stmt.params {
                        if pr.root_name.is_empty()
                            || pr.in_foreach_vars.contains(&pr.root_name)
                            || pr.in_bind_vars.contains(&pr.root_name)
                            || pr.root_name == "_parameter"
                            || missing_params.contains(&pr.root_name)
                        {
                            continue;
                        }
                        let exists_in_method = method
                            .params
                            .iter()
                            .any(|p| p.effective_mybatis_name() == pr.root_name);
                        let single_pojo_has_field = method.params.len() == 1
                            && method.params[0].param_annotation.is_none()
                            && model
                                .resolve_entity(simple_name(&method.params[0].java_type))
                                .is_some_and(|e| {
                                    model.all_entity_fields(&e).iter().any(|f| f.name == pr.root_name)
                                });
                        if !exists_in_method && !single_pojo_has_field {
                            missing_params.push(pr.root_name.clone());
                        }
                    }
                    if !missing_params.is_empty()
                        && let Some(sync_edit) = sync_params_to_mapper_method_edit(
                            &m_text,
                            method,
                            &missing_params,
                            mapper.language == "kotlin",
                        )
                    {
                        actions.push(CodeAction {
                            title: format!(
                                "MyBatis: Add missing parameter(s) ({}) to `{}`",
                                missing_params.join(", "),
                                mapper.simple_name
                            ),
                            kind: Some("quickfix".into()),
                            preferred: false,
                            edits: vec![(mapper.path.clone(), vec![sync_edit])],
                            data: None,
                        });
                    }
                }

                // 7j. Quick-fix MB019: Add missing `collection` / `item` on <foreach>
                if let Some((tag_range, replacement_tag)) =
                    foreach_attr_quickfix(&doc.text, stmt, selection.start)
                {
                    actions.push(CodeAction {
                        title: "MyBatis: Add missing collection/item attributes to <foreach>".into(),
                        kind: Some("quickfix".into()),
                        preferred: true,
                        edits: vec![(
                            doc.path.clone(),
                            vec![TextEdit {
                                range: tag_range,
                                text: replacement_tag,
                            }],
                        )],
                        data: None,
                    });
                }

                // 7k. Quick-fix MB020: Convert raw `WHERE <if>` / `WHERE AND` into <where>...</where>
                if let Some((where_range, replacement)) =
                    raw_where_to_tag_quickfix(&doc.text, stmt, selection.start)
                {
                    actions.push(CodeAction {
                        title: format!("MyBatis: Wrap dynamic conditions with <where> in `{}`", stmt.id),
                        kind: Some("quickfix".into()),
                        preferred: true,
                        edits: vec![(
                            doc.path.clone(),
                            vec![TextEdit {
                                range: where_range,
                                text: replacement,
                            }],
                        )],
                        data: None,
                    });
                }

                // 7l. Quick-fix MB021: Add missing resultMap/resultType on <select>
                if stmt.kind == StatementKind::Select
                    && stmt.result_map.is_none()
                    && stmt.result_type.is_none()
                    && let Some(insert_edit) = select_missing_result_quickfix(
                        model,
                        &xml,
                        mapper_opt.as_ref(),
                        &doc.text,
                        stmt,
                    )
                {
                    actions.push(CodeAction {
                        title: format!("MyBatis: Add resultMap/resultType to `{}`", stmt.id),
                        kind: Some("quickfix".into()),
                        preferred: true,
                        edits: vec![(doc.path.clone(), vec![insert_edit])],
                        data: None,
                    });
                }
            }

            // 8. Quick-fix MB011: Add unmapped DDL columns to resultMap
            for rm in &xml.result_maps {
                if position_contains(rm.full_range, selection.start)
                    && let Some(entity) = model.resolve_entity(&rm.type_name)
                    && let Some(tbl) = model.resolve_table(&entity.table_name)
                {
                    let existing_cols: std::collections::BTreeSet<String> = rm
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
                    let mut missing_xml = String::new();
                    let mut missing_count = 0usize;
                    for col in &tbl.columns {
                        if !existing_cols.contains(&col.name.to_ascii_lowercase()) {
                            let prop = entity
                                .fields
                                .iter()
                                .find(|f| f.column_name.eq_ignore_ascii_case(&col.name))
                                .map(|f| f.name.clone())
                                .unwrap_or_else(|| snake_to_camel(&col.name));
                            let tag = if col.is_pk { "id" } else { "result" };
                            missing_xml.push_str(&format!(
                                "        <{tag} column=\"{}\" property=\"{}\"/>\n",
                                col.name, prop
                            ));
                            missing_count += 1;
                        }
                    }
                    if !missing_xml.is_empty()
                        && let Some(edit) = insert_result_map_entries_edit(&doc.text, rm, &missing_xml)
                    {
                        actions.push(CodeAction {
                            title: format!(
                                "MyBatis: Add {missing_count} unmapped table `{}` column(s) to resultMap `{}`",
                                tbl.name, rm.id
                            ),
                            kind: Some("quickfix".into()),
                            preferred: true,
                            edits: vec![(doc.path.clone(), vec![edit])],
                            data: None,
                        });
                    }
                }
            }

            // 9. Generate missing BaseResultMap & Base_Column_List
            let has_base_rm = xml.result_maps.iter().any(|r| r.id == "BaseResultMap");
            let has_base_cols = xml.sql_fragments.iter().any(|f| f.id == "Base_Column_List");
            if (!has_base_rm || !has_base_cols)
                && let Some(entity) = mapper_opt
                    .as_ref()
                    .and_then(|m| m.entity_type.as_deref())
                    .and_then(|et| model.resolve_entity(simple_name(et)))
            {
                let fields = model.all_entity_fields(&entity);
                if !fields.is_empty() {
                    let mut block = String::new();
                    if !has_base_rm {
                        block.push_str(&format!(
                            "    <resultMap id=\"BaseResultMap\" type=\"{}\">\n",
                            entity.fqn
                        ));
                        for f in fields.iter().filter(|f| f.exist) {
                            let tag = if f.is_pk { "id" } else { "result" };
                            block.push_str(&format!(
                                "        <{tag} column=\"{}\" property=\"{}\"/>\n",
                                f.column_name, f.name
                            ));
                        }
                        block.push_str("    </resultMap>\n");
                    }
                    if !has_base_cols {
                        if !block.is_empty() {
                            block.push('\n');
                        }
                        let cols: Vec<&str> = fields
                            .iter()
                            .filter(|f| f.exist)
                            .map(|f| f.column_name.as_str())
                            .collect();
                        block.push_str(&format!(
                            "    <sql id=\"Base_Column_List\">\n        {}\n    </sql>",
                            cols.join(", ")
                        ));
                    }
                    if let Some(edit) = insert_xml_statement_edit(&doc.text, &xml, &block) {
                        actions.push(CodeAction {
                            title: format!(
                                "MyBatis: Generate missing BaseResultMap / Base_Column_List for `{}`",
                                entity.simple_name
                            ),
                            kind: Some("quickfix".into()),
                            preferred: false,
                            edits: vec![(doc.path.clone(), vec![edit])],
                            data: None,
                        });
                    }
                }
            }
        }
    }

    let _ = inspect_project;
    actions
}

pub fn provide_file_actions(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    selection: Range,
) -> Vec<FileAction> {
    model.ensure_config();
    let mut actions = Vec::new();
    if doc.language == "java" || doc.language == "kotlin" {
        let is_kt = doc.language == "kotlin";
        let idx = LineIndex::new(&doc.text);
        let line_text = doc
            .text
            .lines()
            .nth(selection.start.line as usize)
            .unwrap_or("");
        let mappers = model.file_mappers(&doc.path).to_vec();
        for mapper in mappers {
            let linked_xml = model
                .xmls_for_namespace(&mapper.fqn)
                .into_iter()
                .next()
                .cloned();
            let entity = mapper
                .entity_type
                .as_deref()
                .and_then(|et| model.resolve_entity(et));
            let table = entity
                .as_ref()
                .and_then(|e| model.resolve_table(&e.table_name))
                .or_else(|| model.all_tables().into_iter().next());

            // A1. Atomic `<stem>.sql` end-to-end FileAction (method signature + XML statement in one step)
            if let Some(dot_sql_end) = line_text.find(".sql") {
                let stem_slice = &line_text[..dot_sql_end];
                let stem = stem_slice
                    .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("")
                    .trim();
                if !stem.is_empty()
                    && let Some(out) = generate_sql_from_method_name(
                        stem,
                        entity.as_ref(),
                        table.as_ref(),
                        true,
                    )
                {
                    let line_start = idx
                        .offset(&doc.text, Position::new(selection.start.line, 0))
                        .unwrap_or(0);
                    let token_start = line_start + dot_sql_end - stem.len();
                    let token_end = line_start + dot_sql_end + ".sql".len();
                    let sig = if is_kt {
                        out.kotlin_signature.clone()
                    } else {
                        out.java_signature.clone()
                    };
                    let mut edits = vec![(
                        doc.path.clone(),
                        vec![TextEdit {
                            range: idx.range(&doc.text, token_start, token_end),
                            text: sig,
                        }],
                    )];
                    let mut operations = Vec::new();
                    let mut open_path = None;
                    if let Some(xml) = &linked_xml {
                        if let Some(xml_text) = read_doc_text(model, &xml.path)
                            && let Some(xml_edit) =
                                insert_xml_statement_edit(&xml_text, xml, &out.xml_statement)
                        {
                            edits.push((xml.path.clone(), vec![xml_edit]));
                        }
                    } else {
                        let target_xml = default_xml_path_for_mapper(&doc.path, &mapper.simple_name);
                        let xml_body = format!(
                            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE mapper PUBLIC \"-//mybatis.org//DTD Mapper 3.0//EN\" \"http://mybatis.org/dtd/mybatis-3-mapper.dtd\">\n<mapper namespace=\"{}\">\n\n{}\n\n</mapper>\n",
                            mapper.fqn, out.xml_statement
                        );
                        operations.push(FileOperation::Create {
                            path: target_xml.clone(),
                            text: xml_body,
                            overwrite: false,
                        });
                        open_path = Some(target_xml);
                    }
                    actions.push(FileAction {
                        title: format!(
                            "MyBatis: Expand `{stem}.sql` -> method + XML statement `{}`",
                            out.method_name
                        ),
                        kind: Some("quickfix".into()),
                        preferred: true,
                        operations,
                        edits,
                        open: open_path,
                        data: None,
                    });
                }
            }

            // A2. Create XML mapper if missing
            if linked_xml.is_none() {
                let target_xml_path = default_xml_path_for_mapper(&doc.path, &mapper.simple_name);
                let resolved_table = table.clone().unwrap_or_else(|| DdlTable {
                    name: camel_name_from_mapper(&mapper.simple_name),
                    schema: None,
                    source_id: None,
                    catalog: None,
                    dialect: SqlDialect::MySql,
                    comment: String::new(),
                    source: "inferred".into(),
                    path: None,
                    columns: Vec::new(),
                    primary_keys: Vec::new(),
                    foreign_keys: Vec::new(),
                });
                let cfg = CrudGenConfig {
                    package_name: mapper
                        .package
                        .trim_end_matches(".mapper")
                        .to_owned(),
                    ..CrudGenConfig::default()
                };
                let entity_name = entity
                    .as_ref()
                    .map(|e| e.simple_name.clone())
                    .unwrap_or_else(|| mapper.simple_name.trim_end_matches("Mapper").to_owned());
                let xml_content = render_mapper_xml(&resolved_table, &entity_name, &cfg);
                actions.push(FileAction {
                    title: format!("MyBatis: Create XML mapper for `{}`", mapper.simple_name),
                    kind: Some("quickfix".into()),
                    preferred: true,
                    operations: vec![FileOperation::Create {
                        path: target_xml_path.clone(),
                        text: xml_content,
                        overwrite: false,
                    }],
                    edits: Vec::new(),
                    open: Some(target_xml_path),
                    data: None,
                });
            }

            // A3. One-click Generate MyBatis TestCase (+ shared mybatisTestConfiguration.xml)
            let method_opt = mapper
                .methods
                .iter()
                .find(|m| position_contains(m.full_range, selection.start) || m.line == selection.start.line);
            let test_code = generate_mapper_testcase(&mapper, method_opt, true);
            let test_path = default_test_path_for_mapper(&doc.path, &mapper.simple_name, is_kt);
            let shared_cfg_path = default_test_config_path_for_doc(&doc.path);
            let existing_shared = read_doc_text(model, &shared_cfg_path);
            let xml_res = linked_xml.as_ref().map(|x| {
                x.path
                    .split("src/main/resources/")
                    .nth(1)
                    .unwrap_or(&x.path)
                    .to_owned()
            });
            let shared_xml = generate_or_merge_shared_test_config(
                existing_shared.as_deref(),
                &mapper.fqn,
                xml_res.as_deref(),
                &model.merged_config.without_password(),
            );
            let title = if let Some(m) = method_opt {
                format!("MyBatis: Generate TestCase for `{}.{}`", mapper.simple_name, m.name)
            } else {
                format!("MyBatis: Generate TestCase for `{}`", mapper.simple_name)
            };
            actions.push(FileAction {
                title,
                kind: Some("refactor".into()),
                preferred: false,
                operations: vec![
                    FileOperation::Create {
                        path: test_path.clone(),
                        text: test_code,
                        overwrite: false,
                    },
                    FileOperation::Create {
                        path: shared_cfg_path,
                        text: shared_xml,
                        overwrite: true,
                    },
                ],
                edits: Vec::new(),
                open: Some(test_path),
                data: None,
            });
        }

        // A4. On Java/Kotlin Entity class -> One-click Generate Mapper + XML + DDL
        let entities = model.file_entities(&doc.path).to_vec();
        for entity in entities {
            let has_mapper = model
                .mapper_paths_by_simple
                .contains_key(&format!("{}Mapper", entity.simple_name))
                || model.files.values().flat_map(|f| f.mappers.iter()).any(|m| {
                    m.entity_type
                        .as_deref()
                        .is_some_and(|et| simple_name(et) == entity.simple_name)
                });
            if !has_mapper
                && let Some(tbl) = model.resolve_table(&entity.table_name)
            {
                let base_pkg = entity
                    .package
                    .strip_suffix(".entity")
                    .or_else(|| entity.package.strip_suffix(".domain"))
                    .or_else(|| entity.package.strip_suffix(".model"))
                    .unwrap_or(&entity.package)
                    .to_owned();
                let cfg = CrudGenConfig {
                    package_name: if base_pkg.is_empty() {
                        "com.example".into()
                    } else {
                        base_pkg
                    },
                    kotlin: is_kt,
                    generate_controller: false,
                    generate_service: false,
                    ..CrudGenConfig::default()
                };
                let artifacts = generate_crud(&tbl, &cfg);
                let ddl = entity_to_ddl(&entity, SqlDialect::MySql);
                let base_root = doc
                    .path
                    .split("/src/")
                    .next()
                    .filter(|s| !s.is_empty() && *s != doc.path)
                    .unwrap_or("");
                let prefix_root = if base_root.is_empty() {
                    String::new()
                } else {
                    format!("{base_root}/")
                };
                let mut ops = Vec::new();
                let mut open_mapper = None;
                for art in artifacts {
                    if matches!(art.kind.as_str(), "mapper" | "xml") {
                        let full = format!("{prefix_root}{}", art.path);
                        if art.kind == "mapper" {
                            open_mapper = Some(full.clone());
                        }
                        ops.push(FileOperation::Create {
                            path: full,
                            text: art.content,
                            overwrite: false,
                        });
                    }
                }
                ops.push(FileOperation::Create {
                    path: format!("{prefix_root}src/main/resources/ddl/{}.sql", entity.table_name),
                    text: ddl,
                    overwrite: false,
                });
                if !ops.is_empty() {
                    actions.push(FileAction {
                        title: format!(
                            "MyBatis: Generate Mapper + XML + DDL for `{}`",
                            entity.simple_name
                        ),
                        kind: Some("refactor".into()),
                        preferred: false,
                        operations: ops,
                        edits: Vec::new(),
                        open: open_mapper,
                        data: None,
                    });
                }
            }
        }
    } else if doc.language == "xml" {
        let diags = inspect_project(model, Some(&doc.path));
        if diags.iter().any(|d| d.code == "MB016") {
            actions.push(FileAction {
                title: "MyBatis: Delete unused XML mapper file".into(),
                kind: Some("quickfix".into()),
                preferred: false,
                operations: vec![FileOperation::Delete {
                    path: doc.path.clone(),
                }],
                edits: Vec::new(),
                open: None,
                data: None,
            });
        }
    }
    let _ = merge_incremental_xml;
    actions
}

/// Parses `FROM <table> [AS] <alias>` and `JOIN <table> [AS] <alias>` clauses in SQL,
/// returning `lowercase_alias -> table_name`.
pub fn parse_sql_table_aliases(sql: &str) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::new();
    let tokens: Vec<&str> = sql
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | ';'))
        .filter(|t| !t.is_empty())
        .collect();
    let mut i = 0usize;
    while i < tokens.len() {
        if (tokens[i].eq_ignore_ascii_case("FROM") || tokens[i].eq_ignore_ascii_case("JOIN"))
            && i + 1 < tokens.len()
        {
            let raw_tbl = tokens[i + 1].trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'));
            let tbl = raw_tbl.rsplit('.').next().unwrap_or(raw_tbl);
            if !tbl.is_empty() && !is_sql_clause_keyword(tbl) {
                map.entry(tbl.to_ascii_lowercase())
                    .or_insert_with(|| tbl.to_owned());
                let mut next = i + 2;
                if next < tokens.len() && tokens[next].eq_ignore_ascii_case("AS") {
                    next += 1;
                }
                if next < tokens.len() {
                    let alias = tokens[next].trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'));
                    if !alias.is_empty()
                        && !is_sql_clause_keyword(alias)
                        && alias.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                    {
                        map.insert(alias.to_ascii_lowercase(), tbl.to_owned());
                    }
                }
            }
        }
        i += 1;
    }
    map
}

fn is_sql_clause_keyword(tok: &str) -> bool {
    matches!(
        tok.to_ascii_uppercase().as_str(),
        "WHERE"
            | "ON"
            | "SET"
            | "LEFT"
            | "RIGHT"
            | "INNER"
            | "OUTER"
            | "CROSS"
            | "FULL"
            | "JOIN"
            | "GROUP"
            | "ORDER"
            | "HAVING"
            | "LIMIT"
            | "OFFSET"
            | "UNION"
            | "AND"
            | "OR"
            | "AS"
            | "VALUES"
            | "INTO"
    )
}

enum ChainTarget {
    Entity(EntityClass),
    LeafType(String),
}

fn resolve_chain_target(
    model: &mut MyBatisProjectModel,
    method_opt: Option<&crate::model::MapperMethod>,
    standalone_ent: Option<&EntityClass>,
    segs: &[&str],
) -> Option<ChainTarget> {
    if segs.is_empty() {
        return None;
    }
    let clean_root = segs[0].split('[').next().unwrap_or(segs[0]).trim();
    let root_name = normalize_ognl_segment(clean_root);
    let mut cur_target: Option<ChainTarget> = None;
    let mut rest_idx = 1usize;

    if let Some(method) = method_opt {
        if let Some(p) = method
            .params
            .iter()
            .find(|p| p.effective_mybatis_name() == root_name)
        {
            cur_target = Some(
                model
                    .resolve_entity(unwrap_coll_simple(&p.java_type))
                    .map(ChainTarget::Entity)
                    .unwrap_or_else(|| ChainTarget::LeafType(p.java_type.clone())),
            );
        } else if method.params.len() == 1
            && method.params[0].param_annotation.is_none()
            && let Some(ent) = model.resolve_entity(unwrap_coll_simple(&method.params[0].java_type))
        {
            cur_target = Some(ChainTarget::Entity(ent));
            rest_idx = 0;
        }
    } else if let Some(ent) = standalone_ent {
        cur_target = Some(ChainTarget::Entity(ent.clone()));
        rest_idx = 0;
    }

    for raw_seg in &segs[rest_idx..] {
        let stripped = raw_seg.split('[').next().unwrap_or(raw_seg).trim();
        let seg = normalize_ognl_segment(stripped);
        let Some(ChainTarget::Entity(cur_ent)) = cur_target else {
            return cur_target;
        };
        let fields = model.all_entity_fields(&cur_ent);
        let f = fields.into_iter().find(|f| f.name == seg)?;
        let unwrapped_ty = unwrap_coll_simple(&f.java_type);
        cur_target = Some(
            model
                .resolve_entity(unwrapped_ty)
                .map(ChainTarget::Entity)
                .unwrap_or_else(|| ChainTarget::LeafType(f.java_type)),
        );
    }

    cur_target
}

fn unwrap_coll_simple(raw: &str) -> &str {
    let mut t = raw.trim();
    if let Some(arr) = t.strip_suffix("[]") {
        t = arr.trim();
    }
    for prefix in ["List<", "Collection<", "Set<", "Optional<", "ArrayList<", "Array<"] {
        if let Some(rest) = t.strip_prefix(prefix)
            && let Some(inner) = rest.strip_suffix('>')
        {
            return simple_name(inner.trim());
        }
    }
    simple_name(t)
}

fn build_dynamic_if_clause_snippet(
    kind: StatementKind,
    fields: &[crate::model::EntityField],
) -> String {
    let mut out = String::new();
    if kind == StatementKind::Update {
        out.push_str("\n        <set>\n");
        for f in fields.iter().filter(|f| f.exist && !f.is_pk) {
            out.push_str(&format!(
                "            <if test=\"{} != null\">{} = #{{{}}},</if>\n",
                f.name, f.column_name, f.name
            ));
        }
        out.push_str("        </set>\n    ");
    } else {
        out.push_str("\n        <where>\n");
        for f in fields.iter().filter(|f| f.exist) {
            if simple_name(&f.java_type) == "String" {
                out.push_str(&format!(
                    "            <if test=\"{n} != null and {n} != ''\">AND {col} = #{{{n}}}</if>\n",
                    n = f.name,
                    col = f.column_name
                ));
            } else {
                out.push_str(&format!(
                    "            <if test=\"{n} != null\">AND {col} = #{{{n}}}</if>\n",
                    n = f.name,
                    col = f.column_name
                ));
            }
        }
        out.push_str("        </where>\n    ");
    }
    out
}

pub fn search_statements(
    cache: &mut ProjectCache,
    query: &str,
    limit: u32,
) -> SearchPage {
    let q = query.trim().to_ascii_lowercase();
    let mut items = Vec::new();
    let max = limit.clamp(1, 200) as usize;

    for model in cache.projects.values_mut() {
        for xml in model.all_xmls() {
            for stmt in xml.statements {
                let fqn = format!("{}.{}", xml.namespace, stmt.id);
                if q.is_empty()
                    || fqn.to_ascii_lowercase().contains(&q)
                    || stmt.id.to_ascii_lowercase().contains(&q)
                {
                    items.push(SearchItem {
                        id: fqn,
                        title: format!("{} ({})", stmt.id, stmt.kind.tag_name()),
                        description: Some(xml.namespace.clone()),
                        target: SearchTarget::Location(Location {
                            path: xml.path.clone(),
                            range: stmt.id_range,
                        }),
                    });
                }
            }
        }
        for mapper in model.all_mappers() {
            for method in mapper.methods {
                let fqn = format!("{}.{}", mapper.fqn, method.name);
                if q.is_empty() || fqn.to_ascii_lowercase().contains(&q) {
                    items.push(SearchItem {
                        id: fqn,
                        title: format!("{}.{}()", mapper.simple_name, method.name),
                        description: Some(mapper.fqn.clone()),
                        target: SearchTarget::Location(Location {
                            path: mapper.path.clone(),
                            range: method.name_range,
                        }),
                    });
                }
            }
        }
    }

    let has_more = items.len() > max;
    items.truncate(max);
    SearchPage { items, has_more }
}

pub fn provide_document_symbols(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
) -> Vec<DocumentSymbol> {
    if doc.language != "xml" {
        return Vec::new();
    }
    let Some(xml) = model.file_xml(&doc.path) else {
        return Vec::new();
    };
    let idx = LineIndex::new(&doc.text);
    let doc_range = idx.range(&doc.text, 0, doc.text.len());
    let mut symbols = vec![DocumentSymbol {
        name: xml.namespace.clone(),
        detail: "MyBatis Mapper".into(),
        kind: "namespace".into(),
        range: doc_range,
        selection_range: xml.namespace_range,
        parent: None,
    }];
    for rm in &xml.result_maps {
        symbols.push(DocumentSymbol {
            name: rm.id.clone(),
            detail: format!("resultMap -> {}", simple_name(&rm.type_name)),
            kind: "struct".into(),
            range: rm.full_range,
            selection_range: rm.id_range,
            parent: Some(0),
        });
    }
    for frag in &xml.sql_fragments {
        symbols.push(DocumentSymbol {
            name: frag.id.clone(),
            detail: "<sql> fragment".into(),
            kind: "constant".into(),
            range: frag.full_range,
            selection_range: frag.id_range,
            parent: Some(0),
        });
    }
    for stmt in &xml.statements {
        let mut detail = format!("<{}>", stmt.kind.tag_name());
        if let Some(rm) = &stmt.result_map {
            detail.push_str(&format!(" -> resultMap:{rm}"));
        } else if let Some(rt) = &stmt.result_type {
            detail.push_str(&format!(" -> {}", simple_name(rt)));
        }
        symbols.push(DocumentSymbol {
            name: stmt.id.clone(),
            detail,
            kind: "method".into(),
            range: stmt.full_range,
            selection_range: stmt.id_range,
            parent: Some(0),
        });
    }
    symbols
}

pub fn provide_folding(model: &mut MyBatisProjectModel, doc: &ProviderDoc) -> Vec<FoldRange> {
    if doc.language != "xml" {
        return Vec::new();
    }
    let Some(xml) = model.file_xml(&doc.path) else {
        return Vec::new();
    };
    let mut folds = Vec::new();
    let mut push_range = |r: Range| {
        if r.end.line > r.start.line {
            folds.push(FoldRange {
                start_line: r.start.line,
                end_line: r.end.line,
                kind: "region".into(),
            });
        }
    };
    for rm in &xml.result_maps {
        push_range(rm.full_range);
    }
    for frag in &xml.sql_fragments {
        push_range(frag.full_range);
    }
    for stmt in &xml.statements {
        push_range(stmt.full_range);
    }
    folds
}

pub fn provide_document_highlights(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> Vec<Highlight> {
    if doc.language != "xml" {
        return Vec::new();
    }
    let Some(xml) = model.file_xml(&doc.path) else {
        return Vec::new();
    };
    let mut out = Vec::new();

    // 1. <sql id> / <include refid>
    let target_frag = xml
        .sql_fragments
        .iter()
        .find(|f| position_contains(f.id_range, at))
        .map(|f| f.id.as_str())
        .or_else(|| {
            xml.statements
                .iter()
                .flat_map(|s| s.includes.iter())
                .find(|inc| position_contains(inc.range, at))
                .map(|inc| inc.refid.rsplit('.').next().unwrap_or(&inc.refid))
        });
    if let Some(fid) = target_frag {
        for f in &xml.sql_fragments {
            if f.id == fid {
                out.push(Highlight {
                    range: f.id_range,
                    kind: "write".into(),
                });
            }
        }
        for st in &xml.statements {
            for inc in &st.includes {
                let short = inc.refid.rsplit('.').next().unwrap_or(&inc.refid);
                if short == fid {
                    out.push(Highlight {
                        range: inc.range,
                        kind: "read".into(),
                    });
                }
            }
        }
        return out;
    }

    // 2. <resultMap id> / resultMap="..."
    let target_rm = xml
        .result_maps
        .iter()
        .find(|r| position_contains(r.id_range, at))
        .map(|r| r.id.as_str())
        .or_else(|| {
            xml.statements
                .iter()
                .find(|s| s.result_map_range.is_some_and(|rr| position_contains(rr, at)))
                .and_then(|s| s.result_map.as_deref())
                .map(|r| r.rsplit('.').next().unwrap_or(r))
        });
    if let Some(rid) = target_rm {
        for r in &xml.result_maps {
            if r.id == rid {
                out.push(Highlight {
                    range: r.id_range,
                    kind: "write".into(),
                });
            }
            if r.extends.as_deref() == Some(rid)
                && let Some(er) = r.extends_range
            {
                out.push(Highlight {
                    range: er,
                    kind: "read".into(),
                });
            }
        }
        for st in &xml.statements {
            if st.result_map.as_deref().map(|s| s.rsplit('.').next().unwrap_or(s)) == Some(rid)
                && let Some(rr) = st.result_map_range
            {
                out.push(Highlight {
                    range: rr,
                    kind: "read".into(),
                });
            }
        }
        return out;
    }

    // 3. #{param} / ${param} within current statement
    if let Some(st) = xml.statements.iter().find(|s| position_contains(s.full_range, at))
        && let Some(hit) = st.params.iter().find(|p| position_contains(p.range, at))
    {
        for p in &st.params {
            if p.root_name == hit.root_name {
                out.push(Highlight {
                    range: p.inner_range,
                    kind: "read".into(),
                });
            }
        }
    }

    out
}

fn expand_select_star_edit(
    model: &mut MyBatisProjectModel,
    xml: &XmlMapper,
    doc_text: &str,
    stmt: &crate::model::XmlStatement,
) -> Option<TextEdit> {
    let idx = LineIndex::new(doc_text);
    let body_start = idx.offset(doc_text, stmt.body_range.start)?;
    let body_end = idx.offset(doc_text, stmt.body_range.end)?;
    let slice = &doc_text[body_start..body_end];
    let upper = slice.to_ascii_uppercase();
    let sel_rel = upper.find("SELECT")?;
    let from_rel = upper[sel_rel..].find("FROM").map(|p| sel_rel + p)?;
    let proj_slice = &slice[sel_rel + 6..from_rel];
    let star_rel = proj_slice.find('*')?;
    let trim_before_star = proj_slice[..star_rel].trim_end();
    let (replace_start_rel, alias_prefix) = if let Some(prefix_dot) = trim_before_star.strip_suffix('.') {
        let alias = prefix_dot
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .last()
            .unwrap_or("")
            .trim();
        let alias_start = sel_rel + 6 + prefix_dot.len().saturating_sub(alias.len());
        (alias_start, if alias.is_empty() { None } else { Some(alias.to_owned()) })
    } else {
        (sel_rel + 6 + star_rel, None)
    };
    let replace_end_rel = sel_rel + 6 + star_rel + 1;

    let replacement = if alias_prefix.is_none()
        && xml.sql_fragments.iter().any(|f| f.id == "Base_Column_List")
    {
        "<include refid=\"Base_Column_List\"/>".to_owned()
    } else {
        let aliases = parse_sql_table_aliases(&stmt.raw_body);
        let tbl_name = if let Some(al) = &alias_prefix {
            aliases.get(&al.to_ascii_lowercase()).cloned()
        } else {
            aliases.values().next().cloned()
        }?;
        let tbl = model.resolve_table(&tbl_name)?;
        if tbl.columns.is_empty() {
            return None;
        }
        tbl.columns
            .iter()
            .map(|c| match &alias_prefix {
                Some(a) => format!("{a}.{}", c.name),
                None => c.name.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };

    Some(TextEdit {
        range: idx.range(doc_text, body_start + replace_start_rel, body_start + replace_end_rel),
        text: replacement,
    })
}

fn sync_params_to_mapper_method_edit(
    mapper_text: &str,
    method: &crate::model::MapperMethod,
    missing: &[String],
    is_kotlin: bool,
) -> Option<TextEdit> {
    if missing.is_empty() {
        return None;
    }
    let idx = LineIndex::new(mapper_text);
    let name_end = idx.offset(mapper_text, method.name_range.end)?;
    let full_end = idx.offset(mapper_text, method.full_range.end)?;
    if full_end <= name_end || full_end > mapper_text.len() {
        return None;
    }
    let sig_slice = &mapper_text[name_end..full_end];
    let open_rel = sig_slice.find('(')?;
    let close_rel = sig_slice[open_rel..].find(')').map(|p| open_rel + p)?;
    let close_abs = name_end + close_rel;
    let added = missing
        .iter()
        .map(|p| {
            if is_kotlin {
                format!("@Param(\"{p}\") {p}: String")
            } else {
                format!("@Param(\"{p}\") String {p}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let prefix = if mapper_text[name_end + open_rel + 1..close_abs].trim().is_empty() {
        ""
    } else {
        ", "
    };
    let pos = idx.position(mapper_text, close_abs);
    Some(TextEdit {
        range: Range::new(pos, pos),
        text: format!("{prefix}{added}"),
    })
}

fn read_doc_text(model: &MyBatisProjectModel, path: &str) -> Option<String> {
    model
        .raw_source_for(path)
        .map(str::to_owned)
        .or_else(|| read_doc_or_project_file(path))
}

fn read_doc_or_project_file(path: &str) -> Option<String> {
    host::project_of(path).and_then(|p| p.read_file(path).ok())
}

fn default_xml_path_for_mapper(mapper_path: &str, mapper_simple: &str) -> String {
    if let Some(idx) = mapper_path.find("/src/main/") {
        format!(
            "{}/src/main/resources/mapper/{mapper_simple}.xml",
            &mapper_path[..idx]
        )
    } else {
        format!("{mapper_simple}.xml")
    }
}

fn default_test_path_for_mapper(mapper_path: &str, mapper_simple: &str, is_kt: bool) -> String {
    let ext = if is_kt { "kt" } else { "java" };
    let lang_dir = if is_kt { "kotlin" } else { "java" };
    if let Some((prefix, rest)) = mapper_path
        .split_once("/src/main/java/")
        .or_else(|| mapper_path.split_once("/src/main/kotlin/"))
    {
        let dir = rest.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        if dir.is_empty() {
            format!("{prefix}/src/test/{lang_dir}/{mapper_simple}Test.{ext}")
        } else {
            format!("{prefix}/src/test/{lang_dir}/{dir}/{mapper_simple}Test.{ext}")
        }
    } else {
        format!("src/test/{lang_dir}/{mapper_simple}Test.{ext}")
    }
}

fn default_test_config_path_for_doc(doc_path: &str) -> String {
    if let Some(idx) = doc_path.find("/src/main/") {
        format!("{}/src/test/resources/mybatisTestConfiguration.xml", &doc_path[..idx])
    } else {
        "src/test/resources/mybatisTestConfiguration.xml".into()
    }
}

fn extract_member_call_at(before_caret: &str, line_start: usize) -> Option<(&str, &str, usize)> {
    let bytes = before_caret.as_bytes();
    let mut i = bytes.len();
    while i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
        i -= 1;
    }
    let partial = &before_caret[i..];
    let before_partial = before_caret[..i].trim_end();
    let before_dot = before_partial.strip_suffix('.')?.trim_end();
    let r_end = before_dot.len();
    let mut r_start = r_end;
    while r_start > 0
        && (before_dot.as_bytes()[r_start - 1].is_ascii_alphanumeric()
            || before_dot.as_bytes()[r_start - 1] == b'_')
    {
        r_start -= 1;
    }
    let recv = &before_dot[r_start..r_end];
    if recv.is_empty() || !recv.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') {
        return None;
    }
    Some((recv, partial, line_start + i))
}

fn infer_local_or_field_type(text: &str, var_name: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.contains(var_name) {
            continue;
        }
        // Kotlin: `val userMapper: UserMapper` / `private lateinit var userMapper: UserMapper`
        if let Some((lhs, rhs)) = trimmed.split_once(':') {
            let lhs_id = lhs
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .rfind(|s| !s.is_empty());
            if lhs_id == Some(var_name) {
                let ty = rhs
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '.')
                    .find(|s| !s.is_empty());
                if let Some(t) = ty {
                    return Some(t.to_owned());
                }
            }
        }
        // Java: `private final UserMapper userMapper;` or `UserMapper userMapper = ...;`
        let decl_part = trimmed.split('=').next().unwrap_or(trimmed).trim_end_matches(';').trim();
        let toks: Vec<&str> = decl_part
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ','))
            .filter(|s| !s.is_empty())
            .collect();
        if let Some(pos) = toks.iter().position(|t| *t == var_name)
            && pos > 0
        {
            let prev = toks[pos - 1].trim_end_matches(|c: char| c == '?' || c == '>');
            let base = prev.split('<').next().unwrap_or(prev);
            if !matches!(
                base,
                "var" | "val" | "final" | "private" | "protected" | "public" | "static" | "return"
            ) && base.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            {
                return Some(base.to_owned());
            }
        }
    }
    None
}

fn foreach_attr_quickfix(
    doc_text: &str,
    stmt: &crate::model::XmlStatement,
    at: Position,
) -> Option<(Range, String)> {
    let idx = LineIndex::new(doc_text);
    let bs = idx.offset(doc_text, stmt.body_range.start)?;
    let be = idx.offset(doc_text, stmt.body_range.end)?;
    if be <= bs || be > doc_text.len() {
        return None;
    }
    let body = &doc_text[bs..be];
    let mut pos = 0usize;
    while let Some(rel) = body[pos..].find("<foreach") {
        let abs_s = bs + pos + rel;
        let gt_rel = doc_text[abs_s..be].find('>')?;
        let abs_e = abs_s + gt_rel + 1;
        let r = idx.range(doc_text, abs_s, abs_e);
        if position_contains(r, at) || position_contains(stmt.full_range, at) {
            let tag = &doc_text[abs_s..abs_e];
            let has_coll = tag.contains("collection=");
            let has_item = tag.contains("item=");
            if !has_coll || !has_item {
                let close_suffix = if tag.ends_with("/>") { "/>" } else { ">" };
                let head = &tag[..tag.len() - close_suffix.len()];
                let mut fixed = head.trim_end().to_owned();
                if !has_coll {
                    fixed.push_str(" collection=\"list\"");
                }
                if !has_item {
                    fixed.push_str(" item=\"item\"");
                }
                fixed.push_str(close_suffix);
                return Some((r, fixed));
            }
        }
        pos += rel + 8;
    }
    None
}

fn raw_where_to_tag_quickfix(
    doc_text: &str,
    stmt: &crate::model::XmlStatement,
    at: Position,
) -> Option<(Range, String)> {
    let idx = LineIndex::new(doc_text);
    let bs = idx.offset(doc_text, stmt.body_range.start)?;
    let be = idx.offset(doc_text, stmt.body_range.end)?;
    if be <= bs || be > doc_text.len() {
        return None;
    }
    let body = &doc_text[bs..be];
    let bytes = body.as_bytes();
    let mut pos = 0usize;
    let mut in_where = 0usize;
    while pos < bytes.len() {
        if bytes[pos] == b'<' {
            let rest = &body[pos..];
            if rest.starts_with("<!--") {
                if let Some(end) = rest[4..].find("-->") {
                    pos += 4 + end + 3;
                    continue;
                }
                break;
            }
            if rest.starts_with("<![CDATA[") {
                if let Some(end) = rest[9..].find("]]>") {
                    pos += 9 + end + 3;
                    continue;
                }
                break;
            }
            if rest.starts_with("<where") {
                in_where += 1;
            } else if rest.starts_with("</where>") {
                in_where = in_where.saturating_sub(1);
            }
        } else if in_where == 0
            && bytes.get(pos..pos + 5).is_some_and(|s| s.eq_ignore_ascii_case(b"WHERE"))
        {
            let prev_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
            let next_ok = bytes.get(pos + 5).is_none_or(|b| !b.is_ascii_alphanumeric());
            if prev_ok && next_ok && body.is_char_boundary(pos) && body.is_char_boundary(pos + 5) {
                let after = body[pos + 5..].trim_start();
                let up_after = after.to_ascii_uppercase();
                let bad = after.starts_with("<if")
                    || up_after.starts_with("AND ")
                    || up_after.starts_with("OR ");
                if bad {
                    let abs_where_start = bs + pos;
                    let where_span_end = abs_where_start + 5;
                    let r = idx.range(doc_text, abs_where_start, where_span_end);
                    let tail_end_rel = body[pos + 5..]
                        .to_ascii_uppercase()
                        .find("ORDER BY")
                        .or_else(|| body[pos + 5..].to_ascii_uppercase().find("GROUP BY"))
                        .or_else(|| body[pos + 5..].to_ascii_uppercase().find("LIMIT"))
                        .map(|p| pos + 5 + p)
                        .unwrap_or(body.len());
                    if position_contains(stmt.full_range, at) || position_contains(r, at) {
                        let inner = body[pos + 5..tail_end_rel].trim();
                        let full_replace = idx.range(doc_text, abs_where_start, bs + tail_end_rel);
                        return Some((
                            full_replace,
                            format!("<where>\n            {inner}\n        </where>\n        "),
                        ));
                    }
                }
            }
        }
        pos += body[pos..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

fn select_missing_result_quickfix(
    model: &mut MyBatisProjectModel,
    xml: &XmlMapper,
    mapper: Option<&MapperInterface>,
    doc_text: &str,
    stmt: &crate::model::XmlStatement,
) -> Option<TextEdit> {
    let idx = LineIndex::new(doc_text);
    let s_start = idx.offset(doc_text, stmt.full_range.start)?;
    let open_end_rel = doc_text[s_start..].find('>')?;
    let insert_abs = s_start + open_end_rel;
    let pos = idx.position(doc_text, insert_abs);
    let attr = if xml.result_maps.iter().any(|r| r.id == "BaseResultMap") {
        " resultMap=\"BaseResultMap\"".to_owned()
    } else if let Some(first_rm) = xml.result_maps.first() {
        format!(" resultMap=\"{}\"", first_rm.id)
    } else if let Some(ent) = mapper
        .and_then(|m| m.entity_type.as_deref())
        .and_then(|et| model.resolve_entity(simple_name(et)))
    {
        format!(" resultType=\"{}\"", ent.fqn)
    } else {
        " resultType=\"java.util.Map\"".to_owned()
    };
    Some(TextEdit {
        range: Range::new(pos, pos),
        text: attr,
    })
}

pub fn provide_code_lenses(model: &mut MyBatisProjectModel, doc: &ProviderDoc) -> Vec<CodeLens> {
    let mut lenses = Vec::new();
    if doc.language == "xml" {
        if let Some(xml) = model.file_xml(&doc.path) {
            let mapper_opt = model.mappers_for_fqn(&xml.namespace).into_iter().next();
            for stmt in &xml.statements {
                lenses.push(CodeLens {
                    range: stmt.id_range,
                    title: "▶ Run Dynamic SQL".into(),
                    command: "evaluate-statement-at-caret".into(),
                    argument: Some(format!("{}#{}", xml.namespace, stmt.id)),
                });
                if let Some(mapper) = &mapper_opt
                    && let Some(method) = mapper.methods.iter().find(|m| m.name == stmt.id)
                {
                    lenses.push(CodeLens {
                        range: stmt.id_range,
                        title: format!("⇄ {}", mapper.simple_name),
                        command: "jump-to-counterpart".into(),
                        argument: Some(format!("java:{}#{}", mapper.path, method.line)),
                    });
                }
            }
        }
    } else if doc.language == "java" || doc.language == "kotlin" {
        if let Some(mapper) = model.file_mappers(&doc.path).first() {
            let xml_opt = model.xmls_for_namespace(&mapper.fqn).into_iter().next();
            for method in &mapper.methods {
                if method.is_default_method {
                    continue;
                }
                let matched_stmt = xml_opt
                    .as_ref()
                    .and_then(|x| {
                        x.statements
                            .iter()
                            .find(|s| s.id == method.name)
                            .map(|s| (&x.path, s.line))
                    });
                if let Some((xml_path, stmt_line)) = matched_stmt {
                    lenses.push(CodeLens {
                        range: method.name_range,
                        title: "⇄ XML".into(),
                        command: "jump-to-counterpart".into(),
                        argument: Some(format!("xml:{xml_path}#{stmt_line}")),
                    });
                } else if method.sql_annotation.is_none() {
                    lenses.push(CodeLens {
                        range: method.name_range,
                        title: "+ Generate SQL".into(),
                        command: "generate-sql-from-method".into(),
                        argument: Some(method.name.clone()),
                    });
                }
                lenses.push(CodeLens {
                    range: method.name_range,
                    title: "🧪 TestCase".into(),
                    command: "generate-testcase".into(),
                    argument: Some(method.name.clone()),
                });
            }
        }
    }
    lenses
}

pub fn provide_type_definition(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> Vec<Location> {
    if doc.language != "xml" {
        return Vec::new();
    }
    let idx = LineIndex::new(&doc.text);
    let Some(offset) = idx.offset(&doc.text, at) else {
        return Vec::new();
    };
    let line_start = doc.text[..offset].rfind('\n').map(|n| n + 1).unwrap_or(0);
    let line_end = doc.text[offset..]
        .find('\n')
        .map(|n| offset + n)
        .unwrap_or(doc.text.len());
    let line = &doc.text[line_start..line_end];
    let col_off = offset.saturating_sub(line_start);

    for attr in ["resultType=\"", "parameterType=\"", "ofType=\"", "javaType=\"", "type=\""] {
        let mut pos = 0usize;
        while let Some(rel) = line[pos..].find(attr) {
            let val_start = pos + rel + attr.len();
            let Some(end_rel) = line[val_start..].find('"') else {
                break;
            };
            let val_end = val_start + end_rel;
            if col_off >= val_start && col_off <= val_end {
                let val = line[val_start..val_end].trim();
                if let Some(ent) = model.resolve_entity(val) {
                    return vec![Location {
                        path: ent.path,
                        range: ent.name_range,
                    }];
                }
            }
            pos = val_end + 1;
        }
    }
    Vec::new()
}

pub fn provide_spring_config_completions(
    doc: &ProviderDoc,
    idx: &LineIndex,
    offset: usize,
) -> Vec<CompletionItem> {
    let file_low = doc
        .path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(&doc.path)
        .to_ascii_lowercase();
    if !file_low.contains("application")
        && !file_low.contains("bootstrap")
        && !file_low.contains("mybatis")
    {
        return Vec::new();
    }

    let is_props = doc.language == "properties";
    let line_start = doc.text[..offset].rfind('\n').map(|n| n + 1).unwrap_or(0);
    let before = &doc.text[line_start..offset];
    let typed = before.trim_start().to_ascii_lowercase();
    let rep_start = line_start + (before.len() - before.trim_start().len());
    let replace_range = idx.range(&doc.text, rep_start, offset);

    let keys: &[(&str, &str, &str)] = &[
        (
            "mybatis.mapper-locations",
            "classpath*:/mapper/**/*.xml",
            "Ant-style locations for MyBatis XML mapper files",
        ),
        (
            "mybatis.type-aliases-package",
            "com.example.entity",
            "Packages scanned for MyBatis type aliases",
        ),
        (
            "mybatis.config-location",
            "classpath:mybatis-config.xml",
            "Path to standalone mybatis-config.xml",
        ),
        (
            "mybatis.configuration.map-underscore-to-camel-case",
            "true",
            "Automatically map snake_case DB columns to camelCase properties",
        ),
        (
            "mybatis.configuration.log-impl",
            "org.apache.ibatis.logging.stdout.StdOutImpl",
            "Print MyBatis Preparing/Parameters SQL logs to console",
        ),
        (
            "mybatis.configuration.call-setters-on-nulls",
            "true",
            "Call setters when DB column value is NULL",
        ),
        (
            "mybatis-plus.mapper-locations",
            "classpath*:/mapper/**/*.xml",
            "MyBatis-Plus XML mapper locations",
        ),
        (
            "mybatis-plus.type-aliases-package",
            "com.example.entity",
            "MyBatis-Plus entity packages",
        ),
        (
            "mybatis-plus.global-config.db-config.id-type",
            "auto",
            "Primary key strategy: auto, assign_id, assign_uuid, input",
        ),
        (
            "mybatis-plus.global-config.db-config.logic-delete-field",
            "deleted",
            "MyBatis-Plus logical delete field name",
        ),
        (
            "mybatis-plus.global-config.db-config.table-prefix",
            "t_",
            "Default table name prefix for MyBatis-Plus entities",
        ),
        (
            "mybatis-plus.configuration.log-impl",
            "org.apache.ibatis.logging.stdout.StdOutImpl",
            "Print MyBatis-Plus SQL logs to console",
        ),
        (
            "mybatis-flex.mapper-locations",
            "classpath*:/mapper/**/*.xml",
            "MyBatis-Flex XML mapper locations",
        ),
        (
            "mybatis-flex.configuration.map-underscore-to-camel-case",
            "true",
            "MyBatis-Flex snake_case to camelCase mapping",
        ),
    ];

    let mut out = Vec::new();
    for (order, (key, sample, desc)) in keys.iter().enumerate() {
        let leaf = key.rsplit('.').next().unwrap_or(key);
        if !typed.is_empty()
            && !key.contains(&typed)
            && !leaf.contains(&typed)
        {
            continue;
        }
        let mut it = CompletionItem::new(key, CompletionKind::Property);
        it.insert_text = if is_props {
            format!("{key}={sample}")
        } else {
            format!("{key}: {sample}")
        };
        it.replace = Some(replace_range);
        it.detail = Some((*desc).into());
        it.sort_text = Some(format!("{order:03}"));
        out.push(it);
    }
    out
}

fn fix_single_char_ognl(expr: &str) -> String {
    let chars: Vec<char> = expr.chars().collect();
    let mut out = String::with_capacity(expr.len() + 16);
    let mut i = 0usize;
    while i < chars.len() {
        if i + 2 < chars.len() && chars[i] == '\'' && chars[i + 1] != '\'' && chars[i + 2] == '\'' {
            out.push('\'');
            out.push(chars[i + 1]);
            out.push('\'');
            out.push_str(".toString()");
            i += 3;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn camel_name_from_mapper(mapper_name: &str) -> String {
    let base = mapper_name
        .trim_end_matches("Mapper")
        .trim_end_matches("Dao");
    crate::text_util::camel_to_snake(base)
}

fn infer_table_name_from_entity_text(path: &str, text: &str) -> Option<String> {
    for pat in ["@TableName(\"", "@Table(name = \"", "@Table(name=\""] {
        if let Some(pos) = text.find(pat) {
            let start = pos + pat.len();
            if let Some(end) = text[start..].find('"') {
                let tbl = text[start..start + end].trim();
                if !tbl.is_empty() {
                    return Some(tbl.to_owned());
                }
            }
        }
    }
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
    let snake = crate::text_util::camel_to_snake(stem);
    (!snake.is_empty()).then_some(snake)
}

pub fn resolve_mybatis_code_action(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    action: &CodeAction,
) -> Result<CodeAction, Error> {
    if !action.edits.is_empty() {
        return Ok(action.clone());
    }
    let Some(data) = action.data.as_deref() else {
        return Ok(action.clone());
    };

    if let Some(coords) = data.strip_prefix("extract-sql-custom:") {
        let parts: Vec<u32> = coords
            .split(':')
            .filter_map(|s| s.parse::<u32>().ok())
            .collect();
        if parts.len() != 4 {
            return Err(Error::Invalid("Malformed extract-sql selection data".into()));
        }
        let sel = Range::new(
            Position::new(parts[0], parts[1]),
            Position::new(parts[2], parts[3]),
        );
        let xml = model
            .file_xml(&doc.path)
            .cloned()
            .ok_or_else(|| Error::NotFound("Current XML mapper not indexed".into()))?;
        let idx = LineIndex::new(&doc.text);
        let s_off = idx
            .offset(&doc.text, sel.start)
            .ok_or_else(|| Error::Invalid("Selection start out of bounds".into()))?;
        let e_off = idx
            .offset(&doc.text, sel.end)
            .ok_or_else(|| Error::Invalid("Selection end out of bounds".into()))?;
        if e_off <= s_off {
            return Err(Error::Cancelled);
        }
        let selected = doc.text[s_off..e_off].trim().to_owned();
        if selected.is_empty() {
            return Err(Error::Cancelled);
        }
        let frag_id = host::input("MyBatis <sql> fragment id", Some("Base_Column_List"))?
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or(Error::Cancelled)?;
        let frag_xml = format!("    <sql id=\"{frag_id}\">\n        {selected}\n    </sql>");
        let insert_edit = insert_xml_statement_edit(&doc.text, &xml, &frag_xml)
            .ok_or_else(|| Error::Invalid("Missing </mapper> closing tag".into()))?;
        let mut out = action.clone();
        out.edits = vec![(
            doc.path.clone(),
            vec![
                TextEdit {
                    range: sel,
                    text: format!("<include refid=\"{frag_id}\"/>"),
                },
                insert_edit,
            ],
        )];
        return Ok(out);
    }

    if let Some(spec) = data.strip_prefix("gen-xml-style:") {
        let (mapper_fqn, method_name) = spec
            .split_once("::")
            .ok_or_else(|| Error::Invalid("Malformed XML style data".into()))?;
        let mapper = model
            .file_mappers(&doc.path)
            .iter()
            .find(|m| m.fqn == mapper_fqn)
            .cloned()
            .or_else(|| model.file_mappers(&doc.path).first().cloned())
            .ok_or_else(|| Error::NotFound("Current Mapper interface not indexed".into()))?;
        let xml = model
            .xmls_for_namespace(&mapper.fqn)
            .into_iter()
            .next()
            .cloned()
            .ok_or_else(|| Error::NotFound("Linked XML mapper not found".into()))?;
        let items = [
            PickItem::new("dynamic-if", "Dynamic SQL (<where>/<if test> clauses)"),
            PickItem::new("static-no-if", "Static SQL (direct WHERE parameters)"),
            PickItem::new("minimal-stub", "Minimal <select> stub"),
        ];
        let pick_line = mapper
            .methods
            .iter()
            .find(|m| m.name == method_name)
            .map(|m| m.line)
            .unwrap_or(mapper.line);
        let style = host::pick_at("Choose XML SQL generation style", &doc.path, pick_line, &items)
            .or_else(|_| host::pick("Choose XML SQL generation style", &items))?
            .ok_or(Error::Cancelled)?;
        let entity = mapper
            .entity_type
            .as_deref()
            .and_then(|et| model.resolve_entity(et));
        let table = entity
            .as_ref()
            .and_then(|e| model.resolve_table(&e.table_name));
        let stmt_xml = match style.as_str() {
            "dynamic-if" => generate_sql_from_method_name(
                method_name,
                entity.as_ref(),
                table.as_ref(),
                true,
            )
            .map(|g| g.xml_statement),
            "static-no-if" => generate_sql_from_method_name(
                method_name,
                entity.as_ref(),
                table.as_ref(),
                false,
            )
            .map(|g| g.xml_statement),
            _ => None,
        }
        .unwrap_or_else(|| {
            let tbl_name = table
                .as_ref()
                .map(|t| t.name.as_str())
                .unwrap_or("table_name");
            format!(
                "    <select id=\"{method_name}\" resultMap=\"BaseResultMap\">\n        SELECT * FROM {tbl_name}\n    </select>"
            )
        });
        let xml_text = read_doc_text(model, &xml.path)
            .ok_or_else(|| Error::NotFound("Linked XML source unavailable".into()))?;
        let edit = insert_xml_statement_edit(&xml_text, &xml, &stmt_xml)
            .ok_or_else(|| Error::Invalid("Missing </mapper> in XML file".into()))?;
        let mut out = action.clone();
        out.edits = vec![(xml.path.clone(), vec![edit])];
        return Ok(out);
    }

    Ok(action.clone())
}

pub fn provide_signature_help(
    _model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> Option<SignatureHelp> {
    let idx = LineIndex::new(&doc.text);
    let offset = idx.offset(&doc.text, at)?;
    let line_start = doc.text[..offset].rfind('\n').map(|n| n + 1).unwrap_or(0);
    let before = &doc.text[line_start..offset];

    if doc.language == "xml" {
        let open_pos = before.rfind("#{").or_else(|| before.rfind("${"))?;
        if before[open_pos..].contains('}') {
            return None;
        }
        let inside = &before[open_pos + 2..];
        let active_param = inside.matches(',').count().min(3) as u32;
        return Some(SignatureHelp {
            signatures: vec![Signature {
                label: "#{property, jdbcType=VARCHAR, javaType=String, typeHandler=...}".into(),
                documentation: Some(
                    "MyBatis parameter placeholder syntax with optional JDBC type, Java type, and TypeHandler attributes."
                        .into(),
                ),
                parameters: vec![
                    Parameter {
                        label: ParameterLabel::Text("property".into()),
                        documentation: Some("Mapper parameter name or nested property path".into()),
                    },
                    Parameter {
                        label: ParameterLabel::Text("jdbcType=VARCHAR".into()),
                        documentation: Some("Explicit JDBC type (VARCHAR, BIGINT, TIMESTAMP, etc.)".into()),
                    },
                    Parameter {
                        label: ParameterLabel::Text("javaType=String".into()),
                        documentation: Some("Target Java class FQN or TypeAlias".into()),
                    },
                    Parameter {
                        label: ParameterLabel::Text("typeHandler=...".into()),
                        documentation: Some("Custom or built-in MyBatis TypeHandler".into()),
                    },
                ],
            }],
            active_signature: 0,
            active_parameter: active_param,
        });
    }

    if doc.language == "java" || doc.language == "kotlin" {
        let open_paren = before.rfind('(')?;
        if before[open_paren..].contains(')') {
            return None;
        }
        let method_part = before[..open_paren].trim_end();
        let dot_pos = method_part.rfind('.')?;
        let method_name = method_part[dot_pos + 1..].trim();
        let args_before = &before[open_paren + 1..];
        let comma_count = args_before.matches(',').count() as u32;

        if WRAPPER_COLUMN_METHODS.contains(&method_name) {
            let (label, params) = if method_name == "between" || method_name == "notBetween" {
                (
                    format!("{method_name}(String column, Object val1, Object val2)"),
                    vec![
                        Parameter {
                            label: ParameterLabel::Text("String column".into()),
                            documentation: Some("Database column name on the target entity table".into()),
                        },
                        Parameter {
                            label: ParameterLabel::Text("Object val1".into()),
                            documentation: Some("Lower bound value".into()),
                        },
                        Parameter {
                            label: ParameterLabel::Text("Object val2".into()),
                            documentation: Some("Upper bound value".into()),
                        },
                    ],
                )
            } else {
                (
                    format!("{method_name}(boolean condition, String column, Object val)"),
                    vec![
                        Parameter {
                            label: ParameterLabel::Text("boolean condition".into()),
                            documentation: Some("Optional guard; omit for unconditional 2-arg call".into()),
                        },
                        Parameter {
                            label: ParameterLabel::Text("String column".into()),
                            documentation: Some("Database column name on the target entity table".into()),
                        },
                        Parameter {
                            label: ParameterLabel::Text("Object val".into()),
                            documentation: Some("Comparison / assigned value".into()),
                        },
                    ],
                )
            };
            let active = comma_count.min(params.len().saturating_sub(1) as u32);
            return Some(SignatureHelp {
                signatures: vec![Signature {
                    label,
                    documentation: Some("MyBatis-Plus / MyBatis-Flex QueryWrapper/UpdateWrapper predicate".into()),
                    parameters: params,
                }],
                active_signature: 0,
                active_parameter: active,
            });
        }
    }

    None
}

pub fn provide_selection_ranges(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> Vec<Range> {
    if doc.language != "xml" {
        return Vec::new();
    }
    let Some(xml) = model.file_xml(&doc.path) else {
        return Vec::new();
    };
    let idx = LineIndex::new(&doc.text);
    let doc_range = idx.range(&doc.text, 0, doc.text.len());
    let mut ranges = Vec::new();

    for stmt in &xml.statements {
        if !position_contains(stmt.full_range, at) {
            continue;
        }
        for p in &stmt.params {
            if position_contains(p.inner_range, at) {
                ranges.push(p.inner_range);
            }
            if position_contains(p.range, at) {
                ranges.push(p.range);
            }
        }
        for inc in &stmt.includes {
            if position_contains(inc.range, at) {
                ranges.push(inc.range);
            }
        }
        for og in &stmt.ognl_exprs {
            if position_contains(og.range, at) {
                ranges.push(og.range);
            }
        }
        if position_contains(stmt.id_range, at) {
            ranges.push(stmt.id_range);
        }
        if position_contains(stmt.body_range, at) {
            ranges.push(stmt.body_range);
        }
        ranges.push(stmt.full_range);
    }
    for rm in &xml.result_maps {
        if position_contains(rm.full_range, at) {
            if position_contains(rm.id_range, at) {
                ranges.push(rm.id_range);
            }
            ranges.push(rm.full_range);
        }
    }
    for frag in &xml.sql_fragments {
        if position_contains(frag.full_range, at) {
            if position_contains(frag.id_range, at) {
                ranges.push(frag.id_range);
            }
            ranges.push(frag.full_range);
        }
    }
    ranges.push(doc_range);

    let span = |r: Range| {
        let lines = (r.end.line.saturating_sub(r.start.line)) as u64;
        lines * 1_000_000 + (r.end.character as i64 - r.start.character as i64).unsigned_abs()
    };
    ranges.sort_by_key(|r| span(*r));
    ranges.dedup();
    ranges
}

#[allow(dead_code)]
fn _unused_types_guard(_: (&EntityClass, &MapperInterface, &XmlMapper)) {}

fn is_valid_mybatis_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn advance_position(mut pos: Position, slice: &str) -> Position {
    for ch in slice.chars() {
        if ch == '\n' {
            pos.line = pos.line.saturating_add(1);
            pos.character = 0;
        } else if ch != '\r' {
            pos.character = pos.character.saturating_add(ch.len_utf16() as u32);
        }
    }
    pos
}

fn sub_range_in_span(base_start: Position, raw: &str, byte_start: usize, byte_end: usize) -> Range {
    let prefix = raw.get(..byte_start).unwrap_or("");
    let segment = raw.get(byte_start..byte_end).unwrap_or("");
    let start_pos = advance_position(base_start, prefix);
    let end_pos = advance_position(start_pos, segment);
    Range::new(start_pos, end_pos)
}

fn param_root_range(param: &crate::model::ParamRef) -> Range {
    let root_ident = strip_index_brackets(&param.root_name);
    let root_utf16 = root_ident.encode_utf16().count() as u32;
    let end_char = if param.inner_range.start.line == param.inner_range.end.line {
        param
            .inner_range
            .start
            .character
            .saturating_add(root_utf16)
            .min(param.inner_range.end.character)
    } else {
        param.inner_range.start.character.saturating_add(root_utf16)
    };
    Range::new(
        param.inner_range.start,
        Position::new(param.inner_range.start.line, end_char),
    )
}

fn is_var_shadowed(foreach_vars: &[String], bind_vars: &[String], name: &str) -> bool {
    foreach_vars.iter().any(|v| v == name) || bind_vars.iter().any(|v| v == name)
}

fn check_var_capture(
    foreach_vars: &[String],
    bind_vars: &[String],
    maybe_bind_vars: &[String],
    new_name: &str,
    context: &str,
) -> Result<(), Error> {
    if is_var_shadowed(foreach_vars, bind_vars, new_name)
        || maybe_bind_vars.iter().any(|v| v == new_name)
    {
        return Err(Error::Invalid(format!(
            "Cannot rename parameter to `{new_name}`: it would be captured by local dynamic variable `{new_name}` in {context}"
        )));
    }
    Ok(())
}

fn check_param_brackets_safe(param: &crate::model::ParamRef, old_name: &str) -> Result<(), Error> {
    let inner = param
        .raw
        .trim()
        .strip_prefix("#{")
        .or_else(|| param.raw.trim().strip_prefix("${"))
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or("");
    let expr_part = inner.split(',').next().unwrap_or(inner).trim();
    if !expr_part.contains('[') {
        return Ok(());
    }
    let bytes = expr_part.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'[' {
            let mut depth = 1i32;
            let content_start = i + 1;
            let mut j = content_start;
            let mut inner_quote: Option<u8> = None;
            while j < bytes.len() && depth > 0 {
                let jb = bytes[j];
                if let Some(iq) = inner_quote {
                    if jb == b'\\' {
                        j += 2;
                        continue;
                    }
                    if jb == iq {
                        inner_quote = None;
                    }
                } else if jb == b'\'' || jb == b'"' {
                    inner_quote = Some(jb);
                } else if jb == b'[' {
                    depth += 1;
                } else if jb == b']' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if depth != 0 {
                return Err(Error::Invalid(format!(
                    "Cannot safely rename parameter `{old_name}`: unclosed bracket in `{expr_part}`"
                )));
            }
            let bracket_inner = expr_part[content_start..j].trim();
            let is_literal_index = bracket_inner.bytes().all(|cb| cb.is_ascii_digit())
                || (bracket_inner.len() >= 2
                    && ((bracket_inner.starts_with('\'') && bracket_inner.ends_with('\''))
                        || (bracket_inner.starts_with('"') && bracket_inner.ends_with('"'))));
            if !is_literal_index {
                match analyze_ognl_bound_identifiers(bracket_inner) {
                    OgnlBindingAnalysis::Unsafe(reason) => {
                        return Err(Error::Invalid(format!(
                            "Cannot safely rename parameter `{old_name}`: {reason} in `{expr_part}`"
                        )));
                    }
                    OgnlBindingAnalysis::Complete(occs) => {
                        if occs.iter().any(|o| o.name == old_name) {
                            return Err(Error::Invalid(format!(
                                "Cannot safely rename parameter `{old_name}`: dynamic bracket reference in `{expr_part}`"
                            )));
                        }
                    }
                }
            }
            i = j + 1;
            continue;
        }
        i += 1;
    }
    Ok(())
}

fn verify_include_safe_for_param_rename(
    model: &MyBatisProjectModel,
    current_ns: &str,
    refid: &str,
    old_name: &str,
    visited: &mut std::collections::BTreeSet<String>,
) -> Result<(), Error> {
    if refid.contains("${") || refid.contains("#{") {
        return Err(Error::Invalid(format!(
            "Cannot safely rename parameter `{old_name}`: dynamic `<include refid=\"{refid}\"/>`"
        )));
    }
    let (target_ns, frag_id) = match refid.rsplit_once('.') {
        Some((ns, id)) => (ns, id),
        None => (current_ns, refid),
    };
    let visit_key = format!("{target_ns}::{frag_id}");
    if !visited.insert(visit_key) {
        return Ok(());
    }
    let mut found_body: Option<String> = None;
    for xml in model.xmls_for_namespace(target_ns) {
        if let Some(frag) = xml.sql_fragments.iter().find(|f| f.id == frag_id) {
            found_body = Some(frag.body.clone());
            break;
        }
    }
    let Some(body) = found_body else {
        return Err(Error::Invalid(format!(
            "Cannot safely rename parameter `{old_name}`: unresolved `<include refid=\"{refid}\"/>`"
        )));
    };
    let (params, includes, ognl_exprs, unsafe_reason) = scan_xml_fragment_body(&body);
    if let Some(reason) = unsafe_reason {
        return Err(Error::Invalid(format!(
            "Cannot safely rename parameter `{old_name}` in `<sql id=\"{frag_id}\">`: {reason}"
        )));
    }
    for param in &params {
        let root_ident = strip_index_brackets(&param.root_name);
        if root_ident == "_parameter" {
            return Err(Error::Invalid(format!(
                "Cannot safely rename parameter `{old_name}`: included fragment `{frag_id}` uses `_parameter`"
            )));
        }
        check_param_brackets_safe(param, old_name)?;
        if root_ident == old_name
            && !is_var_shadowed(&param.in_foreach_vars, &param.in_bind_vars, old_name)
        {
            return Err(Error::Invalid(format!(
                "Cannot safely rename parameter `{old_name}`: referenced inside included fragment `<sql id=\"{frag_id}\">`"
            )));
        }
    }
    for ognl in &ognl_exprs {
        match analyze_ognl_bound_identifiers(&ognl.expr) {
            OgnlBindingAnalysis::Unsafe(reason) => {
                return Err(Error::Invalid(format!(
                    "Cannot safely rename parameter `{old_name}` in `<sql id=\"{frag_id}\">`: {reason}"
                )));
            }
            OgnlBindingAnalysis::Complete(occs) => {
                if occs.iter().any(|o| o.name == old_name)
                    && !is_var_shadowed(&ognl.in_foreach_vars, &ognl.in_bind_vars, old_name)
                {
                    return Err(Error::Invalid(format!(
                        "Cannot safely rename parameter `{old_name}`: OGNL reference inside included fragment `<sql id=\"{frag_id}\">`"
                    )));
                }
            }
        }
    }
    for inc in &includes {
        verify_include_safe_for_param_rename(model, target_ns, &inc.refid, old_name, visited)?;
    }
    Ok(())
}

fn validate_mapper_method_for_param_rename(
    mapper: &MapperInterface,
    method: &crate::model::MapperMethod,
    old_name: &str,
    new_name: &str,
) -> Result<Range, Error> {
    if mapper.methods.iter().filter(|m| m.name == method.name).count() > 1 {
        return Err(Error::Invalid(format!(
            "Cannot safely rename parameter `{old_name}`: mapper method `{}` is overloaded",
            method.name
        )));
    }
    if method.sql_annotation.is_some() {
        return Err(Error::Invalid(format!(
            "Cannot safely rename parameter `{old_name}`: inline SQL annotation on `{}` is not supported for safe rename",
            method.name
        )));
    }
    let mut matching_ann_range: Option<Range> = None;
    for mp in &method.params {
        if mp.param_annotation.as_deref() == Some(old_name) {
            matching_ann_range = mp.param_annotation_range;
        } else if mp.effective_mybatis_name() == new_name
            || mp.param_annotation.as_deref() == Some(new_name)
        {
            return Err(Error::Invalid(format!(
                "Cannot rename parameter `{old_name}` to `{new_name}`: collides with another parameter on `{}`",
                method.name
            )));
        }
    }
    matching_ann_range.ok_or_else(|| {
        Error::Invalid(format!(
            "Cannot safely rename parameter `{old_name}`: missing `@Param(\"{old_name}\")` declaration on mapper method `{}`",
            method.name
        ))
    })
}

fn push_unique_rename_edit(
    edits_by_file: &mut std::collections::BTreeMap<String, Vec<TextEdit>>,
    path: &str,
    range: Range,
    text: String,
) {
    let list = edits_by_file.entry(path.to_owned()).or_default();
    if !list.iter().any(|e| e.range == range) {
        list.push(TextEdit { range, text });
    }
}

/// Validates and returns the renameable MyBatis symbol range + placeholder at `at` (API 1.21 `rename-provider`).
pub fn provide_prepare_rename(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> Option<PrepareRename> {
    if doc.language == "java" || doc.language == "kotlin" {
        for mapper in model.file_mappers(&doc.path) {
            for method in &mapper.methods {
                if position_contains(method.name_range, at) {
                    return Some(PrepareRename {
                        range: method.name_range,
                        placeholder: Some(method.name.clone()),
                    });
                }
                for param in &method.params {
                    if let (Some(ann), Some(ann_range)) =
                        (&param.param_annotation, param.param_annotation_range)
                        && position_contains(ann_range, at)
                    {
                        return Some(PrepareRename {
                            range: ann_range,
                            placeholder: Some(ann.clone()),
                        });
                    }
                }
            }
        }
        return None;
    }

    if doc.language == "xml" {
        let xml = model.file_xml(&doc.path)?;
        for stmt in &xml.statements {
            if position_contains(stmt.id_range, at) {
                return Some(PrepareRename {
                    range: stmt.id_range,
                    placeholder: Some(stmt.id.clone()),
                });
            }
            for inc in &stmt.includes {
                if position_contains(inc.range, at) {
                    let placeholder = inc
                        .refid
                        .rsplit_once('.')
                        .map(|(_, id)| id.to_owned())
                        .unwrap_or_else(|| inc.refid.clone());
                    return Some(PrepareRename {
                        range: inc.range,
                        placeholder: Some(placeholder),
                    });
                }
            }
            if let (Some(rm_id), Some(rm_range)) = (&stmt.result_map, stmt.result_map_range)
                && position_contains(rm_range, at)
            {
                return Some(PrepareRename {
                    range: rm_range,
                    placeholder: Some(rm_id.clone()),
                });
            }
            for param in &stmt.params {
                let root_ident = strip_index_brackets(&param.root_name);
                if !root_ident.is_empty()
                    && !is_var_shadowed(&param.in_foreach_vars, &param.in_bind_vars, root_ident)
                {
                    let rr = param_root_range(param);
                    if position_contains(rr, at) {
                        return Some(PrepareRename {
                            range: rr,
                            placeholder: Some(root_ident.to_owned()),
                        });
                    }
                }
            }
            for ognl in &stmt.ognl_exprs {
                if position_contains(ognl.range, at)
                    && let OgnlBindingAnalysis::Complete(occs) =
                        analyze_ognl_bound_identifiers(&ognl.expr)
                {
                    for occ in occs {
                        if !is_var_shadowed(&ognl.in_foreach_vars, &ognl.in_bind_vars, &occ.name)
                            && !ognl.maybe_bind_vars.iter().any(|v| v == &occ.name)
                        {
                            let occ_range = sub_range_in_span(
                                ognl.range.start,
                                &ognl.expr,
                                occ.byte_start,
                                occ.byte_end,
                            );
                            if position_contains(occ_range, at) {
                                return Some(PrepareRename {
                                    range: occ_range,
                                    placeholder: Some(occ.name),
                                });
                            }
                        }
                    }
                }
            }
        }
        for frag in &xml.sql_fragments {
            if position_contains(frag.id_range, at) {
                return Some(PrepareRename {
                    range: frag.id_range,
                    placeholder: Some(frag.id.clone()),
                });
            }
        }
        for rm in &xml.result_maps {
            if position_contains(rm.id_range, at) {
                return Some(PrepareRename {
                    range: rm.id_range,
                    placeholder: Some(rm.id.clone()),
                });
            }
            if let (Some(ext), Some(ext_range)) = (&rm.extends, rm.extends_range)
                && position_contains(ext_range, at)
            {
                return Some(PrepareRename {
                    range: ext_range,
                    placeholder: Some(ext.clone()),
                });
            }
        }
    }

    None
}

/// Computes synchronized cross-file Java/Kotlin Mapper ↔ XML rename edits (API 1.21 `rename-provider`).
pub fn provide_rename(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
    new_name: &str,
) -> Result<Vec<(String, Vec<TextEdit>)>, Error> {
    let trimmed = new_name.trim();
    if !is_valid_mybatis_ident(trimmed) {
        return Err(Error::Invalid(format!(
            "Invalid MyBatis identifier `{new_name}`; expected ASCII identifier [A-Za-z_][A-Za-z0-9_]*"
        )));
    }

    let mut edits_by_file: std::collections::BTreeMap<String, Vec<TextEdit>> =
        std::collections::BTreeMap::new();

    if doc.language == "java" || doc.language == "kotlin" {
        let mappers = model.file_mappers(&doc.path).to_vec();
        for mapper in &mappers {
            for method in &mapper.methods {
                if position_contains(method.name_range, at) {
                    rename_statement_pair(model, &mapper.fqn, &method.name, trimmed, &mut edits_by_file);
                    return Ok(edits_by_file.into_iter().collect());
                }
                for param in &method.params {
                    if let (Some(old_ann), Some(ann_range)) =
                        (&param.param_annotation, param.param_annotation_range)
                        && position_contains(ann_range, at)
                    {
                        if trimmed == old_ann {
                            return Ok(Vec::new());
                        }
                        validate_mapper_method_for_param_rename(mapper, method, old_ann, trimmed)?;
                        push_unique_rename_edit(
                            &mut edits_by_file,
                            &mapper.path,
                            ann_range,
                            trimmed.to_owned(),
                        );
                        rename_param_in_xmls(
                            model,
                            &mapper.fqn,
                            &method.name,
                            old_ann,
                            trimmed,
                            &mut edits_by_file,
                        )?;
                        return Ok(edits_by_file.into_iter().collect());
                    }
                }
            }
        }
        return Ok(Vec::new());
    }

    if doc.language == "xml"
        && let Some(xml) = model.file_xml(&doc.path).cloned()
    {
        for stmt in &xml.statements {
            if position_contains(stmt.id_range, at) {
                rename_statement_pair(model, &xml.namespace, &stmt.id, trimmed, &mut edits_by_file);
                return Ok(edits_by_file.into_iter().collect());
            }
            for inc in &stmt.includes {
                if position_contains(inc.range, at) {
                    let (target_ns, old_id) = match inc.refid.rsplit_once('.') {
                        Some((ns, id)) => (ns.to_owned(), id.to_owned()),
                        None => (xml.namespace.clone(), inc.refid.clone()),
                    };
                    rename_sql_fragment(model, &target_ns, &old_id, trimmed, &mut edits_by_file);
                    return Ok(edits_by_file.into_iter().collect());
                }
            }
            if let (Some(rm_id), Some(rm_range)) = (&stmt.result_map, stmt.result_map_range)
                && position_contains(rm_range, at)
            {
                rename_result_map_id(model, &xml.namespace, rm_id, trimmed, &mut edits_by_file);
                return Ok(edits_by_file.into_iter().collect());
            }
            let mut xml_target_param: Option<String> = None;
            for param in &stmt.params {
                let root_ident = strip_index_brackets(&param.root_name);
                if !root_ident.is_empty()
                    && !is_var_shadowed(&param.in_foreach_vars, &param.in_bind_vars, root_ident)
                {
                    let rr = param_root_range(param);
                    if position_contains(rr, at) {
                        xml_target_param = Some(root_ident.to_owned());
                        break;
                    }
                }
            }
            if xml_target_param.is_none() {
                for ognl in &stmt.ognl_exprs {
                    if position_contains(ognl.range, at)
                        && let OgnlBindingAnalysis::Complete(occs) =
                            analyze_ognl_bound_identifiers(&ognl.expr)
                    {
                        for occ in occs {
                            if !is_var_shadowed(
                                &ognl.in_foreach_vars,
                                &ognl.in_bind_vars,
                                &occ.name,
                            ) && !ognl.maybe_bind_vars.iter().any(|v| v == &occ.name)
                            {
                                let occ_range = sub_range_in_span(
                                    ognl.range.start,
                                    &ognl.expr,
                                    occ.byte_start,
                                    occ.byte_end,
                                );
                                if position_contains(occ_range, at) {
                                    xml_target_param = Some(occ.name);
                                    break;
                                }
                            }
                        }
                    }
                    if xml_target_param.is_some() {
                        break;
                    }
                }
            }
            if let Some(old_param) = xml_target_param {
                if trimmed == old_param {
                    return Ok(Vec::new());
                }
                let mut found_mapper_param = false;
                for mapper in model.mappers_for_fqn(&xml.namespace) {
                    if let Some(m) = mapper.methods.iter().find(|mm| mm.name == stmt.id) {
                        let ann_range = validate_mapper_method_for_param_rename(
                            mapper, m, &old_param, trimmed,
                        )?;
                        found_mapper_param = true;
                        push_unique_rename_edit(
                            &mut edits_by_file,
                            &mapper.path,
                            ann_range,
                            trimmed.to_owned(),
                        );
                    }
                }
                if !found_mapper_param {
                    return Err(Error::Invalid(format!(
                        "Cannot safely rename XML parameter `{old_param}`: no linked mapper method `{}.{}` with `@Param(\"{old_param}\")`",
                        xml.namespace, stmt.id
                    )));
                }
                rename_param_in_xmls(
                    model,
                    &xml.namespace,
                    &stmt.id,
                    &old_param,
                    trimmed,
                    &mut edits_by_file,
                )?;
                return Ok(edits_by_file.into_iter().collect());
            }
        }
        for frag in &xml.sql_fragments {
            if position_contains(frag.id_range, at) {
                rename_sql_fragment(model, &xml.namespace, &frag.id, trimmed, &mut edits_by_file);
                return Ok(edits_by_file.into_iter().collect());
            }
        }
        for rm in &xml.result_maps {
            if position_contains(rm.id_range, at) {
                rename_result_map_id(model, &xml.namespace, &rm.id, trimmed, &mut edits_by_file);
                return Ok(edits_by_file.into_iter().collect());
            }
            if let (Some(ext), Some(ext_range)) = (&rm.extends, rm.extends_range)
                && position_contains(ext_range, at)
            {
                rename_result_map_id(model, &xml.namespace, ext, trimmed, &mut edits_by_file);
                return Ok(edits_by_file.into_iter().collect());
            }
        }
    }

    Ok(edits_by_file.into_iter().collect())
}

fn rename_statement_pair(
    model: &mut MyBatisProjectModel,
    namespace: &str,
    old_id: &str,
    new_id: &str,
    edits_by_file: &mut std::collections::BTreeMap<String, Vec<TextEdit>>,
) {
    for mapper in model.mappers_for_fqn(namespace) {
        for m in &mapper.methods {
            if m.name == old_id {
                push_unique_rename_edit(edits_by_file, &mapper.path, m.name_range, new_id.to_owned());
            }
        }
    }
    let qualified_old = format!("{namespace}.{old_id}");
    let qualified_new = format!("{namespace}.{new_id}");
    for xml in model.all_xmls() {
        let same_ns = xml.namespace == namespace;
        if same_ns {
            for st in &xml.statements {
                if st.id == old_id {
                    push_unique_rename_edit(edits_by_file, &xml.path, st.id_range, new_id.to_owned());
                }
            }
        }
        for rm in &xml.result_maps {
            for nested in &rm.nested {
                if let (Some(sel), Some(sel_range)) = (&nested.select, nested.select_range) {
                    if same_ns && sel == old_id {
                        push_unique_rename_edit(edits_by_file, &xml.path, sel_range, new_id.to_owned());
                    } else if *sel == qualified_old {
                        push_unique_rename_edit(
                            edits_by_file,
                            &xml.path,
                            sel_range,
                            qualified_new.clone(),
                        );
                    }
                }
            }
        }
    }
}

fn rename_sql_fragment(
    model: &mut MyBatisProjectModel,
    namespace: &str,
    old_id: &str,
    new_id: &str,
    edits_by_file: &mut std::collections::BTreeMap<String, Vec<TextEdit>>,
) {
    let qualified_old = format!("{namespace}.{old_id}");
    let qualified_new = format!("{namespace}.{new_id}");
    for xml in model.all_xmls() {
        let same_ns = xml.namespace == namespace;
        if same_ns {
            for frag in &xml.sql_fragments {
                if frag.id == old_id {
                    push_unique_rename_edit(
                        edits_by_file,
                        &xml.path,
                        frag.id_range,
                        new_id.to_owned(),
                    );
                }
            }
        }
        for st in &xml.statements {
            for inc in &st.includes {
                if same_ns && inc.refid == old_id {
                    push_unique_rename_edit(edits_by_file, &xml.path, inc.range, new_id.to_owned());
                } else if !namespace.is_empty() && inc.refid == qualified_old {
                    push_unique_rename_edit(
                        edits_by_file,
                        &xml.path,
                        inc.range,
                        qualified_new.clone(),
                    );
                }
            }
        }
    }
}

fn rename_result_map_id(
    model: &MyBatisProjectModel,
    namespace: &str,
    old_id: &str,
    new_id: &str,
    edits_by_file: &mut std::collections::BTreeMap<String, Vec<TextEdit>>,
) {
    for xml in model.xmls_for_namespace(namespace) {
        for rm in &xml.result_maps {
            if rm.id == old_id {
                push_unique_rename_edit(edits_by_file, &xml.path, rm.id_range, new_id.to_owned());
            }
            if rm.extends.as_deref() == Some(old_id)
                && let Some(ext_range) = rm.extends_range
            {
                push_unique_rename_edit(edits_by_file, &xml.path, ext_range, new_id.to_owned());
            }
        }
        for st in &xml.statements {
            if st.result_map.as_deref() == Some(old_id)
                && let Some(rm_range) = st.result_map_range
            {
                push_unique_rename_edit(edits_by_file, &xml.path, rm_range, new_id.to_owned());
            }
        }
    }
}

fn rename_param_in_xmls(
    model: &MyBatisProjectModel,
    namespace: &str,
    stmt_id: &str,
    old_name: &str,
    new_name: &str,
    edits_by_file: &mut std::collections::BTreeMap<String, Vec<TextEdit>>,
) -> Result<(), Error> {
    let mut visited_includes = std::collections::BTreeSet::new();
    for xml in model.xmls_for_namespace(namespace) {
        for st in &xml.statements {
            if st.id != stmt_id {
                continue;
            }
            if let Some(reason) = &st.unsafe_dynamic_reason {
                return Err(Error::Invalid(format!(
                    "Cannot safely rename parameter `{old_name}` in `{stmt_id}`: {reason}"
                )));
            }
            if let Some(kp) = &st.key_property
                && kp
                    .split(',')
                    .map(str::trim)
                    .any(|part| strip_index_brackets(part.split('.').next().unwrap_or(part)) == old_name)
            {
                return Err(Error::Invalid(format!(
                    "Cannot safely rename parameter `{old_name}`: referenced in `keyProperty=\"{kp}\"`"
                )));
            }
            for sk in &st.select_keys {
                if sk
                    .key_property
                    .split(',')
                    .map(str::trim)
                    .any(|part| strip_index_brackets(part.split('.').next().unwrap_or(part)) == old_name)
                {
                    return Err(Error::Invalid(format!(
                        "Cannot safely rename parameter `{old_name}`: referenced in `<selectKey keyProperty=\"{}\">`",
                        sk.key_property
                    )));
                }
            }
            for inc in &st.includes {
                verify_include_safe_for_param_rename(
                    model,
                    &xml.namespace,
                    &inc.refid,
                    old_name,
                    &mut visited_includes,
                )?;
            }
            for param in &st.params {
                let root_ident = strip_index_brackets(&param.root_name);
                if root_ident == "_parameter" {
                    return Err(Error::Invalid(format!(
                        "Cannot safely rename parameter `{old_name}`: statement `{stmt_id}` uses implicit `_parameter`"
                    )));
                }
                check_param_brackets_safe(param, old_name)?;
                if root_ident == old_name {
                    if is_var_shadowed(&param.in_foreach_vars, &param.in_bind_vars, old_name) {
                        continue;
                    }
                    if param.maybe_bind_vars.iter().any(|v| v == old_name) {
                        return Err(Error::Invalid(format!(
                            "Cannot safely rename parameter `{old_name}`: `{}` may be shadowed by a conditional `<bind name=\"{old_name}\">`",
                            param.raw
                        )));
                    }
                    check_var_capture(
                        &param.in_foreach_vars,
                        &param.in_bind_vars,
                        &param.maybe_bind_vars,
                        new_name,
                        &param.raw,
                    )?;
                    push_unique_rename_edit(
                        edits_by_file,
                        &xml.path,
                        param_root_range(param),
                        new_name.to_owned(),
                    );
                }
            }
            for ognl in &st.ognl_exprs {
                match analyze_ognl_bound_identifiers(&ognl.expr) {
                    OgnlBindingAnalysis::Unsafe(reason) => {
                        return Err(Error::Invalid(format!(
                            "Cannot safely rename parameter `{old_name}` in `<{}>`: {reason}",
                            ognl.tag
                        )));
                    }
                    OgnlBindingAnalysis::Complete(occs) => {
                        for occ in occs {
                            if occ.name != old_name {
                                continue;
                            }
                            if is_var_shadowed(&ognl.in_foreach_vars, &ognl.in_bind_vars, old_name) {
                                continue;
                            }
                            if ognl.maybe_bind_vars.iter().any(|v| v == old_name) {
                                return Err(Error::Invalid(format!(
                                    "Cannot safely rename parameter `{old_name}`: OGNL `{}` may be shadowed by a conditional `<bind name=\"{old_name}\">`",
                                    ognl.expr
                                )));
                            }
                            check_var_capture(
                                &ognl.in_foreach_vars,
                                &ognl.in_bind_vars,
                                &ognl.maybe_bind_vars,
                                new_name,
                                &format!("<{} ...>", ognl.tag),
                            )?;
                            let range = sub_range_in_span(
                                ognl.range.start,
                                &ognl.expr,
                                occ.byte_start,
                                occ.byte_end,
                            );
                            push_unique_rename_edit(
                                edits_by_file,
                                &xml.path,
                                range,
                                new_name.to_owned(),
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Wraps MyBatis completions with opaque resolution tokens for lazy docs and additional edits (API 1.21).
pub fn provide_resolvable_completion_list(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> ResolvableCompletionList {
    let list = provide_completion_list(model, doc, at);
    let mapper_fqn = if doc.language == "java" || doc.language == "kotlin" {
        model.file_mappers(&doc.path).first().map(|m| m.fqn.clone())
    } else {
        None
    };

    let items = list
        .items
        .into_iter()
        .map(|item| {
            let data = if doc.language == "java" || doc.language == "kotlin" {
                match item.kind {
                    Some(CompletionKind::Method) => mapper_fqn
                        .as_deref()
                        .map(|fqn| format!("mb:method:{fqn}#{}", item.label))
                        .or_else(|| Some(format!("mb:method:#{}", item.label))),
                    Some(CompletionKind::Struct) => Some(format!("mb:table:{}", item.label)),
                    Some(CompletionKind::Field) => {
                        let tbl = item
                            .detail
                            .as_deref()
                            .and_then(|d| d.rsplit('(').next())
                            .map(|s| s.trim_end_matches(')').trim())
                            .filter(|s| !s.is_empty());
                        tbl.map(|t| format!("mb:col:{t}.{}", item.label))
                    }
                    _ => None,
                }
            } else if doc.language == "xml" {
                match item.kind {
                    Some(CompletionKind::Struct) => Some(format!("mb:table:{}", item.label)),
                    Some(CompletionKind::Reference) => Some(format!("mb:refid:{}#{}", doc.path, item.label)),
                    Some(CompletionKind::Class) => Some(format!("mb:xmlclass:{}#{}", doc.path, item.label)),
                    Some(CompletionKind::Field) => {
                        let tbl_col = item
                            .detail
                            .as_deref()
                            .and_then(|d| d.split_whitespace().next())
                            .filter(|s| s.contains('.'));
                        tbl_col.map(|tc| format!("mb:col:{tc}"))
                    }
                    _ => None,
                }
            } else {
                None
            };
            ResolvableCompletionItem { item, data }
        })
        .collect();

    ResolvableCompletionList {
        items,
        incomplete: list.incomplete,
    }
}

fn find_java_import_insert_position(text: &str) -> Position {
    let mut insert_line = 0u32;
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("package ") || trimmed.starts_with("import ") {
            insert_line = (idx as u32) + 1;
        }
    }
    Position::new(insert_line, 0)
}

/// Lazily enriches `detail`, `documentation`, and `additional_edits` for a focused completion item
/// (never mutating `label`, `insert_text`, or `replace`, matching API 1.21 `#8122` semantics).
pub fn resolve_completion_item(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    resolvable: ResolvableCompletionItem,
    semantic_summary: Option<&str>,
) -> CompletionItem {
    let mut out = resolvable.item;
    let Some(token) = resolvable.data else {
        if let Some(sem) = semantic_summary {
            out.documentation = Some(match out.documentation.take() {
                Some(prev) if !prev.trim().is_empty() => {
                    format!("{prev}\n\n---\n### Semantic Info (LSP)\n{sem}")
                }
                _ => format!("### Semantic Info (LSP)\n{sem}"),
            });
        }
        return out;
    };

    if let Some(rest) = token.strip_prefix("mb:method:") {
        let (mapper_fqn, raw_label) = rest.split_once('#').unwrap_or(("", rest));
        let method_stem = raw_label.split('(').next().unwrap_or(raw_label).trim();
        let mapper = if mapper_fqn.is_empty() {
            model.file_mappers(&doc.path).first().cloned()
        } else {
            model.mappers_for_fqn(mapper_fqn).into_iter().next().cloned()
        };
        let entity = mapper
            .as_ref()
            .and_then(|m| m.entity_type.as_deref())
            .and_then(|et| model.resolve_entity(et));
        let table = entity
            .as_ref()
            .and_then(|e| model.resolve_table(&e.table_name))
            .or_else(|| model.all_tables().into_iter().next());

        if let Some(generated) =
            generate_sql_from_method_name(method_stem, entity.as_ref(), table.as_ref(), true)
        {
            if out.detail.is_none() {
                out.detail = Some(format!("MyBatis method -> `{}` XML", generated.method_name));
            }
            out.documentation = Some(format!(
                "**MyBatisCodeHelperPro Method-Name SQL Preview**\n\nTable: `{}`\n\n```xml\n{}\n```",
                table.as_ref().map(|t| t.name.as_str()).unwrap_or("inferred_table"),
                generated.xml_statement.trim()
            ));
        }

        if doc.language == "java"
            && (out.insert_text.contains("List<") || out.label.starts_with("select") || out.label.starts_with("find"))
            && !doc.text.contains("import java.util.List;")
            && !doc.text.contains("import java.util.*;")
            && out.insert_text.contains("List<")
        {
            let pos = find_java_import_insert_position(&doc.text);
            out.additional_edits.push(TextEdit {
                range: Range::new(pos, pos),
                text: "import java.util.List;\n".into(),
            });
        }
    } else if let Some(table_name) = token.strip_prefix("mb:table:") {
        if let Some(tbl) = model.resolve_table(table_name) {
            let cols_md = tbl
                .columns
                .iter()
                .take(18)
                .map(|c| {
                    let pk = if c.is_pk { "PK" } else if c.nullable { "NULL" } else { "NOT NULL" };
                    let comment = if c.comment.is_empty() { "-" } else { c.comment.as_str() };
                    format!("| `{}` | `{}` | {} | {} |", c.name, c.sql_type, pk, comment)
                })
                .collect::<Vec<_>>()
                .join("\n");
            let truncated_note = if tbl.columns.len() > 18 {
                format!("\n\n_...and {} more columns_", tbl.columns.len() - 18)
            } else {
                String::new()
            };
            out.documentation = Some(format!(
                "**Table `{}`** ({}, {} columns)\n\n| Column | Type | Key/Null | Comment |\n|---|---|---|---|\n{}{}",
                tbl.name,
                tbl.dialect.as_str(),
                tbl.columns.len(),
                cols_md,
                truncated_note
            ));
        }
    } else if let Some(col_ref) = token.strip_prefix("mb:col:") {
        if let Some((table_name, col_name)) = col_ref.split_once('.')
            && let Some(tbl) = model.resolve_table(table_name)
            && let Some(col) = tbl.columns.iter().find(|c| c.name == col_name)
        {
            let comment = if col.comment.is_empty() {
                "None".to_owned()
            } else {
                col.comment.clone()
            };
            out.documentation = Some(format!(
                "**Column `{}.{}`**\n\n- SQL Type: `{}`\n- Java Field: `{}` (`{}`)\n- Nullable: `{}` | Primary Key: `{}`\n- Comment: {}",
                tbl.name,
                col.name,
                col.sql_type,
                col.java_field,
                col.java_type,
                col.nullable,
                col.is_pk,
                comment
            ));
        }
    } else if let Some(rest) = token.strip_prefix("mb:refid:") {
        if let Some((xml_path, frag_id)) = rest.split_once('#')
            && let Some(xml) = model.file_xml(xml_path)
            && let Some(frag) = xml.sql_fragments.iter().find(|f| f.id == frag_id)
        {
            out.documentation = Some(format!(
                "**`<sql id=\"{}\">`**\n\n```xml\n{}\n```",
                frag.id,
                frag.body.trim()
            ));
        }
    } else if let Some(rest) = token.strip_prefix("mb:xmlclass:") {
        if let Some((xml_path, target_id)) = rest.split_once('#') {
            if let Some(xml) = model.file_xml(xml_path)
                && let Some(rm) = xml.result_maps.iter().find(|r| r.id == target_id)
            {
                let entries = rm
                    .entries
                    .iter()
                    .take(15)
                    .map(|e| format!("- `{}` → `{}`", e.column, e.property))
                    .collect::<Vec<_>>()
                    .join("\n");
                out.documentation = Some(format!(
                    "**`<resultMap id=\"{}\" type=\"{}\">`**\n\n{}",
                    rm.id, rm.type_name, entries
                ));
            } else if let Some(ent) = model.resolve_entity(target_id) {
                let fields = ent
                    .fields
                    .iter()
                    .take(15)
                    .map(|f| format!("- `{}` (`{}`) → `{}`", f.name, f.java_type, f.column_name))
                    .collect::<Vec<_>>()
                    .join("\n");
                out.documentation = Some(format!(
                    "**Entity `{}`** (table `{}`)\n\n{}",
                    ent.fqn, ent.table_name, fields
                ));
            }
        }
    }

    if let Some(sem) = semantic_summary {
        out.documentation = Some(match out.documentation.take() {
            Some(prev) if !prev.trim().is_empty() => {
                format!("{prev}\n\n---\n### Semantic Info (LSP)\n{sem}")
            }
            _ => format!("### Semantic Info (LSP)\n{sem}"),
        });
    }
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

/// Checks if `needle` appears in `haystack` bounded by non-identifier characters.
fn contains_ident_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let left_ok = pos == 0 || !is_ident_byte(bytes[pos - 1]);
        let right_ok = pos + nlen == bytes.len() || !is_ident_byte(bytes[pos + nlen]);
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
        while start < haystack.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

/// Checks if `haystack` references `owner.member` or `owner#member`.
fn contains_qualified_member(haystack: &str, owner: &str, member: &str) -> bool {
    if owner.is_empty() || member.is_empty() {
        return false;
    }
    let dot = format!("{owner}.{member}");
    let hash = format!("{owner}#{member}");
    contains_ident_token(haystack, &dot) || contains_ident_token(haystack, &hash)
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push_str("\n...");
    out
}

fn format_column_line(col: &crate::model::DdlColumn) -> String {
    let mut flags = Vec::new();
    if col.is_pk {
        flags.push("PK");
    }
    if col.auto_increment {
        flags.push("AUTO_INCREMENT");
    }
    if !col.nullable {
        flags.push("NOT NULL");
    }
    let flag_suffix = if flags.is_empty() {
        String::new()
    } else {
        format!(" _{}_", flags.join(", "))
    };
    let comment_suffix = if col.comment.trim().is_empty() {
        String::new()
    } else {
        format!(" — {}", col.comment.trim())
    };
    format!(
        "- `{}` `{}`{}{}",
        col.name, col.sql_type, flag_suffix, comment_suffix
    )
}

/// Deferred augmentation of native Java/Kotlin mouse-hover documentation (API 1.26 `hover-append`).
/// Appends MyBatis XML SQL previews for indexed Mapper interfaces/methods or synced DB table/column
/// schemas for indexed Entity classes/fields.
pub fn provide_hover_append(
    model: &mut MyBatisProjectModel,
    doc: &HoverDocumentation,
) -> Option<String> {
    if doc.language != "java" && doc.language != "kotlin" {
        return None;
    }
    let raw = doc.value.trim();
    if raw.is_empty() {
        return None;
    }
    model.ensure_lookup();

    // 1. Match indexed Mapper interfaces and their methods (prefer FQN match over simple name).
    let mut matched_mapper: Option<MapperInterface> = None;
    let mut matched_method_name: Option<String> = None;

    for facts in model.files.values() {
        for mapper in &facts.mappers {
            let fqn_hit = contains_ident_token(raw, &mapper.fqn);
            let simple_hit = !fqn_hit && contains_ident_token(raw, &mapper.simple_name);
            if !fqn_hit && !simple_hit {
                continue;
            }
            for method in &mapper.methods {
                let explicit_member = contains_qualified_member(raw, &mapper.fqn, &method.name)
                    || contains_qualified_member(raw, &mapper.simple_name, &method.name);
                let call_sig = raw.contains(&format!("{}(", method.name))
                    && contains_ident_token(raw, &method.name);
                if explicit_member || call_sig {
                    matched_mapper = Some(mapper.clone());
                    matched_method_name = Some(method.name.clone());
                    break;
                }
            }
            if matched_method_name.is_some() {
                break;
            }
            if matched_mapper.is_none() || fqn_hit {
                matched_mapper = Some(mapper.clone());
            }
        }
        if matched_method_name.is_some() {
            break;
        }
    }

    if let Some(mapper) = matched_mapper {
        if let Some(method_name) = matched_method_name {
            if let Some(xml) = model.xmls_for_namespace(&mapper.fqn).into_iter().next()
                && let Some(stmt) = xml.statements.iter().find(|s| s.id == method_name)
            {
                let xml_file = xml
                    .path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(xml.path.as_str());
                let mut meta = vec![format!("XML: `{xml_file}`")];
                if let Some(rm) = stmt.result_map.as_deref() {
                    meta.push(format!("resultMap: `{rm}`"));
                } else if let Some(rt) = stmt.result_type.as_deref() {
                    meta.push(format!("resultType: `{}`", simple_name(rt)));
                }
                let preview = truncate_preview(&stmt.raw_body, 600);
                return Some(format!(
                    "**MyBatis `<{}>` `{}.{}`**\n{}\n\n```xml\n{}\n```",
                    stmt.kind.tag_name(),
                    mapper.simple_name,
                    stmt.id,
                    meta.join(" · "),
                    preview
                ));
            }
            if let Some(method) = mapper.methods.iter().find(|m| m.name == method_name) {
                if let Some(ann) = &method.sql_annotation {
                    let preview = truncate_preview(&ann.raw_sql, 600);
                    return Some(format!(
                        "**MyBatis `@{:?}` `{}.{}`**\n\n```sql\n{}\n```",
                        ann.kind, mapper.simple_name, method.name, preview
                    ));
                }
                let entity = mapper
                    .entity_type
                    .as_deref()
                    .and_then(|et| model.resolve_entity(et));
                let table = entity
                    .as_ref()
                    .and_then(|e| model.resolve_table(&e.table_name));
                if let Some(generated) = generate_sql_from_method_name(
                    &method.name,
                    entity.as_ref(),
                    table.as_ref(),
                    true,
                ) {
                    let preview = truncate_preview(&generated.xml_statement, 600);
                    return Some(format!(
                        "**MyBatis Method-Name SQL Preview (`{}.{}`)**\n\n```xml\n{}\n```",
                        mapper.simple_name, method.name, preview
                    ));
                }
            }
        } else {
            // Mapper interface hover summary
            let xmls = model.xmls_for_namespace(&mapper.fqn);
            let mut lines = vec![format!("**MyBatis Mapper `{}`**", mapper.fqn)];
            if let Some(xml) = xmls.first() {
                let xml_file = xml
                    .path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(xml.path.as_str());
                lines.push(format!(
                    "- XML: `{xml_file}` ({} statements, {} resultMaps)",
                    xml.statements.len(),
                    xml.result_maps.len()
                ));
            } else {
                lines.push(format!("- Methods: {} (no XML mapper bound)", mapper.methods.len()));
            }
            if let Some(et) = mapper.entity_type.as_deref() {
                if let Some(ent) = model.resolve_entity(et) {
                    lines.push(format!("- Entity: `{}` → table `{}`", ent.simple_name, ent.table_name));
                } else {
                    lines.push(format!("- Entity: `{}`", simple_name(et)));
                }
            }
            return Some(lines.join("\n"));
        }
    }

    // 2. Match indexed Entity classes and their fields -> synced DB / DDL table & column schema.
    let mut matched_entity: Option<EntityClass> = None;
    let mut matched_field_name: Option<String> = None;

    for facts in model.files.values() {
        for entity in &facts.entities {
            let fqn_hit = contains_ident_token(raw, &entity.fqn);
            let simple_hit = !fqn_hit && contains_ident_token(raw, &entity.simple_name);
            if !fqn_hit && !simple_hit {
                continue;
            }
            for field in &entity.fields {
                if contains_qualified_member(raw, &entity.fqn, &field.name)
                    || contains_qualified_member(raw, &entity.simple_name, &field.name)
                {
                    matched_entity = Some(entity.clone());
                    matched_field_name = Some(field.name.clone());
                    break;
                }
            }
            if matched_field_name.is_some() {
                break;
            }
            if matched_entity.is_none() || fqn_hit {
                matched_entity = Some(entity.clone());
            }
        }
        if matched_field_name.is_some() {
            break;
        }
    }

    if let Some(entity) = matched_entity {
        let table = model.resolve_table(&entity.table_name);
        if let Some(field_name) = matched_field_name
            && let Some(field) = entity.fields.iter().find(|f| f.name == field_name)
        {
            let col_info = table.as_ref().and_then(|t| {
                t.columns
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(&field.column_name))
            });
            let mut lines = vec![format!(
                "**MyBatis Column `{}.{}`**",
                entity.table_name, field.column_name
            )];
            if let Some(col) = col_info {
                lines.push(format_column_line(col));
            } else {
                lines.push(format!(
                    "- Java field: `{}` (`{}`){}",
                    field.name,
                    field.java_type,
                    if field.is_pk { " _PK_" } else { "" }
                ));
            }
            if let Some(t) = &table
                && !t.source.is_empty()
            {
                lines.push(format!("- Schema source: `{}`", t.source));
            }
            return Some(lines.join("\n"));
        }

        // Entity class hover -> table schema summary
        let mut lines = vec![format!(
            "**MyBatis Table `{}`** (Entity `{}`)",
            entity.table_name, entity.simple_name
        )];
        if let Some(t) = table {
            if !t.comment.trim().is_empty() {
                lines.push(format!("_{}_", t.comment.trim()));
            }
            let total = t.columns.len();
            for col in t.columns.iter().take(10) {
                lines.push(format_column_line(col));
            }
            if total > 10 {
                lines.push(format!("- _...and {} more columns_", total - 10));
            }
        } else {
            let total = entity.fields.len();
            for f in entity.fields.iter().take(10) {
                lines.push(format!(
                    "- `{}` → `{}` (`{}`)",
                    f.column_name, f.name, f.java_type
                ));
            }
            if total > 10 {
                lines.push(format!("- _...and {} more fields_", total - 10));
            }
        }
        return Some(lines.join("\n"));
    }

    None
}

/// Multi-variant inline ghost text suggestions for MyBatis XML mappers (API 1.26 `inline-completions`).
/// Returns up to 8 ranked `InlineSuggestion`s (best first).
pub fn provide_inline_completions(
    model: &mut MyBatisProjectModel,
    doc: &ProviderDoc,
    at: Position,
) -> Vec<InlineSuggestion> {
    if doc.language != "xml" {
        return Vec::new();
    }
    let Some(xml) = model.file_xml(&doc.path).cloned() else {
        return Vec::new();
    };
    model.ensure_lookup();

    let li = LineIndex::new(&doc.text);
    let caret_offset = li.offset(&doc.text, at).unwrap_or(doc.text.len()).min(doc.text.len());
    let line_start = li
        .offset(&doc.text, Position::new(at.line, 0))
        .unwrap_or(0)
        .min(caret_offset);
    let prefix = &doc.text[line_start..caret_offset];
    let trimmed = prefix.trim_start();
    let indent: String = prefix
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();

    let mapper = model.mappers_for_fqn(&xml.namespace).into_iter().next().cloned();
    let entity = mapper
        .as_ref()
        .and_then(|m| m.entity_type.as_deref())
        .and_then(|et| model.resolve_entity(et));
    let table = entity
        .as_ref()
        .and_then(|e| model.resolve_table(&e.table_name));

    let enclosing_stmt = xml
        .statements
        .iter()
        .find(|s| position_contains(s.full_range, at));

    let mut out: Vec<InlineSuggestion> = Vec::new();
    let push_unique = |out: &mut Vec<InlineSuggestion>, text: String, replace: Option<Range>| {
        if !text.is_empty() && !out.iter().any(|s| s.insert_text == text) && out.len() < 8 {
            out.push(InlineSuggestion {
                insert_text: text,
                replace,
            });
        }
    };

    // Context 1: Inside #{... or ${... parameter placeholder
    if let Some(open_idx) = prefix.rfind("#{")
        && !prefix[open_idx..].contains('}')
    {
        let typed = &prefix[open_idx + 2..];
        let method = enclosing_stmt.and_then(|st| {
            mapper
                .as_ref()
                .and_then(|m| m.methods.iter().find(|mm| mm.name == st.id))
        });

        if let Some(m) = method {
            for p in &m.params {
                let pname = p.param_annotation.as_deref().unwrap_or(&p.name);
                if pname.starts_with(typed) {
                    let rest = &pname[typed.len()..];
                    push_unique(&mut out, format!("{rest}}}"), None);
                    let jdbc = java_type_to_jdbc_hint(&p.java_type);
                    push_unique(&mut out, format!("{rest}, jdbcType={jdbc}}}"), None);
                }
            }
        }
        if let Some(ent) = &entity {
            for f in ent.fields.iter().take(6) {
                if f.name.starts_with(typed) {
                    let rest = &f.name[typed.len()..];
                    push_unique(&mut out, format!("{rest}}}"), None);
                }
            }
        }
        if out.is_empty() {
            for fallback in ["id", "status", "name"] {
                if fallback.starts_with(typed) {
                    push_unique(&mut out, format!("{}}}", &fallback[typed.len()..]), None);
                }
            }
        }
        return out;
    }

    // Resolve sample param & column for dynamic SQL tag templates
    let sample_method = enclosing_stmt.and_then(|st| {
        mapper
            .as_ref()
            .and_then(|m| m.methods.iter().find(|mm| mm.name == st.id))
    });
    let sample_param = sample_method
        .and_then(|m| m.params.first())
        .map(|p| p.param_annotation.as_deref().unwrap_or(&p.name).to_owned())
        .or_else(|| entity.as_ref().and_then(|e| e.fields.first()).map(|f| f.name.clone()))
        .unwrap_or_else(|| "status".to_owned());
    let sample_col = entity
        .as_ref()
        .and_then(|e| {
            e.fields
                .iter()
                .find(|f| f.name == sample_param)
                .or_else(|| e.fields.first())
                .map(|f| f.column_name.clone())
        })
        .unwrap_or_else(|| sample_param.clone());
    let first_sql_frag = xml.sql_fragments.first().map(|f| f.id.as_str());

    // Context 2: Inside a SQL statement body (<select>, <insert>, <update>, <delete>)
    if let Some(stmt) = enclosing_stmt {
        let mut tag_candidates: Vec<String> = Vec::new();
        tag_candidates.push(format!(
            "<if test=\"{sample_param} != null and {sample_param} != ''\">\n{indent}    AND {sample_col} = #{{{sample_param}}}\n{indent}</if>"
        ));
        tag_candidates.push(format!(
            "<if test=\"{sample_param} != null\">\n{indent}    AND {sample_col} = #{{{sample_param}}}\n{indent}</if>"
        ));
        tag_candidates.push(format!(
            "<where>\n{indent}    <if test=\"{sample_param} != null\">\n{indent}        AND {sample_col} = #{{{sample_param}}}\n{indent}    </if>\n{indent}</where>"
        ));
        tag_candidates.push(format!(
            "<foreach collection=\"list\" item=\"item\" open=\"(\" separator=\",\" close=\")\">\n{indent}    #{{item}}\n{indent}</foreach>"
        ));
        if let Some(frag_id) = first_sql_frag {
            tag_candidates.push(format!("<include refid=\"{frag_id}\"/>"));
        }
        if matches!(stmt.kind, StatementKind::Update) {
            tag_candidates.push(format!(
                "<set>\n{indent}    <if test=\"{sample_param} != null\">{sample_col} = #{{{sample_param}}},</if>\n{indent}</set>"
            ));
        }
        tag_candidates.push(format!(
            "<choose>\n{indent}    <when test=\"{sample_param} != null\">\n{indent}        AND {sample_col} = #{{{sample_param}}}\n{indent}    </when>\n{indent}    <otherwise>\n{indent}        AND 1 = 1\n{indent}    </otherwise>\n{indent}</choose>"
        ));
        tag_candidates.push(format!(
            "<trim prefix=\"WHERE\" prefixOverrides=\"AND |OR \">\n{indent}    \n{indent}</trim>"
        ));

        if trimmed.starts_with('<') {
            for cand in tag_candidates {
                if cand.starts_with(trimmed) {
                    push_unique(&mut out, cand[trimmed.len()..].to_owned(), None);
                }
            }
            return out;
        }

        // Empty or whitespace-only line inside statement: offer SQL skeleton + top dynamic tags
        if trimmed.is_empty() {
            if matches!(stmt.kind, StatementKind::Select)
                && stmt.raw_body.trim().is_empty()
                && let Some(tbl_name) = table
                    .as_ref()
                    .map(|t| t.name.as_str())
                    .or_else(|| entity.as_ref().map(|e| e.table_name.as_str()))
            {
                let cols = table
                    .as_ref()
                    .map(|t| {
                        t.columns
                            .iter()
                            .take(6)
                            .map(|c| c.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "*".to_owned());
                push_unique(
                    &mut out,
                    format!("SELECT {cols}\n{indent}FROM {tbl_name}\n{indent}WHERE {sample_col} = #{{{sample_param}}}"),
                    None,
                );
            }
            for cand in tag_candidates {
                push_unique(&mut out, cand, None);
            }
            return out;
        }

        return out;
    }

    // Context 3: At <mapper> top level — offer unimplemented Mapper method skeletons & XML tag templates
    let existing_ids: std::collections::BTreeSet<&str> =
        xml.statements.iter().map(|s| s.id.as_str()).collect();
    let mut top_candidates: Vec<String> = Vec::new();

    if let Some(m) = &mapper {
        for method in &m.methods {
            if existing_ids.contains(method.name.as_str()) || method.sql_annotation.is_some() {
                continue;
            }
            if let Some(gen_sql) =
                generate_sql_from_method_name(&method.name, entity.as_ref(), table.as_ref(), true)
            {
                top_candidates.push(gen_sql.xml_statement.trim().to_owned());
            } else {
                let tag = infer_statement_tag_for_method(&method.name);
                let result_attr = if tag == "select" {
                    if let Some(rm) = xml.result_maps.first() {
                        format!(" resultMap=\"{}\"", rm.id)
                    } else if let Some(ent) = &entity {
                        format!(" resultType=\"{}\"", ent.fqn)
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                let tbl_name = table
                    .as_ref()
                    .map(|t| t.name.as_str())
                    .or_else(|| entity.as_ref().map(|e| e.table_name.as_str()))
                    .unwrap_or("table_name");
                let where_clause = method
                    .params
                    .first()
                    .map(|p| {
                        let pn = p.param_annotation.as_deref().unwrap_or(&p.name);
                        format!("WHERE {pn} = #{{{pn}}}")
                    })
                    .unwrap_or_else(|| "WHERE id = #{id}".to_owned());
                let body = match tag {
                    "select" => format!("SELECT * FROM {tbl_name} {where_clause}"),
                    "delete" => format!("DELETE FROM {tbl_name} {where_clause}"),
                    "update" => format!("UPDATE {tbl_name} SET {sample_col} = #{{{sample_param}}} {where_clause}"),
                    _ => format!("INSERT INTO {tbl_name} ({sample_col}) VALUES (#{{{sample_param}}})"),
                };
                top_candidates.push(format!(
                    "<{tag} id=\"{}\"{result_attr}>\n{indent}    {body}\n{indent}</{tag}>",
                    method.name
                ));
            }
            if top_candidates.len() >= 4 {
                break;
            }
        }
    }

    // Always include generic MyBatis XML top-level tag skeletons as lower-ranked variants
    let generic_result_attr = xml
        .result_maps
        .first()
        .map(|rm| format!(" resultMap=\"{}\"", rm.id))
        .or_else(|| entity.as_ref().map(|e| format!(" resultType=\"{}\"", e.fqn)))
        .unwrap_or_default();
    let tbl_name = table
        .as_ref()
        .map(|t| t.name.as_str())
        .or_else(|| entity.as_ref().map(|e| e.table_name.as_str()))
        .unwrap_or("table_name");
    top_candidates.push(format!(
        "<select id=\"selectById\"{generic_result_attr}>\n{indent}    SELECT * FROM {tbl_name} WHERE id = #{{id}}\n{indent}</select>"
    ));
    top_candidates.push(format!(
        "<insert id=\"insert\">\n{indent}    INSERT INTO {tbl_name} ({sample_col}) VALUES (#{{{sample_param}}})\n{indent}</insert>"
    ));
    top_candidates.push(format!(
        "<update id=\"updateById\">\n{indent}    UPDATE {tbl_name} SET {sample_col} = #{{{sample_param}}} WHERE id = #{{id}}\n{indent}</update>"
    ));
    top_candidates.push(format!(
        "<delete id=\"deleteById\">\n{indent}    DELETE FROM {tbl_name} WHERE id = #{{id}}\n{indent}</delete>"
    ));
    top_candidates.push(format!(
        "<sql id=\"Base_Column_List\">\n{indent}    id, {sample_col}\n{indent}</sql>"
    ));

    if trimmed.starts_with('<') {
        for cand in top_candidates {
            if cand.starts_with(trimmed) {
                push_unique(&mut out, cand[trimmed.len()..].to_owned(), None);
            }
        }
    } else if trimmed.is_empty() {
        for cand in top_candidates {
            push_unique(&mut out, cand, None);
        }
    }

    out
}

fn infer_statement_tag_for_method(method_name: &str) -> &'static str {
    let lower = method_name.to_ascii_lowercase();
    if lower.starts_with("insert") || lower.starts_with("add") || lower.starts_with("save") {
        "insert"
    } else if lower.starts_with("update") || lower.starts_with("modify") || lower.starts_with("set") {
        "update"
    } else if lower.starts_with("delete") || lower.starts_with("remove") {
        "delete"
    } else {
        "select"
    }
}

fn java_type_to_jdbc_hint(java_type: &str) -> &'static str {
    match simple_name(java_type) {
        "Long" | "long" => "BIGINT",
        "Integer" | "int" => "INTEGER",
        "Boolean" | "boolean" => "BOOLEAN",
        "BigDecimal" => "DECIMAL",
        "LocalDateTime" | "Timestamp" | "Date" => "TIMESTAMP",
        "LocalDate" => "DATE",
        _ => "VARCHAR",
    }
}
