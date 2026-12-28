pub(super) use super::theme::{Palette, Typography};
use super::*;
use crate::preferences::{
    UiPreferenceSnapshot, UiPreferenceStatus, UiPreferenceSubscription, UiPreferences,
};
use ::rune::{El, col};
use wasm_bindgen_futures::JsFuture;

#[derive(Clone, Copy)]
pub(super) enum Action {
    Theme(&'static str),
    Size(&'static str),
    Sound(bool),
    /// A molded theme's key colour.
    KeyColor(crate::preferences::KeyColor),
    RetryAppearance,
    RetrySound,
    RetrySetup,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Control {
    #[default]
    Theme,
    Size,
    Sound,
}

impl Control {
    fn status_key(self) -> &'static str {
        if self == Self::Sound {
            "preferences-sound-wait"
        } else {
            "preferences-appearance-wait"
        }
    }

    fn return_key(self) -> &'static str {
        match self {
            Self::Theme => "preferences-theme",
            Self::Size => "preferences-text-size",
            Self::Sound => "preferences-sound",
        }
    }
}

#[derive(Default)]
pub(super) struct Preferences {
    preferences: Option<UiPreferences>,
    subscription: Option<UiPreferenceSubscription>,
    pending: Option<Rc<Cell<Option<UiPreferenceSnapshot>>>>,
    snapshot: Option<UiPreferenceSnapshot>,
    failed: bool,
    key_failed: bool,
    parking: Option<Control>,
    last_appearance: Control,
    /// Palette and text scale of `snapshot`, computed once per change and lent by reference
    /// while drawing.
    look: Look,
}

struct Look {
    palette: Palette,
    scale: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            palette: Palette::for_theme("dark"),
            scale: 1.0,
        }
    }
}

impl Preferences {
    pub(super) fn setup(&mut self, wake: ::rune::Waker) {
        self.close();
        let result = (|| {
            let preferences = UiPreferences::new()?;
            let pending = Rc::new(Cell::new(None));
            let changed = Rc::clone(&pending);
            let subscription = preferences.subscribe(move |snapshot| {
                changed.set(Some(snapshot));
                wake();
            })?;
            Ok::<_, JsValue>((preferences, subscription, pending))
        })();
        match result {
            Ok((preferences, subscription, pending)) => {
                self.preferences = Some(preferences);
                self.subscription = Some(subscription);
                self.pending = Some(pending);
                self.failed = false;
            }
            Err(_) => self.failed = true,
        }
    }

