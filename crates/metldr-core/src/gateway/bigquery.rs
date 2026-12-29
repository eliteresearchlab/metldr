//! Read-only BigQuery plans. The caller previews the plan and obtains approval before execution.
use serde::de::{Deserializer, IgnoredAny, SeqAccess, Visitor};
use std::fmt;

pub const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const ROWS: usize = 100;
const FIELDS: usize = 32;

pub enum Select<'a> {
    Fields(&'a [&'a str]),
    Count,
    GroupCount(&'a str),
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryBody<'a> {
    dry_run: bool,
    max_results: usize,
    maximum_bytes_billed: Decimal,
    query: &'a str,
    use_legacy_sql: bool,
}

// BigQuery expects int64 values as decimal strings.
struct Decimal(u64);

impl serde::Serialize for Decimal {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

pub struct Plan {
    source: String,
    url: String,
    sql: String,
    columns: Vec<String>,
    count: bool,
    limit: u64,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Selection {
    Fields(Vec<String>),
    Count,
    GroupCount(String),
}

impl Selection {
    pub fn plan(&self, source: &str, limit: &str) -> Result<Plan, Error> {
        if !limit.bytes().all(|b| b.is_ascii_digit()) { return Err(Error::Limit); }
        let names: Vec<&str>;
        let select = match self {
            Self::Fields(fields) => {
                names = fields.iter().map(String::as_str).collect();
                Select::Fields(&names)
            }
            Self::Count => Select::Count,
            Self::GroupCount(name) => Select::GroupCount(name),
        };
        Plan::new(source, select, limit.parse().map_err(|_| Error::Limit)?)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Results {
    pub source: String,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Source, Fields, Limit, TooLarge, Invalid, Failed, Incomplete, OverBudget,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Source => "Enter a valid project.dataset.table.",
            Self::Fields => "Select 1 to 32 distinct column names.",
            Self::Limit => "Enter a positive byte limit within the signed 64-bit range.",
            Self::TooLarge => "The response is too large. Select fewer or smaller fields.",
            Self::Invalid => "BigQuery returned an invalid response.",
            Self::Failed => "BigQuery reported a query error.",
            Self::Incomplete => "The query is still running. Do not retry automatically.",
            Self::OverBudget => "The estimate exceeds the byte limit.",
        })
    }
}

fn identifier(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.as_bytes()[0].is_ascii_digit()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl Plan {
    pub fn new(source: &str, select: Select<'_>, maximum_bytes_billed: u64) -> Result<Self, Error> {
        if !(1..=i64::MAX as u64).contains(&maximum_bytes_billed) { return Err(Error::Limit); }
        let mut parts = source.split('.');
        let (Some(project), Some(dataset), Some(table), None) = (parts.next(), parts.next(), parts.next(), parts.next())
            else { return Err(Error::Source) };
        if !(6..=30).contains(&project.len()) || !project.as_bytes()[0].is_ascii_lowercase()
            || project.ends_with('-') || !project.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || !identifier(dataset, 1024) || !identifier(table, 1024) {
            return Err(Error::Source);
        }
        let (fields, count, group): (&[&str], _, _) = match &select {
            Select::Fields(names) if (1..=FIELDS).contains(&names.len()) => (names, false, false),
            Select::Fields(_) => return Err(Error::Fields),
            Select::Count => (&[], true, false),
            Select::GroupCount(name) => (std::slice::from_ref(name), true, true),
        };
        let mut columns = Vec::<String>::with_capacity(fields.len() + usize::from(count));
        let mut sql = String::from("SELECT ");
        for &field in fields {
            if !identifier(field, 300) || columns.iter().any(|c| c.eq_ignore_ascii_case(field)) {
                return Err(Error::Fields);
            }
            if !columns.is_empty() { sql.push_str(", "); }
            sql.push('`');
            sql.push_str(field);
            sql.push('`');
            columns.push(field.to_owned());
        }
        if count {
            if group { sql.push_str(", "); }
            let alias = if group && fields[0].eq_ignore_ascii_case("row_count") { "_row_count" } else { "row_count" };
            sql.push_str("COUNT(*) AS ");
            sql.push_str(alias);
            columns.push(alias.into());
        }
        // Ask for one extra result in the job, never in the returned page.
        sql.push_str(" FROM `");
        sql.push_str(source);
        sql.push('`');
        if group { sql.push_str(" GROUP BY 1"); }
        sql.push_str(&format!(" LIMIT {}", ROWS + 1));
        let url = format!("https://bigquery.googleapis.com/bigquery/v2/projects/{project}/queries");
        Ok(Self { source: source.into(), url, sql, columns, count, limit: maximum_bytes_billed })
    }

    pub fn source(&self) -> &str { &self.source }
    pub fn sql(&self) -> &str { &self.sql }
    pub fn url(&self) -> &str { &self.url }
    pub fn maximum_bytes_billed(&self) -> u64 { self.limit }

    pub fn dry_run(&self) -> QueryBody<'_> { self.body(true) }
    pub fn request(&self) -> QueryBody<'_> { self.body(false) }

    fn body(&self, dry_run: bool) -> QueryBody<'_> {
        QueryBody {
            dry_run,
            max_results: ROWS,
            maximum_bytes_billed: Decimal(self.limit),
            query: &self.sql,
            use_legacy_sql: false,
        }
    }

    pub fn estimate(&self, bytes: &[u8]) -> Result<u64, Error> {
        let reply = self.parse(bytes)?;
        let estimate = decimal(reply.total_bytes_processed.as_deref())?;
        if estimate > self.limit { return Err(Error::OverBudget); }
        Ok(estimate)
    }

    fn parse(&self, bytes: &[u8]) -> Result<Reply, Error> {
        if bytes.len() > MAX_RESPONSE_BYTES { return Err(Error::TooLarge); }
        let reply: Reply = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if reply.error.is_some() || !reply.errors.is_empty() { return Err(Error::Failed); }
        if let Some(job) = &reply.job_reference
            && self.source.split('.').next() != Some(job.project_id.as_str()) {
            return Err(Error::Invalid);
        }
        if reply.job_complete == Some(false) { return Err(Error::Incomplete); }
        if let Some(schema) = &reply.schema {
            if schema.fields.len() != self.columns.len() || schema.fields.iter().zip(&self.columns).any(|(f, name)| {
                !f.name.eq_ignore_ascii_case(name)
                    || matches!(f.r#type.as_deref(), Some("RECORD" | "STRUCT" | "ARRAY"))
                    || f.mode.as_deref() == Some("REPEATED")
            }) { return Err(Error::Invalid); }
        }
        Ok(reply)
    }

    pub fn results(&self, bytes: &[u8]) -> Result<Results, Error> {
        let reply = self.parse(bytes)?;
        let total = decimal(reply.total_rows.as_deref())?;
        let fields = reply.schema.ok_or(Error::Invalid)?.fields;
        if reply.job_complete != Some(true) || total < reply.rows.len() as u64 || (total > 0 && reply.rows.is_empty()) {
            return Err(Error::Invalid);
        }
        let truncated = total > reply.rows.len() as u64 || reply.page_token.is_some_and(|s| !s.is_empty());
        if self.count && fields.len() == 1 && (total != 1 || truncated) { return Err(Error::Invalid); }
        let mut rows = Vec::with_capacity(reply.rows.len());
        for row in reply.rows {
            if row.f.len() != fields.len() { return Err(Error::Invalid); }
            if self.count {
                let n = decimal(row.f.last().and_then(|cell| cell.v.as_deref()))?;
                if n > i64::MAX as u64 || (fields.len() == 2 && n == 0) { return Err(Error::Invalid); }
            }
            rows.push(row.f.into_iter().map(|cell| cell.v).collect());
        }
        Ok(Results { source: self.source.clone(), columns: self.columns.clone(), rows, truncated })
    }
}

fn decimal(value: Option<&str>) -> Result<u64, Error> {
    let text = value.ok_or(Error::Invalid)?;
    if !text.bytes().all(|b| b.is_ascii_digit()) { return Err(Error::Invalid); }
    text.parse().map_err(|_| Error::Invalid)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    job_complete: Option<bool>,
    job_reference: Option<Job>,
    total_bytes_processed: Option<String>,
    total_rows: Option<String>,
    page_token: Option<String>,
    schema: Option<Schema>,
    #[serde(default, deserialize_with = "read_rows")]
    rows: Vec<Row>,
    error: Option<IgnoredAny>,
    #[serde(default)]
    errors: Vec<IgnoredAny>,
}

#[derive(serde::Deserialize)]
struct Job { #[serde(rename = "projectId")] project_id: String }
#[derive(serde::Deserialize)]
struct Schema { fields: Vec<Field> }
#[derive(serde::Deserialize)]
struct Field {
    name: String,
    mode: Option<String>,
    r#type: Option<String>,
}
#[derive(serde::Deserialize)]
struct Row { f: Vec<Cell> }
#[derive(serde::Deserialize)]
struct Cell {
    // A present null is a SQL NULL. An absent value is a malformed cell.
    #[serde(deserialize_with = "Option::deserialize")]
    v: Option<String>,
}

fn read_rows<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Row>, D::Error> {
    struct Page;
    impl<'de> Visitor<'de> for Page {
        type Value = Vec<Row>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("a query page") }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut rows = Vec::new();
            while rows.len() < ROWS {
                let Some(row) = seq.next_element()? else { return Ok(rows) };
                rows.push(row);
            }
            if seq.next_element::<IgnoredAny>()?.is_some() {
                return Err(serde::de::Error::custom("too many rows"));
            }
            Ok(rows)
        }
    }
    d.deserialize_seq(Page)
}
