//! Bounded authoritative consent SELECTs. Bulk key data uses the local replica.
use crate::error::{Error, Result};
use reqwest::{
    Client, Url,
    header::{AUTHORIZATION, HeaderMap, HeaderValue},
};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
const MAX_RESPONSE: usize = 256 * 1024;
fn invalid(message: &str) -> Error {
    Error::Config(format!("Keystone SQL: {message}"))
}
#[derive(Clone)]
pub(crate) struct Reader {
    client: Client,
    endpoint: Url,
}
#[derive(Deserialize)]
struct Pipeline {
    results: Vec<Operation>,
}
#[derive(Deserialize)]
#[serde(tag = "type")]
enum Operation {
    #[serde(rename = "ok")]
    Ok { response: Reply },
    #[serde(rename = "error")]
    Error { error: SqlError },
}
#[derive(Deserialize)]
struct SqlError {
    code: Option<String>,
}
#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "type")]
    kind: String,
    result: Option<QueryResult>,
}
#[derive(Deserialize)]
struct QueryResult {
    rows: Vec<Vec<TextCell>>,
    affected_row_count: u64,
}
#[derive(Deserialize)]
struct TextCell {
    #[serde(rename = "type")]
    kind: String,
    value: String,
}
fn endpoint(base: &str) -> Result<Url> {
    let base = base
        .strip_prefix("libsql://")
        .or_else(|| base.strip_prefix("turso://"))
        .map(|s| format!("https://{s}"))
        .unwrap_or_else(|| base.into());
    let mut url = Url::parse(&base).map_err(|_| invalid("invalid existing database URL"))?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err(invalid(
            "expected HTTPS database origin without embedded credentials",
        ));
    }
    url.set_path("/v2/pipeline");
    Ok(url)
}
impl Reader {
    pub(crate) fn from_env() -> Result<Self> {
        let url = std::env::var("TURSO_DATABASE_URL")
            .map_err(|_| invalid("missing existing TURSO_DATABASE_URL"))?;
        let token = std::env::var("TURSO_AUTH_TOKEN")
            .map_err(|_| invalid("missing existing TURSO_AUTH_TOKEN"))?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| invalid("invalid existing auth header"))?;
        authorization.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, authorization);
        let client = Client::builder()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| invalid("cannot build SQL client"))?;
        Ok(Self {
            client,
            endpoint: endpoint(&url)?,
        })
    }
    #[cfg(test)]
    pub(crate) fn fixture(endpoint: Url, timeout: Duration) -> Self {
        Self {
            client: Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            endpoint,
        }
    }
    // Exactly one fixed, read-only query. This is not a general SQL transport.
    pub(crate) async fn consent(&self) -> Result<Option<(String, String)>> {
        let request = json!({"requests":[{"type":"execute","stmt":{"sql":"SELECT characters_json,revision FROM wow_keystone_consent WHERE singleton=1","args":[],"want_rows":true}},{"type":"close"}]});
        let mut response = self
            .client
            .post(self.endpoint.clone())
            .json(&request)
            .send()
            .await
            .map_err(|e| {
                invalid(if e.is_timeout() {
                    "HTTP read timed out"
                } else {
                    "HTTP transport failed"
                })
            })?;
        if !response.status().is_success() {
            return Err(invalid(&format!(
                "HTTP read returned status {}",
                response.status().as_u16()
            )));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE as u64)
        {
            return Err(invalid("HTTP response exceeds limit"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| invalid("HTTP response read failed"))?
        {
            if bytes.len() + chunk.len() > MAX_RESPONSE {
                return Err(invalid("HTTP response exceeds limit"));
            }
            bytes.extend_from_slice(&chunk);
        }
        parse(&bytes)
    }
}
fn parse(bytes: &[u8]) -> Result<Option<(String, String)>> {
    let parsed: Pipeline =
        serde_json::from_slice(bytes).map_err(|_| invalid("invalid HTTP result schema"))?;
    if parsed.results.len() != 2 {
        return Err(invalid("unexpected SQL pipeline result count"));
    }
    let mut operations = parsed.results.into_iter();
    let result = match operations.next().unwrap() {
        Operation::Ok { response } if response.kind == "execute" => {
            response.result.ok_or_else(|| invalid("missing SQL rows"))?
        }
        Operation::Error { error } => {
            return Err(invalid(
                if error.code.as_deref() == Some("SQL_INPUT_ERROR") {
                    "SQL query rejected"
                } else {
                    "remote SQL operation failed"
                },
            ));
        }
        _ => return Err(invalid("unexpected SQL response type")),
    };
    match operations.next().unwrap() {
        Operation::Ok { response } if response.kind == "close" => {}
        _ => return Err(invalid("remote SQL connection did not close")),
    };
    if result.affected_row_count != 0 || result.rows.len() > 1 {
        return Err(invalid("invalid consent result bounds"));
    }
    let Some(row) = result.rows.into_iter().next() else {
        return Ok(None);
    };
    if row.len() != 2 || row.iter().any(|c| c.kind != "text") {
        return Err(invalid("expected two consent text columns"));
    }
    let mut row = row.into_iter();
    Ok(Some((row.next().unwrap().value, row.next().unwrap().value)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origins_and_result_validation() {
        assert_eq!(
            endpoint("libsql://example.turso.io").unwrap().as_str(),
            "https://example.turso.io/v2/pipeline"
        );
        for origin in [
            "http://example.turso.io",
            "https://user:secret@example.turso.io",
            "https://example.turso.io/?token=secret",
            "https://example.turso.io/other",
        ] {
            assert!(endpoint(origin).is_err());
        }
        let good = json!({"results":[{"type":"ok","response":{"type":"execute","result":{"rows":[[{"type":"text","value":"Example"},{"type":"text","value":"Revision"}]],"affected_row_count":0}}},{"type":"ok","response":{"type":"close"}}]});
        assert_eq!(
            parse(&serde_json::to_vec(&good).unwrap()).unwrap(),
            Some(("Example".into(), "Revision".into()))
        );
        let mut bad = good.clone();
        bad["results"][0]["response"]["result"]["affected_row_count"] = json!(1);
        assert!(parse(&serde_json::to_vec(&bad).unwrap()).is_err());
        bad["results"][0] = json!({"type":"error","error":{"code":"SQL_INPUT_ERROR","message":"SECRET must not appear in log"}});
        let error = parse(&serde_json::to_vec(&bad).unwrap())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("SQL query rejected") && !error.contains("SECRET"));
    }
}
