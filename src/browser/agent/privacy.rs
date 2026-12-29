//! The desktop queue owns all policy transitions. Only the trunk can authorize
//! dispatch, after checking the current scope and taking the pool's lane locks.
use super::invalid;
use crate::{
    auth::session::{generate_token, hash_token},
    browser::sites::{Action, Change, Mode, Phase, Report, Request, Scope, Setting, covers, valid_domain},
    stamp::Stamp,
    store::site_data,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    version: u8,
    generation: String,
    #[serde(skip)]
    interaction: u64,
    #[serde(skip)]
    clock: Option<(tokio::time::Instant, i64)>,
    rules: BTreeMap<String, Rule>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    revision: String,
    mode: Mode,
    minutes: Option<i64>,
    due: Option<i64>,
    armed: bool,
    phase: Phase,
    operation: String,
}

fn nonce() -> io::Result<String> {
    Ok(generate_token().map_err(io::Error::other)?.0)
}

impl Rule {
    fn new(scope: &Scope) -> Self {
        Self { revision: scope.revision.clone(), mode: Mode::Manual, minutes: None, due: None, armed: false, phase: Phase::Ready, operation: String::new() }
    }

    fn set(&mut self, change: &Change, now: i64, open: bool) -> io::Result<()> {
        self.operation = nonce()?;
        self.phase = Phase::Ready;
        if change.action == Action::Forget {
            self.phase = Phase::Waiting;
            return Ok(());
        }
        self.mode = match change.action {
            Action::OnClose => Mode::OnClose,
            Action::Inactive if matches!(change.minutes, Some(1..=525600)) => Mode::Inactive,
            Action::Manual => Mode::Manual,
            _ => return Err(invalid()),
        };
        self.armed = self.mode == Mode::OnClose && open;
        self.minutes = change.minutes.filter(|_| self.mode == Mode::Inactive);
        self.due = self.minutes.map(|m| now + m * 60);
        Ok(())
    }

    fn due(&self, now: i64, open: bool) -> bool {
        self.phase == Phase::Waiting || (matches!(self.phase, Phase::Ready | Phase::Cleared) && ((self.armed && !open) || self.due.is_some_and(|at| at <= now)))
    }

    fn renew(&mut self, now: i64) -> bool {
        let Some(minutes) = self.minutes else { return false };
        if !matches!(self.phase, Phase::Ready | Phase::Cleared) || self.due == Some(now + minutes * 60) {
            return false;
        }
        self.due = Some(now + minutes * 60);
        self.phase = Phase::Ready;
        true
    }

    fn finish(&mut self, success: bool) {
        self.phase = if success { Phase::Cleared } else { Phase::Attention };
        self.armed = false;
        self.due = None;
    }
}

impl Journal {
    pub(super) fn load() -> io::Result<Self> {
        let mut journal: Self = site_data::load()?.unwrap_or(Self { version: 1, generation: nonce()?, interaction: 0, clock: None, rules: BTreeMap::new() });
        journal.interaction = getrandom::u64().map_err(io::Error::other)?;
        if journal.version != 1 || journal.rules.len() > 32 {
            return Err(invalid());
        }
        for (domain, rule) in &mut journal.rules {
            if !valid_domain(domain)
                || (rule.mode == Mode::Inactive) != matches!(rule.minutes, Some(1..=525600))
                || (rule.mode != Mode::OnClose && rule.armed)
                || (rule.mode != Mode::Inactive && rule.due.is_some())
            {
                return Err(invalid());
            }
            if rule.phase == Phase::Running {
                rule.finish(false);
            }
        }
        Ok(journal)
    }

    fn preview(&self, scope: &Scope) -> String {
        let operation = self.rules.get(&scope.domain).map_or("", |r| r.operation.as_str());
        hash_token(&format!("{}:{}:{}:{operation}", self.generation, self.interaction, scope.revision))
    }

    /// Dropped integrations must never inherit an old schedule when reinstalled.
    fn reconcile(&mut self, sites: &[Scope]) -> bool {
        let before = self.rules.len();
        let mut suspended = false;
        self.rules.retain(|d, rule| {
            let Some(scope) = sites.iter().find(|s| d == &s.domain) else { return false };
            if rule.revision != scope.revision {
                *rule = Rule::new(scope);
                rule.phase = Phase::Attention;
                suspended = true;
            }
            true
        });
        suspended || before != self.rules.len()
    }

