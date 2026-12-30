//! What metldr does with the reader's pages, said before any of it happens. The chat, the word
//! popup, the PDF tools and the Gmail cards start only once the reader accepts. Raise the
//! version in `store::ACCEPTED` when what is sent or kept changes, and everyone is asked again.
use super::*;
use ::rune::{Icon, el::icon};
use metldr_ui::collapsible;

const SHIELD: Icon = Icon {
    name: "privacy-shield", view: 24.0,
    body: r#"<path d="M12 2.5 20 5.6V11c0 5.2-3.7 8.5-8 10.5C7.7 19.5 4 16.2 4 11V5.6z M8.6 11.7l2.3 2.3 4.7-5" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
const MAIL: Icon = Icon {
    name: "privacy-mail", view: 24.0,
    body: r#"<rect x="2.5" y="5" width="19" height="14" rx="3" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="m3.5 6.5 8.5 6.2 8.5-6.2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
};
pub(super) const BOOK: Icon = Icon {
    name: "privacy-book", view: 24.0,
    body: r#"<path d="M12 6Q8 3 2.5 4.5V19Q8 17.5 12 20Q16 17.5 21.5 19V4.5Q16 3 12 6V20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/>"#,
};
pub(super) const DRIVE: Icon = Icon {
    name: "privacy-drive", view: 24.0,
    body: r#"<path d="M2.5 14 6 5.5Q6.4 4.5 8 4.5h8q1.6 0 2 1L21.5 14M6 16h.1M9 16h.1" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><rect x="2.5" y="12.5" width="19" height="7" rx="2.4" fill="none" stroke="currentColor" stroke-width="1.8"/>"#,
};

struct Topic {
    glyph: &'static Icon,
    trigger: String,
    panel: String,
    name: String,
    summary: String,
    detail: String,
}

const POLICY: &str = "https://github.com/eliteresearchlab/metldr/blob/main/PRIVACY.md";

pub(super) struct Notice {
    title: String,
    privacy: String,
    topics: [Topic; 6],
    open: Option<usize>,
    accept: String,
    policy: String,
    region: String,
    saving: bool,
}

// Resolve all disclosures before offering consent. The session drops this copy on acceptance.
pub(super) fn load() -> Option<Box<Notice>> {
    let text = |key: &str| crate::localized(key, "");
    let topic = |index: usize, glyph, key: &str| Some(Topic {
        glyph,
        trigger: format!("data-use-topic-{index}"),
        panel: format!("data-use-detail-{index}"),
        name: text(&format!("{key}Title"))?,
        summary: text(&format!("{key}Summary"))?,
        detail: text(key)?,
    });
    Some(Box::new(Notice {
        title: text("useTitle")?,
        privacy: text("usePrivacy")?,
        topics: [
            topic(0, &pdf::MESSAGE, "useModel")?,
            topic(1, &MAIL, "useGmail")?,
            topic(2, &conversations::SEARCH, "useSearch")?,
            topic(3, &BOOK, "useWord")?,
            topic(4, &composer::MIC, "useVoice")?,
            topic(5, &DRIVE, "useStorage")?,
        ],
        open: None,
        accept: text("useAccept")?,
        policy: text("usePolicy")?,
        region: text("useRegion").unwrap_or_else(|| "Data use".into()),
        saving: false,
    }))
}

fn open_policy(state: &mut State, _: &mut Tx) {
    let opened = web_sys::window()
        .and_then(|window| window.open_with_url_and_target(POLICY, "_blank").ok().flatten());
    if opened.is_none() {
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

fn disclosure(state: &State, index: usize, topic: &Topic, open: bool) -> El {
    let p = state.preferences.palette();
    let t = state.preferences.typography();
    let title = t.text(&topic.name).font(d::action(t)).wrap();
    let mut label = col().grow(1.0).min_w(0.0).shrink().child(title);
    let name = if open {
        topic.name.clone()
    } else {
        let summary = t.text(&topic.summary).font(d::hint(t)).color(p.ink_2).wrap();
        label = label.child(summary);
        [topic.name.as_str(), ". ", &topic.summary].concat()
    };
    let caret = icon(&composer::CHEVRON, d::GLYPH).color(p.ink_2)
        .rotate(if open { std::f32::consts::PI } else { 0.0 });
    let head = row().key(&topic.trigger).label(name)
        .w_full().items_center()
        .min_h(if open { d::TARGET } else { d::LIST_ROW })
        .px(d::EDGE).py(d::PAD).gap(d::EDGE).radius(theme::chat::ROW)
        .hover(p.hover).press(p.press)
        .child(icon(topic.glyph, d::ICON).color(p.ink))
        .child(label).child(caret);
    let toggle = move |state: &mut State, expanded: bool, _| {
        if let Session::Notice(Some(notice)) = &mut state.session {
            notice.open = expanded.then_some(index);
        }
    };
    let trigger = collapsible::trigger(head, Some(&topic.panel), Default::default(), open, toggle);
    let mut item = col().w_full().child(trigger);
    if open {
        let text = t.text(&topic.detail).font(d::label(t)).wrap().color(p.ink_2);
        let detail = col().w_full().pl(d::TARGET).pr(d::EDGE).pb(d::INSET).child(text);
        item = item.child(detail.key(&topic.panel).focus_return(&topic.trigger));
    }
    item
}

fn policy_link(state: &State, label: &str) -> El {
    let p = state.preferences.palette();
    let t = state.preferences.typography();
    let link = row().key("data-use-policy").label(label).center().gap(d::HINT)
        .min_h(d::TARGET).px(d::EDGE).radius(theme::chat::ROW)
        .child(t.text(label).font(d::hint(t)).color(p.ink_2).shrink().wrap())
        .child(icon(&rows::EXTERNAL, d::GLYPH).color(p.ink_2));
    rows::button(state, link, true, crate::interaction_audio::Cue::Press, open_policy)
}

pub(super) fn view(state: &State, notice: Option<&Notice>) -> El {
    let (p, t) = (state.preferences.palette(), state.preferences.typography());
    let Some(notice) = notice else {
        let policy = crate::localized("usePolicy", "").unwrap_or_else(|| "Privacy policy".into());
        return col().gap(d::INSET)
            .child(t.text("Reopen metldr to load the privacy notice.").role("status").wrap())
            .child(policy_link(state, &policy));
    };
    let title = hero(t, &notice.title, false).color(p.ink).role("heading").level(1);
    let heading = row().w_full().items_center().gap(d::GAP)
        .child(icon(&SHIELD, d::GROUP).color(p.green)).child(title.shrink().min_w(0.0));
    let intro = col().w_full().gap(d::EDGE)
        .child(heading).child(t.text(&notice.privacy).font(d::label(t)).color(p.ink_2).wrap());
    let mut list = col().w_full().padding(d::MENU_PAD).radius(theme::chat::MENU)
        .fill(theme::chat::prompt(p)).border(d::RULE, p.line);
    for (index, topic) in notice.topics.iter().enumerate() {
        list = list.child(disclosure(state, index, topic, notice.open == Some(index)));
    }
    let error = state.updates.as_ref().and_then(|updates| updates.presentation.borrow().error.clone());
    let accept = row().key("data-use-accept").label(&notice.accept)
        .w_full().min_h(d::ROW).px(d::INSET).center()
        .radius(p.action_radius()).fill(p.ink).hover(p.ink_2).press(p.press_solid)
        .child(t.legend(&notice.accept).font(d::action(t)).color(p.surface).shrink().wrap());
    let props = metldr_ui::button::Props { disabled: notice.saving, ..Default::default() };
    let accept = metldr_ui::button::button(accept.busy(notice.saving), props, accepted_now)
        .press_scale(theme::PRESS_SCALE);
    let actions = col().w_full().items_center().gap(d::MENU_PAD)
        .children(error.map(|error| t.text(error).role("alert").wrap().color(p.red)))
        .child(accept).child(policy_link(state, &notice.policy));
    let body = col().key("data-use").instant_changes().w_full().max_w(d::SINGLE).pb(d::INSET)
        .gap(d::SIDE).child(intro).child(list).child(actions);
    let scroll = col().key("data-use-scroll").w_full().grow(1.0).min_h(0.0)
        .px(d::INSET).pt(d::FOOT).items_center().child(body);
    metldr_ui::scroll_area::viewport(scroll, &notice.region, false)
}
