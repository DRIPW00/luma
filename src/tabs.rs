use crate::url_util::{INTERNAL_NEWTAB_URL, display_url, is_secure_url};
use std::time::{Duration, Instant};
use wry::WebView;

pub type TabId = u64;

/// Saved state of a recently closed tab for Ctrl+Shift+T restoration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedTab {
    pub url: String,
    pub title: String,
}

/// Result of attempting to close a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseResult {
    /// Tab closed and another existing tab became active (or stayed active).
    Closed {
        previous_active: TabId,
        new_active: TabId,
    },
    /// It was the last non-empty tab, so it was replaced with a fresh New Tab.
    ReplacedWithNewTab { tab_id: TabId },
    /// It was the sole New Tab; caller can close the window on Ctrl+W if desired.
    LastEmptyTab,
}

/// Represents a browser tab and its lazily-created child WebView.
pub struct Tab {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub favicon: Option<String>,
    pub is_loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_pinned: bool,
    pub is_playing_audio: bool,
    pub is_sleeping: bool,
    pub blocked_count: u64,
    pub youtube_logs: Vec<String>,
    pub nav_seq: u64,
    pub last_failed_url: Option<String>,
    pub zoom_factor: f64,
    pub scroll_x: f64,
    pub scroll_y: f64,
    pub omnibox_draft: Option<String>,
    pub last_active: Instant,
    pub webview: Option<WebView>,
}

impl Tab {
    pub fn new(id: TabId, initial_url: String) -> Self {
        let is_new_tab = initial_url == INTERNAL_NEWTAB_URL;
        Self {
            id,
            title: if is_new_tab {
                "New Tab".to_string()
            } else {
                initial_url.clone()
            },
            url: initial_url,
            favicon: None,
            is_loading: false,
            can_go_back: false,
            can_go_forward: false,
            is_pinned: false,
            is_playing_audio: false,
            is_sleeping: false,
            blocked_count: 0,
            youtube_logs: Vec::new(),
            nav_seq: 0,
            last_failed_url: None,
            zoom_factor: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            omnibox_draft: None,
            last_active: Instant::now(),
            webview: None,
        }
    }

    pub fn display_url(&self) -> (String, bool) {
        display_url(&self.url)
    }

    pub fn is_secure(&self) -> bool {
        is_secure_url(&self.url)
    }

    pub fn is_new_tab(&self) -> bool {
        self.display_url().1
    }
}

/// Manages open tabs, pinned ordering, closed-tab stack, and active selection.
pub struct TabManager {
    tabs: Vec<Tab>,
    active_id: TabId,
    next_id: TabId,
    closed_stack: Vec<ClosedTab>,
}

