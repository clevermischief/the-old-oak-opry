//! Opry's own pages: a small installable web app, built into the program.
//!
//! Plain HTML, CSS and JavaScript, with no framework and nothing fetched from anywhere else.

use axum::Router;
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

/// Nothing may load from anywhere but Opry itself, and nothing may frame the pages.
const POLICY: &str =
    "default-src 'self'; img-src 'self' data:; media-src 'self' blob:; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
#[cfg(feature = "webrtc")]
const LINK: &str =
    concat!(include_str!("../browser/rtc/inflate.js"), "\n", include_str!("../browser/rtc/retry.js"), "\n", include_str!("../browser/rtc/link.js"));
#[cfg(not(feature = "webrtc"))]
const LINK: &str = include_str!("../web/browser-link.js");
const MANIFEST: &str = "application/manifest+json";
const SVG: &str = "image/svg+xml";
const PNG: &str = "image/png";

/// Returns the pages. They hold no secret; what they show comes from the calls beside them.
pub fn router() -> Router {
    Router::new()
        .route("/", get(|| async { page(HTML, include_str!("../web/collection.html").as_bytes()) }))
        .route("/tokens.css", get(|| async { page(CSS, include_str!("../web/tokens.css").as_bytes()) }))
        .route("/app.css", get(|| async { page(CSS, include_str!("../web/app.css").as_bytes()) }))
        .route("/app.js", get(|| async { page(SCRIPT, include_str!("../web/app.js").as_bytes()) }))
        .route("/browser", get(|| async { page(HTML, include_str!("../web/browser.html").as_bytes()) }))
        .route("/browser-status.js", get(|| async { page(SCRIPT, include_str!("../web/browser-status.js").as_bytes()) }))
        .route("/browser-sessions.js", get(|| async { page(SCRIPT, include_str!("../web/browser-sessions.js").as_bytes()) }))
        .route("/browser-tabs.js", get(|| async { page(SCRIPT, include_str!("../web/browser-tabs.js").as_bytes()) }))
        .route("/browser.js", get(|| async { page(SCRIPT, include_str!("../web/browser.js").as_bytes()) }))
        .route("/browser-link.js", get(|| async { page(SCRIPT, LINK.as_bytes()) }))
        .route("/collection", get(|| async { page(HTML, include_str!("../web/collection.html").as_bytes()) }))
        .route("/collection.js", get(|| async { page(SCRIPT, include_str!("../web/collection.js").as_bytes()) }))
        .route("/shelf-view.js", get(|| async { page(SCRIPT, include_str!("../web/shelf-view.js").as_bytes()) }))
        .route("/shelf-controls.js", get(|| async { page(SCRIPT, include_str!("../web/shelf-controls.js").as_bytes()) }))
        .route("/phone-player.js", get(|| async { page(SCRIPT, include_str!("../web/phone-player.js").as_bytes()) }))
        .route("/now-playing.js", get(|| async { page(SCRIPT, include_str!("../web/now-playing.js").as_bytes()) }))
        .route("/shelf.js", get(|| async { page(SCRIPT, include_str!("../web/shelf.js").as_bytes()) }))
        .route("/browse.js", get(|| async { page(SCRIPT, include_str!("../web/browse.js").as_bytes()) }))
        .route("/integrations", get(|| async { page(HTML, include_str!("../web/integrations.html").as_bytes()) }))
        .route("/integrations.js", get(|| async { page(SCRIPT, include_str!("../web/integrations.js").as_bytes()) }))
        .merge(integrations())
        .route("/activity", get(|| async { page(HTML, include_str!("../web/activity.html").as_bytes()) }))
        .route("/activity.js", get(|| async { page(SCRIPT, include_str!("../web/activity.js").as_bytes()) }))
        .route("/settings", get(|| async { page(HTML, include_str!("../web/settings.html").as_bytes()) }))
        .route("/settings.js", get(|| async { page(SCRIPT, include_str!("../web/settings.js").as_bytes()) }))
        .route("/site-data.js", get(|| async { page(SCRIPT, include_str!("../web/site-data.js").as_bytes()) }))
        .route("/passkeys.js", get(|| async { page(SCRIPT, include_str!("../web/passkeys.js").as_bytes()) }))
        .route("/accounts.js", get(|| async { page(SCRIPT, include_str!("../web/accounts.js").as_bytes()) }))
        .route("/signin", get(|| async { page(HTML, include_str!("../web/signin.html").as_bytes()) }))
        .route("/signin.js", get(|| async { page(SCRIPT, include_str!("../web/signin.js").as_bytes()) }))
        .route("/setup", get(|| async { page(HTML, include_str!("../web/setup.html").as_bytes()) }))
        .route("/setup.js", get(|| async { page(SCRIPT, include_str!("../web/setup.js").as_bytes()) }))
        .route("/stats", get(|| async { page(HTML, include_str!("../web/stats.html").as_bytes()) }))
        .route("/stats.js", get(|| async { page(SCRIPT, include_str!("../web/stats.js").as_bytes()) }))
        .route("/apps.js", get(|| async { page(SCRIPT, include_str!("../web/apps.js").as_bytes()) }))
        .route("/speakers", get(|| async { page(HTML, include_str!("../web/speakers.html").as_bytes()) }))
        .route("/soundcheck", get(|| async { page(HTML, include_str!("../web/speakers.html").as_bytes()) }))
        .route("/speakers.js", get(|| async { page(SCRIPT, include_str!("../web/speakers.js").as_bytes()) }))
        .route("/speaker-ui.js", get(|| async { page(SCRIPT, include_str!("../web/speaker-ui.js").as_bytes()) }))
        .route("/soundcheck.js", get(|| async { page(SCRIPT, include_str!("../web/soundcheck.js").as_bytes()) }))
        .route("/hear.js", get(|| async { page(SCRIPT, include_str!("../web/hear.js").as_bytes()) }))
        .route("/theme.js", get(|| async { page(SCRIPT, include_str!("../web/theme.js").as_bytes()) }))
        .route("/shell.js", get(|| async { page(SCRIPT, include_str!("../web/shell.js").as_bytes()) }))
        .route("/icons.svg", get(|| async { page(SVG, include_str!("../web/icons.svg").as_bytes()) }))
        .route("/sw.js", get(|| async { page(SCRIPT, include_str!("../web/sw.js").as_bytes()) }))
        .route("/manifest.webmanifest", get(|| async { page(MANIFEST, include_str!("../web/manifest.webmanifest").as_bytes()) }))
        .route("/icon.svg", get(|| async { page(SVG, include_str!("../web/icon.svg").as_bytes()) }))
        .route("/icon-180.png", get(|| async { page(PNG, include_bytes!("../web/icon-180.png")) }))
        .route("/icon-192.png", get(|| async { page(PNG, include_bytes!("../web/icon-192.png")) }))
        .route("/icon-512.png", get(|| async { page(PNG, include_bytes!("../web/icon-512.png")) }))
}

