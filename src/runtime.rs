use crate::model::MyBatisConfig;
use openidea_plugin::{HttpRequest, NotificationLevel, PluginDataSource, Project, host};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedSqlEntry {
    pub id: u64,
    pub timestamp_ms: u64,
    pub thread: String,
    pub preparing: String,
    pub parameters: String,
    pub executable_sql: String,
    pub total_rows: Option<u64>,
    pub port: u16,
}

pub fn parse_port_range(raw: &str) -> (u16, u16) {
    let trimmed = raw.trim();
    if let Some((a, b)) = trimmed.split_once('-')
        && let (Ok(start), Ok(end)) = (a.trim().parse::<u16>(), b.trim().parse::<u16>())
        && start >= 1024
        && start <= end
    {
        return (start, end);
    }
    if let Ok(single) = trimmed.parse::<u16>()
        && single >= 1024
    {
        return (single, single);
    }
    (47491, 47498)
}

pub fn poll_agent_sql_logs(port_range_str: &str) -> Vec<CapturedSqlEntry> {
    let (start, end) = parse_port_range(port_range_str);
    let mut entries = Vec::new();
    for port in start..=end {
        let url = format!("http://127.0.0.1:{port}/sql-logs");
        let Ok(resp) = host::fetch(&HttpRequest::get(&url)) else {
            continue;
        };
        if resp.status != 200 {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(&resp.text())
            && let Some(arr) = val.get("entries").and_then(|v| v.as_array())
        {
            for item in arr {
                entries.push(CapturedSqlEntry {
                    id: item["id"].as_u64().unwrap_or(0),
                    timestamp_ms: item["timestampMs"].as_u64().unwrap_or(0),
                    thread: item["thread"].as_str().unwrap_or("").to_owned(),
                    preparing: item["preparing"].as_str().unwrap_or("").to_owned(),
                    parameters: item["parameters"].as_str().unwrap_or("").to_owned(),
                    executable_sql: item["executableSql"].as_str().unwrap_or("").to_owned(),
                    total_rows: item["totalRows"].as_u64(),
                    port,
                });
            }
        }
    }
    entries
}

pub fn clear_agent_sql_logs(port_range_str: &str) -> usize {
    let (start, end) = parse_port_range(port_range_str);
    let mut cleared_ports = 0usize;
    for port in start..=end {
        let url = format!("http://127.0.0.1:{port}/sql-logs/clear");
        let req = HttpRequest::post(&url, Vec::new()).header("X-OpenIDEA-MyBatis", "1");
        if let Ok(resp) = host::fetch(&req)
            && resp.status == 200
        {
            cleared_ports += 1;
        }
    }
    cleared_ports
}

pub fn sync_datasource_to_openidea(project: &Project, cfg: &MyBatisConfig) -> Result<String, openidea_plugin::Error> {
    let url = cfg
        .datasource_url
        .as_deref()
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| {
            openidea_plugin::Error::Invalid(
                "No spring.datasource.url found in application.yml/.properties".into(),
            )
        })?;
    let (driver, host_opt, port_opt, db_opt) = parse_jdbc_url(url);
    let ds_id = "mybatis-primary";
    let ds = PluginDataSource {
        id: ds_id.into(),
        name: "MyBatis Datasource".into(),
        driver: driver.into(),
        host: host_opt,
        port: port_opt,
        database: db_opt,
        user: cfg.datasource_user.clone(),
        url: None,
        options: Vec::new(),
    };
    project.upsert_data_source(&ds)?;
    if let Some(pw) = &cfg.datasource_password
        && !pw.is_empty()
    {
        let _ = project.set_data_source_credential(ds_id, pw);
    }
    project.connect_data_source(ds_id)?;
    host::notify(
        NotificationLevel::Info,
        "MyBatisCodeHelperPro",
        "Synced datasource to OpenIDEA Database tool window.",
    );
    Ok(ds_id.into())
}

fn parse_jdbc_url(url: &str) -> (&'static str, Option<String>, Option<u16>, Option<String>) {
    let lower = url.to_ascii_lowercase();
    let driver = if lower.contains(":postgresql:") {
        "postgres"
    } else if lower.contains(":sqlite:") {
        "sqlite"
    } else if lower.contains(":sqlserver:") {
        "sqlServer"
    } else if lower.contains(":oracle:") {
        "oracle"
    } else if lower.contains(":clickhouse:") {
        "clickhouse"
    } else {
        "mysql"
    };

    if driver == "sqlite" {
        let db = url.strip_prefix("jdbc:sqlite:").unwrap_or(url).to_owned();
        return (driver, None, None, Some(db));
    }

    if let Some(idx) = url.find("://") {
        let rest = &url[idx + 3..];
        let (authority, path_part) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = if let Some((h, p)) = authority.split_once(':') {
            (h.to_owned(), p.parse::<u16>().ok())
        } else {
            (authority.to_owned(), None)
        };
        let db = path_part.split('?').next().unwrap_or("").trim();
        return (
            driver,
            Some(host),
            port,
            if db.is_empty() { None } else { Some(db.to_owned()) },
        );
    }
    (driver, None, None, None)
}
