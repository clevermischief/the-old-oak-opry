//! Copying a title's files and reporting listening: the grants a parent turns on,
//! and which titles say they may be copied, checked against the contracts' own examples. The
//! pieces themselves are checked with a stand-in library server in `copies.rs`.

use super::*;

/// One of the contracts' example files, as this repository's copy has it.
fn pinned(path: &str, sum: u64) -> Value {
    let raw = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
    // The copy this build was written against. A new copy is taken up here on purpose.
    let found = raw.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3));
    assert_eq!(found, sum, "{path} changed: check the door against it, then record its new sum here ({found:#x})");
    serde_json::from_slice(&raw).unwrap()
}

pub fn files_examples() -> Value {
    pinned("contracts/media-catalog/files.examples.json", FILES_PINNED)
}

pub fn report_examples() -> Value {
    pinned("contracts/listening-reports/examples.json", REPORTS_PINNED)
}

const FILES_PINNED: u64 = 0xbe72_324e_3b25_215c;
const REPORTS_PINNED: u64 = 0x439f_6607_d89c_9bbc;

/// Turns one of an app's switches on or off on the private door, as the Settings page does.
pub async fn switch(f: &Fixture, field: &str, on: bool) {
    let app = f.h.trunk.apps().remove(0);
    let raw = f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(json!({"label": app.label, field: on})), StatusCode::OK).await;
    assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap()[field], on);
}

#[tokio::test]
async fn copying_and_reporting_are_grants_of_their_own_that_a_parent_turns_on() {
    let (f, all) = (fixture(), files_examples());
    report_examples();
    let connection = f.app(Method::GET, "/connection", None, StatusCode::OK).await;
    assert_eq!(connection["grants"], json!(["catalog"]));
    fits(&example(&all, "connection-with-files"), &connection, "connection");
    assert!(connection["profiles"].as_array().unwrap().iter().any(|p| p["id"] == "listening-reports"), "{connection}");

    let app = f.h.trunk.apps().remove(0);
    assert!(!app.files && !app.listening, "a new app could copy or report");
    switch(&f, "files", true).await;
    switch(&f, "listening", true).await;
    assert!(f.h.saved().apps[0].files && f.h.saved().apps[0].listening, "the grants were not kept");
    let connection = f.app(Method::GET, "/connection", None, StatusCode::OK).await;
    assert_eq!(connection["grants"], example(&all, "connection-with-files")["grants"]);

    // A change that does not name a grant leaves it as it was; each is turned off by name.
    f.admin(Method::PUT, &format!("/v1/apps/{}", app.id), Some(json!({"label": "Preset manager"})), StatusCode::OK).await;
    assert!(f.h.saved().apps[0].files);
    switch(&f, "files", false).await;
    let connection = f.app(Method::GET, "/connection", None, StatusCode::OK).await;
    assert_eq!(connection["grants"], json!(["catalog", "listening"]));

    // An app can be added with them on.
    let body = json!({"label": "Preset manager two", "files": true, "listening": true});
    let added: Added = serde_json::from_slice(&f.admin(Method::POST, "/v1/apps", Some(body), StatusCode::CREATED).await).unwrap();
    assert!(added.app.files && added.app.listening && !added.app.sessions);
}

#[tokio::test]
async fn a_title_may_be_copied_only_with_the_grant_the_sources_flag_and_an_account_that_may_download() {
    let (f, all) = (fixture(), files_examples());
    let copied = |items: &Value| -> Vec<String> {
        items["items"].as_array().unwrap().iter().filter(|item| item["files"] == true).map(|item| item["id"].as_str().unwrap().to_owned()).collect()
    };
    // Without the grant nothing says so, not even a field set to false.
    let items = f.app(Method::GET, "/items", None, StatusCode::OK).await;
    assert!(items["items"].as_array().unwrap().iter().all(|item| item.get("files").is_none()), "{items}");
    let sources = f.app(Method::GET, "/sources", None, StatusCode::OK).await;
    assert!(sources["sources"].as_array().unwrap().iter().all(|source| source.get("files").is_none()), "{sources}");

    switch(&f, "files", true).await;
    // Alex may download and holds the first book; only Sam, who may not, holds the second.
    // Titles the household browser plays are live sound: never copied.
    let items = f.app(Method::GET, "/items", None, StatusCode::OK).await;
    assert_eq!(copied(&items), ["dbook1"]);
    let detail = f.app(Method::GET, "/items/dbook1", None, StatusCode::OK).await;
    assert_eq!(detail["files"], example(&all, "title-with-files")["files"]);
    assert!(f.app(Method::GET, "/items/dbook2", None, StatusCode::OK).await.get("files").is_none());
    let sources = f.app(Method::GET, "/sources", None, StatusCode::OK).await;
    let flagged: Vec<&str> = sources["sources"].as_array().unwrap().iter().filter(|s| s["files"] == true).map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(flagged, ["audiobookshelf"], "{sources}");
    fits(&example(&all, "source-with-files"), &sources, "sources");
}

#[test]
fn an_app_and_an_account_kept_before_copying_existed_read_as_allowed_nothing() {
    let old_app = json!({"id": "a1", "label": "Preset manager", "key": "k", "created_at": "2026-11-23T12:00:00Z"});
    let app: store::App = serde_json::from_value(old_app).unwrap();
    assert!(!app.files && !app.listening && !app.sessions);
    let old_account = json!({"server": "http://library.test/", "user": "u", "label": "Sam", "key": "k", "items": []});
    let account: Account = serde_json::from_value(old_account).unwrap();
    assert!(!account.downloads);
    // And they are written as they were, so an older build reads the file back.
    assert!(serde_json::to_value(&app).unwrap().get("files").is_none());
    assert!(serde_json::to_value(&account).unwrap().get("downloads").is_none());
}
