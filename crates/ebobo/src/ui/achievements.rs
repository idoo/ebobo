//! The account and last solo game's progress live only in this process.

use super::*;
use crate::app::AchievementEvent;
use std::collections::VecDeque;

#[derive(Default, PartialEq, Eq)]
enum Session {
    #[default]
    SignedOut,
    SigningIn,
    Failed,
    SignedIn,
}

struct Progress {
    title: String,
    unlocked: u32,
    total: u32,
}

#[derive(Default)]
pub(super) struct Achievements {
    username: String,
    session: Session,
    offline: bool,
    progress: Option<Progress>,
    // Several unlocks can land on the same frame. Give each a full turn.
    awards: VecDeque<(String, String, f32)>,
}

impl Ui {
    pub(super) fn open_achievements(&mut self) -> Option<UiAction> {
        self.sel[Screen::Achievements.slot()] = 0;
        self.push(Screen::Achievements);
        None
    }

    pub(super) fn update_achievements(&mut self, nav: &Nav) -> Option<UiAction> {
        if nav.back {
            self.pop();
            return None;
        }
        let logged_in = self.achievements.session == Session::SignedIn;
        let row = self.menu_step(Screen::Achievements, if logged_in { 2 } else { 1 }, nav)?;
        match self.achievements.session {
            Session::SignedOut | Session::Failed => {
                let username = std::mem::take(&mut self.achievements.username);
                self.open_field(Field::AchievementUser, username);
                None
            }
            Session::SignedIn if row == 0 => {
                self.pop();
                None
            }
            Session::SigningIn | Session::SignedIn => Some(UiAction::AchievementLogout),
        }
    }

    pub(super) fn achievement_username(&mut self, username: String) {
        if username.is_empty() {
            self.toast(self.t(S::RaNeedUser));
            return;
        }
        self.achievements.username = username;
        self.pop();
        self.open_field(Field::AchievementPassword, String::new());
    }

    pub(super) fn achievement_password(&mut self) -> Option<UiAction> {
        if self.field.is_empty() {
            self.toast(self.t(S::RaNeedPassword));
            return None;
        }
        self.pop();
        self.achievements.session = Session::SigningIn;
        Some(UiAction::AchievementLogin)
    }

    // Called synchronously by App::perform. Secrets never enter a cloneable,
    // printable UiAction or the configuration, even on failure.
    pub(crate) fn take_achievement_login(&mut self) -> (&str, String) {
        (&self.achievements.username, std::mem::take(&mut self.field))
    }

    pub(crate) fn achievement_logout(&mut self) {
        self.achievements = Achievements::default();
        self.sel[Screen::Achievements.slot()] = 0;
    }

    pub(crate) fn achievement_game_started(&mut self) {
        self.achievements.progress = None;
    }

    pub(crate) fn achievement_game_ended(&mut self) {
        self.achievements.awards.clear();
    }

    pub(super) fn achievement_session_active(&self) -> bool {
        matches!(self.achievements.session, Session::SigningIn | Session::SignedIn)
    }

    pub(crate) fn achievement_event(&mut self, event: AchievementEvent) {
        use AchievementEvent::*;
        let on_account = self.stack.last() == Some(&Screen::Achievements);
        match event {
            LoggedIn => {
                self.achievements.session = Session::SignedIn;
                if on_account {
                    self.press = None;
                } else {
                    self.toast(self.t(S::RaLoginOk));
                }
            }
            LoginFailed => {
                self.achievements.session = Session::Failed;
                if on_account {
                    self.press = None;
                } else {
                    self.toast(self.t(S::RaLoginFailed));
                }
            }
            Loaded { title, unlocked, total } => {
                if total == 0 {
                    self.toast(self.t(S::RaEmpty));
                } else {
                    self.toast(&format!("{}: {unlocked}/{total}", self.t(S::RaCount)));
                }
                self.achievements.progress = Some(Progress { title, unlocked, total });
            }
            UnknownGame => self.toast(self.t(S::RaUnknownGame)),
            LoadFailed => self.toast(self.t(S::RaLoadFailed)),
            Unlocked { title, points } => {
                if let Some(game) = &mut self.achievements.progress {
                    game.unlocked = game.unlocked.saturating_add(1).min(game.total);
                }
                let label = format!("{} +{points}", self.t(S::RaUnlock));
                self.achievements.awards.push_back((label, trunc(&title, 28), 3.5));
            }
            ServerError => self.toast(self.t(S::RaServerError)),
            Disconnected => {
                self.achievements.offline = true;
                self.toast(self.t(S::RaDisconnected));
            }
            Reconnected => {
                self.achievements.offline = false;
                self.toast(self.t(S::RaReconnected));
            }
        }
    }