impl TabManager {
    pub fn new(initial_url: String) -> Self {
        let first_id = 1;
        let first_tab = Tab::new(first_id, initial_url);
        Self {
            tabs: vec![first_tab],
            active_id: first_id,
            next_id: 2,
            closed_stack: Vec::new(),
        }
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_id(&self) -> TabId {
        self.active_id
    }

    pub fn active_tab(&self) -> &Tab {
        self.tabs
            .iter()
            .find(|t| t.id == self.active_id)
            .expect("active tab always exists")
    }

    pub fn active_tab_mut(&mut self) -> &mut Tab {
        let active_id = self.active_id;
        self.tabs
            .iter_mut()
            .find(|t| t.id == active_id)
            .expect("active tab always exists")
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn can_reopen_closed(&self) -> bool {
        !self.closed_stack.is_empty()
    }

    pub fn new_tab(&mut self, initial_url: String, activate: bool) -> TabId {
        let id = self.next_id;
        self.next_id += 1;
        let tab = Tab::new(id, initial_url);

        // Insert after the currently active tab (or right after pinned tabs if active is pinned).
        let active_idx = self
            .tabs
            .iter()
            .position(|t| t.id == self.active_id)
            .unwrap_or(self.tabs.len().saturating_sub(1));
        let pinned_end = self.pinned_count();
        let insert_idx = (active_idx + 1).max(pinned_end).min(self.tabs.len());
        self.tabs.insert(insert_idx, tab);

        if activate {
            self.active_id = id;
            if let Some(t) = self.tab_mut(id) {
                t.last_active = Instant::now();
            }
        }
        id
    }

    pub fn select_tab(&mut self, id: TabId) -> Option<(TabId, TabId)> {
        if !self.tabs.iter().any(|t| t.id == id) {
            return None;
        }
        let prev = self.active_id;
        if let Some(prev_tab) = self.tab_mut(prev) {
            prev_tab.last_active = Instant::now();
        }
        self.active_id = id;
        if let Some(next_tab) = self.tab_mut(id) {
            next_tab.last_active = Instant::now();
        }
        Some((prev, id))
    }

    pub fn select_by_shortcut_index(&mut self, zero_based: usize) -> Option<(TabId, TabId)> {
        if self.tabs.is_empty() {
            return None;
        }
        // Ctrl+9 (zero_based == 8) selects the last tab.
        let target_idx = if zero_based == 8 {
            self.tabs.len() - 1
        } else {
            zero_based.min(self.tabs.len() - 1)
        };
        let target_id = self.tabs[target_idx].id;
        self.select_tab(target_id)
    }

    pub fn cycle_tab(&mut self, delta: isize) -> Option<(TabId, TabId)> {
        if self.tabs.len() <= 1 {
            return None;
        }
        let current = self
            .tabs
            .iter()
            .position(|t| t.id == self.active_id)
            .unwrap_or(0);
        let len = self.tabs.len() as isize;
        let next = ((current as isize + delta).rem_euclid(len)) as usize;
        let next_id = self.tabs[next].id;
        self.select_tab(next_id)
    }

    pub fn close_tab(&mut self, id: TabId) -> Option<(CloseResult, Option<Tab>)> {
        let idx = self.tabs.iter().position(|t| t.id == id)?;

        if self.tabs.len() == 1 {
            let (url, title, old_wv) = {
                let sole = &mut self.tabs[0];
                if sole.is_new_tab() {
                    return Some((CloseResult::LastEmptyTab, None));
                }
                (sole.url.clone(), sole.title.clone(), sole.webview.take())
            };
            self.push_closed(&url, &title);
            let mut dropped_holder = Tab::new(0, INTERNAL_NEWTAB_URL.to_string());
            dropped_holder.webview = old_wv;

            let fresh_id = self.next_id;
            self.next_id += 1;
            self.tabs[0] = Tab::new(fresh_id, INTERNAL_NEWTAB_URL.to_string());
            self.active_id = fresh_id;
            return Some((
                CloseResult::ReplacedWithNewTab { tab_id: fresh_id },
                Some(dropped_holder),
            ));
        }

        let prev_active = self.active_id;
        let removed = self.tabs.remove(idx);
        self.push_closed(&removed.url, &removed.title);

        if prev_active == id {
            let new_idx = idx.min(self.tabs.len() - 1);
            self.active_id = self.tabs[new_idx].id;
            self.tabs[new_idx].last_active = Instant::now();
        }

        Some((
            CloseResult::Closed {
                previous_active: prev_active,
                new_active: self.active_id,
            },
            Some(removed),
        ))
    }

    pub fn close_other_tabs(&mut self, keep_id: TabId) -> Vec<Tab> {
        if !self.tabs.iter().any(|t| t.id == keep_id) {
            return Vec::new();
        }
        let mut removed = Vec::new();
        let mut to_push = Vec::new();
        let mut kept = Vec::with_capacity(self.tabs.len());
        for tab in self.tabs.drain(..) {
            if tab.id == keep_id || tab.is_pinned {
                kept.push(tab);
            } else {
                to_push.push((tab.url.clone(), tab.title.clone()));
                removed.push(tab);
            }
        }
        self.tabs = kept;
        for (url, title) in to_push {
            self.push_closed(&url, &title);
        }
        if !self.tabs.iter().any(|t| t.id == self.active_id) {
            self.active_id = keep_id;
        }
        removed
    }

    pub fn reopen_closed_tab(&mut self) -> Option<TabId> {
        let closed = self.closed_stack.pop()?;
        let id = self.new_tab(closed.url, true);
        if let Some(tab) = self.tab_mut(id) {
            tab.title = closed.title;
        }
        Some(id)
    }

    pub fn duplicate_tab(&mut self, id: TabId) -> Option<TabId> {
        let source = self.tab(id)?;
        let url = source.url.clone();
        let title = source.title.clone();
        let favicon = source.favicon.clone();
        let new_id = self.new_tab(url, true);
        if let Some(tab) = self.tab_mut(new_id) {
            tab.title = title;
            tab.favicon = favicon;
        }
        Some(new_id)
    }

    pub fn toggle_pin(&mut self, id: TabId) -> Option<bool> {
        let idx = self.tabs.iter().position(|t| t.id == id)?;
        let mut tab = self.tabs.remove(idx);
        tab.is_pinned = !tab.is_pinned;
        let pinned_now = tab.is_pinned;

        let target_idx = self.pinned_count();
        self.tabs.insert(target_idx, tab);
        Some(pinned_now)
    }

    pub fn reorder_tab(&mut self, id: TabId, to_index: usize) -> bool {
        let Some(from_idx) = self.tabs.iter().position(|t| t.id == id) else {
            return false;
        };
        let is_pinned = self.tabs[from_idx].is_pinned;
        let pinned_count = self.pinned_count();

        let (min_idx, max_idx) = if is_pinned {
            (0, pinned_count.saturating_sub(1))
        } else {
            (pinned_count, self.tabs.len().saturating_sub(1))
        };

        let clamped = to_index.clamp(min_idx, max_idx);
        if clamped == from_idx {
            return false;
        }
        let tab = self.tabs.remove(from_idx);
        self.tabs.insert(clamped, tab);
        true
    }

    pub fn restore_session_tabs(&mut self, saved: &[crate::storage::SavedSessionTab]) {
        if saved.is_empty() {
            return;
        }
        let mut restored = Vec::with_capacity(saved.len());
        let mut first_id = None;
        let mut active_id = None;
        for entry in saved {
            let trimmed = entry.url.trim();
            let lower = trimmed.to_ascii_lowercase();
            let safe_url = if lower.starts_with("https://")
                || lower.starts_with("http://")
                || lower.starts_with("lumen://")
                || lower == "about:blank"
            {
                trimmed.to_string()
            } else {
                INTERNAL_NEWTAB_URL.to_string()
            };
            let id = self.next_id;
            self.next_id += 1;
            if first_id.is_none() {
                first_id = Some(id);
            }
            let mut tab = Tab::new(id, safe_url);
            if !entry.title.trim().is_empty() {
                tab.title = entry.title.clone();
            }
            tab.is_pinned = entry.is_pinned;
            if entry.is_active && active_id.is_none() {
                active_id = Some(id);
            }
            restored.push(tab);
        }
        // Keep pinned tabs ordered before unpinned tabs.
        restored.sort_by_key(|t| !t.is_pinned);
        self.tabs = restored;
        self.active_id = active_id.or(first_id).unwrap_or(1);
        self.closed_stack.clear();
    }

    pub fn sleep_candidates(&self, now: Instant, timeout: Duration) -> Vec<TabId> {
        self.tabs
            .iter()
            .filter(|t| {
                t.id != self.active_id
                    && t.webview.is_some()
                    && !t.is_sleeping
                    && !t.is_playing_audio
                    && !t.is_new_tab()
                    && now.saturating_duration_since(t.last_active) >= timeout
            })
            .map(|t| t.id)
            .collect()
    }

    fn pinned_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.is_pinned).count()
    }