/// Each integration's own page. A household's own library definition has the same page
/// as the one Opry ships; Web is every other site.
fn integrations() -> Router {
    Router::new()
        .route("/integrations/subsonic", get(|| async { page(HTML, include_str!("../web/music.html").as_bytes()) }))
        .route("/music.js", get(|| async { page(SCRIPT, include_str!("../web/music.js").as_bytes()) }))
        .route("/subsonic.png", get(|| async { page(PNG, include_bytes!("../web/subsonic.png")) }))
        .route("/integrations/audiobookshelf", get(|| async { page(HTML, include_str!("../web/direct.html").as_bytes()) }))
        .route("/direct.js", get(|| async { page(SCRIPT, include_str!("../web/direct.js").as_bytes()) }))
        .route("/audiobookshelf.png", get(|| async { page(PNG, include_bytes!("../web/audiobookshelf.png")) }))
        .route("/integrations/libby", get(|| async { page(HTML, include_str!("../web/library.html").as_bytes()) }))
        .route("/integrations/library", get(|| async { page(HTML, include_str!("../web/library.html").as_bytes()) }))
        .route("/library.js", get(|| async { page(SCRIPT, include_str!("../web/library.js").as_bytes()) }))
        .route("/libby.png", get(|| async { page(PNG, include_bytes!("../web/libby.png")) }))
        .route("/integrations/librofm", get(|| async { page(HTML, include_str!("../web/librofm.html").as_bytes()) }))
        .route("/librofm.png", get(|| async { page(PNG, include_bytes!("../web/librofm.png")) }))
        .route("/integrations/audible", get(|| async { page(HTML, include_str!("../web/audible.html").as_bytes()) }))
        .route("/audible.png", get(|| async { page(PNG, include_bytes!("../web/audible.png")) }))
        .route("/integrations/spotify", get(|| async { page(HTML, include_str!("../web/saved-books.html").as_bytes()) }))
        .route("/synced.js", get(|| async { page(SCRIPT, include_str!("../web/synced.js").as_bytes()) }))
        .route("/install.js", get(|| async { page(SCRIPT, include_str!("../web/install.js").as_bytes()) }))
        .route("/saved-books.js", get(|| async { page(SCRIPT, include_str!("../web/saved-books.js").as_bytes()) }))
        .route("/spotify.png", get(|| async { page(PNG, include_bytes!("../web/spotify.png")) }))
        .route("/integrations/web", get(|| async { page(HTML, include_str!("../web/web.html").as_bytes()) }))
        .route("/web.js", get(|| async { page(SCRIPT, include_str!("../web/web.js").as_bytes()) }))
}

/// An integration's own icon, for the catalog a connected app reads.
pub(crate) fn integration_icon(id: &str) -> Option<&'static [u8]> {
    match id {
        "subsonic" => Some(include_bytes!("../web/subsonic.png").as_slice()),
        "audiobookshelf" => Some(include_bytes!("../web/audiobookshelf.png").as_slice()),
        "libby" => Some(include_bytes!("../web/libby.png").as_slice()),
        "librofm" => Some(include_bytes!("../web/librofm.png").as_slice()),
        "audible" => Some(include_bytes!("../web/audible.png").as_slice()),
        "spotify" => Some(include_bytes!("../web/spotify.png").as_slice()),
        _ => None,
    }
}

/// One built-in file. The browser checks back each time, so a new build is seen at once;
/// the files are small.
fn page(content_type: &'static str, body: &'static [u8]) -> Response {
    let headers = [
        (CONTENT_TYPE, content_type),
        (CACHE_CONTROL, "no-cache"),
        (CONTENT_SECURITY_POLICY, POLICY),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (REFERRER_POLICY, "no-referrer"),
    ];
    (headers, body).into_response()
}
