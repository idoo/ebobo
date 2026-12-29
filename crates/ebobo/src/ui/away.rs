use super::*;

impl Ui {
    /// A fresh Start / Space press, not a held gameplay button, or a full tap
    /// on the same row. The menu shortcut remains available while waiting.
    pub(crate) fn continue_alone(&mut self, input: &InputFrame) -> bool {
        self.pointer(input).options || input.nav.options
    }

    pub(crate) fn draw_away(&mut self, c: &mut Canvas, f: &mut Font, input: &InputFrame, countdown: Option<u8>, synced: bool) {
        c.dim(0.65);
        if let Some(seconds) = countdown {
            if synced {
                f.draw_centered(c, 90, self.t(S::ResumingGame), WHITE, 1);
                let digit = match seconds { 3 => "3", 2 => "2", _ => "1" };
                f.draw_centered(c, 110, digit, WHITE, 4);
            } else {
                f.draw_centered(c, 116, self.t(S::SyncingGame), WHITE, 1);
            }
            return;
        }

        c.fill_rect(12, 80, 232, 80, PANEL);
        c.rect(12, 80, 232, 80, SEC);
        f.draw_centered(c, 90, self.t(S::Paused), WHITE, 2);
        f.draw_centered(c, 114, self.t(S::AwaitingReturn), WHITE, 1);
        let area = Area { x: 20, y: 132, w: 216, h: 20 };
        let action = Hit::Key(Key::Options);
        let pressed = self.press.is_some_and(|p| p.hit == action);
        c.fill_rect(area.x, area.y, area.w, area.h, if pressed { DIS_BAR } else { ACCENT });
        let label = self.t(S::ContinueAlone);
        let gw = glyph_width(f, input.hint_kind, Glyph::Options, false);
        let x = (256 - gw - 8 - f.width(label, 1)) / 2;
        draw_glyph(c, f, x, 138, input.hint_kind, Glyph::Options, false);
        f.draw(c, x + gw + 8, 138, label, WHITE, 1);
        self.regions.push((area, action));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continue_alone_needs_a_full_tap_or_new_options_press() {
        let mut ui = Ui::new(Lang::Ru);
        let mut input = InputFrame::default();
        ui.hide();
        ui.draw_away(&mut Canvas::new(), &mut Font::new(), &input, None, true);
        let inside = Some((128, 140));
        input.pointer = vec![PointerEvent::Up(inside)];
        assert!(!ui.continue_alone(&input));
        input.pointer = vec![PointerEvent::Down(inside), PointerEvent::Up(None)];
        assert!(!ui.continue_alone(&input));
        input.pointer = vec![PointerEvent::Down(inside), PointerEvent::Up(inside)];
        assert!(ui.continue_alone(&input));
        input.pointer.clear();
        input.nav.confirm = true;
        assert!(!ui.continue_alone(&input));
        input.nav.options = true;
        assert!(ui.continue_alone(&input));
    }
}
