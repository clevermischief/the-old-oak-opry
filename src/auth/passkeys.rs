//! Optional second factor for local password accounts. Trust the configured HTTPS
//! origin only. Registration and authentication state never leave this process.
use super::{
    AuthService, Principal,
    password::random_id,
    providers::{LocalAuthOutcome, LocalProvider},
    session::{self, PhoneHttps},
};
use crate::{
    api::{Body, Problem},
    lock,
    stamp::Stamp,
    store::db::{CredentialKind, MfaFactorRecord, MfaKind, UserRecord},
};
use axum::{
    Extension, Json,
    extract::State,
    http::{
        StatusCode,
        header::{CACHE_CONTROL, SET_COOKIE},
    },
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::time::Instant;
use webauthn_rs::prelude::*;

#[derive(Default)]
pub(crate) struct Service {
    configured: OnceLock<(String, Webauthn)>,
    pending: Mutex<BTreeMap<String, (Instant, Attempt)>>,
}

enum Attempt {
    Add { session: String, state: PasskeyRegistration, first: Option<Box<Passkey>> },
    Login { user: String, label: String, password_hash: String, state: PasskeyAuthentication },
    Remove { session: String, state: PasskeyAuthentication },
}

fn refused() -> Problem {
    Problem::new(StatusCode::FORBIDDEN, "Passkey verification failed or expired. Start again on the configured HTTPS address.")
}

fn unavailable() -> Problem {
    Problem::new(StatusCode::SERVICE_UNAVAILABLE, "Could not update passkeys. Check the account and try again.")
}

impl Service {
    pub(crate) fn configure(&self, public_url: &str) {
        let Ok(url) = Url::parse(public_url) else { return };
        let Some(domain) = url.domain() else { return };
        if url.scheme() != "https" || url.path() != "/" || !url.username().is_empty() || url.password().is_some() {
            return;
        }
        if let Ok(webauthn) = WebauthnBuilder::new(domain, &url).and_then(|b| b.rp_name("The Old Oak Opry").build()) {
            let _ = self.configured.set((url.origin().ascii_serialization(), webauthn));
        }
    }

    pub(super) fn origin(&self) -> Option<&str> {
        self.configured.get().map(|(origin, _)| origin.as_str())
    }

    fn relying_party(&self, secure: bool) -> Result<&Webauthn, Problem> {
        self.configured.get().filter(|_| secure).map(|(_, rp)| rp).ok_or_else(refused)
    }

    fn issue(&self, attempt: Attempt, options: Value) -> Result<Response, Problem> {
        let token = session::generate_token().map_err(|_| unavailable())?.0;
        let mut pending = lock(&self.pending);
        let now = Instant::now();
        pending.retain(|_, (end, _)| *end > now);
        if pending.len() >= 32 {
            return Err(Problem::new(StatusCode::TOO_MANY_REQUESTS, "Wait a moment and try again."));
        }
        let register = matches!(attempt, Attempt::Add { .. });
        pending.insert(token.clone(), (now + Duration::from_secs(120), attempt));
        Ok((
            [(CACHE_CONTROL, "no-store")],
            Json(json!({"status":"mfa_required","methods":["webauthn"],"token":token,
            "register":register,"publicKey":options["publicKey"]})),
        )
            .into_response())
    }

    fn consume(&self, token: &str) -> Result<Attempt, Problem> {
        lock(&self.pending).remove(token).filter(|(end, _)| *end > Instant::now()).map(|(_, a)| a).ok_or_else(refused)
    }
}

fn keys(auth: &AuthService, id: &str) -> Result<Vec<(MfaFactorRecord, Passkey)>, Problem> {
    let saved = auth.db.mfa_factors_for_user(id).map_err(|_| unavailable())?;
    if saved.is_empty() || saved.iter().any(|f| f.kind != MfaKind::Webauthn) {
        return Err(refused());
    }
    saved
        .into_iter()
        .map(|row| {
            let passkey = serde_json::from_str(&row.payload).map_err(|_| refused())?;
            Ok((row, passkey))
        })
        .collect()
}

fn prompt(auth: &AuthService, id: &str, rp: &Webauthn) -> Result<(Value, PasskeyAuthentication), Problem> {
    let creds = keys(auth, id)?.into_iter().map(|(_, k)| k).collect::<Vec<_>>();
    let (options, state) = rp.start_passkey_authentication(&creds).map_err(|_| refused())?;
    Ok((json!(options), state))
}

pub(super) fn challenge(auth: &AuthService, user_id: &str, secure: bool, label: String) -> Result<Response, Problem> {
    let rp = auth.passkeys.relying_party(secure)?;
    let user = auth.db.user_by_id(user_id).map_err(|_| unavailable())?.filter(|u| !u.disabled).ok_or_else(refused)?;
    let password_hash = user.credential_hash.ok_or_else(refused)?;
    let (options, state) = prompt(auth, user_id, rp)?;
    auth.passkeys.issue(Attempt::Login { user: user.id, label, password_hash, state }, options)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    token: String,
    credential: Value,
}

pub(super) async fn verify(
    State(auth): State<Arc<AuthService>>,
    Extension(PhoneHttps(secure)): Extension<PhoneHttps>,
    Body(answer): Body<Answer>,
) -> Result<Response, Problem> {
    let rp = auth.passkeys.relying_party(secure)?;
    let Attempt::Login { user, label, password_hash, state } = auth.passkeys.consume(&answer.token)? else { return Err(refused()) };
    let assertion = serde_json::from_value(answer.credential).map_err(|_| refused())?;
    let result = rp.finish_passkey_authentication(&assertion, &state).map_err(|_| refused())?;
    let (record, mut credential) = keys(&auth, &user)?.into_iter().find(|(_, key)| key.cred_id() == result.cred_id()).ok_or_else(refused)?;
    credential.update_credential(&result).ok_or_else(refused)?;
    let updated = serde_json::to_string(&credential).map_err(|_| unavailable())?;
    let (token, _) = auth.checked_session(&user, &label, Some((&record, &updated, &password_hash))).map_err(|_| refused())?;
    Ok(([(CACHE_CONTROL, "no-store")], [(SET_COOKIE, session::set_cookie_header(&token, true))], Json(json!({"status":"authenticated"}))).into_response())
}

fn manager(auth: &AuthService, caller: &Principal) -> Result<(UserRecord, String), Problem> {
    let Principal::User(u) = caller else { return Err(refused()) };
    if !u.is_super_admin || u.credential_kind != CredentialKind::Password || !caller.feed_access_current(&auth.db) {
        return Err(refused());
    }
    let user = auth.db.user_by_id(&u.user_id).map_err(|_| unavailable())?.ok_or_else(refused)?;
    Ok((user, u.session_hash.clone().ok_or_else(refused)?))
}

fn register(auth: &AuthService, rp: &Webauthn, user: UserRecord, session: String, first: Option<Passkey>) -> Result<Response, Problem> {
    let digest = Sha256::digest(user.id.as_bytes());
    let id = Uuid::from_slice(&digest[..16]).map_err(|_| unavailable())?;
    let exclude = first.as_ref().map(|key| vec![key.cred_id().clone()]);
    let (options, state) = rp.start_passkey_registration(id, &user.username, &user.display_name, exclude).map_err(|_| refused())?;
    auth.passkeys.issue(Attempt::Add { session, state, first: first.map(Box::new) }, json!(options))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Begin {
    secret: String,
    remove: bool,
}

pub(super) async fn begin(
    State(auth): State<Arc<AuthService>>,
    Extension(caller): Extension<Principal>,
    Extension(PhoneHttps(secure)): Extension<PhoneHttps>,
    Body(input): Body<Begin>,
) -> Result<Response, Problem> {
    let rp = auth.passkeys.relying_party(secure)?;
    let (user, session) = manager(&auth, &caller)?;
    match LocalProvider::authenticate(&auth.db, &user.username, Some(&input.secret), auth.runtime_env, Stamp::now()) {
        LocalAuthOutcome::Authenticated(account) if !input.remove && account.id == user.id => register(&auth, rp, user, session, None),
        LocalAuthOutcome::MfaRequired { user_id, .. } if input.remove && user_id == user.id => {
            let (options, state) = prompt(&auth, &user.id, rp)?;
            auth.passkeys.issue(Attempt::Remove { session, state }, options)
        }
        _ => Err(refused()),
    }
}

fn factor(id: &str, label: &str, key: Passkey) -> Result<MfaFactorRecord, Problem> {
    Ok(MfaFactorRecord {
        id: random_id("mfa").map_err(|_| unavailable())?,
        user_id: id.to_owned(),
        kind: MfaKind::Webauthn,
        label: label.to_owned(),
        payload: serde_json::to_string(&key).map_err(|_| unavailable())?,
        created_at: Stamp::now(),
    })
}

pub(super) async fn finish(
    State(auth): State<Arc<AuthService>>,
    Extension(caller): Extension<Principal>,
    Extension(PhoneHttps(secure)): Extension<PhoneHttps>,
    Body(answer): Body<Answer>,
) -> Result<Response, Problem> {
    let rp = auth.passkeys.relying_party(secure)?;
    let (user, active) = manager(&auth, &caller)?;
    match auth.passkeys.consume(&answer.token)? {
        Attempt::Add { session, state, first } if active == session => {
            let credential = serde_json::from_value(answer.credential).map_err(|_| refused())?;
            let key = rp.finish_passkey_registration(&credential, &state).map_err(|_| refused())?;
            let Some(first) = first else { return register(&auth, rp, user, session, Some(key)) };
            if first.cred_id() == key.cred_id() {
                return Err(refused());
            }
            let pair = [factor(&user.id, "Primary passkey", *first)?, factor(&user.id, "Backup passkey", key)?];
            auth.db.set_passkeys(&user.id, Some(&session), Some(&pair)).map_err(|_| unavailable())?;
        }
        Attempt::Remove { session, state } if active == session => {
            let assertion = serde_json::from_value(answer.credential).map_err(|_| refused())?;
            rp.finish_passkey_authentication(&assertion, &state).map_err(|_| refused())?;
            auth.db.set_passkeys(&user.id, Some(&session), None).map_err(|_| unavailable())?;
        }
        _ => return Err(refused()),
    }
    Ok(([(CACHE_CONTROL, "no-store")], [(SET_COOKIE, session::clear_cookie_header(true))], Json(json!({"status":"signed_out"}))).into_response())
}
