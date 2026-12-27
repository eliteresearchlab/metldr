//! A task starts in the tab Chrome created for this prompt, even if the reader switches tabs.
use super::*;

const SEARCH: &str = "https://www.google.com/";

/// Bare names are ambiguous with filenames. Recognise common web suffixes and require a
/// scheme for the rest. Chrome and the usual site checks validate the full address.
fn addresses(text: &str) -> impl Iterator<Item = (&str, &str)> {
    const SUFFIXES: &[&str] = &[
        "com", "org", "net", "edu", "gov", "info", "dev", "app", "io", "ai", "co", "me",
        "uk", "de", "fr", "ca", "au", "in", "jp", "bd", "us", "eu", "xyz", "tech", "online",
    ];
    text.split_whitespace().filter_map(|word| {
        let word = word
            .trim_start_matches(['(', '[', '<', '"', '\'', '`'])
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '"', '\'', '`']);
        let (scheme, rest) = word.split_once("://").unwrap_or(("", word));
        let host = rest.split(['/', '?', '#', ':']).next()?;
        if !scheme.is_empty() {
            if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
                return None;
            }
        } else {
            let (_, suffix) = host.rsplit_once('.')?;
            if !SUFFIXES.iter().any(|known| suffix.eq_ignore_ascii_case(known))
                || !host.split('.').all(|label| {
                    !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return None;
            }
        }
        Some((word, host))
    })
}

#[derive(Default)]
pub(crate) struct TaskTab {
    pub(crate) enabled: bool,
    // Restored drafts and suggestions carry no proof that the reader typed an address.
    supplied_hosts: Vec<String>,
}

impl TaskTab {
    pub(crate) fn exclude(&mut self, text: &str) {
        self.supplied_hosts
            .extend(addresses(text).map(|(_, host)| host.to_owned()));
    }

    pub(crate) fn take_address(&mut self, prompt: &str) -> Option<String> {
        std::mem::take(&mut self.enabled).then(|| self.address(prompt))
    }

    fn address(&self, prompt: &str) -> String {
        let Some((word, _)) = addresses(prompt).find(|(_, host)| {
            !self
                .supplied_hosts
                .iter()
                .any(|other| host.eq_ignore_ascii_case(other))
        }) else {
            return SEARCH.into();
        };
        if word.contains("://") {
            word.into()
        } else {
            format!("https://{word}")
        }
    }
}

fn failed() -> FlowError {
    FlowError::Host("The page could not load in the new tab.".into())
}

async fn document(tab: i32, url: &str) -> Result<String> {
    let target = json_js(&json!({"tabId":tab,"frameId":0}))?;
    let frame = await_call(
        &chrome_api("webNavigation").map_err(js_error)?,
        "getFrame",
        &[target],
    )
    .await
    .map_err(|_| failed())?;
    if get(&frame, "errorOccurred").ok().and_then(|v| v.as_bool()) == Some(true)
        || string_property(&frame, "url").as_deref() != Ok(url)
    {
        return Err(failed());
    }
    string_property(&frame, "documentId").map_err(|_| failed())
}

/// The address and document of the new tab once it has loaded. A site may move the reader to
/// its own address (`www`, https), never to another site.
async fn loaded(tab: i32, url: &str) -> Result<(String, String)> {
    let tabs = chrome_api("tabs").map_err(js_error)?;
    for _ in 0..200 {
        let current = await_call(&tabs, "get", &[tab.into()])
            .await
            .map_err(|_| FlowError::Host("The new tab was closed.".into()))?;
        if string_property(&current, "status").as_deref() == Ok("complete")
            && string_property(&current, "pendingUrl").is_err()
        {
            let at = string_property(&current, "url").unwrap_or_default();
            if !at.is_empty() && at != "about:blank" {
                if at != url && !crate::reading::same_site(url, &at) {
                    return Err(FlowError::Host(
                        "The address opened another site. Nothing was sent.".into(),
                    ));
                }
                let document = document(tab, &at).await?;
                return Ok((at, document));
            }
        }
        crate::pause(100).await;
    }
    Err(FlowError::Host("The new tab took too long to load.".into()))
}

impl FlowClient {
    pub(crate) async fn capture_task_tab(
        &self,
        scope: metldr_history_pages::Scope,
        source: Option<SourceId>,
        address: &str,
    ) -> Result<PageView> {
        let url = web_sys::Url::new(address)
            .map_err(|_| FlowError::InvalidInput("Check the web address in the prompt.".into()))?
            .href();
        validate_url(&url)?;
        let opened = crate::open_tab(&url, false)
            .and_then(promise)
            .map_err(|_| failed())?;
        let created = opened.await.map_err(|_| failed())?;
        let tab = capture::tab_id(&created).ok_or_else(failed)?;
        let (url, pinned) = loaded(tab, &url).await?;
        let page = self.inner.capture_tab(tab, &url, Some(&pinned)).await.map_err(|error| match error {
            FlowError::Host(_) => FlowError::Host("metldr could not read the new tab. Check site access.".into()),
            other => other,
        })?;
        let saved = self.save_capture(scope, source, page).await?;
        let page = saved.source.as_ref().ok_or_else(capture::changed)?;
        if page.tab != tab || page.url != url || page.document != pinned || document(tab, &url).await? != pinned {
            return Err(capture::changed());
        }
        check_access(&url, false).await?;
        Ok(saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_reader_address_or_an_empty_search() {
        let tab = TaskTab::default();
        assert_eq!(
            tab.address("http://localhost:8080/a then example.com"),
            "http://localhost:8080/a"
        );
        assert_eq!(
            tab.address("Read (https://example.org/a?q=b), please"),
            "https://example.org/a?q=b"
        );
        assert_eq!(tab.address("Open example.com."), "https://example.com");
        assert_eq!(
            tab.address("Read notes.md file:///notes.md ftp://example.com"),
            SEARCH
        );
    }

    #[test]
    fn a_suggested_host_cannot_choose_the_tab_or_rearm_it() {
        let mut tab = TaskTab::default();
        tab.exclude("Try https://example.org/start");
        tab.enabled = true;
        let prompt = "Read https://example.org/start and example.com";
        assert_eq!(tab.take_address(prompt).as_deref(), Some("https://example.com"));
        assert_eq!(tab.take_address(prompt), None);
    }
}
