use super::*;
use crate::app::remap::{self as mapping, Action, Profile, BUTTONS};
use ebobo_console::System;

pub(super) struct Editor {
    file: PathBuf,
    system: System,
    name: String,
    profile: Profile,
    unreadable: bool,
    undo: Option<Profile>,
    // Rebuild labels only on a change, not on every draw.
    rows: Option<(PadKind, Lang, Vec<Item>)>,
}

const FIRST: i32 = 36;
const PITCH: i32 = 14;

fn action_label(lang: Lang, action: Action) -> &'static str {
    match action {
        Action::A => "A",
        Action::B => "B",
        Action::C => "C",
        Action::X => "X",
        Action::Y => "Y",
        Action::Z => "Z",
        Action::TurboA => lang.tr(S::RemapTurboA),
        Action::TurboB => lang.tr(S::RemapTurboB),
        Action::Select => "Select",
        Action::Mode => "Mode",
        Action::Start => "Start",
        Action::Up => lang.tr(S::RemapUp),
        Action::Down => lang.tr(S::RemapDown),
        Action::Left => lang.tr(S::RemapLeft),
        Action::Right => lang.tr(S::RemapRight),
        Action::Off => lang.tr(S::Off),
        Action::Auto => unreachable!("resolved before display"),
    }
}

impl Editor {
    fn can_reset(&self) -> bool {
        self.unreadable || self.undo.is_some() || self.profile != Profile::default()
    }

    fn items(&mut self, kind: PadKind, lang: Lang) -> &[Item] {
        if self.rows.as_ref().is_none_or(|(k, l, _)| (*k, *l) != (kind, lang)) {
            let (left, right) = glyph_label(Some(kind), Glyph::Shoulders).unwrap().split_once(' ').unwrap();
            let (back, start) = match kind {
                PadKind::Nintendo => ("-", "+"),
                PadKind::PlayStation => ("Share", "Options"),
                PadKind::Xbox => ("View", "Menu"),
                _ => ("Back", "Start"),
            };
            let labels = [
                "", "", "", "", left, right, back, start,
                lang.tr(S::RemapUp), lang.tr(S::RemapDown), lang.tr(S::RemapLeft), lang.tr(S::RemapRight),
            ];
            let mut rows = Vec::with_capacity(BUTTONS + 1);
            for (i, label) in labels.into_iter().enumerate() {
                let value = action_label(lang, self.profile.action(self.system, kind, i));
                rows.push(Item::value(label, value.to_owned(), true));
            }
            let mut reset = Item::new(lang.tr(if self.undo.is_some() { S::RemapUndo } else { S::RemapReset }));
            reset.disabled = !self.can_reset();
            rows.push(reset);
            self.rows = Some((kind, lang, rows));
        }
        &self.rows.as_ref().unwrap().2
    }
}

fn pad_kind(kind: Option<PadKind>, pads: &[PadInfo]) -> PadKind {
    kind.or_else(|| pads.first().map(|p| p.kind)).unwrap_or(PadKind::Generic)
}

impl Ui {
    pub(super) fn open_remap(&mut self, root: &Path, key: ebobo_art::Key, name: &str) {
        let file = mapping::path(root, key);
        let (profile, unreadable) = match Profile::load(&file, key.system) {
            Ok(profile) => (profile, false),
            Err(e) => {
                eprintln!("ebobo: cannot read gamepad layout: {e}");
                self.error(self.t(S::RemapReadError));
                (Profile::default(), true)
            }
        };
        self.remap = Some(Editor {
            file, system: key.system, name: trunc(name, 29), profile, unreadable, undo: None, rows: None,
        });
        self.sel[Screen::Remap.slot()] = 0;
        self.push(Screen::Remap);
    }

    pub(super) fn update_remap(&mut self, input: &InputFrame, pads: &[PadInfo]) -> Option<UiAction> {
        let nav = &input.nav;
        if nav.back {
            self.remap = None;
            self.pop();
            return None;
        }
        let len = BUTTONS + usize::from(self.remap.as_ref()?.can_reset());
        self.menu_step(Screen::Remap, len, nav);
        let row = self.sel[Screen::Remap.slot()];
        let editor = self.remap.as_mut()?;
        let mut next = editor.profile;
        let mut undo = None;
        if row == BUTTONS {
            if !nav.confirm {
                return None;
            }
            if let Some(previous) = editor.undo {
                next = previous;
            } else if !editor.unreadable {
                undo = Some(std::mem::take(&mut next));
            }
        } else if nav.left || nav.right || nav.confirm {
            next.step(editor.system, pad_kind(input.hint_kind, pads), row, nav.left);
        } else {
            return None;
        }
        // A failed write must never leave the screen promising a layout the game won't use.
        if let Err(e) = next.save(&editor.file) {
            eprintln!("ebobo: cannot save gamepad layout: {e}");
            self.error(self.t(S::RemapWriteError));
            return None;
        }
        editor.profile = next;
        editor.unreadable = false;
        editor.undo = undo;
        editor.rows = None;
        if row == BUTTONS && !editor.can_reset() {
            self.sel[Screen::Remap.slot()] = 0;
        }
        None
    }

    pub(super) fn draw_remap(&mut self, c: &mut Canvas, f: &mut Font, kind: Option<PadKind>, pads: &[PadInfo], hits: &mut Vec<(Area, Hit)>) {
        let editor = self.remap.as_mut().unwrap();
        let kind = pad_kind(kind, pads);
        let system = if editor.system == System::Nes { "NES" } else { "Mega Drive" };
        f.draw_centered(c, 8, &editor.name, WHITE, 1);
        f.draw(c, 24, 22, self.lang.tr(S::PadConnected), SEC, 1);
        f.draw(c, 236 - f.width(system, 1), 22, system, SEC, 1);
        let selected = self.sel[Screen::Remap.slot()];
        Self::draw_rows(c, f, editor.items(kind, self.lang), selected, FIRST, PITCH, hits);
        for (i, face) in [Face::South, Face::East, Face::West, Face::North].into_iter().enumerate() {
            let y = FIRST + i as i32 * PITCH;
            if selected == i {
                c.fill_rect(23, y - 2, 11, 12, PANEL);
            }
            draw_face(c, 24, y, kind, face);
        }
    }
}
