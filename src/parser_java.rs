use crate::model::{
    EntityClass, EntityField, MapperInterface, MapperMethod, MethodParam, MyBatisFramework,
    SqlAnnotation, StatementKind,
};
use crate::text_util::{LineIndex, camel_to_snake, simple_name, strip_bom};
use openidea_plugin::{Range, TextEdit};

/// Parses a Java or Kotlin source file into Mapper interfaces and Entity/POJO classes.
pub fn parse_jvm_source(path: &str, text: &str, language: &str) -> (Vec<MapperInterface>, Vec<EntityClass>) {
    parse_jvm_source_filtered(path, text, language, true, true)
}

/// Selectively parses Mapper interfaces and/or Entity/POJO classes from a Java or Kotlin source file.
pub fn parse_jvm_source_filtered(
    path: &str,
    text: &str,
    language: &str,
    parse_mappers: bool,
    parse_entities: bool,
) -> (Vec<MapperInterface>, Vec<EntityClass>) {
    if !parse_mappers && !parse_entities {
        return (Vec::new(), Vec::new());
    }
    let (clean, _) = strip_bom(text);
    if clean.trim().is_empty() {
        return (Vec::new(), Vec::new());
    }
    let decls = scan_type_declarations(text);
    if decls.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let package = extract_package(clean);
    let imports = extract_imports(clean);
    let mut idx_cache: Option<LineIndex> = None;

    let mut mappers = Vec::new();
    let mut entities = Vec::new();

    for decl in decls {
        if decl.kind == TypeKind::Interface {
            if parse_mappers && is_mybatis_mapper(&decl, text, &imports) {
                let idx = idx_cache.get_or_insert_with(|| LineIndex::new(text));
                let mapper = build_mapper(path, text, idx, &package, &imports, language, &decl);
                mappers.push(mapper);
            }
        } else if parse_entities && is_entity_candidate(&decl, text, &imports) {
            let idx = idx_cache.get_or_insert_with(|| LineIndex::new(text));
            let entity = build_entity(path, text, idx, &package, &imports, language, &decl);
            entities.push(entity);
        }
    }

    (mappers, entities)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TypeKind {
    Interface,
    Class,
    Record,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct TypeDecl {
    kind: TypeKind,
    name: String,
    name_start: usize,
    name_end: usize,
    decl_start: usize,
    header_end: usize,
    body_start: usize,
    body_end: usize,
    annotations: String,
    extends_clause: String,
    doc_comment: String,
}

fn extract_package(text: &str) -> String {
    for line in text.lines().take(40) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("package ") {
            return rest
                .trim_end_matches(';')
                .trim()
                .to_owned();
        }
    }
    String::new()
}

fn extract_imports(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines().take(200) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("import ") {
            let clean = rest
                .strip_prefix("static ")
                .unwrap_or(rest)
                .trim_end_matches(';')
                .trim();
            if !clean.is_empty() {
                out.push(clean.to_owned());
            }
        }
    }
    out
}

fn resolve_type_fqn(raw_type: &str, package: &str, imports: &[String]) -> String {
    let trimmed = raw_type.trim();
    if trimmed.contains('.') {
        return trimmed.to_owned();
    }
    for imp in imports {
        if let Some(last) = imp.rsplit('.').next()
            && last == trimmed
        {
            return imp.clone();
        }
    }
    if package.is_empty() {
        trimmed.to_owned()
    } else {
        format!("{package}.{trimmed}")
    }
}

fn scan_type_declarations(text: &str) -> Vec<TypeDecl> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut depth = 0i32;

    while i < len {
        // Skip comments and strings
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = skip_quoted(text, i);
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(text, i);
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(text, i);
            continue;
        }
        if bytes[i] == b'{' {
            depth += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'}' {
            depth -= 1;
            i += 1;
            continue;
        }

        if depth <= 1 {
            if let Some((kind, kw_len)) = match_type_keyword(text, i) {
                let after_kw = skip_ws(text, i + kw_len);
                if let Some((name, name_start, name_end)) = read_ident(text, after_kw) {
                    if let Some((header_end, body_start, body_end)) = find_type_body(text, name_end) {
                        let decl_start = find_decl_start(text, i);
                        let annotations = text[decl_start..i].to_owned();
                        let header = text[name_end..header_end].trim().to_owned();
                        let doc_comment = extract_preceding_doc(text, decl_start);
                        out.push(TypeDecl {
                            kind,
                            name,
                            name_start,
                            name_end,
                            decl_start,
                            header_end,
                            body_start,
                            body_end,
                            annotations,
                            extends_clause: header,
                            doc_comment,
                        });
                        // Enter body to inspect inner types if needed, or jump to body_start + 1
                        i = body_start + 1;
                        depth += 1;
                        continue;
                    }
                }
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }

    out
}

fn slice_inclusive(text: &str, start: usize, end_incl: usize) -> &str {
    let s = text.floor_char_boundary(start.min(text.len()));
    let e = if end_incl < text.len() {
        text.ceil_char_boundary(end_incl + 1).min(text.len())
    } else {
        text.len()
    };
    if s <= e { &text[s..e] } else { "" }
}

fn match_type_keyword(text: &str, pos: usize) -> Option<(TypeKind, usize)> {
    if !text.is_char_boundary(pos) {
        return None;
    }
    let bytes = text.as_bytes();
    if pos > 0 && is_ident_byte(bytes[pos - 1]) {
        return None;
    }
    let rest = &text[pos..];
    for (kw, kind) in [
        ("interface", TypeKind::Interface),
        ("record", TypeKind::Record),
        ("class", TypeKind::Class),
    ] {
        if rest.starts_with(kw) {
            let after = pos + kw.len();
            if after < bytes.len() && !is_ident_byte(bytes[after]) && (bytes[after].is_ascii_whitespace()) {
                return Some((kind, kw.len()));
            }
        }
    }
    None
}

fn find_type_body(text: &str, from: usize) -> Option<(usize, usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = skip_quoted(text, i);
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(text, i);
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(text, i);
            continue;
        }
        if bytes[i] == b'{' {
            let body_end = find_matching_brace(text, i)
                .unwrap_or_else(|| text.floor_char_boundary(bytes.len().saturating_sub(1)));
            return Some((i, i, body_end));
        }
        if bytes[i] == b';' {
            return None;
        }
        i += 1;
    }
    None
}

fn find_decl_start(text: &str, kw_pos: usize) -> usize {
    let cur_line_start = text[..kw_pos].rfind('\n').map(|p| p + 1).unwrap_or(0);
    let before = &text[..cur_line_start];
    let mut start = cur_line_start;
    for (line_start, line) in line_spans_rev(before) {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("package ")
            || t.starts_with("import ")
            || t.ends_with(';')
            || t.ends_with('}')
            || t.ends_with('{')
            || t.starts_with("*/")
            || t.starts_with("//")
        {
            break;
        }
        start = line_start;
    }
    start
}

fn line_spans_rev(s: &str) -> Vec<(usize, &str)> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (idx, b) in s.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, &s[start..idx]));
            start = idx + 1;
        }
    }
    if start < s.len() {
        lines.push((start, &s[start..]));
    }
    lines.reverse();
    lines
}

fn extract_preceding_doc(text: &str, decl_start: usize) -> String {
    let before = text[..decl_start].trim_end();
    if let Some(end_idx) = before.rfind("*/")
        && end_idx + 2 == before.len()
        && let Some(start_idx) = before[..end_idx].rfind("/**")
    {
        let raw = &before[start_idx + 3..end_idx];
        return raw
            .lines()
            .map(|l| l.trim().trim_start_matches('*').trim())
            .filter(|l| !l.is_empty() && !l.starts_with('@'))
            .collect::<Vec<_>>()
            .join(" ");
    }
    String::new()
}

