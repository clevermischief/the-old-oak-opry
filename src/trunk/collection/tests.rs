use super::*;
#[test]
fn catalog_item_ids_belong_to_their_source_and_survive_reimport() {
    let mut state = State::blank();
    let loan = AudioLoan {
        title: "Amber, by A. Reed".into(),
        checkout: "first".into(),
        recording: "780".into(),
        due: "Due tomorrow".into(),
        library: "North".into(),
        detail_path: None,
        cover: None,
    };
    let copy = AudioLoan { checkout: "second".into(), library: "South".into(), ..loan.clone() };
    let loans = [loan, copy];
    let first = discover(&state, ROOT, "https://catalog.example", &loans, Stamp(10)).unwrap();
    assert_eq!(first.len(), 1);
    let original = first[0].def.key.clone();
    state.add_books(first);
    assert!(discover(&state, ROOT, "https://catalog.example", &loans, Stamp(20)).unwrap().is_empty());
    let second = discover(&state, ROOT, "https://another.example", &loans, Stamp(20)).unwrap();
    assert_eq!(second.len(), 1);
    assert!(!second[0].def.key.matches(original.reveal()));
    assert_eq!(state.keys.len(), 1);
}

#[test]
fn a_length_from_the_player_is_kept_over_the_librarys_rounded_one() {
    let rounded = || BookDetails { seconds: Some(18_000), approximate: true, ..Default::default() };
    let mut details = rounded();
    details.update(BookDetails { seconds: Some(17_464), ..Default::default() });
    assert_eq!((details.seconds, details.approximate), (Some(17_464), false));
    // Reading the library's page again must not put "about five hours" back.
    details.update(rounded());
    assert_eq!((details.seconds, details.approximate), (Some(17_464), false));
    // A first rounded length is still better than none, and a newer rounded one replaces it.
    let mut empty = BookDetails::default();
    empty.update(rounded());
    empty.update(BookDetails { seconds: Some(21_600), approximate: true, ..Default::default() });
    assert_eq!((empty.seconds, empty.approximate), (Some(21_600), true));
}

#[test]
fn the_players_clock_gives_a_book_its_exact_length_and_saves_it_once() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let details = BookDetails { seconds: Some(18_000), approximate: true, ..Default::default() };
    let edition = Edition {
        files_page: None,
        no_files: None,
        music: None,
        page_check: None,
        chapters: Vec::new(),
        site: "https://catalog.example".into(),
        item: "780".into(),
        last_copy: None,
        details,
    };
    let book = Some(Book { editions: vec![edition] });
    let branch =
        store::Branch { id: "b1".into(), root_id: ROOT.into(), label: "Amber".into(), key: Key::from_value("k"), created_at: Stamp(1), speaker: None, book };
    let state = store::State {
        version: 2,
        api_key: Key::from_value("a"),
        roots_key: Key::from_value("r"),
        remote_key: Key::from_value("m"),
        branches: vec![branch],
        ..Default::default()
    };
    let saves = Arc::new(AtomicUsize::new(0));
    let count = saves.clone();
    let trunk = Trunk::new(crate::trunk::Options {
        state,
        save: Box::new(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }),
        encoder: Arc::new(|_| Err(std::io::Error::other("no encoder in this test"))),
        decoder: crate::encode::no_decoder(),
        timings: Default::default(),
        public_url: String::new(),
        clock: Arc::new(crate::trunk::SystemClock),
        activity_days: 0,
        browser_streams: 4,
    });
    trunk.note_length("b1", 17_464).unwrap();
    trunk.note_length("b1", 17_464).unwrap(); // already known: nothing is written
    trunk.note_length("b1", 0).unwrap(); // a clock that has not started says nothing
    trunk.note_length("gone", 60).unwrap();
    let st = lock(&trunk.inner.state);
    let kept = &st.branches["b1"].def.book.as_ref().unwrap().editions[0].details;
    assert_eq!((kept.seconds, kept.approximate, saves.load(Ordering::Relaxed)), (Some(17_464), false, 1));
}
