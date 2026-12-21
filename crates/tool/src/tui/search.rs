use crate::schema::Pack;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Hit {
    pub pack: usize,
    pub tweak: usize,
}

pub struct Search {
    query: String,
    hits: Vec<Hit>,
    index: Option<usize>,
    editing: bool,
}

impl Search {
    pub fn new() -> Search {
        return Search {
            query: String::new(),
            hits: Vec::new(),
            index: None,
            editing: true,
        };
    }

    pub fn accept(&mut self) {
        self.editing = false;
    }

    pub fn is_editing(&self) -> bool {
        return self.editing;
    }

    #[cfg(test)]
    pub fn query(&self) -> &str {
        return &self.query;
    }

    #[cfg(test)]
    pub fn hits(&self) -> &[Hit] {
        return &self.hits;
    }

    pub fn is_empty(&self) -> bool {
        return self.query.is_empty();
    }

    pub fn contains(&self, pack: usize, tweak: usize) -> bool {
        return self.hits.contains(&Hit { pack, tweak });
    }

    pub fn pack_has_hits(&self, pack: usize) -> bool {
        return self.hits.iter().any(|hit| hit.pack == pack);
    }

    pub fn header_label(&self) -> String {
        if self.query.is_empty() {
            if self.editing {
                return String::from("/_");
            }
            return String::new();
        }
        let cursor = if self.editing { "_" } else { "" };
        let position = self.index.map(|index| index + 1).unwrap_or(0);
        return format!("/{}{cursor}  {position}/{}", self.query, self.hits.len());
    }

    pub fn push(&mut self, packs: &[Pack], ch: char) -> Option<Hit> {
        self.query.push(ch);
        return self.refresh(packs);
    }

    pub fn backspace(&mut self, packs: &[Pack]) -> Option<Hit> {
        self.query.pop()?;
        return self.refresh(packs);
    }

    pub fn refresh(&mut self, packs: &[Pack]) -> Option<Hit> {
        self.hits = find(packs, &self.query);
        self.index = if self.hits.is_empty() { None } else { Some(0) };
        return self.current();
    }

    pub fn clear(&mut self) {
        self.query.clear();
        self.hits.clear();
        self.index = None;
        self.editing = false;
    }

    pub fn current(&self) -> Option<Hit> {
        return self.index.and_then(|index| self.hits.get(index).copied());
    }

    pub fn next(&mut self) -> Option<Hit> {
        if self.hits.is_empty() {
            return None;
        }
        let index = match self.index {
            Some(index) => (index + 1) % self.hits.len(),
            None => 0,
        };
        self.index = Some(index);
        return self.current();
    }

    pub fn prev(&mut self) -> Option<Hit> {
        if self.hits.is_empty() {
            return None;
        }
        let index = match self.index {
            Some(0) | None => self.hits.len() - 1,
            Some(index) => index - 1,
        };
        self.index = Some(index);
        return self.current();
    }
}

pub fn find(packs: &[Pack], query: &str) -> Vec<Hit> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let needle = query.to_lowercase();
    let mut hits = Vec::new();
    for (pack_index, pack) in packs.iter().enumerate() {
        for (tweak_index, tweak) in pack.tweak.iter().enumerate() {
            if matches(tweak, &needle) {
                hits.push(Hit {
                    pack: pack_index,
                    tweak: tweak_index,
                });
            }
        }
    }
    return hits;
}

