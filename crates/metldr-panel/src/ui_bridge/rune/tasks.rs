//! The task screen owns unsaved edits, answers and the current run. Only current
//! tasks and the version number last used survive closing the panel.
use super::preferences::{Palette, Typography};
use super::theme::ThemeCaret;
use super::*;
use crate::schedule::Schedule;
use crate::taught::*;
use serde_json::{Value, json};

pub(super) mod schedules;

pub(super) const LIST: &str = "Taught tasks";

thread_local! {
    pub(super) static BRIDGE: RefCell<Option<Function>> = RefCell::default();
}

#[derive(Default, PartialEq)]
enum Screen {
    #[default]
    Chat,
    List,
    Starting,
    Teaching,
    Review,
    Ready,
    Running,
    Approval(Control),
    Manual,
    Missing,
    Showing,
    Finished,
    Plan,
    Consent,
    Scheduled,
}

enum Change {
    Run(bool),
    Save(Task),
    Delete,
    Undo(Saved),
}

#[derive(Default)]
pub(super) struct Tasks {
    pub list: Vec<Saved>,
    schedules: Vec<Schedule>,
    notifications: schedules::Notifications,
    form: schedules::Form,
    draft: Schedule,
    unscheduled: Option<Schedule>,
    screen: Screen,
    id: u32,
    at: Option<usize>,
    name: TextEdit,
    run: Run,
    answers: Vec<TextEdit>,
    approved: Option<Control>,
    replacement: Option<Step>,
    undone: Option<Saved>,
    error: String,
    watching: String,
    writing: bool,
}

fn update(f: impl FnOnce(&mut Tasks, &mut Tx) + Send + 'static) {
    HOST.with(|host| {
        if let Some(host) = host.borrow().as_ref() {
            host.update(move |state, tx| f(&mut state.tasks, tx));
        }
    });
}

fn document_visible() -> bool {
    web_sys::window().and_then(|window| window.document()).is_none_or(|document| !document.hidden())
}

/// Updates tasks with whether the chat itself is visible and its own screen is not open.
fn update_visible(f: impl FnOnce(&mut Tasks, bool, &mut Tx) + Send + 'static) {
    HOST.with(|host| {
        if let Some(host) = host.borrow().as_ref() {
            host.update(move |state, tx| {
                let visible = !state.tasks.open()
                    && !state.settings_open
                    && !state.stats_open
                    && !state.conversations.is_open()
                    && !matches!(state.session, super::Session::Notice)
                    && document_visible();
                f(&mut state.tasks, visible, tx);
            });
        }
    });
}

#[wasm_bindgen]
pub fn rune_task(id: u32, event: String) {
    update(move |t, tx| {
        if id == t.id {
            t.event(serde_json::from_str(&event).unwrap_or_default(), tx);
        }
    });
}

async fn stored() -> Result<Vec<Saved>, &'static str> {
    let value = store::value(KEY).await.map_err(|_| "Could not read your tasks.")?;
    if value.is_undefined() {
        return Ok(Vec::new());
    }
    let mut tasks: Vec<Saved> =
        serde_json::from_str(&value.as_string().unwrap_or_default()).map_err(|_| "Could not read your tasks.")?;
    recheck(&mut tasks);
    Ok(tasks)
}

pub(super) fn load() {
    schedules::load();
    spawn_local(async {
        let list = stored().await;
        update(move |t, _| match list {
            Ok(list) => t.list = list,
            Err(why) => t.error = why.into(),
        });
    });
}

pub(super) fn teach(state: &mut State, tx: &mut Tx) {
    composer::close_menu(state);
    state.dictation.cancel();
    let t = &mut state.tasks;
    t.reset(Screen::Starting);
    t.start(None, tx);
}

impl Tasks {
    pub fn open(&self) -> bool {
        self.screen != Screen::Chat
    }

