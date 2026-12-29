//! One parent-requested pass over the household's configured catalog pages.
use super::{Door, Gesture, forward, sessions::SessionQuery};
use crate::{
    api::{Body, Problem},
    auth::Principal,
    auth::scope::{can_see_branch, require_manage_browser, require_see_browser},
    store::{AudioLoan, BookDetails, CatalogPage, CatalogRoutes, LoanCatalog},
    trunk::Error,
};

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::header::CACHE_CONTROL,
    response::IntoResponse,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Serialize, Deserialize)]
pub(crate) struct CardScope {
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(default)]
    pub libraries: Vec<crate::store::CatalogLibrary>,
    pub library: String,
    pub total: usize,
    #[serde(default)]
    pub art: Option<String>,
}

pub(super) fn routes() -> Router<Door> {
    Router::new()
        .route("/api/library/loans", get(saved).post(sync))
        .route("/api/library/check", get(check))
        .route("/api/library/reading", get(async |State(door): State<Door>| ([(CACHE_CONTROL, "no-store")], Json(door.filling.progress()))))
        .route("/api/collection/{id}/player", get(player).post(control))
        .route("/api/collection/{id}/contents", get(contents).post(read_contents))
        .route("/api/collection/{id}/chapter", post(chapter))
        .route("/api/collection/{id}/track", post(track))
        .route("/api/collection/{id}/music-control", post(music_control))
        .route("/api/collection/{id}/seek", post(seek))
        .route("/api/collection/{id}/speed", post(speed))
        .route("/api/collection/{id}/details", post(details))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackPick {
    number: usize,
    item: String,
}

fn require_branch_access(principal: &Principal, door: &Door, id: &str) -> Result<(), Problem> {
    if can_see_branch(principal, &door.trunk, id) {
        Ok(())
    } else {
        Err(Problem::new(axum::http::StatusCode::FORBIDDEN, "That title belongs to another household group."))
    }
}

async fn music_control(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(control): Body<super::MusicControl>,
) -> Result<impl IntoResponse, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let door = door.for_title(&id)?;
    let _lock = door.navigation.write().await;
    let (title, addresses) = door.trunk.player_addresses(&id)?;
    let [address] = addresses.as_slice() else {
        return Err(Error::Cannot("Start listening to this selection first.".into()).into());
    };
    if !door.trunk.book_in_use(&door.root) || door.trunk.music_tracks(&id).is_none() {
        return Err(Error::Cannot("Start listening to this selection first.".into()).into());
    }
    let action = Gesture::MusicControl { address: address.clone(), title, control };
    let report = forward(&door.socket, &action).await.map_err(|_| Error::Cannot("The player could not confirm the control change.".into()))?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(report)))
}
async fn track(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(pick): Body<TrackPick>,
) -> Result<axum::http::StatusCode, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let door = door.for_title(&id)?;
    let _lock = door.navigation.write().await;
    let (title, addresses) = door.trunk.player_addresses(&id)?;
    let [address] = addresses.as_slice() else {
        return Err(Error::Cannot("Start listening to this selection first.".into()).into());
    };
    let tracks = door.trunk.music_tracks(&id).unwrap_or_default();
    if !door.trunk.book_in_use(&door.root)
        || pick.number.checked_sub(1).and_then(|n| tracks.get(n)).is_none_or(|track| !track.playable || track.item != pick.item)
    {
        return Err(Error::Cannot("Choose a playable track in the current list while listening.".into()).into());
    }
    let action = Gesture::ChooseTrack { address: address.clone(), title, number: pick.number, item: pick.item };
    if forward(&door.socket, &action).await.is_ok_and(|answer| answer["confirmed"] == true) {
        return Ok(axum::http::StatusCode::NO_CONTENT);
    }
    Err(Error::Cannot("The player could not confirm the track change.".into()).into())
}

async fn contents(State(door): State<Door>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<impl IntoResponse, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let chapters = if let Some(tracks) = door.trunk.music_tracks(&id) {
        json!(tracks)
    } else {
        match door.trunk.saved_contents(&id) {
            Some(entries) => json!(entries),
            None => json!(door.trunk.chapters(&id)?),
        }
    };
    Ok(([(CACHE_CONTROL, "no-store")], Json(chapters)))
}

