import '@inboxsdk/core/background';
import initWorker, { accept_panel, address_bar_draft, background_message, ensure_welcome_tab, inject_open_tabs, withdraw_consent, gateway_accept, openrouter_return, schedule, schedule_index, schedule_title, stop_all_runs } from '../../crates/metldr-panel/pkg/metldr_panel';
import { DATA_USE_VERSION } from '../content-ui/accepted';
import { taskBridge } from '../../extension/tasks.js';
import workerWasmUrl from '../../crates/metldr-panel/pkg/metldr_panel_bg.wasm?url';

// The service worker: one Rust module relays the side panel to the companion and answers the
// extension's messages and its model gateway port. This script loads it and opens the side panel.

let worker: ReturnType<typeof initWorker> | undefined;

function loadWorker(): ReturnType<typeof initWorker> {
  return worker ??= initWorker({ module_or_path: chrome.runtime.getURL(workerWasmUrl.replace(/^\//, '')) }).catch(error => {
    worker = undefined;
    throw error;
  });
}

// A port that arrives while the module loads is handed over once it is ready: the gateway with
// the messages it sent meanwhile, the panel (at most 16 waiting) as the companion relay expects.
const PANEL_PORT = 'metldr-first-flow';
let waitingPanels = 0;

chrome.runtime.onConnect.addListener((port) => {
  if (port.name === PANEL_PORT) {
    if (waitingPanels >= 16) {
      port.disconnect();
      return;
    }
    waitingPanels++;
    loadWorker().then(() => accept_panel(port), (error) => {
      console.error('metldr could not load its service worker module.', error);
      port.disconnect();
    }).finally(() => { waitingPanels--; });
    return;
  }
  if (port.name !== 'metldr-gateway') return;
  let early: unknown[] | undefined = [];
  const hold = (message: unknown) => { early?.push(message); };
  const closed = () => {
    early = undefined;
    port.onMessage.removeListener(hold);
  };
  port.onDisconnect.addListener(closed);
  port.onMessage.addListener(hold);
  loadWorker().then(() => {
    port.onDisconnect.removeListener(closed);
    port.onMessage.removeListener(hold);
    if (early) gateway_accept(port, early);
  }, (error) => {
    closed();
    console.error('metldr could not load its service worker module.', error);
    port.disconnect();
  });
});

// Scheduled tasks. The worker module decides; the bridge acts on the run's own tab and gives each
// command one answer. Only a run that reaches its first step needs the tab bridge.
const SCHEDULES = 'metldr.schedules';
const SCHEDULE_TABS = 'metldr.scheduleTabs';
const SCHEDULE_NOTIFICATIONS = 'metldr.scheduleNotifications';
const SCHEDULE_OPEN = 'metldr.scheduleOpen';
const SCHEDULE_NOTICE_PREFIX = 'metldr.schedule:';
const scheduleTabs = new Set<number>();
const WELCOME_KEY = 'metldr.welcomePending';
let welcomePending: boolean | undefined;
const sessionReady = chrome.storage.session.get([SCHEDULE_TABS, WELCOME_KEY]).then(saved => {
  // An install may have arrived while this snapshot was in flight.
  welcomePending ??= saved[WELCOME_KEY] === true;
  const ids = saved[SCHEDULE_TABS];
  if (Array.isArray(ids)) for (const id of ids) if (Number.isInteger(id)) scheduleTabs.add(id);
  return true;
}).catch(() => false);
const saveScheduleTabs = () => chrome.storage.session.set({ [SCHEDULE_TABS]: [...scheduleTabs] });
let inTab: ReturnType<typeof taskBridge> | undefined;
let answered: ((event?: string) => void) | undefined;

async function ownScheduleTab(id: number) {
  if (!await sessionReady) throw Error('Could not check schedule tabs.');
  scheduleTabs.add(id);
  await saveScheduleTabs();
}

// Release the wait and retire the bridge session before a late result can reach another step.
function stopStep() {
  answered?.();
  inTab?.('{"stop":true}');
}

function runStep(command?: string, timeout?: number) {
  if (command === undefined) return stopStep();
  const send = inTab ??= taskBridge({ rune_task: (_, event) => answered?.(event) }, ownScheduleTab);
  return new Promise<string | undefined>((resolve, reject) => {
    const timer = setTimeout(stopStep, timeout);
    answered = event => {
      answered = undefined;
      clearTimeout(timer);
      resolve(event);
    };
    try {
      send(command);
    } catch (error) {
      reject(error);
      stopStep();
    }
  });
}

async function schedules(command?: unknown): Promise<string | undefined> {
  // Without a schedule the module stays unloaded.
  if (!command && !(await chrome.storage.local.get(SCHEDULES))[SCHEDULES]) return;
  await loadWorker();
  return schedule(runStep, command ? JSON.stringify(command) : undefined);
}
const catchUp = () => {
  schedules().then(error => { if (error) console.error('metldr schedules:', error); },
    error => console.error('metldr could not run its schedules.', error));
};
chrome.alarms.onAlarm.addListener(alarm => { if (alarm.name === SCHEDULES) catchUp(); });
// Keep only the latest update per tab while the worker is busy. A page can change its
// title much faster than Chrome can read storage. Only the worker can authorize a run.
// Until Chrome confirms consent, retain only the tab ID. Read its current title afterwards.
const titles = new Map<number, { url: string; title: string } | null>();
let accepted: boolean | undefined;
let consentEpoch = 0;
let reporting = false;
let titleUrls: Set<string> | Promise<Set<string>> | undefined;
const noticeWanted = new Map<string, string | null>();
let notificationsOn: boolean | undefined;
let noticeEpoch = 0;
let flushingNotices: Promise<void> | undefined;
let clearingNotices: Promise<void> | undefined;

function noticeId(name: string): string {
  return `${SCHEDULE_NOTICE_PREFIX}task:${name}`;
}

async function notificationsAllowed(): Promise<boolean> {
  try {
    return await chrome.permissions.contains({ permissions: ['notifications'] });
  } catch {
    return false;
  }
}

// A result can wake the worker before its first storage read completes.
const preferences = chrome.storage.local.get([SCHEDULE_NOTIFICATIONS, 'dataUse']).then(saved => {
  accepted ??= saved.dataUse === DATA_USE_VERSION;
  notificationsOn ??= saved[SCHEDULE_NOTIFICATIONS] === true;
}, () => {
  accepted ??= false;
  notificationsOn ??= false;
});

async function schedulePanelVisible(): Promise<boolean> {
  try {
    const reply = await chrome.runtime.sendMessage({ type: 'SCHEDULE_VISIBILITY_QUERY' }) as { visible?: unknown } | undefined;
    return reply?.visible === true;
  } catch {
    return false;
  }
}

function clearNotice(id: string): Promise<boolean> {
  if (!chrome.notifications) return Promise.resolve(false);
  return chrome.notifications.clear(id).catch(() => false);
}

async function clearScheduleNotifications(): Promise<void> {
  if (!chrome.notifications) return;
  try {
    const all = await chrome.notifications.getAll();
    await Promise.all(Object.keys(all).filter(id => id.startsWith(SCHEDULE_NOTICE_PREFIX)).map(clearNotice));
  } catch {}
}

// A storage change, the settings page and Chrome can all report the same
// withdrawal. Finish its cleanup before reusing any notification ID.
function cancelNotices(): Promise<void> {
  noticeEpoch++;
  scheduleClick++;
  noticeWanted.clear();
  return clearingNotices ??= clearScheduleNotifications();
}

async function mayShowNotices(epoch: number): Promise<boolean> {
  if (!accepted || !notificationsOn || !chrome.notifications) return false;
  if (!await notificationsAllowed() || epoch !== noticeEpoch) return false;
  return !await schedulePanelVisible();
}

async function flushNotices(): Promise<void> {
  try {
    await preferences;
    while (noticeWanted.size) {
      if (clearingNotices) {
        await clearingNotices;
        clearingNotices = undefined;
        continue;
      }
      const epoch = noticeEpoch;
      // Check the permission and visible panels once for the whole batch.
      const batch = [...noticeWanted];
      const hasAlerts = batch.some(([, message]) => message !== null);
      const show = hasAlerts && await mayShowNotices(epoch);
      if (epoch !== noticeEpoch) continue;
      if (show) registerNotificationClick();
      const created = new Map<string, string>();
      await Promise.all(batch.map(async ([name, notice]) => {
        if (noticeWanted.get(name) !== notice) return;
        noticeWanted.delete(name);
        const id = noticeId(name);
        if (!show || notice === null || !chrome.notifications) {
          await clearNotice(id);
          return;
        }
        const made = await chrome.notifications.create(id, {
          type: 'basic',
          iconUrl: chrome.runtime.getURL('icon-128.png'),
          title: 'metldr',
          message: notice,
        }).catch(() => '');
        if (!made) return;
        if (epoch !== noticeEpoch) await clearNotice(id);
        else created.set(name, notice);
      }));
      // getAll may already have missed a create in flight. A panel may
      // also have opened and shown the same result in the meantime.
      if (!created.size) continue;
      const visible = epoch === noticeEpoch && await schedulePanelVisible();
      const stale = [];
      for (const [name, notice] of created) {
        const latest = noticeWanted.get(name);
        if (epoch === noticeEpoch) {
          if (latest === null) continue; // The next pass clears it.
          // Only a successful create can satisfy a duplicate request.
          if (latest === notice) noticeWanted.delete(name);
          if (!visible && !noticeWanted.has(name)) continue;
        }
        stale.push(clearNotice(noticeId(name)));
      }
      if (stale.length) await Promise.all(stale);
    }
  } finally {
    flushingNotices = undefined;
  }
}

// A storage event supersedes an outstanding startup read. Keep its URLs hot so
// unrelated title changes need neither a storage read nor a call into Wasm.
async function indexSchedules(value: unknown, previous?: unknown): Promise<Set<string>> {
  const epoch = consentEpoch;
  const notices = noticeEpoch;
  await preferences;
  if (!accepted || epoch !== consentEpoch) return new Set();
  if (value === undefined && previous === undefined) return new Set();
  await loadWorker();
  if (!accepted || epoch !== consentEpoch) return new Set();
  const text = (v: unknown) => typeof v === 'string' ? v : JSON.stringify(v);
  const urls = schedule_index(text(value), notificationsOn && notices === noticeEpoch ? text(previous) : undefined,
    (name: string, message?: string) => noticeWanted.set(name, message ?? null));
  if (noticeWanted.size) flushingNotices ??= flushNotices();
  return urls;
}

function watchSchedules(index: Promise<Set<string>>): void {
  titleUrls = index;
  index.then(urls => {
    if (titleUrls === index) titleUrls = urls;
  }, () => {
    if (titleUrls === index) titleUrls = undefined;
  });
}

chrome.storage.local.onChanged.addListener(changes => {
  if (changes.dataUse) {
    const next = changes.dataUse.newValue === DATA_USE_VERSION;
    if (next !== accepted) {
      accepted = next;
      consentEpoch++;
      titles.clear();
      titleUrls = undefined;
      if (!next) {
        void worker?.then(withdraw_consent, () => {});
        void cancelNotices();
      }
    }
  }
  const setting = changes[SCHEDULE_NOTIFICATIONS];
  if (setting) {
    if (setting.newValue === true) {
      if (!notificationsOn) noticeEpoch++;
      notificationsOn = true;
      registerNotificationClick();
    } else {
      notificationsOn = false;
      void cancelNotices();
    }
  }
  if (changes[SCHEDULES]) {
    const { oldValue, newValue } = changes[SCHEDULES];
    watchSchedules(indexSchedules(newValue, oldValue));
  }
});
async function reportTitles() {
  reporting = true;
  try {
    await preferences;
    if (!await sessionReady || !accepted) return;
    for (const [id, event] of titles) {
      if (scheduleTabs.has(id)) {
        titles.delete(id);
        continue;
      }
      let update = event;
      if (!update) {
        const tab = await chrome.tabs.get(id).catch(() => undefined);
        if (titles.get(id) !== event) continue;
        if (!tab || tab.incognito || !tab.url || typeof tab.title !== 'string') {
          titles.delete(id);
          continue;
        }
        update = { url: tab.url, title: tab.title };
      }
      if (!titleUrls) {
        watchSchedules(chrome.storage.local.get(SCHEDULES).then(saved => indexSchedules(saved[SCHEDULES])));
      }
      while (titleUrls instanceof Promise) await titleUrls;
      if (titles.get(id) !== event) continue;
      titles.delete(id);
      if (!accepted || scheduleTabs.has(id) || !titleUrls?.has(update.url)) continue;
      // Wasm string conversion would replace an unpaired surrogate and could match a different title.
      if (update.title.isWellFormed()) await schedule_title(runStep, update.url, update.title);
    }
  } finally {
    titles.clear();
    reporting = false;
  }
}
chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  if (changeInfo.url) titles.delete(tabId);
  if (accepted === false || !('title' in changeInfo) || tab.incognito || scheduleTabs.has(tabId)) return;
  // Move a newer update behind other tabs, including when this tab is being checked.
  titles.delete(tabId);
  if (accepted === undefined) {
    titles.set(tabId, null);
  } else {
    if (!tab.url || (titleUrls instanceof Set && !titleUrls.has(tab.url))) return;
    const title = changeInfo.title;
    if (typeof title !== 'string') return;
    titles.set(tabId, { url: tab.url, title });
  }
  if (!reporting) void reportTitles().catch(() =>
    console.error('metldr could not check a page title trigger.'));
});

