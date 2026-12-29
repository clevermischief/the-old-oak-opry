//! How an answer is checked against a contract's worked example.

use serde_json::Value;

/// Every field of every object in a list, as one object.
pub fn merged(list: &Value) -> Value {
    let mut all = serde_json::Map::new();
    for object in list.as_array().unwrap() {
        for (key, value) in object.as_object().unwrap() {
            all.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }
    Value::Object(all)
}

/// Fails unless `ours` uses only fields the contract's example has, each holding the same kind of value.
pub fn fits(model: &Value, ours: &Value, at: &str) {
    match (model, ours) {
        (Value::Object(model), Value::Object(ours)) => {
            for (key, value) in ours {
                let model = model.get(key).unwrap_or_else(|| panic!("{at}.{key} is not in the contract's example"));
                fits(model, value, &format!("{at}.{key}"));
            }
        }
        (Value::Array(model), Value::Array(ours)) => {
            for (i, value) in ours.iter().enumerate() {
                fits(model.first().unwrap_or_else(|| panic!("{at} has no model")), value, &format!("{at}[{i}]"));
            }
        }
        (Value::Null, _) | (_, Value::Null) => {}
        (model, ours) => assert_eq!(std::mem::discriminant(model), std::mem::discriminant(ours), "{at} is not the contract's kind of value: {ours}"),
    }
}

pub fn has(object: &Value, fields: &[&str], at: &str) {
    for field in fields {
        assert!(object.get(field).is_some(), "{at} lacks {field}, which the contract always gives: {object}");
    }
}
