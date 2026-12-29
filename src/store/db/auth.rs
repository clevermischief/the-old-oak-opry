//! User, session, and MFA-stub persistence in `opry.db`.

use std::io;

use rusqlite::{OptionalExtension, Row, params};

use super::migrations::sql_err;
use super::models::{CredentialKind, MfaFactorRecord, MfaKind, SessionRecord, UserRecord};
use super::{DEFAULT_GROUP_ID, Db, GroupRole, MembershipRecord};
use crate::stamp::Stamp;

const USER_COLS: &str = "id, username, display_name, email, email_verified, is_super_admin, credential_kind, credential_hash, external_provider, external_subject, disabled, failed_attempts, locked_until, created_at, updated_at";

fn row_to_user(row: &Row<'_>) -> rusqlite::Result<UserRecord> {
    let kind_str: String = row.get(6)?;
    let credential_kind = CredentialKind::parse(&kind_str).unwrap_or(CredentialKind::Password);
    let locked: Option<i64> = row.get(12)?;
    Ok(UserRecord {
        id: row.get(0)?,
        username: row.get(1)?,
        display_name: row.get(2)?,
        email: row.get(3)?,
        email_verified: row.get::<_, i64>(4)? != 0,
        is_super_admin: row.get::<_, i64>(5)? != 0,
        credential_kind,
        credential_hash: row.get(7)?,
        external_provider: row.get(8)?,
        external_subject: row.get(9)?,
        disabled: row.get::<_, i64>(10)? != 0,
        failed_attempts: row.get::<_, u32>(11)?,
        locked_until: locked.map(Stamp),
        created_at: Stamp(row.get(13)?),
        updated_at: Stamp(row.get(14)?),
    })
}

fn row_to_session(row: &Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        token_hash: row.get(0)?,
        user_id: row.get(1)?,
        label: row.get(2)?,
        created_at: Stamp(row.get(3)?),
        last_seen: Stamp(row.get(4)?),
        expires_at: Stamp(row.get(5)?),
    })
}

fn row_to_mfa(row: &Row<'_>) -> rusqlite::Result<MfaFactorRecord> {
    let kind_str: String = row.get(2)?;
    Ok(MfaFactorRecord {
        id: row.get(0)?,
        user_id: row.get(1)?,
        kind: MfaKind::parse(&kind_str).unwrap_or(MfaKind::Totp),
        label: row.get(3)?,
        payload: row.get(4)?,
        created_at: Stamp(row.get(5)?),
    })
}

impl Db {
    /// Returns the total number of user accounts (used for `/setup` bootstrap detection).
    pub fn user_count(&self) -> io::Result<u64> {
        let conn = crate::lock(&self.conn);
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).map_err(sql_err("count users"))?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Returns the number of active (non-disabled) super admins.
    pub fn super_admin_count(&self) -> io::Result<u64> {
        let conn = crate::lock(&self.conn);
        let n: i64 =
            conn.query_row("SELECT COUNT(*) FROM users WHERE is_super_admin = 1 AND disabled = 0", [], |r| r.get(0)).map_err(sql_err("count super admins"))?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Inserts a new user account.
    pub fn insert_user(&self, user: &UserRecord) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        insert_user_row(&conn, user)
    }

    /// Atomically inserts the first super admin only when zero users exist.
    /// Returns `Ok(true)` if inserted, or `Ok(false)` if another account already exists.
    pub fn insert_initial_super_admin(&self, user: &UserRecord) -> io::Result<bool> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(sql_err("begin initial setup"))?;
        let n: i64 = tx.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).map_err(sql_err("count users"))?;
        if n > 0 {
            return Ok(false);
        }
        insert_user_row(&tx, user)?;
        insert_roles(&tx, &user.id, &[(DEFAULT_GROUP_ID.to_owned(), GroupRole::GroupAdmin)])?;
        tx.commit().map_err(sql_err("commit initial setup"))?;
        Ok(true)
    }
}