    fn reset(&mut self, screen: Screen) {
        self.command(json!({"stop":true}));
        let notifications = std::mem::take(&mut self.notifications);
        *self = Self {
            list: std::mem::take(&mut self.list),
            schedules: std::mem::take(&mut self.schedules),
            notifications,
            id: self.id + 1,
            screen,
            ..Default::default()
        };
    }

    pub fn choose(&mut self, name: &str, tx: &mut Tx) {
        self.reset(Screen::List);
        if let Some(at) = self.list.iter().position(|s| s.current.name == name) {
            self.prepare(at, false, tx);
        } else {
            tx.focus("task-close");
        }
    }

    fn prepare(&mut self, at: usize, editing: bool, tx: &mut Tx) {
        self.reset(if editing { Screen::Review } else { Screen::Ready });
        self.at = Some(at);
        self.run.task = self.list[at].current.clone();
        self.name.replace_text(&self.run.task.name);
        self.fields(editing);
        let first = self.run.task.steps.iter().position(|s| s.ask);
        if editing {
            tx.focus("task-name")
        } else if let Some(i) = first {
            tx.focus(format!("answer-{i}"))
        } else {
            tx.focus("task-run")
        }
    }

    fn fields(&mut self, editing: bool) {
        self.answers = self
            .run
            .task
            .steps
            .iter()
            .map(|step| {
                let mut field = TextEdit::default();
                if editing && step.action == Action::Type && !step.ask {
                    field.replace_text(&step.value);
                }
                field
            })
            .collect();
    }

    fn write(&mut self, at: Option<usize>, change: Change, tx: &mut Tx) {
        if self.writing {
            return;
        }
        self.writing = true;
        self.error.clear();
        let id = self.id;
        let original = at.map(|i| self.list[i].current.clone());
        spawn_local(async move {
            let result = async {
                // Another panel may have run this version or changed unrelated tasks.
                let mut list = stored().await?;
                let at = original
                    .map(|task| {
                        list.iter()
                            .position(|s| s.current == task)
                            .ok_or("This task changed in another panel. Reopen this panel.")
                    })
                    .transpose()?;
                let mut undo = None;
                let mut launch = None;
                let insert = match change {
                    Change::Run(new) => {
                        let i = at.unwrap();
                        let saved = &mut list[i];
                        saved.last_run = Some(saved.current.version);
                        launch = Some((i, new));
                        None
                    }
                    Change::Delete => {
                        undo = Some(list.remove(at.unwrap()));
                        None
                    }
                    Change::Save(task) => {
                        let mut saved = at.map(|i| list.remove(i)).unwrap_or_default();
                        saved.save(task);
                        Some(saved)
                    }
                    Change::Undo(saved) => Some(saved),
                };
                if let Some(saved) = insert {
                    if list.len() >= MAX_TASKS {
                        return Err("You have 100 tasks. Delete one first.");
                    }
                    if list.iter().any(|s| s.current.name == saved.current.name) {
                        return Err("That shortcut is already in use.");
                    }
                    list.insert(0, saved);
                }
                store::keep(&[(KEY, serde_json::to_string(&list).unwrap().into())])
                    .await
                    .map_err(|_| "Could not save your tasks. Check available storage.")?;
                Ok((list, undo, launch))
            }
            .await;
            update(move |t, tx| {
                if id != t.id {
                    return;
                }
                t.writing = false;
                let (list, undo, launch) = match result {
                    Ok(saved) => saved,
                    Err(why) => {
                        t.error = why.into();
                        // The task is still here, and so is its schedule.
                        t.unscheduled.take_if(|s| !s.ended(&t.list));
                        return;
                    }
                };
                t.list = list;
                if let Some((i, new)) = launch {
                    t.at = Some(i);
                    t.start(Some(new), tx);
                } else {
                    let schedule = t.unscheduled.take();
                    t.reset(Screen::List);
                    t.undone = undo;
                    // A deleted task takes its schedule with it; undoing that brings both back.
                    if let Some(s) = schedule {
                        if s.ended(&t.list) {
                            t.order(json!({"op":"delete","name":s.task.name}), |_, _| {});
                            t.unscheduled = Some(s);
                        } else {
                            t.restore_schedule(s);
                        }
                    }
                    tx.focus(if t.undone.is_some() { "task-undo" } else { "task-close" });
                }
            });
        });
        tx.focus("task-close");
    }