fn is_mybatis_mapper(decl: &TypeDecl, text: &str, imports: &[String]) -> bool {
    let extends_base_mapper = decl.extends_clause.contains("BaseMapper")
        || decl.extends_clause.contains("MPJBaseMapper")
        || decl.extends_clause.contains("Mapper<");
    let body = slice_inclusive(text, decl.body_start, decl.body_end);
    let has_sql_ann = body.contains("@Select")
        || body.contains("@Insert")
        || body.contains("@Update")
        || body.contains("@Delete");

    let imports_ibatis_mapper = has_ibatis_mapper_import(imports);
    let has_ibatis_fqn_ann =
        has_annotation_token(&decl.annotations, "@org.apache.ibatis.annotations.Mapper");
    let imports_mapstruct = imports.iter().any(|i| i.starts_with("org.mapstruct."));
    let has_mapstruct_fqn_ann = has_annotation_token(&decl.annotations, "@org.mapstruct.Mapper");

    // MapStruct `@Mapper` converters (e.g. `org.mapstruct.Mapper`, often named `*Mapper` or
    // `*Translator`) share the simple annotation name with MyBatis `@Mapper`.
    if (has_mapstruct_fqn_ann || imports_mapstruct)
        && !imports_ibatis_mapper
        && !has_ibatis_fqn_ann
        && !extends_base_mapper
        && !has_sql_ann
    {
        return false;
    }

    let has_explicit_mapper_ann =
        has_ibatis_fqn_ann || has_annotation_token(&decl.annotations, "@Mapper");

    if has_explicit_mapper_ann || extends_base_mapper || has_sql_ann {
        return true;
    }

    // Explicitly exclude Feign clients and MyBatis-Plus/Spring Service interfaces,
    // which often import `com.baomidou.mybatisplus.*` (`IService`, `IPage`, `Page`, etc.).
    let is_feign = has_annotation_token(&decl.annotations, "@FeignClient")
        || decl.name.ends_with("FeignClient")
        || decl.name.ends_with("Feign")
        || imports.iter().any(|i| {
            i.starts_with("org.springframework.cloud.openfeign.")
                || i.starts_with("feign.")
        });
    if is_feign {
        return false;
    }

    let is_service = decl.name.ends_with("Service")
        || decl.extends_clause.contains("IService<")
        || decl.extends_clause.contains("MPJBaseService<")
        || decl.extends_clause.contains("MPJDeepService<")
        || has_annotation_token(&decl.annotations, "@Service");
    if is_service {
        return false;
    }

    if has_annotation_token(&decl.annotations, "@Repository") {
        return true;
    }

    // Only treat mapper-specific imports as mapper signals (avoiding pagination/service/model imports).
    if imports.iter().any(|i| {
        i.starts_with("org.apache.ibatis.annotations.")
            || i.starts_with("com.baomidou.mybatisplus.core.mapper.")
            || i.starts_with("com.github.yulichang.base.MPJBaseMapper")
            || i.starts_with("com.mybatisflex.core.BaseMapper")
            || i.starts_with("tk.mybatis.mapper.common.")
    }) {
        return true;
    }

    if body.contains("@Param") {
        return true;
    }

    decl.name.ends_with("Mapper") || decl.name.ends_with("Dao")
}

fn has_ibatis_mapper_import(imports: &[String]) -> bool {
    imports.iter().any(|i| {
        i == "org.apache.ibatis.annotations.Mapper" || i == "org.apache.ibatis.annotations.*"
    })
}

fn has_mybatis_mapper_annotation(annotations: &str, imports: &[String]) -> bool {
    if has_annotation_token(annotations, "@org.apache.ibatis.annotations.Mapper") {
        return true;
    }
    if !has_annotation_token(annotations, "@Mapper") {
        return false;
    }
    !imports.iter().any(|i| i.starts_with("org.mapstruct.")) || has_ibatis_mapper_import(imports)
}

fn has_annotation_token(annotations: &str, ann: &str) -> bool {
    let bytes = annotations.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = annotations[start..].find(ann) {
        let pos = start + rel;
        let end = pos + ann.len();
        let right_ok = end >= bytes.len() || !is_ident_byte(bytes[end]);
        if right_ok {
            return true;
        }
        start = end;
    }
    false
}

fn is_entity_candidate(decl: &TypeDecl, text: &str, imports: &[String]) -> bool {
    if decl.name.ends_with("Mapper")
        || decl.name.ends_with("Dao")
        || decl.name.ends_with("Service")
        || decl.name.ends_with("ServiceImpl")
        || decl.name.ends_with("Controller")
        || decl.name.ends_with("Config")
        || decl.name.ends_with("Test")
    {
        return false;
    }
    if decl.annotations.contains("@TableName")
        || decl.annotations.contains("@Table")
        || decl.annotations.contains("@Entity")
        || decl.annotations.contains("@MappedSuperclass")
        || decl.annotations.contains("@Data")
        || decl.annotations.contains("@Getter")
        || decl.annotations.contains("@Setter")
        || decl.annotations.contains("@SuperBuilder")
        || decl.annotations.contains("data ")
        || decl.kind == TypeKind::Record
    {
        return true;
    }
    if imports.iter().any(|i| {
        i.contains("com.baomidou.mybatisplus.annotation")
            || i.contains("com.mybatisflex.annotation")
            || i.contains("javax.persistence")
            || i.contains("jakarta.persistence")
            || i.contains("lombok.")
    }) {
        return true;
    }
    let body = slice_inclusive(text, decl.body_start, decl.body_end);
    body.contains("@TableId")
        || body.contains("@TableField")
        || body.contains("private ")
        || body.contains("protected ")
        || body.contains("val ")
        || body.contains("var ")
}

fn detect_framework(decl: &TypeDecl, imports: &[String]) -> MyBatisFramework {
    if decl.extends_clause.contains("MPJBaseMapper")
        || decl.extends_clause.contains("BaseMapper")
        || imports.iter().any(|i| i.contains("com.baomidou.mybatisplus"))
    {
        return MyBatisFramework::MyBatisPlus;
    }
    if imports.iter().any(|i| i.contains("com.mybatisflex")) {
        return MyBatisFramework::MyBatisFlex;
    }
    if imports.iter().any(|i| i.contains("tk.mybatis")) {
        return MyBatisFramework::TkMapper;
    }
    MyBatisFramework::MyBatis
}

fn extract_generic_entity(extends_clause: &str) -> Option<String> {
    let lt = extends_clause.find('<')?;
    let gt = extends_clause[lt + 1..].find('>')?;
    let inner = extends_clause[lt + 1..lt + 1 + gt].trim();
    let first = inner.split(',').next()?.trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_owned())
    }
}

fn extract_super_interfaces(extends_clause: &str) -> Vec<String> {
    let cleaned = extends_clause
        .trim()
        .strip_prefix("extends")
        .or_else(|| extends_clause.trim().strip_prefix(':'))
        .unwrap_or(extends_clause);
    let mut items = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in cleaned.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                let s = cleaned[start..i].trim();
                if !s.is_empty() {
                    items.push(s.to_owned());
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = cleaned[start..].trim();
    if !tail.is_empty() {
        items.push(tail.to_owned());
    }
    items
}

fn build_mapper(
    path: &str,
    text: &str,
    idx: &LineIndex,
    package: &str,
    imports: &[String],
    language: &str,
    decl: &TypeDecl,
) -> MapperInterface {
    let fqn = if package.is_empty() {
        decl.name.clone()
    } else {
        format!("{package}.{}", decl.name)
    };
    let name_range = idx.range(text, decl.name_start, decl.name_end);
    let framework = detect_framework(decl, imports);
    let entity_type = extract_generic_entity(&decl.extends_clause)
        .map(|t| resolve_type_fqn(&t, package, imports));
    let super_interfaces = extract_super_interfaces(&decl.extends_clause);
    let methods = if language == "kotlin" {
        parse_kotlin_methods(text, idx, decl.body_start, decl.body_end)
    } else {
        parse_java_methods(text, idx, decl.body_start, decl.body_end)
    };

    MapperInterface {
        fqn,
        simple_name: decl.name.clone(),
        package: package.to_owned(),
        path: path.to_owned(),
        language: language.to_owned(),
        line: name_range.start.line,
        name_range,
        body_end_offset: decl.body_end,
        framework,
        entity_type,
        super_interfaces,
        methods,
        has_mapper_annotation: has_mybatis_mapper_annotation(&decl.annotations, imports),
    }
}

fn parse_java_methods(
    text: &str,
    idx: &LineIndex,
    body_start: usize,
    body_end: usize,
) -> Vec<MapperMethod> {
    let mut methods = Vec::new();
    let bytes = text.as_bytes();
    let mut i = body_start + 1;
    let mut depth = 0i32;
    let mut item_start = i;

    while i < body_end {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = skip_quoted(text, i);
            continue;
        }
        if i + 1 < body_end && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(text, i);
            continue;
        }
        if i + 1 < body_end && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(text, i);
            continue;
        }

        if bytes[i] == b'(' {
            // Check if this is at interface member level (depth == 0) and NOT inside an annotation
            if depth == 0 {
                let prefix = &text[item_start..i];
                if let Some(method) = try_parse_java_method_at_paren(text, idx, item_start, i, body_end) {
                    let end_off = method.1;
                    methods.push(method.0);
                    i = end_off + 1;
                    item_start = i;
                    continue;
                }
                let _ = prefix;
            }
            depth += 1;
        } else if bytes[i] == b')' {
            depth -= 1;
        } else if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth <= 0 {
                depth = 0;
                item_start = i + 1;
            }
        } else if bytes[i] == b';' && depth == 0 {
            item_start = i + 1;
        }
        i += 1;
    }
    methods
}

