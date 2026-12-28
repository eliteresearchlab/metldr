use super::*;
use wasm_bindgen_futures::spawn_local;

#[derive(Clone)]
pub(super) struct Selected {
    tab: i32,
    window: i32,
    url: String,
}

pub(super) fn tab_id(tab: &JsValue) -> Option<i32> {
    let id = get(tab, "id").ok()?.as_f64()?;
    (id >= 0.0 && id <= f64::from(i32::MAX) && id.fract() == 0.0).then_some(id as i32)
}

impl Selected {
    async fn check(&self, inner: &Connection, epoch: u64) -> Result<()> {
        let current = inner.active_tab().await?;
        if inner.selection_epoch.get() != epoch
            || tab_id(&current) != Some(self.tab)
            || string_property(&current, "url").as_deref() != Ok(self.url.as_str())
        {
            return Err(changed());
        }
        Ok(())
    }
}

pub(super) fn affects_selected(
    inner: &Connection,
    namespace: &str,
    event: &str,
    details: &JsValue,
) -> bool {
    let selected = inner.selected.borrow();
    if namespace == "windows" && event == "onFocusChanged" {
        let window = details.as_f64();
        return window != Some(-1.0)
            && selected
                .as_ref()
                .is_none_or(|selected| window != Some(f64::from(selected.window)));
    }
    if namespace == "tabs" && event == "onUpdated" {
        return selected
            .as_ref()
            .is_none_or(|selected| details.as_f64() == Some(f64::from(selected.tab)));
    }
    if namespace == "permissions" {
        if event != "onRemoved" {
            return false;
        }
        let Some(site) = selected
            .as_ref()
            .and_then(|selected| crate::site::permission(&selected.url).ok())
        else {
            return false;
        };
        return get(details, "origins").ok().is_some_and(|origins| {
            Array::from(&origins)
                .iter()
                .filter_map(|origin| origin.as_string())
                .any(|removed| crate::site::removed_site(&removed, &site))
        });
    }
    true
}

pub(super) fn refresh(inner: &Rc<Connection>) {
    inner.selected.replace(None);
    let epoch = inner.selection_epoch.get().wrapping_add(1);
    inner.selection_epoch.set(epoch);
    let weak = Rc::downgrade(inner);
    spawn_local(async move {
        let Some(inner) = weak.upgrade() else { return };
        let selected = async {
            let tab = inner.active_tab().await?;
            let id = tab_id(&tab).ok_or_else(|| FlowError::Host("Select a browser tab.".into()))?;
            let url = string_property(&tab, "url").map_err(js_error)?;
            let window = get(&tab, "windowId")
                .map_err(js_error)?
                .as_f64()
                .filter(|id| *id >= 0.0 && *id <= f64::from(i32::MAX) && id.fract() == 0.0)
                .ok_or_else(|| {
                    FlowError::Host("The selected tab has no valid browser window.".into())
                })? as i32;
            validate_url(&url)?;
            Ok::<_, FlowError>(Selected {
                tab: id,
                window,
                url,
            })
        }
        .await;
        if inner.selection_epoch.get() == epoch {
            inner.selected.replace(selected.ok());
        }
    });
}

pub(super) fn selected(flow: &FlowClient) -> impl Future<Output = Result<Value>> + use<> {
    let prepared = (|| {
        let cached = flow.inner.selected.borrow().clone();
        let selected = cached.ok_or_else(|| {
            refresh(&flow.inner);
            FlowError::Host("The selected page is updating. Try Capture again.".into())
        })?;
        let epoch = flow.inner.selection_epoch.get();
        let site = crate::site::permission(&selected.url)?;
        let grant = json_js(&json!({"origins":[site]}))?;
        let value = call(
            &chrome_api("permissions").map_err(js_error)?,
            "request",
            std::slice::from_ref(&grant),
        )
        .map_err(js_error)?;
        Ok::<_, FlowError>((selected, epoch, grant, promise(value).map_err(js_error)?))
    })();
    let flow = flow.clone();
    async move {
        let (selected, epoch, grant, permission) = prepared?;
        if permission.await.map_err(js_error)?.as_bool() != Some(true) {
            return Err(withheld());
        }
        selected.check(&flow.inner, epoch).await?;
        let page = flow.inner.capture_tab(selected.tab, &selected.url, None).await?;
        let granted = await_call(
            &chrome_api("permissions").map_err(js_error)?,
            "contains",
            &[grant],
        )
        .await
        .map_err(js_error)?
        .as_bool()
            == Some(true);
        if !granted {
            return Err(changed());
        }
        selected.check(&flow.inner, epoch).await?;
        Ok(page)
    }
}

/// Chrome can identify a form or embedded page even when it has no readable article.
pub(super) async fn document(tab: i32, url: &str) -> Result<String> {
    let target = json_js(&json!({"tabId":tab,"frameId":0}))?;
    let frame = await_call(
        &chrome_api("webNavigation").map_err(js_error)?,
        "getFrame",
        &[target],
    )
    .await
    .map_err(|_| changed())?;
    if get(&frame, "errorOccurred").ok().and_then(|v| v.as_bool()) == Some(true)
        || string_property(&frame, "url").as_deref() != Ok(url)
    {
        return Err(changed());
    }
    string_property(&frame, "documentId").map_err(|_| changed())
}

pub(super) fn changed() -> FlowError {
    FlowError::Host(
        "The selected page or site permission changed during capture. Nothing was sent.".into(),
    )
}

pub(crate) async fn check_access(url: &str, ask: bool) -> Result<()> {
    if access(&[&crate::site::permission(url)?], ask).await? { Ok(()) } else { Err(withheld()) }
}

/// Whether Chrome lets metldr reach `sites`. With `ask`, Chrome asks the reader for the ones they
/// had withheld; it only does so just after a press or a key.
pub(crate) async fn access(sites: &[&str], ask: bool) -> Result<bool> {
    let grant = [json_js(&json!({"origins":sites}))?];
    let permissions = chrome_api("permissions").map_err(js_error)?;
    for method in if ask { &["contains", "request"][..] } else { &["contains"] } {
        let granted = await_call(&permissions, method, &grant).await;
        if granted.ok().and_then(|granted| granted.as_bool()) == Some(true) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn withheld() -> FlowError {
    FlowError::Host("metldr may not read this site. Allow it when Chrome asks, or in the extension's site access.".into())
}