    fn save(&mut self, prompts: &prompts::Prompts, tx: &mut Tx) {
        let name = self
            .name
            .text
            .trim()
            .trim_start_matches('/')
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase();
        if name.is_empty() || name.len() > 40 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        {
            self.error = "Name the task with up to 40 letters, numbers or hyphens.".into();
        } else if name == prompts::USAGE
            || prompts.get(&name).is_some()
            || self
                .list
                .iter()
                .enumerate()
                .any(|(i, s)| Some(i) != self.at && s.current.name == name)
        {
            self.error = "That shortcut is already in use.".into();
        } else if self.list.len() >= MAX_TASKS && self.at.is_none() {
            self.error = "You have 100 tasks. Delete one first.".into();
        } else if self.run.task.steps.is_empty() {
            self.error = "Show at least one action before saving.".into();
        } else {
            self.run.task.name = name;
            for (step, field) in self.run.task.steps.iter_mut().zip(&self.answers) {
                if step.action == Action::Type && !step.ask {
                    step.value.clone_from(&field.text);
                }
            }
            return self.write(self.at, Change::Save(self.run.task.clone()), tx);
        }
        tx.focus("task-name");
    }

    fn command(&self, mut cmd: Value) {
        cmd["id"] = self.id.into();
        if cmd["start"] == true {
            cmd["fields"] = PRIVATE_FIELDS.into();
        }
        BRIDGE.with(|bridge| {
            if let Some(send) = bridge.borrow().as_ref() {
                let _ = send.call1(&JsValue::UNDEFINED, &cmd.to_string().into());
            }
        });
    }

    fn launch(&mut self, new: bool, tx: &mut Tx) {
        if self.at.and_then(|i| self.schedule_of(i)).is_some_and(|s| s.running.is_some()) {
            self.error = "This task is already running. Wait until it ends.".into();
            return;
        }
        if let Some(i) = self
            .run
            .task
            .steps
            .iter()
            .enumerate()
            .position(|(i, s)| s.ask && self.answers[i].text.is_empty())
        {
            self.error = "Fill in the missing value.".into();
            tx.focus(format!("answer-{i}"));
            return;
        }
        self.write(self.at, Change::Run(new), tx);
    }

    fn start(&mut self, new: Option<bool>, tx: &mut Tx) {
        let id = self.id;
        self.screen = Screen::Starting;
        tx.focus("task-close");
        let address = self.run.task.url.clone();
        spawn_local(async move {
            let result = async {
                let (tab, url) = if new == Some(true) {
                    (0.0, address.clone())
                } else {
                    gateway::active_tab().await?
                };
                let site = if new.is_some() { &address } else { &url };
                crate::flow::check_access(site, true).await?;
                Ok::<_, FlowError>((tab, url))
            }
            .await;
            update(move |t, _| {
                if id != t.id {
                    return;
                }
                let (tab, url) = match result {
                    Ok(info) => info,
                    Err(e) => return t.end(&e.to_string()),
                };
                if let Some(new) = new {
                    t.screen = Screen::Running;
                    t.command(json!({"start":true,"tab":tab,"task":t.run.task.name,"url":address,"newTab":new,"sites":t.run.task.sites}));
                } else {
                    // An address can contain form answers or credentials in its query or fragment.
                    let kept = url.split(['?', '#']).next().unwrap();
                    t.run.task.shortened = kept != url;
                    t.run.task.url = kept.to_owned();
                    t.command(json!({"start":true,"tab":tab,"watch":true,"urlAtStart":url}));
                }
            });
        });
    }

