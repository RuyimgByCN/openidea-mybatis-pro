use crate::model::{
    IncludeRef, MyBatisConfig, NestedMapping, OgnlExpr, ParamRef, ResultMapEntry, SelectKeyDef,
    StatementKind, XmlMapper, XmlResultMap, XmlSqlFragment, XmlStatement,
};
use crate::text_util::{LineIndex, strip_bom};
use openidea_plugin::{Range, TextEdit};

/// Parses a MyBatis Mapper XML file (`<mapper namespace="...">`).
pub fn parse_mybatis_xml(path: &str, text: &str) -> Option<XmlMapper> {
    let (clean, _) = strip_bom(text);
    if !clean.contains("<mapper") {
        return None;
    }
    let idx = LineIndex::new(text);
    let mapper_open = find_tag_start(text, "mapper", 0)?;
    let (_, mapper_tag_end) = find_tag_open_end(text, mapper_open)?;
    let mapper_attrs = &text[mapper_open..mapper_tag_end];
    let (namespace, ns_rel_start, ns_rel_end) = extract_attr_with_span(mapper_attrs, "namespace")?;
    let namespace_range = idx.range(
        text,
        mapper_open + ns_rel_start,
        mapper_open + ns_rel_end,
    );
    let close_mapper_offset = text.rfind("</mapper>");

    let mut statements = Vec::new();
    let mut result_maps = Vec::new();
    let mut sql_fragments = Vec::new();
    let mut cache_ref = None;

    let mut cursor = mapper_tag_end;
    let bytes = text.as_bytes();
    while cursor < bytes.len() {
        // Skip XML comments
        if text[cursor..].starts_with("<!--") {
            if let Some(end) = text[cursor + 4..].find("-->") {
                cursor += 4 + end + 3;
                continue;
            }
            break;
        }
        if bytes[cursor] != b'<' {
            cursor += 1;
            continue;
        }
        if text[cursor..].starts_with("</mapper>") || text[cursor..].starts_with("<?") || text[cursor..].starts_with("<!") {
            cursor += 1;
            continue;
        }
        if let Some(tag_name) = read_tag_name(text, cursor + 1) {
            if let Some(kind) = StatementKind::from_tag(&tag_name) {
                if let Some((stmt, next_pos)) =
                    parse_statement(text, &idx, cursor, &tag_name, kind)
                {
                    statements.push(stmt);
                    cursor = next_pos;
                    continue;
                }
            } else if tag_name == "resultMap" {
                if let Some((rm, next_pos)) = parse_result_map(text, &idx, cursor) {
                    result_maps.push(rm);
                    cursor = next_pos;
                    continue;
                }
            } else if tag_name == "sql" {
                if let Some((frag, next_pos)) = parse_sql_fragment(text, &idx, cursor) {
                    sql_fragments.push(frag);
                    cursor = next_pos;
                    continue;
                }
            } else if tag_name == "cache-ref" {
                if let Some((_, tag_end)) = find_tag_open_end(text, cursor) {
                    let attrs = &text[cursor..tag_end];
                    cache_ref = extract_attr_with_span(attrs, "namespace").map(|x| x.0);
                    cursor = tag_end;
                    continue;
                }
            }
        }
        cursor += 1;
    }

    Some(XmlMapper {
        path: path.to_owned(),
        namespace,
        namespace_range,
        statements,
        result_maps,
        sql_fragments,
        cache_ref,
        close_mapper_offset,
    })
}

