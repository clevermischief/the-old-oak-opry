//! Host-local CLI recovery commands (`opry user ...` and `opry group ...`).
//! Operates directly on `opry.db` inside `OPRY_DATA_DIR`, even if the trunk is stopped or locked out.

use std::io::{IsTerminal, Read};

use crate::auth::password::{MAX_PASSWORD, check_credential_policy, checked_display_name, checked_email, checked_username, random_id};
use crate::auth::routes::validate_and_hash;
use crate::config;
use crate::stamp::Stamp;
use crate::store::db::{AccountChange, CredentialKind, DEFAULT_GROUP_ID, Db, GroupRecord, GroupRole, Sessions, UserRecord};

use super::{Env, Failure, say};

/// `opry user <list|add|reset|rm> ...`
pub(super) fn user(env: Env<'_>, args: &[&str]) -> Result<(), Failure> {
    let cfg = config::from_env(env).map_err(Failure::Other)?;
    let db = Db::open(&cfg.data_dir).map_err(|e| Failure::Other(e.to_string()))?;
    match args {
        ["list"] => list_users(&db),
        ["add", username, rest @ ..] => add_user(&db, cfg.runtime_env, username, rest),
        ["reset", username, rest @ ..] => reset_user(&db, cfg.runtime_env, username, rest),
        ["recover-passkeys", username] => {
            let clean = checked_username(username).map_err(Failure::Other)?;
            let user = db.user_by_username(&clean).map_err(|e| Failure::Other(e.to_string()))?.ok_or_else(|| Failure::Other("Unknown account.".into()))?;
            db.set_passkeys(&user.id, None, None).map_err(|_| Failure::Other("Could not recover passkeys.".into()))?;
            say("Removed passkeys and signed out all phones. The account password is still required.");
            Ok(())
        }
        ["rm", username] => remove_user(&db, username),
        _ => Err(Failure::Usage),
    }
}

/// `opry group <list|add> ...`
pub(super) fn group(env: Env<'_>, args: &[&str]) -> Result<(), Failure> {
    let cfg = config::from_env(env).map_err(Failure::Other)?;
    let db = Db::open(&cfg.data_dir).map_err(|e| Failure::Other(e.to_string()))?;
    match args {
        ["list"] => list_groups(&db),
        ["add", name] => add_group(&db, name),
        _ => Err(Failure::Usage),
    }
}

fn list_users(db: &Db) -> Result<(), Failure> {
    let users = db.list_users().map_err(|e| Failure::Other(e.to_string()))?;
    if users.is_empty() {
        say("no users");
        return Ok(());
    }
    for u in users {
        let mems = db.memberships_for_user(&u.id).map_err(|e| Failure::Other(e.to_string()))?;
        let roles: Vec<String> = mems.iter().map(|m| format!("{}:{}", m.group_id, m.role.as_str())).collect();
        let admin = if u.is_super_admin { " super_admin" } else { "" };
        let disabled = if u.disabled { " disabled" } else { "" };
        say(&format!("{} ({}) [{}]{}{} groups={}", u.username, u.id, u.credential_kind.as_str(), admin, disabled, roles.join(",")));
    }
    Ok(())
}

struct AddOpts {
    is_super_admin: bool,
    display_name: String,
    email: Option<String>,
    credential: (CredentialKind, String),
    groups: Vec<(String, GroupRole)>,
}

fn piped_secret() -> Result<String, Failure> {
    let input = std::io::stdin();
    if input.is_terminal() {
        return Err(Failure::Other("pipe a credential to standard input to avoid echoing it on screen".into()));
    }
    // At most four UTF-8 bytes per character, an optional CRLF and one byte to detect overflow.
    let limit = MAX_PASSWORD * 4 + 2;
    let mut text = String::new();
    let size = input.lock().take((limit + 1) as u64).read_to_string(&mut text).map_err(|_| Failure::Other("could not read a UTF-8 credential".into()))?;
    if size > limit {
        return Err(Failure::Other("credential input is too long".into()));
    }
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    // The usual credential validation rejects empty input and any remaining line breaks.
    Ok(text)
}