fn insert_user_row(conn: &rusqlite::Connection, user: &UserRecord) -> io::Result<()> {
    conn.execute(
        &format!("INSERT INTO users ({USER_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)"),
        params![
            user.id,
            user.username,
            user.display_name,
            user.email,
            i64::from(user.email_verified),
            i64::from(user.is_super_admin),
            user.credential_kind.as_str(),
            user.credential_hash,
            user.external_provider,
            user.external_subject,
            i64::from(user.disabled),
            user.failed_attempts,
            user.locked_until.map(|s| s.0),
            user.created_at.0,
            user.updated_at.0,
        ],
    )
    .map_err(sql_err("insert user"))?;
    Ok(())
}

impl Db {
    /// Updates mutable fields of an existing user account.
    pub fn update_user(&self, user: &UserRecord) -> io::Result<()> {
        update_row(&crate::lock(&self.conn), user)
    }

    /// Deletes a user account (cascading sessions, memberships, and MFA factors).
    pub fn delete_user(&self, user_id: &str) -> io::Result<bool> {
        let conn = crate::lock(&self.conn);
        let rows = conn
            .execute(
                "DELETE FROM users WHERE id = ?1 AND (is_super_admin = 0 OR disabled = 1 OR EXISTS
            (SELECT 1 FROM users WHERE is_super_admin = 1 AND disabled = 0 AND id != ?1))",
                [user_id],
            )
            .map_err(sql_err("delete user"))?;
        Ok(rows > 0)
    }

    /// Looks up a user by opaque ID.
    pub fn user_by_id(&self, user_id: &str) -> io::Result<Option<UserRecord>> {
        find_user(&crate::lock(&self.conn), user_id)
    }

    /// Looks up a user by case-insensitive username.
    pub fn user_by_username(&self, username: &str) -> io::Result<Option<UserRecord>> {
        let conn = crate::lock(&self.conn);
        conn.query_row(&format!("SELECT {USER_COLS} FROM users WHERE username = ?1"), [username], row_to_user)
            .optional()
            .map_err(sql_err("find user by username"))
    }

    /// Lists all users ordered by display name then username.
    pub fn list_users(&self) -> io::Result<Vec<UserRecord>> {
        let conn = crate::lock(&self.conn);
        let mut stmt =
            conn.prepare(&format!("SELECT {USER_COLS} FROM users ORDER BY LOWER(display_name), LOWER(username)")).map_err(sql_err("prepare list users"))?;
        let rows = stmt.query_map([], row_to_user).map_err(sql_err("query users"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect users"))
    }

    /// Records a failed login attempt and optional lockout timestamp.
    pub fn record_auth_failure(&self, user_id: &str, attempts: u32, locked_until: Option<Stamp>, now: Stamp) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute(
            "UPDATE users SET failed_attempts = ?2, locked_until = ?3, updated_at = ?4 WHERE id = ?1",
            params![user_id, attempts, locked_until.map(|s| s.0), now.0],
        )
        .map_err(sql_err("record auth failure"))?;
        Ok(())
    }

    /// Clears failed login counters on successful login.
    pub fn clear_auth_failures(&self, user_id: &str, now: Stamp) -> io::Result<()> {
        self.record_auth_failure(user_id, 0, None, now)
    }

    /// Inserts a new session record (stores only the SHA-256 hash of the session token).
    pub fn insert_session(&self, session: &SessionRecord) -> io::Result<()> {
        self.checked_session(session, None)
    }

    pub(crate) fn checked_session(&self, session: &SessionRecord, proof: Option<(&MfaFactorRecord, &str, &str)>) -> io::Result<()> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(sql_err("begin session"))?;
        let user = find_user(&tx, &session.user_id)?.filter(|u| !u.disabled).ok_or(io::ErrorKind::PermissionDenied)?;
        if let Some((factor, updated, password)) = proof {
            let count = tx
                .execute(
                    "UPDATE mfa_factors SET payload=?1 WHERE id=?2 AND user_id=?3 AND kind='webauthn' AND payload=?4",
                    params![updated, factor.id, user.id, factor.payload],
                )
                .map_err(sql_err("update passkey"))?;
            if count != 1 || user.credential_hash.as_deref() != Some(password) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        } else if tx
            .query_row("SELECT EXISTS(SELECT 1 FROM mfa_factors WHERE user_id=?1)", [&user.id], |r| r.get::<_, bool>(0))
            .map_err(sql_err("check second factor"))?
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        tx.execute(
            "INSERT INTO sessions (token_hash, user_id, label, created_at, last_seen, expires_at) VALUES (?1,?2,?3,?4,?5,?6)",
            params![session.token_hash, session.user_id, session.label, session.created_at.0, session.last_seen.0, session.expires_at.0],
        )
        .map_err(sql_err("insert session"))?;
        tx.commit().map_err(sql_err("commit session"))
    }

    /// Enrollment commits both credentials or neither. Recovery never removes an account
    /// or its password. A local operator can recover when both authenticators are lost.
    pub(crate) fn set_passkeys(&self, id: &str, session: Option<&str>, enroll: Option<&[MfaFactorRecord; 2]>) -> io::Result<()> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(sql_err("begin passkeys"))?;
        let user = find_user(&tx, id)?.ok_or(io::ErrorKind::NotFound)?;
        if user.credential_hash.is_none() || user.disabled {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if let Some(hash) = session {
            let active = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE user_id=?1 AND token_hash=?2 AND expires_at>?3)",
                    params![id, hash, Stamp::now().0],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(sql_err("check enrolling session"))?;
            if !active || !user.is_super_admin {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        if let Some(factors) = enroll {
            let any = tx
                .query_row("SELECT EXISTS(SELECT 1 FROM mfa_factors WHERE user_id=?1)", [id], |r| r.get::<_, bool>(0))
                .map_err(sql_err("check enrollment"))?;
            if any || session.is_none() || user.credential_kind != CredentialKind::Password {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            for f in factors {
                tx.execute(
                    "INSERT INTO mfa_factors (id,user_id,kind,label,payload,created_at) VALUES (?1,?2,'webauthn',?3,?4,?5)",
                    params![f.id, id, f.label, f.payload, f.created_at.0],
                )
                .map_err(sql_err("save passkey"))?;
            }
        } else {
            tx.execute("DELETE FROM mfa_factors WHERE user_id=?1 AND kind='webauthn'", [id]).map_err(sql_err("remove passkeys"))?;
        }
        revoke(&tx, id, None)?;
        tx.commit().map_err(sql_err("commit passkeys"))
    }

    /// Looks up an active (non-expired) session by its token hash.
    pub fn session_by_hash(&self, token_hash: &str, now: Stamp) -> io::Result<Option<SessionRecord>> {
        let conn = crate::lock(&self.conn);
        conn.query_row(
            "SELECT token_hash, user_id, label, created_at, last_seen, expires_at FROM sessions WHERE token_hash = ?1 AND expires_at > ?2",
            params![token_hash, now.0],
            row_to_session,
        )
        .optional()
        .map_err(sql_err("find session"))
    }

    /// Updates `last_seen` (and optionally extends `expires_at`) on an active session.
    pub fn touch_session(&self, token_hash: &str, last_seen: Stamp, expires_at: Stamp) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute("UPDATE sessions SET last_seen = ?2, expires_at = ?3 WHERE token_hash = ?1", params![token_hash, last_seen.0, expires_at.0])
            .map_err(sql_err("touch session"))?;
        Ok(())
    }

    /// Lists all active sessions for one user, newest first.
    pub fn sessions_for_user(&self, user_id: &str, now: Stamp) -> io::Result<Vec<SessionRecord>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn
            .prepare("SELECT token_hash, user_id, label, created_at, last_seen, expires_at FROM sessions WHERE user_id = ?1 AND expires_at > ?2 ORDER BY last_seen DESC")
            .map_err(sql_err("prepare user sessions"))?;
        let rows = stmt.query_map(params![user_id, now.0], row_to_session).map_err(sql_err("query user sessions"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect user sessions"))
    }

    /// Deletes a single session by token hash.
    pub fn delete_session(&self, token_hash: &str) -> io::Result<bool> {
        let conn = crate::lock(&self.conn);
        let rows = conn.execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash]).map_err(sql_err("delete session"))?;
        Ok(rows > 0)
    }

    /// Revokes all sessions belonging to `user_id` (optionally keeping `keep_hash`).
    pub fn revoke_user_sessions(&self, user_id: &str, keep_hash: Option<&str>) -> io::Result<usize> {
        revoke(&crate::lock(&self.conn), user_id, keep_hash)
    }

    /// Old HTTP cookies may already be visible on the LAN. Retire them once at TLS cutover.
    pub(crate) fn retire_http_sessions(&self) -> io::Result<()> {
        crate::lock(&self.conn).execute("DELETE FROM sessions", []).map_err(sql_err("retire HTTP sessions"))?;
        Ok(())
    }

    /// Purges expired sessions.
    pub fn prune_sessions(&self, now: Stamp) -> io::Result<usize> {
        let conn = crate::lock(&self.conn);
        conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now.0]).map_err(sql_err("prune sessions"))
    }

    /// Lists enrolled MFA factors (stubs) for one user.
    pub fn mfa_factors_for_user(&self, user_id: &str) -> io::Result<Vec<MfaFactorRecord>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn
            .prepare("SELECT id, user_id, kind, label, payload, created_at FROM mfa_factors WHERE user_id = ?1 ORDER BY created_at ASC")
            .map_err(sql_err("prepare mfa factors"))?;
        let rows = stmt.query_map([user_id], row_to_mfa).map_err(sql_err("query mfa factors"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect mfa factors"))
    }

    /// Stores a new MFA factor stub for a user.
    pub fn insert_mfa_factor(&self, factor: &MfaFactorRecord) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute(
            "INSERT INTO mfa_factors (id, user_id, kind, label, payload, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
            params![factor.id, factor.user_id, factor.kind.as_str(), factor.label, factor.payload, factor.created_at.0],
        )
        .map_err(sql_err("insert mfa factor"))?;
        Ok(())
    }

    /// Deletes an MFA factor stub belonging to `user_id`.
    pub fn delete_mfa_factor(&self, user_id: &str, factor_id: &str) -> io::Result<bool> {
        let conn = crate::lock(&self.conn);
        let rows = conn.execute("DELETE FROM mfa_factors WHERE id = ?1 AND user_id = ?2", [factor_id, user_id]).map_err(sql_err("delete mfa factor"))?;
        Ok(rows > 0)
    }
}