type ScheduleOpen = { name: string; windowId?: number; at: number };
let scheduleClick = 0;

async function saveScheduleOpen(route: ScheduleOpen, click: number, fallback?: number): Promise<void> {
  await navigator.locks.request(SCHEDULE_OPEN, async () => {
    await preferences;
    if (fallback !== undefined) {
      // The original click may have been consumed or replaced while the tab opened.
      const saved = (await chrome.storage.session.get(SCHEDULE_OPEN))[SCHEDULE_OPEN] as ScheduleOpen | undefined;
      if (!saved || saved.at !== route.at || saved.name !== route.name || saved.windowId !== route.windowId) return;
      route = { ...route, windowId: fallback };
    }
    if (click === scheduleClick && accepted && notificationsOn) {
      await chrome.storage.session.set({ [SCHEDULE_OPEN]: route });
    }
  });
}

async function openScheduleTab(route: ScheduleOpen, click: number): Promise<void> {
  await preferences;
  if (click !== scheduleClick || !accepted || !notificationsOn) return;
  const { windowId } = route;
  const url = chrome.runtime.getURL('chat.html');
  let opened = windowId !== undefined
    ? await chrome.tabs.create({ url, active: true, windowId }).catch(() => undefined)
    : await chrome.tabs.create({ url, active: true }).catch(() => undefined);
  if (!opened && windowId !== undefined && click === scheduleClick) {
    opened = await chrome.tabs.create({ url, active: true }).catch(() => undefined);
  }
  if (click === scheduleClick && opened && opened.windowId !== windowId) {
    await saveScheduleOpen(route, click, opened.windowId).catch(() => {});
  }
}

