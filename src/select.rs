use std::collections::HashSet;

use crate::schema::{Pack, Preset, Tweak};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Min,
    Std,
    Max,
}

pub struct Selection {
    ids: Vec<String>,
    index: HashSet<String>,
}

impl Selection {
    pub fn new() -> Selection {
        return Selection {
            ids: Vec::new(),
            index: HashSet::new(),
        };
    }

    pub fn toggle(&mut self, id: &str) {
        if !self.index.remove(id) {
            self.ids.push(id.to_string());
            self.index.insert(id.to_string());
            return;
        }
        self.ids.retain(|existing| existing != id);
    }

    pub fn contains(&self, id: &str) -> bool {
        return self.index.contains(id);
    }

    pub fn is_empty(&self) -> bool {
        return self.ids.is_empty();
    }

    pub fn ids(&self) -> Vec<String> {
        return self.ids.clone();
    }

    pub fn select_tweak(&mut self, id: &str, on: bool) {
        if on {
            if !self.index.contains(id) {
                self.ids.push(id.to_string());
                self.index.insert(id.to_string());
            }
            return;
        }
        if self.index.remove(id) {
            self.ids.retain(|existing| existing != id);
        }
    }

    pub fn select_category(&mut self, packs: &[Pack], category_id: &str, on: bool) {
        for pack in packs {
            if pack.meta.id != category_id {
                continue;
            }
            for tweak in &pack.tweak {
                self.select_tweak(&tweak.id, on);
            }
        }
    }

    pub fn select_all(&mut self, packs: &[Pack], on: bool) {
        for pack in packs {
            for tweak in &pack.tweak {
                self.select_tweak(&tweak.id, on);
            }
        }
    }

    pub fn apply_preset(&mut self, packs: &[Pack], tier: Tier, replace: bool) {
        for pack in packs {
            for tweak in &pack.tweak {
                let wanted = tier_includes(tier, tweak.preset);
                if replace || wanted {
                    self.select_tweak(&tweak.id, wanted);
                }
            }
        }
    }
}

pub fn tier_includes(tier: Tier, preset: Preset) -> bool {
    return match tier {
        Tier::Min => preset == Preset::Min,
        Tier::Std => matches!(preset, Preset::Min | Preset::Std),
        Tier::Max => matches!(preset, Preset::Min | Preset::Std | Preset::Max),
    };
}

pub fn find_tweak<'a>(packs: &'a [Pack], id: &str) -> Option<&'a Tweak> {
    return packs
        .iter()
        .flat_map(|pack| pack.tweak.iter())
        .find(|tweak| tweak.id == id);
}

pub fn conflicts_with(packs: &[Pack], selection: &Selection, id: &str) -> Vec<String> {
    let Some(tweak) = find_tweak(packs, id) else {
        return Vec::new();
    };
    return tweak
        .conflicts
        .iter()
        .filter(|other| selection.contains(other))
        .cloned()
        .collect();
}

pub fn selected_conflicts(packs: &[Pack], selection: &Selection) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for id in selection.ids() {
        let Some(tweak) = find_tweak(packs, &id) else {
            continue;
        };
        for other in &tweak.conflicts {
            if !selection.contains(other) || other.as_str() <= id.as_str() {
                continue;
            }
            pairs.push((id.clone(), other.clone()));
        }
    }
    return pairs;
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOG: &str = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "min-row"
name = "Min"
group = "Diagnostic data"
desc = "Minimum tier."
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Min"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "std-row"
name = "Std"
group = "Diagnostic data"
desc = "Standard tier."
preset = "std"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Std"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "max-row"
name = "Max"
group = "Diagnostic data"
desc = "Maximum tier."
preset = "max"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Max"
regtype = "dword"
apply = 1
reset = 0

[[tweak]]
id = "manual-row"
name = "Manual"
group = "Diagnostic data"
desc = "Never in a tier."
preset = "manual"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "Manual"
regtype = "dword"
apply = 1
reset = 0
"#;

    const APPS: &str = r#"
meta = { id = "apps", title = "Apps", description = "apps" }

[[tweak]]
id = "edge-uninstall"
name = "Edge uninstall"
group = "Edge updates & removal"
desc = "Removes Edge."
preset = "max"
oneway = true

[[tweak.action]]
type = "appx"
pattern = "Microsoft.Edge"
apply = "both"

[[tweak]]
id = "edge-registration"
name = "Edge registration"
group = "Edge updates & removal"
desc = "Removes Edge registration."
preset = "std"
oneway = true

[[tweak.action]]
type = "appx"
pattern = "Microsoft.Edge.Stable"
apply = "both"

[[tweak]]
id = "taskbar-search-box"
name = "Search box"
group = "Taskbar"
desc = "Hides the search box."
preset = "manual"
conflicts = ["taskbar-search-icon"]

