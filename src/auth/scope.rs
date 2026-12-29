//! Server-side role, group, browser, direct-account, and speaker authorization helpers.

use std::collections::BTreeSet;

use axum::http::StatusCode;

use super::Principal;
use crate::api::Problem;
use crate::browser::{ROOT, primary_root_of};
use crate::store::db::{DEFAULT_GROUP_ID, Db};
use crate::trunk::Trunk;

/// Returns `403 Forbidden` unless the caller is a `SuperAdmin` (or `LocalOwner`/`PrivateApi`).
pub fn require_super_admin(principal: &Principal) -> Result<(), Problem> {
    if principal.is_super_admin() { Ok(()) } else { Err(Problem::new(StatusCode::FORBIDDEN, "Only a super admin can do that.")) }
}

/// Returns `403 Forbidden` unless the caller can manage integrations in at least one group.
pub fn require_any_integrations(principal: &Principal) -> Result<(), Problem> {
    if principal.can_manage_any_integrations() {
        Ok(())
    } else {
        Err(Problem::new(StatusCode::FORBIDDEN, "Your account does not have Integrations permission."))
    }
}

/// Returns `403 Forbidden` unless the caller can view the browser pool owning `root_id`.
pub fn require_see_browser(principal: &Principal, db: &Db, root_id: &str) -> Result<(), Problem> {
    if can_see_browser(principal, db, root_id) { Ok(()) } else { Err(Problem::new(StatusCode::FORBIDDEN, "That browser belongs to another household group.")) }
}

/// Returns `403 Forbidden` unless the caller has `Integrations` (or higher) on `root_id`'s browser pool.
pub fn require_manage_browser(principal: &Principal, db: &Db, root_id: &str) -> Result<(), Problem> {
    if can_manage_browser(principal, db, root_id) {
        Ok(())
    } else {
        Err(Problem::new(StatusCode::FORBIDDEN, "You need Integrations permission for this group's browser."))
    }
}

/// Returns `403 Forbidden` unless the caller can view direct account `account_id`.
pub fn require_see_direct_account(principal: &Principal, db: &Db, account_id: &str) -> Result<(), Problem> {
    if can_see_direct_account(principal, db, account_id) {
        Ok(())
    } else {
        Err(Problem::new(StatusCode::FORBIDDEN, "That account belongs to another household group."))
    }
}

/// Returns `403 Forbidden` unless the caller can manage direct account `account_id`.
pub fn require_manage_direct_account(principal: &Principal, db: &Db, account_id: &str) -> Result<(), Problem> {
    if can_manage_direct_account(principal, db, account_id) {
        Ok(())
    } else {
        Err(Problem::new(StatusCode::FORBIDDEN, "You need Integrations permission for that account's group."))
    }
}

/// Whether `principal` may view (browse/listen/control) browser root `root_id`.
pub fn can_see_browser(principal: &Principal, db: &Db, root_id: &str) -> bool {
    let Some(groups) = principal.visible_groups() else {
        return true;
    };
    let primary = primary_root_of(root_id).unwrap_or_else(|| ROOT.to_owned());
    db.browsers_for_groups(&groups).is_ok_and(|allowed| allowed.contains(&primary))
}

/// Whether `principal` may operate/configure browser root `root_id` (`Integrations` or higher in its group).
pub fn can_manage_browser(principal: &Principal, db: &Db, root_id: &str) -> bool {
    let Some(groups) = principal.integration_groups() else {
        return true;
    };
    let primary = primary_root_of(root_id).unwrap_or_else(|| ROOT.to_owned());
    db.browsers_for_groups(&groups).is_ok_and(|allowed| allowed.contains(&primary))
}

/// Whether `principal` may see direct library/music account `account_id`.
pub fn can_see_direct_account(principal: &Principal, db: &Db, account_id: &str) -> bool {
    let Some(groups) = principal.visible_groups() else {
        return true;
    };
    db.direct_accounts_for_groups(&groups).is_ok_and(|allowed| allowed.contains(account_id))
}