// A notification click is a fresh gesture: open the schedule view, never run the task.
let notificationClicks: typeof chrome.notifications.onClicked | undefined;
function registerNotificationClick(): void {
  const clicks = chrome.notifications?.onClicked;
  if (!clicks || notificationClicks === clicks) return;
  notificationClicks = clicks;
  clicks.addListener(id => {
    const match = /^metldr\.schedule:task:([^:]+)$/.exec(id);
    if (!match || accepted === false || notificationsOn === false) return;
    const click = ++scheduleClick;
    void clearNotice(id);
    chrome.tabs.query({ active: true, lastFocusedWindow: true }, ([tab]) => {
      if (click !== scheduleClick || accepted === false || notificationsOn === false) return;
      const windowId = tab?.windowId;
      const route = windowId === undefined
        ? { name: match[1], at: Date.now() }
        : { name: match[1], windowId, at: Date.now() };
      // Keep the click gesture for openPanel while the intent waits for the lock.
      void saveScheduleOpen(route, click).catch(() => {});
      if (tab?.id !== undefined && tab.id >= 0) {
        openPanel(tab.id, answer => {
          if (!(answer as { success?: boolean })?.success) void openScheduleTab(route, click);
        });
      } else {
        void openScheduleTab(route, click);
      }
    });
  });
}
registerNotificationClick();
chrome.permissions.onAdded.addListener(added => {
  if (!added.permissions?.includes('notifications')) return;
  registerNotificationClick();
});
chrome.permissions.onRemoved.addListener(removed => {
  if (!removed.permissions?.includes('notifications')) return;
  notificationsOn = false;
  void cancelNotices();
  void chrome.storage.local.get(SCHEDULE_NOTIFICATIONS).then(saved => {
    if (notificationsOn || saved[SCHEDULE_NOTIFICATIONS] !== true) return;
    return chrome.storage.local.set({ [SCHEDULE_NOTIFICATIONS]: false });
  }).catch(() => {});
});

