//! Transport differences that a single real music server cannot exercise.
use super::*;
use crate::{direct::media::Input, secret::Key};
use axum::{
    Json, Router,
    http::{StatusCode, Uri, header},
    routing::get,
};
use serde_json::json;

async fn fixture(app: Router) -> (Library, tokio::task::JoinHandle<()>) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/library/", socket.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let mut lib = Library::new(&base, Key::from_value("fixture key")).unwrap();
    lib.protocol = Protocol::Music;
    (lib, task)
}
const OPAQUE: &str = "disc/1?+&:a";
async fn album(uri: Uri) -> Json<Value> {
    let url = reqwest::Url::parse(&format!("http://localhost{uri}")).unwrap();
    let args: std::collections::BTreeMap<_, _> = url.query_pairs().collect();
    let result = if args.get("id").is_some_and(|id| id == OPAQUE) && args.get("apiKey").is_some_and(|k| k == "fixture key") {
        json!({"status":"ok","album":{"id":OPAQUE,"name":"Name","song":[{"id":"s","title":"One"}]}})
    } else if args.get("id").is_some_and(|id| id == "incomplete") {
        json!({"status":"ok","album":{"id":"incomplete","name":"Name","songCount":2,"song":[{"id":"s","title":"One"}]}})
    } else {
        json!({"status":"failed","error":{"code":70,"message":"private detail"}})
    };
    Json(json!({"subsonic-response":result}))
}
#[tokio::test]
async fn get_only_server_keeps_opaque_ids_unknown_durations_and_private_error_text() {
    let app = Router::new().route("/library/rest/getAlbum.view", get(album));
    let (lib, task) = fixture(app).await;
    let selection = lib.selection(&format!("album:{OPAQUE}")).await.unwrap();
    assert_eq!(selection.songs.len(), 1);
    assert!(selection.art.is_none() && selection.item.details.seconds.is_none());
    assert!(matches!(lib.selection("album:incomplete").await, Err(Error::Invalid(_))));
    assert!(matches!(lib.selection("album:absent").await,Err(Error::NotFound(message)) if !message.contains("private detail")));
    task.abort();
}
#[tokio::test]
async fn media_input_rejects_text_ignored_seeks_and_redirects() {
    let app = Router::new()
        .route(
            "/library/rest/stream.view",
            get(|uri: Uri| async move {
                let query = uri.query().unwrap_or_default();
                if query.contains("id=text") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/xml")], "upstream error");
                }
                if query.contains("id=redirect") {
                    return (StatusCode::FOUND, [(header::LOCATION, "/outside")], "");
                }
                (StatusCode::OK, [(header::CONTENT_TYPE, "audio/flac")], "raw")
            }),
        )
        .route("/outside", get(|| async { ([(header::CONTENT_TYPE, "audio/flac")], "other") }));
    let (lib, task) = fixture(app).await;
    let client = lib.client.clone();
    let input = Input::new(lib, vec!["text".into(), "redirect".into(), "ordinary".into()]).await.unwrap();
    for index in [0, 1] {
        assert_eq!(client.get(format!("{}{index}", input.base)).send().await.unwrap().status(), StatusCode::BAD_GATEWAY);
    }
    let url = format!("{}2", input.base);
    assert_eq!(client.get(&url).send().await.unwrap().status(), StatusCode::OK);
    let response = client.get(url).header(header::RANGE, "bytes=32-").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    task.abort();
}
