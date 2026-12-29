//! Controller-first directory picker. A page is read once off the UI thread; Back restores
//! its parent, including focus and scroll, without another trip to a removable drive.

use super::*;
use crate::library::{child_dirs, default_dirs};
use std::sync::mpsc::{self, Receiver, TryRecvError};

const VISIBLE: usize = 9;
const ROW_Y: i32 = 48;
const STEP: i32 = 16;

type Selected = Box<dyn FnOnce(PathBuf) -> UiAction>;

pub(super) struct Picker {
    title: S,
    // None means the library is editing config. Other callers get exactly one action.
    selected: Option<Selected>,
    pages: Vec<Page>,
    pending: Option<Receiver<Page>>,
}

struct Page {
    subtitle: String,
    rows: Vec<Item>,
    choices: Vec<Choice>,
    focus: usize,
    first: usize,
    note: Option<S>,
    automatic: Vec<PathBuf>,
}

enum Choice {
    Browse,
    Open(PathBuf),
    Use(PathBuf),
    Review(usize),
    Remove(usize),
    Cancel,
}

impl Page {
    fn new(subtitle: String) -> Self {
        Self { subtitle, rows: Vec::new(), choices: Vec::new(), focus: 0, first: 0, note: None, automatic: Vec::new() }
    }

    fn add(&mut self, label: &str, choice: Choice) {
        self.rows.push(Item::new(label));
        self.choices.push(choice);
    }

    fn manager(lang: Lang, dirs: &[PathBuf]) -> Self {
        let mut page = Self::new(lang.tr(S::RomFolders).into());
        page.add(lang.tr(S::AddFolder), Choice::Browse);
        for (i, dir) in dirs.iter().enumerate() {
            page.add(&trunc_left(&dir.to_string_lossy(), 27), Choice::Review(i));
        }
        page
    }

    fn locations(lang: Lang, library: bool) -> Self {
        let mut page = Self::new(lang.tr(S::FolderLocations).into());
        let home = directories::UserDirs::new().map(|d| d.home_dir().to_owned());
        let mut roots = Vec::new();
        if let Some(home) = &home {
            roots.push(home.clone());
        }
        #[cfg(target_os = "linux")]
        for media in ["/run/media", "/media"] {
            media_roots(&mut roots, Path::new(media), home.as_deref());
        }
        #[cfg(target_os = "macos")]
        roots.extend(child_dirs(Path::new("/Volumes")).unwrap_or_default());
        #[cfg(unix)]
        roots.push(PathBuf::from("/"));
        #[cfg(windows)]
        {
            // Avoid probing each drive: removable slots can be empty, network shares offline.
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetLogicalDrives() -> u32;
            }
            // SAFETY: this Win32 query takes no arguments and returns a bit mask by value.
            let drives = unsafe { GetLogicalDrives() };
            for i in 0..26 {
                if drives & (1 << i) != 0 {
                    roots.push(PathBuf::from(format!("{}:\\", char::from(b'A' + i))));
                }
            }
        }
        for path in roots {
            page.add(&trunc_left(&path.to_string_lossy(), 27), Choice::Open(path));
        }
        if library {
            page.automatic = default_dirs();
        }
        page
    }

    fn directory(lang: Lang, path: PathBuf) -> Self {
        let mut page = Self::new(trunc_left(&path.to_string_lossy(), 30));
        let Ok(mut children) = child_dirs(&path) else {
            page.note = Some(S::FolderInaccessible);
            return page;
        };
        // Keep dot folders reachable (e.g. ~/.local), but not ahead of ordinary folders.
        children.sort_by_cached_key(|p| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            (name.starts_with('.'), name.to_lowercase())
        });
        page.add(lang.tr(S::UseFolder), Choice::Use(path));
        if children.is_empty() {
            page.note = Some(S::NoSubfolders);
        }
        for path in children {
            let name = trunc(&path.file_name().unwrap_or_default().to_string_lossy(), 27);
            page.add(&name, Choice::Open(path));
        }
        page
    }
}

#[cfg(any(target_os = "linux", test))]
fn media_roots(roots: &mut Vec<PathBuf>, base: &Path, home: Option<&Path>) {
    for path in child_dirs(base).unwrap_or_default() {
        // SteamOS has used both /run/media/mmcblk0p1 and /run/media/deck/<label>.
        if path.file_name() == home.and_then(Path::file_name) || path.ends_with("deck") {
            roots.extend(child_dirs(&path).unwrap_or_default());
        } else {
            roots.push(path);
        }
    }
}

