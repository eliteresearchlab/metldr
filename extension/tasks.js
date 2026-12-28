import { capturePage } from "./page-capture.js";

// Chrome runs this function in the isolated world of one top-level document.
// A reader's run acts on the page in front of them; a scheduled one only on its own hidden tab.
function taskPage({ listen, origin, hidden = false, action, label: wanted, role: expected, choice, apply, fields, key, approved }) {
  if (document.hidden !== hidden || location.origin !== origin) return null;
  const controls = "button,a[href],input,textarea,select,[role=button],[role=link]";
  const clean = text => text?.replace(/[\u202a-\u202e\u2066-\u2069]/g, "")
    .replace(/\s+/g, " ").trim().slice(0, 160) || "";
  const passwords = globalThis.metldrPasswordFields ??= new WeakSet();
  const buttonValue = el => !passwords.has(el) && el.matches("input[type=submit],input[type=button]")
    ? el.value : undefined;
  const name = el => clean(el.ariaLabel)
    || clean(el.ariaLabelledByElements?.map(n => n.innerText).join(" "))
    || clean(el.labels?.[0]?.innerText?.replace(el.innerText || "\0", "")) || clean(el.placeholder)
    || clean(el.matches("button,a,[role=button],[role=link]") ? el.innerText : "")
    || clean(buttonValue(el))
    || clean(el.title || el.name || el.id);
  // Named controls can shadow any property of a form.
  const read = (form, prop) => Reflect.get(HTMLFormElement.prototype, prop, form);
  const elements = form => Array.from(read(form, "elements"));
  const submitter = form => form && elements(form).find(el => el.type === "submit");
  const masked = el => el.type === "password" || getComputedStyle(el).webkitTextSecurity !== "none";
  const english = () => /^en(?:-|$)/i.test(document.documentElement.lang);
  // Even empty query and fragment delimiters distinguish addresses. Never copy private parts.
  const cleanAddress = url => url && (url.protocol === "http:" || url.protocol === "https:")
    && url.href === url.origin + url.pathname;
  const choices = (el, value) => Array.from(el.options).filter(o => !o.disabled && clean(o.label) === value);
  const rules = fields.trim().split(/\s+/);
  function sensitive(text) {
    const lower = text.toLowerCase();
    const compact = lower.replace(/[^a-z0-9]/g, "");
    const words = lower.split(/[^a-z0-9]+/);
    return rules.some(part => part.startsWith("=") ? words.includes(part.slice(1)) : compact.includes(part));
  }
  function describe(el, kind) {
    const field = el.matches("input,textarea,select");
    // Classify before touching a field value, including when a password has been revealed.
    if (field && masked(el)) passwords.add(el);
    let role = field ? el.type : el.localName;
    if (!field && role !== "button") role = el.getAttribute("role") || role;
    if (!listen && role !== expected) return null;
    const label = name(el);
    const targetLabel = label || el.type || el.localName;
    if (!listen && targetLabel !== wanted) return null;
    const hint = [el.dataset.testid, el.name, el.id].find(s => s && /^[a-z][\w-]{0,63}$/i.test(s) && !/\d{3}/.test(s)) || "";
    const secret = field && (passwords.has(el) || el.type === "file" || el.type === "hidden"
      || [el.autocomplete, el.name, el.id, el.placeholder, label, hint].some(s => s && sensitive(s)));
    const button = kind === "Enter" ? submitter(el.form) : el;
    const submit = kind === "Enter" ? !!el.form : el.matches("[type=submit],[type=image]") || !!el.form && el.type === "submit";
    const form = submit && el.form;
    const dest = form ? button?.hasAttribute("formaction") ? button.formAction : read(form, "action") : el.href;
    const method = form && (button?.hasAttribute("formmethod") ? button.formMethod : read(form, "method"));
    const inputs = method === "get" && elements(form);
    const get = !!inputs && inputs.some(e => e.matches("input[type=search],input[name=q],input[name=search]"))
      && inputs.every(e => ["submit","hidden","search"].includes(e.type) || e.type === "text" && ["search","q"].includes(e.name));
    let control = "";
    if (button && (submit || kind === "Click")) {
      const caption = button === el ? label : name(button);
      const visible = clean(buttonValue(button) ?? button.innerText);
      control = caption && visible && caption !== visible ? caption + " / " + visible : caption || visible;
    }
    const url = dest && URL.parse(dest, location.href);
    const fieldForm = field && !form && el.form;
    const route = fieldForm ? URL.parse(read(fieldForm, "action"), location.href) : url;
    const verb = fieldForm ? read(fieldForm, "method") : method || "";
    const target = {
      role, label: targetLabel,
      hint, private: secret, submit, get, control,
      destination: dest ? url?.origin ?? "null" : "",
      fingerprint: !secret && cleanAddress(new URL(location.href)) && (!(dest || fieldForm) || cleanAddress(route))
        ? JSON.stringify([location.href, route?.href || "", verb]) : "",
    };
    if (el.matches("a[href],[role=link]")) {
      target.navigates = !!url && url.href.split("#")[0] !== location.href.split("#")[0];
      target.english = english();
    }
    if (kind === "Choose" && !secret && el.matches("select")) {
      target.english = english();
      const option = listen ? el.selectedOptions[0] : choices(el, choice)[0];
      if (option && option.value !== option.label) target.option = option.value;
    }
    return target;
  }
  if (listen) {
    // Hand the naming functions to the recorder in this isolated world only.
    for (const field of document.querySelectorAll("input,textarea,select")) {
      if (masked(field)) passwords.add(field);
    }
    globalThis[listen] = {controls, describe, clean, passwords, english};
    setTimeout(() => delete globalThis[listen], 3000);
    return true;
  }

  // Keep the full scan address and node identities in this document for the final check.
  if (!globalThis[key]) {
    const clear = () => {
      removeEventListener("pagehide", clear);
      delete globalThis[key];
    };
    globalThis[key] = {clear};
    addEventListener("pagehide", clear);
  }
  const state = globalThis[key];
  const last = state.last;
  const now = performance.now();
  // Chrome slows the timers of a hidden page, so its quiet moments say less.
  const settling = last && now - last.time < (hidden ? 1500 : last.changed ? 180 : 800);
  const path = cleanAddress(new URL(location.href)) ? location.pathname : null;
  if (!action) return settling ? {pending:true} : {candidates:[], path};
  const found = [];
  for (const el of document.querySelectorAll(controls)) {
    if (el.matches(":disabled,[aria-disabled=true],[readonly]") || !el.checkVisibility({visibilityProperty:true,opacityProperty:true})) continue;
    const target = describe(el, action);
    if (target) found.push({el, target});
    if (found.length > 100) return null;
  }
  const same = last && action === "Click" && found.find(item => item.el === last.node.deref());
  if (!same && settling) return {pending:true};
  if (same) same.target.repeat = true;
  if (action !== "Click") delete state.last;
  // Approval and execution must both refer to the controls from the original scan.
  if (!approved && !apply) {
    state.match = {
      href: location.href,
      controls: found.map(({el, target}) => ({node: new WeakRef(el), option: target.option})),
    };
  } else {
    const match = state.match;
    if (!match || match.href !== location.href || found.length !== match.controls.length) return {changed:true};
    for (let i = 0; i < found.length; i++) {
      const {node, option} = match.controls[i];
      if (node.deref() !== found[i].el || option !== found[i].target.option) return {changed:true};
    }
  }
  const candidates = found.map(item => item.target);
  if (!apply) return {candidates, path};
  delete state.match;
  if (candidates.length !== apply.candidates.length ||
      candidates.some((c, i) => Object.keys(c).some(k => c[k] !== apply.candidates[i][k]))) return false;
  const {el, target} = found[apply.index];
  if (target.private || target.repeat && !approved) return false;
  const {value} = apply;
  if (action === "Click") {
    const click = state.last = {node:new WeakRef(el), time:now, changed:false};
    const changes = new MutationObserver(() => {
      click.changed = true;
      click.time = performance.now();
    });
    changes.observe(document, {subtree:true, childList:true, characterData:true});
    setTimeout(() => changes.disconnect(), 4000);
    el.click();
  } else if (action === "Tick") {
    if (String(el.checked) !== value) el.click();
    return String(el.checked) === value;
  } else if (action === "Enter") {
    if (el.form) HTMLFormElement.prototype.requestSubmit.call(el.form, submitter(el.form));
    else for (const type of ["keydown","keyup"]) el.dispatchEvent(new KeyboardEvent(type, {key:"Enter", code:"Enter", bubbles:true}));
  } else {
    if (action === "Choose") {
      if (choice !== value) return false;
      const options = choices(el, value);
      if (options.length !== 1) return false;
      el.selectedIndex = options[0].index;
    } else if (action === "Type") {
      el.value = value;
      if (el.value !== value) return {refused:true};
    } else return false;
    el.dispatchEvent(new Event("input", {bubbles:true}));
    el.dispatchEvent(new Event("change", {bubbles:true}));
    if (action === "Type" && el.value !== value) {
      const before = amount(value), after = amount(el.value);
      const letters = text => text.toLowerCase().replace(/[^\p{L}\p{N}]/gu, "");
      // One separator before three digits can group or be the decimal point, so losing it is unclear.
      const unclear = /^\D*\d{1,3}[.,]\d{3}\D*$/.test(value) && !/[.,]/.test(el.value);
      if (unclear || (before && after ? before !== after : letters(value) !== letters(el.value))) return {refused:true};
    }
  }
  return true;

  function amount(text) {
    // Keep the sign and decimal point. Compare digits directly, without rounding large amounts.
    const number = text.replace(/[\p{Sc}%]/gu, "").trim()
      .replace(/^−/, "-").replace(/^([+-])\s+/, "$1")
      .replace(/\s/g, " ").replace(/^[+-]?(?=[.,]\d)/, "$&0");
    const parts = /^([+-]?)([1-9]\d{0,2}([.,' ])\d{3}(?:\3\d{3})*|\d+)(?:([.,])(\d+))?$/.exec(number);
    if (!parts) return;
    const [, sign, whole, group, decimal, fraction = ""] = parts;
    if (group && group === decimal) return;
    return (sign === "-" ? "-" : "") + whole.replace(/\D/g, "") + "." + fraction.replace(/0+$/, "");
  }
}

function recordTask({listen, origin}) {
  const {controls, describe, clean, passwords, english} = globalThis[listen];
  delete globalThis[listen];
  const connect = port => {
    if (port.name !== listen) return;
    remove();
    const scope = new AbortController();
    const options = {capture:true, signal:scope.signal};
    // A reveal toggle changes the type, not the privacy of the input.
    const remember = records => {
      for (const {oldValue, target} of records) {
        if (oldValue?.toLowerCase() === "password" || target.type === "password") passwords.add(target);
      }
    };
    const types = new MutationObserver(remember);
    types.observe(document, {subtree:true, attributes:true, attributeFilter:["type"], attributeOldValue:true});
    scope.signal.addEventListener("abort", () => types.disconnect());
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
      remember(types.takeRecords());
      const target = describe(el, action);
      if (target.private || !el.checkVisibility({visibilityProperty:true,opacityProperty:true})) action = "Manual";
      let value = "";
      const ask = action === "Type" && !english();
      if (action === "Type" && !ask) value = el.value;
      if (action === "Tick") value = String(el.checked);
      if (action === "Choose") value = clean(el.selectedOptions[0]?.label);
      if (value.length > 4096) {
        action = "Manual";
        value = "";
      }
      port.postMessage({step:{origin, action, target, value, ask}});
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

// One run of a task at a time, in any panel or on a schedule. Chrome frees the lock of a page or
// worker that goes away.
const hold = task => new Promise((acquired, reject) => {
  navigator.locks.request("metldr.task." + task, {ifAvailable:true}, lock => {
    if (!lock) return acquired();
    return new Promise(release => acquired(release));
  }).catch(reject);
});

// The panel owns the connection. Closing it removes the recorder even on an idle page. In the
// `background`, for schedules, the bridge watches only the run's own hidden tab through Chrome's
// debugger and listens to no tab event outside that run.
export function taskBridge(chat, background = false) {
  let live;
  const active = session => live === session && !session.terminal;
  async function discardTab(session) {
    const id = session.created;
    session.created = null;
    if (id == null || session.takenOver) return;
    const tab = await chrome.tabs.get(id).catch(() => null);
    if (!tab || tab.active || session.takenOver) return;
    await chrome.tabs.remove(id).catch(() => {});
  }
  function stopWatching(session) {
    if (session.unwatch) { session.unwatch(); session.unwatch = null; }
    if (session.debugger != null) {
      const tabId = session.debugger;
      session.debugger = null;
      session.detaching = true;
      chrome.debugger.detach({tabId}).catch(() => {});
    }
  }
  async function dropStart(session) {
    stopWatching(session);
    await discardTab(session);
    return null;
  }
  function stop() {
    const session = live;
    if (!session) return;
    const unfinished = !session.opened;
    stopWatching(session);
    session.port?.disconnect();
    session.free?.();
    if (session.documentId) {
      const target = {tabId:session.tab, documentIds:[session.documentId]};
      chrome.scripting.executeScript({target, func:key => globalThis[key]?.clear(), args:[session.key]}).catch(() => {});
    }
    if (unfinished) void discardTab(session);
    live = null;
  }
  function report(session, event) {
    if (session === live) chat.rune_task(session.id, JSON.stringify(event));
  }
  // `lost`: the page gave no answer, so what it did is not known.
  function fail(session, error, lost) {
    if (live !== session || session.terminal) return;
    report(session, {error, lost});
    stop();
  }
  // A dialog, detach, focus or close stops the run once. The event is kept until the worker
  // sends Stop, so a command that was between two answers still gets it.
  function settle(session, event, dialog = false) {
    if (live !== session || session.terminal) return;
    session.terminal = event;
    if (dialog && session.debugger != null) {
      const tabId = session.debugger;
      const release = () => { if (session.debugger === tabId) stopWatching(session); };
      const dismissed = chrome.debugger.sendCommand({tabId}, "Page.handleJavaScriptDialog", {accept:false}).catch(() => {});
      const timer = setTimeout(release, 500);
      dismissed.finally(() => { clearTimeout(timer); release(); });
      if (session.opened) report(session, event);
      return;
    }
    stopWatching(session);
    if (session.opened) report(session, event);
  }
  function watchDebugger(session) {
    if (!background || session.unwatch) return;
    const current = (source) => source?.tabId === session.tab;
    const onEvent = (source, method) => {
      if (current(source) && method === "Page.javascriptDialogOpening") settle(session, {asked:true}, true);
    };
    const onDetach = source => {
      if (!current(source) || session.detaching || session.terminal) return;
      settle(session, {error:"The page is no longer being observed.", lost:session.applying === true});
    };
    const onActivated = ({tabId}) => {
      if (tabId !== session.tab) return;
      session.takenOver = true;
      if (!session.terminal) settle(session, {error:"You opened its tab, so the run stopped.", lost:session.applying === true});
    };
    const onRemoved = tabId => {
      if (tabId === session.tab && !session.terminal) settle(session, {error:"The tab closed.", lost:session.applying === true});
    };
    chrome.debugger.onEvent.addListener(onEvent);
    chrome.debugger.onDetach.addListener(onDetach);
    chrome.tabs.onActivated.addListener(onActivated);
    chrome.tabs.onRemoved.addListener(onRemoved);
    session.unwatch = () => {
      chrome.debugger.onEvent.removeListener(onEvent);
      chrome.debugger.onDetach.removeListener(onDetach);
      chrome.tabs.onActivated.removeListener(onActivated);
      chrome.tabs.onRemoved.removeListener(onRemoved);
    };
  }
  if (background) {
    try { chrome.runtime.onSuspend.addListener(() => { if (live) stop(); }); } catch {}
  }
  const unavailable = "The page changed or is unavailable. Check site access.";
  async function inject(session, func, args, documentId, world = "ISOLATED") {
    if (!active(session)) throw Error();
    const target = {tabId:session.tab, ...(documentId && {documentIds:[documentId]})};
    const [frame] = await chrome.scripting.executeScript({target, func, args, world});
    if (!active(session) || frame?.result == null) throw Error();
    return frame;
  }
  async function watch(session, url) {
    const origin = URL.parse(url)?.origin;
    if (session !== live || !session.teaching) return;
    if (session.sites && !session.sites.includes(origin)) return fail(session, "The tab left the recorded sites.");
    const listen = crypto.randomUUID();
    session.port?.disconnect();
    session.listen = listen;
    const frame = await inject(session, taskPage, [{listen,origin,fields:session.fields}]);
    if (!session.teaching || session !== live || session.listen !== listen) return;
    await inject(session, recordTask, [{listen,origin}], frame.documentId);
    if (!session.teaching || session !== live || session.listen !== listen) return;
    const port = chrome.tabs.connect(session.tab, {name:listen, documentId:frame.documentId});
    session.port = port;
    port.onMessage.addListener(event => {
      if (session.teaching && session.port === port && session.listen === listen) report(session, event);
    });
    port.onDisconnect.addListener(() => {
      if (chrome.runtime.lastError && session.port === port && session.teaching) fail(session, unavailable);
    });
  }
  async function open(url) {
    return chrome.tabs.create({url});
  }
  async function openForBackground(session) {
    const windows = await chrome.windows.getAll({windowTypes:["normal"]});
    if (!active(session)) return null;
    const windowId = windows.find(w => !w.incognito)?.id;
    if (windowId === undefined) return null;
    const tab = await chrome.tabs.create({url:"about:blank", windowId, active:false});
    if (!tab) return null;
    session.tab = tab.id;
    session.created = tab.id;
    if (tab.active) {
      session.takenOver = true;
      settle(session, {error:"You opened its tab, so the run stopped.", lost:false});
    }
    if (!active(session)) return dropStart(session);
    watchDebugger(session);
    try {
      await chrome.debugger.attach({tabId:tab.id}, "1.3");
      session.debugger = tab.id;
      if (!active(session)) return dropStart(session);
      await chrome.debugger.sendCommand({tabId:tab.id}, "Page.enable");
      if (!active(session)) return dropStart(session);
      return tab;
    } catch (error) {
      await dropStart(session);
      throw error;
    }
  }
  const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
  async function scan(session, command) {
    let started;
    await wait(100);
    if (!active(session)) return;
    for (let i = 0; i < 100 && live === session; ++i) {
      if (!active(session)) return;
      const tab = await chrome.tabs.get(session.tab).catch(() => null);
      if (!active(session)) return;
      if (!tab) return fail(session, "The tab closed.");
      if (tab.active === background || background && tab.lastAccessed !== session.lastAccessed) {
        return fail(session, background ? "You opened its tab, so the run stopped." : "You switched tabs.");
      }
      if (tab.status !== "complete" || tab.pendingUrl) {await wait(100); continue}
      const origin = new URL(tab.url).origin;
      if (!session.sites.includes(origin)) return fail(session, "The tab left the recorded sites.");
      const {documentId, result} = await inject(session, capturePage, [null, "task"]);
      if (command.approved && session.match?.documentId !== documentId) return fail(session, "The page changed before approval.");
      if (/^[45]\d\d$/.test(result.instead)) return fail(session, "The page did not load.", true);
      if (result.instead || result.pdf) return fail(session, result.instead === "sign-in" ? "Sign in yourself before running this task."
        : result.instead === "check" ? "The site needs a robot check." : "The page is unavailable.");
      session.documentId = documentId;
      const query = {...command.scan, origin, hidden:background, fields:session.fields, key:session.key, approved:command.approved};
      const match = (await inject(session, taskPage, [query], documentId)).result;
      if (match.changed) {
        session.match = null;
        return report(session, {performed:false, reason:"The page changed before approval."});
      }
      const candidates = match.candidates;
      started ??= performance.now();
      if (match.pending || command.scan && !command.approved && (!candidates.length || candidates.some(c => c.repeat))) {
        if (performance.now() - started < (background ? 6000 : 3500)) {await wait(150); continue}
      }
      if (match.pending) {
        if (!command.scan) return fail(session, "The page did not settle.");
        return report(session, {performed:false, reason:"The page did not settle after the click."});
      }
      if (background && !session.acted && (origin !== session.origin || match.path !== session.path)) {
        return fail(session, "The site opened another page than the one you taught.");
      }
      session.match = {query, candidates, documentId};
      report(session, {origin, candidates});
      return;
    }
    fail(session, "The page did not finish loading.", true);
  }
  async function dispatch(session, command) {
    if (command.start) {
      session.tab = command.tab;
      session.sites = command.sites;
      if (command.url) {
        const free = await hold(command.task);
        if (!active(session)) return free?.();
        if (!free) return fail(session, "This task is already running. Wait until it ends.", true);
        session.free = free;
        const url = new URL(command.url);
        session.path = url.pathname;
        session.origin = url.origin;
        if (command.newTab) session.tab = null;
        let tab;
        if (background) {
          if (!command.newTab) return fail(session, "A scheduled run needs its own tab.", true);
          let failed = false;
          try {
            tab = await openForBackground(session);
            if (tab && active(session)) {
              const now = await chrome.tabs.get(tab.id).catch(() => null);
              if (now?.active) {
                session.takenOver = true;
                settle(session, {error:"You opened its tab, so the run stopped.", lost:false});
              }
              if (active(session)) {
                const moved = await chrome.tabs.update(tab.id, {url:command.url});
                if (moved) tab = moved;
              }
            }
          } catch {
            tab = null;
            failed = true;
          }
          if (live !== session) {
            if (tab) await dropStart(session);
            return;
          }
          if (!tab && !session.terminal) {
            return fail(session, failed ? "Could not watch the page." : "No Chrome window was open.", true);
          }
          if (session.terminal && !session.terminal.asked) {
            await dropStart(session);
            report(session, session.terminal);
            return;
          }
          if (!tab) return;
          session.tab = tab.id;
          session.lastAccessed = tab.lastAccessed;
          session.opened = true;
          session.created = null;
          report(session, {opened:true, tab:{id:tab.id, lastAccessed:tab.lastAccessed}});
          if (session.terminal) report(session, session.terminal);
          return;
        }
        tab = command.newTab ? await open(command.url)
          : await chrome.tabs.update(command.tab, {url:command.url});
        if (!tab) return fail(session, "No Chrome window was open.", true);
        session.tab = tab.id;
        session.lastAccessed = tab.lastAccessed;
        session.opened = true;
        session.created = null;
        report(session, {opened:true, tab:{id:tab.id, lastAccessed:tab.lastAccessed}});
        return;
      }
    }
    if (command.watch) {
      const tab = await chrome.tabs.get(session.tab);
      if (!tab.active || command.urlAtStart && tab.url !== command.urlAtStart) return fail(session, unavailable);
      session.teaching = true;
      if (tab.status === "complete" && !tab.pendingUrl) return watch(session, tab.url);
      return report(session, {waiting:true});
    }
    if (command.apply) {
      const {query, candidates, documentId} = session.match;
      session.match = null;
      const destination = candidates[command.apply.index]?.destination;
      if (destination && !session.sites.includes(destination)) return fail(session, "This control leads outside the recorded sites.");
      if (background) {
        const tab = await chrome.tabs.get(session.tab).catch(() => null);
        if (!active(session)) return;
        if (!tab) return fail(session, "The page is unavailable.");
        if (tab.active || tab.lastAccessed !== session.lastAccessed) return fail(session, "You opened its tab, so the run stopped.");
      }
      if (!active(session)) return;
      session.acted = true;
      session.applying = true;
      let result;
      try {
        ({result} = await inject(session, taskPage, [{...query, apply:{...command.apply, candidates}}], documentId));
      } finally {
        session.applying = false;
      }
      if (!active(session)) return;
      const reason = result.refused ? "The field did not accept this value."
        : result.changed ? "The page or control changed." : undefined;
      report(session, {performed:result === true, reason});
      return;
    }
    session.teaching = false;
    session.port?.disconnect();
    session.port = null;
    await scan(session, command);
  }
  const send = raw => {
    const command = JSON.parse(raw);
    if (command.stop || command.start) stop();
    if (command.stop) return;
    if (command.start) live = {id:command.id, fields:command.fields, key:crypto.randomUUID()};
    const s = live;
    if (!s || s.id !== command.id) return;
    if (s.terminal) return report(s, s.terminal);
    dispatch(s, command).catch(() => fail(s, unavailable, true));
  };
  if (background) return send;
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
    if (s.teaching && change.status === "loading") {
      s.listen = null;
      s.port?.disconnect();
      s.port = null;
      report(s, {waiting:true});
    }
    if (s.teaching && change.status === "complete") watch(s, tab.url).catch(() => fail(s, unavailable));
  });
  window.addEventListener("pagehide", stop);
  return send;
}