// A run that was due may have waited for a window.
chrome.windows.onCreated.addListener(catchUp);
// Chrome can lose an alarm in a restart or an update.
chrome.runtime.onStartup.addListener(catchUp);
chrome.runtime.onInstalled.addListener(catchUp);

chrome.webNavigation.onBeforeNavigate.addListener(({ tabId, frameId, url }) => {
  if (frameId === 0) void loadWorker().then(() => openrouter_return(tabId, url)).catch(() => {});
}, { url: [{ schemes: ['https'], hostEquals: `${chrome.runtime.id}.chromiumapp.org`, pathEquals: '/openrouter' }] });

async function tabClosed(tabId: number) {
  // A running worker may still be saving the new tab. Its queue orders creation and close.
  if (!worker) {
    const key = 'metldr.openrouter.status';
    const status = (await chrome.storage.session.get(key))[key] as { pending?: boolean; tab: number } | undefined;
    if (!status?.pending || status.tab !== tabId) return;
  }
  await loadWorker();
  await openrouter_return(tabId);
}
chrome.tabs.onRemoved.addListener(tabId => {
  titles.delete(tabId);
  void sessionReady.then(() => {
    if (scheduleTabs.delete(tabId)) void saveScheduleTabs().catch(() => {});
  });
  void tabClosed(tabId).catch(() => {});
});

