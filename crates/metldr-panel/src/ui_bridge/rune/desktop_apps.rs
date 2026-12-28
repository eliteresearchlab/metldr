//! Desktop apps that use metldr's browser tools: their rows in Settings, and the card in the
//! chat when one asks to be let in or for a tab.
use super::cards::{fact, facts, note, pill, press, title};
use super::theme::settings as d;
use super::*;
use crate::flow::AppChange;
use crate::interaction_audio::Cue;
use crate::model::{AppState, ApprovalMode, DesktopAppView, PageView};

/// A pressable text of full touch height.
const TARGET: f32 = 44.0;
const RECONNECT: &str = "Reload the panel to reconnect.";

/// The row in the settings index; none before the companion has looked for apps.
pub(super) fn index(s: &State, selected: Option<Destination>, apps: &[DesktopAppView]) -> Option<El> {
    let n = apps.iter().filter(|app| matches!(app.state, Some(AppState::Connected | AppState::Allowed))).count();
    let value = if n == 0 { "None".into() } else { format!("{n} connected") };
    (!apps.is_empty()).then(|| Destination::Apps.row(s, selected, &value))
}

fn row_key(app: &DesktopAppView) -> String {
    format!("settings-app-{}", app.app)
}

/// Moves to the first app that can be connected here.
pub(super) fn focus(s: &State, tx: &mut Tx) {
    if let Some(core) = s.core()
        && let Some(app) = core.page.view.borrow().agent_settings.apps.iter().find(|app| app.state.is_some())
    {
        tx.focus(row_key(app));
    }
}

/// Every desktop app metldr knows, each with its one action.
pub(super) fn page(s: &State) -> El {
    let core = s.core().filter(|core| core.ensure_current().is_ok() && core.flow().is_connected());
    let mut out = col().w_full().gap(d::FIELD_GAP);
    if core.is_none() {
        out = out.child(rows::status(s, RECONNECT, true));
    }
    let Some(page) = s.core() else { return out };
    list(s, out, &page.page.view.borrow().agent_settings.apps, core.is_some())
}

fn list(s: &State, out: El, apps: &[DesktopAppView], enabled: bool) -> El {
    out.child(rows::hint(s, "A connected app can ask for a tab. You lend one at a time."))
        .child(rows::list(s, apps.iter().map(|app| app_row(s, app, enabled))))
}

fn app_row(s: &State, app: &DesktopAppView, enabled: bool) -> El {
    let words = match (app.state, &app.config) {
        (Some(AppState::Connected), _) => "Connected. Restart the app, then ask it to use metldr.",
        (Some(AppState::Allowed), _) => "Connected",
        (Some(AppState::Elsewhere), _) => "Connected in another browser profile",
        (Some(AppState::Revoked), _) => "Access is off, but its settings still name metldr.",
        (_, Some(path)) => path.as_str(),
        (Some(AppState::Off), None) => "Has no settings file yet",
        (None, None) if app.local_config => "Not found",
        (None, None) => "Add metldr in the app’s settings.",
    };
    let line = match &app.notice {
        Some(notice) => rows::status(s, notice, true),
        None => rows::hint(s, words),
    };
    let action = app.state.map(|state| match state {
        AppState::Off => (AppChange::Connect, "Connect"),
        AppState::Elsewhere => (AppChange::Connect, "Connect here"),
        AppState::Connected | AppState::Allowed => (AppChange::Disconnect, "Disconnect"),
        AppState::Revoked => (AppChange::Disconnect, "Try again"),
    });
    let shown = s.app_rows.borrow_mut().entry(app.app.clone()).or_default().clone();
    shown.draw(action.map_or("", |(_, verb)| verb).into(), cards::now_ms());
    let t = s.preferences.typography();
    let label = t.text(&app.label).font(d::label(t)).wrap_anywhere();
    row()
        .w_full()
        .min_h(d::LIST_ROW)
        .py(d::PAD)
        .gap(d::GAP)
        .items_center()
        .child(col().grow(1.0).shrink().min_w(0.0).child(label).child(line))
        .children(action.map(|(change, verb)| {
            let name = app.app.clone();
            rows::action(s, row_key(app), verb, false, enabled, Cue::Press, move |s, _| {
                if shown.press(cards::now_ms()) {
                    s.change_app(change, &name);
                }
            })
                .label(format!("{verb} {}", app.label))
                .mr(-d::GAP)
        }))
}

/// The app that asks and can be answered here.
fn asking(apps: &[DesktopAppView]) -> Option<&DesktopAppView> {
    apps.iter().find(|app| app.asking && matches!(app.state, Some(AppState::Connected | AppState::Allowed)))
}

/// Only a loan names a page. Changing tabs leaves the first Allow request unchanged.
fn card_key(app: &DesktopAppView, page: Option<&str>) -> String {
    if app.state == Some(AppState::Allowed) {
        format!("{}:lend:{page:?}", app.app)
    } else {
        format!("{}:allow", app.app)
    }
}

