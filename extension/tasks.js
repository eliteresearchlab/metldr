import { capturePage } from "./page-capture.js";

// Chrome runs this function in the isolated world of one top-level document.
function taskPage({ listen, origin, action, label, role, apply }) {
  if (document.hidden || location.origin !== origin) return null;
  const controls = "button,a[href],input,textarea,select,[role=button],[role=link]";
  const clean = text => text?.replace(/[\u202a-\u202e\u2066-\u2069]/g, "").replace(/\s+/g, " ").trim().slice(0, 160) || "";
  const name = el => clean(el.ariaLabel)
    || clean(el.ariaLabelledByElements?.map(n => n.innerText).join(" "))
    || clean(el.labels?.[0]?.innerText?.replace(el.innerText || "\0", "")) || clean(el.placeholder)
    || clean(el.matches("button,a,[role=button],[role=link]") ? el.innerText : "")
    || clean(el.matches("input[type=submit],input[type=button]") ? el.value : "")
    || clean(el.title || el.name || el.id);
  const submitter = form => form && Array.from(form.elements).find(el => el.type === "submit");
  function describe(el, kind) {
    const label = name(el);
    const field = el.matches("input,textarea,select");
    const hint = [el.dataset.testid, el.name, el.id].find(s => s && /^[a-z][\w-]{0,63}$/i.test(s) && !/\d{3}/.test(s)) || "";
    // Classify before touching a field value, including when a password has been revealed.
    const secret = field && (/^(password|file|hidden)$/.test(el.type)
      || /password|passwd|passcode|pwd|one.?time|otp|(?:^|\W)pin|2fa|mfa|verification.?code|security.?code|auth.?code|card|cc-|cc[-_ ]?(num|exp|name|csc|type|month|year)|cv[vcd]|cvc|csc|credit|debit/i
        .test([el.autocomplete, el.name, el.id, el.placeholder, label].join(" ")));
    const button = kind === "Enter" ? submitter(el.form) : el;
    const submit = kind === "Enter" ? !!el.form : el.matches("[type=submit],[type=image]") || !!el.form && el.type === "submit";
    // The words that mean an effect are English: on a page in another language, every button asks.
    const unread = kind === "Click" && !el.matches("a") && !/^en\b/i.test(document.documentElement.lang || "en");
    const form = submit && el.form;
    const dest = form ? button?.hasAttribute("formaction") ? button.formAction : form.action : el.href;
    const method = button?.hasAttribute("formmethod") ? button.formMethod : form?.method;
    const get = !!form && method === "get" && !!form.querySelector("input[type=search],input[name=q],input[name=search]")
      && Array.from(form.elements).every(e => ["submit","hidden","search"].includes(e.type) || e.type === "text" && ["search","q"].includes(e.name));
    const visible = clean(button?.matches("input[type=submit],input[type=button]") ? button.value : button?.innerText);
    const control = button && (submit || kind === "Click") ? [name(button), visible].filter((s,i,a) => s && a.indexOf(s) === i).join(" / ") : "";
    return { role: field ? el.type : el.getAttribute("role") || el.localName, label: label || el.type || el.localName,
      hint, private: secret, submit: submit || unread, get, control, destination: dest ? new URL(dest, location.href).origin : "" };
  }
  if (listen) {
    // Hand the naming functions to the recorder in this isolated world only.
    globalThis[listen] = {controls, describe, clean};
    setTimeout(() => delete globalThis[listen], 3000);
    return true;
  }

  const found = [];
  for (const el of document.querySelectorAll(controls)) {
    if (el.matches(":disabled,[aria-disabled=true],[readonly]") || !el.checkVisibility({visibilityProperty:true,opacityProperty:true})) continue;
    const target = describe(el, action);
    if (target.role === role && target.label === label) found.push({el, target});
    if (found.length > 100) return null;
  }
  const candidates = found.map(item => item.target);
  if (!apply) return candidates;
  if (candidates.length !== apply.candidates.length ||
      candidates.some((c, i) => Object.keys(c).some(k => c[k] !== apply.candidates[i][k]))) return false;
  const {el, target} = found[apply.index];
  if (target.private) return false;
  const {value} = apply;
  if (action === "Click") el.click();
  else if (action === "Tick") {
    if (String(el.checked) !== value) el.click();
    return String(el.checked) === value;
  } else if (action === "Enter") {
    if (el.form) el.form.requestSubmit(submitter(el.form));
    else for (const type of ["keydown","keyup"]) el.dispatchEvent(new KeyboardEvent(type, {key:"Enter", code:"Enter", bubbles:true}));
  } else {
    if (action === "Choose") {
      const options = Array.from(el.options).filter(o => !o.disabled && clean(o.label) === value);
      if (options.length !== 1) return false;
      el.selectedIndex = options[0].index;
    } else if (action === "Type") el.value = value;
    else return false;
    el.dispatchEvent(new Event("input", {bubbles:true}));
    el.dispatchEvent(new Event("change", {bubbles:true}));
  }
  return true;
}

