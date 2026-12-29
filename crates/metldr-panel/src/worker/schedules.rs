//! Runs scheduled tasks, with or without a panel. This worker alone writes the stored schedules:
//! it changes its own copy, saves it in order, and only then acts on it.
use super::*;
use crate::{
    await_call, flow,
    schedule::{self, EDITED, KEY, Outcome, Schedule},
    store,
    taught::{self, Control, Decision, PRIVATE_FIELDS, Run, Saved},
};
use js_sys::{Array, Function, JsString, Promise};
use wasm_bindgen_futures::{JsFuture, future_to_promise, spawn_local};

const STOPPED: &str = "You stopped it.";
const CONSENT: &str = "Open metldr and accept how it uses your data.";
const SAVE_FAILED: &str = "Could not save the schedule. Check available storage.";
const LONGEST: i64 = 10 * 60_000;

struct Live {
    name: String,
    started: i64,
    bridge: Option<Function>,
}

/// Why a run ended early. `lost`: the page gave no answer.
struct Halt {
    why: String,
    lost: bool,
}

impl<T: Into<String>> From<T> for Halt {
    fn from(why: T) -> Self {
        Self { why: why.into(), lost: false }
    }
}

thread_local! {
    static LIST: RefCell<Option<(String, Vec<Schedule>)>> = const { RefCell::new(None) };
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
    static TITLE_EPOCH: Cell<u64> = const { Cell::new(0) };
    static RETRY_ALARM: Cell<bool> = const { Cell::new(false) };
    static NOTICES: RefCell<Notices> = RefCell::default();
}

fn busy() -> bool {
    LIVE.with_borrow(Option::is_some)
}