/// The card of the app that asks, if one does.
pub(super) fn ask(state: &State, view: &PageView, enabled: bool) -> Option<El> {
    let app = asking(&view.agent_settings.apps);
    let page = view.source.as_ref().map(|source| source.id.as_str());
    let card = app.map(|app| card_key(app, page)).unwrap_or_default();
    state.app_card.draw(card, cards::now_ms());
    let app = app?;
    let (p, typography) = (state.preferences.palette(), state.preferences.typography());
    let source = view.source.as_ref();
    let idle = enabled && view.active_run().is_none();
    let key = |name: &str| format!("app-ask-{name}:{}", app.app);
    let (app_key, label) = (app.app.clone(), app.label.clone());
    let card = theme::card(p).key(key("card")).role("group").label(format!("Request from {label}"));
    let (card, main) = match app.state? {
        AppState::Connected => {
            let card = card
                .child(title(typography, format!("{label} wants to use metldr")))
                .child(note(p, typography, "It can then ask for a tab, and sends what it reads there to its own service. It sees nothing until you lend one."));
            let main = pill(p, typography, "Allow", key("allow"), enabled, true).min_h(TARGET).radius(TARGET / 2.0);
            (card, press(main, typography, enabled, move |state: &mut State, _| {
                if !state.app_card.early(true) {
                    state.sound(Cue::Press);
                    state.change_app(AppChange::Allow, &app_key)
                }
            }))
        }
        AppState::Allowed => {
            let steps = match view.approval_mode {
                ApprovalMode::Ask => "It reads this tab. Its plan and each action ask you first.",
                ApprovalMode::Auto => "It reads this tab. This chat is set to Auto, so only its plan and risky actions ask you.",
                ApprovalMode::Full => "It reads this tab. This chat has Full access, so nothing but a secret asks you.",
            };
            let card = card
                .child(title(typography, format!("{label} asks for a tab")))
                .children(source.map(|source| {
                    let name = if source.title.is_empty() { &source.url } else { &source.title };
                    facts(p, [fact(p, typography, "Tab", name), fact(p, typography, "Address", &source.url)])
                }))
                .child(note(p, typography, steps));
            let main = if source.is_some() { "Lend this tab" } else { "Use this page" };
            let main = pill(p, typography, main, key("lend"), idle, true).min_h(TARGET).radius(TARGET / 2.0);
            let lend = source.is_some();
            (card, press(main, typography, idle, move |state: &mut State, tx| {
                if state.app_card.early(true) {
                    return;
                }
                if lend { state.lend_tab(&app_key, &label) } else { state.capture(tx) }
            }))
        }
        _ => return None,
    };
    let app_key = app.app.clone();
    let later = pill(p, typography, "Not now", key("later"), enabled, false).min_h(TARGET).radius(TARGET / 2.0);
    let later = press(later, typography, enabled, move |state: &mut State, _| {
        state.sound(Cue::Press);
        state.change_app(AppChange::Dismiss, &app_key)
    });
    let card = card.children(app.notice.as_ref().map(|notice| rows::status(state, notice, true)));
    Some(card.child(cards::choices([later, main])))
}

impl State {
    fn change_app(&mut self, change: AppChange, app: &str) {
        let Some(updates) = self.updates.clone() else { return };
        let Some(core) = self.core().filter(|core| core.flow().is_connected()).cloned() else {
            return self.fail(FlowError::Host(RECONNECT.into()));
        };
        if let Err(error) = core.ensure_current() {
            return self.fail(error);
        }
        let app = app.to_owned();
        spawn_local(async move {
            let result = core.flow().app_change(change, &app).await.and_then(|view| core.accept(view, |_| ()));
            updates.finish(result);
        });
    }
}

#[cfg(test)]
mod checks {
    use super::cards::Shown;
    use super::*;

    #[test]
    fn one_press_answers_one_card() {
        let shown = Shown::default();
        shown.draw("cursor:allow".into(), 1_000.0);
        assert!(shown.settled(9_000.0));
        shown.draw("cursor:lend".into(), 9_000.0);
        shown.draw("cursor:lend".into(), 9_300.0);
        assert!(!shown.settled(9_499.0) && shown.settled(9_500.0), "drawing it again changes nothing");

        let app = |app: &str, state| DesktopAppView {
            app: app.into(),
            label: app.into(),
            config: None,
            local_config: true,
            state,
            asking: true,
            notice: None,
        };
        let apps = [app("codex_app", Some(AppState::Off)), app("opencode_desktop", Some(AppState::Elsewhere)), app("cursor", Some(AppState::Allowed))];
        assert_eq!(asking(&apps).unwrap().app, "cursor", "an app that cannot be answered hides nobody");
        assert!(asking(&apps[..2]).is_none());

        let allow = app("cursor", Some(AppState::Connected));
        assert_eq!(card_key(&allow, None), card_key(&allow, Some("second")));
        assert_ne!(card_key(&apps[2], Some("first")), card_key(&apps[2], Some("second")));

        let state = State::default();
        let _ = list(&state, col(), &apps, true);
        let cursor = state.app_rows.borrow()["cursor"].clone();
        let codex = state.app_rows.borrow()["codex_app"].clone();
        assert!(!codex.press(cards::now_ms()));
        let now = cards::now_ms() + 500.0;
        assert!(codex.press(now) && !codex.press(now + 100.0));
        assert!(cursor.settled(now), "another row has its own guard");
        cursor.draw(String::new(), 0.0);
        cursor.draw("Disconnect".into(), cards::now_ms() - 500.0);
        assert!(cursor.settled(cards::now_ms()));
        let _ = app_row(&state, &app("cursor", Some(AppState::Off)), true);
        assert!(!cursor.press(cards::now_ms()), "Disconnect just changed to Connect");
    }
}