[[tweak.action]]
type = "registry"
path = 'HKCU\Software\Microsoft\Windows\CurrentVersion\Search'
name = "SearchboxTaskbarMode"
regtype = "dword"
apply = 0
reset = 2

[[tweak]]
id = "taskbar-search-icon"
name = "Search icon"
group = "Taskbar"
desc = "Shrinks search to an icon."
preset = "manual"
conflicts = ["taskbar-search-box"]

[[tweak.action]]
type = "registry"
path = 'HKCU\Software\Microsoft\Windows\CurrentVersion\Search'
name = "SearchboxTaskbarMode"
regtype = "dword"
apply = 1
reset = 2
"#;

    fn packs() -> Vec<Pack> {
        return vec![
            toml::from_str::<Pack>(CATALOG).expect("catalog must parse"),
            toml::from_str::<Pack>(APPS).expect("apps must parse"),
        ];
    }

    fn selected(selection: &Selection) -> Vec<String> {
        let mut ids = selection.ids();
        ids.sort();
        return ids;
    }

    #[test]
    fn tier_membership() {
        assert!(tier_includes(Tier::Min, Preset::Min));
        assert!(!tier_includes(Tier::Min, Preset::Std));
        assert!(tier_includes(Tier::Std, Preset::Min));
        assert!(tier_includes(Tier::Std, Preset::Std));
        assert!(!tier_includes(Tier::Std, Preset::Max));
        assert!(tier_includes(Tier::Max, Preset::Max));
        for tier in [Tier::Min, Tier::Std, Tier::Max] {
            assert!(!tier_includes(tier, Preset::Manual));
        }
    }

    #[test]
    fn preset_is_cumulative() {
        let packs = packs();
        let mut selection = Selection::new();
        selection.apply_preset(&packs, Tier::Min, true);
        assert_eq!(selected(&selection), vec!["min-row"]);
        selection.apply_preset(&packs, Tier::Std, true);
        assert_eq!(
            selected(&selection),
            vec!["edge-registration", "min-row", "std-row"]
        );
        selection.apply_preset(&packs, Tier::Max, true);
        assert_eq!(
            selected(&selection),
            vec![
                "edge-registration",
                "edge-uninstall",
                "max-row",
                "min-row",
                "std-row"
            ]
        );
    }

    #[test]
    fn preset_includes_oneway_rows() {
        let packs = packs();
        let mut selection = Selection::new();
        selection.apply_preset(&packs, Tier::Max, true);
        assert!(selection.contains("edge-uninstall"));
        assert!(!selection.contains("manual-row"));
        assert!(!selection.contains("taskbar-search-box"));
    }

    #[test]
    fn preset_replace_clears_other_rows() {
        let packs = packs();
        let mut selection = Selection::new();
        selection.select_tweak("manual-row", true);
        selection.apply_preset(&packs, Tier::Min, true);
        assert_eq!(selected(&selection), vec!["min-row"]);
    }

    #[test]
    fn preset_merge_keeps_foreign_rows() {
        let packs = packs();
        let mut selection = Selection::new();
        selection.select_tweak("manual-row", true);
        selection.apply_preset(&packs, Tier::Min, false);
        assert_eq!(selected(&selection), vec!["manual-row", "min-row"]);
    }

    #[test]
    fn conflict_detection() {
        let packs = packs();
        let mut selection = Selection::new();
        selection.select_tweak("taskbar-search-box", true);
        selection.select_tweak("taskbar-search-icon", true);
        assert_eq!(
            selected_conflicts(&packs, &selection),
            vec![(
                String::from("taskbar-search-box"),
                String::from("taskbar-search-icon")
            )]
        );
        selection.select_tweak("taskbar-search-icon", false);
        assert!(selected_conflicts(&packs, &selection).is_empty());
    }

    #[test]
    fn conflict_lookup_lists_selected_conflicts() {
        let packs = packs();
        let mut selection = Selection::new();
        selection.select_tweak("taskbar-search-icon", true);
        assert_eq!(
            conflicts_with(&packs, &selection, "taskbar-search-box"),
            vec![String::from("taskbar-search-icon")]
        );
        assert!(conflicts_with(&packs, &selection, "edge-uninstall").is_empty());
        assert!(conflicts_with(&packs, &selection, "missing-id").is_empty());
    }

    #[test]
    fn category_and_all_selection() {
        let packs = packs();
        let mut selection = Selection::new();
        selection.select_category(&packs, "apps", true);
        assert_eq!(selected(&selection).len(), 4);
        selection.select_category(&packs, "apps", false);
        assert!(selection.is_empty());
        selection.select_all(&packs, true);
        assert_eq!(selected(&selection).len(), 8);
        selection.select_all(&packs, false);
        assert!(selection.is_empty());
    }

    #[test]
    fn find_tweak_lookup() {
        let packs = packs();
        assert_eq!(find_tweak(&packs, "min-row").unwrap().preset, Preset::Min);
        assert!(find_tweak(&packs, "nope").is_none());
    }
}