async fn read_contents(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(_): Body<Sync>,
) -> Result<impl IntoResponse, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let door = door.for_title(&id)?;
    if door.trunk.music_tracks(&id).is_none() && door.trunk.saved_contents(&id).is_none() {
        let chapters = super::filling::contents(&door, &id).await?;
        return Ok(([(CACHE_CONTROL, "no-store")], Json(json!(chapters))));
    }
    let _lock = door.navigation.write().await;
    if door.trunk.music_tracks(&id).is_some() {
        let tracks = super::saved_books::read_tracks(&door, &id).await?;
        return Ok(([(CACHE_CONTROL, "no-store")], Json(json!(tracks))));
    }
    let details = refresh_details(&door, &id, true).await?;
    if details.chapter_list.is_empty() {
        return Err(Error::Cannot("The complete chapter list could not be read.".into()).into());
    }
    Ok(([(CACHE_CONTROL, "no-store")], Json(json!(door.trunk.saved_contents(&id).unwrap_or_default()))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChapterPick {
    number: usize,
    label: String,
}

async fn chapter(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(pick): Body<ChapterPick>,
) -> Result<impl IntoResponse, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let door = door.for_title(&id)?;
    let _lock = door.navigation.write().await;
    let (title, addresses) = door.trunk.player_addresses(&id)?;
    let [address] = addresses.as_slice() else { return Err(Error::Cannot("Start listening to this book first.".into()).into()) };
    let chapters = door.trunk.saved_contents(&id).unwrap_or_default();
    if !door.trunk.book_in_use(&door.root) || pick.number.checked_sub(1).and_then(|i| chapters.get(i)).is_none_or(|e| e.label != pick.label) {
        return Err(Error::Cannot("Listen to this title and choose a chapter from its current list.".into()).into());
    }
    let action = Gesture::ChooseChapter { address: address.clone(), title, number: pick.number, label: pick.label };
    let result = forward(&door.socket, &action).await.map_err(|_| Error::Cannot("The player could not confirm the chapter change.".into()))?;
    if result["confirmed"] != true {
        return Err(Error::Cannot("The chapter list or the player changed. Read the chapters again.".into()).into());
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaybackSpeed {
    percent: Option<u16>,
}

async fn speed(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(input): Body<PlaybackSpeed>,
) -> Result<impl IntoResponse, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let door = door.for_title(&id)?;
    let _lock = door.navigation.write().await;
    let (title, addresses) = door.trunk.player_addresses(&id)?;
    let result = forward(&door.socket, &Gesture::BookSpeed { addresses, title, percent: input.percent })
        .await
        .map_err(|_| Error::Cannot("The player could not confirm its playback speed.".into()))?;
    if result["outside"] == true {
        return Err(Error::Invalid("Choose one of the speeds offered by the player.".into()).into());
    }
    let Some(percent) = result["percent"].as_u64().and_then(|n| u16::try_from(n).ok()) else {
        return Err(Error::Cannot("Speed is unavailable for this recording.".into()).into());
    };
    door.trunk.note_title_rate(&id, percent);
    Ok(([(CACHE_CONTROL, "no-store")], Json(result)))
}

async fn seek(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(target): Body<super::SeekTarget>,
) -> Result<impl IntoResponse, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let door = door.for_title(&id)?;
    if matches!(target,super::SeekTarget::Relative(n) if !matches!(n, -30 | 30 | -15 | 15)) {
        return Err(Error::Invalid("Choose a supported jump.".into()).into());
    }
    let lock = door.navigation.clone().write_owned().await;
    let (title, addresses) = door.trunk.player_addresses(&id)?;
    // Keep the browser reserved through verification and rollback even if the phone disconnects.
    let result = tokio::spawn(async move {
        let _lock = lock;
        if door.trunk.saved_contents(&id).is_some() {
            return super::seeking::send(&door.socket, &addresses, &title, target).await;
        }
        if matches!(target, super::SeekTarget::Relative(-15 | 15)) {
            return Err(Error::Invalid("Choose a 30-second jump.".into()));
        }
        super::seeking::perform(&door.socket, (&door.trunk, &id), (&title, &addresses), target, || Ok(())).await
    })
    .await
    .map_err(|_| Error::Cannot("The player was interrupted during the jump.".into()))??;
    Ok(([(CACHE_CONTROL, "no-store")], Json(result)))
}

async fn player(State(door): State<Door>, Extension(principal): Extension<Principal>, Path(id): Path<String>) -> Result<impl IntoResponse, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let door = door.for_title(&id)?;
    let _lock = door.navigation.read().await;
    let (title, addresses) = door.trunk.player_view_addresses(&id)?;
    let mut result = if addresses.is_empty() {
        json!({"matched":false})
    } else {
        forward(&door.socket, &Gesture::InspectBook { addresses, title: title.clone() })
            .await
            .map_err(|_| Error::Cannot("The player could not be read.".into()))?
    };
    if result["matched"] == true {
        // The player's own clock is the one place a book's exact length is given.
        if let Some(seconds) = super::seeking::book_length(&result) {
            let _ = door.trunk.note_length(&id, seconds);
        }
        if let Some((label, seconds)) = chapter_length(&result) {
            let _ = door.trunk.note_chapter_length(&id, label, seconds);
        }
        super::seeking::describe(&mut result, &door.trunk.chapters(&id)?);
    }
    result["id"] = json!(id);
    result["title"] = json!(title);
    Ok(([(CACHE_CONTROL, "no-store")], Json(result)))
}