fn try_parse_java_method_at_paren(
    text: &str,
    idx: &LineIndex,
    item_start: usize,
    open_paren: usize,
    body_end: usize,
) -> Option<(MapperMethod, usize)> {
    // Make sure the identifier right before `(` is not an annotation like `@Select(`
    let before_paren = text[item_start..open_paren].trim_end();
    let (name, rel_name_start, rel_name_end) = trailing_ident(before_paren)?;
    let abs_name_start = item_start + rel_name_start;
    let abs_name_end = item_start + rel_name_end;
    if abs_name_start > 0 && text.as_bytes()[abs_name_start - 1] == b'@' {
        return None;
    }
    if matches!(
        name.as_str(),
        "if" | "for" | "while" | "switch" | "catch" | "return" | "new"
    ) {
        return None;
    }

    let close_paren = find_matching_paren(text, open_paren, body_end)?;
    let mut after = skip_ws(text, close_paren + 1);
    let mut is_default_method = false;
    let mut stmt_end = after;
    let bytes = text.as_bytes();
    while stmt_end < body_end {
        if bytes[stmt_end] == b';' {
            break;
        }
        if bytes[stmt_end] == b'{' {
            is_default_method = true;
            stmt_end = find_matching_brace(text, stmt_end).unwrap_or(stmt_end);
            break;
        }
        stmt_end += 1;
    }
    after = stmt_end.min(body_end);

    let raw_header = &text[item_start..abs_name_start];
    let lead_ws = raw_header.len() - raw_header.trim_start().len();
    let header_before_name = raw_header.trim();
    let (ann_block, return_type) = split_annotations_and_return_type(header_before_name);
    if return_type.is_empty() {
        return None;
    }
    let sql_annotation = parse_sql_annotation(&ann_block, text, idx, item_start + lead_ws);
    let result_map_annotation = parse_result_map_annotation(&ann_block);
    let params_slice_start = open_paren + 1;
    let params_raw = &text[params_slice_start..close_paren];
    let params = parse_java_params(params_raw, params_slice_start, text, idx);

    let name_range = idx.range(text, abs_name_start, abs_name_end);
    let full_range = idx.range(text, item_start, after + 1);
    Some((
        MapperMethod {
            name,
            name_range,
            full_range,
            line: name_range.start.line,
            unwrapped_return_type: unwrap_return_type(&return_type),
            return_type,
            params,
            sql_annotation,
            result_map_annotation,
            is_default_method,
        },
        after,
    ))
}

fn parse_kotlin_methods(
    text: &str,
    idx: &LineIndex,
    body_start: usize,
    body_end: usize,
) -> Vec<MapperMethod> {
    let mut methods = Vec::new();
    let body = slice_inclusive(text, body_start, body_end);
    let mut search_from = 0usize;
    while let Some(rel) = body[search_from..].find("fun ") {
        let kw_pos = body_start + search_from + rel;
        let after_fun = skip_ws(text, kw_pos + 4);
        if let Some((name, name_start, name_end)) = read_ident(text, after_fun) {
            let paren_pos = skip_ws(text, name_end);
            if paren_pos < body_end && text.as_bytes()[paren_pos] == b'(' {
                if let Some(close_paren) = find_matching_paren(text, paren_pos, body_end) {
                    let item_start = find_decl_start(text, kw_pos).max(body_start + 1);
                    let ann_block = &text[item_start..kw_pos];
                    let sql_annotation = parse_sql_annotation(ann_block, text, idx, item_start);
                    let result_map_annotation = parse_result_map_annotation(ann_block);
                    let params = parse_kotlin_params(
                        &text[paren_pos + 1..close_paren],
                        paren_pos + 1,
                        text,
                        idx,
                    );
                    let safe_body_end = text.floor_char_boundary(body_end).max(close_paren + 1);
                    let after_paren = &text[close_paren + 1..safe_body_end];
                    let (return_type, end_off, is_default) =
                        parse_kotlin_return_and_end(after_paren, close_paren + 1);
                    let name_range = idx.range(text, name_start, name_end);
                    let full_range = idx.range(text, item_start, end_off);
                    methods.push(MapperMethod {
                        name,
                        name_range,
                        full_range,
                        line: name_range.start.line,
                        unwrapped_return_type: unwrap_return_type(&return_type),
                        return_type,
                        params,
                        sql_annotation,
                        result_map_annotation,
                        is_default_method: is_default,
                    });
                    search_from = (end_off.saturating_sub(body_start)).max(search_from + rel + 4);
                    continue;
                }
            }
        }
        search_from += rel + 4;
    }
    methods
}

fn parse_kotlin_return_and_end(after_paren: &str, base: usize) -> (String, usize, bool) {
    let trimmed = after_paren.trim_start();
    let ws_skip = after_paren.len() - trimmed.len();
    if let Some(rest) = trimmed.strip_prefix(':') {
        let mut end = 0usize;
        let mut is_default = false;
        let mut angle = 0i32;
        for (i, ch) in rest.char_indices() {
            match ch {
                '<' => angle += 1,
                '>' => angle -= 1,
                '\n' | '\r' if angle == 0 => {
                    end = i;
                    break;
                }
                '{' | '=' if angle == 0 => {
                    is_default = true;
                    end = i;
                    break;
                }
                _ => {}
            }
            end = i + ch.len_utf8();
        }
        let ret = rest[..end].trim().to_owned();
        (ret, base + ws_skip + 1 + end, is_default)
    } else {
        let is_default = trimmed.starts_with('{') || trimmed.starts_with('=');
        ("Unit".to_owned(), base + ws_skip, is_default)
    }
}

fn split_annotations_and_return_type(header: &str) -> (String, String) {
    let bytes = header.as_bytes();
    let mut i = 0usize;
    let mut last_ann_end = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(header, i);
            last_ann_end = i;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(header, i);
            last_ann_end = i;
            continue;
        }
        if bytes[i] == b'@' {
            i += 1;
            while i < bytes.len() && (is_ident_byte(bytes[i]) || bytes[i] == b'.') {
                i += 1;
            }
            let after_name = skip_ws(header, i);
            if after_name < bytes.len() && bytes[after_name] == b'(' {
                if let Some(close) = find_matching_paren(header, after_name, bytes.len()) {
                    i = close + 1;
                }
            }
            last_ann_end = i;
            continue;
        }
        break;
    }
    let ann = header[..last_ann_end].trim().to_owned();
    let mut ret = header[last_ann_end..].trim().to_owned();
    loop {
        let mut stripped_any = false;
        for modifier in ["public ", "default ", "abstract ", "static "] {
            if let Some(stripped) = ret.strip_prefix(modifier) {
                ret = stripped.trim().to_owned();
                stripped_any = true;
            }
        }
        if !stripped_any {
            break;
        }
    }
    (ann, ret)
}

fn parse_sql_annotation(
    ann_block: &str,
    full_text: &str,
    idx: &LineIndex,
    base_offset: usize,
) -> Option<SqlAnnotation> {
    let tags = [
        ("@SelectProvider", StatementKind::Select, true),
        ("@InsertProvider", StatementKind::Insert, true),
        ("@UpdateProvider", StatementKind::Update, true),
        ("@DeleteProvider", StatementKind::Delete, true),
        ("@Select", StatementKind::Select, false),
        ("@Insert", StatementKind::Insert, false),
        ("@Update", StatementKind::Update, false),
        ("@Delete", StatementKind::Delete, false),
    ];
    for (pat, kind, is_provider) in tags {
        if let Some(rel) = ann_block.find(pat) {
            let after_name = rel + pat.len();
            let paren = skip_ws(ann_block, after_name);
            let mut sql_chunks = Vec::new();
            let mut sql_literal_ranges = Vec::new();
            let mut end_rel = after_name;
            if paren < ann_block.len() && ann_block.as_bytes()[paren] == b'(' {
                if let Some(close) = find_matching_paren(ann_block, paren, ann_block.len()) {
                    end_rel = close + 1;
                    let inner = &ann_block[paren + 1..close];
                    for (val, rs, re) in extract_string_literals_with_spans(inner) {
                        if !is_provider && re > rs {
                            let abs_s = base_offset + paren + 1 + rs;
                            let abs_e = base_offset + paren + 1 + re;
                            sql_literal_ranges.push(idx.range(full_text, abs_s, abs_e));
                        }
                        sql_chunks.push(val);
                    }
                }
            }
            let raw_sql = sql_chunks.join("\n");
            let abs_start = base_offset + rel;
            let abs_end = base_offset + end_rel;
            let range = idx.range(full_text, abs_start, abs_end);
            return Some(SqlAnnotation {
                kind,
                is_provider,
                sql_chunks,
                sql_literal_ranges,
                raw_sql,
                range,
                line: range.start.line,
            });
        }
    }
    None
}

