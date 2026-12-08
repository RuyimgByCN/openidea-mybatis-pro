---
name: mybatis-pro
description: Work accurately with MyBatis and MyBatis-Plus mappers, dynamic XML SQL, entities, DDL schemas, and SQL logs using OpenIDEA's MyBatisCodeHelperPro tools.
---

# MyBatisCodeHelperPro Workflow

When working in a Java or Kotlin project that uses MyBatis, MyBatis-Plus, MyBatis-Flex, or TkMapper, follow this grounded workflow so you never guess column names, parameter bindings, or dynamic SQL branches:

1. **Read Real Project Context First**
   - Call `ruyimg_mybatis_pro__get_mybatis_context` before editing a Mapper interface, XML mapper, or entity class.
   - Inspect exact table columns, `@TableField`/`@TableId` mappings, `<resultMap>` entries, `<sql>` fragments, and method parameter signatures.

2. **Evaluate Dynamic SQL Instead of Guessing**
   - When modifying `<if>`, `<choose>`, `<where>`, `<set>`, `<trim>`, `<foreach>`, or `<bind>` tags, call `ruyimg_mybatis_pro__run_mybatis_sql` with realistic sample JSON parameters to verify the rendered SQL and catch dangling `AND`/`OR`/commas or OGNL single-character pitfalls (`'1'` vs `'1'.toString()`).

3. **Generate Boilerplate Deterministically**
   - Use `ruyimg_mybatis_pro__generate_mybatis_code` for CRUD layers, JPA-style method-name SQL (`findByStatusAndCreatedAtBetween`), Java Entity → `CREATE TABLE` DDL, SQL → `<resultMap>`/Entity, Mapper unit test cases, or mock `INSERT` data.

4. **Validate Every Change**
   - After editing a Java/Kotlin Mapper or XML file, always call `ruyimg_mybatis_pro__validate_mybatis_mapper` to confirm zero missing XML statements, zero unresolved `#{}`/`${}` parameters, no unsafe `${}` interpolation, and valid `resultMap` properties.

5. **Restore Console SQL Logs**
   - When debugging runtime SQL failures from logs containing `==> Preparing:` and `==> Parameters:`, call `ruyimg_mybatis_pro__convert_mybatis_log` to reconstruct formatted executable SQL.

6. **Verify or Run Evaluated SQL on a Connected Data Source**
   - When the user wants to test a MyBatis XML statement, dynamic SQL snippet, or restored log SQL against a connected database, call `ruyimg_mybatis_pro__execute_mybatis_sql` (`sourceId` optional when only one data source is connected; use `namespace`/`statementId` + `params`, `xmlSnippet` + `params`, or direct `sql`).