fn chapter_length(result: &Value) -> Option<(&str, u32)> {
    if result["native"] != true || result["timing"]["scope"] != "media" {
        return None;
    }
    let seconds = u32::try_from(result["timing"]["duration_seconds"].as_u64()?).ok()?;
    Some((result["chapter"].as_str()?, seconds))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transport {
    cmd: super::BookCommand,
}

async fn control(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(transport): Body<Transport>,
) -> Result<axum::http::StatusCode, Problem> {
    require_branch_access(&principal, &door, &id)?;
    let door = door.for_title(&id)?;
    let _lock = door.navigation.write().await;
    let (title, addresses) = door.trunk.player_addresses(&id)?;
    if addresses.is_empty() {
        return Err(Error::Cannot("The title is not ready.".into()).into());
    }
    let reply = forward(&door.socket, &Gesture::ControlBook { addresses, title, cmd: transport.cmd })
        .await
        .map_err(|_| Error::Cannot("The open player did not accept the command.".into()))?;
    if reply["matched"] != true || reply["pending"] == true {
        return Err(Error::Cannot("The player changed or its control is not ready.".into()).into());
    }
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadDetails {
    #[serde(default)]
    open: bool,
}

async fn details(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Body(opts): Body<ReadDetails>,
) -> Result<impl IntoResponse, Problem> {
    let door = door.for_title(&id)?;
    require_manage_browser(&principal, door.trunk.db(), &door.root)?;
    // A phone displaying a book briefly holds a read lock to ask where the player is.
    let _lock =
        tokio::time::timeout(std::time::Duration::from_secs(3), door.navigation.write()).await.map_err(|_| Error::Cannot("The browser is busy.".into()))?;
    let details = refresh_details(&door, &id, opts.open).await?;
    let cover_read = if details.cover.is_some() { "yes" } else { "no" };
    Ok((axum::http::StatusCode::NO_CONTENT, [("opry-cover-read", cover_read)]))
}

pub(super) async fn refresh_details(door: &Door, id: &str, open: bool) -> Result<BookDetails, Error> {
    let token = door.trunk.idle_library_token(&door.root)?;
    let (site, item, title, address) = door.trunk.book_identity(id)?;
    let setup = crate::integrations::SavedBooks::for_site(&site);
    let player = setup.as_ref().filter(|s| s.paged.is_some()).and_then(|s| s.address(&item));
    let saved = setup.is_some();
    let music = saved && item.contains(':');
    let action = Gesture::BookDetails { site, item, title: title.clone() };
    let first = sample(door, &action).await;
    if first.is_none() {
        let Some(address) = address.filter(|_| open) else {
            return Err(Error::Cannot("Open this item's details in the household browser, then try again.".into()));
        };
        forward(&door.socket, &Gesture::CatalogOpen { address }).await.map_err(|_| Error::Cannot("The browser is busy.".into()))?;
    }
    let mut observed = read_details(door, &action, first, saved, music).await;
    if let (Ok(details), Some(player)) = (&mut observed, player.filter(|_| open))
        && !listener_waiting(door)
        && let Ok(entries) = super::saved_books::track_contents(door, player, title).await
    {
        details.chapter_list = entries;
    }
    door.trunk.record_book_read(id, token, observed.as_mut().ok())?;
    observed
}

async fn sample(door: &Door, action: &Gesture) -> Option<BookDetails> {
    let mut reply = forward(&door.socket, action).await.ok()?;
    serde_json::from_value(reply.as_object_mut()?.remove("details")?).ok()
}

pub(super) fn listener_waiting(door: &Door) -> bool {
    door.trunk.book_in_use(&door.root) || door.trunk.idle_library_token(&door.root).is_err()
}

async fn read_details(door: &Door, action: &Gesture, first: Option<BookDetails>, saved: bool, music: bool) -> Result<BookDetails, Error> {
    let mut observed = first.unwrap_or_default();
    // Credits and the cover can paint separately. Read the open document, without reopening it.
    let mut observed_reads = usize::from(observed != BookDetails::default());
    for _ in 0..10 {
        if listener_waiting(door) {
            return Err(Error::Cannot("A listener started; try reading details again later.".into()));
        }
        if (music && observed.cover.is_some())
            || saved
                && (observed_reads >= 2
                    || (!observed.chapter_list.is_empty()
                        && observed.description.is_some()
                        && observed.cover.is_some()
                        && !observed.authors.is_empty()
                        && !observed.narrators.is_empty()))
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
        if let Some(next) = sample(door, action).await {
            let settled = next == observed
                && if saved {
                    !next.chapter_list.is_empty() && next.cover.is_some()
                } else {
                    next.cover.is_some() && next.seconds.is_some() && !next.narrators.is_empty()
                };
            observed_reads += 1;
            observed.update(next);
            if settled {
                break;
            }
        }
    }
    if observed == BookDetails::default() {
        return Err(Error::Cannot("No matching book details were visible. Check the page in View browser.".into()));
    }
    Ok(observed)
}

fn phone(catalog: LoanCatalog) -> Value {
    let books: Vec<_> = catalog.audiobooks.iter().map(|b| json!({"title":b.title, "due":b.due})).collect();
    json!({"checked":catalog.checked,"library":catalog.library,"total":catalog.total,"audiobooks":books,"changes":catalog.changes,"visible_covers":catalog.visible_covers})
}

async fn check(State(door): State<Door>, Extension(principal): Extension<Principal>, session: SessionQuery) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_see_browser(&principal, door.trunk.db(), &door.root)?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(door.trunk.catalog_issue(&door.root))))
}