    pub(super) fn poll(&mut self) -> bool {
        let next = self.pending.as_ref().and_then(|pending| pending.take());
        let changed = next.is_some_and(|snapshot| self.snapshot != Some(snapshot));
        let snapshot = next.or(self.snapshot);
        let completed = self.parking.is_some_and(|control| {
            snapshot.is_some_and(|snapshot| {
                !busy(if control == Control::Sound {
                    snapshot.sound_status()
                } else {
                    snapshot.appearance_status()
                })
            })
        });
        if completed {
            self.parking = None;
        }
        if !changed {
            return completed;
        }
        let Some(snapshot) = snapshot else {
            return completed;
        };
        #[cfg(target_arch = "wasm32")]
        if let Some(root) = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.document_element())
        {
            if self
                .snapshot
                .is_none_or(|old| old.theme_key() != snapshot.theme_key())
            {
                let _ = root.set_attribute("data-theme", snapshot.theme_key());
                if let Some(root) = root.dyn_ref::<web_sys::HtmlElement>() {
                    let _ = root.style().set_property(
                        "color-scheme",
                        if snapshot.theme_key() == "light" {
                            "light"
                        } else {
                            "dark"
                        },
                    );
                }
            }
            if self
                .snapshot
                .is_none_or(|old| old.size_key() != snapshot.size_key())
            {
                if snapshot.size_key() == "medium" {
                    let _ = root.remove_attribute("data-font-size");
                } else {
                    let _ = root.set_attribute("data-font-size", snapshot.size_key());
                }
            }
        }
        self.snapshot = Some(snapshot);
        self.look = Look {
            palette: Palette::with_key(snapshot.theme_key(), Some(super::theme::in_srgb(snapshot.key_color().lch()))),
            scale: scale(snapshot.size_key()),
        };
        true
    }

    pub(super) fn close(&mut self) {
        self.subscription.take();
        self.preferences.take();
        self.pending.take();
        self.parking = None;
    }

    pub(super) fn snapshot(&self) -> Option<UiPreferenceSnapshot> {
        self.snapshot
    }

    pub(super) fn retry_setup(&mut self, wake: ::rune::Waker, tx: &mut Tx) {
        self.setup(wake);
        if !self.failed {
            self.park(Control::Theme, tx);
        }
    }

    fn park(&mut self, control: Control, tx: &mut Tx) {
        self.parking = Some(control);
        tx.focus(control.status_key());
    }

    pub(super) fn apply(&mut self, action: Action, tx: &mut Tx) {
        if let Action::KeyColor(color) = action {
            if let Some(preferences) = &self.preferences {
                self.key_failed = preferences.set_key_color(color.key().into()).is_err();
            }
            return;
        }
        let control = match action {
            Action::Theme(_) => {
                self.last_appearance = Control::Theme;
                Control::Theme
            }
            Action::Size(_) => {
                self.last_appearance = Control::Size;
                Control::Size
            }
            Action::RetryAppearance => self.last_appearance,
            Action::Sound(_) | Action::RetrySound => Control::Sound,
            Action::RetrySetup | Action::KeyColor(_) => return,
        };
        self.park(control, tx);
        let Some(preferences) = &self.preferences else {
            return;
        };
        let promise = match action {
            Action::Theme(value) => preferences.set_theme(value.into()),
            Action::Size(value) => preferences.set_font_size(value.into()),
            Action::RetryAppearance => preferences.retry_appearance(),
            Action::Sound(value) => {
                let _ = preferences.set_sounds_enabled(value);
                return;
            }
            Action::RetrySound => {
                let _ = preferences.retry_sound();
                return;
            }
            Action::RetrySetup | Action::KeyColor(_) => return,
        };
        if let Ok(promise) = promise {
            spawn_local(async move {
                let _ = JsFuture::from(promise).await;
            });
        }
    }

    #[cfg(test)]
    pub(super) fn set_theme(&mut self, theme: &str) {
        self.look.palette = Palette::for_theme(theme);
    }

    pub(super) fn palette(&self) -> &Palette {
        &self.look.palette
    }

    pub(super) fn typography(&self) -> Typography {
        Typography::new(self.look.scale, &self.look.palette)
    }

    fn notice(
        &self,
        control: Control,
        phase: UiPreferenceStatus,
        message: impl Into<String>,
    ) -> El {
        let parked = self
            .parking
            .is_some_and(|pending| pending.status_key() == control.status_key());
        let notice = self
            .typography()
            .text(message)
            .role(if failed(phase) { "alert" } else { "status" })
            .wrap();
        // Only a failure is worth reading; the rest is for screen readers and takes no room.
        let notice = if failed(phase) {
            notice.color(self.palette().red)
        } else {
            notice.absolute(0.0, 0.0).h(1.0).color(self.palette().surface.alpha(0.0))
        };
        if parked {
            // Removing this scope restores focus only while focus still belongs to it.
            notice
                .key(control.status_key())
                .focusable(true)
                .tab_index(-1)
                .focus_return(self.parking.unwrap().return_key())
        } else {
            notice.key(if control == Control::Sound {
                "preferences-sound-status"
            } else {
                "preferences-appearance-status"
            })
        }
    }

    pub(super) fn view(&self, s: &State, popup: &mut Option<El>) -> El {
        use crate::preferences::KeyColor;
        use metldr_ui::select::Item;
        const THEMES: [(&str, &str); 5] = [
            ("catppuccin", "Dark"), ("gruvbox", "Gruvbox"), ("cyberpunk", "Cyberpunk"),
            ("light", "Light"), ("hardware", "Hardware"),
        ];
        const SIZES: [(&str, &str); 3] = [("small", "Small"), ("medium", "Medium"), ("large", "Large")];
        fn items(prefix: &str, values: &[(&str, &str)]) -> Rc<[Item]> {
            values.iter().map(|(key, name)| Item {
                key: format!("preferences-{prefix}-{key}"), label: (*name).into(), disabled: false
            }).collect()
        }
        thread_local! {
            static THEMES_MENU: Rc<[Item]> = items("theme", &THEMES);
            static SIZES_MENU: Rc<[Item]> = items("size", &SIZES);
            static COLORS_MENU: Rc<[Item]> = items("key", &KeyColor::ALL.map(|c| (c.key(), c.label())));
        }
        let retry = |label, key: &'static str, action| rows::action(s, key, label, false, true, Cue::Press,
            move |s, tx| s.preference(action, tx)).self_start();
        if self.failed {
            return col().child(rows::status(s, "Couldn’t load preferences.", true))
                .child(retry("Retry preferences", "preferences-retry", Action::RetrySetup));
        }
        let Some(snapshot) = self.snapshot else { return rows::status(s, "Loading preferences…", false); };
        let appearance = snapshot.appearance_status();
        let sound = snapshot.sound_status();
        let enabled = !busy(appearance);
        let mut controls = vec![rows::select(s, popup, Control::Theme.return_key(), "Theme", THEMES_MENU.with(Rc::clone),
            THEMES.iter().position(|v| v.0 == snapshot.theme_key()), enabled, |s, i, tx| s.preference(Action::Theme(THEMES[i].0), tx))];
        if self.palette().molded() {
            controls.push(rows::select(s, popup, "preferences-key-colour", "Key colour", COLORS_MENU.with(Rc::clone),
                KeyColor::ALL.iter().position(|v| *v == snapshot.key_color()), enabled,
                |s, i, tx| s.preference(Action::KeyColor(KeyColor::ALL[i]), tx)));
        }
        controls.push(rows::select(s, popup, Control::Size.return_key(), "Text size", SIZES_MENU.with(Rc::clone),
            SIZES.iter().position(|v| v.0 == snapshot.size_key()), enabled, |s, i, tx| s.preference(Action::Size(SIZES[i].0), tx)));
        controls.push(rows::switch(s, Control::Sound.return_key(), "Interaction sounds", snapshot.sounds_enabled(),
            !busy(sound), |s, on, tx| s.preference(Action::Sound(on), tx)));
        let mut result = rows::list(s, controls).child(self.notice(Control::Theme, appearance, status(true, appearance)));
        if failed(appearance) {
            result = result.child(retry("Retry appearance", "preferences-retry-appearance", Action::RetryAppearance));
        }
        if self.key_failed {
            result = result.child(rows::status(s, "Couldn’t save the key colour. Your choice still applies here.", true))
                .child(retry("Retry key colour", "preferences-retry-key", Action::KeyColor(snapshot.key_color())));
        }
        result = result.child(self.notice(Control::Sound, sound, status(false, sound)));
        if failed(sound) {
            result = result.child(retry("Retry sound", "preferences-retry-sound", Action::RetrySound));
        }
        result
    }
}

