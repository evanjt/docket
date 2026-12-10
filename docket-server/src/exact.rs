//! Key columns match by equality on the resource routes.
//!
//! The generated list routes answer a single string in `filter` with a substring match, so one
//! project's slug, being inside another's, returned both projects' rows. An array in `filter` is an
//! exact `IN` list, so the layer here turns the string of each key column into a one-element array
//! before the route reads it.

use axum::extract::Request;
use axum::http::Uri;
use axum::middleware::Next;
use axum::response::Response;
use serde_json::Value;

/// The columns that name a thing and are never searched by a fragment of their value.
const KEY_COLUMNS: &[&str] = &[
    "project",
    "key",
    "id",
    "state",
    "complexity",
    "priority",
    "host",
    "kind",
    "assignee",
    "uid",
];

/// `filter` with each key column's string value made a one-element array. Anything that is not a
/// JSON object is returned as it came.
fn exact_filter(filter: &str) -> String {
    let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(filter) else {
        return filter.to_string();
    };
    for &column in KEY_COLUMNS {
        if let Some(value) = map.get_mut(column)
            && value.is_string()
        {
            *value = Value::Array(vec![value.take()]);
        }
    }
    Value::Object(map).to_string()
}

fn exact_query(query: &str) -> String {
    let Ok(pairs) = serde_urlencoded::from_str::<Vec<(String, String)>>(query) else {
        return query.to_string();
    };
    let pairs: Vec<(String, String)> = pairs
        .into_iter()
        .map(|(name, value)| {
            if name == "filter" {
                (name, exact_filter(&value))
            } else {
                (name, value)
            }
        })
        .collect();
    serde_urlencoded::to_string(pairs).unwrap_or_else(|_| query.to_string())
}

/// Rewrites the request's `filter` so its key columns match exactly.
pub async fn exact_keys(mut request: Request, next: Next) -> Response {
    if let Some(query) = request.uri().query() {
        let path = request.uri().path();
        if let Ok(uri) = format!("{path}?{}", exact_query(query)).parse::<Uri>() {
            *request.uri_mut() = uri;
        }
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_key_strings_become_one_element_arrays() {
        let out = exact_filter(r#"{"project":"a/b","title":"x","num":3,"kind":["opened"]}"#);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["project"], serde_json::json!(["a/b"]));
        assert_eq!(v["title"], "x");
        assert_eq!(v["num"], 3);
        assert_eq!(v["kind"], serde_json::json!(["opened"]));
    }

    #[test]
    fn test_other_query_parts_and_bad_filters_pass_through() {
        assert_eq!(exact_filter("nope"), "nope");
        let q =
            exact_query("sort=%5B%22seq%22%2C%22ASC%22%5D&filter=%7B%22project%22%3A%22a%22%7D");
        assert!(q.contains("sort=%5B%22seq%22%2C%22ASC%22%5D"));
        assert!(q.contains("filter=%7B%22project%22%3A%5B%22a%22%5D%7D"));
    }
}