chrome.omnibox.onInputEntered.addListener(text => {
  chrome.tabs.query({ active: true, lastFocusedWindow: true }, ([tab]) => {
    const tabId = tab?.id;
    if (tabId === undefined || tabId < 0) return;
    // Keep the gesture and reuse an open panel, including its unsent draft.
    chrome.sidePanel.open({ tabId }).then(loadWorker)
      .then(() => address_bar_draft(tabId, text))
      .catch(() => console.error('metldr could not open the address bar draft.'));
  });
});

chrome.commands.onCommand.addListener((command, tab) => {
  if (command === 'stop-all-runs') {
    titles.clear();
    loadWorker().then(stop_all_runs, error => console.error('metldr could not stop its runs.', error));
    return;
  }
  if (command !== 'open-browser-agent' || tab?.id === undefined || tab.id < 0) return;
  // The shortcut's gesture still counts here, so the panel opens without waiting for the module.
  openPanel(tab.id, answer => {
    if (!(answer as { success: boolean }).success) console.error('metldr could not open its panel.', answer);
  });
});

// The side panel opens only while the reader's click still counts, so this never waits for the
// core. The PDF tools' Chat asks for it.
function openPanel(tab: number, respond: (answer: unknown) => void): void {
  chrome.sidePanel.setOptions({ tabId: tab, path: 'chat.html', enabled: true });
  chrome.sidePanel.open({ tabId: tab }).then(
    () => respond({ success: true }),
    (error: Error) => respond({ success: false, error: error.message })
  );
}

