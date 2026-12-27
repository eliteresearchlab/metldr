//! The example under the setup card. The stylesheet holds its timeline; this starts it once it is
//! in view, pauses and replays it, and sounds each step as its animation starts.
use js_sys::Array;
use metldr_sound::Cue;
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::{Document, Element, Event, HtmlElement, IntersectionObserver, IntersectionObserverEntry, IntersectionObserverInit, Window};

use crate::browser;

pub fn mount(window: &Window, document: &Document) -> Result<(), JsValue> {
    let (Some(demo), Some(button)) = (document.query_selector(".demo")?, document.get_element_by_id("demo-play")) else {
        return Ok(());
    };
    // Someone who asked for less motion keeps the still picture.
    if window.match_media("(prefers-reduced-motion: reduce)")?.is_some_and(|query| query.matches()) {
        return Ok(());
    }
    button.remove_attribute("hidden")?;

    let (figure, toggle, page) = (demo.clone(), button.clone(), document.clone());
    let step = Closure::<dyn Fn(Event)>::new(move |event: Event| {
        let name = browser::get(&event, "animationName").ok().and_then(|name| name.as_string()).unwrap_or_default();
        if event.type_() == "animationend" {
            if name == "reply" {
                let _ = figure.remove_attribute("data-sound");
                label(&toggle, "Replay");
            }
        } else if figure.has_attribute("data-sound") && let Some(cue) = cue(&name) {
            let theme = page.document_element().and_then(|root| root.get_attribute("data-theme"));
            let _ = metldr_sound::play(cue, theme.as_deref().unwrap_or_default());
        }
    });
    for name in ["animationstart", "animationend"] {
        demo.add_event_listener_with_callback(name, step.as_ref().unchecked_ref())?;
    }
    step.forget();

    let (figure, toggle) = (demo.clone(), button.clone());
    let press = Closure::<dyn Fn()>::new(move || {
        let running = figure.has_attribute("data-play") && toggle.text_content().as_deref() != Some("Replay");
        let _ = match (running, figure.has_attribute("data-paused")) {
            (true, true) => {
                label(&toggle, "Pause");
                figure.remove_attribute("data-paused")
            }
            (true, false) => {
                label(&toggle, "Resume");
                figure.set_attribute("data-paused", "")
            }
            (false, _) => start(&figure, &toggle, sounds_on()),
        };
    });
    button.add_event_listener_with_callback("click", press.as_ref().unchecked_ref())?;
    press.forget();

    // The first run is silent: nobody asked for it.
    let seen = Closure::<dyn Fn(Array, IntersectionObserver)>::new(move |entries: Array, observer: IntersectionObserver| {
        if entries.iter().any(|entry| entry.unchecked_into::<IntersectionObserverEntry>().is_intersecting()) {
            observer.disconnect();
            if !demo.has_attribute("data-play") {
                let _ = start(&demo, &button, false);
            }
        }
    });
    let options = IntersectionObserverInit::new();
    options.set_threshold(&0.6.into());
    let watched = document.query_selector(".window")?.ok_or("The example is missing")?;
    IntersectionObserver::new_with_options(seen.as_ref().unchecked_ref(), &options)?.observe(&watched);
    seen.forget();
    Ok(())
}

fn start(demo: &Element, button: &Element, sound: bool) -> Result<(), JsValue> {
    demo.remove_attribute("data-play")?;
    demo.toggle_attribute_with_force("data-sound", sound)?;
    // Reading the size makes the browser drop the finished animations, so they start again.
    let _ = demo.unchecked_ref::<HtmlElement>().offset_width();
    label(button, "Pause");
    demo.set_attribute("data-play", "")
}

fn label(button: &Element, text: &str) {
    button.set_text_content(Some(text));
}

/// The sound of the step a keyframe name stands for.
fn cue(step: &str) -> Option<Cue> {
    Some(match step {
        "say" | "reply" => Cue::Page,
        "read" | "pick" => Cue::Tick,
        "wait" => Cue::Pulse,
        "press" => Cue::Press,
        "done" => Cue::Latch(true),
        _ => return None,
    })
}

/// The chat's sound setting, which this page shares.
fn sounds_on() -> bool {
    let stored = browser::get(&js_sys::global(), "localStorage")
        .and_then(|storage| browser::call(&storage, "getItem", &["bui-sounds".into()]));
    stored.ok().and_then(|value| value.as_string()).as_deref() != Some("off")
}
