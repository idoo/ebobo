use super::*;

pub(super) enum Page {
    Settings,
    Reading,
    Conflict { name: String, rows: Vec<Item> },
}

impl Ui {
    pub(super) fn open_cloud(&mut self) -> Option<UiAction> {
        self.cloud = Page::Settings;
        self.sel[Screen::Cloud.slot()] = 0;
        self.push(Screen::Cloud);
        None
    }

    pub(crate) fn cloud_reading(&mut self) {
        // A dropped cartridge can replace a running game or interrupt a picker.
        self.show_library();
        self.modal = None;
        self.menu = None;
        self.regions.clear();
        self.cloud = Page::Reading;
        self.push(Screen::Cloud);
    }

    pub(crate) fn cloud_conflict<'a>(&mut self, name: &str, copies: impl Iterator<Item = (bool, u64, &'a str)>) {
        let mut rows = vec![Item::new(self.t(S::Cancel))];
        for (local, at, id) in copies {
            let source = self.t(if local { S::CloudLocal } else { S::CloudRemote });
            // A short identifier disambiguates two devices that saved in the same minute.
            let label = format!("{source} {id}");
            let age = self.save_age(SystemTime::UNIX_EPOCH + Duration::from_secs(at.min(self.now)),
                SystemTime::UNIX_EPOCH + Duration::from_secs(self.now));
            rows.push(Item::value(&label, trunc(&age, 12), false));
        }
        self.cloud = Page::Conflict { name: trunc(name, 29), rows };
        self.sel[Screen::Cloud.slot()] = 0;
        self.regions.clear();
        self.press = None;
    }

    pub(super) fn update_cloud(&mut self, nav: &Nav, ctx: &mut UiCtx) -> Option<UiAction> {
        if nav.back {
            self.pop();
            return (!matches!(self.cloud, Page::Settings)).then_some(UiAction::CloudChoice(None));
        }
        match &self.cloud {
            Page::Reading => None,
            Page::Conflict { rows, .. } => {
                let selected = self.menu_step(Screen::Cloud, rows.len(), nav)?;
                self.pop();
                Some(UiAction::CloudChoice(selected.checked_sub(1)))
            }
            Page::Settings => {
                let count = if ctx.config.cloud_dir.is_some() { 2 } else { 1 };
                if self.menu_step(Screen::Cloud, count, nav)? == 0 {
                    self.choose_folder(S::CloudFolder, UiAction::CloudFolder);
                    None
                } else {
                    ctx.config.cloud_dir = None;
                    self.sel[Screen::Cloud.slot()] = 0;
                    Some(UiAction::ConfigChanged)
                }
            }
        }
    }

    pub(super) fn draw_cloud(&self, c: &mut Canvas, f: &mut Font, ctx: &UiCtx, hits: &mut Vec<(Area, Hit)>) {
        f.draw_centered(c, 12, self.t(S::CloudSync), WHITE, 1);
        let sel = self.sel[Screen::Cloud.slot()];
        let lines = |c: &mut Canvas, f: &mut Font, y, s, color| {
            for (i, line) in wrap(self.t(s), 28).iter().enumerate() {
                f.draw(c, 16, y + i as i32 * 12, line, color, 1);
            }
        };
        match &self.cloud {
            Page::Settings => {
                lines(c, f, 36, S::CloudSetup, WHITE);
                lines(c, f, 92, S::CloudScope, SEC);
                if let Some(path) = &ctx.config.cloud_dir {
                    f.draw(c, 16, 144, &trunc_left(&path.to_string_lossy(), 28), OK, 1);
                    let rows = [Item::new(self.t(S::CloudChange)), Item::new(self.t(S::CloudStop))];
                    Self::draw_rows(c, f, &rows, sel, 168, 18, hits);
                } else {
                    Self::draw_rows(c, f, &[Item::new(self.t(S::CloudFolder))], sel, 168, 18, hits);
                }
            }
            Page::Reading => f.draw_centered(c, 104, &format!("{}{}", self.t(S::CloudReading), self.ticker()), SEC, 1),
            Page::Conflict { name, rows } => {
                f.draw_centered(c, 36, name, SEC, 1);
                f.draw_centered(c, 56, self.t(S::CloudConflict), WARN, 1);
                lines(c, f, 76, S::CloudBackups, SEC);
                // A pointer-down selects immediately. Do not shift the pressed
                // row before pointer-up, even on the last page.
                let first = (sel / 5) * 5;
                let start = hits.len();
                Self::draw_rows(c, f, &rows[first..rows.len().min(first + 5)], sel - first, 116, 18, hits);
                for (_, hit) in &mut hits[start..] {
                    if let Hit::Row { i, .. } = hit { *i += first; }
                }
                if first > 0 { up_tri(c, 126, 102, SEC, true); }
                if rows.len() > first + 5 { up_tri(c, 126, 202, SEC, false); }
            }
        }
    }
}