    pub(super) fn report(&self, request: &Request, open: bool) -> Report {
        let settings = request
            .sites
            .iter()
            .map(|s| {
                let default = Rule::new(s);
                let rule = self.rules.get(&s.domain).unwrap_or(&default);
                let phase = if rule.revision != s.revision {
                    Phase::Attention
                } else if rule.due(request.now, open) {
                    Phase::Waiting
                } else {
                    rule.phase
                };
                Setting { id: s.id.clone(), preview: self.preview(s), mode: rule.mode, minutes: rule.minutes, due: rule.due, phase }
            })
            .collect();
        let protected = std::env::var("OPRY_WEB_GATEWAY").is_ok_and(|v| v == "1");
        let attention =
            self.rules.iter().any(|(domain, r)| r.phase == Phase::Attention || !request.sites.iter().any(|s| &s.domain == domain && s.revision == r.revision));
        Report { settings, protected, attention }
    }

    /// Two processes on the same host can agree on the wrong wall time after a clock step.
    fn suspend_on_clock_step(&mut self, now: i64) -> bool {
        let Some((tick, wall)) = self.clock.replace((tokio::time::Instant::now(), now)) else { return false };
        if wall.saturating_add(tick.elapsed().as_secs() as i64).abs_diff(now) <= 30 {
            return false;
        }
        self.interaction = self.interaction.wrapping_add(1);
        let mut changed = false;
        for rule in self.rules.values_mut().filter(|r| r.due.is_some()) {
            rule.finish(false);
            changed = true;
        }
        changed
    }

    pub(super) fn apply(&mut self, request: &Request, open: bool) -> io::Result<Option<String>> {
        if request.now.abs_diff(Stamp::now().0) > 30 || request.now < 1_700_000_000 {
            return Err(invalid());
        }
        if self.suspend_on_clock_step(request.now) {
            site_data::save(self)?;
        }
        if request.change.is_none() && self.reconcile(&request.sites) {
            site_data::save(self)?;
        }
        if let Some(change) = &request.change {
            let scope = request.sites.iter().find(|s| s.id == change.id).ok_or_else(invalid)?;
            if request.execute || !change.confirm || !valid_domain(&scope.domain) || change.preview != self.preview(scope) {
                return Err(invalid());
            }
            let rule = self.rules.entry(scope.domain.clone()).or_insert_with(|| Rule::new(scope));
            if rule.revision != scope.revision {
                *rule = Rule::new(scope);
            }
            rule.set(change, request.now, open)?;
            site_data::save(self)?;
        }
        if request.execute {
            for scope in &request.sites {
                let Some(rule) = self.rules.get_mut(&scope.domain) else { continue };
                if rule.revision == scope.revision && rule.due(request.now, open) {
                    rule.operation = nonce()?;
                    rule.phase = Phase::Running;
                    site_data::save(self)?;
                    return Ok(Some(scope.domain.clone()));
                }
            }
        }
        Ok(None)
    }

    pub(super) fn finish(&mut self, domain: &str, success: bool) -> io::Result<()> {
        self.rules.get_mut(domain).ok_or_else(invalid)?.finish(success);
        site_data::save(self)
    }

    /// The dirty marker is written before launching Chrome. It survives a forced stop.
    pub(super) fn opening(&mut self) -> io::Result<()> {
        let now = Stamp::now().0;
        if self.rules.values().any(|r| r.due(now, false) || matches!(r.phase, Phase::Running | Phase::Attention)) {
            return Err(invalid());
        }
        let mut dirty = false;
        for rule in self.rules.values_mut().filter(|r| r.mode == Mode::OnClose) {
            rule.armed = true;
            rule.phase = Phase::Ready;
            dirty = true;
        }
        if dirty {
            site_data::save(self)?;
        }
        Ok(())
    }

