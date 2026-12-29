//! A short-lived BigQuery connection for one reviewed query in the current chat.
use super::*;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};

enum Stage {
    Edit,
    Estimating,
    Review { sql: String, estimate: String, shown: cards::Shown },
    Running,
    Results { columns: Vec<String>, rows: Vec<Vec<String>>, truncated: bool },
}

pub(super) struct Panel {
    chat: pins::Chat,
    source: TextEdit,
    fields: TextEdit,
    count: bool,
    limit: TextEdit,
    token: TextEdit,
    stage: Stage,
    error: String,
    link: Option<Link>,
}

struct Link {
    port: JsValue,
    _alive: Arc<()>,
}

impl Drop for Link {
    fn drop(&mut self) {
        // Disconnect also invalidates any unspent estimate in the worker.
        let _ = crate::call(&self.port, "disconnect", &[]);
    }
}

impl Link {
    fn open() -> Result<Self, JsValue> {
        let alive = Arc::new(());
        let watch = Arc::downgrade(&alive);
        let message = Closure::<dyn FnMut(JsValue)>::new(move |data| {
            receive(watch.clone(), gateway::json_of(&data));
        });
        let watch = Arc::downgrade(&alive);
        let closed = Closure::<dyn FnMut()>::new(move || receive(watch.clone(), None));
        let port = gateway::connect(&[message.into_js_value(), closed.into_js_value()])?;
        Ok(Self { port, _alive: alive })
    }

    fn send(&self, message: Value) -> Result<(), JsValue> {
        let data = crate::flow::json_value(&message).map_err(|_| JsValue::NULL)?;
        crate::call(&self.port, "postMessage", &[data]).map(|_| ())
    }
}

pub(super) fn open(s: &mut State, tx: &mut Tx) {
    let Some(chat) = pins::Chat::open(s) else { return };
    s.query = Some(Box::new(Panel {
        chat, source: TextEdit::default(), fields: TextEdit::default(), count: false,
        limit: TextEdit::default(), token: TextEdit::default().secure(), stage: Stage::Edit,
        link: None, error: String::new(),
    }));
    tx.focus("bq-source");
}

pub(super) fn close(s: &mut State, tx: &mut Tx) {
    s.query = None;
    tx.focus("rune-source-trigger");
}

fn receive(watch: Weak<()>, reply: Option<Value>) {
    HOST.with(|host| {
        if let Some(host) = host.borrow().as_ref() {
            host.update(move |s, tx| {
                if watch.upgrade().is_none() { return; }
                let Some(panel) = s.query.as_deref_mut() else { return };
                if let Err(error) = panel.receive(reply, tx) { panel.reset(&error, tx); }
            });
        }
    });
}

const INTERRUPTED: &str = "Connection closed. Enter a new token and estimate again.";

impl Panel {
    pub(super) fn current(&self, state: &State) -> bool {
        self.chat.current(state) && pins::available(state)
    }

    fn reset(&mut self, message: &str, tx: &mut Tx) {
        self.link = None;
        self.stage = Stage::Edit;
        self.token.clear();
        self.error = message.into();
        tx.focus("bq-token");
    }

    fn receive(&mut self, reply: Option<Value>, tx: &mut Tx) -> Result<(), String> {
        let reply = reply.ok_or(INTERRUPTED)?;
        let preview = matches!(self.stage, Stage::Estimating);
        let expected = if preview { 1 } else { 2 };
        if reply["id"] != expected { return Ok(()); }
        if reply["ok"] != true {
            return Err(reply["error"].as_str().unwrap_or(INTERRUPTED).into());
        }
        if reply["source"] != self.source.text.trim() { return Err(INTERRUPTED.into()); }
        if preview {
            self.stage = Stage::Review {
                sql: reply["sql"].as_str().ok_or(INTERRUPTED)?.into(),
                estimate: reply["estimatedBytes"].as_str().ok_or(INTERRUPTED)?.into(),
                shown: cards::Shown::default(),
            };
            tx.focus("bq-cancel");
        } else {
            let data: metldr_core::gateway::bigquery::Results =
                serde_json::from_value(reply).map_err(|_| INTERRUPTED)?;
            self.link = None;
            let rows = data.rows.into_iter().map(|row| row.into_iter()
                .map(|v| match v {
                    None => "NULL".into(),
                    Some(text) if text == "NULL" || text.is_empty() || text.starts_with('"') => json!(text).to_string(),
                    Some(text) => text,
                }).collect()).collect();
            self.stage = Stage::Results { columns: data.columns, rows, truncated: data.truncated };
            tx.focus("bq-new");
        }
        Ok(())
    }

    fn estimate(s: &mut State, tx: &mut Tx) {
        let Some(panel) = s.query.as_deref_mut() else { return };
        if !matches!(panel.stage, Stage::Edit) { return; }
        let fields = panel.fields.text.trim();
        let select = if !panel.count {
            json!({"fields": fields.split(',').map(str::trim).collect::<Vec<_>>()})
        } else if fields.is_empty() {
            json!("count")
        } else {
            json!({"groupCount":fields})
        };
        let token = std::mem::take(&mut panel.token.text);
        panel.token.clear();
        let Ok(link) = Link::open() else { return panel.reset(INTERRUPTED, tx) };
        let request = json!({"id":1, "op":"bqpreview","source":panel.source.text.trim(),
            "maximumBytesBilled":panel.limit.text.trim(),"select":select,"token":token.trim()});
        if link.send(request).is_err() { return panel.reset(INTERRUPTED, tx); }
        panel.link = Some(link);
        panel.error.clear();
        panel.stage = Stage::Estimating;
        tx.focus("bq-cancel");
    }

