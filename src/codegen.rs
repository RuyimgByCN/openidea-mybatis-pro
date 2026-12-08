use crate::model::{
    DdlColumn, DdlTable, EntityClass, MapperInterface, MapperMethod, MyBatisConfig,
    MyBatisFramework, MyBatisProjectModel, SqlDialect,
};
use crate::parser_ddl::java_type_to_sql;
use crate::text_util::{simple_name, snake_to_camel, snake_to_pascal};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CustomAnnotationRule {
    /// `"any"` / `"*"`, `"column:col1,col2"`, or `"jdbctype:VARCHAR,TIMESTAMP"`
    pub matcher: String,
    /// Full annotation text, e.g. `"@JsonFormat(pattern = \"yyyy-MM-dd HH:mm:ss\")"`
    pub annotation: String,
    #[serde(default)]
    pub import_fqn: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrudGenConfig {
    pub framework: MyBatisFramework,
    pub dialect: SqlDialect,
    pub package_name: String,
    pub author: String,
    pub kotlin: bool,
    pub lombok: bool,
    pub generate_entity: bool,
    pub generate_mapper: bool,
    pub generate_xml: bool,
    pub generate_service: bool,
    pub generate_controller: bool,
    pub swagger_annotations: bool,
    #[serde(default)]
    pub swagger_mode: String,
    pub incremental_merge: bool,
    #[serde(default = "default_true")]
    pub generate_json_column_list: bool,
    #[serde(default)]
    pub custom_annotations: Vec<CustomAnnotationRule>,
}

impl Default for CrudGenConfig {
    fn default() -> Self {
        Self {
            framework: MyBatisFramework::MyBatisPlus,
            dialect: SqlDialect::MySql,
            package_name: "com.example".into(),
            author: "OpenIDEA".into(),
            kotlin: false,
            lombok: true,
            generate_entity: true,
            generate_mapper: true,
            generate_xml: true,
            generate_service: true,
            generate_controller: false,
            swagger_annotations: false,
            swagger_mode: String::new(),
            incremental_merge: true,
            generate_json_column_list: true,
            custom_annotations: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedArtifact {
    pub kind: String,
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinTableSpec {
    pub main_table: String,
    pub main_alias: String,
    pub join_table: String,
    pub join_alias: String,
    pub join_type: String, // LEFT JOIN | INNER JOIN | RIGHT JOIN
    pub on_left_col: String,
    pub on_right_col: String,
    pub relation: String, // association | collection | json-collection
    pub property_name: String,
    #[serde(default)]
    pub dialect: Option<SqlDialect>,
}

pub fn generate_crud(table: &DdlTable, cfg: &CrudGenConfig) -> Vec<GeneratedArtifact> {
    let mut files = Vec::new();
    let entity_name = snake_to_pascal(&table.name);
    let pkg_path = cfg.package_name.replace('.', "/");
    let ext = if cfg.kotlin { "kt" } else { "java" };

    if cfg.generate_entity {
        let content = render_entity(table, &entity_name, cfg);
        files.push(GeneratedArtifact {
            kind: "entity".into(),
            path: format!("src/main/{ext}/{pkg_path}/entity/{entity_name}.{ext}"),
            content,
        });
    }
    if cfg.generate_mapper {
        let content = render_mapper(table, &entity_name, cfg);
        files.push(GeneratedArtifact {
            kind: "mapper".into(),
            path: format!("src/main/{ext}/{pkg_path}/mapper/{entity_name}Mapper.{ext}"),
            content,
        });
    }
    if cfg.generate_xml {
        let content = render_mapper_xml(table, &entity_name, cfg);
        files.push(GeneratedArtifact {
            kind: "xml".into(),
            path: format!("src/main/resources/mapper/{entity_name}Mapper.xml"),
            content,
        });
    }
    if cfg.generate_service {
        let iface = render_service_interface(&entity_name, cfg);
        let impl_cls = render_service_impl(&entity_name, cfg);
        files.push(GeneratedArtifact {
            kind: "service".into(),
            path: format!("src/main/{ext}/{pkg_path}/service/{entity_name}Service.{ext}"),
            content: iface,
        });
        files.push(GeneratedArtifact {
            kind: "serviceImpl".into(),
            path: format!("src/main/{ext}/{pkg_path}/service/impl/{entity_name}ServiceImpl.{ext}"),
            content: impl_cls,
        });
    }
    if cfg.generate_controller {
        let content = render_controller(&entity_name, table, cfg);
        files.push(GeneratedArtifact {
            kind: "controller".into(),
            path: format!("src/main/{ext}/{pkg_path}/controller/{entity_name}Controller.{ext}"),
            content,
        });
    }
    files
}

fn effective_swagger_mode(cfg: &CrudGenConfig) -> &str {
    match cfg.swagger_mode.trim().to_ascii_lowercase().as_str() {
        "openapi3" | "openapi" | "v3" => "openapi3",
        "swagger2" | "swagger" | "v2" => "swagger2",
        _ if cfg.swagger_annotations => "openapi3",
        _ => "",
    }
}

fn push_swagger_imports(out: &mut String, mode: &str, semi: &str) {
    match mode {
        "openapi3" => out.push_str(&format!("import io.swagger.v3.oas.annotations.media.Schema{semi}\n")),
        "swagger2" => {
            out.push_str(&format!("import io.swagger.annotations.ApiModel{semi}\n"));
            out.push_str(&format!("import io.swagger.annotations.ApiModelProperty{semi}\n"));
        }
        _ => {}
    }
}

fn swagger_class_annotation(mode: &str, desc: &str) -> Option<String> {
    let escaped = desc.replace('"', "\\\"");
    match mode {
        "openapi3" => Some(format!("@Schema(description = \"{escaped}\")")),
        "swagger2" => Some(format!("@ApiModel(description = \"{escaped}\")")),
        _ => None,
    }
}

fn swagger_field_annotation(mode: &str, desc: &str) -> Option<String> {
    let escaped = desc.replace('"', "\\\"");
    match mode {
        "openapi3" => Some(format!("@Schema(description = \"{escaped}\")")),
        "swagger2" => Some(format!("@ApiModelProperty(\"{escaped}\")")),
        _ => None,
    }
}

fn render_entity(table: &DdlTable, entity_name: &str, cfg: &CrudGenConfig) -> String {
    let swagger = effective_swagger_mode(cfg);
    let mut out = String::new();
    if cfg.kotlin {
        out.push_str(&format!("package {}.entity\n\n", cfg.package_name));
        if cfg.framework == MyBatisFramework::MyBatisPlus {
            out.push_str("import com.baomidou.mybatisplus.annotation.*\n");
        }
        out.push_str("import java.io.Serializable\n");
        if table.columns.iter().any(|c| c.java_type == "BigDecimal") {
            out.push_str("import java.math.BigDecimal\n");
        }
        if table.columns.iter().any(|c| c.java_type.starts_with("Local")) {
            out.push_str("import java.time.*\n");
        }
        push_swagger_imports(&mut out, swagger, "");
        let mut kt_custom_imports = Vec::new();
        for c in &table.columns {
            for rule in match_custom_annotations(c, &cfg.custom_annotations) {
                if let Some(imp) = &rule.import_fqn
                    && !imp.trim().is_empty()
                    && !kt_custom_imports.contains(imp)
                {
                    kt_custom_imports.push(imp.clone());
                }
            }
        }
        for imp in kt_custom_imports {
            out.push_str(&format!("import {imp}\n"));
        }
        out.push('\n');
        if !table.comment.is_empty() {
            out.push_str(&format!("/**\n * {}\n */\n", table.comment));
        }
        if let Some(s_ann) = swagger_class_annotation(swagger, if table.comment.is_empty() { entity_name } else { &table.comment }) {
            out.push_str(&format!("{s_ann}\n"));
        }
        if cfg.framework == MyBatisFramework::MyBatisPlus {
            out.push_str(&format!("@TableName(\"{}\")\n", table.name));
        }
        out.push_str(&format!("data class {entity_name}(\n"));
        for (i, c) in table.columns.iter().enumerate() {
            let field = if c.java_field.is_empty() {
                snake_to_camel(&c.name)
            } else {
                c.java_field.clone()
            };
            let mut field_anns = Vec::new();
            if cfg.framework == MyBatisFramework::MyBatisPlus {
                if c.is_pk {
                    let id_type = if c.auto_increment { "IdType.AUTO" } else { "IdType.ASSIGN_ID" };
                    field_anns.push(format!("@TableId(value = \"{}\", type = {id_type})", c.name));
                } else {
                    field_anns.push(format!("@TableField(\"{}\")", c.name));
                }
            }
            let fdesc = if c.comment.is_empty() { field.as_str() } else { c.comment.as_str() };
            if let Some(s_ann) = swagger_field_annotation(swagger, fdesc)
                && !field_anns.contains(&s_ann)
            {
                field_anns.push(s_ann);
            }
            for rule in match_custom_annotations(c, &cfg.custom_annotations) {
                let ann = rule.annotation.trim().to_owned();
                if !ann.is_empty() && !field_anns.contains(&ann) {
                    field_anns.push(ann);
                }
            }
            for ann in field_anns {
                out.push_str(&format!("    {ann}\n"));
            }
            let comma = if i + 1 < table.columns.len() { "," } else { "" };
            out.push_str(&format!("    var {field}: {}? = null{comma}\n", c.java_type));
        }
        out.push_str(") : Serializable\n");
        return out;
    }

    out.push_str(&format!("package {}.entity;\n\n", cfg.package_name));
    if cfg.framework == MyBatisFramework::MyBatisPlus {
        out.push_str("import com.baomidou.mybatisplus.annotation.*;\n");
    } else if cfg.framework == MyBatisFramework::MyBatisFlex {
        out.push_str("import com.mybatisflex.annotation.*;\n");
    } else if cfg.framework == MyBatisFramework::TkMapper {
        out.push_str("import javax.persistence.*;\n");
    }
    if cfg.lombok {
        out.push_str("import lombok.Data;\n");
    }
    out.push_str("import java.io.Serializable;\n");
    if table.columns.iter().any(|c| c.java_type == "BigDecimal") {
        out.push_str("import java.math.BigDecimal;\n");
    }
    if table.columns.iter().any(|c| c.java_type.starts_with("Local")) {
        out.push_str("import java.time.*;\n");
    }
    push_swagger_imports(&mut out, swagger, ";");
    let mut custom_imports = Vec::new();
    for c in &table.columns {
        for rule in match_custom_annotations(c, &cfg.custom_annotations) {
            if let Some(imp) = &rule.import_fqn
                && !imp.trim().is_empty()
                && !custom_imports.contains(imp)
            {
                custom_imports.push(imp.clone());
            }
        }
    }
    for imp in custom_imports {
        out.push_str(&format!("import {imp};\n"));
    }
    out.push('\n');
    if !table.comment.is_empty() {
        out.push_str(&format!("/**\n * {}\n */\n", table.comment));
    }
    if let Some(s_ann) = swagger_class_annotation(swagger, if table.comment.is_empty() { entity_name } else { &table.comment }) {
        out.push_str(&format!("{s_ann}\n"));
    }
    if cfg.lombok {
        out.push_str("@Data\n");
    }
    match cfg.framework {
        MyBatisFramework::MyBatisPlus => out.push_str(&format!("@TableName(\"{}\")\n", table.name)),
        MyBatisFramework::MyBatisFlex | MyBatisFramework::TkMapper => {
            out.push_str(&format!("@Table(\"{}\")\n", table.name));
        }
        MyBatisFramework::MyBatis => {}
    }
    out.push_str(&format!("public class {entity_name} implements Serializable {{\n\n"));
    out.push_str("    private static final long serialVersionUID = 1L;\n\n");
    for c in &table.columns {
        let field = if c.java_field.is_empty() {
            snake_to_camel(&c.name)
        } else {
            c.java_field.clone()
        };
        if !c.comment.is_empty() {
            out.push_str(&format!("    /** {} */\n", c.comment));
        }
        let mut field_anns = Vec::new();
        if cfg.framework == MyBatisFramework::MyBatisPlus {
            if c.is_pk {
                let id_type = if c.auto_increment { "IdType.AUTO" } else { "IdType.ASSIGN_ID" };
                field_anns.push(format!("@TableId(value = \"{}\", type = {id_type})", c.name));
            } else {
                field_anns.push(format!("@TableField(\"{}\")", c.name));
            }
        } else if cfg.framework == MyBatisFramework::TkMapper {
            if c.is_pk {
                field_anns.push("@Id".to_owned());
            }
            field_anns.push(format!("@Column(name = \"{}\")", c.name));
        }
        let fdesc = if c.comment.is_empty() { field.as_str() } else { c.comment.as_str() };
        if let Some(s_ann) = swagger_field_annotation(swagger, fdesc)
            && !field_anns.contains(&s_ann)
        {
            field_anns.push(s_ann);
        }
        for rule in match_custom_annotations(c, &cfg.custom_annotations) {
            let ann = rule.annotation.trim().to_owned();
            if !ann.is_empty() && !field_anns.contains(&ann) {
                field_anns.push(ann);
            }
        }
        for ann in field_anns {
            out.push_str(&format!("    {ann}\n"));
        }
        out.push_str(&format!("    private {} {field};\n\n", c.java_type));
    }
    if !cfg.lombok {
        for c in &table.columns {
            let field = if c.java_field.is_empty() {
                snake_to_camel(&c.name)
            } else {
                c.java_field.clone()
            };
            let pascal = snake_to_pascal(&c.name);
            out.push_str(&format!(
                "    public {} get{pascal}() {{ return {field}; }}\n",
                c.java_type
            ));
            out.push_str(&format!(
                "    public void set{pascal}({} {field}) {{ this.{field} = {field}; }}\n\n",
                c.java_type
            ));
        }
    }
    out.push_str("}\n");
    out
}

fn render_mapper(table: &DdlTable, entity_name: &str, cfg: &CrudGenConfig) -> String {
    let mut pk_cols: Vec<(&str, String)> = table
        .columns
        .iter()
        .filter(|c| c.is_pk)
        .map(|c| {
            let f = if c.java_field.is_empty() {
                snake_to_camel(&c.name)
            } else {
                c.java_field.clone()
            };
            (c.java_type.as_str(), f)
        })
        .collect();
    if pk_cols.is_empty() {
        let fallback = table.columns.first();
        pk_cols.push((
            fallback.map(|c| c.java_type.as_str()).unwrap_or("Long"),
            fallback
                .map(|c| {
                    if c.java_field.is_empty() {
                        snake_to_camel(&c.name)
                    } else {
                        c.java_field.clone()
                    }
                })
                .unwrap_or_else(|| "id".into()),
        ));
    }

    let ext_clause = match cfg.framework {
        MyBatisFramework::MyBatisPlus => format!(" extends BaseMapper<{entity_name}>"),
        MyBatisFramework::MyBatisFlex => format!(" extends BaseMapper<{entity_name}>"),
        MyBatisFramework::TkMapper => format!(" extends Mapper<{entity_name}>"),
        MyBatisFramework::MyBatis => String::new(),
    };

    if cfg.kotlin {
        let kt_pk_params = pk_cols
            .iter()
            .map(|(ty, fld)| format!("@Param(\"{fld}\") {fld}: {ty}"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut out = format!("package {}.mapper\n\n", cfg.package_name);
        out.push_str(&format!("import {}.entity.{entity_name}\n", cfg.package_name));
        out.push_str("import org.apache.ibatis.annotations.Mapper\nimport org.apache.ibatis.annotations.Param\n");
        if cfg.framework == MyBatisFramework::MyBatisPlus {
            out.push_str("import com.baomidou.mybatisplus.core.mapper.BaseMapper\n");
        }
        let kt_ext = ext_clause.replace(" extends ", " : ");
        out.push_str(&format!("\n@Mapper\ninterface {entity_name}Mapper{kt_ext} {{\n"));
        out.push_str(&format!("    fun selectByPrimaryKey({kt_pk_params}): {entity_name}?\n"));
        out.push_str(&format!("    fun selectList(query: {entity_name}): List<{entity_name}>\n"));
        out.push_str(&format!("    fun insertSelective(record: {entity_name}): Int\n"));
        out.push_str(&format!("    fun updateByPrimaryKeySelective(record: {entity_name}): Int\n"));
        out.push_str(&format!("    fun deleteByPrimaryKey({kt_pk_params}): Int\n"));
        out.push_str("}\n");
        return out;
    }

    let java_pk_params = pk_cols
        .iter()
        .map(|(ty, fld)| format!("@Param(\"{fld}\") {ty} {fld}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut out = format!("package {}.mapper;\n\n", cfg.package_name);
    out.push_str(&format!("import {}.entity.{entity_name};\n", cfg.package_name));
    out.push_str("import org.apache.ibatis.annotations.Mapper;\nimport org.apache.ibatis.annotations.Param;\nimport java.util.List;\n");
    match cfg.framework {
        MyBatisFramework::MyBatisPlus => {
            out.push_str("import com.baomidou.mybatisplus.core.mapper.BaseMapper;\n");
        }
        MyBatisFramework::MyBatisFlex => {
            out.push_str("import com.mybatisflex.core.BaseMapper;\n");
        }
        MyBatisFramework::TkMapper => {
            out.push_str("import tk.mybatis.mapper.common.Mapper;\n");
        }
        MyBatisFramework::MyBatis => {}
    }
    out.push_str(&format!("\n@Mapper\npublic interface {entity_name}Mapper{ext_clause} {{\n\n"));
    out.push_str(&format!(
        "    {entity_name} selectByPrimaryKey({java_pk_params});\n\n"
    ));
    out.push_str(&format!(
        "    List<{entity_name}> selectList({entity_name} query);\n\n"
    ));
    out.push_str(&format!(
        "    int insertSelective({entity_name} record);\n\n"
    ));
    out.push_str(&format!(
        "    int updateByPrimaryKeySelective({entity_name} record);\n\n"
    ));
    out.push_str(&format!(
        "    int deleteByPrimaryKey({java_pk_params});\n\n"
    ));
    out.push_str("}\n");
    out
}

pub fn render_mapper_xml(table: &DdlTable, entity_name: &str, cfg: &CrudGenConfig) -> String {
    let fqn_mapper = format!("{}.mapper.{entity_name}Mapper", cfg.package_name);
    let fqn_entity = format!("{}.entity.{entity_name}", cfg.package_name);
    let mut pk_cols: Vec<(&DdlColumn, String)> = table
        .columns
        .iter()
        .filter(|c| c.is_pk)
        .map(|c| {
            let f = if c.java_field.is_empty() {
                snake_to_camel(&c.name)
            } else {
                c.java_field.clone()
            };
            (c, f)
        })
        .collect();
    if pk_cols.is_empty()
        && let Some(first) = table.columns.first()
    {
        let f = if first.java_field.is_empty() {
            snake_to_camel(&first.name)
        } else {
            first.java_field.clone()
        };
        pk_cols.push((first, f));
    }
    let pk_col = pk_cols.first().map(|(c, _)| *c);
    let pk_field = pk_cols
        .first()
        .map(|(_, f)| f.clone())
        .unwrap_or_else(|| "id".into());
    let where_pk = if pk_cols.is_empty() {
        "id = #{id}".to_owned()
    } else {
        pk_cols
            .iter()
            .map(|(c, f)| format!("{} = #{{{f}}}", c.name))
            .collect::<Vec<_>>()
            .join(" AND ")
    };

    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE mapper PUBLIC \"-//mybatis.org//DTD Mapper 3.0//EN\"\n        \"http://mybatis.org/dtd/mybatis-3-mapper.dtd\">\n");
    out.push_str(&format!("<mapper namespace=\"{fqn_mapper}\">\n\n"));

    out.push_str(&format!(
        "    <resultMap id=\"BaseResultMap\" type=\"{fqn_entity}\">\n"
    ));
    for c in &table.columns {
        let field = if c.java_field.is_empty() {
            snake_to_camel(&c.name)
        } else {
            c.java_field.clone()
        };
        let tag = if c.is_pk { "id" } else { "result" };
        out.push_str(&format!(
            "        <{tag} column=\"{}\" property=\"{field}\"/>\n",
            c.name
        ));
    }
    out.push_str("    </resultMap>\n\n");

    let col_names: Vec<_> = table.columns.iter().map(|c| c.name.as_str()).collect();
    out.push_str(&format!(
        "    <sql id=\"Base_Column_List\">\n        {}\n    </sql>\n\n",
        col_names.join(", ")
    ));
    if cfg.generate_json_column_list {
        let json_expr = format_json_object_expr(table, None, cfg.dialect);
        out.push_str(&format!(
            "    <sql id=\"Json_Column_List\">\n        {json_expr}\n    </sql>\n\n"
        ));
    }

    out.push_str(&format!(
        "    <select id=\"selectByPrimaryKey\" resultMap=\"BaseResultMap\">\n        SELECT <include refid=\"Base_Column_List\"/>\n        FROM {}\n        WHERE {where_pk}\n    </select>\n\n",
        table.name
    ));

    out.push_str(&format!(
        "    <select id=\"selectList\" parameterType=\"{fqn_entity}\" resultMap=\"BaseResultMap\">\n        SELECT <include refid=\"Base_Column_List\"/>\n        FROM {}\n        <where>\n",
        table.name
    ));
    for c in &table.columns {
        let field = if c.java_field.is_empty() {
            snake_to_camel(&c.name)
        } else {
            c.java_field.clone()
        };
        let test = if c.java_type == "String" {
            format!("{field} != null and {field} != ''")
        } else {
            format!("{field} != null")
        };
        out.push_str(&format!(
            "            <if test=\"{test}\">AND {} = #{{{field}}}</if>\n",
            c.name
        ));
    }
    out.push_str("        </where>\n    </select>\n\n");

    out.push_str(&format!(
        "    <insert id=\"insertSelective\" parameterType=\"{fqn_entity}\"{}>\n        INSERT INTO {}\n        <trim prefix=\"(\" suffix=\")\" suffixOverrides=\",\">\n",
        if pk_col.is_some_and(|c| c.auto_increment) {
            format!(" useGeneratedKeys=\"true\" keyProperty=\"{pk_field}\"")
        } else {
            String::new()
        },
        table.name
    ));
    for c in &table.columns {
        let field = if c.java_field.is_empty() {
            snake_to_camel(&c.name)
        } else {
            c.java_field.clone()
        };
        out.push_str(&format!(
            "            <if test=\"{field} != null\">{},</if>\n",
            c.name
        ));
    }
    out.push_str("        </trim>\n        <trim prefix=\"VALUES (\" suffix=\")\" suffixOverrides=\",\">\n");
    for c in &table.columns {
        let field = if c.java_field.is_empty() {
            snake_to_camel(&c.name)
        } else {
            c.java_field.clone()
        };
        out.push_str(&format!(
            "            <if test=\"{field} != null\">#{{{field}}},</if>\n"
        ));
    }
    out.push_str("        </trim>\n    </insert>\n\n");

    out.push_str(&format!(
        "    <update id=\"updateByPrimaryKeySelective\" parameterType=\"{fqn_entity}\">\n        UPDATE {}\n        <set>\n",
        table.name
    ));
    for c in &table.columns {
        if c.is_pk {
            continue;
        }
        let field = if c.java_field.is_empty() {
            snake_to_camel(&c.name)
        } else {
            c.java_field.clone()
        };
        out.push_str(&format!(
            "            <if test=\"{field} != null\">{} = #{{{field}}},</if>\n",
            c.name
        ));
    }
    out.push_str(&format!(
        "        </set>\n        WHERE {where_pk}\n    </update>\n\n"
    ));

    out.push_str(&format!(
        "    <delete id=\"deleteByPrimaryKey\">\n        DELETE FROM {} WHERE {where_pk}\n    </delete>\n\n",
        table.name
    ));
    out.push_str("</mapper>\n");
    out
}

fn render_service_interface(entity_name: &str, cfg: &CrudGenConfig) -> String {
    if cfg.framework == MyBatisFramework::MyBatisPlus {
        return format!(
            "package {pkg}.service;\n\nimport com.baomidou.mybatisplus.extension.service.IService;\nimport {pkg}.entity.{entity_name};\n\npublic interface {entity_name}Service extends IService<{entity_name}> {{\n}}\n",
            pkg = cfg.package_name
        );
    }
    format!(
        "package {pkg}.service;\n\nimport {pkg}.entity.{entity_name};\nimport java.util.List;\n\npublic interface {entity_name}Service {{\n    {entity_name} findById(Long id);\n    List<{entity_name}> list({entity_name} query);\n    int create({entity_name} record);\n    int update({entity_name} record);\n    int deleteById(Long id);\n}}\n",
        pkg = cfg.package_name
    )
}

fn render_service_impl(entity_name: &str, cfg: &CrudGenConfig) -> String {
    if cfg.framework == MyBatisFramework::MyBatisPlus {
        return format!(
            "package {pkg}.service.impl;\n\nimport com.baomidou.mybatisplus.extension.service.impl.ServiceImpl;\nimport {pkg}.entity.{entity_name};\nimport {pkg}.mapper.{entity_name}Mapper;\nimport {pkg}.service.{entity_name}Service;\nimport org.springframework.stereotype.Service;\n\n@Service\npublic class {entity_name}ServiceImpl extends ServiceImpl<{entity_name}Mapper, {entity_name}> implements {entity_name}Service {{\n}}\n",
            pkg = cfg.package_name
        );
    }
    let mut chars = entity_name.chars();
    let mapper_var = match chars.next() {
        Some(first) => format!("{}{}Mapper", first.to_ascii_lowercase(), chars.as_str()),
        None => "entityMapper".to_owned(),
    };
    format!(
        "package {pkg}.service.impl;\n\nimport {pkg}.entity.{entity_name};\nimport {pkg}.mapper.{entity_name}Mapper;\nimport {pkg}.service.{entity_name}Service;\nimport org.springframework.stereotype.Service;\nimport java.util.List;\n\n@Service\npublic class {entity_name}ServiceImpl implements {entity_name}Service {{\n\n    private final {entity_name}Mapper {mapper_var};\n\n    public {entity_name}ServiceImpl({entity_name}Mapper {mapper_var}) {{\n        this.{mapper_var} = {mapper_var};\n    }}\n\n    @Override public {entity_name} findById(Long id) {{ return {mapper_var}.selectByPrimaryKey(id); }}\n    @Override public List<{entity_name}> list({entity_name} query) {{ return {mapper_var}.selectList(query); }}\n    @Override public int create({entity_name} record) {{ return {mapper_var}.insertSelective(record); }}\n    @Override public int update({entity_name} record) {{ return {mapper_var}.updateByPrimaryKeySelective(record); }}\n    @Override public int deleteById(Long id) {{ return {mapper_var}.deleteByPrimaryKey(id); }}\n}}\n",
        pkg = cfg.package_name
    )
}

fn render_controller(entity_name: &str, table: &DdlTable, cfg: &CrudGenConfig) -> String {
    let route = table.name.replace('_', "-");
    format!(
        "package {pkg}.controller;\n\nimport {pkg}.entity.{entity_name};\nimport {pkg}.service.{entity_name}Service;\nimport org.springframework.web.bind.annotation.*;\n\n@RestController\n@RequestMapping(\"/{route}\")\npublic class {entity_name}Controller {{\n\n    private final {entity_name}Service service;\n\n    public {entity_name}Controller({entity_name}Service service) {{\n        this.service = service;\n    }}\n\n    @GetMapping(\"/{{id}}\")\n    public {entity_name} getById(@PathVariable Long id) {{\n        return service.getById(id);\n    }}\n}}\n",
        pkg = cfg.package_name
    )
}

/// Safely merges new BaseResultMap & Base_Column_List into an existing XML mapper without overwriting custom statements.
pub fn merge_incremental_xml(existing_xml: &str, generated_xml: &str) -> String {
    let mut merged = existing_xml.to_owned();
    if let (Some(new_rm), Some((old_s, old_e))) = (
        extract_xml_block(generated_xml, "<resultMap", "</resultMap>"),
        find_xml_block_span(&merged, "<resultMap id=\"BaseResultMap\"", "</resultMap>"),
    ) {
        merged.replace_range(old_s..old_e, new_rm);
    }
    if let (Some(new_cols), Some((old_s, old_e))) = (
        extract_xml_block(generated_xml, "<sql id=\"Base_Column_List\"", "</sql>"),
        find_xml_block_span(&merged, "<sql id=\"Base_Column_List\"", "</sql>"),
    ) {
        merged.replace_range(old_s..old_e, new_cols);
    }
    if let (Some(new_json), Some((old_s, old_e))) = (
        extract_xml_block(generated_xml, "<sql id=\"Json_Column_List\"", "</sql>"),
        find_xml_block_span(&merged, "<sql id=\"Json_Column_List\"", "</sql>"),
    ) {
        merged.replace_range(old_s..old_e, new_json);
    }
    merged
}

fn match_custom_annotations<'a>(
    col: &DdlColumn,
    rules: &'a [CustomAnnotationRule],
) -> Vec<&'a CustomAnnotationRule> {
    let jdbc = normalize_jdbc_type(&col.sql_type);
    rules
        .iter()
        .filter(|r| {
            let m = r.matcher.trim();
            if m.eq_ignore_ascii_case("any") || m == "*" {
                return true;
            }
            if let Some(rest) = m.strip_prefix("column:").or_else(|| m.strip_prefix("COLUMN:")) {
                return rest
                    .split(',')
                    .any(|item| item.trim().eq_ignore_ascii_case(&col.name));
            }
            if let Some(rest) = m
                .strip_prefix("jdbctype:")
                .or_else(|| m.strip_prefix("jdbcType:"))
                .or_else(|| m.strip_prefix("JDBCTYPE:"))
            {
                return rest
                    .split(',')
                    .any(|item| item.trim().eq_ignore_ascii_case(&jdbc));
            }
            false
        })
        .collect()
}

fn normalize_jdbc_type(sql_type: &str) -> String {
    let base = sql_type
        .split('(')
        .next()
        .unwrap_or(sql_type)
        .trim()
        .to_ascii_uppercase();
    match base.as_str() {
        "DATETIME" | "TIMESTAMP" => "TIMESTAMP".into(),
        "INT" | "INTEGER" => "INTEGER".into(),
        "VARCHAR2" | "NVARCHAR2" | "TEXT" | "LONGTEXT" | "CHAR" => "VARCHAR".into(),
        other => other.to_owned(),
    }
}

fn format_json_object_expr(table: &DdlTable, alias: Option<&str>, dialect: SqlDialect) -> String {
    let col_ref = |c: &str| match alias {
        Some(a) => format!("{a}.{c}"),
        None => c.to_owned(),
    };
    let cols: Vec<(&str, String)> = table
        .columns
        .iter()
        .map(|c| {
            let prop = if c.java_field.is_empty() {
                snake_to_camel(&c.name)
            } else {
                c.java_field.clone()
            };
            (c.name.as_str(), prop)
        })
        .collect();
    if cols.is_empty() {
        return match dialect {
            SqlDialect::PostgreSql => "json_build_object('id', id)".into(),
            SqlDialect::Oracle => "JSON_OBJECT('id' VALUE id)".into(),
            _ => "JSON_OBJECT('id', id)".into(),
        };
    }
    match dialect {
        SqlDialect::PostgreSql => {
            let pairs = cols
                .iter()
                .map(|(c, p)| format!("'{p}', {}", col_ref(c)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("json_build_object({pairs})")
        }
        SqlDialect::Oracle => {
            let pairs = cols
                .iter()
                .map(|(c, p)| format!("'{p}' VALUE {}", col_ref(c)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("JSON_OBJECT({pairs})")
        }
        _ => {
            let pairs = cols
                .iter()
                .map(|(c, p)| format!("'{p}', {}", col_ref(c)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("JSON_OBJECT({pairs})")
        }
    }
}

fn has_java_field(existing_java: &str, field: &str) -> bool {
    [";", " =", "="].iter().any(|suffix| {
        existing_java.contains(&format!(" {field}{suffix}"))
            || existing_java.contains(&format!("\t{field}{suffix}"))
    })
}

/// Safely merges missing fields from a generated Entity into an existing Entity while preserving custom methods.
pub fn merge_incremental_entity(existing_java: &str, table: &DdlTable) -> String {
    let Some(close_brace) = existing_java.rfind('}') else {
        return existing_java.to_owned();
    };
    let mut additions = String::new();
    for col in &table.columns {
        let field = if col.java_field.is_empty() {
            snake_to_camel(&col.name)
        } else {
            col.java_field.clone()
        };
        if !has_java_field(existing_java, &field) {
            if !col.comment.is_empty() {
                additions.push_str(&format!("\n    /** {} */", col.comment));
            }
            additions.push_str(&format!("\n    private {} {field};\n", col.java_type));
        }
    }
    if additions.is_empty() {
        return existing_java.to_owned();
    }
    let mut out = existing_java.to_owned();
    out.insert_str(close_brace, &additions);
    out
}

fn extract_xml_block<'a>(xml: &'a str, open_prefix: &str, close_tag: &str) -> Option<&'a str> {
    let (s, e) = find_xml_block_span(xml, open_prefix, close_tag)?;
    Some(&xml[s..e])
}

fn find_xml_block_span(xml: &str, open_prefix: &str, close_tag: &str) -> Option<(usize, usize)> {
    let s = xml.find(open_prefix)?;
    let close_rel = xml[s..].find(close_tag)?;
    Some((s, s + close_rel + close_tag.len()))
}

/// Generates a `CREATE TABLE` DDL script (and optional `ALTER TABLE` diff) from a Java/Kotlin Entity.
pub fn entity_to_ddl(entity: &EntityClass, dialect: SqlDialect) -> String {
    let mut lines = Vec::new();
    let mut pks = Vec::new();
    for f in entity.fields.iter().filter(|f| f.exist) {
        let sql_ty = java_type_to_sql(&f.java_type, dialect);
        let null_kw = if f.is_pk || !f.nullable { " NOT NULL" } else { "" };
        let auto_kw = if f.is_pk && dialect == SqlDialect::MySql {
            " AUTO_INCREMENT"
        } else {
            ""
        };
        let comment_kw = if !f.comment.is_empty() && dialect == SqlDialect::MySql {
            format!(" COMMENT '{}'", f.comment.replace('\'', "''"))
        } else {
            String::new()
        };
        lines.push(format!(
            "    {} {sql_ty}{null_kw}{auto_kw}{comment_kw}",
            dialect.quote_ident(&f.column_name)
        ));
        if f.is_pk {
            pks.push(dialect.quote_ident(&f.column_name));
        }
    }
    if !pks.is_empty() {
        lines.push(format!("    PRIMARY KEY ({})", pks.join(", ")));
    }
    let tbl_comment = if !entity.comment.is_empty() && dialect == SqlDialect::MySql {
        format!(" COMMENT='{}'", entity.comment.replace('\'', "''"))
    } else {
        String::new()
    };
    format!(
        "CREATE TABLE {} (\n{}\n){};",
        dialect.quote_ident(&entity.table_name),
        lines.join(",\n"),
        tbl_comment
    )
}

pub fn entity_diff_alter_ddl(
    entity: &EntityClass,
    existing: &DdlTable,
    dialect: SqlDialect,
) -> String {
    let mut alters = Vec::new();
    for f in entity.fields.iter().filter(|f| f.exist) {
        if !existing
            .columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&f.column_name))
        {
            let sql_ty = java_type_to_sql(&f.java_type, dialect);
            alters.push(format!(
                "ALTER TABLE {} ADD COLUMN {} {sql_ty};",
                dialect.quote_ident(&existing.name),
                dialect.quote_ident(&f.column_name)
            ));
        }
    }
    alters.join("\n")
}

/// Parses a SELECT/INSERT/UPDATE/DELETE SQL statement to generate Entity, `<resultMap>`, Mapper method, and XML
/// using known project `DdlTable` schemas to infer Java types and `@Param` parameters.
pub fn sql_to_mybatis(
    sql: &str,
    package_name: &str,
    result_name: &str,
    tables: &[DdlTable],
) -> Vec<GeneratedArtifact> {
    let clean = sql.trim().trim_end_matches(';');
    let upper = clean.to_ascii_uppercase();
    let cls = if result_name.trim().is_empty() {
        "QueryResultVO".to_owned()
    } else {
        result_name.trim().to_owned()
    };
    let table = extract_primary_table(clean).unwrap_or_else(|| "target_table".into());
    let matched_tables = collect_referenced_ddl_tables(clean, tables);

    // (output_alias_or_col, source_col_name_in_table, optional_table_hint)
    let proj_cols: Vec<(String, String)> = if upper.starts_with("SELECT") {
        extract_select_projection_pairs(clean, &matched_tables)
    } else {
        vec![("id".into(), "id".into())]
    };

    let mut entity = format!(
        "package {package_name}.vo;\n\nimport lombok.Data;\n\n@Data\npublic class {cls} {{\n"
    );
    let mut rmap = format!("    <resultMap id=\"{cls}Map\" type=\"{package_name}.vo.{cls}\">\n");
    for (col, src_col) in &proj_cols {
        let prop = snake_to_camel(col);
        let jtype = infer_col_java_type(src_col, &matched_tables, tables);
        entity.push_str(&format!("    private {jtype} {prop};\n"));
        let tag = if col == "id" { "id" } else { "result" };
        rmap.push_str(&format!(
            "        <{tag} column=\"{col}\" property=\"{prop}\"/>\n"
        ));
    }
    entity.push_str("}\n");
    rmap.push_str("    </resultMap>\n");

    let stmt_tag = if upper.starts_with("INSERT") {
        "insert"
    } else if upper.starts_with("UPDATE") {
        "update"
    } else if upper.starts_with("DELETE") {
        "delete"
    } else {
        "select"
    };
    let (normalized_sql, extracted_params) =
        extract_sql_params_and_normalize(clean, &matched_tables, tables);
    let method_params: String = extracted_params
        .iter()
        .map(|(pname, ptype)| format!("@Param(\"{pname}\") {ptype} {pname}"))
        .collect::<Vec<_>>()
        .join(", ");

    let method_name = format!("{}FromSql", stmt_tag);
    let xml = if stmt_tag == "select" {
        format!(
            "{rmap}\n    <select id=\"{method_name}\" resultMap=\"{cls}Map\">\n        {normalized_sql}\n    </select>\n"
        )
    } else {
        format!(
            "    <{stmt_tag} id=\"{method_name}\">\n        {normalized_sql}\n    </{stmt_tag}>\n"
        )
    };
    let mapper_method = if stmt_tag == "select" {
        format!("List<{cls}> {method_name}({method_params});")
    } else {
        format!("int {method_name}({method_params});")
    };

    vec![
        GeneratedArtifact {
            kind: "vo".into(),
            path: format!("{cls}.java"),
            content: entity,
        },
        GeneratedArtifact {
            kind: "xml".into(),
            path: format!("{table}_sql_mapper.xml"),
            content: xml,
        },
        GeneratedArtifact {
            kind: "mapperMethod".into(),
            path: "MapperMethod.java".into(),
            content: mapper_method,
        },
    ]
}

fn collect_referenced_ddl_tables<'a>(sql: &str, tables: &'a [DdlTable]) -> Vec<&'a DdlTable> {
    let tokens: Vec<&str> = sql.split_whitespace().collect();
    let mut matched: Vec<&'a DdlTable> = Vec::new();
    for (i, tok) in tokens.iter().enumerate() {
        if (tok.eq_ignore_ascii_case("FROM")
            || tok.eq_ignore_ascii_case("JOIN")
            || tok.eq_ignore_ascii_case("INTO")
            || tok.eq_ignore_ascii_case("UPDATE"))
            && let Some(raw_tbl) = tokens.get(i + 1)
        {
            let clean_tbl = raw_tbl.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']' | '('));
            let base_tbl = clean_tbl.rsplit('.').next().unwrap_or(clean_tbl);
            if let Some(found) = tables.iter().find(|t| t.name.eq_ignore_ascii_case(base_tbl))
                && !matched.iter().any(|m| m.name.eq_ignore_ascii_case(&found.name))
            {
                matched.push(found);
            }
        }
    }
    matched
}

fn infer_col_java_type(
    col_name: &str,
    matched_tables: &[&DdlTable],
    all_tables: &[DdlTable],
) -> String {
    let clean = col_name.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'));
    for tbl in matched_tables {
        if let Some(col) = tbl.columns.iter().find(|c| c.name.eq_ignore_ascii_case(clean)) {
            return col.java_type.clone();
        }
    }
    for tbl in all_tables {
        if let Some(col) = tbl.columns.iter().find(|c| c.name.eq_ignore_ascii_case(clean)) {
            return col.java_type.clone();
        }
    }
    let lower = clean.to_ascii_lowercase();
    if lower == "id" || lower.ends_with("_id") || lower.starts_with("count") {
        "Long".into()
    } else if lower.contains("amount") || lower.contains("price") || lower.contains("rate") {
        "BigDecimal".into()
    } else if lower.ends_with("_time") || lower.ends_with("_at") || lower.contains("date") {
        "LocalDateTime".into()
    } else if lower.starts_with("is_") || lower == "deleted" || lower == "enabled" {
        "Boolean".into()
    } else {
        "String".into()
    }
}

fn extract_select_projection_pairs(sql: &str, matched_tables: &[&DdlTable]) -> Vec<(String, String)> {
    let upper = sql.to_ascii_uppercase();
    let Some(sel) = upper.find("SELECT") else {
        return vec![("id".into(), "id".into())];
    };
    let Some(from) = upper[sel + 6..].find(" FROM ").map(|r| sel + 6 + r) else {
        return vec![("id".into(), "id".into())];
    };
    let proj = sql[sel + 6..from].trim();
    if proj == "*" || proj.ends_with(".*") {
        if let Some(primary) = matched_tables.first() {
            return primary
                .columns
                .iter()
                .map(|c| (c.name.clone(), c.name.clone()))
                .collect();
        }
        return vec![("id".into(), "id".into()), ("name".into(), "name".into())];
    }
    let mut cols = Vec::new();
    for item in proj.split(',') {
        let t = item.trim();
        let (out_name, src_name) = if let Some(as_pos) = t.to_ascii_uppercase().rfind(" AS ") {
            let alias = t[as_pos + 4..].trim();
            let lhs = t[..as_pos].trim();
            let src = lhs.rsplit('.').next().unwrap_or(lhs).trim();
            (alias, src)
        } else if let Some((_, rhs)) = t.rsplit_once('.') {
            let rhs_clean = rhs.trim();
            (rhs_clean, rhs_clean)
        } else {
            let last = t.split_whitespace().last().unwrap_or(t);
            (last, last)
        };
        let cleaned_out = out_name.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'));
        let cleaned_src = src_name.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'));
        if !cleaned_out.is_empty() && cleaned_out != "*" {
            cols.push((cleaned_out.to_owned(), cleaned_src.to_owned()));
        }
    }
    if cols.is_empty() {
        cols.push(("id".into(), "id".into()));
    }
    cols
}

fn extract_sql_params_and_normalize(
    sql: &str,
    matched_tables: &[&DdlTable],
    all_tables: &[DdlTable],
) -> (String, Vec<(String, String)>) {
    let mut params: Vec<(String, String)> = Vec::new();
    let mut normalized = String::with_capacity(sql.len());
    let mut anon_idx = 0usize;
    let bytes = sql.as_bytes();
    let mut i = 0usize;
    let mut in_single = false;

    while i < bytes.len() {
        let ch = sql[i..].chars().next().unwrap();
        if ch == '\'' {
            in_single = !in_single;
            normalized.push(ch);
            i += 1;
            continue;
        }
        if !in_single && (sql[i..].starts_with("#{") || sql[i..].starts_with("${")) {
            if let Some(close) = sql[i + 2..].find('}') {
                let raw_inner = sql[i + 2..i + 2 + close].split(',').next().unwrap_or("").trim();
                let root = raw_inner.split('.').next().unwrap_or(raw_inner).trim();
                let col_hint = preceding_sql_col(&sql[..i]).unwrap_or_else(|| root.to_owned());
                if !root.is_empty() && !params.iter().any(|(n, _)| n == root) {
                    params.push((
                        root.to_owned(),
                        infer_col_java_type(&col_hint, matched_tables, all_tables),
                    ));
                }
                normalized.push_str(&sql[i..i + 2 + close + 1]);
                i += 2 + close + 1;
                continue;
            }
        }
        if !in_single
            && ch == ':'
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
        {
            let mut end = i + 1;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let name = &sql[i + 1..end];
            let col_hint = preceding_sql_col(&sql[..i]).unwrap_or_else(|| name.to_owned());
            if !params.iter().any(|(n, _)| n == name) {
                params.push((
                    name.to_owned(),
                    infer_col_java_type(&col_hint, matched_tables, all_tables),
                ));
            }
            normalized.push_str(&format!("#{{{name}}}"));
            i = end;
            continue;
        }
        if !in_single && ch == '?' {
            let col_hint = preceding_sql_col(&sql[..i]);
            let base_name = col_hint
                .as_deref()
                .map(snake_to_camel)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    anon_idx += 1;
                    format!("param{anon_idx}")
                });
            let mut pname = base_name.clone();
            let mut suffix = 2usize;
            while params.iter().any(|(n, _)| n == &pname) {
                pname = format!("{base_name}{suffix}");
                suffix += 1;
            }
            let ptype = col_hint
                .as_deref()
                .map(|c| infer_col_java_type(c, matched_tables, all_tables))
                .unwrap_or_else(|| "String".into());
            params.push((pname.clone(), ptype));
            normalized.push_str(&format!("#{{{pname}}}"));
            i += 1;
            continue;
        }
        normalized.push(ch);
        i += ch.len_utf8();
    }

    (normalized, params)
}

fn preceding_sql_col(before: &str) -> Option<String> {
    let trimmed = before.trim_end();
    let stripped = trimmed
        .trim_end_matches(|c: char| matches!(c, '=' | '<' | '>' | '!' | '(' | ',' | ' '))
        .trim_end();
    let tok = stripped.split_whitespace().last()?;
    if tok.eq_ignore_ascii_case("LIKE")
        || tok.eq_ignore_ascii_case("IN")
        || tok.eq_ignore_ascii_case("BETWEEN")
        || tok.eq_ignore_ascii_case("AND")
    {
        let before_kw = stripped[..stripped.len().saturating_sub(tok.len())].trim_end();
        let prev = before_kw.split_whitespace().last()?;
        let col = prev.rsplit('.').next().unwrap_or(prev);
        let clean = col.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'));
        if !clean.is_empty() && clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Some(clean.to_owned());
        }
        return None;
    }
    let col = tok.rsplit('.').next().unwrap_or(tok);
    let clean = col.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'));
    if !clean.is_empty() && clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Some(clean.to_owned())
    } else {
        None
    }
}

