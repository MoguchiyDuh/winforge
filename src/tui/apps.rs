use std::collections::HashMap;

use crate::schema::{App, AppGroup};
use crate::select::Selection;
use crate::winget::{AppState, ScanReport, WingetStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WingetEntry {
    Install,
    Repair,
}

impl WingetEntry {
    pub fn title(self) -> &'static str {
        return match self {
            WingetEntry::Install => "Install WinGet",
            WingetEntry::Repair => "Repair WinGet",
        };
    }
}

pub fn winget_entry(status: Option<&WingetStatus>) -> Option<WingetEntry> {
    return match status {
        Some(WingetStatus::Missing) => Some(WingetEntry::Install),
        Some(WingetStatus::Broken) => Some(WingetEntry::Repair),
        _ => None,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    Missing,
    Installed(Option<String>),
    Update(String),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    Header { group: usize, title: String, count: usize },
    App { group: usize, app: usize },
    Winget(WingetEntry),
}

pub struct Grid {
    pub columns: Vec<Vec<Cell>>,
}

impl Grid {
    pub fn flat_len(&self) -> usize {
        return self.columns.iter().map(Vec::len).sum();
    }

    pub fn cell(&self, flat: usize) -> Option<&Cell> {
        let mut remaining = flat;
        for column in &self.columns {
            if remaining < column.len() {
                return column.get(remaining);
            }
            remaining -= column.len();
        }
        return None;
    }

    pub fn loc(&self, flat: usize) -> Option<(usize, usize)> {
        let mut remaining = flat;
        for (index, column) in self.columns.iter().enumerate() {
            if remaining < column.len() {
                return Some((index, remaining));
            }
            remaining -= column.len();
        }
        return None;
    }

    pub fn flat_of(&self, column: usize, row: usize) -> Option<usize> {
        if row >= self.columns.get(column)?.len() {
            return None;
        }
        let mut flat = row;
        for previous in &self.columns[..column] {
            flat += previous.len();
        }
        return Some(flat);
    }

    pub fn selectable(&self) -> Vec<usize> {
        return (0..self.flat_len())
            .filter(|index| {
                matches!(
                    self.cell(*index),
                    Some(Cell::App { .. }) | Some(Cell::Winget(_))
                )
            })
            .collect();
    }
}

#[cfg(test)]
pub fn grid(groups: &[AppGroup], height: usize) -> Grid {
    return grid_with_entry(groups, height, None);
}

pub fn grid_with_entry(groups: &[AppGroup], height: usize, entry: Option<WingetEntry>) -> Grid {
    let height = height.max(1);
    let mut columns: Vec<Vec<Cell>> = vec![Vec::new()];
    if let Some(entry) = entry {
        columns
            .last_mut()
            .expect("grid always has a column")
            .push(Cell::Winget(entry));
    }
    for (group_index, group) in groups.iter().enumerate() {
        let mut block: Vec<Cell> = Vec::with_capacity(group.app.len() + 1);
        block.push(Cell::Header {
            group: group_index,
            title: group.meta.title.clone(),
            count: group.app.len(),
        });
        for app_index in 0..group.app.len() {
            block.push(Cell::App {
                group: group_index,
                app: app_index,
            });
        }
        let mut starts_block = true;
        for cell in block {
            if starts_block {
                starts_block = false;
                let current = columns.last().expect("grid always has a column");
                if !current.is_empty() && current.len() + 2 > height {
                    columns.push(Vec::new());
                }
            }
            let current = columns.last().expect("grid always has a column");
            if current.len() >= height {
                columns.push(Vec::new());
            }
            columns
                .last_mut()
                .expect("grid always has a column")
                .push(cell);
        }
    }
    if columns.len() == 1 && columns[0].is_empty() {
        return Grid { columns };
    }
    return Grid { columns };
}

pub fn mark(report: Option<&ScanReport>, errors_trusted: bool, app: &App) -> Mark {
    let Some(report) = report else {
        return Mark::Unknown;
    };
    return match report.state(app) {
        AppState::Update(version) => Mark::Update(version),
        AppState::Installed => Mark::Installed(
            report
                .installed_version_for(app)
                .map(str::to_string),
        ),
        AppState::Missing => {
            if errors_trusted && !report.errors.is_empty() {
                Mark::Unknown
            } else {
                Mark::Missing
            }
        }
    };
}

pub fn mark_label(mark: &Mark) -> String {
    return match mark {
        Mark::Missing => String::new(),
        Mark::Installed(Some(version)) => format!("installed {version}"),
        Mark::Installed(None) => String::from("installed"),
        Mark::Update(version) => format!("update {version}"),
        Mark::Unknown => String::from("unknown"),
    };
}

pub struct Apps {
    pub groups: Vec<AppGroup>,
    pub scan: Option<ScanReport>,
    pub scanning: bool,
    pub scanned: bool,
    pub winget: Option<WingetStatus>,
    pub winget_busy: bool,
    pub winget_result: Option<String>,
    pub col_offset: usize,
    pub results: HashMap<String, String>,
    pub selected: Selection,
    pub cursor: usize,
}

impl Apps {
    pub fn new(groups: Vec<AppGroup>) -> Apps {
        return Apps {
            groups,
            scan: None,
            scanning: false,
            scanned: false,
            winget: None,
            winget_busy: false,
            winget_result: None,
            col_offset: 0,
            results: HashMap::new(),
            selected: Selection::new(),
            cursor: 0,
        };
    }

    pub fn entry(&self) -> Option<WingetEntry> {
        return winget_entry(self.winget.as_ref());
    }

    pub fn hovered_cell(&self, grid: &Grid) -> Option<Cell> {
        return grid.cell(self.cursor).cloned();
    }

    pub fn hovered_entry(&self, grid: &Grid) -> Option<WingetEntry> {
        return match grid.cell(self.cursor) {
            Some(Cell::Winget(entry)) => Some(*entry),
            _ => None,
        };
    }

    pub fn all(&self) -> Vec<App> {
        return self
            .groups
            .iter()
            .flat_map(|group| group.app.iter().cloned())
            .collect();
    }

    pub fn app(&self, group: usize, app: usize) -> Option<&App> {
        return self.groups.get(group)?.app.get(app);
    }

    pub fn mark_for(&self, app: &App) -> Mark {
        return mark(self.scan.as_ref(), true, app);
    }

    pub fn grid(&self, height: usize) -> Grid {
        return grid_with_entry(&self.groups, height, self.entry());
    }

    pub fn selected_apps(&self) -> Vec<App> {
        let ids = self.selected.ids();
        return self
            .all()
            .into_iter()
            .filter(|app| ids.contains(&app.id))
            .collect();
    }

    pub fn hovered(&self, grid: &Grid) -> Option<App> {
        match grid.cell(self.cursor)? {
            Cell::App { group, app } => return self.app(*group, *app).cloned(),
            Cell::Header { .. } | Cell::Winget(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(title: &str, apps: &[&str]) -> AppGroup {
        let body: Vec<String> = apps
            .iter()
            .map(|name| {
                format!(
                    "[[app]]\nname = \"{name}\"\ndesc = \"d\"\nid = \"id.{name}\"\n"
                )
            })
            .collect();
        let text = format!("meta = {{ id = \"{title}\", title = \"{title}\" }}\n{}", body.join("\n"));
        return toml::from_str::<AppGroup>(&text).unwrap();
    }

    #[test]
    fn shipped_groups_keep_headers_with_apps() {
        let groups = crate::catalog::app_groups();
        for height in [10usize, 18, 20, 24] {
            let grid = grid(&groups, height);
            for (index, column) in grid.columns.iter().enumerate() {
                if matches!(column.last(), Some(Cell::Header { .. })) && column.len() > 1 {
                    panic!("column {index} of height {height} ends with a header");
                }
            }
        }
    }

    #[test]
    fn grid_fills_columns_and_keeps_headers_with_their_apps() {
        let groups = vec![group("one", &["a", "b"]), group("two", &["c"])];
        let grid = grid(&groups, 3);
        assert_eq!(grid.columns.len(), 2);
        assert_eq!(grid.columns[0].len(), 3);
        assert_eq!(grid.columns[1].len(), 2);
        assert!(matches!(grid.columns[0][0], Cell::Header { .. }));
        assert!(matches!(grid.columns[1][0], Cell::Header { .. }));
    }

    #[test]
    fn grid_flat_indices_round_trip() {
        let groups = vec![group("one", &["a", "b"]), group("two", &["c", "d"])];
        let grid = grid(&groups, 3);
        assert_eq!(grid.flat_len(), 6);
        for flat in 0..grid.flat_len() {
            let (column, row) = grid.loc(flat).unwrap();
            assert_eq!(grid.flat_of(column, row), Some(flat));
        }
        assert_eq!(grid.loc(6), None);
        assert_eq!(grid.flat_of(3, 0), None);
    }

    #[test]
    fn selectable_skips_headers() {
        let groups = vec![group("one", &["a", "b"])];
        let grid = grid(&groups, 5);
        assert_eq!(grid.selectable(), vec![1, 2]);
        assert_eq!(grid.columns.len(), 1);
    }

    #[test]
    fn short_terminal_still_packs_one_cell_per_row() {
        let groups = vec![group("one", &["a", "b"]), group("two", &["c"])];
        let grid = grid(&groups, 1);
        assert_eq!(grid.columns.len(), 5);
        for column in &grid.columns {
            assert_eq!(column.len(), 1);
        }
    }

    fn report(installed: &[(&str, &str)], updates: &[(&str, &str)], errors: &[&str]) -> ScanReport {
        let mut report = ScanReport::default();
        for (id, version) in installed {
            report.installed.insert(id.to_string(), version.to_string());
        }
        for (id, version) in updates {
            report.updates.insert(
                id.to_string(),
                vec![crate::winget::UpdateInfo {
                    version: version.to_string(),
                    source: String::from("winget"),
                }],
            );
        }
        for error in errors {
            report.errors.push(error.to_string());
        }
        return report;
    }

    fn app(name: &str) -> App {
        let text = format!("[[app]]\nname = \"{name}\"\ndesc = \"d\"\nid = \"id.{name}\"\n");
        let group: AppGroup = toml::from_str(&format!(
            "meta = {{ id = \"g\", title = \"g\" }}\n{text}"
        ))
        .unwrap();
        return group.app.into_iter().next().unwrap();
    }

    #[test]
    fn marks_cover_installed_update_missing_and_unknown() {
        let installed = app("a");
        let updating = app("b");
        let missing = app("c");
        let report = report(&[("id.a", "1.0")], &[("id.b", "2.0")], &[]);
        assert_eq!(
            mark(Some(&report), true, &installed),
            Mark::Installed(Some(String::from("1.0")))
        );
        assert_eq!(
            mark(Some(&report), true, &updating),
            Mark::Update(String::from("2.0"))
        );
        assert_eq!(mark(Some(&report), true, &missing), Mark::Missing);
        assert_eq!(mark(None, true, &installed), Mark::Unknown);
    }

    #[test]
    fn scan_errors_turn_missing_into_unknown() {
        let missing = app("c");
        let report = report(&[], &[], &["winget upgrade failed"]);
        assert_eq!(mark(Some(&report), true, &missing), Mark::Unknown);
        assert_eq!(mark(Some(&report), false, &missing), Mark::Missing);
    }

    #[test]
    fn mark_labels_are_short() {
        assert_eq!(mark_label(&Mark::Missing), "");
        assert_eq!(mark_label(&Mark::Installed(None)), "installed");
        assert_eq!(
            mark_label(&Mark::Installed(Some(String::from("1.2")))),
            "installed 1.2"
        );
        assert_eq!(mark_label(&Mark::Update(String::from("2.0"))), "update 2.0");
        assert_eq!(mark_label(&Mark::Unknown), "unknown");
    }

    #[test]
    fn selection_maps_back_to_apps() {
        let groups = vec![group("one", &["a", "b"]), group("two", &["c"])];
        let mut apps = Apps::new(groups);
        apps.selected.select_tweak("id.b", true);
        let chosen = apps.selected_apps();
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].name, "b");
        apps.selected.select_tweak("id.b", false);
        assert!(apps.selected_apps().is_empty());
    }

    #[test]
    fn hovered_uses_the_flat_cursor() {
        let groups = vec![group("one", &["a", "b"])];
        let apps = Apps::new(groups);
        let grid = apps.grid(5);
        assert!(apps.hovered(&grid).is_none());
        let mut apps = apps;
        apps.cursor = 1;
        assert_eq!(apps.hovered(&grid).unwrap().name, "a");
        apps.cursor = 2;
        assert_eq!(apps.hovered(&grid).unwrap().name, "b");
    }

    #[test]
    fn all_apps_are_returned_in_catalog_order() {
        let groups = vec![group("one", &["a", "b"]), group("two", &["c"])];
        let apps = Apps::new(groups);
        let names: Vec<String> = apps.all().into_iter().map(|app| app.name).collect();
        assert_eq!(names, vec!["a", "b", "c"]);
    }

    #[test]
    fn winget_entry_state_follows_the_probe() {
        assert_eq!(winget_entry(None), None);
        assert_eq!(
            winget_entry(Some(&WingetStatus::Missing)),
            Some(WingetEntry::Install)
        );
        assert_eq!(
            winget_entry(Some(&WingetStatus::Broken)),
            Some(WingetEntry::Repair)
        );
        assert_eq!(
            winget_entry(Some(&WingetStatus::Ready {
                version: Some(String::from("1.30.320"))
            })),
            None
        );
    }

    #[test]
    fn winget_entry_is_pinned_first_and_selectable() {
        let groups = vec![group("one", &["a", "b"])];
        let grid = grid_with_entry(&groups, 5, Some(WingetEntry::Install));
        assert_eq!(grid.cell(0), Some(&Cell::Winget(WingetEntry::Install)));
        assert_eq!(grid.selectable().first().copied(), Some(0));
        assert!(matches!(grid.cell(1), Some(Cell::Header { .. })));
        let mut apps = Apps::new(groups);
        apps.winget = Some(WingetStatus::Broken);
        let grid = apps.grid(5);
        assert_eq!(grid.cell(0), Some(&Cell::Winget(WingetEntry::Repair)));
        assert_eq!(grid.selectable().first().copied(), Some(0));
        apps.cursor = 0;
        assert_eq!(apps.hovered_entry(&grid), Some(WingetEntry::Repair));
        assert!(apps.hovered(&grid).is_none());
    }

    #[test]
    fn healthy_winget_adds_no_entry() {
        let groups = vec![group("one", &["a", "b"])];
        let mut apps = Apps::new(groups);
        apps.winget = Some(WingetStatus::Ready { version: None });
        let grid = apps.grid(5);
        assert!(matches!(grid.cell(0), Some(Cell::Header { .. })));
        assert_eq!(grid.selectable(), vec![1, 2]);
    }
}