    pub(super) fn tick_achievements(&mut self, secs: f32) {
        if !self.is_visible() && let Some((_, _, left)) = self.achievements.awards.front_mut() {
            *left -= secs;
            if *left <= 0.0 {
                self.achievements.awards.pop_front();
            }
        }
    }

    pub(super) fn draw_unlock(&self, c: &mut Canvas, f: &mut Font) {
        let Some((label, title, _)) = self.achievements.awards.front() else { return };
        let w = f.width(title, 1).max(f.width(label, 1) + 12) + 16;
        let x = (256 - w) / 2;
        c.fill_rect(x, 171, w, 30, TOAST_BG);
        tick(c, x + 8, 176, OK);
        f.draw(c, x + 20, 176, label, OK, 1);
        f.draw(c, x + 8, 188, title, WHITE, 1);
    }

    pub(super) fn pause_achievement_title(&self, name: &str) -> String {
        if let Some(game) = self.achievements.progress.as_ref().filter(|game| game.total != 0) {
            let progress = format!("RA {}/{}", game.unlocked, game.total);
            let title = trunc(name, 28 - progress.len());
            format!("{title}  {progress}")
        } else {
            trunc(name, 30)
        }
    }

    pub(super) fn draw_achievements(&self, c: &mut Canvas, f: &mut Font, h: &mut Vec<(Area, Hit)>) {
        let ra = &self.achievements;
        f.draw_centered(c, 24, self.t(S::Achievements), WHITE, 1);
        f.draw_centered(c, 40, self.t(S::RaSolo), SEC, 1);
        let action = match ra.session {
            Session::SignedOut => {
                f.draw_centered(c, 80, self.t(S::RaSession), WHITE, 1);
                f.draw_centered(c, 96, self.t(S::RaNoPassword), SEC, 1);
                S::RaLogin
            }
            Session::Failed => {
                f.draw_centered(c, 80, self.t(S::RaFailed), ERR, 1);
                f.draw_centered(c, 96, self.t(S::RaCheck), SEC, 1);
                S::RaRetry
            }
            Session::SigningIn => {
                f.draw_centered(c, 80, self.t(S::RaPending), WARN, 1);
                f.draw_centered(c, 96, &trunc(&ra.username, 28), WHITE, 1);
                S::Cancel
            }
            Session::SignedIn => {
                f.draw_centered(c, 68, &trunc(&ra.username, 28), WHITE, 1);
                let (state, color) = if ra.offline { (S::RaOffline, WARN) } else { (S::RaSignedIn, OK) };
                f.draw_centered(c, 82, self.t(state), color, 1);
                if let Some(game) = &ra.progress {
                    f.draw_centered(c, 106, &trunc(&game.title, 28), WHITE, 1);
                    if game.total == 0 {
                        f.draw_centered(c, 120, self.t(S::RaNoAwards), SEC, 1);
                    } else {
                        let n = format!("{}: {}/{}", self.t(S::RaUnlocked), game.unlocked, game.total);
                        f.draw_centered(c, 120, &n, SEC, 1);
                    }
                }
                let rows = [Item::new(self.t(S::Back)), Item::new(self.t(S::RaLogout))];
                Self::draw_rows(c, f, &rows, self.sel[Screen::Achievements.slot()], 152, 20, h);
                return;
            }
        };
        Self::draw_rows(c, f, &[Item::new(self.t(action))], 0, 152, 20, h);
    }
}