/// Parses `mybatis-config.xml` (`<configuration>`).
pub fn parse_mybatis_config_xml(text: &str) -> Option<MyBatisConfig> {
    if !text.contains("<configuration") {
        return None;
    }
    let mut cfg = MyBatisConfig::default();
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find("<setting ") {
        let start = pos + rel;
        let Some((_, end)) = find_tag_open_end(text, start) else {
            break;
        };
        let attrs = &text[start..end];
        if let (Some((name, _, _)), Some((value, _, _))) = (
            extract_attr_with_span(attrs, "name"),
            extract_attr_with_span(attrs, "value"),
        ) && name == "mapUnderscoreToCamelCase"
        {
            cfg.map_underscore_to_camel_case = Some(value.eq_ignore_ascii_case("true"));
        }
        pos = end;
    }

    pos = 0;
    while let Some(rel) = text[pos..].find("<typeAlias ") {
        let start = pos + rel;
        let Some((_, end)) = find_tag_open_end(text, start) else {
            break;
        };
        let attrs = &text[start..end];
        if let (Some((alias, _, _)), Some((ty, _, _))) = (
            extract_attr_with_span(attrs, "alias"),
            extract_attr_with_span(attrs, "type"),
        ) {
            cfg.type_aliases.insert(alias, ty);
        }
        pos = end;
    }

    pos = 0;
    while let Some(rel) = text[pos..].find("<package ") {
        let start = pos + rel;
        let Some((_, end)) = find_tag_open_end(text, start) else {
            break;
        };
        let attrs = &text[start..end];
        if let Some((pkg, _, _)) = extract_attr_with_span(attrs, "name") {
            cfg.type_aliases_packages.push(pkg);
        }
        pos = end;
    }

    pos = 0;
    while let Some(rel) = text[pos..].find("<mapper ") {
        let start = pos + rel;
        let Some((_, end)) = find_tag_open_end(text, start) else {
            break;
        };
        let attrs = &text[start..end];
        if let Some((res, _, _)) = extract_attr_with_span(attrs, "resource")
            .or_else(|| extract_attr_with_span(attrs, "url"))
        {
            cfg.mapper_locations.push(res);
        }
        pos = end;
    }

    Some(cfg)
}

fn parse_statement(
    text: &str,
    idx: &LineIndex,
    open_start: usize,
    tag_name: &str,
    kind: StatementKind,
) -> Option<(XmlStatement, usize)> {
    let (self_closing, open_end) = find_tag_open_end(text, open_start)?;
    let attrs = &text[open_start..open_end];
    let (id, id_rel_s, id_rel_e) = extract_attr_with_span(attrs, "id")?;
    let id_range = idx.range(text, open_start + id_rel_s, open_start + id_rel_e);
    let result_map_span = extract_attr_with_span(attrs, "resultMap");
    let result_type_span = extract_attr_with_span(attrs, "resultType");
    let parameter_type = extract_attr_with_span(attrs, "parameterType").map(|x| x.0);
    let key_property_span = extract_attr_with_span(attrs, "keyProperty");

    let (body_start, body_end, full_end) = if self_closing {
        (open_end, open_end, open_end)
    } else {
        let close_tag = format!("</{tag_name}>");
        let close_rel = text[open_end..].find(&close_tag)?;
        let close_start = open_end + close_rel;
        (open_end, close_start, close_start + close_tag.len())
    };

    let raw_body = text[body_start..body_end].to_owned();
    let (params, includes, ognl_exprs, sql_text_ranges) =
        scan_statement_body(text, idx, body_start, body_end);
    let select_keys = parse_select_keys(text, idx, body_start, body_end);

    Some((
        XmlStatement {
            id,
            id_range,
            kind,
            line: id_range.start.line,
            full_range: idx.range(text, open_start, full_end),
            body_range: idx.range(text, body_start, body_end),
            result_map: result_map_span.as_ref().map(|x| x.0.clone()),
            result_map_range: result_map_span
                .map(|x| idx.range(text, open_start + x.1, open_start + x.2)),
            result_type: result_type_span.as_ref().map(|x| x.0.clone()),
            result_type_range: result_type_span
                .map(|x| idx.range(text, open_start + x.1, open_start + x.2)),
            parameter_type,
            key_property: key_property_span.as_ref().map(|x| x.0.clone()),
            key_property_range: key_property_span
                .map(|x| idx.range(text, open_start + x.1, open_start + x.2)),
            select_keys,
            raw_body,
            params,
            includes,
            ognl_exprs,
            sql_text_ranges,
        },
        full_end,
    ))
}

fn parse_select_keys(
    text: &str,
    idx: &LineIndex,
    body_start: usize,
    body_end: usize,
) -> Vec<SelectKeyDef> {
    let mut keys = Vec::new();
    let mut pos = body_start;
    while pos < body_end {
        if text[pos..body_end].starts_with("<selectKey")
            && text[pos + 10..]
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() || c == '>')
            && let Some((_, tag_end)) = find_tag_open_end(text, pos)
        {
            let tattrs = &text[pos..tag_end.min(body_end)];
            if let Some((kp, ks, ke)) = extract_attr_with_span(tattrs, "keyProperty") {
                keys.push(SelectKeyDef {
                    key_property: kp,
                    key_property_range: Some(idx.range(text, pos + ks, pos + ke)),
                    result_type: extract_attr_with_span(tattrs, "resultType").map(|x| x.0),
                    order: extract_attr_with_span(tattrs, "order").map(|x| x.0),
                });
            }
            pos = tag_end;
            continue;
        }
        pos += 1;
    }
    keys
}