fn extract_primary_table(sql: &str) -> Option<String> {
    let tokens: Vec<&str> = sql.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        if (tok.eq_ignore_ascii_case("FROM")
            || tok.eq_ignore_ascii_case("INTO")
            || tok.eq_ignore_ascii_case("UPDATE"))
            && let Some(tbl) = tokens.get(i + 1)
        {
            return Some(
                tbl.trim_matches(|c| matches!(c, '`' | '"' | '[' | ']'))
                    .to_owned(),
            );
        }
    }
    None
}

/// Builds a multi-table JOIN XML query (`<association>`, `<collection>`, or correlated `json-collection`).
pub fn build_join_query(
    spec: &JoinTableSpec,
    main_tbl: Option<&DdlTable>,
    join_tbl: Option<&DdlTable>,
    package_name: &str,
) -> String {
    let main_pascal = snake_to_pascal(&spec.main_table);
    let join_pascal = snake_to_pascal(&spec.join_table);
    let join_prefix = format!("{}_", spec.join_alias);
    let dialect = spec.dialect.unwrap_or(SqlDialect::MySql);

    if spec.relation == "json-collection" {
        let mut out = format!(
            "<resultMap id=\"{main_pascal}With{join_pascal}JsonMap\" type=\"{package_name}.vo.{main_pascal}VO\">\n"
        );
        if let Some(mt) = main_tbl {
            for c in &mt.columns {
                let tag = if c.is_pk { "id" } else { "result" };
                out.push_str(&format!(
                    "    <{tag} column=\"{}\" property=\"{}\"/>\n",
                    c.name,
                    snake_to_camel(&c.name)
                ));
            }
        }
        let json_col = format!("{}_json", spec.property_name);
        out.push_str(&format!(
            "    <result column=\"{json_col}\" property=\"{}\" typeHandler=\"com.baomidou.mybatisplus.extension.handlers.JacksonTypeHandler\"/>\n",
            spec.property_name
        ));
        out.push_str("</resultMap>\n\n");

        let main_cols = main_tbl
            .map(|t| {
                t.columns
                    .iter()
                    .map(|c| format!("{}.{}", spec.main_alias, c.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| format!("{}.*", spec.main_alias));

        let dummy_join = DdlTable {
            name: spec.join_table.clone(),
            schema: None,
            source_id: None,
            catalog: None,
            dialect,
            comment: String::new(),
            source: "inferred".into(),
            path: None,
            columns: vec![DdlColumn {
                name: "id".into(),
                sql_type: "BIGINT".into(),
                length: None,
                scale: None,
                nullable: false,
                is_pk: true,
                auto_increment: true,
                default_value: None,
                comment: String::new(),
                java_type: "Long".into(),
                java_field: "id".into(),
            }],
            primary_keys: vec!["id".into()],
            foreign_keys: Vec::new(),
        };
        let jt_ref = join_tbl.unwrap_or(&dummy_join);
        let obj_expr = format_json_object_expr(jt_ref, Some(&spec.join_alias), dialect);
        let subquery = match dialect {
            SqlDialect::PostgreSql => format!(
                "(SELECT COALESCE(json_agg({obj_expr}), '[]'::json) FROM {} {} WHERE {}.{} = {}.{}) AS {json_col}",
                spec.join_table, spec.join_alias, spec.join_alias, spec.on_right_col, spec.main_alias, spec.on_left_col
            ),
            SqlDialect::SqlServer => {
                let cols_sel = jt_ref
                    .columns
                    .iter()
                    .map(|c| format!("{}.{}", spec.join_alias, c.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "(SELECT {cols_sel} FROM {} {} WHERE {}.{} = {}.{} FOR JSON PATH) AS {json_col}",
                    spec.join_table, spec.join_alias, spec.join_alias, spec.on_right_col, spec.main_alias, spec.on_left_col
                )
            }
            _ => format!(
                "(SELECT JSON_ARRAYAGG({obj_expr}) FROM {} {} WHERE {}.{} = {}.{}) AS {json_col}",
                spec.join_table, spec.join_alias, spec.join_alias, spec.on_right_col, spec.main_alias, spec.on_left_col
            ),
        };
        out.push_str(&format!(
            "<select id=\"select{main_pascal}With{join_pascal}\" resultMap=\"{main_pascal}With{join_pascal}JsonMap\">\n    SELECT {main_cols},\n           {subquery}\n    FROM {} {}\n</select>\n",
            spec.main_table, spec.main_alias
        ));
        return out;
    }

    let mut out = format!(
        "<resultMap id=\"{main_pascal}With{join_pascal}Map\" type=\"{package_name}.vo.{main_pascal}VO\">\n"
    );
    if let Some(mt) = main_tbl {
        for c in &mt.columns {
            let tag = if c.is_pk { "id" } else { "result" };
            out.push_str(&format!(
                "    <{tag} column=\"{}\" property=\"{}\"/>\n",
                c.name,
                snake_to_camel(&c.name)
            ));
        }
    }
    if spec.relation == "collection" {
        out.push_str(&format!(
            "    <collection property=\"{}\" ofType=\"{package_name}.entity.{join_pascal}\" columnPrefix=\"{join_prefix}\">\n",
            spec.property_name
        ));
    } else {
        out.push_str(&format!(
            "    <association property=\"{}\" javaType=\"{package_name}.entity.{join_pascal}\" columnPrefix=\"{join_prefix}\">\n",
            spec.property_name
        ));
    }
    if let Some(jt) = join_tbl {
        for c in &jt.columns {
            let tag = if c.is_pk { "id" } else { "result" };
            out.push_str(&format!(
                "        <{tag} column=\"{}\" property=\"{}\"/>\n",
                c.name,
                snake_to_camel(&c.name)
            ));
        }
    } else {
        out.push_str("        <id column=\"id\" property=\"id\"/>\n");
    }
    out.push_str(if spec.relation == "collection" {
        "    </collection>\n</resultMap>\n\n"
    } else {
        "    </association>\n</resultMap>\n\n"
    });

    let main_cols = main_tbl
        .map(|t| {
            t.columns
                .iter()
                .map(|c| format!("{}.{}", spec.main_alias, c.name))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| format!("{}.*", spec.main_alias));
    let join_cols = join_tbl
        .map(|t| {
            t.columns
                .iter()
                .map(|c| format!("{}.{} AS {join_prefix}{}", spec.join_alias, c.name, c.name))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|| format!("{}.id AS {join_prefix}id", spec.join_alias));

    out.push_str(&format!(
        "<select id=\"select{main_pascal}With{join_pascal}\" resultMap=\"{main_pascal}With{join_pascal}Map\">\n    SELECT {main_cols},\n           {join_cols}\n    FROM {} {}\n    {} {} {} ON {}.{} = {}.{}\n</select>\n",
        spec.main_table,
        spec.main_alias,
        spec.join_type,
        spec.join_table,
        spec.join_alias,
        spec.main_alias,
        spec.on_left_col,
        spec.join_alias,
        spec.on_right_col,
    ));
    out
}

/// Generates a standalone Pure-MyBatis JUnit 5 TestCase (no Spring context required!) or Spring `@MybatisTest`.
pub fn generate_mapper_testcase(
    mapper: &MapperInterface,
    method: Option<&MapperMethod>,
    pure_mybatis: bool,
) -> String {
    let target_method = method.or_else(|| mapper.methods.first());
    let cls_name = format!("{}Test", mapper.simple_name);
    let mname = target_method.map(|m| m.name.as_str()).unwrap_or("selectById");
    let args = target_method
        .map(|m| {
            m.params
                .iter()
                .map(|p| sample_java_literal(&p.java_type))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();

    if pure_mybatis {
        return format!(
            "package {pkg};\n\nimport org.apache.ibatis.io.Resources;\nimport org.apache.ibatis.session.SqlSession;\nimport org.apache.ibatis.session.SqlSessionFactory;\nimport org.apache.ibatis.session.SqlSessionFactoryBuilder;\nimport org.junit.jupiter.api.BeforeAll;\nimport org.junit.jupiter.api.Test;\nimport java.io.InputStream;\n\nclass {cls_name} {{\n\n    private static SqlSessionFactory sqlSessionFactory;\n\n    @BeforeAll\n    static void init() throws Exception {{\n        try (InputStream is = Resources.getResourceAsStream(\"mybatisTestConfiguration.xml\")) {{\n            sqlSessionFactory = new SqlSessionFactoryBuilder().build(is);\n        }}\n    }}\n\n    @Test\n    void test_{mname}() {{\n        try (SqlSession session = sqlSessionFactory.openSession()) {{\n            {mapper_name} mapper = session.getMapper({mapper_name}.class);\n            Object result = mapper.{mname}({args});\n            System.out.println(result);\n        }}\n    }}\n}}\n",
            pkg = mapper.package,
            mapper_name = mapper.simple_name,
        );
    }

    format!(
        "package {pkg};\n\nimport org.junit.jupiter.api.Test;\nimport org.mybatis.spring.boot.test.autoconfigure.MybatisTest;\nimport org.springframework.beans.factory.annotation.Autowired;\nimport org.springframework.boot.test.autoconfigure.jdbc.AutoConfigureTestDatabase;\n\n@MybatisTest\n@AutoConfigureTestDatabase(replace = AutoConfigureTestDatabase.Replace.NONE)\nclass {cls_name} {{\n\n    @Autowired\n    private {mapper_name} mapper;\n\n    @Test\n    void test_{mname}() {{\n        Object result = mapper.{mname}({args});\n        System.out.println(result);\n    }}\n}}\n",
        pkg = mapper.package,
        mapper_name = mapper.simple_name,
    )
}

fn sample_java_literal(java_type: &str) -> String {
    match simple_name(java_type) {
        "Long" | "long" => "1L".into(),
        "Integer" | "int" | "Short" | "short" => "1".into(),
        "Boolean" | "boolean" => "true".into(),
        "BigDecimal" => "new java.math.BigDecimal(\"10.00\")".into(),
        "String" => "\"test\"".into(),
        t if t.starts_with("List") || t.starts_with("Collection") => "java.util.Collections.emptyList()".into(),
        other => format!("new {other}()"),
    }
}

/// Generates realistic mock INSERT statements from a DDL table schema.
pub fn generate_mock_inserts(table: &DdlTable, row_count: usize, dialect: SqlDialect) -> String {
    let count = row_count.clamp(1, 100);
    let cols: Vec<String> = table
        .columns
        .iter()
        .filter(|c| !c.auto_increment)
        .map(|c| dialect.quote_ident(&c.name))
        .collect();
    if cols.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    let quoted_tbl = dialect.quote_ident(&table.name);
    for row in 1..=count {
        let vals: Vec<String> = table
            .columns
            .iter()
            .filter(|c| !c.auto_increment)
            .map(|c| mock_sql_val(&c.name, &c.java_type, row))
            .collect();
        out.push_str(&format!(
            "INSERT INTO {quoted_tbl} ({}) VALUES ({});\n",
            cols.join(", "),
            vals.join(", ")
        ));
    }
    out
}

fn mock_sql_val(col_name: &str, java_type: &str, row: usize) -> String {
    let lower = col_name.to_ascii_lowercase();
    match java_type {
        "Long" | "Integer" => format!("{row}"),
        "Boolean" => {
            if row % 2 == 0 {
                "1".into()
            } else {
                "0".into()
            }
        }
        "BigDecimal" | "Double" | "Float" => format!("{row}9.95"),
        "LocalDate" => format!("'2026-12-{:02}'", ((row - 1) % 28) + 1),
        "LocalDateTime" => format!("'2026-12-{:02} 10:00:00'", ((row - 1) % 28) + 1),
        _ => {
            if lower.contains("email") {
                format!("'user{row}@example.com'")
            } else if lower.contains("phone") || lower.contains("mobile") {
                format!("'1380000{:04}'", row)
            } else if lower.contains("status") {
                if row % 2 == 0 { "'ACTIVE'".into() } else { "'PENDING'".into() }
            } else {
                format!("'{col_name}_{row}'")
            }
        }
    }
}

/// Renders a Mustache-like template supporting `{{var}}`, `{{#each tableColumns}}...{{/each}}`, and `{{#if ...}}...{{/if}}`.
pub fn render_template(template: &str, ctx: &Value) -> String {
    let mut out = expand_each_blocks(template, ctx);
    if let Value::Object(map) = ctx {
        for (k, v) in map {
            let needle = format!("{{{{{k}}}}}");
            let val_str = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            out = out.replace(&needle, &val_str);
        }
    }
    out
}

fn expand_each_blocks(template: &str, ctx: &Value) -> String {
    let mut out = template.to_owned();
    while let Some(start) = out.find("{{#each ") {
        let Some(open_end) = out[start..].find("}}") else {
            break;
        };
        let key = out[start + 8..start + open_end].trim().to_owned();
        let inner_start = start + open_end + 2;
        let Some(close_rel) = out[inner_start..].find("{{/each}}") else {
            break;
        };
        let inner = out[inner_start..inner_start + close_rel].to_owned();
        let full_end = inner_start + close_rel + "{{/each}}".len();

        let mut rendered = String::new();
        if let Some(Value::Array(items)) = ctx.get(&key) {
            for item in items {
                let mut part = inner.clone();
                if let Value::Object(obj) = item {
                    for (ik, iv) in obj {
                        let s = match iv {
                            Value::String(st) => st.clone(),
                            Value::Null => String::new(),
                            other => other.to_string(),
                        };
                        part = part.replace(&format!("{{{{{ik}}}}}"), &s);
                    }
                }
                rendered.push_str(&part);
            }
        }
        out.replace_range(start..full_end, &rendered);
    }
    out
}

/// Generates or incrementally merges a shared `mybatisTestConfiguration.xml` across multiple Mappers.
pub fn generate_or_merge_shared_test_config(
    existing_xml: Option<&str>,
    mapper_fqn: &str,
    xml_resource: Option<&str>,
    cfg: &MyBatisConfig,
) -> String {
    let mapper_entry = if let Some(res) = xml_resource
        && !res.trim().is_empty()
    {
        format!("        <mapper resource=\"{}\"/>", res.trim())
    } else {
        format!("        <mapper class=\"{mapper_fqn}\"/>")
    };

    if let Some(old) = existing_xml
        && !old.trim().is_empty()
        && let Some(close_pos) = old.rfind("</mappers>")
    {
        let already_present = xml_resource
            .filter(|r| !r.trim().is_empty())
            .is_some_and(|r| old.contains(r.trim()))
            || old.contains(mapper_fqn);
        if already_present {
            return old.to_owned();
        }
        let mut updated = old.to_owned();
        updated.insert_str(close_pos, &format!("{mapper_entry}\n    "));
        return updated;
    }

    let driver = cfg
        .datasource_driver
        .as_deref()
        .unwrap_or("com.mysql.cj.jdbc.Driver");
    let url = cfg
        .datasource_url
        .as_deref()
        .unwrap_or("jdbc:mysql://localhost:3306/app?useUnicode=true&characterEncoding=utf8");
    let user = cfg.datasource_user.as_deref().unwrap_or("root");
    let password = cfg.datasource_password.as_deref().unwrap_or("");
    let underscore = cfg.map_underscore_to_camel_case.unwrap_or(true);

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE configuration PUBLIC \"-//mybatis.org//DTD Config 3.0//EN\"\n        \"http://mybatis.org/dtd/mybatis-3-config.dtd\">\n<configuration>\n    <settings>\n        <setting name=\"mapUnderscoreToCamelCase\" value=\"{underscore}\"/>\n    </settings>\n    <environments default=\"test\">\n        <environment id=\"test\">\n            <transactionManager type=\"JDBC\"/>\n            <dataSource type=\"UNPOOLED\">\n                <property name=\"driver\" value=\"{driver}\"/>\n                <property name=\"url\" value=\"{url}\"/>\n                <property name=\"username\" value=\"{user}\"/>\n                <property name=\"password\" value=\"{password}\"/>\n            </dataSource>\n        </environment>\n    </environments>\n    <mappers>\n{mapper_entry}\n    </mappers>\n</configuration>\n"
    )
}

/// Exports a project-grounded AI Skill or Rules file for Codex, Claude Code, or Cursor.
pub fn render_client_ai_skill(
    client: &str,
    model: &mut MyBatisProjectModel,
) -> (String, String) {
    let tables = model.all_tables();
    let mappers = model.all_mappers();
    let frameworks = if model.detected_frameworks.is_empty() {
        "MyBatis".to_owned()
    } else {
        model.detected_frameworks.join(", ")
    };

    let mut table_summary = String::new();
    for t in tables.iter().take(20) {
        let cols = t
            .columns
            .iter()
            .map(|c| format!("{}: {}", c.name, c.java_type))
            .collect::<Vec<_>>()
            .join(", ");
        table_summary.push_str(&format!("- `{}` ({cols})\n", t.name));
    }
    if table_summary.is_empty() {
        table_summary.push_str("- (No tables indexed yet; run `get_mybatis_context` or paste DDL)\n");
    }

    let mut mapper_summary = String::new();
    for m in mappers.iter().take(20) {
        mapper_summary.push_str(&format!("- `{}` ({} methods)\n", m.fqn, m.methods.len()));
    }
    if mapper_summary.is_empty() {
        mapper_summary.push_str("- (No mappers indexed yet)\n");
    }

    let body = format!(
        "# MyBatisCodeHelperPro Project Skill\n\n## Project Stack\n- Frameworks: {frameworks}\n- Indexed Mappers: {}\n- Indexed Tables: {}\n\n## Indexed Schemas\n{table_summary}\n## Indexed Mappers\n{mapper_summary}\n## Preferred OpenIDEA MCP Workflow\n1. Query `get_mybatis_context` instead of reading every Java/XML file manually.\n2. Validate edits with `validate_mybatis_mapper` and test `<if>`/`<where>`/`<foreach>` SQL via `run_mybatis_sql`.\n3. Generate CRUD, method-name SQL, Java->DDL, SQL->ResultMap, and tests via `generate_mybatis_code`.\n4. Convert `Preparing:` / `Parameters:` logs via `convert_mybatis_log`.\n",
        mappers.len(),
        tables.len()
    );

    match client.trim().to_ascii_lowercase().as_str() {
        "claude" => (
            ".claude/skills/mybatis-code-helper/SKILL.md".into(),
            format!("---\nname: mybatis-code-helper\ndescription: Project-specific MyBatis / MyBatis-Plus / MyBatis-Flex schema and MCP guidelines\n---\n\n{body}"),
        ),
        "cursor" => (
            ".cursor/rules/mybatis-code-helper.mdc".into(),
            format!("---\ndescription: MyBatisCodeHelperPro project schema & MCP rules\nglobs: \"**/*.java,**/*.kt,**/*.xml\"\n---\n\n{body}"),
        ),
        _ => (
            ".agents/skills/mybatis-code-helper/SKILL.md".into(),
            format!("---\nname: mybatis-code-helper\ndescription: Project-specific MyBatis / MyBatis-Plus / MyBatis-Flex schema and MCP guidelines\n---\n\n{body}"),
        ),
    }
}

/// Generates CRUD artifacts across multiple tables in one batch.
pub fn generate_batch_crud(tables: &[DdlTable], cfg: &CrudGenConfig) -> Vec<GeneratedArtifact> {
    let mut all = Vec::new();
    for tbl in tables {
        all.extend(generate_crud(tbl, cfg));
    }
    all
}

/// Exports database schema documentation as clean Markdown tables for one or more tables.
pub fn export_tables_markdown(tables: &[DdlTable]) -> String {
    let mut out = String::from("# Database Schema Reference\n\n");
    for tbl in tables {
        if tbl.comment.is_empty() {
            out.push_str(&format!("## `{}`\n\n", tbl.name));
        } else {
            out.push_str(&format!("## `{}` — {}\n\n", tbl.name, tbl.comment));
        }
        out.push_str("| Column | Type | Nullable | Key | AutoInc | Java Field | Comment |\n");
        out.push_str("| :--- | :--- | :---: | :---: | :---: | :--- | :--- |\n");
        for c in &tbl.columns {
            let field = if c.java_field.is_empty() {
                snake_to_camel(&c.name)
            } else {
                c.java_field.clone()
            };
            let ty = if let Some(len) = c.length {
                if let Some(sc) = c.scale {
                    format!("{}({len},{sc})", c.sql_type)
                } else {
                    format!("{}({len})", c.sql_type)
                }
            } else {
                c.sql_type.clone()
            };
            let nullable = if c.nullable { "YES" } else { "NO" };
            let pk = if c.is_pk { "PK" } else { "" };
            let ai = if c.auto_increment { "YES" } else { "" };
            let cmt = c.comment.replace('|', "\\|").replace('\n', " ");
            out.push_str(&format!(
                "| `{}` | `{ty}` | {nullable} | {pk} | {ai} | `{}` ({}) | {cmt} |\n",
                c.name, field, c.java_type
            ));
        }
        out.push('\n');
    }
    out
}

/// Diffs two SQL DDL schema scripts (`old_ddl` -> `new_ddl`) and returns a migration SQL script
/// with `CREATE TABLE`, `ALTER TABLE ADD/MODIFY COLUMN`, and commented `DROP TABLE` / `DROP COLUMN` hints.
pub fn diff_ddl_schemas(old_ddl: &str, new_ddl: &str, dialect: SqlDialect) -> String {
    let old_tables = crate::parser_ddl::parse_ddl_tables(old_ddl, None, "old");
    let new_tables = crate::parser_ddl::parse_ddl_tables(new_ddl, None, "new");
    let q = |n: &str| dialect.quote_ident(n);
    let mut parts = Vec::new();

    for new_tbl in &new_tables {
        let Some(old_tbl) = old_tables
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(&new_tbl.name))
        else {
            parts.push(export_tables_ddl(std::slice::from_ref(new_tbl), dialect).trim_end().to_owned());
            continue;
        };

        for new_col in &new_tbl.columns {
            let new_sql_ty = render_ddl_col_type(new_col, dialect);
            let null_clause = if new_col.nullable && !new_col.is_pk {
                "NULL"
            } else {
                "NOT NULL"
            };
            if let Some(old_col) = old_tbl
                .columns
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(&new_col.name))
            {
                let old_sql_ty = render_ddl_col_type(old_col, dialect);
                if !old_sql_ty.eq_ignore_ascii_case(&new_sql_ty) || old_col.nullable != new_col.nullable {
                    match dialect {
                        SqlDialect::PostgreSql => {
                            parts.push(format!(
                                "ALTER TABLE {} ALTER COLUMN {} TYPE {new_sql_ty};",
                                q(&new_tbl.name),
                                q(&new_col.name)
                            ));
                            let set_or_drop = if new_col.nullable { "DROP NOT NULL" } else { "SET NOT NULL" };
                            parts.push(format!(
                                "ALTER TABLE {} ALTER COLUMN {} {set_or_drop};",
                                q(&new_tbl.name),
                                q(&new_col.name)
                            ));
                        }
                        SqlDialect::SqlServer => parts.push(format!(
                            "ALTER TABLE {} ALTER COLUMN {} {new_sql_ty} {null_clause};",
                            q(&new_tbl.name),
                            q(&new_col.name)
                        )),
                        _ => parts.push(format!(
                            "ALTER TABLE {} MODIFY COLUMN {} {new_sql_ty} {null_clause};",
                            q(&new_tbl.name),
                            q(&new_col.name)
                        )),
                    }
                }
            } else {
                parts.push(format!(
                    "ALTER TABLE {} ADD COLUMN {} {new_sql_ty} {null_clause};",
                    q(&new_tbl.name),
                    q(&new_col.name)
                ));
            }
        }

        for old_col in &old_tbl.columns {
            if !new_tbl
                .columns
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(&old_col.name))
            {
                parts.push(format!(
                    "-- Destructive: ALTER TABLE {} DROP COLUMN {};",
                    q(&new_tbl.name),
                    q(&old_col.name)
                ));
            }
        }
    }

    for old_tbl in &old_tables {
        if !new_tables
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(&old_tbl.name))
        {
            parts.push(format!("-- Destructive: DROP TABLE {};", q(&old_tbl.name)));
        }
    }

    if parts.is_empty() {
        "-- Schemas are identical; no migration needed.\n".to_owned()
    } else {
        format!("{}\n", parts.join("\n"))
    }
}

fn render_ddl_col_type(c: &DdlColumn, dialect: SqlDialect) -> String {
    if !c.sql_type.trim().is_empty() {
        if let Some(len) = c.length {
            if let Some(sc) = c.scale {
                format!("{}({len},{sc})", c.sql_type)
            } else {
                format!("{}({len})", c.sql_type)
            }
        } else {
            c.sql_type.clone()
        }
    } else {
        java_type_to_sql(&c.java_type, dialect)
    }
}

/// Exports consolidated `CREATE TABLE` DDL scripts across multiple tables in the selected dialect.
pub fn export_tables_ddl(tables: &[DdlTable], dialect: SqlDialect) -> String {
    let mut out = String::new();
    for tbl in tables {
        let q = |n: &str| match dialect {
            SqlDialect::MySql => format!("`{n}`"),
            SqlDialect::SqlServer => format!("[{n}]"),
            _ => format!("\"{n}\""),
        };
        out.push_str(&format!("CREATE TABLE {} (\n", q(&tbl.name)));
        let mut pks = Vec::new();
        let mut defs = Vec::new();
        for c in &tbl.columns {
            if c.is_pk {
                pks.push(q(&c.name));
            }
            let sql_ty = if !c.sql_type.trim().is_empty() {
                if let Some(len) = c.length {
                    if let Some(sc) = c.scale {
                        format!("{}({len}, {sc})", c.sql_type)
                    } else {
                        format!("{}({len})", c.sql_type)
                    }
                } else {
                    c.sql_type.clone()
                }
            } else {
                java_type_to_sql(&c.java_type, dialect)
            };
            let mut def = format!("    {} {sql_ty}", q(&c.name));
            if !c.nullable || c.is_pk {
                def.push_str(" NOT NULL");
            }
            if c.auto_increment && dialect == SqlDialect::MySql {
                def.push_str(" AUTO_INCREMENT");
            }
            if dialect == SqlDialect::MySql && !c.comment.is_empty() {
                def.push_str(&format!(" COMMENT '{}'", c.comment.replace('\'', "''")));
            }
            defs.push(def);
        }
        if !pks.is_empty() {
            defs.push(format!("    PRIMARY KEY ({})", pks.join(", ")));
        }
        out.push_str(&defs.join(",\n"));
        out.push('\n');
        if dialect == SqlDialect::MySql && !tbl.comment.is_empty() {
            out.push_str(&format!(") ENGINE=InnoDB COMMENT='{}';\n\n", tbl.comment.replace('\'', "''")));
        } else {
            out.push_str(");\n\n");
        }
    }
    out
}

/// Generates a standard MyBatis Generator `generatorConfig.xml` for the given tables.
pub fn generate_mbg_config_xml(
    tables: &[DdlTable],
    cfg: &CrudGenConfig,
    mb_cfg: &crate::model::MyBatisConfig,
) -> String {
    let driver = mb_cfg
        .datasource_driver
        .as_deref()
        .unwrap_or("com.mysql.cj.jdbc.Driver");
    let url = mb_cfg
        .datasource_url
        .as_deref()
        .unwrap_or("jdbc:mysql://localhost:3306/app?useUnicode=true&characterEncoding=utf8");
    let user = mb_cfg.datasource_user.as_deref().unwrap_or("root");
    let password = mb_cfg.datasource_password.as_deref().unwrap_or("");
    let target_lang = match cfg.dialect {
        SqlDialect::MySql => "MyBatis3",
        _ => "MyBatis3DynamicSql",
    };

    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE generatorConfiguration PUBLIC \"-//mybatis.org//DTD MyBatis Generator Configuration 1.0//EN\"\n        \"http://mybatis.org/dtd/mybatis-generator-config_1_0.dtd\">\n");
    out.push_str("<generatorConfiguration>\n");
    out.push_str(&format!(
        "    <context id=\"OpenIDEAContext\" targetRuntime=\"{target_lang}\">\n"
    ));
    out.push_str("        <commentGenerator>\n            <property name=\"suppressDate\" value=\"true\"/>\n        </commentGenerator>\n");
    out.push_str(&format!(
        "        <jdbcConnection driverClass=\"{driver}\" connectionURL=\"{url}\" userId=\"{user}\" password=\"{password}\"/>\n"
    ));
    out.push_str(&format!(
        "        <javaModelGenerator targetPackage=\"{}.entity\" targetProject=\"src/main/java\"/>\n",
        cfg.package_name
    ));
    out.push_str("        <sqlMapGenerator targetPackage=\"mapper\" targetProject=\"src/main/resources\"/>\n");
    out.push_str(&format!(
        "        <javaClientGenerator type=\"XMLMAPPER\" targetPackage=\"{}.mapper\" targetProject=\"src/main/java\"/>\n",
        cfg.package_name
    ));
    for tbl in tables {
        let domain = snake_to_pascal(&tbl.name);
        let pk_col = tbl.columns.iter().find(|c| c.is_pk && c.auto_increment);
        if let Some(pk) = pk_col {
            out.push_str(&format!(
                "        <table tableName=\"{}\" domainObjectName=\"{domain}\">\n            <generatedKey column=\"{}\" sqlStatement=\"JDBC\"/>\n        </table>\n",
                tbl.name, pk.name
            ));
        } else {
            out.push_str(&format!(
                "        <table tableName=\"{}\" domainObjectName=\"{domain}\"/>\n",
                tbl.name
            ));
        }
    }
    out.push_str("    </context>\n</generatorConfiguration>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser_ddl::parse_ddl_tables;

    #[test]
    fn generates_crud_and_merges_incrementally() {
        let ddl = "CREATE TABLE sys_user (id BIGINT PRIMARY KEY AUTO_INCREMENT, user_name VARCHAR(64) NOT NULL, email VARCHAR(128));";
        let tbl = &parse_ddl_tables(ddl, None, "test")[0];
        let artifacts = generate_crud(tbl, &CrudGenConfig::default());
        assert_eq!(artifacts.len(), 5);
        let xml = artifacts.iter().find(|a| a.kind == "xml").unwrap();
        assert!(xml.content.contains("BaseResultMap"));

        let existing = format!("{}\n<!-- custom -->", xml.content.replace("email", "old_col"));
        let merged = merge_incremental_xml(&existing, &xml.content);
        assert!(merged.contains("<!-- custom -->"));
        assert!(merged.contains("column=\"email\""));
    }
}