function recordTask({listen, origin}) {
  const {controls, describe, clean} = globalThis[listen];
  delete globalThis[listen];
  const connect = port => {
    if (port.name !== listen) return;
    remove();
    const scope = new AbortController();
    const options = {capture:true, signal:scope.signal};
    let enter = false;
    function record(event) {
      if (!event.isTrusted || document.hidden || event.isComposing || event.repeat) return;
      const el = event.target.closest?.(controls);
      if (!el || el.getRootNode() !== document) return;
      let action;
      if (event.type === "keydown") {
        if (event.key !== "Enter" || !el.matches("input:not([type=submit],[type=button],[type=image])")) return;
        action = "Enter";
        enter = true;
        setTimeout(() => enter = false);
      } else if (event.type === "click") {
        if (enter || el.matches("select,textarea,input:not([type=button],[type=submit],[type=image],[type=reset])")) return;
        action = "Click";
      } else {
        if (!el.matches("input,textarea,select")) return;
        action = el.matches("select") ? "Choose" : el.matches("[type=checkbox],[type=radio]") ? "Tick" : "Type";
        if (event.type !== (action === "Type" ? "input" : "change")) return;
      }
      const target = describe(el, action);
      if (target.private || !el.checkVisibility({visibilityProperty:true,opacityProperty:true})) action = "Manual";
      let value = "";
      if (action === "Type") value = el.value;
      if (action === "Tick") value = String(el.checked);
      if (action === "Choose") value = clean(el.selectedOptions[0]?.label);
      if (value.length > 4096) {
        action = "Manual";
        value = "";
      }
      port.postMessage({step:{origin, action, target, value}});
    }
    for (const type of ["click", "input", "change", "keydown"]) addEventListener(type, record, options);
    port.onDisconnect.addListener(() => scope.abort());
    addEventListener("pagehide", () => {scope.abort(); port.disconnect()}, options);
    port.postMessage({watching:origin});
  };
  const remove = () => chrome.runtime.onConnect.removeListener(connect);
  chrome.runtime.onConnect.addListener(connect);
  setTimeout(remove, 3000);
  return true;
}