fn update_row(conn: &rusqlite::Connection, user: &UserRecord) -> io::Result<()> {
    conn.execute(
            "UPDATE users SET username=?2, display_name=?3, email=?4, email_verified=?5, is_super_admin=?6, credential_kind=?7, credential_hash=?8, external_provider=?9, external_subject=?10, disabled=?11, failed_attempts=?12, locked_until=?13, updated_at=?14 WHERE id=?1",
            params![
                user.id,
                user.username,
                user.display_name,
                user.email,
                i64::from(user.email_verified),
                i64::from(user.is_super_admin),
                user.credential_kind.as_str(),
                user.credential_hash,
                user.external_provider,
                user.external_subject,
                i64::from(user.disabled),
                user.failed_attempts,
                user.locked_until.map(|s| s.0),
                user.updated_at.0,
            ],
        )
        .map_err(sql_err("update user"))?;
    Ok(())
}

fn find_user(conn: &rusqlite::Connection, user_id: &str) -> io::Result<Option<UserRecord>> {
    conn.query_row(&format!("SELECT {USER_COLS} FROM users WHERE id = ?1"), [user_id], row_to_user).optional().map_err(sql_err("find user by id"))
}

fn revoke(conn: &rusqlite::Connection, user_id: &str, keep_hash: Option<&str>) -> io::Result<usize> {
    let rows = match keep_hash {
        Some(keep) => {
            conn.execute("DELETE FROM sessions WHERE user_id = ?1 AND token_hash != ?2", [user_id, keep]).map_err(sql_err("revoke other sessions"))?
        }
        None => conn.execute("DELETE FROM sessions WHERE user_id = ?1", [user_id]).map_err(sql_err("revoke user sessions"))?,
    };
    Ok(rows)
}