    fn scan(&mut self) {
        self.screen = Screen::Running;
        self.command(json!({"scan":self.run.look(),"approved":self.approved.is_some()}));
    }

    fn advance(&mut self) {
        self.run.done += 1;
        self.scan();
    }

    fn end(&mut self, why: &str) {
        self.command(json!({"stop":true}));
        self.id += 1;
        self.approved = None;
        self.answers.clear();
        self.error = why.into();
        self.screen = if self.at.is_none() && !self.run.task.url.is_empty() {
            self.fields(true);
            Screen::Review
        } else {
            Screen::Finished
        };
    }

    pub fn close(&mut self, settings: bool, tx: &mut Tx) {
        if self.writing {
            return;
        }
        match self.screen {
            Screen::Teaching => {
                self.end("");
                tx.focus("task-name");
            }
            Screen::Starting
            | Screen::Running
            | Screen::Approval(_)
            | Screen::Missing
            | Screen::Manual
            | Screen::Showing => {
                self.end("You stopped the task.");
            }
            Screen::Plan | Screen::Consent | Screen::Scheduled => self.close_schedule(tx),
            Screen::Review | Screen::Ready | Screen::Finished => {
                self.reset(Screen::List);
                tx.focus("task-close");
            }
            _ => {
                self.reset(Screen::Chat);
                tx.focus(if settings {
                    Destination::Tasks.key()
                } else {
                    "rune-composer-field".into()
                });
            }
        }
    }

    fn event(&mut self, mut e: Value, tx: &mut Tx) {
        if let Some(why) = e["error"].as_str() {
            return self.end(why);
        }
        if e["waiting"] == true {
            if self.screen == Screen::Starting {
                self.screen = Screen::Teaching;
            }
            self.watching.clear();
        } else if let Some(origin) = e["watching"].as_str() {
            if !matches!(self.screen, Screen::Starting | Screen::Teaching | Screen::Showing) {
                return;
            }
            if self.screen != Screen::Showing {
                self.screen = Screen::Teaching;
                if !self.run.task.sites.iter().any(|s| s == origin) {
                    if self.run.task.sites.len() >= MAX_STEPS {
                        return self.end("Too many sites.");
                    }
                    self.run.task.sites.push(origin.into());
                }
            }
            self.watching = origin.into();
        } else if let Ok(mut step) = serde_json::from_value::<Step>(e["step"].take()) {
            if step.origin != self.watching {
                return;
            }
            match self.screen {
                Screen::Teaching => {
                    if let Err(why) = self.run.task.record(step) {
                        self.end(why)
                    }
                }
                Screen::Showing => {
                    if let Some(old) = &self.replacement
                        && (old.action != Action::Type || old.target != step.target || old.action != step.action)
                    {
                        return;
                    }
                    step.ask |= self.run.next().is_some_and(|s| s.ask) && step.action == Action::Type;
                    step.clean();
                    self.replacement = Some(step);
                }
                _ => {}
            }
        } else if self.screen == Screen::Running {
            if e["opened"] == true || e["performed"] == true {
                return self.advance();
            }
            if e["performed"] == false {
                return self.missing(
                    e["reason"].as_str().unwrap_or("The control or its options changed."),
                    tx,
                );
            }
            let Some(site) = e["origin"].as_str().map(str::to_owned) else {
                return self.end("The page is unavailable.");
            };
            let Ok(candidates) = serde_json::from_value::<Vec<Control>>(e["candidates"].take()) else {
                return self.end("The page is unavailable.");
            };
            match self.run.decide(&site, &candidates, self.approved.take().as_ref()) {
                Decision::Perform(index) => {
                    let step = self.run.next().unwrap();
                    let value = if step.ask {
                        &self.answers[self.run.done - 1].text
                    } else {
                        &step.value
                    };
                    self.command(json!({"apply":{"index":index,"value":value}}));
                }
                Decision::Ask(control) => {
                    self.screen = Screen::Approval(control);
                    tx.focus("task-close");
                }
                Decision::Manual => {
                    self.screen = Screen::Manual;
                    tx.focus("task-close");
                }
                Decision::Correct(why) => self.missing(why, tx),
                Decision::Stop(why) => self.end(why),
                Decision::Done => self.end(""),
            }
        }
    }