// The panel owns the connection. Closing it removes the recorder even on an idle page.
export function taskBridge(chat) {
  let live;
  function stop() {
    live?.port?.disconnect();
    live = null;
  }
  function report(session, event) {
    if (session === live) chat.rune_task(session.id, JSON.stringify(event));
  }
  function fail(session, error) {
    if (live !== session) return;
    report(session, {error});
    stop();
  }
  const unavailable = "The page changed or is unavailable. Check site access.";
  async function inject(session, func, args, documentId) {
    if (session !== live) throw Error();
    const target = {tabId:session.tab, ...(documentId && {documentIds:[documentId]})};
    const [frame] = await chrome.scripting.executeScript({target, func, args});
    if (session !== live || frame?.result == null) throw Error();
    return frame;
  }
  async function watch(session, url) {
    const origin = new URL(url).origin;
    if (session !== live || !session.teaching) return;
    if (session.sites && !session.sites.includes(origin)) return fail(session, "The tab left the recorded sites.");
    const listen = crypto.randomUUID();
    session.port?.disconnect();
    session.listen = listen;
    const frame = await inject(session, taskPage, [{listen,origin}]);
    if (!session.teaching || session !== live || session.listen !== listen) return;
    await inject(session, recordTask, [{listen,origin}], frame.documentId);
    if (!session.teaching || session !== live || session.listen !== listen) return;
    const port = chrome.tabs.connect(session.tab, {name:listen, documentId:frame.documentId});
    session.port = port;
    port.onMessage.addListener(event => {
      if (session.teaching && session.port === port) report(session, event);
    });
    port.onDisconnect.addListener(() => {
      if (chrome.runtime.lastError && session.port === port && session.teaching) fail(session, unavailable);
    });
  }
  const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
  async function scan(session, command) {
    await wait(100);
    for (let i = 0; i < 100 && live === session; ++i) {
      const tab = await chrome.tabs.get(session.tab);
      if (!tab.active) return fail(session, "You switched tabs.");
      if (tab.status !== "complete" || tab.pendingUrl) {await wait(100); continue}
      const origin = new URL(tab.url).origin;
      if (!session.sites.includes(origin)) return fail(session, "The tab left the recorded sites.");
      const {documentId, result} = await inject(session, capturePage, [null, "task"]);
      if (command.approved && session.match?.documentId !== documentId) return fail(session, "The page changed before approval.");
      if (result.instead || result.pdf) return fail(session, result.instead === "sign-in" ? "Sign in yourself before running this task."
        : result.instead === "check" ? "The site needs a robot check." : "The page is unavailable.");
      const query = {...command.scan, origin};
      const candidates = command.scan ? (await inject(session, taskPage, [query], documentId)).result : [];
      session.match = {query, candidates, documentId};
      report(session, {origin, candidates});
      return;
    }
    fail(session, "The page did not finish loading.");
  }
  async function dispatch(session, command) {
    if (command.start) {
      session.tab = command.tab;
      session.sites = command.sites;
      if (command.url) {
        if (command.newTab) session.tab = null;
        const tab = command.newTab ? await chrome.tabs.create({url:command.url})
          : await chrome.tabs.update(command.tab, {url:command.url});
        session.tab = tab.id;
        report(session, {opened:true});
        return;
      }
    }
    if (command.watch) {
      const tab = await chrome.tabs.get(session.tab);
      if (!tab.active || command.urlAtStart && tab.url !== command.urlAtStart) return fail(session, unavailable);
      session.teaching = true;
      return watch(session, tab.url);
    }
    if (command.apply) {
      const {query, candidates, documentId} = session.match;
      session.match = null;
      const {result} = await inject(session, taskPage, [{...query, apply:{...command.apply, candidates}}], documentId);
      report(session, {performed:result});
      return;
    }
    session.teaching = false;
    session.port?.disconnect();
    session.port = null;
    await scan(session, command);
  }
  chrome.tabs.onRemoved.addListener(id => {
    if (live && live.tab === id) fail(live, "The tab closed.");
  });
  chrome.tabs.onActivated.addListener(async ({tabId, windowId}) => {
    const session = live;
    if (!session || session.tab === tabId || session.tab == null) return;
    const tab = await chrome.tabs.get(session.tab).catch(() => null);
    if (tab?.windowId === windowId && session.tab === tab.id) fail(session, "You switched tabs.");
  });
  chrome.tabs.onUpdated.addListener((id, change, tab) => {
    const s = live;
    if (!s || s.tab !== id) return;
    if (s.sites && change.url && !s.sites.includes(new URL(change.url).origin)) return fail(s, "The tab left the recorded sites.");
    if (s.teaching && change.status === "complete") watch(s, tab.url).catch(() => fail(s, unavailable));
  });
  window.addEventListener("pagehide", stop);
  return raw => {
    const command = JSON.parse(raw);
    if (command.stop || command.start) stop();
    if (command.stop) return;
    if (command.start) live = {id:command.id};
    const s = live;
    if (s && s.id === command.id) dispatch(s, command).catch(() => fail(s, unavailable));
  };
}
