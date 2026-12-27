//! Runs scheduled tasks, with or without a panel. This worker alone writes the stored schedules:
//! it changes its own copy, saves it in order, and only then acts on it.
use super::*;
use crate::{
    await_call, flow,
    schedule::{self, EDITED, KEY, Outcome, Schedule},
    store,
    taught::{self, Control, Decision, PRIVATE_FIELDS, Run, Saved},
};
use js_sys::{Function, Promise};
use wasm_bindgen_futures::{JsFuture, spawn_local};

/// The tab each schedule's last run left open. Tab numbers mean nothing after a restart, and
/// neither does session storage.
const TABS: &str = "metldr.schedule.tabs";
const STOPPED: &str = "You stopped it.";

struct Live {
    name: String,
    stopped: bool,
}

thread_local! {
    static LIST: RefCell<Option<(String, Vec<Schedule>)>> = const { RefCell::new(None) };
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
}

fn busy() -> bool {
    LIVE.with_borrow(Option::is_some)
}

fn live(name: &str) -> bool {
    LIVE.with_borrow(|live| live.as_ref().is_some_and(|live| live.name == name))
}

async fn read<T: serde::de::DeserializeOwned>(key: &str) -> Result<Vec<T>, String> {
    // A failed read is not an empty list: a schedule without its task would be removed.
    let value = store::value(key).await.map_err(|e| js_message(&e))?;
    if value.is_undefined() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&value.as_string().unwrap_or_default()).map_err(|_| format!("Could not read {key}."))
}

/// Applies `edit` to the schedules and waits until Chrome has kept the result.
async fn change<T>(edit: impl FnOnce(&mut Vec<Schedule>, &[Saved]) -> T) -> Result<T, String> {
    let mut tasks: Vec<Saved> = read(taught::KEY).await?;
    taught::recheck(&mut tasks);
    if LIST.with_borrow(Option::is_none) {
        let list: Vec<Schedule> = read(KEY).await?;
        LIST.with_borrow_mut(|kept| {
            kept.get_or_insert_with(|| (serde_json::to_string(&list).unwrap(), list));
        });
    }
    let (result, save, next) = LIST.with_borrow_mut(|kept| {
        let (text, list) = kept.as_mut().unwrap();
        // A run this worker does not own lost its worker.
        list.iter_mut().filter(|s| !live(&s.task.name)).for_each(Schedule::interrupted);
        let result = edit(list, &tasks);
        let new = serde_json::to_string(list).unwrap();
        let next = list.iter().filter(|s| s.paused.is_none()).filter_map(|s| s.next).min();
        (result, (new != *text).then(|| text.clone_from(&new)).map(|()| new), next)
    });
    if let Some(text) = save
        && store::keep(&[(KEY, text.into())]).await.is_err()
    {
        // Nothing may act on a change Chrome did not keep. Start again from what it has.
        LIST.with_borrow_mut(Option::take);
        return Err("Could not save the schedule. Check available storage.".into());
    }
    // During a run the alarm notices a worker that was stopped half way.
    let when = if busy() { Some(schedule::now() + 30_000) } else { next };
    let alarms = chrome_api("alarms").map_err(|e| js_message(&e))?;
    let set = match when {
        Some(when) => {
            let info = js_sys::JSON::parse(&json!({ "when": when }).to_string()).unwrap();
            await_call(&alarms, "create", &[KEY.into(), info]).await
        }
        None => await_call(&alarms, "clear", &[KEY.into()]).await,
    };
    set.map(|_| result).map_err(|_| "Chrome could not set the time.".into())
}

/// Starts the run of the schedule `pick` marks as running, once Chrome has kept the mark.
async fn claim(
    pick: impl FnOnce(&mut Vec<Schedule>, &[Saved]) -> Result<Option<usize>, String>,
) -> Result<Option<Schedule>, String> {
    let taken = Cell::new(false);
    let job = change(|list, tasks| {
        pick(list, tasks).map(|at| {
            at.map(|at| {
                taken.set(true);
                LIVE.set(Some(Live { name: list[at].task.name.clone(), stopped: false }));
                list[at].clone()
            })
        })
    })
    .await;
    if job.is_err() && taken.get() {
        LIVE.set(None);
    }
    job?
}

/// Asks the tab bridge for one step and gives its one answer.
async fn ask(bridge: &Function, command: Value) -> Result<Value, String> {
    let answer = async {
        let sent = bridge.call1(&JsValue::UNDEFINED, &command.to_string().into())?;
        JsFuture::from(sent.dyn_into::<Promise>()?).await
    };
    let text = answer.await.ok().and_then(|text| text.as_string()).unwrap_or_default();
    let event: Value = serde_json::from_str(&text).map_err(|_| "The page is unavailable.")?;
    event["error"].as_str().map_or(Ok(()), |why| Err(why.to_owned())).map(|()| event)
}