chrome.runtime.onMessage.addListener((message, sender, respond) => {
  if (message?.type === 'SCHEDULE_VISIBILITY_QUERY') return false;
  if (message?.type === 'SCHEDULE_NOTIFY_OFF') {
    if (sender.id !== chrome.runtime.id || sender.url !== chrome.runtime.getURL('chat.html')) return false;
    notificationsOn = false;
    void (async () => {
      await Promise.all([cancelNotices(), flushingNotices]);
      if (!notificationsOn) await chrome.permissions.remove({ permissions: ['notifications'] }).catch(() => false);
      respond({ ok: true });
    })();
    return true;
  }
  if (message?.type === 'OPEN_SIDE_PANEL') {
    if (sender.tab?.id === undefined) {
      respond({ success: false, error: 'no tab' });
      return false;
    }
    openPanel(sender.tab.id, respond);
    return true;
  }
  if (message?.type === 'SCHEDULE') {
    // A schedule is the reader's consent: only the chat page may give or change it.
    if (sender.id !== chrome.runtime.id || sender.url !== chrome.runtime.getURL('chat.html')) return false;
    schedules(message.command).then(error => respond({ error }), error => respond({ error: String(error?.message ?? error) }));
    return true;
  }
  // The banner and InboxSDK handle their own messages without the worker module.
  if (typeof message?.type !== 'string' || message.type === 'inboxsdk__injectPageWorld') return false;
  // A type the core does not know answers nothing, as before, so its sender never waits.
  loadWorker().then(() => background_message(message, sender)).then(
    answer => respond(answer),
    (error: Error) => respond({ success: false, error: error.message })
  );
  return true;
});

chrome.sidePanel.setPanelBehavior({ openPanelOnActionClick: true })
  .catch(error => console.error('metldr could not set the side panel behaviour.', error));

// Snapshot open tabs before the worker loads. An update with no pages stays cold.
async function injectOpenTabs(): Promise<void> {
  const tabs = await chrome.tabs.query({ url: ['http://*/*', 'https://*/*', 'file:///*'], discarded: false });
  if (!tabs.length) return;
  await loadWorker();
  await inject_open_tabs(tabs);
}

// Installation can precede the first normal window. Keep the request through a
// worker restart, and serialize window events so only one can open the tab.
let welcomeWork = Promise.resolve();

function openWelcome(install = false): void {
  if (!install && welcomePending === false) return;
  welcomeWork = welcomeWork.then(async () => {
    if (install) {
      welcomePending = true;
      await chrome.storage.session.set({ [WELCOME_KEY]: true }).catch(() => {});
    }
    if (welcomePending === undefined) await sessionReady;
    welcomePending ??= (await chrome.storage.session.get(WELCOME_KEY))[WELCOME_KEY] === true;
    if (!welcomePending) return;

    await loadWorker();
    if (!await ensure_welcome_tab()) return;
    welcomePending = false;
    await chrome.storage.session.remove(WELCOME_KEY);
  }).catch(() => console.error('metldr could not open the welcome page.'));
}

chrome.windows.onCreated.addListener(window => {
  if (window.type === 'normal' && !window.incognito) openWelcome();
});

chrome.runtime.onInstalled.addListener((details) => {
  if (details.reason === 'install') openWelcome(true);
  if (details.reason === 'install' || details.reason === 'update') {
    injectOpenTabs().catch(error => console.error('metldr could not reach the open tabs.', error));
  }
});
