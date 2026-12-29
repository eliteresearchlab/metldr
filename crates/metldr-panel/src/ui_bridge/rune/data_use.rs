//! What metldr does with the reader's pages, said before any of it happens. The chat, the word
//! popup, the PDF tools and the Gmail cards start only once the reader accepts. Raise the
//! version in `store::ACCEPTED` when what is sent or kept changes, and everyone is asked again.
use super::*;

const POLICY: &str = "https://github.com/eliteresearchlab/metldr/blob/main/PRIVACY.md";

pub(super) struct Notice {
    title: String,
    points: [(String, String); 7],
    accept: String,
    policy: String,
    region: String,
    saving: bool,
}

// Resolve all disclosures before offering consent. The session drops this copy on acceptance.
pub(super) fn load() -> Option<Box<Notice>> {
    let text = |key| crate::localized(key, "");
    let point = |title, body| Some((text(title)?, text(body)?));
    Some(Box::new(Notice {
        title: text("useTitle")?,
        points: [
            point("useModelTitle", "useModel")?,
            point("useGmailTitle", "useGmail")?,
            point("useSearchTitle", "useSearch")?,
            point("useWordTitle", "useWord")?,
            point("useVoiceTitle", "useVoice")?,
            point("useStorageTitle", "useStorage")?,
            point("usePrivacyTitle", "usePrivacy")?,
        ],
        accept: text("useAccept")?,
        policy: text("usePolicy")?,
        region: text("useRegion").unwrap_or_else(|| "Data use".into()),
        saving: false,
    }))
}

fn open_policy(state: &mut State, _: &mut Tx) {
    if web_sys::window().and_then(|window| window.open_with_url_and_target(POLICY, "_blank").ok()).is_none() {
        let message = crate::localized("usePolicyError", "")
            .unwrap_or_else(|| "The privacy policy could not open.".into());
        state.fail(FlowError::Host(message));
    }
}

fn accepted_now(state: &mut State, _: &mut Tx) {
    let Session::Notice(Some(notice)) = &mut state.session else { return };
    if notice.saving { return; }
    let Some(updates) = state.updates.clone() else { return };
    notice.saving = true;
    updates.presentation.borrow_mut().error = None;
    spawn_local(async move {
        match store::keep(&[(store::ACCEPTED.0, store::ACCEPTED.1.into())]).await {
            Ok(()) => connect(&updates).await,
            Err(_) => {
                let message = crate::localized("useSaveError", "")
                    .unwrap_or_else(|| "Your choice could not be saved. Try again.".into());
                let mut presentation = updates.presentation.borrow_mut();
                presentation.error = Some(message);
                presentation.notice = Some(true);
                drop(presentation);
                updates.changed();
            }
        }
    });
}

pub(super) fn view(state: &State, notice: Option<&Notice>) -> El {
    let (p, typography) = (state.preferences.palette(), state.preferences.typography());
    let policy_link = |label: &str| {
        conversations::sheet_button(p, typography, label, "data-use-policy".into(), true, open_policy)
    };
    let Some(notice) = notice else {
        let policy = crate::localized("usePolicy", "").unwrap_or_else(|| "Privacy policy".into());
        return col().gap(d::INSET)
            .child(typography.text("Reopen metldr to load the privacy notice.").role("status").wrap())
            .child(policy_link(&policy));
    };
    let point = |(title, text): &(String, String)| {
        let heading = typography.text(title)
            .font(d::action(typography))
            .wrap()
            .role("heading")
            .level(2);
        let description = typography.text(text).wrap().color(p.ink_2);
        col().w_full().gap(d::HINT).child(heading).child(description)
    };
    let error = state.updates.as_ref().and_then(|updates| updates.presentation.borrow().error.clone());
    let label: &str = &notice.accept;
    let accept = row()
        .key("data-use-accept").min_h(d::TARGET).px(d::INSET).items_center()
        .radius(p.action_radius()).fill(p.ink).label(label)
        .child(typography.legend(label).color(p.surface).shrink().wrap());
    let props = metldr_ui::button::Props { disabled: notice.saving, ..Default::default() };
    let accept = metldr_ui::button::button(accept.busy(notice.saving), props, accepted_now)
        .press_scale(theme::PRESS_SCALE);
    let policy = policy_link(&notice.policy);
    let actions = row().flex_wrap().items_center().gap(d::PAD).child(accept).child(policy);
    let title = hero(typography, &notice.title, false).color(p.ink);
    let body = col()
        .key("data-use")
        .w_full().max_w(COLUMN).pb(d::INSET)
        .gap(d::INSET)
        .child(title.role("heading").level(1))
        .children(notice.points.iter().map(point))
        .children(error.map(|error| typography.text(error).role("alert").wrap().color(p.red)))
        .child(actions);
    let scroll = col().key("data-use-scroll").w_full().grow(1.0).min_h(0.0)
        .px(d::INSET).pt(d::SIDE).items_center().child(body);
    metldr_ui::scroll_area::viewport(scroll, &notice.region, false)
}
