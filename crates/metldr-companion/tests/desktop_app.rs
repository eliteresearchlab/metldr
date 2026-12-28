//! A connected desktop app from its first call to its last, against the real companion in a
//! throwaway home folder. The test plays the extension on one side and the app on the other.
#![cfg(unix)]

use metldr_history_pages::WIRE_VERSION;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PAGE: &str = "https://shop.example/tea";
const WAIT: Duration = Duration::from_secs(20);

fn spawn(program: &Path, home: &Path, args: &[String]) -> Child {
    Command::new(program)
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin")
        .env("METLDR_TEST_TOOL_DEADLINE_MS", "2000")
        .env("METLDR_TEST_DETECT_APPS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

fn send(to: &Mutex<ChildStdin>, message: Value) {
    let body = message.to_string();
    let mut to = to.lock().unwrap();
    to.write_all(&(body.len() as u32).to_ne_bytes()).unwrap();
    to.write_all(body.as_bytes()).unwrap();
    to.flush().unwrap();
}

/// What a browser with one open page answers; `None` for a step that changes the page.
fn page(operation: &Value) -> Option<Value> {
    Some(match operation["op"].as_str()? {
        "attach" => json!({"grant_revision":1,"targetInfo":{"targetId":"tab","type":"page","url":operation["url"]}}),
        "command" if operation["method"] == "Page.getFrameTree" => {
            json!({"frameTree":{"frame":{"id":"root","loaderId":"load","url":PAGE}}})
        }
        "command" | "detach" => json!({}),
        _ => return None,
    })
}

struct Panel {
    child: Child,
    to: Arc<Mutex<ChildStdin>>,
    replies: mpsc::Receiver<Value>,
    /// Every page operation the companion asked the browser for.
    asked: Arc<Mutex<Vec<String>>>,
    next: u32,
}

impl Panel {
    fn open(companion: &Path, home: &Path) -> Self {
        let mut child = spawn(companion, home, &[format!("chrome-extension://{ID}/")]);
        let to = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let mut from = child.stdout.take().unwrap();
        let (tx, replies) = mpsc::channel();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (browser, seen) = (to.clone(), asked.clone());
        std::thread::spawn(move || {
            while let Some(message) = read(&mut from) {
                if message["kind"] == "browser_rpc" {
                    answer(&browser, &seen, &message);
                } else if tx.send(message).is_err() {
                    return;
                }
            }
        });
        assert_eq!(replies.recv_timeout(WAIT).unwrap()["kind"], "profile_required");
        send(&to, json!({"v":WIRE_VERSION,"kind":"profile","key":"ab".repeat(32)}));
        Self { child, to, replies, asked, next: 0 }
    }

    /// Sends one command and returns the companion's answer to it.
    fn reply(&mut self, command: Value) -> Value {
        self.next += 1;
        let request = format!("request-{}", self.next);
        send(&self.to, json!({"v":WIRE_VERSION,"request":request,"command":command}));
        let end = Instant::now() + WAIT;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let reply = self.replies.recv_timeout(left).expect("the companion answers");
            if reply["request"] == request {
                return reply;
            }
        }
    }

    fn command(&mut self, command: Value) -> Value {
        let reply = self.reply(command);
        assert_ne!(reply["kind"], "error", "{reply}");
        reply
    }

    fn view(&mut self) -> Value {
        self.command(json!({"op":"view"}))["view"].take()
    }

    /// Cursor's row under Desktop apps.
    fn row(&mut self) -> Value {
        let mut view = self.view();
        let rows = view["agent_settings"]["apps"].as_array_mut().expect("rows of desktop apps");
        rows.iter_mut().find(|row| row["app"] == "cursor").expect("Cursor is found").take()
    }

    /// Waits until no run of this chat goes on.
    fn settle(&mut self) {
        let live = |run: &Value| ["running", "stop_requested"].iter().any(|status| run["status"] == *status);
        let end = Instant::now() + WAIT;
        while self.view()["runs"].as_array().unwrap().iter().any(live) {
            assert!(Instant::now() < end, "the run ends");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn app(&mut self, op: &str) {
        self.command(json!({"op":op,"app":"cursor"}));
    }

    fn chat(&mut self, action: Value) -> Value {
        let scope = self.view()["selection"].take();
        self.command(json!({"op":"conversation","scope":scope,"action":action}))
    }
}

fn read(from: &mut ChildStdout) -> Option<Value> {
    let mut size = [0; 4];
    from.read_exact(&mut size).ok()?;
    let mut body = vec![0; u32::from_ne_bytes(size) as usize];
    from.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn answer(browser: &Mutex<ChildStdin>, seen: &Mutex<Vec<String>>, message: &Value) {
    let (run, operation) = (&message["run"], &message["operation"]);
    let name = operation["method"].as_str().or(operation["op"].as_str()).unwrap();
    seen.lock().unwrap().push(name.to_owned());
    let command = |command: Value| {
        send(browser, json!({"v":WIRE_VERSION,"request":format!("browser-{}", message["call"]),"command":command}));
    };
    let event = |method: &str, params: Value| {
        command(json!({"op":"browser_event","run":run,"tab":7,"session":null,"method":method,"params":params}));
    };
    if name == "Runtime.enable" {
        event("Runtime.executionContextCreated", json!({"context":{"id":1,"uniqueId":"world",
            "name":"metldr-browser-automation","auxData":{"frameId":"root","isDefault":false}}}));
        event("Network.requestWillBeSent", json!({"requestId":"1","loaderId":"load","type":"Image",
            "request":{"method":"GET","url":"https://shop.example/marigold.png"}}));
    }
    let result = match page(operation) {
        Some(value) => json!({"status":"ok","value":value}),
        None => json!({"status":"error","message":"the page stays as it is"}),
    };
    command(json!({"op":"browser_reply","call":message["call"],"run":run,"result":result}));
}

/// The app: it starts what its own settings name and speaks MCP over the pipes.
struct App {
    child: Child,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
    next: u32,
}

impl App {
    fn start(settings: &Path, home: &Path) -> Self {
        let text = fs::read_to_string(settings).unwrap();
        let line = text.lines().find(|line| line.contains("\"metldr\"")).expect("metldr's entry");
        let entry = &line[line.find(':').unwrap() + 1..=line.rfind('}').unwrap()];
        let entry: Value = serde_json::from_str(entry).unwrap();
        let args: Vec<String> = serde_json::from_value(entry["args"].clone()).unwrap();
        let mut child = spawn(Path::new(entry["command"].as_str().unwrap()), home, &args);
        let to = child.stdin.take();
        let from = BufReader::new(child.stdout.take().unwrap());
        Self { child, to, from, next: 0 }
    }

    fn ask(&mut self, method: &str, params: Value) -> u32 {
        self.next += 1;
        let message = json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params});
        writeln!(self.to.as_mut().unwrap(), "{message}").unwrap();
        self.next
    }

    /// The answer to the last request.
    fn answer(&mut self) -> Value {
        loop {
            let mut line = String::new();
            assert_ne!(self.from.read_line(&mut line).unwrap(), 0, "the bridge stays");
            let answer: Value = serde_json::from_str(&line).unwrap();
            if answer["id"] == self.next {
                return answer;
            }
        }
    }

    /// Whether a tool call failed, and what it said.
    fn told(&mut self) -> (bool, String) {
        let answer = self.answer();
        let text = answer["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}"));
        (answer["result"]["isError"] == true, text.to_owned())
    }

    /// Gives up on a request, as an app does at its own time limit.
    fn give_up(&mut self, request: u32) {
        let gone = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":request}});
        writeln!(self.to.as_mut().unwrap(), "{gone}").unwrap();
    }

    fn call(&mut self, tool: &str, arguments: Value) -> (bool, String) {
        self.ask("tools/call", json!({"name":tool,"arguments":arguments}));
        self.told()
    }

    fn refused(&mut self, reason: &str) {
        let (failed, text) = self.call("network_requests", json!({}));
        assert!(failed && text.contains(reason), "{text}");
    }
}

#[test]
fn an_app_reaches_only_a_lent_tab_and_leaves_no_trace() {
    let home = std::env::temp_dir().join(format!("metldr-app-{}", std::process::id()));
    fs::create_dir_all(home.join(".config/google-chrome")).unwrap();
    fs::create_dir_all(home.join(".cursor")).unwrap();
    let settings = home.join(".cursor/mcp.json");
    let first = "{\n\t// mine\n\t\"mcpServers\": {\n\t\t\"zeta\": { \"command\": \"zeta\" },\n\t},\n\t\"other\": [1, 2,],\n}";
    fs::write(&settings, first).unwrap();
    let mut install = spawn(Path::new(env!("CARGO_BIN_EXE_metldr-companion")), &home, &["install".into(), ID.into()]);
    assert!(install.wait().unwrap().success());
    let installed = home.join(".local/share/metldr/bin/metldr-companion");
    let private = home.join(".local/share/metldr/state/apps");

    let mut panel = Panel::open(&installed, &home);
    assert_eq!(panel.row()["state"], "off");
    assert!(!private.exists(), "nothing is made before the reader connects an app");
    panel.app("app_connect");
    assert_eq!(panel.row()["state"], "connected");

    let mut app = App::start(&settings, &home);
    app.ask("initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"app","version":"1"}}));
    assert_eq!(app.answer()["result"]["protocolVersion"], "2025-11-25");
    app.ask("tools/list", json!({}));
    let advertised = app.answer();
    let tools = advertised["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), metldr_browser_tools::tools::TOOLS.len());

    app.refused("has not allowed");
    assert_eq!(panel.row()["asking"], true, "the first use asks the reader");
    let connected = fs::read(&settings).unwrap();
    fs::write(&settings, "").unwrap();
    panel.app("app_allow");
    let row = panel.row();
    assert_eq!(row["asking"], true);
    assert_eq!(row["notice"], "Its settings could not be read. Try again.");
    fs::write(&settings, connected).unwrap();
    panel.app("app_allow");
    assert!(panel.row()["notice"].is_null());
    assert_eq!(panel.row()["state"], "allowed");
    app.refused("No tab is lent");
    let captured = panel.chat(json!({"op":"capture","expected_source":null,
        "page":{"tab":7,"document":"document","url":PAGE,"title":"Tea shop","text":"Tea from the hills."}}));
    assert!(panel.asked.lock().unwrap().is_empty(), "the browser heard of none of this");

    let lend = json!({"op":"app_lend","app":"cursor","source":captured["view"]["source"]["id"]});
    let run = panel.chat(lend.clone())["run"].take();
    let (failed, text) = app.call("network_requests", json!({}));
    assert!(!failed && text.contains("marigold"), "{text}");
    let step = json!({"url":"https://shop.example/order"});
    let (failed, text) = app.call("navigate_page", step.clone());
    assert!(failed && text.contains("propose_task_plan"), "{text}");
    let plan = json!({"goal":"Order tea","intended_effects":["Open the order page"],"scope":"This shop"});
    assert!(!app.call("propose_task_plan", plan.clone()).0);
    let group = json!({"name":"run_steps","arguments":{"steps":[
        {"name":"status","arguments":{}},
        {"name":"navigate_page","arguments":step},
        {"name":"navigate_page","arguments":step}
    ]}});
    let waiting = app.ask("tools/call", group.clone());
    std::thread::sleep(Duration::from_millis(500));
    let (failed, text) = app.call("network_requests", json!({}));
    assert!(failed && text.contains("did not start"), "a call behind the waiting step ends only itself: {text}");
    app.give_up(waiting);
    let (failed, text) = app.call("network_requests", json!({}));
    assert!(!failed && text.contains("marigold"), "a step the app gave up on ends only itself: {text}");
    app.ask("tools/call", group);
    std::thread::sleep(Duration::from_millis(500));
    let view = panel.view();
    assert_eq!((&view["task_plan"]["proposer"], &view["task_plan"]["run"]), (&json!("Cursor"), &run));
    assert_eq!(view["runs"][0]["route"], json!({"kind":"app","app":"cursor","label":"Cursor"}));
    panel.command(json!({"op":"stop_run","run":run}));
    let (failed, text) = app.told();
    assert!(failed && text.contains("no longer lent"), "{text}");
    panel.settle();
    app.refused("No tab is lent");
    let asked = panel.asked.lock().unwrap().clone();
    assert_eq!(asked.last().map(String::as_str), Some("detach"));
    assert!(!asked.iter().any(|name| name == "navigate"), "the step waited for the reader: {asked:?}");

    // Nobody watches the tab once the last side panel is closed.
    panel.chat(lend.clone());
    assert!(!app.call("network_requests", json!({})).0);
    panel.command(json!({"op":"app_return"}));
    panel.settle();
    app.refused("No tab is lent");

    // An app call detects removal even before the panel looks again.
    panel.chat(lend.clone());
    assert!(!app.call("network_requests", json!({})).0);
    let connected = fs::read(&settings).unwrap();
    fs::remove_file(&settings).unwrap();
    app.refused("could not be read");
    fs::write(&settings, " \n").unwrap();
    app.refused("could not be read");
    fs::write(&settings, "{ incomplete").unwrap();
    app.refused("could not be read");
    fs::write(&settings, connected).unwrap();
    assert!(!app.call("network_requests", json!({})).0, "a file missing while it is saved ends nothing");
    fs::write(&settings, first).unwrap();
    app.refused("not connected");
    panel.settle();
    panel.app("app_connect");
    assert_eq!(panel.row()["state"], "connected");

    // Either detection or a stale Lend request stops the step. Restoring the file cannot renew it.
    for stale_lend in [false, true] {
        app.refused("has not allowed");
        panel.app("app_allow");
        let run = panel.chat(lend.clone())["run"].take();
        assert!(!app.call("propose_task_plan", plan.clone()).0);
        let revision = panel.view()["task_plan"]["revision"].take();
        panel.chat(json!({"op":"plan_reply","run":run,"revision":revision,"approve":true}));
        app.ask("tools/call", json!({"name":"navigate_page","arguments":step}));
        let pending = |view: &Value| view["browser_actions"].as_array().is_some_and(|actions| {
            actions.iter().any(|action| action["run"] == run && action["phase"] == "pending")
        });
        let end = Instant::now() + WAIT;
        while !pending(&panel.view()) {
            assert!(Instant::now() < end, "the step asks for approval");
            std::thread::sleep(Duration::from_millis(20));
        }
        let connected = fs::read(&settings).unwrap();
        fs::write(&settings, "").unwrap();
        let view = panel.view();
        assert!(pending(&view));
        fs::write(&settings, first).unwrap();
        if stale_lend {
            // A second press has a fresh request id but the old view. No refresh until the step ends.
            let reply = panel.reply(json!({"op":"conversation","scope":view["selection"],"action":lend}));
            assert_eq!(reply["kind"], "error");
            assert_eq!(reply["message"], "this app is not allowed to use metldr");
        } else {
            assert_eq!(panel.row()["state"], "off");
        }
        let (failed, text) = app.told();
        assert!(failed && text.contains("no longer lent"), "{text}");
        panel.settle();
        assert!(!pending(&panel.view()));
        assert!(!panel.asked.lock().unwrap().iter().any(|name| name == "navigate"));
        fs::write(&settings, connected).unwrap();
        app.refused("not connected");
        panel.app("app_connect");
    }
    app.refused("has not allowed");
    panel.app("app_allow");
    app.refused("No tab is lent");

    panel.app("app_disconnect");
    assert_eq!(fs::read_to_string(&settings).unwrap(), first);
    app.refused("not connected");
    assert_eq!(fs::read_dir(&private).unwrap().count(), 0, "no key, copy or socket is left");

    drop(app.to.take());
    assert!(app.child.wait().unwrap().success(), "the bridge leaves with its app");
    panel.child.kill().unwrap();
    panel.child.wait().unwrap();
    fs::remove_dir_all(home).unwrap();
}