impl Picker {
    #[cfg(test)]
    pub(super) fn at_directory(lang: Lang, path: PathBuf) -> Self {
        Self { title: S::RomFolders, selected: None, pages: vec![Page::directory(lang, path)], pending: None }
    }

    fn load(&mut self, lang: Lang, path: Option<PathBuf>) {
        // Dropping this receiver on Back discards even a late answer from an ejected card.
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let library = self.selected.is_none();
        let _ = std::thread::Builder::new().name("folders".into()).spawn(move || {
            let page = match path {
                None => Page::locations(lang, library),
                Some(path) => Page::directory(lang, path),
            };
            let _ = tx.send(page);
        });
    }

    fn back(&mut self) {
        if self.pending.take().is_none() {
            self.pages.pop();
        }
    }
}

impl Ui {
    /// A one-shot choice for another screen. Back never runs the action.
    pub(super) fn choose_folder(&mut self, title: S, action: impl FnOnce(PathBuf) -> UiAction + 'static) {
        self.start_folders(title, Some(Box::new(action)), &[]);
    }

    pub(super) fn open_rom_folders(&mut self, dirs: &[PathBuf]) {
        self.start_folders(S::RomFolders, None, dirs);
    }

    fn start_folders(&mut self, title: S, selected: Option<Selected>, dirs: &[PathBuf]) {
        let mut picker = Picker { title, selected, pages: Vec::new(), pending: None };
        if dirs.is_empty() {
            picker.load(self.lang, None);
        } else {
            picker.pages.push(Page::manager(self.lang, dirs));
        }
        self.folders = Some(picker);
        self.sel[Screen::Folders.slot()] = 0;
        self.push(Screen::Folders);
    }

    pub(super) fn folder_choices_ready(&self) -> bool {
        self.folders.as_ref().is_some_and(|p| p.pending.is_none() && p.pages.last().is_some_and(|page| !page.rows.is_empty()))
    }

    fn folder_back(&mut self) {
        let Some(picker) = &mut self.folders else { return };
        picker.back();
        self.press = None;
        if let Some(parent) = picker.pages.last() {
            self.sel[Screen::Folders.slot()] = parent.focus;
        } else {
            self.folders = None;
            self.pop();
        }
    }

