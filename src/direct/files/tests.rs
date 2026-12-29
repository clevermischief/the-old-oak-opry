use super::*;
use http_body_util::BodyExt;

/// A file the repository already has, held as if it were a title's original.
fn held() -> (Timeline, Vec<u8>) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("sound/check.pcm");
    let bytes = std::fs::read(&path).unwrap();
    let file = |duration| Original { duration, content_type: "audio/mp4".into(), size: bytes.len() as u64, tag: 7 };
    let marks = vec![Mark { title: "Credits".into(), start: 0.0 }, Mark { title: "One".into(), start: 11.6 }, Mark { title: "Past".into(), start: 99.0 }];
    (Timeline::held(vec![file(20.0), file(30.0)], marks, vec![path.clone(), path]), bytes)
}

async fn body(sent: Sent) -> Vec<u8> {
    sent.body.collect().await.unwrap().to_bytes().to_vec()
}

#[test]
fn a_listing_gives_each_file_where_it_starts_and_the_chapters_across_them() {
    let (timeline, bytes) = held();
    let view = timeline.view();
    let files = view["files"].as_array().unwrap();
    assert_eq!(files.iter().map(|f| (f["id"].as_str().unwrap(), f["start_seconds"].as_f64().unwrap())).collect::<Vec<_>>(), [("f1", 0.0), ("f2", 20.0)]);
    assert_eq!((files[0]["size_bytes"].as_u64(), files[0]["content_type"].as_str()), (Some(bytes.len() as u64), Some("audio/mp4")));
    let chapters: Vec<(&str, f64)> =
        view["chapters"].as_array().unwrap().iter().map(|c| (c["title"].as_str().unwrap(), c["duration_seconds"].as_f64().unwrap())).collect();
    assert_eq!(chapters, [("Credits", 11.6), ("One", 38.4)], "a chapter past the end is left out; the last runs to the end");
    assert_eq!((timeline.file("f2"), timeline.file("f3"), timeline.file("f0"), timeline.file("f01"), timeline.file("x")), (Some(1), None, None, None, None));
}

#[tokio::test]
async fn an_original_is_passed_on_unchanged_whole_or_one_range_of_it() {
    let (timeline, bytes) = held();
    let copies = Copies::default();
    let whole = copies.read("app", &timeline, 0, None).await.unwrap();
    assert_eq!((whole.range, whole.size, whole.etag.as_str()), (None, bytes.len() as u64, "\"0000000000000007\""));
    assert_eq!(body(whole).await, bytes);
    let part = copies.read("app", &timeline, 1, Range::read("bytes=100-70099")).await.unwrap();
    assert_eq!(part.range, Some((100, 70_099)));
    assert_eq!(body(part).await, bytes[100..70_100]);
    let tail = copies.read("app", &timeline, 1, Range::read("bytes=-10")).await.unwrap();
    assert_eq!(body(tail).await, bytes[bytes.len() - 10..]);
    let past = Range::read(&format!("bytes={}-", bytes.len()));
    assert!(matches!(copies.read("app", &timeline, 0, past).await, Err(Refusal::Range(size)) if size == bytes.len() as u64));
    assert!(matches!(copies.read("app", &timeline, 2, None).await, Err(Refusal::NotFound)));
}

#[tokio::test]
async fn a_server_that_ignores_a_range_is_cut_to_it_here() {
    async fn read(from: u64, to: u64) -> Vec<u8> {
        let all = [b"abcd", b"efgh", b"ijkl"].map(|block| Ok::<_, std::io::Error>(Bytes::from_static(block)));
        trimmed(stream::iter(all), 0, (from, to)).map(|block| block.unwrap().to_vec()).concat().await
    }
    assert_eq!(read(2, 5).await, b"cdef");
    assert_eq!(read(4, 7).await, b"efgh");
    assert_eq!(read(0, 11).await, b"abcdefghijkl");
    assert_eq!(read(11, 11).await, b"l");
}
