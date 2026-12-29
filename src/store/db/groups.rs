//! Household groups, overlapping memberships, browser pool attachments, and direct account bindings.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use rusqlite::{OptionalExtension, Row, params};

use super::Db;
use super::migrations::sql_err;
use super::models::{GroupRecord, GroupRole, MembershipRecord};
use crate::stamp::Stamp;

fn row_to_group(row: &Row<'_>) -> rusqlite::Result<GroupRecord> {
    let raw_ext: String = row.get(2)?;
    let external_names: Vec<String> = serde_json::from_str(&raw_ext).unwrap_or_default();
    Ok(GroupRecord { id: row.get(0)?, name: row.get(1)?, external_names, created_at: Stamp(row.get(3)?) })
}

fn row_to_membership(row: &Row<'_>) -> rusqlite::Result<MembershipRecord> {
    let role_str: String = row.get(2)?;
    Ok(MembershipRecord { user_id: row.get(0)?, group_id: row.get(1)?, role: GroupRole::parse(&role_str).unwrap_or(GroupRole::Library) })
}

impl Db {
    /// Creates a new household group.
    pub fn insert_group(&self, group: &GroupRecord) -> io::Result<()> {
        self.create_group(group, &[])
    }

    pub(crate) fn create_group(&self, group: &GroupRecord, browsers: &[String]) -> io::Result<()> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction().map_err(sql_err("begin group creation"))?;
        let ext = serde_json::to_string(&group.external_names).unwrap_or_else(|_| "[]".to_owned());
        tx.execute("INSERT INTO groups (id, name, external_names, created_at) VALUES (?1, ?2, ?3, ?4)", params![group.id, group.name, ext, group.created_at.0])
            .map_err(sql_err("insert group"))?;
        add_browsers(&tx, &group.id, browsers)?;
        tx.commit().map_err(sql_err("commit group creation"))
    }

    /// Updates a group's name and external IdP names.
    pub fn update_group(&self, group: &GroupRecord) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        let ext = serde_json::to_string(&group.external_names).unwrap_or_else(|_| "[]".to_owned());
        conn.execute("UPDATE groups SET name = ?2, external_names = ?3 WHERE id = ?1", params![group.id, group.name, ext]).map_err(sql_err("update group"))?;
        Ok(())
    }

    /// Deletes a group (cascading memberships, browser links, direct account links, and speaker grants).
    pub fn delete_group(&self, group_id: &str) -> io::Result<bool> {
        let conn = crate::lock(&self.conn);
        let rows = conn.execute("DELETE FROM groups WHERE id = ?1", [group_id]).map_err(sql_err("delete group"))?;
        Ok(rows > 0)
    }

    /// Looks up a group by ID.
    pub fn group_by_id(&self, group_id: &str) -> io::Result<Option<GroupRecord>> {
        let conn = crate::lock(&self.conn);
        conn.query_row("SELECT id, name, external_names, created_at FROM groups WHERE id = ?1", [group_id], row_to_group)
            .optional()
            .map_err(sql_err("find group by id"))
    }

    /// Looks up a group by case-insensitive name.
    pub fn group_by_name(&self, name: &str) -> io::Result<Option<GroupRecord>> {
        let conn = crate::lock(&self.conn);
        conn.query_row("SELECT id, name, external_names, created_at FROM groups WHERE name = ?1", [name], row_to_group)
            .optional()
            .map_err(sql_err("find group by name"))
    }

    /// Lists all groups ordered by creation time then name.
    pub fn list_groups(&self) -> io::Result<Vec<GroupRecord>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn
            .prepare("SELECT id, name, external_names, created_at FROM groups ORDER BY created_at ASC, LOWER(name) ASC")
            .map_err(sql_err("prepare list groups"))?;
        let rows = stmt.query_map([], row_to_group).map_err(sql_err("query groups"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect groups"))
    }

    /// Sets or updates a user's role inside one group.
    pub fn set_membership(&self, user_id: &str, group_id: &str, role: GroupRole) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute("INSERT OR REPLACE INTO group_memberships (user_id, group_id, role) VALUES (?1, ?2, ?3)", params![user_id, group_id, role.as_str()])
            .map_err(sql_err("set membership"))?;
        Ok(())
    }

    /// Removes a user from one group.
    pub fn remove_membership(&self, user_id: &str, group_id: &str) -> io::Result<bool> {
        let conn = crate::lock(&self.conn);
        let rows =
            conn.execute("DELETE FROM group_memberships WHERE user_id = ?1 AND group_id = ?2", [user_id, group_id]).map_err(sql_err("remove membership"))?;
        Ok(rows > 0)
    }

    /// Lists all memberships for a single user.
    pub fn memberships_for_user(&self, user_id: &str) -> io::Result<Vec<MembershipRecord>> {
        memberships(&crate::lock(&self.conn), user_id)
    }

    /// Lists all memberships inside a single group.
    pub fn memberships_for_group(&self, group_id: &str) -> io::Result<Vec<MembershipRecord>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn
            .prepare("SELECT user_id, group_id, role FROM group_memberships WHERE group_id = ?1 ORDER BY user_id ASC")
            .map_err(sql_err("prepare group memberships"))?;
        let rows = stmt.query_map([group_id], row_to_membership).map_err(sql_err("query group memberships"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect group memberships"))
    }

    /// Replaces the browser pool primary root IDs attached to a group.
    pub fn set_group_browsers(&self, group_id: &str, browser_ids: &[String]) -> io::Result<()> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction().map_err(sql_err("start set_group_browsers"))?;
        tx.execute("DELETE FROM group_browsers WHERE group_id = ?1", [group_id]).map_err(sql_err("clear group browsers"))?;
        add_browsers(&tx, group_id, browser_ids)?;
        tx.commit().map_err(sql_err("commit set_group_browsers"))
    }

    /// Attaches one browser pool primary root ID to a group.
    pub fn attach_group_browser(&self, group_id: &str, browser_id: &str) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute("INSERT OR IGNORE INTO group_browsers (group_id, browser_id) VALUES (?1, ?2)", [group_id, browser_id])
            .map_err(sql_err("attach group browser"))?;
        Ok(())
    }

    /// Lists browser pool primary root IDs attached to a group.
    pub fn browsers_for_group(&self, group_id: &str) -> io::Result<Vec<String>> {
        let conn = crate::lock(&self.conn);
        let mut stmt =
            conn.prepare("SELECT browser_id FROM group_browsers WHERE group_id = ?1 ORDER BY browser_id ASC").map_err(sql_err("prepare group browsers"))?;
        let rows = stmt.query_map([group_id], |r| r.get(0)).map_err(sql_err("query group browsers"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect group browsers"))
    }

    /// Returns a map from `group_id` to its attached browser primary root IDs.
    pub fn all_group_browsers(&self) -> io::Result<BTreeMap<String, BTreeSet<String>>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn.prepare("SELECT group_id, browser_id FROM group_browsers").map_err(sql_err("prepare all group browsers"))?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(sql_err("query all group browsers"))?;
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for pair in rows {
            let (group_id, browser_id) = pair.map_err(sql_err("read group browser row"))?;
            out.entry(group_id).or_default().insert(browser_id);
        }
        Ok(out)
    }

    /// Attaches a direct library/music account ID to a group.
    pub fn attach_group_direct_account(&self, group_id: &str, account_id: &str) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute("INSERT OR IGNORE INTO group_direct_accounts (group_id, account_id) VALUES (?1, ?2)", [group_id, account_id])
            .map_err(sql_err("attach group direct account"))?;
        Ok(())
    }

    /// Replaces the direct account IDs attached to a group.
    pub fn set_group_direct_accounts(&self, group_id: &str, account_ids: &[String]) -> io::Result<()> {
        let mut conn = crate::lock(&self.conn);
        let tx = conn.transaction().map_err(sql_err("start set_group_direct_accounts"))?;
        tx.execute("DELETE FROM group_direct_accounts WHERE group_id = ?1", [group_id]).map_err(sql_err("clear group direct accounts"))?;
        for account_id in account_ids {
            tx.execute("INSERT OR IGNORE INTO group_direct_accounts (group_id, account_id) VALUES (?1, ?2)", [group_id, account_id])
                .map_err(sql_err("insert group direct account"))?;
        }
        tx.commit().map_err(sql_err("commit set_group_direct_accounts"))
    }

    /// Removes a direct account binding from all groups (when an account is deleted).
    pub fn remove_direct_account_bindings(&self, account_id: &str) -> io::Result<()> {
        let conn = crate::lock(&self.conn);
        conn.execute("DELETE FROM group_direct_accounts WHERE account_id = ?1", [account_id]).map_err(sql_err("remove direct account bindings"))?;
        Ok(())
    }

    /// Lists direct account IDs attached to a group.
    pub fn direct_accounts_for_group(&self, group_id: &str) -> io::Result<Vec<String>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn
            .prepare("SELECT account_id FROM group_direct_accounts WHERE group_id = ?1 ORDER BY account_id ASC")
            .map_err(sql_err("prepare group direct accounts"))?;
        let rows = stmt.query_map([group_id], |r| r.get(0)).map_err(sql_err("query group direct accounts"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect group direct accounts"))
    }

    /// Returns all groups linked to a given direct account ID.
    pub fn groups_for_direct_account(&self, account_id: &str) -> io::Result<Vec<String>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn
            .prepare("SELECT group_id FROM group_direct_accounts WHERE account_id = ?1 ORDER BY group_id ASC")
            .map_err(sql_err("prepare account groups"))?;
        let rows = stmt.query_map([account_id], |r| r.get(0)).map_err(sql_err("query account groups"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect account groups"))
    }

    /// Returns all groups linked to a given browser primary root ID.
    pub fn groups_for_browser(&self, browser_id: &str) -> io::Result<Vec<String>> {
        let conn = crate::lock(&self.conn);
        let mut stmt =
            conn.prepare("SELECT group_id FROM group_browsers WHERE browser_id = ?1 ORDER BY group_id ASC").map_err(sql_err("prepare browser groups"))?;
        let rows = stmt.query_map([browser_id], |r| r.get(0)).map_err(sql_err("query browser groups"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect browser groups"))
    }

    /// Only stable IDs and roles participate in site confirmations. Order is independent of display names.
    pub(crate) fn browser_managers(&self, browser_id: &str) -> io::Result<Vec<String>> {
        let conn = crate::lock(&self.conn);
        let mut stmt = conn
            .prepare(
                "SELECT id FROM users WHERE disabled=0 AND is_super_admin=1
             UNION SELECT json_array(m.user_id,m.group_id,m.role) FROM group_memberships m
             JOIN users u ON u.id=m.user_id JOIN group_browsers b ON b.group_id=m.group_id
             WHERE b.browser_id=?1 AND u.disabled=0 AND m.role IN ('integrations','group_admin') ORDER BY 1",
            )
            .map_err(sql_err("prepare browser managers"))?;
        let rows = stmt.query_map([browser_id], |r| r.get(0)).map_err(sql_err("query browser managers"))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect browser managers"))
    }

    /// Returns the union of browser primary root IDs visible to `group_ids`.
    pub fn browsers_for_groups(&self, group_ids: &BTreeSet<String>) -> io::Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for group_id in group_ids {
            out.extend(self.browsers_for_group(group_id)?);
        }
        Ok(out)
    }

    /// Returns the union of direct account IDs visible to `group_ids`.
    pub fn direct_accounts_for_groups(&self, group_ids: &BTreeSet<String>) -> io::Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for group_id in group_ids {
            out.extend(self.direct_accounts_for_group(group_id)?);
        }
        Ok(out)
    }
}

pub(super) fn memberships(conn: &rusqlite::Connection, user_id: &str) -> io::Result<Vec<MembershipRecord>> {
    let mut stmt = conn
        .prepare("SELECT user_id, group_id, role FROM group_memberships WHERE user_id = ?1 ORDER BY group_id ASC")
        .map_err(sql_err("prepare user memberships"))?;
    let rows = stmt.query_map([user_id], row_to_membership).map_err(sql_err("query user memberships"))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(sql_err("collect user memberships"))
}

fn add_browsers(tx: &rusqlite::Connection, group_id: &str, browser_ids: &[String]) -> io::Result<()> {
    for browser_id in browser_ids {
        tx.execute("INSERT OR IGNORE INTO group_browsers (group_id, browser_id) VALUES (?1, ?2)", [group_id, browser_id])
            .map_err(sql_err("insert group browser"))?;
    }
    Ok(())
}