fn insert_roles(conn: &rusqlite::Connection, user_id: &str, roles: &[(String, GroupRole)]) -> io::Result<()> {
    for (group, role) in roles {
        conn.execute("INSERT INTO group_memberships (user_id,group_id,role) VALUES (?1,?2,?3)", params![user_id, group, role.as_str()])
            .map_err(sql_err("insert account membership"))?;
    }
    Ok(())
}

pub(crate) enum Sessions<'a> {
    Keep,
    RevokeExcept(Option<&'a str>),
}

/// The original snapshot lets us validate and hash credentials outside the write lock.
pub(crate) struct AccountChange<'a> {
    pub original: &'a UserRecord,
    pub memberships: &'a [MembershipRecord],
    pub updated: &'a UserRecord,
    pub replace_roles: Option<&'a [(String, GroupRole)]>,
    pub sessions: Sessions<'a>,
}

impl Db {
    pub(crate) fn create_account(&self, user: &UserRecord, roles: &[(String, GroupRole)]) -> io::Result<()> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction().map_err(sql_err("begin account creation"))?;
        insert_user_row(&tx, user)?;
        insert_roles(&tx, &user.id, roles)?;
        tx.commit().map_err(sql_err("commit account creation"))
    }

    /// False means the validated snapshot changed or the edit would remove the last administrator.
    pub(crate) fn save_account(&self, change: AccountChange<'_>) -> io::Result<bool> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(sql_err("begin account edit"))?;
        let user = change.updated;
        if find_user(&tx, &user.id)?.as_ref() != Some(change.original) || super::groups::memberships(&tx, &user.id)? != change.memberships {
            return Ok(false);
        }
        update_row(&tx, user)?;
        if change.original.is_super_admin && !change.original.disabled && (user.disabled || !user.is_super_admin) {
            let has_admin: bool =
                tx.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE is_super_admin=1 AND disabled=0)", [], |r| r.get(0)).map_err(sql_err("check admins"))?;
            if !has_admin {
                return Ok(false);
            }
        }
        if let Some(roles) = change.replace_roles {
            tx.execute("DELETE FROM group_memberships WHERE user_id = ?1", [&user.id]).map_err(sql_err("clear account roles"))?;
            insert_roles(&tx, &user.id, roles)?;
        }
        if let Sessions::RevokeExcept(keep) = change.sessions {
            revoke(&tx, &user.id, keep)?;
        }
        tx.commit().map_err(sql_err("commit account edit"))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_session_revocation_rolls_back_the_whole_edit() {
        let db = Db::in_memory().unwrap();
        crate::lock(&db.conn)
            .execute_batch(
                "
            INSERT INTO users (id, username, display_name, credential_kind, created_at, updated_at)
                VALUES ('u','reader','Reader','password',1,1);
            INSERT INTO sessions (token_hash,user_id,label,created_at,last_seen,expires_at) VALUES ('s','u','test',1,1,100);
            CREATE TRIGGER fail_revocation BEFORE DELETE ON sessions BEGIN SELECT RAISE(ABORT,'fixture'); END;
        ",
            )
            .unwrap();
        db.set_membership("u", DEFAULT_GROUP_ID, GroupRole::Library).unwrap();
        let original = db.user_by_id("u").unwrap().unwrap();
        let memberships = db.memberships_for_user("u").unwrap();
        let updated = UserRecord { disabled: true, ..original.clone() };
        let edit = || AccountChange {
            original: &original,
            memberships: &memberships,
            updated: &updated,
            replace_roles: Some(&[]),
            sessions: Sessions::RevokeExcept(None),
        };
        assert!(db.save_account(edit()).is_err());
        assert_eq!(db.user_by_id("u").unwrap().unwrap(), original);
        assert_eq!(db.memberships_for_user("u").unwrap(), memberships);
        assert!(db.session_by_hash("s", Stamp(2)).unwrap().is_some());

        crate::lock(&db.conn).execute_batch("DROP TRIGGER fail_revocation").unwrap();
        assert!(db.save_account(edit()).unwrap());
        assert!(db.user_by_id("u").unwrap().unwrap().disabled);
        assert!(db.memberships_for_user("u").unwrap().is_empty());
        assert!(db.session_by_hash("s", Stamp(2)).unwrap().is_none());
        assert!(!db.save_account(edit()).unwrap(), "stale snapshot must be refused");
    }
}