    fn missing(&mut self, why: &str, tx: &mut Tx) {
        self.approved = None;
        self.screen = Screen::Missing;
        self.error = format!("Step {}. {why}", self.run.done + 1);
        tx.focus("task-show");
    }
}

#[derive(Clone, Copy)]
struct View<'a> {
    p: &'a Palette,
    font: Typography,
}

impl View<'_> {
    fn text(self, value: impl Into<String>) -> El {
        self.font
            .text(value)
            .font(self.font.font(15.0, 400.0))
            .wrap()
            .min_w(0.0)
            .shrink()
    }

    fn button(self, id: impl Into<String>, title: &str, action: impl Fn(&mut State, &mut Tx) + 'static) -> El {
        self.styled(id, title, false, action)
    }

    /// The one filled button a screen may have.
    fn primary(self, id: &str, title: &str, action: impl Fn(&mut State, &mut Tx) + 'static) -> El {
        self.styled(id, title, true, action)
    }

    fn styled(
        self,
        id: impl Into<String>,
        title: &str,
        primary: bool,
        action: impl Fn(&mut State, &mut Tx) + 'static,
    ) -> El {
        let p = self.p;
        let label = self.font.legend(title).font(self.font.font(14.0, 500.0));
        let label = match title {
            _ if primary => label.color(p.page),
            "Delete" => label.color(p.ink_2),
            _ => label,
        };
        let el = row()
            .min_h(44.0)
            .min_w(44.0)
            .px(if primary { 16.0 } else { 6.0 })
            .center()
            .radius(6.0)
            .key(id)
            .label(title)
            .child(label);
        let el = if primary {
            el.fill(p.ink).press(p.press_solid)
        } else {
            el.hover(p.hover).press(p.press)
        };
        metldr_ui::button::button(el, Default::default(), move |state: &mut State, tx| {
            if !state.tasks.writing {
                state.sound(crate::interaction_audio::Cue::Press);
                action(state, tx);
            }
        })
    }

    fn field(
        self,
        id: impl Into<String>,
        label: &str,
        edit: &TextEdit,
        access: impl Fn(&mut State) -> &mut TextEdit + 'static,
    ) -> El {
        let p = self.p;
        let input = ::rune::el::text_input(edit, self.font.input())
            .key(id)
            .single_line()
            .w_full()
            .min_h(44.0)
            .padding(10.0)
            .fill(p.field)
            .border(1.0, p.line_strong)
            .radius(6.0)
            .color(p.ink)
            .caret(p.ink, p.selection)
            .theme_caret(p)
            .on_edit(access)
            .on_input_change(|s: &mut State, _| s.tasks.error.clear());
        metldr_ui::field::field(self.text(label), input, label, Default::default(), |line| {
            self.text(line)
        })
    }

    fn list(self, tasks: &Tasks) -> El {
        let mut out = col().w_full().gap(8.0);
        let undone = match (&tasks.undone, &tasks.unscheduled) {
            (Some(item), _) => Some(format!("Deleted /{}.", item.current.name)),
            (None, Some(s)) => Some(format!("Deleted the schedule for /{}.", s.task.name)),
            _ => None,
        };
        if let Some(what) = undone {
            let undo = self.button("task-undo", "Undo", |s, tx| {
                let t = &mut s.tasks;
                if let Some(item) = t.undone.clone() {
                    t.write(None, Change::Undo(item), tx);
                } else if let Some(s) = t.unscheduled.clone() {
                    t.restore_schedule(s);
                }
            });
            out = out.child(
                row()
                    .w_full()
                    .items_center()
                    .child(self.text(what).role("status").grow(1.0))
                    .child(undo),
            );
        }
        if tasks.list.is_empty() {
            out = out.child(self.text("Teach a task once, then run it here.").color(self.p.ink_2));
        }
        for (i, item) in tasks.list.iter().enumerate() {
            let task = &item.current;
            let name = &task.name;
            let mut version = format!("Version {}", task.version);
            if let Some(last) = item.last_run {
                version.push_str(&format!(". Last run used version {last}."));
            }
            let title = col()
                .grow(1.0)
                .min_w(0.0)
                .shrink()
                .gap(3.0)
                .child(self.text(format!("/{name}")))
                .child(self.font.text(version).color(self.p.ink_2).wrap());
            let run = self
                .button(format!("task-pick-{i}"), "Run", move |s, tx| {
                    s.tasks.prepare(i, false, tx)
                })
                .label(format!("Run {name}"));
            let edit = self
                .button(format!("task-edit-{i}"), "Edit", move |s, tx| {
                    s.tasks.prepare(i, true, tx)
                })
                .label(format!("Edit {name}"));
            let delete = self
                .button(format!("task-delete-{i}"), "Delete", move |s, tx| {
                    let t = &mut s.tasks;
                    t.unscheduled = t.schedule_of(i).cloned();
                    t.write(Some(i), Change::Delete, tx);
                })
                .label(format!("Delete {name}"));
            let line = row()
                .w_full()
                .gap(4.0)
                .min_h(60.0)
                .items_center()
                .child(title)
                .child(run)
                .child(edit)
                .child(delete);
            out = out.child(col().w_full().child(line).child(self.schedule_row(tasks, i)));
        }
        out.child(row().child(self.button("task-new", "Teach a task", teach)))
            .child(self.notification_control(tasks))
    }

    fn switch(self, i: usize, title: &str, label: String, on: bool, set: impl Fn(&mut Tasks, bool) + 'static) -> El {
        let row = row()
            .w_full()
            .min_h(44.0)
            .items_center()
            .gap(8.0)
            .key(format!("toggle-{i}"))
            .label(label)
            .hover(self.p.hover)
            .press(self.p.press)
            .child(self.text(title).color(self.p.ink_2).grow(1.0))
            .child(self.font.legend(if on { "On" } else { "Off" }).color(self.p.ink_2));
        metldr_ui::choice::switch(row, false, on, move |s: &mut State, on, _| set(&mut s.tasks, on))
    }

    fn steps(self, t: &Tasks) -> El {
        let review = t.screen == Screen::Review;
        let task = &t.run.task;
        let mut list = col().w_full().gap(6.0).role("list");
        let steps = task.steps.iter().map(|step| {
            if review && step.action == Action::Type && !step.ask && (t.at.is_some() || step.value.is_empty()) {
                format!("Type in {}", step.target.label)
            } else {
                step.words()
            }
        });
        for (i, words) in std::iter::once(format!("Open {}", task.url)).chain(steps).enumerate() {
            let done = i < t.run.done;
            let mark = if done { "✓".to_owned() } else { format!("{}.", i + 1) };
            let mut line = row()
                .w_full()
                .gap(8.0)
                .items_center()
                .min_h(36.0)
                .child(self.font.text(mark).color(self.p.ink_2).min_w(22.0))
                .child(self.text(words).grow(1.0));
            let mut item = col().w_full().role("listitem");
            if review && i > 0 {
                let index = i - 1;
                let step = &task.steps[index];
                let delete = self
                    .button(format!("remove-{i}"), "Delete", move |s, tx| {
                        s.tasks.run.task.steps.remove(index);
                        if !s.tasks.answers.is_empty() {
                            s.tasks.answers.remove(index);
                        }
                        tx.focus("task-name");
                    })
                    .label(format!("Delete step {}", i + 1));
                line = line.child(delete);
                if step.action == Action::Type || step.can_skip(&step.target) {
                    let is_type = step.action == Action::Type;
                    let (on, title) = if is_type {
                        (step.ask, "Ask each time")
                    } else {
                        (
                            step.skip,
                            if step.search() {
                                "Search without asking"
                            } else {
                                "Run without asking"
                            },
                        )
                    };
                    let label = format!("{title} for step {}", i + 1);
                    let switch = self.switch(i, title, label, on, move |t, on| {
                        let step = &mut t.run.task.steps[index];
                        if is_type { step.ask = on } else { step.skip = on }
                    });
                    let mut options = col().w_full().pl(30.0).child(switch);
                    if is_type && !on && (t.at.is_some() || step.value.is_empty()) {
                        options = options.child(self.field(
                            format!("value-{index}"),
                            "Saved value",
                            &t.answers[index],
                            move |s| &mut s.tasks.answers[index],
                        ));
                    }
                    line = col().w_full().child(line).child(options);
                }
            }
            if let Some(on) = i.checked_sub(1).and_then(|step| t.allowed(step)) {
                let step = &task.steps[i - 1];
                let title = format!("Allow “{}” each time", step.effect(&step.target));
                let label = format!("{title} for step {}", i + 1);
                let switch = self.switch(i, &title, label, on, move |t, on| t.set_allowed(i - 1, on));
                line = col().w_full().child(line).child(col().w_full().pl(30.0).child(switch));
            }
            item = item.child(line);
            list = list.child(item);
        }
        list
    }
}

