# MyBatisCodeHelperPro for OpenIDEA (`ruyimg.mybatis-pro`)

Full-featured **MyBatisCodeHelperPro** port for OpenIDEA (`v0.7.0`, `engines.openidea = "^1.23"`), built in **pure Rust (`wasm32-wasip2`)** for navigation, dynamic method-name SQL generation, OGNL/XML/QueryWrapper intelligence, CRUD & schema code generation, SQL log restoration, optional Java 8 runtime SQL capture, MCP tools, and AI Skills.

## Features

1. **Navigation, Find Usages, CodeLens & Rename**
   - Bidirectional Java/Kotlin Mapper ↔ XML statement navigation, `type_definition` (`resultType`/`parameterType`/`ofType`/`javaType`/`resultMap type` → Entity), CodeLens actions, and gutter arrows.
   - `<include refid>` ↔ `<sql id>`, `resultMap` ↔ `<resultMap id>`, `#{param}` ↔ `@Param`, and `<result property>` ↔ Entity field cross-file Rename & Find Usages.
2. **Method-Name-to-SQL Engine (`completion_list` + `.sql` Postfix + Caller Completion)**
   - Dynamic JPA-style method-name auto-completion (`findByUsernameAndAgeGreaterThanOrderByCreatedAtDesc`, `insertOrUpdateSelective`, `updateBatchSelective`, composite PKs, `findPageBy` / `findPageHelperBy`) as you type, plus `findByXxx.sql` postfix expansion and Service/Controller caller-site `userMapper.findBy...` completion.
   - `QueryWrapper` / `UpdateWrapper` string-column completion & validation.
3. **XML, OGNL & Entity Intelligence (`MB001`–`MB021`)**
   - Completion for `#{}` / `${}` parameters (including indexed `#{list[0].prop}`, `#{map['k'].field}`, TypeAlias, TypeHandler, `keyProperty`), OGNL expressions inside `<if test>`/`<when>`, `<resultMap>`, `<sql>` fragments, SQL table columns, and Spring `application*.yml`/`.properties` MyBatis keys.
   - Embedded SQL injections inside XML statements and `@Select/@Insert/@Update/@Delete`.
   - 21 static inspections (`MB001`–`MB021`) + quick fixes (including missing `<foreach>` attrs, raw `WHERE` conversion, missing `<select>` result attrs, `QueryWrapper` columns, annotation ↔ XML migration, batch `@Param`, extract/inline `<sql>`, expand `SELECT *`).
4. **Pure-Rust MyBatis XML & SQL Formatter**
   - Full-file & selection formatting with `Full` / `IndentOnly` / `None` modes, preserving CDATA, CJK comments, leading commas, and `--` / `/* */` SQL comments.
5. **Full Code Generation Suite & Schema Diff**
   - **CRUD Generator**: MyBatis, MyBatis-Plus, MyBatis-Flex, TkMapper, Java & Kotlin; Swagger 2 / OpenAPI 3; custom field annotations; incremental Entity & XML merge; batch multi-table generation.
   - **Entity → DDL & DDL-vs-DDL Schema Diff**: `CREATE TABLE`, Entity diff `ALTER TABLE`, and DDL-to-DDL migration SQL across MySQL, PostgreSQL, Oracle, SQL Server, SQLite, H2.
   - **SQL → ResultMap / Entity / Mapper** & **Multi-Table JOIN / JSON Aggregation Builder**.
   - **TestCase & Mock Data**: Pure-MyBatis (`SqlSessionFactoryBuilder`) or `@MybatisTest` unit tests + shared `mybatisTestConfiguration.xml` + realistic mock `INSERT` rows.
6. **SQL Log → Executable SQL & Console Highlighting**
   - Parses MyBatis / MyBatis-Plus / Druid / P6Spy logs (`Preparing:` + `Parameters:`) with `ignoredLogTables` filtering, highlights console output, and includes an optional pure-Java 8 loopback SQL capture agent (`agent-src/` -> `agent/openidea-mybatis-agent.jar`).
7. **Dynamic SQL Evaluator, MCP Tools & AI Skill**
   - Evaluates `<if>`, `<choose>`, `<where>`, `<set>`, `<trim>`, `<foreach>`, `<bind>`, `<include>`, indexed/nested expressions, and OGNL against JSON parameters.
   - Exposes 5 MCP tools (`get_mybatis_context`, `validate_mybatis_mapper`, `run_mybatis_sql`, `generate_mybatis_code`, `convert_mybatis_log`) plus `skills/mybatis-pro/SKILL.md` and Codex / Claude Code / Cursor skill export.

## Capabilities & Permissions

| Capability | Kind | Purpose |
| :--- | :--- | :--- |
| `java.agent` | Optional (High risk) | Attaches the optional open-source pure-Java 8 agent built from `agent-src/` (`agent/openidea-mybatis-agent.jar`) to capture runtime MyBatis SQL logs over loopback without altering project logging configuration. |
| `project.write` | Optional (High risk) | Writes generated Entity, Mapper, XML, Service, Controller, TestCase, DDL, or exported AI Skill files only when explicitly triggered by the user. |
| `net:127.0.0.1`, `net:localhost` | Optional | Connects strictly to the local loopback HTTP server started by the optional SQL capture agent on ports `47491-47498`. No external network traffic is sent. |
| `database.sources` | Optional | Syncs detected `spring.datasource.*` settings into OpenIDEA's Database tool window on user demand. |
| `database.schema` | Optional | Discovers connected data sources, schemas, and table/column/foreign-key metadata for completion, inspections, and code generation. |
| `database.query` | Optional (High risk) | Executes evaluated dynamic MyBatis SQL or restored log SQL against an already connected project data source when explicitly triggered by the user. |
| `run.output` | Optional | Streams Run/Debug console output live to automatically capture and restore MyBatis Preparing/Parameters SQL logs. |
| `code.semantics` | Optional | Queries language server type definitions, hover signatures, and external JAR symbols (`jdt://`) to enrich MyBatis entity resolution, hover, and completion docs. |
| `agents` | Optional | Starts an OpenIDEA agent task prefilled with a rendered MyBatis prompt or schema context when you click **Send to Agent**. |
| `clipboard`, `clipboard.read` | Required / Optional | Copies generated SQL/DDL/code to clipboard and reads copied SQL logs when requested. |
| `project.read`, `editor.read`, `editor.write`, `storage`, `events`, `build.read` | Required / Optional | Indexes Java/Kotlin/XML/SQL/Spring files, provides completions/inspections/quick fixes, persists custom templates/pasted DDL, and detects MyBatis libraries from Maven/Gradle. |

## Build & Verify

```bash
bash agent-src/build.sh
cd web-src && pnpm install && pnpm test && pnpm build && cd ..
cargo test --lib
cargo build --release --target wasm32-wasip2
mkdir -p dist && cp target/wasm32-wasip2/release/openidea_mybatis_pro.wasm dist/plugin.wasm
openidea-plugin check .
openidea-plugin pack . --key <publisher.key> --publisher ruyimg
```