fn credential(args: &[&str]) -> Result<(CredentialKind, String), Failure> {
    match args {
        ["--password-stdin"] => Ok((CredentialKind::Password, piped_secret()?)),
        ["--pin-stdin"] => Ok((CredentialKind::Pin, piped_secret()?)),
        ["--password", value] => Ok((CredentialKind::Password, (*value).to_owned())),
        ["--pin", value] => Ok((CredentialKind::Pin, (*value).to_owned())),
        ["--no-password"] => Ok((CredentialKind::None, String::new())),
        _ => Err(Failure::Other("specify one of --password-stdin, --pin-stdin or --no-password".into())),
    }
}

fn parse_add_opts(args: &[&str]) -> Result<AddOpts, Failure> {
    let mut is_super_admin = false;
    let mut display_name = String::new();
    let mut email = None;
    let mut groups = Vec::new();
    let mut choice: &[&str] = &[];
    let mut i = 0;
    while i < args.len() {
        match args[i] {
            "--super-admin" => {
                is_super_admin = true;
                i += 1;
            }
            "--no-password" | "--password-stdin" | "--pin-stdin" if choice.is_empty() => {
                choice = &args[i..=i];
                i += 1;
            }
            "--pin" | "--password" if choice.is_empty() && i + 1 < args.len() => {
                choice = &args[i..i + 2];
                i += 2;
            }
            "--display-name" if i + 1 < args.len() => {
                display_name = args[i + 1].to_owned();
                i += 2;
            }
            "--email" if i + 1 < args.len() => {
                email = Some(args[i + 1].to_owned());
                i += 2;
            }
            "--group" if i + 1 < args.len() => {
                groups.push(parse_group_role(args[i + 1])?);
                i += 2;
            }
            _ => return Err(Failure::Usage),
        }
    }
    Ok(AddOpts { is_super_admin, display_name, email, credential: credential(choice)?, groups })
}

fn parse_group_role(raw: &str) -> Result<(String, GroupRole), Failure> {
    let (group, role_str) = raw.split_once(':').ok_or_else(|| Failure::Other("use --group <group-id-or-name>:<library|integrations|group_admin>".into()))?;
    let role = GroupRole::parse(role_str).ok_or_else(|| Failure::Other("role must be library, integrations, or group_admin".into()))?;
    Ok((group.trim().to_owned(), role))
}

fn resolve_group_id(db: &Db, key: &str) -> Result<String, Failure> {
    if let Some(g) = db.group_by_id(key).map_err(|e| Failure::Other(e.to_string()))? {
        return Ok(g.id);
    }
    if let Some(g) = db.group_by_name(key).map_err(|e| Failure::Other(e.to_string()))? {
        return Ok(g.id);
    }
    Err(Failure::Other(format!("unknown group {key:?}")))
}

fn add_user(db: &Db, env: config::RuntimeEnv, username: &str, args: &[&str]) -> Result<(), Failure> {
    let opts = parse_add_opts(args)?;
    let username = checked_username(username).map_err(Failure::Other)?;
    if db.user_by_username(&username).map_err(|e| Failure::Other(e.to_string()))?.is_some() {
        return Err(Failure::Other(format!("user {username:?} already exists")));
    }
    let display_name = checked_display_name(&opts.display_name, &username).map_err(Failure::Other)?;
    let email = checked_email(opts.email.as_deref()).map_err(Failure::Other)?;
    let (kind, secret) = opts.credential;
    let mut memberships = Vec::new();
    for (g, role) in &opts.groups {
        memberships.push((resolve_group_id(db, g)?, *role));
    }
    if memberships.is_empty() {
        let default_role = if opts.is_super_admin { GroupRole::GroupAdmin } else { GroupRole::Library };
        memberships.push((DEFAULT_GROUP_ID.to_owned(), default_role));
    }
    let max_role = memberships.iter().map(|(_, r)| *r).max().unwrap_or(GroupRole::Library);
    check_credential_policy(kind, opts.is_super_admin, max_role, env).map_err(Failure::Other)?;
    let hash = validate_and_hash(kind, &secret).map_err(Failure::Other)?;
    let now = Stamp::now();
    let user_id = random_id("u").map_err(Failure::Other)?;
    let record = UserRecord {
        id: user_id.clone(),
        username: username.clone(),
        display_name,
        email,
        email_verified: false,
        is_super_admin: opts.is_super_admin,
        credential_kind: kind,
        credential_hash: hash,
        external_provider: None,
        external_subject: None,
        disabled: false,
        failed_attempts: 0,
        locked_until: None,
        created_at: now,
        updated_at: now,
    };
    db.create_account(&record, &memberships).map_err(|e| Failure::Other(e.to_string()))?;
    say(&format!("added user {username} ({user_id})"));
    Ok(())
}