fn parse_result_map_annotation(ann_block: &str) -> Option<String> {
    let pos = ann_block.find("@ResultMap")?;
    let paren = skip_ws(ann_block, pos + "@ResultMap".len());
    if paren < ann_block.len() && ann_block.as_bytes()[paren] == b'(' {
        let close = find_matching_paren(ann_block, paren, ann_block.len())?;
        let lits = extract_string_literals(&ann_block[paren + 1..close]);
        return lits.into_iter().next();
    }
    None
}

fn parse_java_params(
    params_raw: &str,
    base_offset: usize,
    full_text: &str,
    idx: &LineIndex,
) -> Vec<MethodParam> {
    let mut out = Vec::new();
    for (rel_start, rel_end, part) in split_top_level_commas(params_raw) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let trim_lead = part.len() - part.trim_start().len();
        let abs_start = base_offset + rel_start + trim_lead;
        let abs_end = base_offset + rel_end;
        let (param_annotation, param_ann_range) =
            extract_param_annotation(trimmed, abs_start, full_text, idx);
        let (_, clean_decl) = split_annotations_and_return_type(trimmed);
        if let Some((name, rel_n_start, rel_n_end)) = trailing_ident(&clean_decl) {
            let java_type = clean_decl[..rel_n_start].trim().to_owned();
            let clean_offset_in_trimmed = trimmed.len() - clean_decl.len();
            let abs_name_start = abs_start + clean_offset_in_trimmed + rel_n_start;
            let abs_name_end = abs_start + clean_offset_in_trimmed + rel_n_end;
            out.push(MethodParam {
                name,
                param_annotation,
                java_type,
                range: idx.range(full_text, abs_start, abs_end),
                name_range: idx.range(full_text, abs_name_start, abs_name_end),
                param_annotation_range: param_ann_range,
            });
        }
    }
    out
}

fn parse_kotlin_params(
    params_raw: &str,
    base_offset: usize,
    full_text: &str,
    idx: &LineIndex,
) -> Vec<MethodParam> {
    let mut out = Vec::new();
    for (rel_start, rel_end, part) in split_top_level_commas(params_raw) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let trim_lead = part.len() - part.trim_start().len();
        let abs_start = base_offset + rel_start + trim_lead;
        let abs_end = base_offset + rel_end;
        let (param_annotation, param_ann_range) =
            extract_param_annotation(trimmed, abs_start, full_text, idx);
        let (_, clean_decl) = split_annotations_and_return_type(trimmed);
        if let Some((name_part, type_part)) = clean_decl.split_once(':') {
            let name = name_part
                .trim()
                .trim_start_matches("val ")
                .trim_start_matches("var ")
                .trim()
                .to_owned();
            let java_type = type_part.split('=').next().unwrap_or(type_part).trim().to_owned();
            let name_pos = trimmed.find(&name).unwrap_or(0);
            let abs_n_start = abs_start + name_pos;
            let abs_n_end = abs_n_start + name.len();
            out.push(MethodParam {
                name,
                param_annotation,
                java_type,
                range: idx.range(full_text, abs_start, abs_end),
                name_range: idx.range(full_text, abs_n_start, abs_n_end),
                param_annotation_range: param_ann_range,
            });
        }
    }
    out
}

fn extract_param_annotation(
    param_slice: &str,
    abs_start: usize,
    full_text: &str,
    idx: &LineIndex,
) -> (Option<String>, Option<Range>) {
    let Some(pos) = param_slice.find("@Param") else {
        return (None, None);
    };
    let paren = skip_ws(param_slice, pos + "@Param".len());
    if paren < param_slice.len() && param_slice.as_bytes()[paren] == b'(' {
        if let Some(close) = find_matching_paren(param_slice, paren, param_slice.len()) {
            let inner = &param_slice[paren + 1..close];
            if let Some((val, rel_v_start, rel_v_end)) = first_string_literal_with_span(inner) {
                let abs_v_start = abs_start + paren + 1 + rel_v_start;
                let abs_v_end = abs_start + paren + 1 + rel_v_end;
                return (Some(val), Some(idx.range(full_text, abs_v_start, abs_v_end)));
            }
        }
    }
    (None, None)
}

fn build_entity(
    path: &str,
    text: &str,
    idx: &LineIndex,
    package: &str,
    imports: &[String],
    language: &str,
    decl: &TypeDecl,
) -> EntityClass {
    let fqn = if package.is_empty() {
        decl.name.clone()
    } else {
        format!("{package}.{}", decl.name)
    };
    let explicit_table = extract_annotation_attr(&decl.annotations, "@TableName", "value")
        .or_else(|| extract_annotation_attr(&decl.annotations, "@Table", "name"));
    let type_alias = extract_annotation_attr(&decl.annotations, "@Alias", "value");
    let table_name = explicit_table
        .clone()
        .unwrap_or_else(|| camel_to_snake(&decl.name));
    let super_class = extract_super_class(&decl.extends_clause, language, imports);

    let fields = if decl.kind == TypeKind::Record {
        parse_record_fields(text, idx, decl)
    } else if language == "kotlin" {
        parse_kotlin_entity_fields(text, idx, decl)
    } else {
        parse_java_entity_fields(text, idx, decl)
    };

    let class_comment = if decl.doc_comment.trim().is_empty() {
        extract_annotation_attr(&decl.annotations, "@Schema", "description")
            .or_else(|| extract_annotation_attr(&decl.annotations, "@Schema", "title"))
            .or_else(|| extract_annotation_attr(&decl.annotations, "@ApiModel", "description"))
            .or_else(|| extract_annotation_attr(&decl.annotations, "@ApiModel", "value"))
            .unwrap_or_default()
    } else {
        decl.doc_comment.clone()
    };

    let name_range = idx.range(text, decl.name_start, decl.name_end);
    EntityClass {
        fqn,
        simple_name: decl.name.clone(),
        package: package.to_owned(),
        path: path.to_owned(),
        language: language.to_owned(),
        line: name_range.start.line,
        name_range,
        table_name,
        explicit_table_name: explicit_table.is_some(),
        type_alias,
        super_class,
        fields,
        is_lombok: decl.annotations.contains("@Data")
            || decl.annotations.contains("@Getter")
            || decl.annotations.contains("@Builder"),
        is_record: decl.kind == TypeKind::Record,
        is_kotlin_data: decl.annotations.contains("data"),
        comment: class_comment,
    }
}

