use std::sync::Arc;

use crate::schema::{Build, Os, Pack, Tweak};
use crate::select::{Selection, Tier};
use crate::tui::model;

pub struct TweakList {
    pub packs: Arc<Vec<Pack>>,
    pub os: Option<Os>,
    pub build: Option<Build>,
    pub selection: Selection,
    pub category: usize,
    pub cursor: usize,
    not_applicable: &'static str,
}

impl TweakList {
    pub fn new(
        packs: Arc<Vec<Pack>>,
        os: Option<Os>,
        build: Option<Build>,
        not_applicable: &'static str,
    ) -> TweakList {
        return TweakList {
            packs,
            os,
            build,
            selection: Selection::new(),
            category: 0,
            cursor: 0,
            not_applicable,
        };
    }

    pub fn rows(&self) -> Vec<model::Row> {
        return self.rows_for(self.category);
    }

    pub fn rows_for(&self, category: usize) -> Vec<model::Row> {
        return match self.packs.get(category) {
            Some(pack) => model::rows(pack),
            None => Vec::new(),
        };
    }

    pub fn selectable(&self, tweak: &Tweak) -> bool {
        return model::selectable(tweak, self.os, self.build);
    }

    fn selectable_at(&self, tweak: usize) -> bool {
        return self
            .packs
            .get(self.category)
            .and_then(|pack| pack.tweak.get(tweak))
            .is_some_and(|entry| self.selectable(entry));
    }

    pub fn hovered(&self) -> Option<(usize, usize)> {
        return match self.rows().get(self.cursor) {
            Some(model::Row::Tweak(tweak)) => Some((self.category, *tweak)),
            _ => None,
        };
    }

    pub fn set_category(&mut self, index: usize) {
        let max = self.packs.len().saturating_sub(1);
        self.category = index.min(max);
        let rows = self.rows();
        self.cursor = rows
            .iter()
            .position(|row| match row {
                model::Row::Tweak(tweak) => self.selectable_at(*tweak),
                model::Row::Group(_) => false,
            })
            .unwrap_or(0);
    }

    pub fn move_category(&mut self, delta: i32) {
        if self.packs.is_empty() {
            return;
        }
        let next = (self.category as i64 + delta as i64)
            .clamp(0, self.packs.len() as i64 - 1) as usize;
        self.set_category(next);
    }

    pub fn next_category(&mut self, forward: bool) {
        if self.packs.is_empty() {
            return;
        }
        let next = if forward {
            (self.category + 1) % self.packs.len()
        } else {
            (self.category + self.packs.len() - 1) % self.packs.len()
        };
        self.set_category(next);
    }

    pub fn move_cursor(&mut self, delta: i32) {
        let positions: Vec<usize> = self
            .rows()
            .iter()
            .enumerate()
            .filter(|(_, row)| matches!(row, model::Row::Tweak(_)))
            .map(|(index, _)| index)
            .collect();
        if positions.is_empty() {
            self.cursor = 0;
            return;
        }
        let current = positions.iter().position(|&pos| pos >= self.cursor).unwrap_or(0);
        let next = (current as i64 + delta as i64).clamp(0, positions.len() as i64 - 1);
        self.cursor = positions[next as usize];
    }

    pub fn jump_top(&mut self) {
        if let Some(position) = self
            .rows()
            .iter()
            .position(|row| matches!(row, model::Row::Tweak(_)))
        {
            self.cursor = position;
        }
    }

    pub fn jump_bottom(&mut self) {
        if let Some(position) = self
            .rows()
            .iter()
            .rposition(|row| matches!(row, model::Row::Tweak(_)))
        {
            self.cursor = position;
        }
    }