fn scan_statement_body(
    text: &str,
    idx: &LineIndex,
    body_start: usize,
    body_end: usize,
) -> (Vec<ParamRef>, Vec<IncludeRef>, Vec<OgnlExpr>, Vec<Range>) {
    let mut params = Vec::new();
    let mut includes = Vec::new();
    let mut ognl_exprs = Vec::new();
    let mut sql_text_ranges = Vec::new();

    let mut foreach_stack: Vec<Vec<String>> = Vec::new();
    let mut bind_vars: Vec<String> = Vec::new();
    let mut pos = body_start;
    let mut text_seg_start = body_start;

    while pos < body_end {
        if text[pos..body_end].starts_with("<!--") {
            flush_sql_segment(text, idx, text_seg_start, pos, &mut sql_text_ranges);
            if let Some(end) = text[pos + 4..body_end].find("-->") {
                pos += 4 + end + 3;
                text_seg_start = pos;
                continue;
            }
            pos = body_end;
            text_seg_start = pos;
            break;
        }
        if text[pos..body_end].starts_with("<![CDATA[") {
            flush_sql_segment(text, idx, text_seg_start, pos, &mut sql_text_ranges);
            let cdata_inner_start = pos + 9;
            if let Some(end) = text[cdata_inner_start..body_end].find("]]>") {
                let cdata_inner_end = cdata_inner_start + end;
                flush_sql_segment(
                    text,
                    idx,
                    cdata_inner_start,
                    cdata_inner_end,
                    &mut sql_text_ranges,
                );
                scan_params_in_slice(
                    text,
                    idx,
                    cdata_inner_start,
                    cdata_inner_end,
                    &current_vars(&foreach_stack),
                    &bind_vars,
                    &mut params,
                );
                pos = cdata_inner_end + 3;
                text_seg_start = pos;
                continue;
            }
        }
        if text.as_bytes()[pos] == b'<' {
            flush_sql_segment(text, idx, text_seg_start, pos, &mut sql_text_ranges);
            if text[pos..body_end].starts_with("</") {
                if let Some(close_end) = text[pos..body_end].find('>') {
                    let close_name = text[pos + 2..pos + close_end].trim();
                    if close_name == "foreach" {
                        foreach_stack.pop();
                    }
                    pos += close_end + 1;
                    text_seg_start = pos;
                    continue;
                }
            } else if let Some(tag_name) = read_tag_name(text, pos + 1)
                && let Some((self_closing, tag_end)) = find_tag_open_end(text, pos)
            {
                let tag_end = tag_end.min(body_end);
                let attrs = &text[pos..tag_end];
                if tag_name == "include"
                    && let Some((refid, rs, re)) = extract_attr_with_span(attrs, "refid")
                {
                    includes.push(IncludeRef {
                        refid,
                        range: idx.range(text, pos + rs, pos + re),
                    });
                } else if (tag_name == "if" || tag_name == "when")
                    && let Some((expr, rs, re)) = extract_attr_with_span(attrs, "test")
                {
                    ognl_exprs.push(OgnlExpr {
                        expr,
                        tag: tag_name.clone(),
                        range: idx.range(text, pos + rs, pos + re),
                        in_foreach_vars: current_vars(&foreach_stack),
                        in_bind_vars: bind_vars.clone(),
                    });
                } else if tag_name == "bind" {
                    if let Some((name, _, _)) = extract_attr_with_span(attrs, "name") {
                        bind_vars.push(name);
                    }
                    if let Some((expr, rs, re)) = extract_attr_with_span(attrs, "value") {
                        ognl_exprs.push(OgnlExpr {
                            expr,
                            tag: "bind".into(),
                            range: idx.range(text, pos + rs, pos + re),
                            in_foreach_vars: current_vars(&foreach_stack),
                            in_bind_vars: bind_vars.clone(),
                        });
                    }
                } else if tag_name == "foreach" && !self_closing {
                    let mut vars = Vec::new();
                    if let Some((item, _, _)) = extract_attr_with_span(attrs, "item") {
                        vars.push(item);
                    }
                    if let Some((index, _, _)) = extract_attr_with_span(attrs, "index") {
                        vars.push(index);
                    }
                    if let Some((coll, rs, re)) = extract_attr_with_span(attrs, "collection") {
                        ognl_exprs.push(OgnlExpr {
                            expr: coll,
                            tag: "foreach".into(),
                            range: idx.range(text, pos + rs, pos + re),
                            in_foreach_vars: current_vars(&foreach_stack),
                            in_bind_vars: bind_vars.clone(),
                        });
                    }
                    foreach_stack.push(vars);
                }
                pos = tag_end;
                text_seg_start = pos;
                continue;
            }
        }
        pos += 1;
    }

    flush_sql_segment(text, idx, text_seg_start, body_end, &mut sql_text_ranges);
    scan_params_in_slice(
        text,
        idx,
        body_start,
        body_end,
        &[],
        &bind_vars,
        &mut params,
    );
    // Deduplicate params scanned inside CDATA vs body while preserving foreach scope from an exact pass
    let mut final_params = Vec::new();
    let mut seen_offsets = std::collections::BTreeSet::new();
    // Re-scan text outside tags cleanly with foreach awareness:
    let mut f_stack: Vec<Vec<String>> = Vec::new();
    let mut b_vars: Vec<String> = Vec::new();
    let mut p = body_start;
    while p < body_end {
        if text[p..body_end].starts_with("<!--") {
            if let Some(end) = text[p + 4..body_end].find("-->") {
                p += 4 + end + 3;
                continue;
            }
            break;
        }
        if text[p..body_end].starts_with("<![CDATA[") {
            let cs = p + 9;
            if let Some(end) = text[cs..body_end].find("]]>") {
                let ce = cs + end;
                scan_params_in_slice(
                    text,
                    idx,
                    cs,
                    ce,
                    &current_vars(&f_stack),
                    &b_vars,
                    &mut final_params,
                );
                p = ce + 3;
                continue;
            }
        }
        if text.as_bytes()[p] == b'<' {
            if text[p..body_end].starts_with("</") {
                if let Some(end) = text[p..body_end].find('>') {
                    if text[p + 2..p + end].trim() == "foreach" {
                        f_stack.pop();
                    }
                    p += end + 1;
                    continue;
                }
            } else if let Some(tag_name) = read_tag_name(text, p + 1)
                && let Some((self_closing, tag_end)) = find_tag_open_end(text, p)
            {
                let attrs = &text[p..tag_end.min(body_end)];
                if tag_name == "bind"
                    && let Some((name, _, _)) = extract_attr_with_span(attrs, "name")
                {
                    b_vars.push(name);
                } else if tag_name == "foreach" && !self_closing {
                    let mut vars = Vec::new();
                    if let Some((item, _, _)) = extract_attr_with_span(attrs, "item") {
                        vars.push(item);
                    }
                    if let Some((index, _, _)) = extract_attr_with_span(attrs, "index") {
                        vars.push(index);
                    }
                    f_stack.push(vars);
                }
                p = tag_end.min(body_end);
                continue;
            }
        }
        if (text[p..body_end].starts_with("#{") || text[p..body_end].starts_with("${"))
            && let Some(close) = text[p + 2..body_end].find('}')
        {
            let full_end = p + 2 + close + 1;
            if seen_offsets.insert(p) {
                if let Some(pr) = parse_param_ref(
                    text,
                    idx,
                    p,
                    full_end,
                    &current_vars(&f_stack),
                    &b_vars,
                ) {
                    final_params.push(pr);
                }
            }
            p = full_end;
            continue;
        }
        p += 1;
    }
    let _ = params;
    (final_params, includes, ognl_exprs, sql_text_ranges)
}