fn extract_super_class(
    extends_clause: &str,
    language: &str,
    imports: &[String],
) -> Option<String> {
    let trimmed = extends_clause.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Skip optional leading class type parameters `<T extends Foo>` so `extends` inside generic
    // bounds is never confused with the class's own superclass clause.
    let mut rest = trimmed;
    if rest.starts_with('<') {
        let mut depth = 0i32;
        let mut end = None;
        for (i, ch) in rest.char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i + ch.len_utf8());
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(e) = end {
            rest = rest[e..].trim_start();
        }
    }

    if language == "kotlin" {
        // Find top-level `:` outside primary constructor `(...)` and type parameters `<...>`.
        let mut paren_depth = 0i32;
        let mut angle_depth = 0i32;
        let mut colon_pos = None;
        for (i, ch) in rest.char_indices() {
            match ch {
                '(' => paren_depth += 1,
                ')' => paren_depth = (paren_depth - 1).max(0),
                '<' => angle_depth += 1,
                '>' => angle_depth = (angle_depth - 1).max(0),
                ':' if paren_depth == 0 && angle_depth == 0 => {
                    colon_pos = Some(i + 1);
                    break;
                }
                _ => {}
            }
        }
        let after_colon = rest.get(colon_pos?..)?.trim();
        let mut supertypes = Vec::new();
        let mut start = 0usize;
        let mut p_depth = 0i32;
        let mut a_depth = 0i32;
        for (i, ch) in after_colon.char_indices() {
            match ch {
                '(' => p_depth += 1,
                ')' => p_depth = (p_depth - 1).max(0),
                '<' => a_depth += 1,
                '>' => a_depth = (a_depth - 1).max(0),
                ',' if p_depth == 0 && a_depth == 0 => {
                    let s = after_colon[start..i].trim();
                    if !s.is_empty() {
                        supertypes.push(s);
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
        let tail = after_colon[start..].trim();
        if !tail.is_empty() {
            supertypes.push(tail);
        }
        // In Kotlin, inheriting from a class invokes its constructor `BaseEntity(...)`; prefer
        // an entry with `(` over interfaces, then fall back to the first non-marker supertype.
        let chosen = supertypes
            .iter()
            .copied()
            .find(|s| s.contains('('))
            .or_else(|| {
                supertypes.iter().copied().find(|s| {
                    let base = strip_super_type_name(s);
                    !matches!(
                        base.rsplit('.').next().unwrap_or(base),
                        "Serializable" | "Cloneable" | "Comparable" | "AutoCloseable"
                    )
                })
            })?;
        return resolve_super_class_name(chosen, imports);
    }

    // Java: find the `extends` keyword at angle-bracket depth 0.
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    let mut angle_depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => {
                angle_depth += 1;
                i += 1;
            }
            b'>' => {
                angle_depth = (angle_depth - 1).max(0);
                i += 1;
            }
            _ if angle_depth == 0 && rest[i..].starts_with("extends") => {
                let left_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
                let after = i + "extends".len();
                let right_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
                if left_ok && right_ok {
                    let after_kw = rest[after..].trim_start();
                    let raw = after_kw
                        .split(|c: char| {
                            c.is_whitespace() || matches!(c, '<' | '{' | ',' | '(')
                        })
                        .next()
                        .unwrap_or("");
                    return resolve_super_class_name(raw, imports);
                }
                i += 1;
            }
            _ => {
                i += rest[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    None
}

fn strip_super_type_name(raw: &str) -> &str {
    raw.split(['<', '(', '{', ','])
        .next()
        .unwrap_or(raw)
        .trim()
}

fn resolve_super_class_name(raw_name: &str, imports: &[String]) -> Option<String> {
    let base = strip_super_type_name(raw_name);
    if base.is_empty() || matches!(base, "implements" | "permits") {
        return None;
    }
    if base.contains('.') {
        return Some(base.to_owned());
    }
    for imp in imports {
        if let Some(last) = imp.rsplit('.').next()
            && last == base
        {
            return Some(imp.clone());
        }
    }
    Some(base.to_owned())
}

fn parse_record_fields(text: &str, idx: &LineIndex, decl: &TypeDecl) -> Vec<EntityField> {
    let header = &text[decl.name_end..decl.header_end];
    let Some(open) = header.find('(') else {
        return Vec::new();
    };
    let Some(close) = find_matching_paren(header, open, header.len()) else {
        return Vec::new();
    };
    let base = decl.name_end + open + 1;
    let params = parse_java_params(&header[open + 1..close], base, text, idx);
    params
        .into_iter()
        .map(|p| EntityField {
            column_name: camel_to_snake(&p.name),
            name: p.name,
            name_range: p.name_range,
            java_type: p.java_type,
            explicit_column: false,
            is_pk: false,
            pk_type: None,
            exist: true,
            nullable: true,
            comment: String::new(),
        })
        .collect()
}

fn parse_java_entity_fields(text: &str, idx: &LineIndex, decl: &TypeDecl) -> Vec<EntityField> {
    let mut fields = Vec::new();
    let body = slice_inclusive(text, decl.body_start, decl.body_end);
    let mut depth = 0i32;
    let mut paren_depth = 0i32;
    let mut seen_eq_at_top = false;
    let mut stmt_start = 1usize;
    let bytes = body.as_bytes();
    let mut i = 1usize;

    while i + 1 < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = skip_quoted(body, i);
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(body, i);
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(body, i);
            continue;
        }
        if bytes[i] == b'(' && depth == 0 {
            paren_depth += 1;
        } else if bytes[i] == b')' && depth == 0 {
            paren_depth = (paren_depth - 1).max(0);
        } else if bytes[i] == b'=' && depth == 0 && paren_depth == 0 {
            seen_eq_at_top = true;
        } else if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth <= 0 {
                depth = 0;
                // Only advance past method/initializer blocks; keep statements intact when
                // `{...}` is inside annotation args (e.g. `@SuppressWarnings({"a"})`) or
                // a field initializer (e.g. `private String[] arr = {"a", "b"};`).
                if paren_depth == 0 && !seen_eq_at_top {
                    stmt_start = i + 1;
                }
            }
        } else if bytes[i] == b';' && depth == 0 && paren_depth == 0 {
            let stmt = &body[stmt_start..i];
            if !looks_like_method_decl(stmt) {
                if let Some(field) = parse_single_java_field(
                    stmt,
                    decl.body_start + stmt_start,
                    text,
                    idx,
                ) {
                    fields.push(field);
                }
            }
            stmt_start = i + 1;
            seen_eq_at_top = false;
        }
        i += 1;
    }
    fields
}

fn looks_like_method_decl(stmt: &str) -> bool {
    let (_, clean) = split_annotations_and_return_type(stmt.trim());
    // Strip any inline comments or annotations after modifiers before inspecting LHS of `=`
    let stripped = strip_comments_and_inline_annotations(&clean);
    let lhs = stripped.split('=').next().unwrap_or(&stripped);
    lhs.contains('(')
}

fn strip_comments_and_inline_annotations(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let end = skip_quoted(s, i);
            out.push_str(&s[i..end]);
            i = end;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(s, i);
            out.push(' ');
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(s, i);
            out.push(' ');
            continue;
        }
        if bytes[i] == b'@' {
            i += 1;
            while i < bytes.len() && (is_ident_byte(bytes[i]) || bytes[i] == b'.') {
                i += 1;
            }
            let after = skip_ws(s, i);
            if after < bytes.len() && bytes[after] == b'(' {
                if let Some(close) = find_matching_paren(s, after, bytes.len()) {
                    i = close + 1;
                }
            }
            out.push(' ');
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_last_javadoc_in_slice(slice: &str) -> String {
    let Some(end_idx) = slice.rfind("*/") else {
        return String::new();
    };
    let Some(start_idx) = slice[..end_idx].rfind("/**") else {
        return String::new();
    };
    let raw = &slice[start_idx + 3..end_idx];
    raw.lines()
        .map(|l| l.trim().trim_start_matches('*').trim())
        .filter(|l| !l.is_empty() && !l.starts_with('@'))
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_single_java_field(
    stmt: &str,
    abs_stmt_start: usize,
    full_text: &str,
    idx: &LineIndex,
) -> Option<EntityField> {
    let trimmed = stmt.trim();
    if trimmed.is_empty() {
        return None;
    }
    let trim_lead = stmt.len() - stmt.trim_start().len();
    let abs_start = abs_stmt_start + trim_lead;

    // Separate leading comments and annotations from declaration
    let mut ann_end = 0usize;
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(trimmed, i);
            ann_end = i;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(trimmed, i);
            ann_end = i;
            continue;
        }
        if bytes[i] == b'@' {
            i += 1;
            while i < bytes.len() && (is_ident_byte(bytes[i]) || bytes[i] == b'.') {
                i += 1;
            }
            let after = skip_ws(trimmed, i);
            if after < bytes.len() && bytes[after] == b'(' {
                if let Some(close) = find_matching_paren(trimmed, after, bytes.len()) {
                    i = close + 1;
                }
            }
            ann_end = i;
            continue;
        }
        break;
    }

    let annotations = &trimmed[..ann_end];
    let doc_comment = {
        let inline_doc = extract_last_javadoc_in_slice(annotations);
        if inline_doc.is_empty() {
            extract_preceding_doc(full_text, abs_start)
        } else {
            inline_doc
        }
    };

    let decl_part = trimmed[ann_end..].trim();
    if decl_part.is_empty() {
        return None;
    }
    let raw_lhs = decl_part.split('=').next()?.trim();
    let lhs_clean = strip_comments_and_inline_annotations(raw_lhs);
    let lhs_trimmed = lhs_clean.trim();
    if lhs_trimmed
        .split_whitespace()
        .any(|tok| tok == "static" || tok == "return" || tok == "throw")
    {
        return None;
    }

    let (name, rel_n_start, rel_n_end) = trailing_ident(raw_lhs)?;
    if name == "serialVersionUID" {
        return None;
    }

    // Compute Java type by stripping modifiers in any order from the cleaned LHS prefix before the field name.
    let mut type_part = lhs_trimmed
        .strip_suffix(name.as_str())
        .unwrap_or(lhs_trimmed)
        .trim();
    loop {
        let mut stripped_any = false;
        for m in [
            "private",
            "protected",
            "public",
            "final",
            "transient",
            "volatile",
        ] {
            if let Some(rest) = type_part.strip_prefix(m)
                && rest.starts_with(char::is_whitespace)
            {
                type_part = rest.trim();
                stripped_any = true;
            }
        }
        if !stripped_any {
            break;
        }
    }
    if type_part.is_empty() {
        return None;
    }

    let decl_abs = abs_start + (trimmed.len() - trimmed[ann_end..].trim_start().len());
    let name_range = idx.range(full_text, decl_abs + rel_n_start, decl_abs + rel_n_end);

    // Collect annotations from both leading block and any inline annotations on the declaration line.
    let full_ann_scope = if raw_lhs.contains('@') {
        format!("{annotations}\n{raw_lhs}")
    } else {
        annotations.to_owned()
    };
    let is_pk = has_annotation_token(&full_ann_scope, "@TableId")
        || has_annotation_token(&full_ann_scope, "@Id");
    let pk_type = extract_annotation_attr(&full_ann_scope, "@TableId", "type");
    let explicit_col = extract_annotation_attr(&full_ann_scope, "@TableField", "value")
        .or_else(|| extract_annotation_attr(&full_ann_scope, "@TableId", "value"))
        .or_else(|| extract_annotation_attr(&full_ann_scope, "@Column", "name"));
    let exist = !has_annotation_token(&full_ann_scope, "@Transient")
        && !full_ann_scope.contains("exist = false")
        && !full_ann_scope.contains("exist=false");
    let nullable = !is_pk
        && !has_annotation_token(&full_ann_scope, "@NotNull")
        && !has_annotation_token(&full_ann_scope, "@NotBlank")
        && !full_ann_scope.contains("nullable = false");

    let column_name = explicit_col
        .clone()
        .unwrap_or_else(|| camel_to_snake(&name));
    let comment = if doc_comment.trim().is_empty() {
        extract_annotation_attr(&full_ann_scope, "@Schema", "description")
            .or_else(|| extract_annotation_attr(&full_ann_scope, "@Schema", "title"))
            .or_else(|| extract_annotation_attr(&full_ann_scope, "@ApiModelProperty", "value"))
            .or_else(|| extract_annotation_attr(&full_ann_scope, "@ApiModelProperty", "notes"))
            .unwrap_or_default()
    } else {
        doc_comment
    };

    Some(EntityField {
        name,
        name_range,
        java_type: type_part.to_owned(),
        column_name,
        explicit_column: explicit_col.is_some(),
        is_pk,
        pk_type,
        exist,
        nullable,
        comment,
    })
}

fn parse_kotlin_entity_fields(text: &str, idx: &LineIndex, decl: &TypeDecl) -> Vec<EntityField> {
    let mut fields = Vec::new();
    let header_slice = &text[decl.name_end..decl.header_end];
    if let Some(open) = header_slice.find('(')
        && let Some(close) = find_matching_paren(header_slice, open, header_slice.len())
    {
        let base = decl.name_end + open + 1;
        for param in parse_kotlin_params(&header_slice[open + 1..close], base, text, idx) {
            fields.push(EntityField {
                column_name: camel_to_snake(&param.name),
                name: param.name,
                name_range: param.name_range,
                java_type: param.java_type,
                explicit_column: false,
                is_pk: false,
                pk_type: None,
                exist: true,
                nullable: true,
                comment: String::new(),
            });
        }
    }
    let body = slice_inclusive(text, decl.body_start, decl.body_end);
    for line in body.lines() {
        let t = line.trim();
        if (t.starts_with("var ") || t.starts_with("val "))
            && let Some((lhs, rhs)) = t.split_once(':')
        {
            let name = lhs
                .trim_start_matches("var ")
                .trim_start_matches("val ")
                .trim()
                .to_owned();
            let java_type = rhs.split('=').next().unwrap_or(rhs).trim().to_owned();
            if let Some(rel) = body.find(line)
                && let Some(nrel) = line.find(&name)
            {
                let abs_n = decl.body_start + rel + nrel;
                fields.push(EntityField {
                    column_name: camel_to_snake(&name),
                    name: name.clone(),
                    name_range: idx.range(text, abs_n, abs_n + name.len()),
                    java_type,
                    explicit_column: false,
                    is_pk: false,
                    pk_type: None,
                    exist: true,
                    nullable: true,
                    comment: String::new(),
                });
            }
        }
    }
    fields
}

/// Builds a TextEdit that adds `@Param("name")` to unannotated parameters of a Mapper method.
pub fn add_param_annotations_edit(
    doc_text: &str,
    method: &MapperMethod,
    is_kotlin: bool,
) -> Option<Vec<TextEdit>> {
    let idx = LineIndex::new(doc_text);
    let mut edits = Vec::new();
    for p in &method.params {
        if p.param_annotation.is_some() {
            continue;
        }
        let pos = if is_kotlin {
            p.name_range.start
        } else {
            p.range.start
        };
        edits.push(TextEdit {
            range: Range::new(pos, pos),
            text: format!("@Param(\"{}\") ", p.name),
        });
    }
    // Add `import org.apache.ibatis.annotations.Param;` if absent
    if !edits.is_empty() && !doc_text.contains("org.apache.ibatis.annotations.Param") {
        if let Some(pkg_end) = doc_text.find("package ").and_then(|p| doc_text[p..].find('\n').map(|n| p + n + 1)) {
            let pos = idx.position(doc_text, pkg_end);
            let import_line = if is_kotlin {
                "import org.apache.ibatis.annotations.Param\n"
            } else {
                "import org.apache.ibatis.annotations.Param;\n"
            };
            edits.push(TextEdit {
                range: Range::new(pos, pos),
                text: import_line.to_owned(),
            });
        }
    }
    if edits.is_empty() { None } else { Some(edits) }
}

/// Converts an annotated Mapper method (`@Select(...)`) into XML statement text and returns the edit to strip the annotation.
pub fn annotation_to_xml_edit(
    doc_text: &str,
    method: &MapperMethod,
) -> Option<(TextEdit, String)> {
    let ann = method.sql_annotation.as_ref()?;
    if ann.is_provider {
        return None;
    }
    let idx = LineIndex::new(doc_text);
    let start_off = idx.offset(doc_text, ann.range.start)?;
    let mut end_off = idx.offset(doc_text, ann.range.end)?;
    while end_off < doc_text.len()
        && matches!(doc_text.as_bytes()[end_off], b' ' | b'\t' | b'\r' | b'\n')
    {
        end_off += 1;
        if doc_text.as_bytes()[end_off - 1] == b'\n' {
            break;
        }
    }
    let edit = TextEdit {
        range: idx.range(doc_text, start_off, end_off),
        text: String::new(),
    };
    let tag = ann.kind.tag_name();
    let result_attr = if ann.kind == StatementKind::Select {
        let rt = simple_name(&method.unwrapped_return_type);
        if rt.is_empty() || rt == "void" || rt == "Void" {
            String::new()
        } else {
            format!(" resultType=\"{}\"", method.unwrapped_return_type)
        }
    } else {
        String::new()
    };
    let xml_stmt = format!(
        "    <{tag} id=\"{}\"{result_attr}>\n        {}\n    </{tag}>\n",
        method.name,
        ann.raw_sql.trim()
    );
    Some((edit, xml_stmt))
}

/// Generates an edit that inserts `@Select`/`@Insert`/`@Update`/`@Delete` on a Java or Kotlin Mapper method.
pub fn insert_sql_annotation_edit(
    doc_text: &str,
    method: &MapperMethod,
    kind: StatementKind,
    sql: &str,
    is_kotlin: bool,
) -> Option<TextEdit> {
    if method.sql_annotation.is_some() {
        return None;
    }
    let ann_name = match kind {
        StatementKind::Select => "@Select",
        StatementKind::Insert => "@Insert",
        StatementKind::Update => "@Update",
        StatementKind::Delete => "@Delete",
    };
    let line_str = doc_text.lines().nth(method.line as usize)?;
    let indent_len = line_str.len() - line_str.trim_start().len();
    let indent = &line_str[..indent_len];
    let lines: Vec<&str> = sql
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }

    let ann_text = if lines.len() == 1 {
        let escaped = lines[0].replace('\\', "\\\\").replace('"', "\\\"");
        format!("{indent}{ann_name}(\"{escaped}\")\n")
    } else if is_kotlin {
        let body = lines
            .iter()
            .map(|l| format!("{indent}    {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        format!("{indent}{ann_name}(\n{indent}    \"\"\"\n{body}\n{indent}    \"\"\"\n{indent})\n")
    } else {
        let items = lines
            .iter()
            .enumerate()
            .map(|(idx, l)| {
                let escaped = l.replace('\\', "\\\\").replace('"', "\\\"");
                let suffix = if idx + 1 < lines.len() { " " } else { "" };
                format!("{indent}    \"{escaped}{suffix}\"")
            })
            .collect::<Vec<_>>()
            .join(",\n");
        format!("{indent}{ann_name}({{\n{items}\n{indent}}})\n")
    };

    let pos = openidea_plugin::Position::new(method.line, 0);
    Some(TextEdit {
        range: Range::new(pos, pos),
        text: ann_text,
    })
}

/// Inserts a method signature into a Mapper interface right before its closing `}`.
pub fn insert_mapper_method_edit(
    doc_text: &str,
    mapper: &MapperInterface,
    method_signature: &str,
) -> TextEdit {
    let idx = LineIndex::new(doc_text);
    let pos = idx.position(doc_text, mapper.body_end_offset);
    TextEdit {
        range: Range::new(pos, pos),
        text: format!("\n    {method_signature}\n"),
    }
}

/// Extracts base packages from `@MapperScan("...")` / `@MapperScan(basePackages = {"..."})` annotations.
pub fn extract_mapper_scan_packages(text: &str) -> Vec<String> {
    let mut pkgs = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find("@MapperScan") {
        let start = pos + rel + "@MapperScan".len();
        let after = skip_ws(text, start);
        if after < text.len() && text.as_bytes()[after] == b'(' {
            if let Some(close) = find_matching_paren(text, after, text.len()) {
                for lit in extract_string_literals(&text[after + 1..close]) {
                    let clean = lit.trim().to_owned();
                    if !clean.is_empty() && !pkgs.contains(&clean) {
                        pkgs.push(clean);
                    }
                }
                pos = close + 1;
                continue;
            }
        }
        pos = start;
    }
    pkgs
}

fn extract_annotation_attr(annotations: &str, ann_name: &str, attr_key: &str) -> Option<String> {
    let bytes = annotations.as_bytes();
    let mut search_from = 0usize;
    let pos = loop {
        let rel = annotations[search_from..].find(ann_name)?;
        let candidate = search_from + rel;
        let after_name = candidate + ann_name.len();
        if after_name >= bytes.len() || !is_ident_byte(bytes[after_name]) {
            break candidate;
        }
        search_from = after_name;
    };
    let paren = skip_ws(annotations, pos + ann_name.len());
    if paren >= annotations.len() || annotations.as_bytes()[paren] != b'(' {
        return None;
    }
    let close = find_matching_paren(annotations, paren, annotations.len())?;
    let inner = &annotations[paren + 1..close];
    let inner_bytes = inner.as_bytes();
    let mut ksearch = 0usize;
    while let Some(rel) = inner[ksearch..].find(attr_key) {
        let kpos = ksearch + rel;
        let kend = kpos + attr_key.len();
        let left_ok = kpos == 0 || !is_ident_byte(inner_bytes[kpos - 1]);
        let right_ok = kend >= inner_bytes.len() || !is_ident_byte(inner_bytes[kend]);
        if left_ok && right_ok {
            let after_key = skip_ws(inner, kend);
            if after_key < inner.len() && inner_bytes[after_key] == b'=' {
                return first_string_literal_with_span(&inner[after_key + 1..]).map(|x| x.0);
            }
        }
        ksearch = kend;
    }
    if attr_key == "value" || attr_key == "name" {
        if !inner.contains('=') {
            return first_string_literal_with_span(inner).map(|x| x.0);
        }
    }
    None
}

fn unwrap_return_type(raw: &str) -> String {
    let t = raw.trim();
    for wrapper in [
        "List<",
        "Set<",
        "Collection<",
        "Optional<",
        "IPage<",
        "Page<",
        "Flux<",
        "Mono<",
    ] {
        if let Some(rest) = t.strip_prefix(wrapper)
            && let Some(inner) = rest.strip_suffix('>')
        {
            return inner.trim().to_owned();
        }
    }
    t.to_owned()
}

fn extract_string_literals(s: &str) -> Vec<String> {
    extract_string_literals_with_spans(s)
        .into_iter()
        .map(|x| x.0)
        .collect()
}

fn extract_string_literals_with_spans(s: &str) -> Vec<(String, usize, usize)> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            // Triple quote check
            if i + 2 < bytes.len() && bytes[i + 1] == b'"' && bytes[i + 2] == b'"' {
                i += 3;
                if let Some(end) = s[i..].find("\"\"\"") {
                    out.push((s[i..i + end].trim().to_owned(), i, i + end));
                    i += end + 3;
                    continue;
                }
            }
            i += 1;
            let content_start = i;
            let mut val = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    let next_ch = s[i + 1..].chars().next();
                    match next_ch {
                        Some('n') => val.push('\n'),
                        Some('t') => val.push('\t'),
                        Some('r') => {}
                        Some(other) => val.push(other),
                        None => {}
                    }
                    i += 1 + next_ch.map_or(0, char::len_utf8);
                } else if bytes[i] == b'"' {
                    let content_end = i;
                    i += 1;
                    out.push((val, content_start, content_end));
                    val = String::new();
                    break;
                } else {
                    let ch = s[i..].chars().next().unwrap();
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !val.is_empty() {
                out.push((val, content_start, i));
            }
            continue;
        }
        i += 1;
    }
    out
}

