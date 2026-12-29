//! Local originals survive unpinning. Only an explicit confirmation removes a backup.
use super::*;
use files::backup;

#[derive(Clone)]
pub(super) enum Action {
    List,
    Download(String),
    Remove(String),
}

pub(super) struct List {
    copies: Vec<backup::Backup>,
    removing: Option<String>,
}

impl Action {
    pub(super) async fn run(self, alive: std::sync::Weak<()>) -> Result<Outcome, String> {
        let current = || async { store::accepted().await && alive.upgrade().is_some() };
        if !current().await { return Err(ACCESS_CHANGED.into()); }
        match self {
            Self::List => {}
            Self::Remove(id) => backup::remove(&id).await?,
            Self::Download(id) => {
                let (name, blob) = backup::export(&id).await?;
                if !current().await { return Err(ACCESS_CHANGED.into()); }
                activities::download_blob(&name, &blob).map_err(|_| "Chrome could not start the download.")?;
            }
        }
        let copies = backup::list().await?;
        Ok(Outcome::Recovery(List { copies, removing: None }))
    }
}

fn confirm(s: &mut State, id: Option<String>) {
    if let Some(list) = s.pins.as_mut().and_then(|p| p.recovery.as_mut()) {
        list.removing = id;
    }
}

impl List {
    pub(super) fn view(&self, s: &State) -> El {
        let mut body = col().w_full().gap(d::EDGE)
            .child(rows::file_header(s, "recovery-back", "Back to pins", "Recovery copies", back));
        if self.copies.is_empty() {
            return body.child(rows::hint(s, "No recovery copies on this device."));
        }
        body = body.child(rows::hint(s, "One local copy per spreadsheet, shared across chats in this browser."));
        let t = s.preferences.typography();
        for copy in &self.copies {
            let id = copy.id.clone();
            let date = js_sys::Date::new(&copy.saved_ms.into()).to_locale_string("default", &JsValue::UNDEFINED);
            let detail = format!("{} · {} bytes", String::from(date), copy.size);
            body = body.child(t.text(&copy.name).font(d::group(t)).wrap_anywhere())
                .child(rows::hint(s, detail));
            if self.removing.as_ref() == Some(&id) {
                let cancel = rows::action(s, "keep-copy", "Cancel", false, true, Cue::Press, |s, _| confirm(s, None));
                let remove = rows::danger(s, "delete-copy", "Delete copy", true,
                    move |s, _| run(s, super::Action::Recovery(Action::Remove(id.clone()))));
                body = body.child(rows::status(s, "Delete this recovery copy? The original file will stay on disk.", true))
                    .child(rows::actions(cancel, remove));
            } else {
                let download = Action::Download(id.clone());
                let save = rows::action(s, format!("download-{id}"), "Download", false, true, Cue::Press,
                    move |s, _| run(s, super::Action::Recovery(download.clone())));
                let remove = rows::danger(s, format!("remove-{id}"), "Remove", true, move |s, tx| {
                    confirm(s, Some(id.clone()));
                    tx.focus("keep-copy");
                });
                body = body.child(rows::actions(save, remove));
            }
        }
        body
    }
}