pub fn matches(tweak: &crate::schema::Tweak, needle: &str) -> bool {
    if tweak.name.to_lowercase().contains(needle) {
        return true;
    }
    if tweak.id.to_lowercase().contains(needle) {
        return true;
    }
    return tweak.desc.to_lowercase().contains(needle);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = r#"
meta = { id = "privacy", title = "Privacy", description = "privacy" }

[[tweak]]
id = "telemetry-policy"
name = "Telemetry: policy values"
group = "Diagnostic data"
desc = "Turns the diagnostic data policy down."
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Policies\Microsoft\Windows\DataCollection'
name = "AllowTelemetry"
regtype = "dword"
apply = 0
reset = 1

[[tweak]]
id = "error-reporting"
name = "Error reporting"
group = "Diagnostic data"
desc = "Stops WER from sending crash dumps."
preset = "min"

[[tweak.action]]
type = "registry"
path = 'HKLM\SOFTWARE\Test'
name = "ErrorReporting"
regtype = "dword"
apply = 0
reset = 1
"#;

    const SECOND: &str = r#"
meta = { id = "shell", title = "Shell", description = "shell" }

[[tweak]]
id = "taskbar-search-icon"
name = "Taskbar search icon"
group = "Taskbar"
desc = "Shrinks the search box to a telemetry-free icon."
preset = "manual"

[[tweak.action]]
type = "registry"
path = 'HKCU\Software\Test'
name = "Search"
regtype = "dword"
apply = 1
reset = 2

[[tweak]]
id = "animations-off"
name = "Animations off"
group = "Taskbar"
desc = "Disables window animations."
preset = "max"

[[tweak.action]]
type = "registry"
path = 'HKCU\Software\Test'
name = "Animate"
regtype = "dword"
apply = 0
reset = 1
"#;

    fn packs() -> Vec<Pack> {
        return vec![
            toml::from_str::<Pack>(FIRST).unwrap(),
            toml::from_str::<Pack>(SECOND).unwrap(),
        ];
    }

    #[test]
    fn empty_query_matches_nothing() {
        let packs = packs();
        assert!(find(&packs, "").is_empty());
        assert!(find(&packs, "   ").is_empty());
    }

    #[test]
    fn finds_over_name_id_and_desc() {
        let packs = packs();
        assert_eq!(find(&packs, "telemetry").len(), 2);
        assert_eq!(
            find(&packs, "telemetry-policy"),
            vec![Hit { pack: 0, tweak: 0 }]
        );
        assert_eq!(find(&packs, "crash dumps"), vec![Hit { pack: 0, tweak: 1 }]);
        assert_eq!(find(&packs, "nothing here"), Vec::new());
    }

    #[test]
    fn search_is_case_insensitive() {
        let packs = packs();
        assert_eq!(find(&packs, "ANIMATIONS").len(), 1);
        assert_eq!(find(&packs, "animations").len(), 1);
    }

    #[test]
    fn incremental_typing_narrows_and_jumps() {
        let packs = packs();
        let mut search = Search::new();
        let mut last = None;
        for ch in "telemetry".chars() {
            last = search.push(&packs, ch);
        }
        assert_eq!(search.query(), "telemetry");
        assert_eq!(search.hits().len(), 2);
        assert_eq!(last, Some(Hit { pack: 0, tweak: 0 }));
        assert_eq!(search.header_label(), "/telemetry_  1/2");
        search.push(&packs, 'p');
        assert_eq!(search.query(), "telemetryp");
        search.backspace(&packs);
        search.push(&packs, '-');
        assert_eq!(search.query(), "telemetry-");
        assert_eq!(search.hits().len(), 2);
        search.push(&packs, 'p');
        assert_eq!(search.hits().len(), 1);
        assert_eq!(search.current(), Some(Hit { pack: 0, tweak: 0 }));
        search.backspace(&packs);
        assert_eq!(search.hits().len(), 2);
    }

    #[test]
    fn cross_category_hits_are_ordered_by_catalog() {
        let packs = packs();
        let mut search = Search::new();
        for ch in "telemetry".chars() {
            search.push(&packs, ch);
        }
        assert_eq!(
            search.hits(),
            &[Hit { pack: 0, tweak: 0 }, Hit { pack: 1, tweak: 0 }]
        );
    }

    #[test]
    fn next_and_prev_wrap() {
        let packs = packs();
        let mut search = Search::new();
        for ch in "telemetry".chars() {
            search.push(&packs, ch);
        }
        assert_eq!(search.next(), Some(Hit { pack: 1, tweak: 0 }));
        assert_eq!(search.header_label(), "/telemetry_  2/2");
        assert_eq!(search.next(), Some(Hit { pack: 0, tweak: 0 }));
        assert_eq!(search.prev(), Some(Hit { pack: 1, tweak: 0 }));
        assert_eq!(search.prev(), Some(Hit { pack: 0, tweak: 0 }));
    }

    #[test]
    fn no_match_reports_zero() {
        let packs = packs();
        let mut search = Search::new();
        for ch in "zzz".chars() {
            search.push(&packs, ch);
        }
        assert!(search.hits().is_empty());
        assert_eq!(search.current(), None);
        assert_eq!(search.next(), None);
        assert_eq!(search.prev(), None);
        assert_eq!(search.header_label(), "/zzz_  0/0");
    }

    #[test]
    fn trailing_backspace_recovers_the_previous_result_set() {
        let packs = packs();
        let mut search = Search::new();
        for ch in "anim".chars() {
            search.push(&packs, ch);
        }
        assert_eq!(search.hits().len(), 1);
        assert_eq!(search.backspace(&packs), Some(Hit { pack: 1, tweak: 1 }));
        assert_eq!(search.hits().len(), 1);
        for _ in 0..4 {
            search.backspace(&packs);
        }
        assert!(search.query().is_empty());
        assert!(search.hits().is_empty());
    }

    #[test]
    fn clear_resets_everything() {
        let packs = packs();
        let mut search = Search::new();
        search.push(&packs, 'a');
        search.clear();
        assert!(search.is_empty());
        assert!(search.hits().is_empty());
        assert!(search.header_label().is_empty());
    }
}