fn first_string_literal_with_span(s: &str) -> Option<(String, usize, usize)> {
    let open = s.find('"')?;
    let bytes = s.as_bytes();
    let mut i = open + 1;
    let mut val = String::new();
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let ch = s[i + 1..].chars().next()?;
            val.push(ch);
            i += 1 + ch.len_utf8();
        } else if bytes[i] == b'"' {
            return Some((val, open + 1, i));
        } else {
            let ch = s[i..].chars().next()?;
            val.push(ch);
            i += ch.len_utf8();
        }
    }
    None
}

fn split_top_level_commas(s: &str) -> Vec<(usize, usize, &str)> {
    let mut parts = Vec::new();
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut in_quote = false;
    let mut start = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' && (i == 0 || bytes[i - 1] != b'\\') {
            in_quote = !in_quote;
        } else if !in_quote {
            match bytes[i] {
                b'<' => angle += 1,
                b'>' => angle = (angle - 1).max(0),
                b'(' => paren += 1,
                b')' => paren = (paren - 1).max(0),
                b',' if angle == 0 && paren == 0 => {
                    parts.push((start, i, &s[start..i]));
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if start <= s.len() {
        parts.push((start, s.len(), &s[start..]));
    }
    parts
}

fn skip_ws(s: &str, mut pos: usize) -> usize {
    let bytes = s.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    pos
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn read_ident(s: &str, pos: usize) -> Option<(String, usize, usize)> {
    let bytes = s.as_bytes();
    if pos >= bytes.len() || !(bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'_' || bytes[pos] == b'$') {
        return None;
    }
    let mut end = pos + 1;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    Some((s[pos..end].to_owned(), pos, end))
}

fn trailing_ident(s: &str) -> Option<(String, usize, usize)> {
    let trimmed_end = s.trim_end().len();
    if trimmed_end == 0 {
        return None;
    }
    let bytes = s.as_bytes();
    let mut start = trimmed_end;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    if start == trimmed_end {
        return None;
    }
    Some((s[start..trimmed_end].to_owned(), start, trimmed_end))
}

fn skip_quoted(s: &str, pos: usize) -> usize {
    let bytes = s.as_bytes();
    let quote = bytes[pos];
    let mut i = pos + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let step = s[i + 1..].chars().next().map_or(1, char::len_utf8);
            i += 1 + step;
        } else if bytes[i] == quote {
            return i + 1;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn skip_line(s: &str, mut pos: usize) -> usize {
    let bytes = s.as_bytes();
    while pos < bytes.len() && bytes[pos] != b'\n' {
        pos += 1;
    }
    pos
}

fn skip_block_comment(s: &str, pos: usize) -> usize {
    if let Some(end) = s[pos + 2..].find("*/") {
        pos + 2 + end + 2
    } else {
        s.len()
    }
}

fn find_matching_brace(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = open;
    let mut depth = 0i32;
    while i < bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = skip_quoted(s, i);
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(s, i);
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(s, i);
            continue;
        }
        if bytes[i] == b'{' {
            depth += 1;
        } else if bytes[i] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn find_matching_paren(s: &str, open: usize, limit: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let max = limit.min(bytes.len());
    let mut i = open;
    let mut depth = 0i32;
    while i < max {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = skip_quoted(s, i);
            continue;
        }
        if i + 1 < max && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i = skip_line(s, i);
            continue;
        }
        if i + 1 < max && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i = skip_block_comment(s, i);
            continue;
        }
        if bytes[i] == b'(' {
            depth += 1;
        } else if bytes[i] == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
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
    fn parses_java_mapper_and_entity() {
        let mapper_src = r#"
package com.example.mapper;
import org.apache.ibatis.annotations.Mapper;
import org.apache.ibatis.annotations.Param;
import org.apache.ibatis.annotations.Select;
import com.baomidou.mybatisplus.core.mapper.BaseMapper;
import com.example.entity.SysUser;
import java.util.List;

@Mapper
public interface SysUserMapper extends BaseMapper<SysUser> {
    @Select("SELECT * FROM sys_user WHERE id = #{id}")
    SysUser findById(@Param("id") Long id);

    List<SysUser> selectByStatusAndRole(@Param("status") String status, Integer roleId);
}
"#;
        let (mappers, _) = parse_jvm_source("/p/SysUserMapper.java", mapper_src, "java");
        assert_eq!(mappers.len(), 1);
        assert_eq!(mappers[0].fqn, "com.example.mapper.SysUserMapper");
        assert_eq!(mappers[0].framework, MyBatisFramework::MyBatisPlus);
        assert_eq!(
            mappers[0].entity_type.as_deref(),
            Some("com.example.entity.SysUser")
        );
        assert_eq!(mappers[0].methods.len(), 2);
        assert!(mappers[0].methods[0].sql_annotation.is_some());
        assert_eq!(mappers[0].methods[1].params.len(), 2);
        assert_eq!(
            mappers[0].methods[1].params[0].effective_mybatis_name(),
            "status"
        );
        assert_eq!(
            mappers[0].methods[1].params[1].effective_mybatis_name(),
            "roleId"
        );
    }

    #[test]
    fn parses_kotlin_mapper() {
        let kt_src = r#"
package com.example.mapper
import org.apache.ibatis.annotations.Mapper
import org.apache.ibatis.annotations.Param

@Mapper
interface OrderMapper {
    fun findByOrderNo(@Param("orderNo") orderNo: String): Order?
}
"#;
        let (mappers, _) = parse_jvm_source("/p/OrderMapper.kt", kt_src, "kotlin");
        assert_eq!(mappers.len(), 1);
        assert_eq!(mappers[0].methods.len(), 1);
        assert_eq!(mappers[0].methods[0].name, "findByOrderNo");
        assert_eq!(mappers[0].methods[0].params[0].name, "orderNo");
    }

    #[test]
    fn parses_tablefield_po_fields_with_javadoc_comments_and_array_annotations() {
        let po_src = r#"
package com.cttnet.microservice.task.entity.po;

import com.baomidou.mybatisplus.annotation.IdType;
import com.baomidou.mybatisplus.annotation.TableField;
import com.baomidou.mybatisplus.annotation.TableId;
import com.baomidou.mybatisplus.annotation.TableName;
import com.fasterxml.jackson.annotation.JsonIgnoreProperties;
import lombok.Data;
import java.util.Date;

/**
 * 全省工单管控记录日志表 date 2025/10/23 15:14
 */
@TableName(value = "t_hwt_bill_control_log")
@Data
public class BillControlLog extends BaseInfoModel {
    private static final long serialVersionUID = 1L;

    /**
     * 主键ID
     */
    @TableId(value = "S_ID", type = IdType.ASSIGN_ID)
    private String id;

    /**
     * 工单状态 (0-待处理, 1-已完成)
     */
    @TableField(value = "S_STATUS")
    private Integer status;

    // 单行注释在注解之前
    @TableField(value = "S_BILL_NO")
    private String billNo;

    /**
     * 扩展属性（含数组注解）
     */
    @JsonIgnoreProperties({"internal", "debug"})
    @TableField(value = "S_EXTRA")
    private String extra;

    /**
     * 备注 (无注解但Javadoc含括号)
     */
    private String remark;

    private String[] tags = {"a", "b"};

    public String getSummary() {
        return this.billNo + ":" + this.status;
    }
}
"#;
        let (mappers, entities) = parse_jvm_source("/p/BillControlLog.java", po_src, "java");
        assert!(mappers.is_empty());
        assert_eq!(entities.len(), 1);
        let e = &entities[0];
        assert_eq!(e.table_name, "t_hwt_bill_control_log");
        assert_eq!(e.fields.len(), 6, "parsed fields: {:?}", e.fields);
        assert_eq!(e.fields[0].name, "id");
        assert_eq!(e.fields[0].column_name, "S_ID");
        assert!(e.fields[0].is_pk);
        assert_eq!(e.fields[0].comment, "主键ID");
        assert_eq!(e.fields[1].name, "status");
        assert_eq!(e.fields[1].column_name, "S_STATUS");
        assert_eq!(e.fields[1].comment, "工单状态 (0-待处理, 1-已完成)");
        assert_eq!(e.fields[2].name, "billNo");
        assert_eq!(e.fields[2].column_name, "S_BILL_NO");
        assert_eq!(e.fields[3].name, "extra");
        assert_eq!(e.fields[3].column_name, "S_EXTRA");
        assert_eq!(e.fields[4].name, "remark");
        assert_eq!(e.fields[5].name, "tags");
    }

    #[test]
    fn excludes_feign_clients_and_mybatisplus_services_from_mappers() {
        let feign_src = r#"
package com.example.feign;
import com.baomidou.mybatisplus.core.metadata.IPage;
import org.springframework.cloud.openfeign.FeignClient;

@FeignClient(name = "task-service")
public interface TaskClient {
    IPage<String> queryTasks(Integer page);
}
"#;
        let service_src = r#"
package com.example.service;
import com.baomidou.mybatisplus.extension.service.IService;
import com.example.entity.BillControlLog;

public interface BillControlLogService extends IService<BillControlLog> {
    BillControlLog getLatest();
}
"#;
        let mpj_mapper_src = r#"
package com.example.mapper;
import com.github.yulichang.base.MPJBaseMapper;
import com.example.entity.BillControlLog;

public interface BillControlLogRepository extends MPJBaseMapper<BillControlLog> {
}
"#;
        let (feign_mappers, _) = parse_jvm_source("/p/TaskClient.java", feign_src, "java");
        assert!(feign_mappers.is_empty(), "FeignClient must not be treated as Mapper");

        let (service_mappers, _) = parse_jvm_source("/p/BillControlLogService.java", service_src, "java");
        assert!(service_mappers.is_empty(), "IService must not be treated as Mapper");

        let (mpj_mappers, _) = parse_jvm_source("/p/BillControlLogRepository.java", mpj_mapper_src, "java");
        assert_eq!(mpj_mappers.len(), 1, "MPJBaseMapper must still be recognized");
    }

    #[test]
    fn excludes_mapstruct_mappers_from_mybatis_mappers() {
        let translator_src = r#"
package com.cttnet.microservice.monitor.handler;
import org.mapstruct.Mapper;
import org.mapstruct.ReportingPolicy;
import org.mapstruct.factory.Mappers;

@Mapper(unmappedTargetPolicy = ReportingPolicy.IGNORE)
@SuppressWarnings("all")
public interface CityCloudLeaderTranslator {
    CityCloudLeaderTranslator INSTANCE = Mappers.getMapper(CityCloudLeaderTranslator.class);
}
"#;
        let mapstruct_named_mapper = r#"
package com.example.convert;
import org.mapstruct.*;

@Mapper
public interface UserMapper {
    String toDto(String s);
}
"#;
        let mapstruct_fqn_ann = r#"
package com.example.convert;

@org.mapstruct.Mapper
public interface OrderMapper {
    String toDto(String s);
}
"#;
        let mybatis_with_wildcard_mapstruct = r#"
package com.example.mapper;
import org.apache.ibatis.annotations.Mapper;
import org.mapstruct.*;

@Mapper
public interface RealUserMapper {
    String findById(Long id);
}
"#;
        assert!(parse_jvm_source("/p/CityCloudLeaderTranslator.java", translator_src, "java").0.is_empty());
        assert!(parse_jvm_source("/p/UserMapper.java", mapstruct_named_mapper, "java").0.is_empty());
        assert!(parse_jvm_source("/p/OrderMapper.java", mapstruct_fqn_ann, "java").0.is_empty());
        assert_eq!(
            parse_jvm_source("/p/RealUserMapper.java", mybatis_with_wildcard_mapstruct, "java").0.len(),
            1
        );
    }

    #[test]
    fn parses_generic_imported_kotlin_and_protected_base_entity_inheritance() {
        let base_src = r#"
package com.example.common.base;

import java.time.LocalDateTime;

public abstract class BaseEntity<ID> {
    protected ID id;
    protected Boolean valid;
    protected LocalDateTime createTime;
    protected LocalDateTime updateTime;
}
"#;
        let (_, base_entities) = parse_jvm_source("/p/BaseEntity.java", base_src, "java");
        assert_eq!(base_entities.len(), 1, "abstract base class with protected fields must be indexed");
        let base_field_names: Vec<&str> = base_entities[0].fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(base_field_names, vec!["id", "valid", "createTime", "updateTime"]);

        let child_src = r#"
package com.example.transport.entity;

import com.example.common.base.BaseEntity;
import java.io.Serializable;

public class TransportDriverQuote<T extends Comparable<T>> extends BaseEntity<Long> implements Serializable {
    private String driverName;
}
"#;
        let (_, child_entities) = parse_jvm_source("/p/TransportDriverQuote.java", child_src, "java");
        assert_eq!(child_entities.len(), 1);
        assert_eq!(
            child_entities[0].super_class.as_deref(),
            Some("com.example.common.base.BaseEntity")
        );

        let kotlin_src = r#"
package com.example.transport.entity

import com.example.common.base.BaseEntity
import java.io.Serializable

class KtQuote(val driverName: String) : Serializable, BaseEntity<Long>() {
    var amount: Long = 0
}
"#;
        let (_, kt_entities) = parse_jvm_source("/p/KtQuote.kt", kotlin_src, "kotlin");
        assert_eq!(kt_entities.len(), 1);
        assert_eq!(
            kt_entities[0].super_class.as_deref(),
            Some("com.example.common.base.BaseEntity")
        );
    }
}