fn stopped() -> Result<(), String> {
    let stopped = LIVE.with_borrow(|live| live.as_ref().is_none_or(|live| live.stopped));
    if stopped { Err(STOPPED.into()) } else { Ok(()) }
}

/// Stops the run in progress before its next step.
pub(super) fn stop(name: Option<&str>) {
    LIVE.with_borrow_mut(|live| {
        if let Some(live) = live.as_mut().filter(|live| name.is_none_or(|name| name == live.name)) {
            live.stopped = true;
        }
    });
}

/// Does what the reader allowed and nothing else: `Run::decide` judges every step, and any answer
/// but "perform" ends the run.
async fn perform(job: &Schedule, bridge: &Function) -> Result<(), String> {
    if !store::accepted().await {
        return Err("Open metldr and accept how it uses your data.".into());
    }
    let task = &job.task;
    flow::check_access(&task.url, false).await.map_err(|e| e.to_string())?;
    let start = json!({"start":true,"id":1,"url":task.url,"newTab":true,"sites":task.sites,"fields":PRIVATE_FIELDS});
    let opened = ask(bridge, start).await?;
    replace_tab(&task.name, &opened["tab"]).await;
    let mut run = Run { task: task.clone(), done: 1, corrected: false };
    loop {
        let (i, step) = (run.done - 1, run.done + 1);
        change(|list, tasks| {
            if job.ended(tasks) {
                return Err(EDITED.to_owned());
            }
            if let Some(run) = list.iter_mut().find(|s| s.task.name == task.name).and_then(|s| s.running.as_mut()) {
                run.step = step.min(task.steps.len() + 1);
            }
            Ok(())
        })
        .await??;
        let mut seen = ask(bridge, json!({"id":1,"scan":run.look()})).await?;
        // The page did not settle after a click.
        if seen["performed"] == false {
            return Err(format!("Step {step}. {}", seen["reason"].as_str().unwrap_or("The page changed.")));
        }
        let site = seen["origin"].take();
        let found: Vec<Control> = serde_json::from_value(seen["candidates"].take()).unwrap_or_default();
        // An allowed step passes only when the control is in every way the one that was allowed.
        let allowed = job.allowed.contains(&i).then(|| run.next().map(|s| &s.target)).flatten();
        let why = match run.decide(site.as_str().unwrap_or_default(), &found, allowed) {
            Decision::Done => return Ok(()),
            Decision::Perform(index) => {
                let step = &task.steps[i];
                let value = job.values.get(&i).filter(|_| step.ask).unwrap_or(&step.value);
                stopped()?;
                seen = ask(bridge, json!({"id":1,"apply":{"index":index,"value":value}})).await?;
                if seen["performed"] == true {
                    run.done += 1;
                    continue;
                }
                seen["reason"].as_str().unwrap_or("The control or its options changed.")
            }
            Decision::Ask(c) if c.repeat => "It presses the same control again, which needs you.",
            Decision::Ask(_) => "This control is not the one you allowed.",
            Decision::Manual => "This step needs you.",
            Decision::Correct(why) | Decision::Stop(why) => why,
        };
        return Err(format!("Step {step}. {why}"));
    }
}

/// Remembers the tab this run opened and closes the one its last run left, unless it was used.
async fn replace_tab(name: &str, tab: &Value) {
    let _ = async {
        let session = get(&chrome_api("storage")?, "session")?;
        let tabs = chrome_api("tabs")?;
        let kept = get(&await_call(&session, "get", &[TABS.into()]).await?, TABS)?;
        let mut kept: Value = serde_json::from_str(&kept.as_string().unwrap_or_default()).unwrap_or(json!({}));
        let old = std::mem::replace(&mut kept[name], tab.clone());
        let id = JsValue::from(old["id"].as_f64());
        let items = Object::new();
        js_sys::Reflect::set(&items, &TABS.into(), &kept.to_string().into())?;
        await_call(&session, "set", &[items.into()]).await?;
        let now = await_call(&tabs, "get", &[id.clone()]).await?;
        if get(&now, "lastAccessed")?.as_f64() == old["lastAccessed"].as_f64() {
            await_call(&tabs, "remove", &[id]).await?;
        }
        Ok::<_, JsValue>(())
    }
    .await;
}

