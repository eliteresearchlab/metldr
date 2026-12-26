//! What metldr does with the reader's pages, said before any of it happens. The chat, the word
//! popup, the PDF tools and the Gmail cards start only once the reader accepts. Raise `VERSION`
//! when what is sent or kept changes, and everyone is asked again.
use super::*;

/// Where the accepted version is kept, in `chrome.storage.local`; the content scripts read it too
/// (`src/content-ui/accepted.ts`).
const KEY: &str = "dataUse";
const VERSION: f64 = 1.0;
const POLICY: &str = "https://github.com/eliteresearchlab/metldr/blob/main/PRIVACY.md";

const POINTS: [(&str, &str); 4] = [
    ("Sent to the model you choose", "Your questions, and the page, PDF or Gmail thread they are about. An open thread is summarized as you read it. The model runs on this device, at the service your key belongs to, or in your installed agent."),
    ("Sent to look things up", "A word you double click, to dictionaryapi.dev and then your model, unless a dictionary you downloaded has it."),
    ("Kept on this device", "Your chats, summaries, the text you can search, your keys and daily counts of what you used. Removing metldr from Chrome deletes what it kept there."),
    ("Never", "metldr has no server. Your data is not sold, used for ads or used to train models by metldr."),
];

fn local() -> Result<JsValue, JsValue> {
    crate::get(&crate::chrome_api("storage")?, "local")
}

/// Whether the reader accepted this version. A store that cannot be read has no answer.
pub(super) async fn accepted() -> bool {
    let read = async { crate::get(&crate::await_call(&local()?, "get", &[KEY.into()]).await?, KEY) };
    read.await.is_ok_and(|kept| kept.as_f64() == Some(VERSION))
}

async fn accept() -> Result<(), JsValue> {
    let kept = js_sys::Object::new();
    js_sys::Reflect::set(&kept, &KEY.into(), &VERSION.into())?;
    crate::await_call(&local()?, "set", &[kept.into()]).await.map(|_| ())
}

fn open_policy(state: &mut State, _: &mut Tx) {
    if web_sys::window().and_then(|window| window.open_with_url_and_target(POLICY, "_blank").ok()).is_none() {
        state.fail(FlowError::Host("The privacy policy could not open.".into()));
    }
}

fn accepted_now(state: &mut State, _: &mut Tx) {
    let Some(updates) = state.updates.clone() else { return };
    spawn_local(async move {
        match accept().await {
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
        let title = typography.text(title).font(typography.font(13.0, 500.0)).color(p.ink).role("heading").level(2);
        col().w_full().gap(4.0).child(title).child(typography.text(text).wrap().color(p.ink_2))
    };
    let error = state.updates.as_ref().and_then(|updates| updates.presentation.borrow().error.clone());
    let label = "Accept and continue";
    let accept = row().key("data-use-accept").min_h(44.0).px(16.0).items_center().radius(8.0).fill(p.ink).label(label).child(typography.legend(label).color(p.surface));
    let accept = metldr_ui::button::button(accept, Default::default(), accepted_now).press_scale(theme::PRESS_SCALE);
    let policy = conversations::button(p, typography, "Privacy policy", "data-use-policy".into(), true, open_policy);
    col()
        .key("data-use")
        .w_full()
        .gap(16.0)
        .child(hero(typography, "How metldr uses your data").color(p.ink).role("heading").level(1))
        .children(POINTS.map(point))
        .children(error.map(|error| typography.text(error).role("status").wrap().color(p.red)))
        .child(row().flex_wrap().items_center().gap(8.0).child(accept).child(policy))
}