fn busy(status: UiPreferenceStatus) -> bool {
    matches!(status, UiPreferenceStatus::Loading | UiPreferenceStatus::Saving)
}

fn failed(status: UiPreferenceStatus) -> bool {
    matches!(status, UiPreferenceStatus::LoadFailed | UiPreferenceStatus::SaveFailed)
}

fn status(appearance: bool, status: UiPreferenceStatus) -> &'static str {
    use UiPreferenceStatus::*;
    match (appearance, status) {
        (true, Loading) => "Loading appearance…",
        (true, Saving) => "Saving appearance…",
        (true, Saved) => "Appearance saved.",
        (true, LoadFailed) => "Couldn’t load appearance. Choose a setting or retry.",
        (true, SaveFailed) => "Couldn’t save appearance. Your choice still applies here.",
        (false, Loading) => "Loading sound…",
        (false, Saving) => "Saving sound…",
        (false, Saved) => "Sound saved.",
        (false, LoadFailed) => "Couldn’t load sound. Choose a setting or retry.",
        (false, SaveFailed) => "Couldn’t save sound. Your choice still applies here.",
    }
}


fn scale(font_size: &str) -> f32 {
    match font_size {
        "small" => 0.9375,
        "large" => 1.125,
        _ => 1.0,
    }
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn live_messages_preserve_roles_across_updates() {
        fn view(phase: &usize, _: &mut Cx<usize>) -> El {
            ::rune::text(["Saving", "Save failed", "Saved"][*phase])
                .key("notice")
                .role(["status", "alert", "text"][*phase])
        }
        let mut rt = ::rune::Runtime::new(0, view, (480.0, 320.0), ::rune::Env::default());
        for (phase, role) in ["status", "alert", "text"].into_iter().enumerate() {
            rt.update(|state, _| *state = phase);
            rt.frame(0.0);
            let items: Vec<serde_json::Value> = serde_json::from_str(&rt.a11y_json()).unwrap();
            assert_eq!(items.len(), 1);
            assert_eq!(items[0]["k"], role);
            assert_eq!(items[0]["t"], ["Saving", "Save failed", "Saved"][phase]);
        }
    }

    #[test]
    fn an_answer_is_read_after_its_question_inside_the_conversation() {
        fn view(_: &(), _: &mut Cx<()>) -> El {
            col().w_full().role("region").label("Conversation").children([
                ::rune::text("Question"),
                col().role("article").child(::rune::text("Answer")),
            ])
        }
        let mut rt = ::rune::Runtime::new((), view, (480.0, 320.0), ::rune::Env::default());
        rt.frame(0.0);
        let items: Vec<serde_json::Value> = serde_json::from_str(&rt.a11y_json()).unwrap();
        let kinds: Vec<&str> = items.iter().filter_map(|item| item["k"].as_str()).collect();
        assert_eq!(kinds, ["region", "text", "article", "text"]);
        assert_eq!(items[2]["parent"], items[0]["p"]);
        assert_eq!(items[3]["parent"], items[2]["p"]);
    }

    #[test]
    fn preference_status_returns_focus_without_overriding_another_control() {
        fn view(state: &State, _: &mut Cx<State>) -> El {
            let waiting = state.preferences.parking.is_some();
            col()
                .w_full()
                .child(
                    col().key("preferences-theme").child(
                        ::rune::text("Selected theme")
                            .key("theme-choice")
                            .role("button")
                            .focusable(!waiting)
                            .disabled(waiting)
                            .focus_selected(true),
                    ),
                )
                .child(state.preferences.notice(
                    Control::Theme,
                    if waiting {
                        UiPreferenceStatus::Saving
                    } else {
                        UiPreferenceStatus::Saved
                    },
                    "Appearance status",
                ))
                .child(
                    ::rune::text("Other control")
                        .key("other")
                        .role("button")
                        .focusable(true),
                )
        }
        fn focused(runtime: &::rune::Runtime<State>) -> Option<String> {
            runtime
                .elements()
                .into_iter()
                .find(|element| element.focused)
                .and_then(|element| element.key)
        }
        for moved in [false, true] {
            let mut runtime = ::rune::Runtime::new(
                State::default(),
                view,
                (400.0, 400.0),
                ::rune::Env::default(),
            );
            runtime.frame(0.0);
            runtime.update(|state, tx| state.preferences.park(Control::Theme, tx));
            runtime.frame(0.0);
            assert_eq!(
                focused(&runtime).as_deref(),
                Some(Control::Theme.status_key())
            );
            if moved {
                runtime.update(|_, tx| tx.focus("other"));
                runtime.frame(0.0);
            }
            runtime.update(|state, _| state.preferences.parking = None);
            runtime.frame(0.0);
            assert_eq!(
                focused(&runtime).as_deref(),
                Some(if moved { "other" } else { "theme-choice" })
            );
        }
    }
}
