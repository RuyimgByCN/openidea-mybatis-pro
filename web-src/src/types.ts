export type TabId = "mappers" | "codegen" | "sqllog" | "dynamicsql" | "aimcp" | "templates";

export interface PositionDto {
  line: number;
  character: number;
}

export interface RangeDto {
  start: PositionDto;
  end: PositionDto;
}

export interface MapperMethodDto {
  name: string;
  line: number;
  returnType: string;
  nameRange: RangeDto;
  params: Array<{ name: string; paramAnnotation?: string | null; javaType: string }>;
}

export interface MapperDto {
  fqn: string;
  simpleName: string;
  path: string;
  language: string;
  framework: string;
  entityType?: string | null;
  line: number;
  nameRange: RangeDto;
  methods: MapperMethodDto[];
}

export interface XmlStatementDto {
  id: string;
  kind: string;
  line: number;
  idRange: RangeDto;
  resultMap?: string | null;
  resultType?: string | null;
  rawBody: string;
}

export interface XmlMapperDto {
  path: string;
  namespace: string;
  statements: XmlStatementDto[];
  resultMaps: Array<{ id: string; typeName: string }>;
  sqlFragments: Array<{ id: string; body: string }>;
}

export interface EntityDto {
  fqn: string;
  simpleName: string;
  path: string;
  tableName: string;
  fields: Array<{ name: string; columnName: string; javaType: string; isPk: boolean }>;
}

export interface DdlTableDto {
  name: string;
  schema?: string | null;
  sourceId?: string | null;
  catalog?: string | null;
  dialect: string;
  comment: string;
  source: string;
  columns: Array<{
    name: string;
    sqlType: string;
    javaType: string;
    javaField: string;
    isPk: boolean;
    nullable: boolean;
    comment: string;
  }>;
}

export interface InspectionItemDto {
  path: string;
  line: number;
  range: RangeDto;
  severity: string;
  code: string;
  message: string;
}

export interface TemplateDto {
  id: string;
  name: string;
  kind: string;
  body: string;
}

export interface ConnectedDataSourceDto {
  sourceId: string;
  name: string;
  driver: string;
  database?: string | null;
}

export interface DatabaseTableSummaryDto {
  name: string;
  kind: string;
  comment?: string | null;
}

export interface QueryResultDto {
  columns: Array<{ name: string; typeName: string }>;
  rows: Array<Array<string | null>>;
  affected?: number | null;
  hasMore: boolean;
  elapsedMs: number;
}

export interface ProjectSnapshot {
  root: string;
  detectedFrameworks: string[];
  connectedSources: ConnectedDataSourceDto[];
  mappers: MapperDto[];
  xmlMappers: XmlMapperDto[];
  entities: EntityDto[];
  tables: DdlTableDto[];
  issues: InspectionItemDto[];
  templates: TemplateDto[];
  aiPrompts: TemplateDto[];
  mcpStdioCommand?: string[] | null;
  defaultFramework: string;
  defaultDialect: string;
}

export interface InitPayload {
  op: string;
  locale?: string;
  pending?: { tab?: string; payload?: Record<string, unknown> } | null;
  snapshot?: ProjectSnapshot;
}

export interface GeneratedArtifactDto {
  kind: string;
  path: string;
  content: string;
}

export interface ParsedSqlLogDto {
  preparing: string;
  rawParameters: string;
  parsedParams: string[];
  executableSql: string;
  formattedSql: string;
  totalRows?: number | null;
}

export const DEMO_SNAPSHOT: ProjectSnapshot = {
  root: "/demo-project",
  detectedFrameworks: ["mybatis-plus"],
  connectedSources: [
    { sourceId: "mysql:demo", name: "Demo MySQL", driver: "mysql", database: "demo_db" },
  ],
  mappers: [
    {
      fqn: "com.example.mapper.SysUserMapper",
      simpleName: "SysUserMapper",
      path: "/demo-project/src/main/java/com/example/mapper/SysUserMapper.java",
      language: "java",
      framework: "mybatis-plus",
      entityType: "com.example.entity.SysUser",
      line: 8,
      nameRange: { start: { line: 8, character: 17 }, end: { line: 8, character: 30 } },
      methods: [
        {
          name: "selectByStatus",
          line: 9,
          returnType: "List<SysUser>",
          nameRange: { start: { line: 9, character: 16 }, end: { line: 9, character: 30 } },
          params: [{ name: "status", paramAnnotation: "status", javaType: "String" }],
        },
      ],
    },
  ],
  xmlMappers: [
    {
      path: "/demo-project/src/main/resources/mapper/SysUserMapper.xml",
      namespace: "com.example.mapper.SysUserMapper",
      statements: [
        {
          id: "selectByStatus",
          kind: "select",
          line: 7,
          idRange: { start: { line: 7, character: 14 }, end: { line: 7, character: 28 } },
          resultMap: "BaseResultMap",
          rawBody: "SELECT * FROM sys_user <where><if test=\"status != null\">AND status = #{status}</if></where>",
        },
      ],
      resultMaps: [{ id: "BaseResultMap", typeName: "com.example.entity.SysUser" }],
      sqlFragments: [{ id: "Base_Column_List", body: "id, user_name, status" }],
    },
  ],
  entities: [
    {
      fqn: "com.example.entity.SysUser",
      simpleName: "SysUser",
      path: "/demo-project/src/main/java/com/example/entity/SysUser.java",
      tableName: "sys_user",
      fields: [
        { name: "id", columnName: "id", javaType: "Long", isPk: true },
        { name: "userName", columnName: "user_name", javaType: "String", isPk: false },
        { name: "status", columnName: "status", javaType: "String", isPk: false },
      ],
    },
  ],
  tables: [
    {
      name: "sys_user",
      dialect: "mysql",
      comment: "System Users",
      source: "demo",
      columns: [
        { name: "id", sqlType: "BIGINT", javaType: "Long", javaField: "id", isPk: true, nullable: false, comment: "ID" },
        { name: "user_name", sqlType: "VARCHAR", javaType: "String", javaField: "userName", isPk: false, nullable: false, comment: "Username" },
        { name: "status", sqlType: "VARCHAR", javaType: "String", javaField: "status", isPk: false, nullable: true, comment: "Status" },
      ],
    },
  ],
  issues: [],
  templates: [],
  aiPrompts: [],
  mcpStdioCommand: null,
  defaultFramework: "mybatis-plus",
  defaultDialect: "mysql",
};
