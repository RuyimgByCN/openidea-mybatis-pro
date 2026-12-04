use crate::model::{DdlTable, EntityClass, StatementKind};
use crate::text_util::{camel_to_snake, simple_name, snake_to_camel, snake_to_pascal};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MethodAction {
    Select,
    SelectPage,
    SelectPageHelper,
    Count,
    Exists,
    Insert,
    InsertSelective,
    InsertList,
    InsertOrUpdate,
    InsertOrUpdateSelective,
    BatchInsertOnDuplicate,
    Update,
    UpdateSelective,
    UpdateBatch,
    UpdateBatchSelective,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConditionOp {
    Eq,
    NotEq,
    Gt,
    Gte,
    Lt,
    Lte,
    Between,
    In,
    NotIn,
    Like,
    NotLike,
    StartingWith,
    EndingWith,
    Containing,
    IsNull,
    IsNotNull,
    True,
    False,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionPart {
    pub joiner: String, // "" | "AND" | "OR"
    pub field: String,
    pub column: String,
    pub java_type: String,
    pub op: ConditionOp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderPart {
    pub field: String,
    pub column: String,
    pub desc: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedMethodSql {
    pub action: MethodAction,
    pub statement_kind: StatementKind,
    pub distinct: bool,
    pub limit: Option<u32>,
    pub select_fields: Vec<String>,
    pub update_fields: Vec<String>,
    pub conditions: Vec<ConditionPart>,
    pub order_by: Vec<OrderPart>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedMethodOutput {
    pub method_name: String,
    pub java_signature: String,
    pub kotlin_signature: String,
    pub xml_statement: String,
    pub mp_wrapper: String,
    pub flex_wrapper: String,
    pub parsed: ParsedMethodSql,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldMeta {
    pub field: String,
    pub column: String,
    pub java_type: String,
    pub is_pk: bool,
}

pub fn collect_field_metas(entity: Option<&EntityClass>, table: Option<&DdlTable>) -> Vec<FieldMeta> {
    if let Some(e) = entity
        && !e.fields.is_empty()
    {
        return e
            .fields
            .iter()
            .filter(|f| f.exist)
            .map(|f| {
                let table_pk = table.is_some_and(|t| {
                    t.columns
                        .iter()
                        .any(|c| c.is_pk && c.name.eq_ignore_ascii_case(&f.column_name))
                });
                FieldMeta {
                    field: f.name.clone(),
                    column: f.column_name.clone(),
                    java_type: f.java_type.clone(),
                    is_pk: f.is_pk || table_pk,
                }
            })
            .collect();
    }
    if let Some(t) = table {
        return t
            .columns
            .iter()
            .map(|c| FieldMeta {
                field: if c.java_field.is_empty() {
                    snake_to_camel(&c.name)
                } else {
                    c.java_field.clone()
                },
                column: c.name.clone(),
                java_type: c.java_type.clone(),
                is_pk: c.is_pk,
            })
            .collect();
    }
    Vec::new()
}

pub fn parse_method_name(
    method_name: &str,
    entity: Option<&EntityClass>,
    table: Option<&DdlTable>,
) -> Option<ParsedMethodSql> {
    let metas = collect_field_metas(entity, table);
    let mut rest = method_name.trim();
    if rest.is_empty() {
        return None;
    }

    let (action, after_prefix) = strip_action_prefix(rest)?;
    rest = after_prefix;

    let mut distinct = false;
    let mut limit = None;
    if let Some(r) = rest.strip_prefix("Distinct") {
        distinct = true;
        rest = r;
    }
    if let Some((n, r)) = strip_first_or_top(rest) {
        limit = Some(n);
        rest = r;
    }

    let statement_kind = match action {
        MethodAction::Select
        | MethodAction::SelectPage
        | MethodAction::SelectPageHelper
        | MethodAction::Count
        | MethodAction::Exists => StatementKind::Select,
        MethodAction::Insert
        | MethodAction::InsertSelective
        | MethodAction::InsertList
        | MethodAction::InsertOrUpdate
        | MethodAction::InsertOrUpdateSelective
        | MethodAction::BatchInsertOnDuplicate => StatementKind::Insert,
        MethodAction::Update
        | MethodAction::UpdateSelective
        | MethodAction::UpdateBatch
        | MethodAction::UpdateBatchSelective => StatementKind::Update,
        MethodAction::Delete => StatementKind::Delete,
    };

    if matches!(
        action,
        MethodAction::Insert
            | MethodAction::InsertSelective
            | MethodAction::InsertList
            | MethodAction::InsertOrUpdate
            | MethodAction::InsertOrUpdateSelective
            | MethodAction::BatchInsertOnDuplicate
            | MethodAction::UpdateBatch
            | MethodAction::UpdateBatchSelective
    ) {
        return Some(ParsedMethodSql {
            action,
            statement_kind,
            distinct: false,
            limit: None,
            select_fields: Vec::new(),
            update_fields: Vec::new(),
            conditions: Vec::new(),
            order_by: Vec::new(),
        });
    }

    let (before_order, order_part) = if let Some(idx) = rest.find("OrderBy") {
        (&rest[..idx], Some(&rest[idx + "OrderBy".len()..]))
    } else {
        (rest, None)
    };

    let (head_part, where_part) = if let Some(idx) = before_order.find("By") {
        (&before_order[..idx], &before_order[idx + 2..])
    } else if before_order == "All" || before_order.is_empty() {
        ("", "")
    } else {
        return None;
    };

    let select_fields = if matches!(
        action,
        MethodAction::Select | MethodAction::SelectPage | MethodAction::SelectPageHelper
    ) && !head_part.is_empty()
        && head_part != "All"
    {
        split_and_tokens(head_part)
            .into_iter()
            .map(|tok| resolve_field_name(&tok, &metas))
            .collect()
    } else {
        Vec::new()
    };

    let update_fields = if matches!(action, MethodAction::Update | MethodAction::UpdateSelective)
        && !head_part.is_empty()
    {
        split_and_tokens(head_part)
            .into_iter()
            .map(|tok| resolve_field_name(&tok, &metas))
            .collect()
    } else {
        Vec::new()
    };

    let conditions = parse_where_clauses(where_part, &metas);
    let order_by = order_part
        .map(|o| parse_order_clauses(o, &metas))
        .unwrap_or_default();

    if matches!(
        action,
        MethodAction::Select | MethodAction::SelectPage | MethodAction::SelectPageHelper
    ) && conditions.is_empty()
        && order_by.is_empty()
        && select_fields.is_empty()
        && !before_order.is_empty()
        && before_order != "All"
    {
        return None;
    }

    Some(ParsedMethodSql {
        action,
        statement_kind,
        distinct,
        limit,
        select_fields,
        update_fields,
        conditions,
        order_by,
    })
}

pub fn generate_sql_from_method_name(
    method_name: &str,
    entity: Option<&EntityClass>,
    table: Option<&DdlTable>,
    with_if_test: bool,
) -> Option<GeneratedMethodOutput> {
    let parsed = parse_method_name(method_name, entity, table)?;
    let metas = collect_field_metas(entity, table);
    let entity_simple = entity
        .map(|e| e.simple_name.clone())
        .or_else(|| table.map(|t| snake_to_pascal(&t.name)))
        .unwrap_or_else(|| "Entity".to_owned());
    let entity_fqn = entity
        .map(|e| e.fqn.clone())
        .unwrap_or_else(|| entity_simple.clone());
    let table_name = table
        .map(|t| t.name.clone())
        .or_else(|| entity.map(|e| e.table_name.clone()))
        .unwrap_or_else(|| camel_to_snake(&entity_simple));

    let (java_params, kt_params) = build_method_params(&parsed, &entity_simple, &metas);
    let (java_ret, kt_ret) = build_return_type(&parsed, &entity_simple, &metas);

    let java_signature = format!("{java_ret} {method_name}({java_params});");
    let kotlin_signature = if kt_ret == "Unit" {
        format!("fun {method_name}({kt_params})")
    } else {
        format!("fun {method_name}({kt_params}): {kt_ret}")
    };

    let xml_statement = build_xml_statement(
        method_name,
        &parsed,
        &entity_simple,
        &entity_fqn,
        &table_name,
        &metas,
        with_if_test,
    );
    let (mp_wrapper, flex_wrapper) = build_wrappers(&parsed, &entity_simple, &table_name);

    Some(GeneratedMethodOutput {
        method_name: method_name.to_owned(),
        java_signature,
        kotlin_signature,
        xml_statement,
        mp_wrapper,
        flex_wrapper,
        parsed,
    })
}

/// Computes dynamic method-name completions for API 1.16 `completion_list` as the user types.
pub fn complete_method_name(
    prefix: &str,
    entity: Option<&EntityClass>,
    table: Option<&DdlTable>,
) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let metas = collect_field_metas(entity, table);
    let p = prefix.trim();
    if p.is_empty() {
        return out;
    }

    let prefixes = [
        ("findBy", "Generate SELECT ... WHERE ..."),
        ("findPageBy", "Generate MyBatis-Plus paginated SELECT returning IPage<Entity>"),
        ("findPageHelperBy", "Generate PageHelper paginated SELECT returning PageInfo<Entity>"),
        ("findOneBy", "Generate SELECT ... WHERE ... LIMIT 1"),
        ("findAll", "Generate SELECT * FROM table"),
        ("selectBy", "Generate MyBatis SELECT ... WHERE ..."),
        ("selectPageBy", "Generate MyBatis-Plus paginated SELECT returning IPage<Entity>"),
        ("selectPageHelperBy", "Generate PageHelper paginated SELECT returning PageInfo<Entity>"),
        ("listBy", "Generate SELECT list WHERE ..."),
        ("countBy", "Generate SELECT COUNT(*) WHERE ..."),
        ("existsBy", "Generate SELECT COUNT(1) > 0 WHERE ..."),
        ("updateBy", "Generate UPDATE ... WHERE ..."),
        ("updateBatch", "Generate batch UPDATE <foreach> with composite PK + empty check"),
        ("updateBatchSelective", "Generate selective batch UPDATE <foreach> with composite PK"),
        ("deleteBy", "Generate DELETE FROM ... WHERE ..."),
        ("insertSelective", "Generate dynamic INSERT statement"),
        ("insertList", "Generate batch INSERT <foreach> statement with empty check"),
        ("insertOrUpdate", "Generate MySQL INSERT ... ON DUPLICATE KEY UPDATE statement"),
        ("insertOrUpdateSelective", "Generate selective INSERT ... ON DUPLICATE KEY UPDATE statement"),
        ("batchInsertOnDuplicate", "Generate batch INSERT <foreach> ... ON DUPLICATE KEY UPDATE"),
    ];
    for (kw, desc) in prefixes {
        if kw.starts_with(p) || p.starts_with(kw) {
            if kw.starts_with(p) {
                out.push((kw.to_owned(), kw.to_owned(), desc.to_owned()));
            }
        }
    }

    if let Some((action, after)) = strip_action_prefix(p) {
        if after.is_empty() || "By".starts_with(after) {
            let base = &p[..p.len() - after.len()];
            out.push((
                format!("{base}By"),
                format!("{base}By"),
                "Start WHERE conditions".into(),
            ));
            if matches!(
                action,
                MethodAction::Select | MethodAction::SelectPage | MethodAction::SelectPageHelper
            ) {
                out.push((
                    format!("{base}All"),
                    format!("{base}All"),
                    "Select all rows".into(),
                ));
            }
        }

        if let Some(by_idx) = p.find("By") {
            let where_typed = &p[by_idx + 2..];
            // Find the last And/Or boundary
            let (completed_head, cur_seg) = split_last_cond_boundary(where_typed);
            let stem = &p[..by_idx + 2 + completed_head.len()];

            // Suggest matching entity fields
            for m in &metas {
                let pascal = to_pascal_field(&m.field);
                if cur_seg.is_empty() || pascal.to_ascii_lowercase().starts_with(&cur_seg.to_ascii_lowercase()) {
                    let full = format!("{stem}{pascal}");
                    out.push((
                        full.clone(),
                        full,
                        format!("Field `{}` ({}) -> column `{}`", m.field, m.java_type, m.column),
                    ));
                }
                if cur_seg.eq_ignore_ascii_case(&pascal) {
                    for (op_suffix, op_desc) in [
                        ("And", "Chain AND condition"),
                        ("Or", "Chain OR condition"),
                        ("In", "SQL IN (...)"),
                        ("NotIn", "SQL NOT IN (...)"),
                        ("Like", "SQL LIKE ..."),
                        ("Between", "SQL BETWEEN a AND b"),
                        ("GreaterThan", "SQL >"),
                        ("LessThan", "SQL <"),
                        ("IsNull", "SQL IS NULL"),
                        ("IsNotNull", "SQL IS NOT NULL"),
                        ("OrderBy", "Add ORDER BY clause"),
                    ] {
                        let full = format!("{stem}{pascal}{op_suffix}");
                        out.push((full.clone(), full, op_desc.into()));
                    }
                }
            }
            if where_typed.ends_with("OrderBy") || p.contains("OrderBy") {
                if let Some(ob_idx) = p.find("OrderBy") {
                    let ob_tail = &p[ob_idx + "OrderBy".len()..];
                    let ob_stem = &p[..ob_idx + "OrderBy".len()];
                    for m in &metas {
                        let pascal = to_pascal_field(&m.field);
                        if ob_tail.is_empty()
                            || pascal
                                .to_ascii_lowercase()
                                .starts_with(&ob_tail.to_ascii_lowercase())
                        {
                            for dir in ["Asc", "Desc"] {
                                let full = format!("{ob_stem}{pascal}{dir}");
                                out.push((
                                    full.clone(),
                                    full,
                                    format!("ORDER BY {} {}", m.column, dir.to_ascii_uppercase()),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }

    out.dedup_by(|a, b| a.0 == b.0);
    out.truncate(40);
    out
}

fn strip_action_prefix(name: &str) -> Option<(MethodAction, &str)> {
    let table = [
        ("insertOrUpdateSelective", MethodAction::InsertOrUpdateSelective),
        ("insertSelective", MethodAction::InsertSelective),
        ("insertOrUpdateBatch", MethodAction::BatchInsertOnDuplicate),
        ("batchInsertOnDuplicate", MethodAction::BatchInsertOnDuplicate),
        ("insertOrUpdate", MethodAction::InsertOrUpdate),
        ("saveOrUpdate", MethodAction::InsertOrUpdate),
        ("insertList", MethodAction::InsertList),
        ("batchInsert", MethodAction::InsertList),
        ("updateBatchSelective", MethodAction::UpdateBatchSelective),
        ("updateSelective", MethodAction::UpdateSelective),
        ("updateBatch", MethodAction::UpdateBatch),
        ("findPageHelper", MethodAction::SelectPageHelper),
        ("selectPageHelper", MethodAction::SelectPageHelper),
        ("findPage", MethodAction::SelectPage),
        ("selectPage", MethodAction::SelectPage),
        ("queryPage", MethodAction::SelectPage),
        ("select", MethodAction::Select),
        ("findOne", MethodAction::Select),
        ("findAll", MethodAction::Select),
        ("find", MethodAction::Select),
        ("query", MethodAction::Select),
        ("list", MethodAction::Select),
        ("get", MethodAction::Select),
        ("count", MethodAction::Count),
        ("exists", MethodAction::Exists),
        ("insert", MethodAction::Insert),
        ("save", MethodAction::Insert),
        ("update", MethodAction::Update),
        ("delete", MethodAction::Delete),
        ("remove", MethodAction::Delete),
    ];
    for (prefix, action) in table {
        if let Some(rest) = name.strip_prefix(prefix) {
            if rest.is_empty()
                || rest.starts_with(|c: char| c.is_ascii_uppercase())
            {
                return Some((action, rest));
            }
        }
    }
    None
}

fn strip_first_or_top(rest: &str) -> Option<(u32, &str)> {
    if let Some(r) = rest.strip_prefix("First") {
        let digits: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
        let n = if digits.is_empty() {
            1
        } else {
            digits.parse().unwrap_or(1)
        };
        return Some((n, &r[digits.len()..]));
    }
    if let Some(r) = rest.strip_prefix("Top") {
        let digits: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            let n = digits.parse().unwrap_or(1);
            return Some((n, &r[digits.len()..]));
        }
    }
    None
}

fn split_and_tokens(s: &str) -> Vec<String> {
    s.split("And")
        .filter(|x| !x.is_empty())
        .map(|x| x.to_owned())
        .collect()
}

fn split_last_cond_boundary(s: &str) -> (&str, &str) {
    let last_and = s.rfind("And").map(|i| i + 3);
    let last_or = s.rfind("Or").map(|i| i + 2);
    match (last_and, last_or) {
        (Some(a), Some(b)) => {
            let idx = a.max(b);
            (&s[..idx], &s[idx..])
        }
        (Some(a), None) => (&s[..a], &s[a..]),
        (None, Some(b)) => (&s[..b], &s[b..]),
        (None, None) => ("", s),
    }
}

fn parse_where_clauses(where_part: &str, metas: &[FieldMeta]) -> Vec<ConditionPart> {
    if where_part.is_empty() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut joiner = String::new();
    let mut rest = where_part;
    while !rest.is_empty() {
        let (chunk, next_joiner, next_rest) = next_logical_chunk(rest);
        if !chunk.is_empty() {
            let (raw_field, op) = extract_operator_suffix(chunk);
            let field = resolve_field_name(raw_field, metas);
            let meta = metas.iter().find(|m| m.field.eq_ignore_ascii_case(&field));
            let column = meta
                .map(|m| m.column.clone())
                .unwrap_or_else(|| camel_to_snake(&field));
            let java_type = meta
                .map(|m| m.java_type.clone())
                .unwrap_or_else(|| "String".to_owned());
            parts.push(ConditionPart {
                joiner: joiner.clone(),
                field,
                column,
                java_type,
                op,
            });
        }
        joiner = next_joiner;
        rest = next_rest;
    }
    parts
}

fn next_logical_chunk(s: &str) -> (&str, String, &str) {
    let bytes = s.as_bytes();
    let mut i = 1usize;
    while i < bytes.len() {
        if s[i..].starts_with("And")
            && (i + 3 == bytes.len() || bytes[i + 3].is_ascii_uppercase())
        {
            return (&s[..i], "AND".into(), &s[i + 3..]);
        }
        if s[i..].starts_with("Or")
            && !s[i..].starts_with("OrderBy")
            && (i + 2 == bytes.len() || bytes[i + 2].is_ascii_uppercase())
        {
            return (&s[..i], "OR".into(), &s[i + 2..]);
        }
        i += 1;
    }
    (s, String::new(), "")
}

fn extract_operator_suffix(chunk: &str) -> (&str, ConditionOp) {
    let ops = [
        ("GreaterThanOrEqual", ConditionOp::Gte),
        ("LessThanOrEqual", ConditionOp::Lte),
        ("GreaterThan", ConditionOp::Gt),
        ("LessThan", ConditionOp::Lt),
        ("StartingWith", ConditionOp::StartingWith),
        ("EndingWith", ConditionOp::EndingWith),
        ("Containing", ConditionOp::Containing),
        ("IsNotNull", ConditionOp::IsNotNull),
        ("NotEqual", ConditionOp::NotEq),
        ("NotLike", ConditionOp::NotLike),
        ("Between", ConditionOp::Between),
        ("IsNull", ConditionOp::IsNull),
        ("NotIn", ConditionOp::NotIn),
        ("Equal", ConditionOp::Eq),
        ("Like", ConditionOp::Like),
        ("True", ConditionOp::True),
        ("False", ConditionOp::False),
        ("Gte", ConditionOp::Gte),
        ("Lte", ConditionOp::Lte),
        ("Not", ConditionOp::NotEq),
        ("Gt", ConditionOp::Gt),
        ("Lt", ConditionOp::Lt),
        ("In", ConditionOp::In),
    ];
    for (suffix, op) in ops {
        if let Some(stem) = chunk.strip_suffix(suffix)
            && !stem.is_empty()
        {
            return (stem, op);
        }
    }
    (chunk, ConditionOp::Eq)
}

fn parse_order_clauses(order_str: &str, metas: &[FieldMeta]) -> Vec<OrderPart> {
    let mut out = Vec::new();
    let mut rest = order_str;
    while !rest.is_empty() {
        let asc_pos = rest.find("Asc");
        let desc_pos = rest.find("Desc");
        let (cut, desc, skip) = match (asc_pos, desc_pos) {
            (Some(a), Some(d)) if a < d => (a, false, 3),
            (Some(_), Some(d)) => (d, true, 4),
            (Some(a), None) => (a, false, 3),
            (None, Some(d)) => (d, true, 4),
            (None, None) => (rest.len(), false, 0),
        };
        let raw = &rest[..cut];
        if !raw.is_empty() {
            let field = resolve_field_name(raw, metas);
            let column = metas
                .iter()
                .find(|m| m.field.eq_ignore_ascii_case(&field))
                .map(|m| m.column.clone())
                .unwrap_or_else(|| camel_to_snake(&field));
            out.push(OrderPart {
                field,
                column,
                desc,
            });
        }
        rest = &rest[(cut + skip).min(rest.len())..];
    }
    out
}

fn resolve_field_name(raw: &str, metas: &[FieldMeta]) -> String {
    if let Some(found) = metas.iter().find(|m| m.field.eq_ignore_ascii_case(raw)) {
        return found.field.clone();
    }
    let mut chars = raw.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_lowercase(), chars.as_str()),
        None => String::new(),
    }
}

fn to_pascal_field(field: &str) -> String {
    let mut chars = field.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn build_method_params(
    parsed: &ParsedMethodSql,
    entity_simple: &str,
    metas: &[FieldMeta],
) -> (String, String) {
    match parsed.action {
        MethodAction::Insert
        | MethodAction::InsertSelective
        | MethodAction::InsertOrUpdate
        | MethodAction::InsertOrUpdateSelective => (
            format!("{entity_simple} record"),
            format!("record: {entity_simple}"),
        ),
        MethodAction::InsertList
        | MethodAction::BatchInsertOnDuplicate
        | MethodAction::UpdateBatch
        | MethodAction::UpdateBatchSelective => (
            format!("@Param(\"list\") List<{entity_simple}> list"),
            format!("@Param(\"list\") list: List<{entity_simple}>"),
        ),
        _ => {
            let mut j_parts = Vec::new();
            let mut k_parts = Vec::new();
            if parsed.action == MethodAction::SelectPage {
                j_parts.push(format!("IPage<{entity_simple}> page"));
                k_parts.push(format!("page: IPage<{entity_simple}>"));
            } else if parsed.action == MethodAction::SelectPageHelper {
                j_parts.push("@Param(\"pageNum\") int pageNum".into());
                j_parts.push("@Param(\"pageSize\") int pageSize".into());
                k_parts.push("@Param(\"pageNum\") pageNum: Int".into());
                k_parts.push("@Param(\"pageSize\") pageSize: Int".into());
            }
            for field in &parsed.update_fields {
                let ty = metas
                    .iter()
                    .find(|m| &m.field == field)
                    .map(|m| m.java_type.as_str())
                    .unwrap_or("String");
                j_parts.push(format!("@Param(\"{field}\") {ty} {field}"));
                k_parts.push(format!("@Param(\"{field}\") {field}: {ty}"));
            }
            for c in &parsed.conditions {
                match c.op {
                    ConditionOp::IsNull | ConditionOp::IsNotNull | ConditionOp::True | ConditionOp::False => {}
                    ConditionOp::Between => {
                        let start_p = format!("start{}", to_pascal_field(&c.field));
                        let end_p = format!("end{}", to_pascal_field(&c.field));
                        j_parts.push(format!("@Param(\"{start_p}\") {} {start_p}", c.java_type));
                        j_parts.push(format!("@Param(\"{end_p}\") {} {end_p}", c.java_type));
                        k_parts.push(format!("@Param(\"{start_p}\") {start_p}: {}", c.java_type));
                        k_parts.push(format!("@Param(\"{end_p}\") {end_p}: {}", c.java_type));
                    }
                    ConditionOp::In | ConditionOp::NotIn => {
                        let pname = format!("{}List", c.field);
                        j_parts.push(format!("@Param(\"{pname}\") Collection<{}> {pname}", c.java_type));
                        k_parts.push(format!("@Param(\"{pname}\") {pname}: Collection<{}>", c.java_type));
                    }
                    _ => {
                        j_parts.push(format!("@Param(\"{}\") {} {}", c.field, c.java_type, c.field));
                        k_parts.push(format!("@Param(\"{}\") {}: {}", c.field, c.field, c.java_type));
                    }
                }
            }
            (j_parts.join(", "), k_parts.join(", "))
        }
    }
}

fn build_return_type(
    parsed: &ParsedMethodSql,
    entity_simple: &str,
    metas: &[FieldMeta],
) -> (String, String) {
    match parsed.action {
        MethodAction::Count => ("long".into(), "Long".into()),
        MethodAction::Exists => ("boolean".into(), "Boolean".into()),
        MethodAction::Insert
        | MethodAction::InsertSelective
        | MethodAction::InsertList
        | MethodAction::InsertOrUpdate
        | MethodAction::InsertOrUpdateSelective
        | MethodAction::BatchInsertOnDuplicate
        | MethodAction::Update
        | MethodAction::UpdateSelective
        | MethodAction::UpdateBatch
        | MethodAction::UpdateBatchSelective
        | MethodAction::Delete => ("int".into(), "Int".into()),
        MethodAction::SelectPage => (
            format!("IPage<{entity_simple}>"),
            format!("IPage<{entity_simple}>"),
        ),
        MethodAction::SelectPageHelper => (
            format!("PageInfo<{entity_simple}>"),
            format!("PageInfo<{entity_simple}>"),
        ),
        MethodAction::Select => {
            if parsed.select_fields.len() == 1 {
                let f = &parsed.select_fields[0];
                let ty = metas
                    .iter()
                    .find(|m| &m.field == f)
                    .map(|m| m.java_type.clone())
                    .unwrap_or_else(|| "Object".into());
                if parsed.limit == Some(1) {
                    (ty.clone(), format!("{ty}?"))
                } else {
                    (format!("List<{ty}>"), format!("List<{ty}>"))
                }
            } else if parsed.limit == Some(1) {
                (entity_simple.to_owned(), format!("{entity_simple}?"))
            } else {
                (
                    format!("List<{entity_simple}>"),
                    format!("List<{entity_simple}>"),
                )
            }
        }
    }
}

fn build_xml_statement(
    method_name: &str,
    parsed: &ParsedMethodSql,
    entity_simple: &str,
    entity_fqn: &str,
    table_name: &str,
    metas: &[FieldMeta],
    with_if_test: bool,
) -> String {
    let mut out = String::new();
    match parsed.action {
        MethodAction::Insert => {
            let cols: Vec<_> = metas.iter().map(|m| m.column.as_str()).collect();
            let vals: Vec<_> = metas.iter().map(|m| format!("#{{{}}}", m.field)).collect();
            out.push_str(&format!(
                "    <insert id=\"{method_name}\" parameterType=\"{entity_fqn}\">\n        INSERT INTO {table_name} ({})\n        VALUES ({})\n    </insert>",
                if cols.is_empty() { "id".into() } else { cols.join(", ") },
                if vals.is_empty() { "#{id}".into() } else { vals.join(", ") }
            ));
        }
        MethodAction::InsertSelective => {
            out.push_str(&format!(
                "    <insert id=\"{method_name}\" parameterType=\"{entity_fqn}\">\n        INSERT INTO {table_name}\n        <trim prefix=\"(\" suffix=\")\" suffixOverrides=\",\">\n"
            ));
            for m in metas {
                out.push_str(&format!(
                    "            <if test=\"{} != null\">{},</if>\n",
                    m.field, m.column
                ));
            }
            out.push_str("        </trim>\n        <trim prefix=\"VALUES (\" suffix=\")\" suffixOverrides=\",\">\n");
            for m in metas {
                out.push_str(&format!(
                    "            <if test=\"{} != null\">#{{{}}},</if>\n",
                    m.field, m.field
                ));
            }
            out.push_str("        </trim>\n    </insert>");
        }
        MethodAction::InsertList => {
            let cols: Vec<_> = metas.iter().map(|m| m.column.as_str()).collect();
            let vals: Vec<_> = metas
                .iter()
                .map(|m| format!("#{{item.{}}}", m.field))
                .collect();
            out.push_str(&format!(
                "    <insert id=\"{method_name}\">\n        <if test=\"list != null and list.size() > 0\">\n            INSERT INTO {table_name} ({})\n            VALUES\n            <foreach collection=\"list\" item=\"item\" separator=\",\">\n                ({})\n            </foreach>\n        </if>\n    </insert>",
                if cols.is_empty() { "id".into() } else { cols.join(", ") },
                if vals.is_empty() { "#{item.id}".into() } else { vals.join(", ") }
            ));
        }
        MethodAction::InsertOrUpdate => {
            let cols: Vec<_> = metas.iter().map(|m| m.column.as_str()).collect();
            let vals: Vec<_> = metas.iter().map(|m| format!("#{{{}}}", m.field)).collect();
            let updates: Vec<_> = metas
                .iter()
                .filter(|m| !m.is_pk)
                .map(|m| format!("{} = VALUES({})", m.column, m.column))
                .collect();
            out.push_str(&format!(
                "    <insert id=\"{method_name}\" parameterType=\"{entity_fqn}\">\n        INSERT INTO {table_name} ({})\n        VALUES ({})\n        ON DUPLICATE KEY UPDATE\n            {}\n    </insert>",
                if cols.is_empty() { "id".into() } else { cols.join(", ") },
                if vals.is_empty() { "#{id}".into() } else { vals.join(", ") },
                if updates.is_empty() { "id = VALUES(id)".into() } else { updates.join(",\n            ") }
            ));
        }
        MethodAction::InsertOrUpdateSelective => {
            out.push_str(&format!(
                "    <insert id=\"{method_name}\" parameterType=\"{entity_fqn}\">\n        INSERT INTO {table_name}\n        <trim prefix=\"(\" suffix=\")\" suffixOverrides=\",\">\n"
            ));
            for m in metas {
                out.push_str(&format!(
                    "            <if test=\"{} != null\">{},</if>\n",
                    m.field, m.column
                ));
            }
            out.push_str("        </trim>\n        <trim prefix=\"VALUES (\" suffix=\")\" suffixOverrides=\",\">\n");
            for m in metas {
                out.push_str(&format!(
                    "            <if test=\"{} != null\">#{{{}}},</if>\n",
                    m.field, m.field
                ));
            }
            out.push_str("        </trim>\n        ON DUPLICATE KEY UPDATE\n        <trim suffixOverrides=\",\">\n");
            for m in metas.iter().filter(|m| !m.is_pk) {
                out.push_str(&format!(
                    "            <if test=\"{} != null\">{} = #{{{}}},</if>\n",
                    m.field, m.column, m.field
                ));
            }
            out.push_str("        </trim>\n    </insert>");
        }
        MethodAction::BatchInsertOnDuplicate => {
            let cols: Vec<_> = metas.iter().map(|m| m.column.as_str()).collect();
            let vals: Vec<_> = metas
                .iter()
                .map(|m| format!("#{{item.{}}}", m.field))
                .collect();
            let updates: Vec<_> = metas
                .iter()
                .filter(|m| !m.is_pk)
                .map(|m| format!("{} = VALUES({})", m.column, m.column))
                .collect();
            out.push_str(&format!(
                "    <insert id=\"{method_name}\">\n        <if test=\"list != null and list.size() > 0\">\n            INSERT INTO {table_name} ({})\n            VALUES\n            <foreach collection=\"list\" item=\"item\" separator=\",\">\n                ({})\n            </foreach>\n            ON DUPLICATE KEY UPDATE\n                {}\n        </if>\n    </insert>",
                if cols.is_empty() { "id".into() } else { cols.join(", ") },
                if vals.is_empty() { "#{item.id}".into() } else { vals.join(", ") },
                if updates.is_empty() { "id = VALUES(id)".into() } else { updates.join(",\n                ") }
            ));
        }
        MethodAction::Select | MethodAction::SelectPage | MethodAction::SelectPageHelper | MethodAction::Count | MethodAction::Exists => {
            let result_attr = match parsed.action {
                MethodAction::Count => " resultType=\"java.lang.Long\"".to_owned(),
                MethodAction::Exists => " resultType=\"java.lang.Boolean\"".to_owned(),
                _ => {
                    if parsed.select_fields.len() == 1 {
                        let f = &parsed.select_fields[0];
                        let ty = metas
                            .iter()
                            .find(|m| &m.field == f)
                            .map(|m| m.java_type.as_str())
                            .unwrap_or("java.lang.Object");
                        format!(" resultType=\"{ty}\"")
                    } else {
                        " resultMap=\"BaseResultMap\"".to_owned()
                    }
                }
            };
            let distinct_kw = if parsed.distinct { "DISTINCT " } else { "" };
            let projection = match parsed.action {
                MethodAction::Count => "COUNT(*)".to_owned(),
                MethodAction::Exists => "CASE WHEN COUNT(1) > 0 THEN 1 ELSE 0 END".to_owned(),
                _ => {
                    if parsed.select_fields.is_empty() {
                        "<include refid=\"Base_Column_List\"/>".to_owned()
                    } else {
                        parsed
                            .select_fields
                            .iter()
                            .map(|f| {
                                metas
                                    .iter()
                                    .find(|m| &m.field == f)
                                    .map(|m| m.column.clone())
                                    .unwrap_or_else(|| camel_to_snake(f))
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                }
            };
            out.push_str(&format!(
                "    <select id=\"{method_name}\"{result_attr}>\n        SELECT {distinct_kw}{projection}\n        FROM {table_name}\n"
            ));
            append_where_xml(&mut out, &parsed.conditions, with_if_test);
            if !parsed.order_by.is_empty() {
                let order_cols: Vec<String> = parsed
                    .order_by
                    .iter()
                    .map(|o| format!("{} {}", o.column, if o.desc { "DESC" } else { "ASC" }))
                    .collect();
                out.push_str(&format!("        ORDER BY {}\n", order_cols.join(", ")));
            }
            if let Some(lim) = parsed.limit {
                out.push_str(&format!("        LIMIT {lim}\n"));
            }
            out.push_str("    </select>");
        }
        MethodAction::Update | MethodAction::UpdateSelective => {
            out.push_str(&format!(
                "    <update id=\"{method_name}\">\n        UPDATE {table_name}\n        <set>\n"
            ));
            let target_fields: Vec<FieldMeta> = if parsed.update_fields.is_empty() {
                metas
                    .iter()
                    .filter(|m| !m.is_pk)
                    .cloned()
                    .collect()
            } else {
                parsed
                    .update_fields
                    .iter()
                    .map(|f| {
                        metas
                            .iter()
                            .find(|m| &m.field == f)
                            .cloned()
                            .unwrap_or(FieldMeta {
                                field: f.clone(),
                                column: camel_to_snake(f),
                                java_type: "String".into(),
                                is_pk: false,
                            })
                    })
                    .collect()
            };
            for m in &target_fields {
                if with_if_test || parsed.action == MethodAction::UpdateSelective {
                    out.push_str(&format!(
                        "            <if test=\"{} != null\">{} = #{{{}}},</if>\n",
                        m.field, m.column, m.field
                    ));
                } else {
                    out.push_str(&format!(
                        "            {} = #{{{}}},\n",
                        m.column, m.field
                    ));
                }
            }
            out.push_str("        </set>\n");
            append_where_xml(&mut out, &parsed.conditions, with_if_test);
            out.push_str("    </update>");
        }
        MethodAction::UpdateBatch | MethodAction::UpdateBatchSelective => {
            let pks: Vec<(&str, &str)> = {
                let list: Vec<(&str, &str)> = metas
                    .iter()
                    .filter(|m| m.is_pk)
                    .map(|m| (m.column.as_str(), m.field.as_str()))
                    .collect();
                if list.is_empty() {
                    vec![("id", "id")]
                } else {
                    list
                }
            };
            let where_pk = pks
                .iter()
                .map(|(col, fld)| format!("{col} = #{{item.{fld}}}"))
                .collect::<Vec<_>>()
                .join(" AND ");
            let sets: Vec<String> = metas
                .iter()
                .filter(|m| !m.is_pk)
                .map(|m| {
                    if parsed.action == MethodAction::UpdateBatchSelective || with_if_test {
                        format!(
                            "                    <if test=\"item.{} != null\">{} = #{{item.{}}},</if>",
                            m.field, m.column, m.field
                        )
                    } else {
                        format!("                    {} = #{{item.{}}},", m.column, m.field)
                    }
                })
                .collect();
            out.push_str(&format!(
                "    <update id=\"{method_name}\">\n        <if test=\"list != null and list.size() > 0\">\n            <foreach collection=\"list\" item=\"item\" separator=\";\">\n                UPDATE {table_name}\n                <set>\n{}\n                </set>\n                WHERE {where_pk}\n            </foreach>\n        </if>\n    </update>",
                if sets.is_empty() {
                    "                    /* add update columns */".to_owned()
                } else {
                    sets.join("\n")
                }
            ));
        }
        MethodAction::Delete => {
            out.push_str(&format!(
                "    <delete id=\"{method_name}\">\n        DELETE FROM {table_name}\n"
            ));
            append_where_xml(&mut out, &parsed.conditions, with_if_test);
            out.push_str("    </delete>");
        }
    }
    let _ = simple_name(entity_simple);
    out
}

fn build_wrappers(
    parsed: &ParsedMethodSql,
    entity_simple: &str,
    _table_name: &str,
) -> (String, String) {
    let is_update = matches!(
        parsed.action,
        MethodAction::Update
            | MethodAction::UpdateSelective
            | MethodAction::UpdateBatch
            | MethodAction::UpdateBatchSelective
    );
    let mut mp = if is_update {
        format!("new LambdaUpdateWrapper<{entity_simple}>()")
    } else {
        format!("new LambdaQueryWrapper<{entity_simple}>()")
    };
    let mut flex = String::from("QueryWrapper.create()");

    if !is_update && !parsed.select_fields.is_empty() {
        let mp_cols = parsed
            .select_fields
            .iter()
            .map(|f| format!("{entity_simple}::get{}", to_pascal_field(f)))
            .collect::<Vec<_>>()
            .join(", ");
        mp.push_str(&format!("\n    .select({mp_cols})"));
        let flex_cols = parsed
            .select_fields
            .iter()
            .map(|f| format!("\"{}\"", camel_to_snake(f)))
            .collect::<Vec<_>>()
            .join(", ");
        flex.push_str(&format!("\n    .select({flex_cols})"));
    }

    if is_update {
        for f in &parsed.update_fields {
            mp.push_str(&format!(
                "\n    .set({entity_simple}::get{}, {f})",
                to_pascal_field(f)
            ));
        }
    }

    for (idx, c) in parsed.conditions.iter().enumerate() {
        let getter = format!("{entity_simple}::get{}", to_pascal_field(&c.field));
        if c.joiner == "OR" {
            mp.push_str("\n    .or()");
        }
        let mp_call = match c.op {
            ConditionOp::Eq => format!(".eq({getter}, {})", c.field),
            ConditionOp::NotEq => format!(".ne({getter}, {})", c.field),
            ConditionOp::Gt => format!(".gt({getter}, {})", c.field),
            ConditionOp::Gte => format!(".ge({getter}, {})", c.field),
            ConditionOp::Lt => format!(".lt({getter}, {})", c.field),
            ConditionOp::Lte => format!(".le({getter}, {})", c.field),
            ConditionOp::Between => format!(
                ".between({getter}, start{}, end{})",
                to_pascal_field(&c.field),
                to_pascal_field(&c.field)
            ),
            ConditionOp::In => format!(".in({getter}, {}List)", c.field),
            ConditionOp::NotIn => format!(".notIn({getter}, {}List)", c.field),
            ConditionOp::Like | ConditionOp::Containing => {
                format!(".like({getter}, {})", c.field)
            }
            ConditionOp::NotLike => format!(".notLike({getter}, {})", c.field),
            ConditionOp::StartingWith => format!(".likeRight({getter}, {})", c.field),
            ConditionOp::EndingWith => format!(".likeLeft({getter}, {})", c.field),
            ConditionOp::IsNull => format!(".isNull({getter})"),
            ConditionOp::IsNotNull => format!(".isNotNull({getter})"),
            ConditionOp::True => format!(".eq({getter}, true)"),
            ConditionOp::False => format!(".eq({getter}, false)"),
        };
        mp.push_str(&format!("\n    {mp_call}"));

        let flex_prefix = if idx == 0 {
            if matches!(c.op, ConditionOp::IsNull | ConditionOp::IsNotNull) {
                "where"
            } else {
                ""
            }
        } else if c.joiner == "OR" {
            "or"
        } else {
            "and"
        };
        let col_q = format!("\"{}\"", c.column);
        let flex_call = match c.op {
            ConditionOp::Eq => format!(".eq({col_q}, {})", c.field),
            ConditionOp::NotEq => format!(".ne({col_q}, {})", c.field),
            ConditionOp::Gt => format!(".gt({col_q}, {})", c.field),
            ConditionOp::Gte => format!(".ge({col_q}, {})", c.field),
            ConditionOp::Lt => format!(".lt({col_q}, {})", c.field),
            ConditionOp::Lte => format!(".le({col_q}, {})", c.field),
            ConditionOp::Between => format!(
                ".between({col_q}, start{}, end{})",
                to_pascal_field(&c.field),
                to_pascal_field(&c.field)
            ),
            ConditionOp::In => format!(".in({col_q}, {}List)", c.field),
            ConditionOp::NotIn => format!(".notIn({col_q}, {}List)", c.field),
            ConditionOp::Like | ConditionOp::Containing => {
                format!(".like({col_q}, {})", c.field)
            }
            ConditionOp::NotLike => format!(".notLike({col_q}, {})", c.field),
            ConditionOp::StartingWith => format!(".likeLeft({col_q}, {})", c.field),
            ConditionOp::EndingWith => format!(".likeRight({col_q}, {})", c.field),
            ConditionOp::IsNull => format!(".{flex_prefix}({col_q}).isNull()"),
            ConditionOp::IsNotNull => format!(".{flex_prefix}({col_q}).isNotNull()"),
            ConditionOp::True => format!(".eq({col_q}, true)"),
            ConditionOp::False => format!(".eq({col_q}, false)"),
        };
        if idx > 0 && c.joiner == "OR" && !flex_call.starts_with(".or(") {
            flex.push_str("\n    .or()");
        }
        flex.push_str(&format!("\n    {flex_call}"));
    }

    for o in &parsed.order_by {
        let getter = format!("{entity_simple}::get{}", to_pascal_field(&o.field));
        if o.desc {
            mp.push_str(&format!("\n    .orderByDesc({getter})"));
            flex.push_str(&format!("\n    .orderBy(\"{}\", false)", o.column));
        } else {
            mp.push_str(&format!("\n    .orderByAsc({getter})"));
            flex.push_str(&format!("\n    .orderBy(\"{}\", true)", o.column));
        }
    }

    if let Some(lim) = parsed.limit {
        mp.push_str(&format!("\n    .last(\"LIMIT {lim}\")"));
        flex.push_str(&format!("\n    .limit({lim})"));
    }

    (mp, flex)
}

fn append_where_xml(out: &mut String, conditions: &[ConditionPart], with_if_test: bool) {
    if conditions.is_empty() {
        return;
    }
    out.push_str("        <where>\n");
    for (i, c) in conditions.iter().enumerate() {
        let prefix = if i == 0 {
            if with_if_test { "AND " } else { "" }
        } else if c.joiner.is_empty() {
            "AND "
        } else {
            &format!("{} ", c.joiner)
        };
        let clause = match c.op {
            ConditionOp::Eq => format!("{} = #{{{}}}", c.column, c.field),
            ConditionOp::NotEq => format!("{} != #{{{}}}", c.column, c.field),
            ConditionOp::Gt => format!("{} &gt; #{{{}}}", c.column, c.field),
            ConditionOp::Gte => format!("{} &gt;= #{{{}}}", c.column, c.field),
            ConditionOp::Lt => format!("{} &lt; #{{{}}}", c.column, c.field),
            ConditionOp::Lte => format!("{} &lt;= #{{{}}}", c.column, c.field),
            ConditionOp::Between => {
                let s = format!("start{}", to_pascal_field(&c.field));
                let e = format!("end{}", to_pascal_field(&c.field));
                format!("{} BETWEEN #{{{s}}} AND #{{{e}}}", c.column)
            }
            ConditionOp::In | ConditionOp::NotIn => {
                let kw = if c.op == ConditionOp::NotIn { "NOT IN" } else { "IN" };
                let pname = format!("{}List", c.field);
                format!(
                    "{} {kw}\n            <foreach collection=\"{pname}\" item=\"item\" open=\"(\" separator=\",\" close=\")\">\n                #{{item}}\n            </foreach>",
                    c.column
                )
            }
            ConditionOp::Like | ConditionOp::Containing => {
                format!("{} LIKE CONCAT('%', #{{{}}}, '%')", c.column, c.field)
            }
            ConditionOp::NotLike => {
                format!("{} NOT LIKE CONCAT('%', #{{{}}}, '%')", c.column, c.field)
            }
            ConditionOp::StartingWith => {
                format!("{} LIKE CONCAT(#{{{}}}, '%')", c.column, c.field)
            }
            ConditionOp::EndingWith => {
                format!("{} LIKE CONCAT('%', #{{{}}})", c.column, c.field)
            }
            ConditionOp::IsNull => format!("{} IS NULL", c.column),
            ConditionOp::IsNotNull => format!("{} IS NOT NULL", c.column),
            ConditionOp::True => format!("{} = 1", c.column),
            ConditionOp::False => format!("{} = 0", c.column),
        };
        if with_if_test && !matches!(c.op, ConditionOp::IsNull | ConditionOp::IsNotNull | ConditionOp::True | ConditionOp::False) {
            let test_expr = match c.op {
                ConditionOp::Between => {
                    let s = format!("start{}", to_pascal_field(&c.field));
                    let e = format!("end{}", to_pascal_field(&c.field));
                    format!("{s} != null and {e} != null")
                }
                ConditionOp::In | ConditionOp::NotIn => {
                    let pname = format!("{}List", c.field);
                    format!("{pname} != null and {pname}.size() &gt; 0")
                }
                _ => {
                    if c.java_type == "String" {
                        format!("{} != null and {} != ''", c.field, c.field)
                    } else {
                        format!("{} != null", c.field)
                    }
                }
            };
            out.push_str(&format!(
                "            <if test=\"{test_expr}\">\n                {prefix}{clause}\n            </if>\n"
            ));
        } else {
            out.push_str(&format!("            {prefix}{clause}\n"));
        }
    }
    out.push_str("        </where>\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_select_and_dynamic_completion_from_method_name() {
        let out = generate_sql_from_method_name(
            "findByUsernameAndAgeGreaterThanOrderByCreatedAtDesc",
            None,
            None,
            true,
        )
        .unwrap();
        assert!(out.xml_statement.contains("username = #{username}"));
        assert!(out.xml_statement.contains("age &gt; #{age}"));
        assert!(out.xml_statement.contains("ORDER BY created_at DESC"));
        assert!(out.java_signature.contains("@Param(\"username\")"));
    }
}
