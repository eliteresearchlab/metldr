//! What metldr does with the reader's pages, said before any of it happens. The chat, the word
//! popup, the PDF tools and the Gmail cards start only once the reader accepts. Raise the
//! version in `store::ACCEPTED` when what is sent or kept changes, and everyone is asked again.
use super::*;

const POLICY: &str = "https://github.com/eliteresearchlab/metldr/blob/main/PRIVACY.md";

const POINTS: [(&str, &str); 7] = [
    ("Your chosen model", "Your local model, provider or installed agent can read questions, notes, recent chats, pages and PDFs."),
    ("Gmail", "Your model reads threads on request. Saved summaries can refresh automatically when the message count changes."),
    ("Search everything", "Your model can get your query even without matches and read matching text from saved pages, PDFs and emails."),
    ("Word lookup", "If local lookup fails, dictionaryapi.dev gets the word and language. Your model may then get the sentence."),
    ("Dictation", "Chrome transcribes locally. You can approve sending audio to OpenAI, Groq or a local server. metldr saves no audio."),
    ("Local storage", "Removing metldr clears chats, projects, tasks, schedules, summaries, search text, keys and usage counts stored in Chrome."),
    ("Privacy", "metldr has no server and never sells your data or uses it for ads or training."),
];

fn open_policy(state: &mut State, _: &mut Tx) {
    if web_sys::window().and_then(|window| window.open_with_url_and_target(POLICY, "_blank").ok()).is_none() {
        state.fail(FlowError::Host("The privacy policy could not open.".into()));
    }
}

fn accepted_now(state: &mut State, _: &mut Tx) {
    let Some(updates) = state.updates.clone() else { return };
    spawn_local(async move {
        match store::keep(&[(store::ACCEPTED.0, store::ACCEPTED.1.into())]).await {
            Ok(()) => connect(&updates).await,
            Err(_) => {
                updates.presentation.borrow_mut().error = Some("Your choice could not be saved. Try again.".into());
                updates.changed();
            }
        }
    });
}

pub(super) fn view(state: &State) -> El {
    let (p, typography) = (state.preferences.palette(), state.preferences.typography());
    let point = |(title, text): (&str, &str)| {
        let heading = typography.text(title).font(d::action(typography)).role("heading").level(2);
        let description = typography.text(text).wrap().color(p.ink_2);
        col().w_full().gap(d::HINT).child(heading).child(description)
    };
    let error = state.updates.as_ref().and_then(|updates| updates.presentation.borrow().error.clone());
    let label = "Accept and continue";
    let accept = row()
        .key("data-use-accept").min_h(d::TARGET).px(d::INSET).items_center()
        .radius(p.action_radius()).fill(p.ink).label(label)
        .child(typography.legend(label).color(p.surface));
    let accept = metldr_ui::button::button(accept, Default::default(), accepted_now).press_scale(theme::PRESS_SCALE);
    let policy = conversations::sheet_button(p, typography, "Privacy policy", "data-use-policy".into(), true, open_policy);
    let actions = row().flex_wrap().items_center().gap(d::PAD).child(accept).child(policy);
    let title = hero(typography, "How metldr uses your data", false).color(p.ink);
    let body = col()
        .key("data-use")
        .w_full().max_w(COLUMN).pb(d::INSET)
        .gap(d::INSET)
        .child(title.role("heading").level(1))
        .children(POINTS.map(point))
        .children(error.map(|error| typography.text(error).role("status").wrap().color(p.red)))
        .child(actions);
    let scroll = col().key("data-use-scroll").w_full().grow(1.0).min_h(0.0)
        .px(d::INSET).pt(d::SIDE).items_center().child(body);
    metldr_ui::scroll_area::viewport(scroll, "Data use", false)
}