    fn push_closed(&mut self, url: &str, title: &str) {
        if crate::url_util::display_url(url).1 {
            return;
        }
        self.closed_stack.push(ClosedTab {
            url: url.to_string(),
            title: title.to_string(),
        });
        if self.closed_stack.len() > 25 {
            self.closed_stack.remove(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_switches_closes_and_reopens_tabs() {
        let mut mgr = TabManager::new(INTERNAL_NEWTAB_URL.to_string());
        let t1 = mgr.active_id();
        let t2 = mgr.new_tab("https://example.com".to_string(), true);
        let t3 = mgr.new_tab("https://rust-lang.org".to_string(), true);
        assert_eq!(mgr.tabs().len(), 3);
        assert_eq!(mgr.active_id(), t3);

        let (res, _) = mgr.close_tab(t2).expect("tab 2 closed");
        assert!(matches!(res, CloseResult::Closed { new_active, .. } if new_active == t3));
        assert!(mgr.can_reopen_closed());

        let reopened = mgr.reopen_closed_tab().expect("reopened");
        assert_eq!(mgr.active_id(), reopened);
        assert_eq!(mgr.active_tab().url, "https://example.com");
        assert_eq!(mgr.tabs().len(), 3);
        assert_eq!(mgr.tabs()[0].id, t1);
    }

    #[test]
    fn pinning_groups_tabs_at_top_and_respects_reorder_bounds() {
        let mut mgr = TabManager::new("https://a.com".to_string());
        let a = mgr.active_id();
        let b = mgr.new_tab("https://b.com".to_string(), true);
        let c = mgr.new_tab("https://c.com".to_string(), true);

        assert_eq!(mgr.toggle_pin(c), Some(true));
        assert_eq!(mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(), vec![c, a, b]);

        // Unpinned tab `b` cannot be dragged above pinned tab `c`.
        assert!(mgr.reorder_tab(b, 0));
        assert_eq!(mgr.tabs().iter().map(|t| t.id).collect::<Vec<_>>(), vec![c, b, a]);
    }

    #[test]
    fn duplicate_and_cycle_work() {
        let mut mgr = TabManager::new("https://one.dev".to_string());
        let one = mgr.active_id();
        let dup = mgr.duplicate_tab(one).expect("duplicated");
        assert_eq!(mgr.tabs().len(), 2);
        assert_eq!(mgr.active_id(), dup);
        assert_eq!(mgr.active_tab().url, "https://one.dev");

        let (_, next) = mgr.cycle_tab(1).expect("cycled");
        assert_eq!(next, one);
    }
}