fn reset_user(db: &Db, env: config::RuntimeEnv, username: &str, args: &[&str]) -> Result<(), Failure> {
    let (kind, secret) = credential(args)?;
    let clean = checked_username(username).map_err(Failure::Other)?;
    let mut user =
        db.user_by_username(&clean).map_err(|e| Failure::Other(e.to_string()))?.ok_or_else(|| Failure::Other(format!("no user called {clean:?}")))?;
    let mems = db.memberships_for_user(&user.id).map_err(|e| Failure::Other(e.to_string()))?;
    let max_role = mems.iter().map(|m| m.role).max().unwrap_or(GroupRole::Library);
    check_credential_policy(kind, user.is_super_admin, max_role, env).map_err(Failure::Other)?;
    let hash = validate_and_hash(kind, &secret).map_err(Failure::Other)?;
    let original = user.clone();
    user.credential_kind = kind;
    user.credential_hash = hash;
    user.disabled = false;
    user.failed_attempts = 0;
    user.locked_until = None;
    user.updated_at = Stamp::now();
    let change = AccountChange { original: &original, memberships: &mems, updated: &user, replace_roles: None, sessions: Sessions::RevokeExcept(None) };
    if !db.save_account(change).map_err(|e| Failure::Other(e.to_string()))? {
        return Err(Failure::Other("account changed, try again".into()));
    }
    say(&format!("reset credential and unlocked user {}", user.username));
    Ok(())
}

fn remove_user(db: &Db, username: &str) -> Result<(), Failure> {
    let clean = checked_username(username).map_err(Failure::Other)?;
    let user = db.user_by_username(&clean).map_err(|e| Failure::Other(e.to_string()))?.ok_or_else(|| Failure::Other(format!("no user called {clean:?}")))?;
    if user.is_super_admin && db.super_admin_count().unwrap_or(0) <= 1 {
        return Err(Failure::Other("cannot remove the last active super admin".into()));
    }
    if !db.delete_user(&user.id).map_err(|e| Failure::Other(e.to_string()))? {
        return Err(Failure::Other("cannot remove this account".into()));
    }
    say(&format!("removed user {}", user.username));
    Ok(())
}

fn list_groups(db: &Db) -> Result<(), Failure> {
    for g in db.list_groups().map_err(|e| Failure::Other(e.to_string()))? {
        let browsers = db.browsers_for_group(&g.id).unwrap_or_default();
        say(&format!("{} ({}) browsers={}", g.name, g.id, browsers.join(",")));
    }
    Ok(())
}

fn add_group(db: &Db, name: &str) -> Result<(), Failure> {
    let name = checked_display_name(name, "").map_err(Failure::Other)?;
    if name.is_empty() {
        return Err(Failure::Other("group name cannot be empty".into()));
    }
    if db.group_by_name(&name).map_err(|e| Failure::Other(e.to_string()))?.is_some() {
        return Err(Failure::Other(format!("group {name:?} already exists")));
    }
    let id = random_id("g").map_err(Failure::Other)?;
    db.insert_group(&GroupRecord { id: id.clone(), name: name.clone(), external_names: Vec::new(), created_at: Stamp::now() })
        .map_err(|e| Failure::Other(e.to_string()))?;
    say(&format!("added group {name} ({id})"));
    Ok(())
}