    pub(super) fn update_folders(&mut self, input: &InputFrame, config: &mut Config) -> Option<UiAction> {
        let nav = input.nav;
        if nav.back || nav.left {
            self.folder_back();
            return None;
        }
        let picker = self.folders.as_mut()?;
        let sel = &mut self.sel[Screen::Folders.slot()];
        if let Some(rx) = &picker.pending {
            match rx.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    self.folder_back();
                    self.error(self.t(S::FolderInaccessible));
                    return None;
                }
                Ok(page) => {
                    picker.pages.push(page);
                    picker.pending = None;
                    *sel = 0;
                    return None;
                }
            }
        }
        let page = picker.pages.last_mut()?;
        let n = page.rows.len();
        if n == 0 {
            return None;
        }
        let wheel = input.pointer.iter().find_map(|e| match e {
            PointerEvent::Wheel(dy) => Some(*dy),
            _ => None,
        }).unwrap_or(0);
        if nav.up && !input.pointer.is_empty() {
            *sel = page.first.saturating_sub(VISIBLE);
        } else if nav.down && !input.pointer.is_empty() {
            *sel = (page.first + 2 * VISIBLE - 1).min(n - 1);
        } else if nav.up || wheel > 0 {
            *sel = (*sel + n - 1) % n;
        } else if nav.down || wheel < 0 {
            *sel = (*sel + 1) % n;
        } else if nav.prev_tab {
            *sel = sel.saturating_sub(VISIBLE);
        } else if nav.next_tab {
            *sel = (*sel + VISIBLE).min(n - 1);
        }
        page.focus = *sel;
        page.first = page.first.min(*sel).max((*sel + 1).saturating_sub(VISIBLE));
        let choice = page.choices.get(*sel)?;
        if !nav.confirm && !(nav.right && matches!(choice, Choice::Open(_) | Choice::Browse)) {
            return None;
        }
        self.press = None;
        match choice {
            Choice::Browse => picker.load(self.lang, None),
            Choice::Open(path) => {
                let path = path.clone();
                picker.load(self.lang, Some(path));
            }
            Choice::Use(path) => {
                if path.to_str().is_none() {
                    self.error(self.t(S::FolderUnsupported));
                    return None;
                }
                let path = path.clone();
                let action = if let Some(selected) = picker.selected.take() {
                    selected(path)
                } else {
                    if config.rom_dirs.contains(&path) || picker.pages.iter().any(|page| page.automatic.contains(&path)) {
                        self.toast(self.t(S::FolderIncluded));
                        return None;
                    }
                    config.rom_dirs.push(path);
                    self.toast(self.t(S::FolderAdded));
                    UiAction::ConfigChanged
                };
                self.folders = None;
                self.pop();
                return Some(action);
            }
            Choice::Review(i) => {
                let mut review = Page::new(trunc_left(&config.rom_dirs[*i].to_string_lossy(), 30));
                review.add(self.lang.tr(S::Cancel), Choice::Cancel);
                review.add(self.lang.tr(S::RemoveFolder), Choice::Remove(*i));
                review.note = Some(S::KeepFiles);
                picker.pages.push(review);
                *sel = 0;
            }
            Choice::Cancel => self.folder_back(),
            Choice::Remove(i) => {
                config.rom_dirs.remove(*i);
                self.folders = None;
                self.pop();
                self.toast(self.t(S::FolderRemoved));
                return Some(UiAction::ConfigChanged);
            }
        }
        None
    }

    pub(super) fn draw_folders(&self, c: &mut Canvas, f: &mut Font, h: &mut Vec<(Area, Hit)>) {
        let Some(picker) = &self.folders else { return };
        f.draw_centered(c, 8, self.t(picker.title), WHITE, 1);
        if picker.pending.is_some() {
            f.draw_centered(c, 88, self.t(S::FolderLoading), SEC, 1);
            return;
        }
        let Some(page) = picker.pages.last() else { return };
        if page.subtitle != self.t(picker.title) {
            f.draw_centered(c, 24, &page.subtitle, SEC, 1);
        }
        let end = (page.first + VISIBLE).min(page.rows.len());
        let start = h.len();
        Self::draw_rows(c, f, &page.rows[page.first..end], page.focus - page.first, ROW_Y, STEP, h);
        for (_, hit) in &mut h[start..] {
            if let Hit::Row { i, .. } = hit {
                *i += page.first;
            }
        }
        for (show, up, y, key) in [(page.first > 0, true, 34, Key::Up), (end < page.rows.len(), false, 190, Key::Down)] {
            if show {
                let area = Area { x: 8, y: y - 4, w: 240, h: MIN_TAP };
                let hit = Hit::Key(key);
                if self.press.is_some_and(|p| p.hit == hit) {
                    c.fill_rect(area.x, area.y, area.w, area.h, PANEL);
                }
                up_tri(c, 124, y + 2, WHITE, up);
                h.push((area, hit));
            }
        }
        if let Some(note) = page.note {
            f.draw_centered(c, 96, self.t(note), if note == S::FolderInaccessible { WARN } else { SEC }, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn folders_find_both_steam_deck_sd_layouts_and_skip_files() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let old = base.join("mmcblk0p1");
        let new = base.join("deck/My SD card");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        fs::write(base.join("deck/notes"), "").unwrap();
        let mut roots = Vec::new();
        media_roots(&mut roots, base, Some(Path::new("/home/deck")));
        assert_eq!(roots, vec![new, old]);
    }

    #[test]
    fn folders_use_current_directory_without_registering_transfer_paths() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Library");
        fs::create_dir(&path).unwrap();
        let mut config = Config::default();
        let mut ui = Ui::new(Lang::En);
        ui.show_library();
        let mut input = InputFrame::default();
        input.nav.confirm = true;
        for external in [true, false] {
            let action: Option<Selected> = if external {
                Some(Box::new(|p| UiAction::JoinDirect(p.display().to_string())))
            } else {
                None
            };
            ui.push(Screen::Folders);
            ui.folders = Some(Picker { selected: action, ..Picker::at_directory(Lang::En, path.clone()) });
            let result = ui.update_folders(&input, &mut config);
            if external {
                assert_eq!(result, Some(UiAction::JoinDirect(path.display().to_string())));
                assert!(config.rom_dirs.is_empty());
            } else {
                assert_eq!(result, Some(UiAction::ConfigChanged));
                assert_eq!(config.rom_dirs, vec![path.clone()]);
            }
            assert_eq!(ui.stack.last(), Some(&Screen::Picker(Purpose::Solo)));
        }
    }
}