fn current_vars(stack: &[Vec<String>]) -> Vec<String> {
    stack.iter().flatten().cloned().collect()
}

fn flush_sql_segment(
    text: &str,
    idx: &LineIndex,
    start: usize,
    end: usize,
    out: &mut Vec<Range>,
) {
    if end <= start {
        return;
    }
    let seg = &text[start..end];
    if seg.trim().is_empty() {
        return;
    }
    let lead = seg.len() - seg.trim_start().len();
    let trail = seg.len() - seg.trim_end().len();
    let s = start + lead;
    let e = end.saturating_sub(trail);
    if e > s {
        out.push(idx.range(text, s, e));
    }
}

fn scan_params_in_slice(
    text: &str,
    idx: &LineIndex,
    start: usize,
    end: usize,
    foreach_vars: &[String],
    bind_vars: &[String],
    out: &mut Vec<ParamRef>,
) {
    let mut i = start;
    while i + 2 < end {
        if text[i..end].starts_with("#{") || text[i..end].starts_with("${") {
            if let Some(close) = text[i + 2..end].find('}') {
                let full_end = i + 2 + close + 1;
                if let Some(pr) =
                    parse_param_ref(text, idx, i, full_end, foreach_vars, bind_vars)
                {
                    out.push(pr);
                }
                i = full_end;
                continue;
            }
        }
        i += 1;
    }
}

