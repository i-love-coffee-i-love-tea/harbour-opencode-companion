//! JSON payload helpers shared by the protocol client and QML bridge.

/// Build a `{id, data}` payload without turning nested JSON text into a string.
/// Malformed worker data is represented as an error object for the QML page.
pub fn nested_payload(id_key: &str, id: &str, data: &str) -> serde_json::Value {
    let data: serde_json::Value =
        serde_json::from_str(data).unwrap_or_else(|_| serde_json::json!({"error": data}));
    let mut object = serde_json::Map::new();
    object.insert(
        id_key.to_string(),
        serde_json::Value::String(id.to_string()),
    );
    object.insert("data".to_string(), data);
    serde_json::Value::Object(object)
}

#[cfg(test)]
mod tests {
    use super::nested_payload;

    #[test]
    fn nested_payload_preserves_array_and_object_json() {
        let array = nested_payload("session", "ses_1", r#"[{"file":"a.rs"}]"#);
        assert_eq!(array["session"], "ses_1");
        assert!(array["data"].is_array());
        assert_eq!(array["data"][0]["file"], "a.rs");

        let object = nested_payload("project", "proj_1", r#"{"error":"denied"}"#);
        assert_eq!(object["project"], "proj_1");
        assert_eq!(object["data"]["error"], "denied");
    }

    #[test]
    fn nested_payload_reports_malformed_json_as_error() {
        let value = nested_payload("session", "ses_1", "not json");
        assert_eq!(value["data"]["error"], "not json");
    }
}
