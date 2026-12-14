export function isZhLocale(locale: string): boolean {
  return locale.toLowerCase().startsWith("zh");
}

export const STRINGS = {
  en: {
    title: "MyBatisCodeHelperPro",
    refresh: "Refresh",
    openInTab: "Open in Tab",
    tabs: {
      mappers: "Mappers",
      codegen: "CodeGen",
      sqllog: "SQL Log",
      dynamicsql: "Dynamic SQL",
      aimcp: "AI & MCP",
      templates: "Templates",
    },
  },
  zh: {
    title: "MyBatisCodeHelperPro",
    refresh: "刷新索引",
    openInTab: "在标签页中打开",
    tabs: {
      mappers: "Mapper 导航",
      codegen: "代码生成",
      sqllog: "SQL 日志",
      dynamicsql: "动态 SQL",
      aimcp: "AI 与 MCP",
      templates: "模板管理",
    },
  },
};

export function getStrings(locale: string) {
  return isZhLocale(locale) ? STRINGS.zh : STRINGS.en;
}