pub fn parse_param_ref(
    text: &str,
    idx: &LineIndex,
    start: usize,
    end: usize,
    foreach_vars: &[String],
    bind_vars: &[String],
) -> Option<ParamRef> {
    let full = &text[start..end];
    let is_dollar = full.starts_with("${");
    let inner_start = start + 2;
    let inner_end = end.checked_sub(1)?;
    let inner = text[inner_start..inner_end].trim();
    let expr_part = inner.split(',').next().unwrap_or(inner).trim();
    let mut jdbc_type = None;
    let mut type_handler = None;
    for part in inner.split(',').skip(1) {
        if let Some((k, v)) = part.split_once('=') {
            let kt = k.trim();
            if kt == "jdbcType" {
                jdbc_type = Some(v.trim().to_owned());
            } else if kt == "typeHandler" {
                type_handler = Some(v.trim().to_owned());
            }
        }
    }
    let segments: Vec<String> = expr_part
        .split('.')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let root_name = segments.first().cloned().unwrap_or_default();
    let property_path = if segments.len() > 1 {
        segments[1..].to_vec()
    } else {
        Vec::new()
    };
    let expr_rel = text[inner_start..inner_end]
        .find(expr_part)
        .unwrap_or(0);
    let inner_range = idx.range(
        text,
        inner_start + expr_rel,
        inner_start + expr_rel + expr_part.len(),
    );

    Some(ParamRef {
        raw: full.to_owned(),
        root_name,
        property_path,
        is_dollar,
        jdbc_type,
        type_handler,
        range: idx.range(text, start, end),
        inner_range,
        in_foreach_vars: foreach_vars.to_vec(),
        in_bind_vars: bind_vars.to_vec(),
    })
}