/// Index the exact addresses to watch and signal only queued notifications or removals.
/// Only the run path can authorize a match.
#[wasm_bindgen]
pub fn schedule_index(urls: &js_sys::Set, current: Option<String>, previous: Option<String>) -> bool {
    let text = current.as_deref().unwrap_or("[]");
    LIST.with_borrow(|saved| {
        // Our own writes already have a decoded list. A cold start or a later
        // in-flight edit needs the snapshot that accompanied this event.
        let decoded;
        let list = match saved {
            Some((key, list)) if key == text => list,
            _ => {
                let Ok(items) = serde_json::from_str::<Vec<Schedule>>(text) else { return false };
                decoded = items;
                &decoded
            }
        };
        for schedule in list {
            if schedule.title.is_some() && schedule.paused.is_none() {
                urls.add(&schedule.task.url.as_str().into());
            }
        }
        let Some(before) = previous.and_then(|old| serde_json::from_str::<Vec<Schedule>>(&old).ok()) else {
            return false;
        };
        let by_name: std::collections::BTreeMap<_, _> = list.iter().map(|s| (&s.task.name, s)).collect();
        NOTICES.with_borrow_mut(|notices| {
            for old in before {
                let next = by_name.get(&old.task.name).copied();
                if let Some(message) = notice(&old, next) {
                    notices.queue(old.task.name, message);
                }
            }
            !notices.pending.is_empty()
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Alert {
    Approval,
    Run(Outcome),
}

impl Alert {
    fn options(self, icon: &JsValue) -> Result<JsValue, JsValue> {
        let (key, fallback) = match self {
            Self::Approval => ("scheduleApproval", "A schedule is waiting for your approval."),
            Self::Run(Outcome::Done) => ("scheduleDone", "A scheduled task finished."),
            Self::Run(Outcome::Failed) => ("scheduleFailed", "A scheduled task failed."),
            Self::Run(Outcome::Stopped) => ("scheduleStopped", "A scheduled task stopped."),
            Self::Run(Outcome::Missed) => ("scheduleMissed", "A scheduled task was missed."),
            Self::Run(Outcome::Skipped) => ("scheduleSkipped", "A scheduled task was skipped."),
        };
        let message = crate::locale_message(key, "").unwrap_or_else(|| fallback.into());
        object(&[
            ("type", "basic".into()), ("iconUrl", icon.clone()),
            ("title", "metldr".into()), ("message", message.into()),
        ])
    }
}

type Notice = (String, Option<Alert>);

#[derive(Default)]
struct Notices {
    pending: Vec<Notice>,
    cancelled: bool,
}

impl Notices {
    fn has_alerts(&mut self, sending: &mut Vec<Notice>) -> bool {
        if self.cancelled { return false; }
        if !self.pending.is_empty() {
            sending.retain(|sent| replacement(&mut self.pending, sent).is_none());
        }
        sending.iter().any(|(_, msg)| msg.is_some())
    }

    // Keep the first request's position and the most recent outcome for each task.
    fn queue(&mut self, name: String, message: Option<Alert>) {
        if let Some((_, wanted)) = self.pending.iter_mut().find(|(task, _)| *task == name) {
            *wanted = message;
        } else {
            self.pending.push((name, message));
        }
    }
}

// Fold an identical request into this batch. Leave a replacement or removal
// for the next batch, which gets its own permission and visibility checks.
fn replacement(pending: &mut Vec<Notice>, sent: &Notice) -> Option<Option<Alert>> {
    let i = pending.iter().position(|(name, _)| *name == sent.0)?;
    if pending[i].1 != sent.1 { return Some(pending[i].1); }
    pending.remove(i);
    None
}

async fn panel_visible() -> bool {
    let Ok(runtime) = chrome_api("runtime") else { return false };
    let Ok(query) = object(&[("type", "SCHEDULE_VISIBILITY_QUERY".into())]) else { return false };
    let Ok(reply) = await_call(&runtime, "sendMessage", &[query]).await else { return false };
    get(&reply, "visible").is_ok_and(|value| value == true)
}

#[wasm_bindgen]
pub fn cancel_notices() {
    NOTICES.with_borrow_mut(|n| {
        n.pending.clear();
        n.cancelled = true;
    });
}

/// Report an empty queue synchronously so a new event cannot miss the end of the flush.
#[wasm_bindgen]
pub fn deliver_notices(enabled: bool, prefix: JsString, register: Function, clear: Function) -> Option<Promise> {
    let batch = NOTICES.with_borrow_mut(|n| {
        if n.pending.is_empty() { return None; }
        n.cancelled = false;
        Some(std::mem::take(&mut n.pending))
    })?;
    Some(future_to_promise(deliver(batch, enabled, prefix, register, clear)))
}

async fn deliver(
    mut batch: Vec<Notice>, enabled: bool, prefix: JsString, register: Function, clear: Function,
) -> Result<JsValue, JsValue> {
    // Removals and alerts superseded during the permission check need no panel query.
    let mut remaining = || NOTICES.with_borrow_mut(|n| n.has_alerts(&mut batch));
    let allowed = enabled && remaining() && crate::notifications_allowed().await && remaining()
        && !panel_visible().await;
    let show = remaining() && allowed;
    if batch.is_empty() || NOTICES.with_borrow(|n| n.cancelled) { return Ok(JsValue::UNDEFINED); }
    let sender = if show {
        register.call0(&JsValue::UNDEFINED)?;
        notification_sender().ok()
    } else {
        None
    };

    // Each distinct outcome has one localized options object for the whole batch.
    let mut options = Vec::<(Alert, JsValue)>::new();
    let jobs = Array::new();
    for (name, alert) in &batch {
        let id: JsValue = prefix.concat(&name.into()).into();
        let job = if let (Some(alert), Some((api, create, icon))) = (alert, &sender) {
            let request = if let Some((_, request)) = options.iter().find(|(kind, _)| kind == alert) {
                request.clone()
            } else {
                let request = alert.options(icon)?;
                options.push((*alert, request.clone()));
                request
            };
            let made = create.call2(api, &id, &request).and_then(crate::promise);
            future_to_promise(created_notice(made, id, clear.clone())).into()
        } else {
            clear.call1(&JsValue::UNDEFINED, &id)?
        };
        jobs.push(&job);
    }
    let created = JsFuture::from(Promise::all(&jobs)).await?.dyn_into::<Array>()?;
    let stale = match stale_notices(&batch, &created, None) {
        Some(ids) => ids,
        None => stale_notices(&batch, &created, Some(panel_visible().await)).unwrap_or_default(),
    };
    jobs.set_length(0);
    for id in stale {
        jobs.push(&clear.call1(&JsValue::UNDEFINED, &id)?);
    }
    if jobs.length() != 0 { JsFuture::from(Promise::all(&jobs)).await?; }
    batch.clear();
    NOTICES.with_borrow_mut(|n| {
        if n.pending.is_empty() { n.pending = batch; }
    });
    Ok(JsValue::UNDEFINED)
}

fn notification_sender() -> Result<(JsValue, Function, JsValue), JsValue> {
    let api = chrome_api("notifications")?;
    let create = get(&api, "create")?.dyn_into::<Function>()?;
    let icon = call(&chrome_api("runtime")?, "getURL", &["icon-128.png".into()])?;
    Ok((api, create, icon))
}

// Return the original ID only for successful creates. Withdrawal can race getAll, so clear
// each late create immediately, even if a different create in this batch is still waiting.
async fn created_notice(made: Result<JsFuture, JsValue>, id: JsValue, clear: Function) -> Result<JsValue, JsValue> {
    let Ok(made) = made else { return Ok(JsValue::UNDEFINED) };
    if made.await.is_ok_and(|v| v.is_truthy()) {
        if !NOTICES.with_borrow(|n| n.cancelled) { return Ok(id); }
        crate::promise(clear.call1(&JsValue::UNDEFINED, &id)?)?.await?;
    }
    Ok(JsValue::UNDEFINED)
}

// Ask about the panel only if a successful notification could stay up.
// Check replacements again after that await, without re-encoding the task names.
fn stale_notices(batch: &[Notice], created: &Array, visible: Option<bool>) -> Option<Vec<JsValue>> {
    NOTICES.with_borrow_mut(|n| {
        let mut stale = Vec::new();
        for (i, sent) in batch.iter().enumerate() {
            let id = created.get(i as u32);
            // Clears return booleans. Leave retries queued when Chrome failed to create the original.
            if !id.is_string() { continue; }
            if !n.cancelled {
                match replacement(&mut n.pending, sent) {
                    Some(None) => continue, // The next pass clears it.
                    None if visible.is_none() => return None,
                    None if visible == Some(false) => continue,
                    _ => {}
                }
            }
            stale.push(id);
        }
        Some(stale)
    })
}

// No change, clear the existing notification, or show a generic message.
fn notice(old: &Schedule, next: Option<&Schedule>) -> Option<Option<Alert>> {
    let Some(next) = next else { return Some(None) };
    let was = old.title.as_ref().and_then(|t| t.pending.as_ref());
    let pending = next.title.as_ref().and_then(|t| t.pending.as_ref());
    let result = next.fresh_run(old);
    if pending == was && result.is_none() { return None; }
    if pending.is_some() { return Some(Some(Alert::Approval)); }
    Some(result.map(|run| Alert::Run(run.outcome)))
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

async fn saved_tasks() -> Result<Vec<Saved>, String> {
    let mut tasks: Vec<Saved> = read(taught::KEY).await?;
    taught::recheck(&mut tasks);
    Ok(tasks)
}

/// Applies `edit` to the schedules and waits until Chrome has kept the result.
async fn change<T>(edit: impl FnOnce(&mut Vec<Schedule>, &[Saved]) -> T) -> Result<T, String> {
    change_checked(false, edit).await
}

async fn change_checked<T>(
    from_title: bool,
    edit: impl FnOnce(&mut Vec<Schedule>, &[Saved]) -> T,
) -> Result<T, String> {
    let tasks = saved_tasks().await?;
    if LIST.with_borrow(Option::is_none) {
        let list: Vec<Schedule> = read(KEY).await?;
        // Keep a timed retry across a cold start. If Chrome cannot confirm it, use the
        // normal alarm path after saving the title change.
        let missing = from_title && next_time(&list).is_some() && !has_alarm().await;
        LIST.with_borrow_mut(|kept| {
            kept.get_or_insert_with(|| {
                if missing { RETRY_ALARM.set(true); }
                (serde_json::to_string(&list).unwrap(), list)
            });
        });
    }
    // The reader can withdraw while the worker waits for the saved task and schedule.
    if from_title && !store::accepted().await {
        return Err(CONSENT.into());
    }
    let mut arm = !from_title || RETRY_ALARM.get();
    let (result, save, next) = LIST.with_borrow_mut(|kept| {
        let (text, list) = kept.as_mut()?;
        // A run this worker does not own lost its worker.
        for s in list.iter_mut().filter(|s| s.running.is_some() && !live(&s.task.name)) {
            s.interrupted();
            arm = true;
        }
        list.iter_mut().filter(|s| s.paused.is_some() || s.ended(&tasks)).for_each(Schedule::clear_title_pending);
        let was_busy = busy();
        let result = edit(list, &tasks);
        arm |= !was_busy && busy();
        let new = serde_json::to_string(list).unwrap();
        let next = if arm { next_time(list) } else { None };
        Some((result, (new != *text).then(|| text.clone_from(&new)).map(|()| new), next))
    }).ok_or(SAVE_FAILED)?;
    if let Some(text) = save
        && store::keep(&[(KEY, text.into())]).await.is_err()
    {
        // Nothing may act on a change Chrome did not keep. Start again from what it has.
        LIST.with_borrow_mut(Option::take);
        return Err(SAVE_FAILED.into());
    }
    // Saving a match or an approval alone must not push a timed retry another minute away.
    if arm {
        let set = set_alarm(next).await;
        RETRY_ALARM.set(set.is_err());
        set.map_err(|_| "Chrome could not set the time.")?;
    }
    Ok(result)
}

fn next_time(list: &[Schedule]) -> Option<i64> {
    list.iter().filter(|s| s.paused.is_none() && s.title.is_none()).filter_map(|s| s.next).min()
}

async fn has_alarm() -> bool {
    let Ok(alarms) = chrome_api("alarms") else { return false };
    await_call(&alarms, "get", &[KEY.into()]).await.is_ok_and(|alarm| alarm.is_object())
}

async fn set_alarm(next: Option<i64>) -> Result<JsValue, JsValue> {
    // During a run the alarm notices a worker that was stopped half way. What is due already waits
    // for Chrome to be ready.
    let now = schedule::now();
    let when = if busy() { Some(now + 30_000) } else { next.map(|at| if at > now { at } else { now + 60_000 }) };
    let alarms = chrome_api("alarms")?;
    match when {
        Some(when) => {
            let info = crate::object(&[("when", (when as f64).into())])?;
            await_call(&alarms, "create", &[KEY.into(), info]).await
        }
        None => await_call(&alarms, "clear", &[KEY.into()]).await,
    }
}

/// Starts the run of the schedule `pick` marks as running, once Chrome has kept the mark.
async fn claim(
    bridge: &Function,
    from_title: bool,
    pick: impl FnOnce(&mut Vec<Schedule>, &[Saved]) -> Result<Option<usize>, String>,
) -> Result<Option<Schedule>, String> {
    let taken = Cell::new(false);
    let job = change_checked(from_title, |list, tasks| {
        pick(list, tasks).map(|at| {
            at.map(|at| {
                taken.set(true);
                LIVE.set(Some(Live { name: list[at].task.name.clone(), started: schedule::now(), bridge: Some(bridge.clone()) }));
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
async fn ask(bridge: &Function, command: Value) -> Result<Value, Halt> {
    const STEP_MS: i32 = 25_000;
    stopped()?;
    let answer = async {
        let sent = bridge.call2(&JsValue::UNDEFINED, &command.to_string().into(), &STEP_MS.into())?;
        JsFuture::from(sent.dyn_into::<Promise>()?).await
    };
    let reply = answer.await;
    stopped()?;
    let reply = reply.map_err(|_| "The page is unavailable.")?;
    let text = if reply.is_undefined() { None } else { Some(reply.as_string().ok_or("The page is unavailable.")?) };
    step_answer(text.as_deref())
}

// A deadline releases the wait without a page event. Only a lost first load may be retried.
fn step_answer(text: Option<&str>) -> Result<Value, Halt> {
    let Some(text) = text else {
        return Err(Halt { why: "The page did not answer.".into(), lost: true });
    };
    let event: Value = serde_json::from_str(text).map_err(|_| "The page is unavailable.")?;
    match event["error"].as_str() {
        Some(why) => Err(Halt { why: why.into(), lost: event["lost"] == true }),
        None => Ok(event),
    }
}

fn stopped() -> Result<(), &'static str> {
    LIVE.with_borrow(|live| match live {
        Some(live) if live.bridge.is_some() && schedule::now() - live.started < LONGEST => Ok(()),
        Some(live) if live.bridge.is_some() => Err("It took more than 10 minutes."),
        _ => Err(STOPPED),
    })
}

/// Whether a run can start: a window to open its tab in, and a connection. Also the locks of the
/// tasks that run now, in a panel or here.
async fn ready() -> (bool, Vec<String>) {
    let look = async {
        let window = normal_windows().await?.iter().any(|w| get(&w, "incognito").is_ok_and(|on| on == false));
        let navigator = get(&js_sys::global(), "navigator")?;
        let held = get(&await_call(&get(&navigator, "locks")?, "query", &[]).await?, "held")?;
        let held = js_sys::Array::from(&held).iter().filter_map(|lock| {
            let name = get(&lock, "name").ok()?.as_string()?;
            Some(name.strip_prefix("metldr.task.")?.to_owned())
        }).collect();
        Ok::<_, JsValue>((window && get(&navigator, "onLine")? == true, held))
    };
    look.await.unwrap_or_default()
}

#[wasm_bindgen]
pub fn withdraw_consent() {
    #[cfg(all(target_arch = "wasm32", feature = "worker"))]
    metldr_core::gateway::web::withdraw_consent();
    cancel(None);
}

/// Invalidate pending title checks and interrupt the active step without reading storage.
fn cancel(name: Option<&str>) {
    TITLE_EPOCH.set(TITLE_EPOCH.get().wrapping_add(1));
    let bridge = LIVE.with_borrow_mut(|live| {
        live.as_mut().filter(|live| name.is_none_or(|name| name == live.name))?.bridge.take()
    });
    if let Some(bridge) = bridge {
        let _ = bridge.call0(&JsValue::UNDEFINED);
    }
}

pub(super) fn stop(name: Option<&str>) {
    cancel(name);
    if name.is_none() {
        spawn_local(async {
            let _ = change(|list, _| {
                list.iter_mut().for_each(Schedule::clear_title_pending);
            })
            .await;
        });
    }
}

/// Does what the reader allowed and nothing else: `Run::decide` judges every step, and any answer
/// but "perform" ends the run. `tab` is the one it opened.
async fn perform(job: &Schedule, bridge: &Function, tab: &mut Value) -> Result<(), Halt> {
    if !store::accepted().await {
        return Err(CONSENT.into());
    }
    let task = &job.task;
    flow::check_access(&task.url, false).await.map_err(|e| e.to_string())?;
    let start = json!({"start":true,"id":1,"task":task.name,"url":task.url,"newTab":true,"sites":task.sites,"fields":PRIVATE_FIELDS});
    *tab = ask(bridge, start).await?["tab"].take();
    let mut run = Run { task: task.clone(), done: 1, corrected: false };
    for step in &mut run.task.steps {
        // As `schedule::asks`: only this schedule's own consent counts.
        step.skip = false;
    }
    loop {
        let (i, step) = (run.done - 1, run.done + 1);
        let asked = |step| Err(format!("Step {step}. The page asked a question that needs you.").into());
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
        // Before the first step nothing was done; after it, a lost page is a failed run.
        let mut seen = ask(bridge, json!({"id":1,"scan":run.look()})).await.map_err(|h| Halt { lost: h.lost && i == 0, ..h })?;
        if seen["asked"] == true {
            return asked(step - 1);
        }
        // The page did not settle after a click.
        if seen["performed"] == false {
            return Err(format!("Step {step}. {}", seen["reason"].as_str().unwrap_or("The page changed.")).into());
        }
        let site = seen["origin"].take();
        let found: Vec<Control> = serde_json::from_value(seen["candidates"].take()).unwrap_or_default();
        // An allowed step passes only when the control is in every way the one that was allowed.
        let allowed = job.allowed.contains(&i).then(|| run.next().map(|s| &s.target)).flatten();
        let why = match run.decide(site.as_str().unwrap_or_default(), &found, allowed) {
            Decision::Done => return Ok(()),
            Decision::Perform(index) => {
                let taught = &task.steps[i];
                if found[index] != taught.target {
                    return Err(format!("Step {step}. The control changed.").into());
                }
                let value = job.values.get(&i).filter(|_| taught.ask).unwrap_or(&taught.value);
                // Finding a late control can take seconds. Consent may have ended during the scan.
                if job.ended(&saved_tasks().await?) {
                    return Err(EDITED.into());
                }
                seen = ask(bridge, json!({"id":1,"apply":{"index":index,"value":value}})).await.map_err(|h| {
                    if h.lost { format!("Step {step} may have been done. {}", h.why).into() } else { h }
                })?;
                if seen["asked"] == true {
                    return asked(step);
                }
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
        return Err(format!("Step {step}. {why}").into());
    }
}

/// Closes the tab a run opened, unless the reader looked at it.
async fn close_tab(tab: &Value) {
    let _ = async {
        let tabs = chrome_api("tabs")?;
        let Some(id) = tab["id"].as_f64() else { return Ok(()) };
        let id = JsValue::from(id);
        let now = await_call(&tabs, "get", &[id.clone()]).await?;
        if get(&now, "active")? == false && get(&now, "lastAccessed")?.as_f64() == tab["lastAccessed"].as_f64() {
            await_call(&tabs, "remove", &[id]).await?;
        }
        Ok::<_, JsValue>(())
    }
    .await;
}

/// Runs what is due, one task at a time. Safe to call at any moment, as often as Chrome likes.
async fn catch_up(bridge: Function) -> Result<(), String> {
    let mut waiting = Vec::new();
    loop {
        let (ready, mut held) = ready().await;
        held.extend_from_slice(&waiting);
        let Some(job) = claim(&bridge, false, |list, tasks| due(list, tasks, ready, &held)).await? else { return Ok(()) };
        // Leave a failed first load for the next wake, without delaying other due tasks.
        if work(&job, &bridge).await? {
            waiting.push(job.task.name);
        }
    }
}

/// Picks what runs now: the first schedule whose time has come, if Chrome is `ready` for it.
fn due(list: &mut Vec<Schedule>, tasks: &[Saved], ready: bool, held: &[String]) -> Result<Option<usize>, String> {
    list.retain(|s| live(&s.task.name) || tasks.iter().any(|saved| saved.current.name == s.task.name));
    let now = schedule::now();
    let mut due = None;
    for (at, s) in list.iter_mut().enumerate() {
        if s.paused.is_none() && s.ended(tasks) {
            s.paused = Some(EDITED.into());
            s.clear_title_pending();
        }
        if s.title.is_some() {
            continue;
        }
        let offset = schedule::offset(&s.plan.zone);
        s.correct(now, &offset);
        // Another task waits for its turn; the same one is recorded as skipped.
        if due.is_none()
            && (!busy() || live(&s.task.name))
            && s.claim(now, &offset, ready && !held.contains(&s.task.name))
        {
            due = Some(at);
        }
    }
    Ok(due)
}

async fn work(job: &Schedule, bridge: &Function) -> Result<bool, String> {
    let mut tab = Value::Null;
    let result = match job.refused() {
        Some(why) => Err(why.into()),
        None => perform(job, bridge, &mut tab).await,
    };
    let name = &job.task.name;
    stop(Some(name));
    let kept = change(|list, _| {
        LIVE.set(None);
        let Some(s) = list.iter_mut().find(|s| s.task.name == *name && s.running.is_some()) else { return false };
        // What came due meanwhile is skipped, not run late.
        if s.title.is_none() {
            s.claim(schedule::now(), &schedule::offset(&s.plan.zone), true);
        }
        match &result {
            Ok(()) => s.finish(Outcome::Done, ""),
            Err(halt) if halt.why == STOPPED => s.finish(Outcome::Stopped, STOPPED),
            Err(halt) if halt.lost => return s.unloaded(&halt.why),
            Err(halt) => s.finish(Outcome::Failed, &halt.why),
        }
        false
    })
    .await;
    if kept.is_err() && live(name) {
        LIVE.set(None);
    }
    // Only a failure after startup leaves its tab, for the reader to see.
    let retry = kept?;
    if retry || result.is_ok() || result.is_err_and(|h| h.why == STOPPED) {
        close_tab(&tab).await;
    }
    Ok(retry)
}

fn catch_up_soon(bridge: Function) {
    spawn_local(async move {
        if let Err(why) = catch_up(bridge).await {
            web_sys::console::error_1(&why.into());
        }
    });
}

const STALE_TITLE: &str = "That page title match is stale. Check the schedule again.";

enum Edit { Delete, Pause, Resume, Stop }

fn occurrence(command: &JsValue, field: &str) -> Option<(i64, u32)> {
    let integer = |key: &str| {
        let n = get(command, key).ok()?;
        if !js_sys::Number::is_safe_integer(&n) { return None; }
        Some(n.as_f64()? as i64)
    };
    Some((integer(field)?, u32::try_from(integer("version")?).ok()?))
}

// A lone surrogate would turn into a different task name during Wasm string conversion.
fn task_name(command: &JsValue) -> Option<String> {
    let raw = get(command, "name").ok()?;
    let name = raw.as_string()?;
    if name.trim().is_empty() || (name.contains('\u{fffd}') && raw != name.as_str()) { return None; }
    Some(name)
}

/// Only save and restore carry a nested schedule. Decode it directly into its stored type.
fn draft(command: &JsValue) -> Option<Schedule> {
    let value = get(command, "schedule").ok()?;
    if !value.is_object() || Array::is_array(&value) { return None; }
    let text = js_sys::JSON::stringify(&value).ok()?.as_string()?;
    serde_json::from_str(&text).ok()
}

/// Alarm and startup events carry no command. Chat sends the original Chrome object.
#[wasm_bindgen]
pub async fn schedule(bridge: Function, command: JsValue) -> Option<String> {
    if command.is_undefined() { return catch_up(bridge).await.err(); }
    if !command.is_object() || Array::is_array(&command) { return Some("Unknown command.".into()); }
    let Ok(op) = string_property(&command, "op") else { return Some("Unknown command.".into()) };
    // A chat command cannot trigger a title match.
    if op == "title" { return Some("Unknown command.".into()); }
    let answer = if op == "save" || op == "restore" {
        let Some(new) = draft(&command) else { return Some("Could not read the schedule.".into()) };
        save_schedule(new, op == "save").await
    } else {
        let Some(name) = task_name(&command) else { return Some("Invalid task name.".into()) };
        match op.as_str() {
            "run" => run_now(&name, &bridge).await,
            "skip" => {
                let Some((due, version)) = occurrence(&command, "due") else {
                    return Some("The next run changed. Check the schedule again.".into());
                };
                skip(&name, due, version).await
            }
            "title_approve" | "title_dismiss" => {
                let Some((at, version)) = occurrence(&command, "at") else { return Some(STALE_TITLE.into()) };
                answer_title(&name, at, version, op == "title_dismiss", &bridge).await
            }
            "delete" => edit(&name, Edit::Delete).await,
            "pause" => edit(&name, Edit::Pause).await,
            "resume" => edit(&name, Edit::Resume).await,
            "stop" => edit(&name, Edit::Stop).await,
            _ => return Some("Unknown command.".into()),
        }
    };
    catch_up_soon(bridge);
    answer.err()
}

/// Check a watched title without routing page text through the chat command decoder.
#[wasm_bindgen]
pub async fn schedule_title(bridge: Function, url: String, title: String) -> Option<String> {
    if busy() || url.is_empty() { return None; }
    let now = schedule::now();
    let epoch = TITLE_EPOCH.get();
    if !store::accepted().await || TITLE_EPOCH.get() != epoch {
        return None;
    }
    let digest = schedule::title_digest(&title);
    let (ready, held) = ready().await;
    let job = claim(&bridge, true, |list, tasks| {
        // The run slot can change while Chrome reads windows, locks and storage.
        if busy() || TITLE_EPOCH.get() != epoch {
            return Ok(None);
        }
        let mut chosen = None;
        for (at, s) in list.iter_mut().enumerate() {
            if s.task.url != url || s.title.is_none() {
                continue;
            }
            if s.paused.is_none() && s.ended(tasks) {
                s.paused = Some(EDITED.into());
                s.clear_title_pending();
            }
            let rising = s.title.as_mut().is_some_and(|title| title.see(&digest));
            if !rising {
                continue;
            }
            if s.paused.is_some() || s.running.is_some() || s.refused().is_some() || live(&s.task.name) {
                continue;
            }
            match s.title.as_ref().map(|title| title.mode) {
                Some(schedule::TitleMode::Ask) => {
                    let version = s.task.version;
                    if let Some(title) = &mut s.title
                        && title.pending.is_none()
                    {
                        title.pending = Some(schedule::TitlePending { at: now, version });
                    }
                }
                Some(schedule::TitleMode::Automatic) => {
                    let can_auto = s.title.as_ref().is_some_and(|title| title.can_auto(now));
                    if chosen.is_none()
                        && ready
                        && !held.iter().any(|task| task == &s.task.name)
                        && can_auto
                    {
                        if let Some(title) = &mut s.title {
                            title.last = Some(now);
                        }
                        s.running = Some(schedule::Attempt { due: now, step: 1, by_hand: false });
                        chosen = Some(at);
                    }
                }
                None => {}
            }
        }
        Ok(chosen)
    })
    .await;
    match job {
        Err(why) => return Some(why),
        Ok(None) => {}
        Ok(Some(job)) => spawn_local(async move {
            let _ = work(&job, &bridge).await;
            catch_up_soon(bridge);
        }),
    }
    None
}

fn find(list: &[Schedule], name: &str) -> Result<usize, String> {
    list.iter().position(|s| s.task.name == name).ok_or_else(|| "That schedule is gone.".into())
}

async fn save_schedule(mut new: Schedule, save: bool) -> Result<(), String> {
    let now = schedule::now();
    change(|list, tasks| {
        if new.ended(tasks) {
            return Err(EDITED.into());
        }
        if let Some(why) = new.refused() {
            return Err(why);
        }
        let old_at = list.iter().position(|s| s.task.name == new.task.name);
        if live(&new.task.name) || old_at.is_some_and(|at| list[at].running.is_some()) {
            return Err("It is running now. Stop it first.".into());
        }
        if let Some(at) = old_at {
            let old = &list[at];
            new.runs.clone_from(&old.runs);
            if save && (old.plan != new.plan || old.task.version != new.task.version) {
                new.forget_skips();
            }
            if let (Some(old_title), Some(new_title)) = (&old.title, &mut new.title)
                && old.task.version == new.task.version
                && old_title.same_config(new_title)
            {
                new_title.matched = old_title.matched;
                new_title.last = old_title.last;
            }
        }
        if let Some(title) = &mut new.title {
            title.pending = None;
        }
        // Undo keeps a finished Once schedule finished, even if the clock moved back.
        new.running = None;
        if new.title.is_some() {
            new.next = None;
        } else if save || new.next.is_some() {
            new.next = new.next_unclaimed(now, &schedule::offset(&new.plan.zone));
            if save && new.next.is_none() {
                return Err("That time has passed.".into());
            }
        }
        match old_at {
            Some(at) => list[at] = new,
            None => list.push(new),
        }
        Ok(())
    })
    .await?
}

fn launch(job: Option<Schedule>, bridge: &Function) {
    let bridge = bridge.clone();
    spawn_local(async move {
        if let Some(job) = job {
            let _ = work(&job, &bridge).await;
        }
        catch_up_soon(bridge);
    });
}

async fn run_now(name: &str, bridge: &Function) -> Result<(), String> {
    let now = schedule::now();
    let (ready, held) = ready().await;
    let job = claim(bridge, false, |list, tasks| {
        if busy() {
            return Err("A scheduled task is running. Try again when it ends.".into());
        }
        let at = find(list, name)?;
        if list[at].ended(tasks) {
            return Err(EDITED.into());
        }
        if held.iter().any(|task| task == name) {
            return Err("This task is already running. Wait until it ends.".into());
        }
        if !ready {
            return Err("A run needs a connection and a normal Chrome window.".into());
        }
        list[at].clear_title_pending();
        list[at].running = Some(schedule::Attempt { due: now, step: 1, by_hand: true });
        Ok(Some(at))
    })
    .await?;
    launch(job, bridge);
    Ok(())
}

async fn skip(name: &str, due: i64, version: u32) -> Result<(), String> {
    change(|list, tasks| {
        let at = find(list, name)?;
        if live(name) {
            return Err("This task is running. Wait until it ends.".into());
        }
        let offset = schedule::offset(&list[at].plan.zone);
        list[at].skip_next(due, version, tasks, &offset)
    })
    .await?
}

async fn answer_title(
    name: &str, pending_at: i64, version: u32, dismiss: bool, bridge: &Function,
) -> Result<(), String> {
    if dismiss {
        return change(|list, tasks| {
            let at = find(list, name)?;
            let s = &mut list[at];
            if s.paused.is_some() || s.ended(tasks) {
                s.clear_title_pending();
                return Err("That page title match is no longer waiting.".into());
            }
            let version_now = s.task.version;
            let Some(title) = &mut s.title else { return Err("That schedule has no page title trigger.".into()); };
            let waiting = title.pending.as_ref().is_some_and(|p| p.at == pending_at && p.version == version)
                && version_now == version;
            if !waiting {
                return Err(STALE_TITLE.to_owned());
            }
            title.pending = None;
            Ok(())
        })
        .await?;
    }
    let epoch = TITLE_EPOCH.get();
    if !store::accepted().await {
        return Err(CONSENT.into());
    }
    let (ready, held) = ready().await;
    let job = claim(bridge, true, |list, tasks| {
        if TITLE_EPOCH.get() != epoch {
            return Err(STALE_TITLE.to_owned());
        }
        if busy() {
            return Err("A scheduled task is running. Try again when it ends.".into());
        }
        let at = find(list, name)?;
        let s = &mut list[at];
        if s.paused.is_some() {
            return Err("The schedule is paused.".into());
        }
        if s.ended(tasks) {
            return Err(EDITED.into());
        }
        if s.task.version != version {
            return Err(STALE_TITLE.to_owned());
        }
        if held.iter().any(|task| task == name) {
            return Err("This task is already running. Wait until it ends.".into());
        }
        let due = {
            let Some(title) = &mut s.title else { return Err("That schedule has no page title trigger.".into()); };
            if title.mode != schedule::TitleMode::Ask {
                return Err("That page title match is no longer waiting.".into());
            }
            let Some(pending) = title.pending.as_ref() else {
                return Err("That page title match is no longer waiting.".into());
            };
            if pending.at != pending_at || pending.version != version {
                return Err(STALE_TITLE.to_owned());
            }
            if !ready {
                return Err("A run needs a connection and a normal Chrome window.".into());
            }
            let due = pending.at;
            title.pending = None;
            due
        };
        s.running = Some(schedule::Attempt { due, step: 1, by_hand: false });
        Ok(Some(at))
    })
    .await?;
    launch(job, bridge);
    Ok(())
}

async fn edit(name: &str, edit: Edit) -> Result<(), String> {
    let now = schedule::now();
    if !matches!(edit, Edit::Resume) {
        stop(Some(name));
    }
    change(|list, tasks| {
        let at = find(list, name)?;
        let s = &mut list[at];
        match edit {
            Edit::Delete => drop(list.remove(at)),
            Edit::Pause => {
                s.paused = Some(String::new());
                s.clear_title_pending();
            }
            Edit::Resume if s.ended(tasks) => return Err(EDITED.into()),
            Edit::Resume => {
                s.paused = None;
                s.failures = 0;
                s.tries = 0;
                s.clear_title_pending();
                if s.title.is_some() {
                    s.next = None;
                } else {
                    s.next = s.next_unclaimed(now, &schedule::offset(&s.plan.zone));
                }
            }
            Edit::Stop => s.clear_title_pending(),
        }
        Ok(())
    })
    .await?
}

#[test]
fn reviewing_or_trimming_history_does_not_repeat_a_notice() {
    let mut schedule = Schedule::default();
    schedule.runs.push(schedule::Record { due: 1, outcome: Outcome::Done, why: String::new() });
    let old = schedule.clone();
    schedule.runs.insert(0, schedule::Record { due: 2, outcome: Outcome::Failed, why: String::new() });
    assert_eq!(notice(&old, Some(&schedule)), Some(Some(Alert::Run(Outcome::Failed))));
    assert_eq!(notice(&schedule, Some(&old)), None);
    assert_eq!(notice(&schedule, Some(&schedule)), None);
    assert_eq!(notice(&schedule, None), Some(None));
}

#[test]
fn step_deadline_is_a_lost_answer_but_bad_data_is_not() {
    let late = step_answer(None).err().unwrap();
    assert!(late.lost);
    assert_eq!(late.why, "The page did not answer.");
    assert!(!step_answer(Some("invalid")).err().unwrap().lost);
    assert!(matches!(step_answer(Some(r#"{"performed":true}"#)), Ok(event) if event["performed"] == true));
}