    pub fn next_group(&mut self, forward: bool) {
        let rows = self.rows();
        let headers: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| matches!(row, model::Row::Group(_)))
            .map(|(index, _)| index)
            .collect();
        let header = if forward {
            headers.iter().copied().find(|&index| index > self.cursor)
        } else {
            let before = headers.partition_point(|&index| index < self.cursor);
            before.checked_sub(2).map(|index| headers[index])
        };
        if let Some(index) = header
            && let Some(tweak) = rows
                .iter()
                .enumerate()
                .skip(index + 1)
                .find(|(_, row)| matches!(row, model::Row::Tweak(_)))
                .map(|(position, _)| position)
        {
            self.cursor = tweak;
        }
    }

    pub fn category_selected(&self, category: usize) -> (usize, usize) {
        let Some(pack) = self.packs.get(category) else {
            return (0, 0);
        };
        let selected = pack
            .tweak
            .iter()
            .filter(|tweak| self.selection.contains(&tweak.id))
            .count();
        return (selected, pack.tweak.len());
    }

    pub fn toggle_hovered(&mut self) -> Option<String> {
        let Some((category, tweak_index)) = self.hovered() else {
            return None;
        };
        let Some(pack) = self.packs.get(category) else {
            return None;
        };
        let Some(tweak) = pack.tweak.get(tweak_index) else {
            return None;
        };
        if !self.selectable(tweak) {
            return Some(String::from(self.not_applicable));
        }
        let id = tweak.id.clone();
        if self.selection.contains(&id) {
            self.selection.select_tweak(&id, false);
            return None;
        }
        let conflicts = crate::select::conflicts_with(&self.packs, &self.selection, &id);
        for other in &conflicts {
            self.selection.select_tweak(other, false);
        }
        self.selection.select_tweak(&id, true);
        if !conflicts.is_empty() {
            return Some(format!(
                "Selected {id} and turned off {}.",
                conflicts.join(", ")
            ));
        }
        return None;
    }

    pub fn toggle_category(&mut self) -> String {
        let Some(pack) = self.packs.get(self.category) else {
            return String::new();
        };
        let title = pack.meta.title.clone();
        let ids: Vec<String> = pack
            .tweak
            .iter()
            .filter(|tweak| self.selectable(tweak))
            .map(|tweak| tweak.id.clone())
            .collect();
        let selected = ids.iter().filter(|id| self.selection.contains(id)).count();
        let on = model::select_all_mode(selected, ids.len());
        for id in &ids {
            if on {
                for other in crate::select::conflicts_with(&self.packs, &self.selection, id) {
                    self.selection.select_tweak(&other, false);
                }
            }
            self.selection.select_tweak(id, on);
        }
        return format!("{} {title}", if on { "Selected" } else { "Cleared" });
    }

    pub fn toggle_all(&mut self) -> String {
        let mut ids = Vec::new();
        for pack in self.packs.iter() {
            for tweak in &pack.tweak {
                if self.selectable(tweak) {
                    ids.push(tweak.id.clone());
                }
            }
        }
        let selected = ids.iter().filter(|id| self.selection.contains(id)).count();
        let on = model::select_all_mode(selected, ids.len());
        for id in &ids {
            if on {
                for other in crate::select::conflicts_with(&self.packs, &self.selection, id) {
                    self.selection.select_tweak(&other, false);
                }
            }
            self.selection.select_tweak(id, on);
        }
        return String::from(if on {
            "Selected every tweak"
        } else {
            "Cleared every tweak"
        });
    }

    pub fn apply_preset(&mut self, tier: Tier) -> String {
        if self.active_tier() == Some(tier) {
            self.selection = Selection::new();
            return format!("{} cleared", model::tier_button(tier));
        }
        self.selection.apply_preset(&self.packs, tier, true);
        self.prune_unselectable();
        let hint = model::preset_hint(&self.packs, self.os, self.build, tier);
        return format!("{hint} selected");
    }

    pub fn prune_unselectable(&mut self) {
        for pack in self.packs.iter() {
            for tweak in &pack.tweak {
                if !self.selectable(tweak) && self.selection.contains(&tweak.id) {
                    self.selection.select_tweak(&tweak.id, false);
                }
            }
        }
    }

    pub fn set_target(&mut self, os: Option<Os>, build: Option<Build>) {
        self.os = os;
        self.build = build;
        self.prune_unselectable();
    }

    pub fn active_tier(&self) -> Option<Tier> {
        return model::active_tier(&self.packs, &self.selection, self.os, self.build);
    }
}