/// Whether `principal` may manage direct library/music account `account_id`.
pub fn can_manage_direct_account(principal: &Principal, db: &Db, account_id: &str) -> bool {
    let Some(groups) = principal.integration_groups() else {
        return true;
    };
    db.direct_accounts_for_groups(&groups).is_ok_and(|allowed| allowed.contains(account_id))
}

/// Returns the browser primary roots visible to `principal` (`None` = unrestricted).
pub fn visible_browsers(principal: &Principal, db: &Db) -> Option<BTreeSet<String>> {
    let groups = principal.visible_groups()?;
    Some(db.browsers_for_groups(&groups).unwrap_or_default())
}

/// Returns the direct account IDs visible to `principal` (`None` = unrestricted).
pub fn visible_direct_accounts(principal: &Principal, db: &Db) -> Option<BTreeSet<String>> {
    let groups = principal.visible_groups()?;
    Some(db.direct_accounts_for_groups(&groups).unwrap_or_default())
}

/// Whether `principal` may see a browser title/branch (`id`) via its browser pool.
pub fn can_see_branch(principal: &Principal, trunk: &Trunk, branch_id: &str) -> bool {
    if principal.is_super_admin() {
        return true;
    }
    let Some((root_id, title)) = trunk.branch_source(branch_id) else {
        return false;
    };
    if title {
        can_see_browser(principal, trunk.db(), &root_id)
    } else {
        primary_root_of(&root_id).is_some() && can_manage_browser(principal, trunk.db(), &root_id)
    }
}

/// Whether `principal` may see a direct recording (`book_id`) via any of its holding accounts.
pub fn can_see_direct_book(principal: &Principal, trunk: &Trunk, book_id: &str) -> bool {
    let Some(allowed) = visible_direct_accounts(principal, trunk.db()) else {
        return true;
    };
    trunk.direct_book_accounts(book_id).iter().any(|acc| allowed.contains(acc))
}

/// Whether `principal` may see speaker `speaker_key` (LAN IP or `ctrl:<controller>:<id>`).
///
/// - `SuperAdmin` sees every speaker.
/// - If explicit grants exist for `speaker_key`, caller must belong to at least one granted group.
/// - If NO explicit grants have been configured for `speaker_key` yet, members of the default
///   household group (`"default"`) see it for backwards compatibility.
pub fn can_see_speaker(principal: &Principal, db: &Db, speaker_key: &str) -> bool {
    let Some(groups) = principal.visible_groups() else {
        return true;
    };
    let granted = db.groups_for_speaker(speaker_key).unwrap_or_default();
    if granted.is_empty() { groups.contains(DEFAULT_GROUP_ID) } else { granted.iter().any(|g| groups.contains(g)) }
}

/// Returns whether a playing title (`branch_id` or direct `book_id`) belongs to `principal`'s visible groups.
pub fn can_see_playing_item(principal: &Principal, trunk: &Trunk, item_id: &str) -> bool {
    if principal.is_super_admin() {
        return true;
    }
    if trunk.branch_home_root(item_id).is_some() {
        return can_see_branch(principal, trunk, item_id);
    }
    can_see_direct_book(principal, trunk, item_id)
}

/// Resolves which group a newly connected direct account should be attached to for `principal`.
pub fn pick_target_group(principal: &Principal, db: &Db, requested: Option<&str>) -> Result<String, Problem> {
    if let Some(group_id) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if db.group_by_id(group_id).ok().flatten().is_none() {
            return Err(Problem::new(StatusCode::NOT_FOUND, "Unknown household group."));
        }
        if !principal.can_manage_integrations_in(group_id) {
            return Err(Problem::new(StatusCode::FORBIDDEN, "You cannot add integrations to that group."));
        }
        return Ok(group_id.to_owned());
    }
    match principal.integration_groups() {
        None => Ok(DEFAULT_GROUP_ID.to_owned()),
        Some(groups) if groups.len() == 1 => Ok(groups.into_iter().next().unwrap_or_else(|| DEFAULT_GROUP_ID.to_owned())),
        Some(groups) if groups.is_empty() => Err(Problem::new(StatusCode::FORBIDDEN, "Your account does not have Integrations permission.")),
        Some(_) => Err(Problem::new(StatusCode::BAD_REQUEST, "Choose which group this account belongs to.")),
    }
}