async fn saved(State(door): State<Door>, Extension(principal): Extension<Principal>, session: SessionQuery) -> Result<impl IntoResponse, Problem> {
    let door = door.for_session(&session)?;
    require_see_browser(&principal, door.trunk.db(), &door.root)?;
    Ok(([(CACHE_CONTROL, "no-store")], Json(door.trunk.loan_catalog(&door.root).map(phone))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sync {}

async fn sync(
    State(door): State<Door>,
    Extension(principal): Extension<Principal>,
    session: SessionQuery,
    Body(_): Body<Sync>,
) -> Result<impl IntoResponse, Problem> {
    let home = door.for_session(&session)?;
    require_manage_browser(&principal, home.trunk.db(), &home.root)?;
    home.filling.give_way().await;
    let setup = home.trunk.library_setup_for(&home.root).ok_or_else(|| Error::NotFound("Install a library integration first.".into()))?;
    let origin = setup.origin()?;
    let routes = setup.catalog.ok_or_else(|| Error::Cannot("Install the updated integration file to sync loans.".into()))?;
    // Someone may be listening in the integration's own tab: the sync then reads in a tab of its own.
    let chore = home.trunk.sync_lane(&home.root)?;
    let door = home.in_lane(chore.lane())?;
    let _navigation = door.navigation.try_write().map_err(|_| Error::Cannot("The browser is busy. Wait a moment and sync again.".into()))?;
    let token = chore.token();
    let card = observe(&door, token, &origin, &routes, None).await?;
    let mut card: CardScope = serde_json::from_value(card).map_err(|_| Error::Cannot("Could not confirm the signed-in cards and their loan counts.".into()))?;
    library_art(&door, &origin, &routes, &mut card).await;
    let books = observe(&door, token, &origin, &routes, Some(&card)).await?;
    let books: Vec<AudioLoan> = serde_json::from_value(books).map_err(|_| Error::Cannot("The loans could not be matched to this card.".into()))?;
    let catalog = door.trunk.save_loans(&door.home, token, card, books)?;
    super::filling::begin(&door, chore);
    Ok(([(CACHE_CONTROL, "no-store")], Json(phone(catalog))))
}

/// Where a cards page draws no logo for a library, the library's own page does. This is
/// decoration: a page that cannot be read, or has not drawn its logo yet, leaves the card as it
/// was. It is looked at on every sync, so a logo that was missed, or has changed, arrives later.
async fn library_art(door: &Door, origin: &str, routes: &CatalogRoutes, card: &mut CardScope) {
    let Some(path) = routes.library_page.as_deref() else { return };
    let mut bare: Vec<String> = card.libraries.iter().filter(|library| library.art.is_none()).map(|library| library.name.clone()).collect();
    if card.libraries.is_empty() && card.art.is_none() {
        bare.push(card.library.clone());
    }
    if bare.is_empty() || forward(&door.socket, &Gesture::CatalogOpen { address: format!("{origin}{path}") }).await.is_err() {
        return;
    }
    let look = Gesture::LibraryArt { origin: origin.into(), path: path.into(), libraries: bare };
    for _ in 0..8 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let Ok(reply) = forward(&door.socket, &look).await else { continue };
        let (Some(name), Some(art)) = (reply["library"].as_str(), reply["art"].as_str()) else { continue };
        match card.libraries.iter_mut().find(|library| library.name == name) {
            Some(library) => library.art = Some(art.to_owned()),
            None => card.art = Some(art.to_owned()),
        }
        return;
    }
}

async fn observe(door: &Door, token: u64, origin: &str, routes: &CatalogRoutes, scope: Option<&CardScope>) -> Result<Value, Error> {
    if door.trunk.idle_library_token(&door.root)? != token {
        return Err(Error::Cannot("The browser reconnected. Sync again.".into()));
    }
    let path = if scope.is_some() { &routes.loans } else { &routes.cards };
    let open = Gesture::CatalogOpen { address: format!("{origin}{path}") };
    let result = forward(&door.socket, &open)
        .await
        .map_err(|_| Error::Cannot("The browser could not open the page. Check the source and retry when it is idle.".into()))?;
    if result["unsupported"] == true {
        return Err(Error::Cannot("Sync needs the display-driven browser.".into()));
    }
    let read = Gesture::CatalogRead {
        origin: origin.into(),
        routes: routes.clone(),
        count: scope.map(|c| c.total),
        libraries: scope.map(|c| c.libraries.iter().map(|l| (l.name.clone(), l.total)).collect()).unwrap_or_default(),
    };
    let mut reply = forward(&door.socket, &read).await.map_err(|_| Error::Cannot("The catalog page was unavailable. Check sign-in and retry.".into()))?;
    if reply["unrecognized"] == true {
        let (page, message) = if scope.is_some() {
            (CatalogPage::Loans, "Could not match every checkout on Loans. Check that the page is unfiltered. Its layout may have changed.")
        } else {
            (CatalogPage::Cards, "Could not read the libraries and loan counts on Cards. Check sign-in. Its layout may have changed.")
        };
        door.trunk.record_catalog_issue(&door.home, token, page)?;
        return Err(Error::Cannot(message.into()));
    }
    reply.as_object_mut().and_then(|o| o.remove("observation")).ok_or_else(|| Error::Cannot("The browser returned an incomplete catalog response.".into()))
}