    pub(super) fn interaction(&mut self) -> io::Result<()> {
        self.interaction = self.interaction.wrapping_add(1);
        let mut changed = false;
        for rule in self.rules.values_mut() {
            if rule.phase == Phase::Waiting {
                rule.finish(false);
                changed = true;
            }
        }
        if changed {
            site_data::save(self)?;
        }
        Ok(())
    }

    pub(super) fn tracking(&self) -> bool {
        self.rules.values().any(|r| r.mode == Mode::Inactive || r.phase == Phase::Cleared)
    }

    pub(super) fn touch(&mut self, address: &str) -> io::Result<()> {
        let Ok(uri) = address.parse::<axum::http::Uri>() else { return Ok(()) };
        let Some(host) = uri.host() else { return Ok(()) };
        if let Some((_, rule)) = self.rules.iter_mut().find(|(d, _)| covers(d, host)) {
            if rule.renew(Stamp::now().0) {
                return site_data::save(self);
            }
            if rule.phase == Phase::Cleared {
                rule.phase = Phase::Ready;
                site_data::save(self)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_input_and_changed_access_invalidate_a_confirmation() -> io::Result<()> {
        let mut scope = Scope { id: "library".into(), domain: "one.test".into(), revision: "a".into() };
        let mut journal = Journal { version: 1, generation: nonce()?, interaction: 1, clock: None, rules: BTreeMap::new() };
        let first = journal.preview(&scope);
        journal.interaction()?;
        assert_ne!(first, journal.preview(&scope));
        let mut rule = Rule::new(&scope);
        rule.phase = Phase::Waiting;
        journal.rules.insert(scope.domain.clone(), rule);
        scope.revision = "b".into();
        assert!(journal.reconcile(&[scope]));
        assert!(!journal.rules["one.test"].due(i64::MAX, false));
        assert!(journal.rules["one.test"].phase == Phase::Attention);
        assert!(journal.reconcile(&[]) && journal.rules.is_empty());
        Ok(())
    }
    #[tokio::test(start_paused = true)]
    async fn clock_step_suspends_deletion_even_if_both_processes_agree() -> io::Result<()> {
        let scope = Scope { id: "library".into(), domain: "one.test".into(), revision: "a".into() };
        for jump in [-300, 3600] {
            let mut journal = Journal { version: 1, generation: nonce()?, interaction: 1, clock: None, rules: BTreeMap::new() };
            let mut rule = Rule::new(&scope);
            rule.mode = Mode::Inactive;
            rule.minutes = Some(1);
            rule.due = Some(60);
            journal.rules.insert(scope.domain.clone(), rule);
            assert!(!journal.suspend_on_clock_step(0));
            tokio::time::advance(std::time::Duration::from_secs(3)).await;
            assert!(!journal.suspend_on_clock_step(3));
            assert!(journal.suspend_on_clock_step(3 + jump));
            assert!(journal.rules["one.test"].phase == Phase::Attention);
            assert!(!journal.rules["one.test"].due(i64::MAX, false));
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn manual_cancels_and_inactivity_renews_only_on_use() -> io::Result<()> {
        let scope = Scope { id: "library".into(), domain: "one.test".into(), revision: "a".into() };
        let mut rule = Rule::new(&scope);
        let mut change = Change { id: scope.id.clone(), preview: String::new(), confirm: true, action: Action::Inactive, minutes: Some(1) };
        let epoch = tokio::time::Instant::now();
        let now = || epoch.elapsed().as_secs() as i64;
        let advance = |secs| tokio::time::advance(std::time::Duration::from_secs(secs));
        assert!(!rule.due(i64::MAX, false));
        rule.set(&change, now(), false)?;
        advance(59).await;
        assert!(!rule.due(now(), true));
        assert!(rule.renew(now()));
        advance(1).await;
        assert!(!rule.due(now(), false));
        advance(59).await;
        assert!(rule.due(now(), false));
        advance(1).await;
        assert!(rule.due(now(), true));
        change.action = Action::Manual;
        rule.set(&change, now(), false)?;
        assert!(!rule.due(i64::MAX, false) && rule.due.is_none());
        change.action = Action::OnClose;
        rule.set(&change, now(), true)?;
        assert!(!rule.due(now(), true) && rule.due(now(), false));
        rule.finish(true);
        assert!(!rule.due(now(), false));
        Ok(())
    }
}