pub(super) fn view(state: &State) -> El {
    use Screen::*;
    let t = &state.tasks;
    let p = state.preferences.palette();
    let font = state.preferences.typography();
    let v = View { p, font };
    let task = &t.run.task;
    let (title, close) = match t.screen {
        List => (LIST, "Close"),
        Starting if t.at.is_some() => ("Running task", "Stop"),
        Starting | Teaching => ("Teaching a task", "Stop"),
        Review => (if t.at.is_some() { "Edit task" } else { "Review task" }, "Discard"),
        Ready => ("Run task", "Cancel"),
        Plan => ("Schedule", "Cancel"),
        Consent => ("Allow this schedule", "Back"),
        Scheduled => ("Schedule", "Done"),
        Finished => (
            if t.error.is_empty() {
                "Task complete"
            } else {
                "Task stopped"
            },
            "Done",
        ),
        _ => ("Running task", "Stop"),
    };
    let head = row()
        .w_full()
        .min_h(68.0)
        .items_center()
        .justify_between()
        .child(font.text(title).font(font.font(21.0, 600.0)).role("heading").level(1))
        .child(v.button("task-close", close, |s, tx| s.tasks.close(s.settings_open, tx)));
    let mut body = col().w_full().gap(12.0).pb(24.0);
    let mut foot = col().w_full().gap(8.0).pb(16.0);
    if t.at.is_some() && t.screen != Review {
        body = body.child(
            v.text(format!("/{}   Version {}", task.name, task.version))
                .color(p.ink_2),
        );
    }
    match &t.screen {
        Plan => body = body.child(v.plan(t)),
        Consent => body = body.child(v.terms(t)),
        Scheduled => body = body.child(v.scheduled(t)),
        List => body = body.child(v.list(t)),
        Starting => body = body.child(v.text("Checking site access…").role("status")),
        Teaching if t.watching.is_empty() => body = body.child(v.text("Waiting for the page…").role("status")),
        Teaching => {
            body = body.child(
                v.text(format!("Recording only this tab on {}", t.watching))
                    .role("status"),
            )
        }
        Review => {
            body = body.child(v.field("task-name", "Task name", &t.name, |s| &mut s.tasks.name));
            foot = foot.child(
                row()
                    .w_full()
                    .justify_end()
                    .child(v.primary("task-save", "Save", |s, tx| s.tasks.save(&s.page_tools.prompts, tx))),
            );
        }
        Ready => {
            for (i, step) in task.steps.iter().enumerate().filter(|(_, s)| s.ask) {
                body = body.child(
                    v.field(format!("answer-{i}"), &step.target.label, &t.answers[i], move |s| {
                        &mut s.tasks.answers[i]
                    }),
                );
            }
            foot = foot.child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(v.button("task-new-tab", "Run in new tab", |s, tx| s.tasks.launch(true, tx)))
                    .child(
                        v.primary("task-run", "Run", |s, tx| s.tasks.launch(false, tx))
                            .label("Run in this tab"),
                    ),
            );
        }
        Approval(control) => {
            let step = t.run.next().unwrap();
            let name = step.effect(control);
            foot = foot
                .child(
                    v.text(format!("Step {}. Allow “{name}” on {}?", t.run.done + 1, step.origin))
                        .role("alert"),
                )
                .child(row().child(v.primary("task-approve", "Approve", |s, _| {
                    if let Approval(c) = &s.tasks.screen {
                        s.tasks.approved = Some(c.clone());
                        s.tasks.scan();
                    }
                })));
        }
        Manual => {
            foot = foot
                .child(
                    v.text(format!("Fill in {} on the page.", t.run.next().unwrap().target.label))
                        .role("status"),
                )
                .child(row().child(v.primary("task-continue", "Continue", |s, _| s.tasks.advance())));
        }
        Missing => {
            foot = foot.child(row().child(v.primary("task-show", "Show me again", |s, _| {
                let t = &mut s.tasks;
                t.error.clear();
                t.watching.clear();
                t.screen = Showing;
                t.command(json!({"watch":true}));
            })));
        }
        Showing if t.watching.is_empty() => foot = foot.child(v.text("Waiting for the page…").role("status")),
        Showing => {
            foot = foot.child(
                v.text(format!(
                    "Recording step {} in this tab. Show the action once.",
                    t.run.done + 1
                ))
                .role("status"),
            );
            if let Some(step) = &t.replacement {
                foot =
                    foot.child(v.text(step.words()))
                        .child(row().child(v.primary("task-next", "Continue", |s, _| {
                            let t = &mut s.tasks;
                            if let Some(step) = t.replacement.take() {
                                t.run.task.steps[t.run.done - 1] = step;
                                t.run.corrected = true;
                                t.advance();
                            }
                        })));
            }
        }
        Running => {
            foot = foot.child(
                v.text(format!("Completed {} of {} steps", t.run.done, task.steps.len() + 1))
                    .role("status"),
            )
        }
        Finished if t.run.corrected => {
            foot = foot.child(row().child(v.button("task-keep", "Review correction", |s, tx| {
                s.tasks.screen = Review;
                s.tasks.fields(true);
                s.tasks.run.done = 0;
                s.tasks.error.clear();
                tx.focus("task-name");
            })));
        }
        _ => {}
    }
    if !task.url.is_empty() && !matches!(t.screen, Plan | Scheduled) {
        body = body.child(v.steps(t));
    }
    if matches!(t.screen, Plan | Consent | Scheduled) {
        let action = row().w_full().justify_end().children(v.schedule_action(t));
        if t.screen == Scheduled {
            foot = foot.child(action);
        } else {
            // Keep Review and Allow below the last field, even when an error appears.
            body = body.child(action);
        }
    }
    if !t.error.is_empty() {
        foot = foot.child(v.text(&t.error).color(p.red).role("alert"));
    }
    if t.writing {
        foot = foot.child(v.text("Saving…").role("status"));
    }
    let scroll = metldr_ui::scroll_area::viewport(
        col().w_full().grow(1.0).min_h(0.0).child(body),
        title,
        t.screen == Teaching,
    );
    col().w_full().h_full().items_center().fill(p.page).material(p).child(
        col()
            .w_full()
            .max_w(612.0)
            .px(16.0)
            .h_full()
            .child(head)
            .child(scroll)
            .child(foot),
    )
}