/// Runs what is due, one task at a time. Safe to call at any moment, as often as Chrome likes.
async fn catch_up(bridge: Function) -> Result<(), String> {
    while let Some(job) = claim(|list, tasks| {
        list.retain(|s| live(&s.task.name) || tasks.iter().any(|saved| saved.current.name == s.task.name));
        let now = schedule::now();
        let mut due = None;
        for (at, s) in list.iter_mut().enumerate() {
            if s.paused.is_none() && s.ended(tasks) {
                s.paused = Some(EDITED.into());
            }
            // Another task waits for its turn; the same one is recorded as skipped.
            if due.is_none()
                && (!busy() || live(&s.task.name))
                && s.claim(now, &schedule::offset(&s.plan.zone))
            {
                due = Some(at);
            }
        }
        Ok(due)
    })
    .await?
    {
        work(job, &bridge).await?;
    }
    Ok(())
}

async fn work(job: Schedule, bridge: &Function) -> Result<(), String> {
    let result = match job.refused() {
        Some(why) => Err(why),
        None => perform(&job, bridge).await,
    };
    // The bridge answers nothing to this; the tab stays for the reader.
    let _ = bridge.call1(&JsValue::UNDEFINED, &json!({"stop":true}).to_string().into());
    let name = &job.task.name;
    let kept = change(|list, _| {
        LIVE.set(None);
        if let Some(s) = list.iter_mut().find(|s| s.task.name == *name) {
            // What came due meanwhile is skipped, not run late.
            s.claim(schedule::now(), &schedule::offset(&s.plan.zone));
            match &result {
                Ok(()) => s.finish(Outcome::Done, ""),
                Err(why) if why == STOPPED => s.finish(Outcome::Stopped, why),
                Err(why) => s.finish(Outcome::Failed, why),
            }
        }
    })
    .await;
    if kept.is_err() && live(name) {
        LIVE.set(None);
    }
    kept
}

fn catch_up_soon(bridge: Function) {
    spawn_local(async move {
        if let Err(why) = catch_up(bridge).await {
            web_sys::console::error_1(&why.into());
        }
    });
}

/// The alarm, a Chrome start and an update come here with no command; the chat page with one.
/// Answers what went wrong, for the reader.
#[wasm_bindgen]
pub async fn schedule(bridge: Function, command: Option<String>) -> Option<String> {
    let Some(command) = command else { return catch_up(bridge).await.err() };
    let mut command: Value = serde_json::from_str(&command).ok()?;
    let answer = obey(&mut command, &bridge).await;
    catch_up_soon(bridge);
    answer.err()
}

fn find(list: &[Schedule], name: &str) -> Result<usize, String> {
    list.iter().position(|s| s.task.name == name).ok_or_else(|| "That schedule is gone.".into())
}

async fn obey(command: &mut Value, bridge: &Function) -> Result<(), String> {
    let now = schedule::now();
    let op = command["op"].take();
    if op == "save" {
        let mut new: Schedule = serde_json::from_value(command["schedule"].take()).map_err(|_| "Could not read the schedule.")?;
        return change(|list, tasks| {
            if new.ended(tasks) {
                return Err(EDITED.into());
            }
            if let Some(why) = new.refused() {
                return Err(why);
            }
            new.next = new.plan.next(now, &schedule::offset(&new.plan.zone));
            if new.next.is_none() {
                return Err("That time has passed.".into());
            }
            new.running = None;
            let old = list.iter().position(|s| s.task.name == new.task.name);
            if old.is_some_and(|at| list[at].running.is_some()) {
                return Err("It is running now. Stop it first.".into());
            }
            if let Some(at) = old {
                new.runs = list.remove(at).runs;
            }
            list.push(new);
            Ok(())
        })
        .await?;
    }
    let name = command["name"].as_str().unwrap_or_default();
    if op == "run" {
        let job = claim(|list, tasks| {
            if busy() {
                return Err("A scheduled task is running. Try again when it ends.".into());
            }
            let at = find(list, name)?;
            if list[at].ended(tasks) {
                return Err(EDITED.into());
            }
            list[at].running = Some(schedule::Attempt { due: now, step: 1 });
            Ok(Some(at))
        })
        .await?;
        let bridge = bridge.clone();
        spawn_local(async move {
            if let Some(job) = job {
                let _ = work(job, &bridge).await;
            }
            catch_up_soon(bridge);
        });
        return Ok(());
    }
    if op != "resume" {
        stop(Some(name));
    }
    change(|list, tasks| {
        let at = find(list, name)?;
        let s = &mut list[at];
        match op.as_str() {
            Some("delete") => drop(list.remove(at)),
            Some("pause") => s.paused = Some(String::new()),
            Some("resume") if s.ended(tasks) => return Err(EDITED.into()),
            Some("resume") => {
                s.paused = None;
                s.failures = 0;
                s.next = s.plan.next(now, &schedule::offset(&s.plan.zone));
            }
            Some("stop") => {}
            _ => return Err("Unknown command.".to_owned()),
        }
        Ok(())
    })
    .await?
}
