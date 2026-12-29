//! One address for each chapter of a book on the household's library server.

use super::*;

#[tokio::test]
async fn chapter_addresses_are_the_books_own_with_the_chapter_after_it_and_are_listed_again() {
    let f = fixture();
    let grant = opry::trunk::apps::Grant::everything();
    let chapters = ["Opening".to_owned(), "The Quarry".to_owned()];
    let sams = f.h.trunk.catalog_part_addresses(&grant, "dbook1", Some("acct1"), &chapters).unwrap();
    let kept = f.h.saved().direct.books["dbook1"].personal["acct1"].reveal().to_owned();
    let urls: Vec<String> = sams.iter().map(|stream| stream.url.clone()).collect();
    assert_eq!(urls, [format!("{PUBLIC_URL}/s/{kept}/chapter-1.mp3"), format!("{PUBLIC_URL}/s/{kept}/chapter-2.mp3")]);
    f.h.trunk.catalog_part_addresses(&grant, "dbook2", None, &chapters[..1]).unwrap();

    let listed = f.app(Method::GET, "/streams", None, StatusCode::OK).await;
    let seen: Vec<(&str, &Value)> = listed["streams"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap(), &s["part"])).collect();
    assert_eq!(
        seen,
        [
            ("btitle1", &Value::Null),
            ("btitle2", &Value::Null),
            ("btitle3", &Value::Null),
            ("dbook2", &Value::Null),
            ("dbook2.part-1", &json!({"number": 1, "title": "Opening"})),
            ("dbook1", &Value::Null),
            ("dbook1.acct1", &Value::Null),
            ("dbook1.acct1.part-1", &json!({"number": 1, "title": "Opening"})),
            ("dbook1.acct1.part-2", &json!({"number": 2, "title": "The Quarry"})),
        ]
    );
    let alexs = listed["streams"].as_array().unwrap().iter().filter(|s| s["listener"]["id"] == "acct2").count();
    assert_eq!(alexs, 0, "a listener who never had chapter addresses has none listed");
}