    fn run(s: &mut State, tx: &mut Tx) {
        let Some(panel) = s.query.as_deref_mut() else { return };
        let Stage::Review { shown, .. } = &panel.stage else { return };
        if !shown.press(cards::now_ms()) { return; }
        let Some(link) = &panel.link else { return panel.reset(INTERRUPTED, tx) };
        if link.send(json!({"id":2,"op":"bqrun","preview":1})).is_err() {
            return panel.reset(INTERRUPTED, tx);
        }
        panel.stage = Stage::Running;
        tx.focus("bq-cancel");
    }

    fn form(&self, s: &State) -> El {
        let p = s.preferences.palette();
        let t = s.preferences.typography();
        let field = |key: &'static str, label: &str, hint: &str, edit: &TextEdit, get: fn(&mut Panel) -> &mut TextEdit| {
            let input = rows::input(s, key, edit, d::TARGET, move |s| get(s.query.as_deref_mut().unwrap()))
                .placeholder(hint, p.ink_2);
            let input = if edit.is_secure() { input.secure() } else { input };
            rows::field(s, label, input, d::TARGET, None, None)
        };
        let ready = !self.source.text.trim().is_empty() && !self.limit.text.trim().is_empty()
            && (self.count || !self.fields.text.trim().is_empty()) && !self.token.text.trim().is_empty();
        let fields = if self.count { ("Group by", "Optional column") } else { ("Columns", "city, country") };
        col().w_full().gap(d::INSET)
            .child(field("bq-source", "Table", "project.dataset.table", &self.source, |q| &mut q.source))
            .child(rows::switch(s, "bq-count", "Count rows", self.count, true, |s, on, _| {
                if let Some(q) = &mut s.query { q.count = on; }
            }))
            .child(field("bq-fields", fields.0, fields.1, &self.fields, |q| &mut q.fields))
            .child(field("bq-limit", "Byte limit", "Maximum bytes billed", &self.limit, |q| &mut q.limit))
            .child(field("bq-token", "Access token", "Read-only OAuth token", &self.token, |q| &mut q.token))
            .child(cards::note(p, t, "Estimate sends the query and token to bigquery.googleapis.com. The token stays in memory for this query only."))
            .children((!self.error.is_empty()).then(|| rows::status(s, &self.error, true)))
            .child(rows::action(s, "bq-estimate", "Estimate", true, ready, Cue::Press, Self::estimate))
    }

    pub(super) fn view(&self, s: &State) -> El {
        let p = s.preferences.palette();
        let t = s.preferences.typography();
        let reset = |s: &mut State, tx: &mut Tx| {
            if let Some(q) = &mut s.query {
                let message = if matches!(q.stage, Stage::Running) {
                    "Stopped waiting. BigQuery may still finish and bill this query."
                } else { "" };
                q.reset(message, tx);
            }
        };
        let cancel = || rows::action(s, "bq-cancel", "Cancel", false, true, Cue::Release, reset);
        let stack = || col().w_full().gap(d::INSET);
        let body = match &self.stage {
            Stage::Edit => self.form(s),
            Stage::Estimating | Stage::Running => {
                let status = if matches!(self.stage, Stage::Running) { "Running query…" } else { "Estimating bytes…" };
                stack().child(rows::status(s, status, false)).child(cancel())
            }
            Stage::Review { sql, estimate, shown } => {
                shown.draw("query".into(), cards::now_ms());
                stack()
                    .child(cards::title(t, "Review query"))
                    .child(pins::plain(s, sql, true))
                    .child(cards::facts(p, [
                        cards::fact(p, t, "Send to", "bigquery.googleapis.com"),
                        cards::fact(p, t, "Estimate", format!("{estimate} bytes")),
                        cards::fact(p, t, "Billing limit", format!("{} bytes", self.limit.text.trim())),
                    ]))
                    .child(cards::note(p, t, "Google may bill the project up to your limit. The estimate expires in five minutes. Results stay out of chat."))
                    .child(rows::actions(cancel(), rows::action(s, "bq-run", "Run query", true, true, Cue::Press, Self::run)))
            }
            Stage::Results { columns, rows, truncated } => {
                let appearance = s.preferences.snapshot()
                    .map(|look| (look.theme_key(), look.size_key(), look.key_color().key()));
                let count = if *truncated { format!("Showing {} rows · More available", rows.len()) }
                    else if rows.len() == 1 { "1 row".into() } else { format!("{} rows", rows.len()) };
                stack()
                    .child(cards::title(t, self.source.text.trim()))
                    .child(rows::status(s, count, false))
                    .child(::rune::memo("bq-results", (columns, rows, appearance), || {
                        markdown::table("BigQuery results", columns, rows, t, p, None)
                    }))
                    .child(rows::action(s, "bq-new", "New query", false, true, Cue::Press, reset))
            }
        };
        // Never slide an approval button through the previous form's controls.
        screen(s, "BigQuery", "bq", body, close).instant_changes()
    }
}