fn parse_result_map(
    text: &str,
    idx: &LineIndex,
    open_start: usize,
) -> Option<(XmlResultMap, usize)> {
    let (self_closing, open_end) = find_tag_open_end(text, open_start)?;
    let attrs = &text[open_start..open_end];
    let (id, id_rs, id_re) = extract_attr_with_span(attrs, "id")?;
    let type_span = extract_attr_with_span(attrs, "type");
    let extends_span = extract_attr_with_span(attrs, "extends");

    let (body_start, body_end, full_end) = if self_closing {
        (open_end, open_end, open_end)
    } else {
        let close_tag = "</resultMap>";
        let close_rel = text[open_end..].find(close_tag)?;
        (open_end, open_end + close_rel, open_end + close_rel + close_tag.len())
    };

    let mut entries = Vec::new();
    let mut constructor_args = Vec::new();
    let mut discriminator_cases = Vec::new();
    let mut nested = Vec::new();
    let mut prefix_stack: Vec<(String, String)> = Vec::new();
    let mut in_constructor = false;
    let mut in_discriminator = false;
    let mut pos = body_start;
    while pos < body_end {
        if text[pos..body_end].starts_with("<!--") {
            if let Some(e) = text[pos + 4..body_end].find("-->") {
                pos += 4 + e + 3;
                continue;
            }
            break;
        }
        if text[pos..body_end].starts_with("</") {
            if let Some(tag) = read_tag_name(text, pos + 2) {
                match tag.as_str() {
                    "constructor" => in_constructor = false,
                    "discriminator" => in_discriminator = false,
                    "association" | "collection" => {
                        if let Some(idx_last) =
                            prefix_stack.iter().rposition(|(t, _)| t == &tag)
                        {
                            prefix_stack.truncate(idx_last);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(end) = text[pos..body_end].find('>') {
                pos += end + 1;
                continue;
            }
            break;
        }
        if text.as_bytes()[pos] == b'<'
            && !text[pos..body_end].starts_with("</")
            && let Some(tag) = read_tag_name(text, pos + 1)
            && let Some((tag_self_closing, tag_end)) = find_tag_open_end(text, pos)
        {
            let tag_end = tag_end.min(body_end);
            let tattrs = &text[pos..tag_end];
            let active_prefix = if prefix_stack.is_empty() {
                None
            } else {
                Some(
                    prefix_stack
                        .iter()
                        .map(|(_, p)| p.as_str())
                        .collect::<Vec<_>>()
                        .join(""),
                )
            };

            match tag.as_str() {
                "constructor" if !tag_self_closing => {
                    in_constructor = true;
                }
                "discriminator" => {
                    if !tag_self_closing {
                        in_discriminator = true;
                    }
                    if let Some(col_span) = extract_attr_with_span(tattrs, "column") {
                        discriminator_cases.push(ResultMapEntry {
                            is_id: false,
                            column_range: Some(idx.range(
                                text,
                                pos + col_span.1,
                                pos + col_span.2,
                            )),
                            column: col_span.0,
                            property: String::new(),
                            property_range: None,
                            jdbc_type: extract_attr_with_span(tattrs, "jdbcType").map(|x| x.0),
                            column_prefix: active_prefix.clone(),
                        });
                    }
                }
                "idArg" | "arg" if in_constructor => {
                    let col_span = extract_attr_with_span(tattrs, "column");
                    let prop_span = extract_attr_with_span(tattrs, "name")
                        .or_else(|| extract_attr_with_span(tattrs, "property"));
                    constructor_args.push(ResultMapEntry {
                        is_id: tag == "idArg",
                        column: col_span.as_ref().map(|x| x.0.clone()).unwrap_or_default(),
                        column_range: col_span.map(|x| idx.range(text, pos + x.1, pos + x.2)),
                        property: prop_span.as_ref().map(|x| x.0.clone()).unwrap_or_default(),
                        property_range: prop_span
                            .map(|x| idx.range(text, pos + x.1, pos + x.2)),
                        jdbc_type: extract_attr_with_span(tattrs, "jdbcType").map(|x| x.0),
                        column_prefix: active_prefix.clone(),
                    });
                }
                "id" | "result" => {
                    let col_span = extract_attr_with_span(tattrs, "column");
                    let prop_span = extract_attr_with_span(tattrs, "property");
                    let jdbc_type = extract_attr_with_span(tattrs, "jdbcType").map(|x| x.0);
                    let entry = ResultMapEntry {
                        is_id: tag == "id",
                        column: col_span.as_ref().map(|x| x.0.clone()).unwrap_or_default(),
                        column_range: col_span.map(|x| idx.range(text, pos + x.1, pos + x.2)),
                        property: prop_span.as_ref().map(|x| x.0.clone()).unwrap_or_default(),
                        property_range: prop_span
                            .map(|x| idx.range(text, pos + x.1, pos + x.2)),
                        jdbc_type,
                        column_prefix: active_prefix,
                    };
                    if in_discriminator {
                        discriminator_cases.push(entry);
                    } else {
                        entries.push(entry);
                    }
                }
                "association" | "collection" => {
                    let prop_span = extract_attr_with_span(tattrs, "property");
                    let select_span = extract_attr_with_span(tattrs, "select");
                    let col_prefix = extract_attr_with_span(tattrs, "columnPrefix").map(|x| x.0);
                    nested.push(NestedMapping {
                        is_collection: tag == "collection",
                        property: prop_span.as_ref().map(|x| x.0.clone()).unwrap_or_default(),
                        property_range: prop_span
                            .map(|x| idx.range(text, pos + x.1, pos + x.2)),
                        target_type: extract_attr_with_span(tattrs, "javaType")
                            .or_else(|| extract_attr_with_span(tattrs, "ofType"))
                            .map(|x| x.0),
                        result_map: extract_attr_with_span(tattrs, "resultMap").map(|x| x.0),
                        select: select_span.as_ref().map(|x| x.0.clone()),
                        select_range: select_span
                            .map(|x| idx.range(text, pos + x.1, pos + x.2)),
                        column_prefix: col_prefix.clone(),
                        column: extract_attr_with_span(tattrs, "column").map(|x| x.0),
                    });
                    if !tag_self_closing {
                        prefix_stack.push((tag, col_prefix.unwrap_or_default()));
                    }
                }
                _ => {}
            }
            pos = tag_end;
            continue;
        }
        pos += 1;
    }

    Some((
        XmlResultMap {
            id,
            id_range: idx.range(text, open_start + id_rs, open_start + id_re),
            type_name: type_span.as_ref().map(|x| x.0.clone()).unwrap_or_default(),
            type_range: type_span.map(|x| idx.range(text, open_start + x.1, open_start + x.2)),
            extends: extends_span.as_ref().map(|x| x.0.clone()),
            extends_range: extends_span
                .map(|x| idx.range(text, open_start + x.1, open_start + x.2)),
            entries,
            constructor_args,
            discriminator_cases,
            nested,
            full_range: idx.range(text, open_start, full_end),
        },
        full_end,
    ))
}

fn parse_sql_fragment(
    text: &str,
    idx: &LineIndex,
    open_start: usize,
) -> Option<(XmlSqlFragment, usize)> {
    let (self_closing, open_end) = find_tag_open_end(text, open_start)?;
    let attrs = &text[open_start..open_end];
    let (id, id_rs, id_re) = extract_attr_with_span(attrs, "id")?;
    let (body_start, body_end, full_end) = if self_closing {
        (open_end, open_end, open_end)
    } else {
        let close_tag = "</sql>";
        let close_rel = text[open_end..].find(close_tag)?;
        (open_end, open_end + close_rel, open_end + close_rel + close_tag.len())
    };
    Some((
        XmlSqlFragment {
            id,
            id_range: idx.range(text, open_start + id_rs, open_start + id_re),
            body: text[body_start..body_end].trim().to_owned(),
            full_range: idx.range(text, open_start, full_end),
        },
        full_end,
    ))
}

pub fn insert_xml_statement_edit(
    xml_text: &str,
    xml_mapper: &XmlMapper,
    statement_xml: &str,
) -> Option<TextEdit> {
    let close_off = xml_mapper.close_mapper_offset?;
    let idx = LineIndex::new(xml_text);
    let pos = idx.position(xml_text, close_off);
    Some(TextEdit {
        range: Range::new(pos, pos),
        text: format!("\n{statement_xml}\n"),
    })
}

/// Extracts clean SQL from an XML statement if it uses no dynamic MyBatis XML tags.
/// Returns `None` when dynamic tags or `<include>`/`<selectKey>` are present.
pub fn xml_to_annotation_sql(stmt: &XmlStatement) -> Option<String> {
    if !stmt.includes.is_empty() || !stmt.select_keys.is_empty() {
        return None;
    }
    let body = stmt.raw_body.as_str();
    let lower = body.to_ascii_lowercase();
    for tag in [
        "<if",
        "<where",
        "<set",
        "<trim",
        "<foreach",
        "<choose",
        "<when",
        "<otherwise",
        "<bind",
        "<include",
        "<selectkey",
    ] {
        if lower.contains(tag) {
            return None;
        }
    }
    let mut without_comments = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(c_start) = rest.find("<!--") {
        without_comments.push_str(&rest[..c_start]);
        if let Some(c_end) = rest[c_start + 4..].find("-->") {
            rest = &rest[c_start + 4 + c_end + 3..];
        } else {
            rest = "";
            break;
        }
    }
    without_comments.push_str(rest);
    let unwrapped = without_comments
        .replace("<![CDATA[", "")
        .replace("]]>", "");
    let lines: Vec<String> = unwrapped
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

/// Returns edits wrapping unescaped `<`, `<=`, and `<>` comparison operators inside
/// `stmt.sql_text_ranges` with `<![CDATA[...]]>`.
pub fn wrap_cdata_comparison_edits(xml_text: &str, stmt: &XmlStatement) -> Vec<TextEdit> {
    let idx = LineIndex::new(xml_text);
    let mut edits = Vec::new();
    for seg_range in &stmt.sql_text_ranges {
        let Some(seg_start) = idx.offset(xml_text, seg_range.start) else {
            continue;
        };
        let Some(seg_end) = idx.offset(xml_text, seg_range.end) else {
            continue;
        };
        if seg_end <= seg_start || seg_end > xml_text.len() {
            continue;
        }
        let seg = &xml_text[seg_start..seg_end];
        let mut i = 0usize;
        let bytes = seg.as_bytes();
        while i < bytes.len() {
            if (seg[i..].starts_with("#{") || seg[i..].starts_with("${"))
                && let Some(close) = seg[i + 2..].find('}')
            {
                i += 2 + close + 1;
                continue;
            }
            if seg[i..].starts_with("<![CDATA[")
                && let Some(close) = seg[i + 9..].find("]]>")
            {
                i += 9 + close + 3;
                continue;
            }
            if bytes[i] == b'<' {
                let op_len = if i + 1 < bytes.len() && (bytes[i + 1] == b'=' || bytes[i + 1] == b'>')
                {
                    2
                } else {
                    1
                };
                let abs_s = seg_start + i;
                let abs_e = abs_s + op_len;
                let op = &xml_text[abs_s..abs_e];
                edits.push(TextEdit {
                    range: idx.range(xml_text, abs_s, abs_e),
                    text: format!("<![CDATA[{op}]]>"),
                });
                i += op_len;
                continue;
            }
            i += 1;
        }
    }
    edits
}

pub fn insert_result_map_entries_edit(
    xml_text: &str,
    rm: &XmlResultMap,
    entries_xml: &str,
) -> Option<TextEdit> {
    let idx = LineIndex::new(xml_text);
    let end_off = idx.offset(xml_text, rm.full_range.end)?;
    let close_tag = "</resultMap>";
    let slice = &xml_text[..end_off];
    let close_pos = slice.rfind(close_tag)?;
    let pos = idx.position(xml_text, close_pos);
    Some(TextEdit {
        range: Range::new(pos, pos),
        text: format!("{entries_xml}\n    "),
    })
}

fn find_tag_start(text: &str, tag: &str, from: usize) -> Option<usize> {
    let needle = format!("<{tag}");
    let mut pos = from;
    while let Some(rel) = text[pos..].find(&needle) {
        let idx = pos + rel;
        let after = idx + needle.len();
        if after < text.len() {
            let b = text.as_bytes()[after];
            if b.is_ascii_whitespace() || b == b'>' || b == b'/' {
                return Some(idx);
            }
        }
        pos = after;
    }
    None
}

fn read_tag_name(text: &str, from: usize) -> Option<String> {
    let bytes = text.as_bytes();
    if from >= bytes.len() || !(bytes[from].is_ascii_alphabetic() || bytes[from] == b'_') {
        return None;
    }
    let mut end = from + 1;
    while end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_' || bytes[end] == b'-')
    {
        end += 1;
    }
    Some(text[from..end].to_owned())
}

fn find_tag_open_end(text: &str, start: usize) -> Option<(bool, usize)> {
    let bytes = text.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            let self_closing = i > start && bytes[i - 1] == b'/';
            return Some((self_closing, i + 1));
        }
        i += 1;
    }
    None
}

fn extract_attr_with_span(tag_open: &str, attr_name: &str) -> Option<(String, usize, usize)> {
    let bytes = tag_open.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            i += 1;
            continue;
        }
        if tag_open[i..].starts_with(attr_name) {
            let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let after_name = i + attr_name.len();
            if prev_ok && after_name < bytes.len() {
                let mut j = after_name;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'=' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                        let q = bytes[j];
                        let val_start = j + 1;
                        let mut val_end = val_start;
                        while val_end < bytes.len() && bytes[val_end] != q {
                            val_end += 1;
                        }
                        if val_end < bytes.len() {
                            return Some((
                                tag_open[val_start..val_end].to_owned(),
                                val_start,
                                val_end,
                            ));
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xml_mapper_statements_params_and_result_maps() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<mapper namespace="com.example.mapper.SysUserMapper">
    <resultMap id="BaseResultMap" type="com.example.entity.SysUser">
        <id column="id" property="id"/>
        <result column="user_name" property="userName"/>
    </resultMap>
    <sql id="Base_Column_List">id, user_name</sql>
    <select id="selectByStatusAndRole" resultMap="BaseResultMap">
        SELECT <include refid="Base_Column_List"/>
        FROM sys_user
        <where>
            <if test="status != null and status != ''">
                AND status = #{status}
            </if>
            <if test="ids != null">
                AND id IN
                <foreach collection="ids" item="item" open="(" separator="," close=")">
                    #{item}
                </foreach>
            </if>
        </where>
    </select>
</mapper>
"#;
        let parsed = parse_mybatis_xml("/p/SysUserMapper.xml", xml).unwrap();
        assert_eq!(parsed.namespace, "com.example.mapper.SysUserMapper");
        assert_eq!(parsed.result_maps.len(), 1);
        assert_eq!(parsed.result_maps[0].entries.len(), 2);
        assert_eq!(parsed.sql_fragments.len(), 1);
        assert_eq!(parsed.statements.len(), 1);
        let stmt = &parsed.statements[0];
        assert_eq!(stmt.id, "selectByStatusAndRole");
        assert_eq!(stmt.includes.len(), 1);
        assert_eq!(stmt.includes[0].refid, "Base_Column_List");
        assert_eq!(stmt.ognl_exprs.len(), 3);
        assert_eq!(stmt.params.len(), 2);
        assert!(stmt.params[1].in_foreach_vars.contains(&"item".to_owned()));
        assert!(!stmt.sql_text_ranges.is_empty());
    }
}
