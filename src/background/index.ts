import '@inboxsdk/core/background';
import initWorker, { accept_panel, address_bar_draft, background_message, gateway_accept, openrouter_return, schedule, stop_all_runs } from '../../crates/metldr-panel/pkg/metldr_panel';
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
const scheduleTabsReady = chrome.storage.session.get(SCHEDULE_TABS).then(saved => {
  const ids = saved[SCHEDULE_TABS];
  if (Array.isArray(ids)) for (const id of ids) if (Number.isInteger(id)) scheduleTabs.add(id);
  return true;
}).catch(() => false);
const saveScheduleTabs = () => chrome.storage.session.set({ [SCHEDULE_TABS]: [...scheduleTabs] });
let inTab: ReturnType<typeof taskBridge> | undefined;
let answered: ((event?: string) => void) | undefined;

async function ownScheduleTab(id: number) {
  if (!await scheduleTabsReady) throw Error('Could not check schedule tabs.');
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
const titles = new Map<number, { url: string; title: string }>();
let reporting = false;
let titleUrls: Set<string> | undefined;

type StoredRun = { due?: unknown; outcome?: unknown };
type StoredTitle = { pending?: { at?: unknown; version?: unknown } | null };
type StoredSchedule = { task?: { name?: unknown }; title?: StoredTitle | null; runs?: StoredRun[] | null };
const noticeWanted = new Map<string, string | null>();
let notificationsOn: boolean | undefined;
let flushingNotices = false;

function scheduleList(value: unknown): StoredSchedule[] | null {
  try {
    const parsed = typeof value === 'string' ? JSON.parse(value) : value;
    return Array.isArray(parsed) ? parsed as StoredSchedule[] : null;
  } catch {
    return null;
  }
}

function scheduleMap(list: StoredSchedule[]): Map<string, StoredSchedule> {
  const map = new Map<string, StoredSchedule>();
  for (const schedule of list) {
    const name = schedule?.task?.name;
    if (typeof name === 'string' && name) map.set(name, schedule);
  }
  return map;
}

function noticeId(name: string): string {
  return `${SCHEDULE_NOTICE_PREFIX}task:${name}`;
}

function noticeText(notice: string): string {
  if (notice === 'pending') return 'A schedule is waiting for your approval.';
  switch (notice) {
    case 'Done': return 'A scheduled task finished.';
    case 'Failed': return 'A scheduled task failed.';
    case 'Stopped': return 'A scheduled task stopped.';
    case 'Missed': return 'A scheduled task was missed.';
    case 'Skipped': return 'A scheduled task was skipped.';
    default: return 'A scheduled task updated.';
  }
}

async function notificationsAllowed(): Promise<boolean> {
  try {
    return await chrome.permissions.contains({ permissions: ['notifications'] });
  } catch {
    return false;
  }
}

// A result can wake the worker before its first storage read completes.
const noticePreference = chrome.storage.local.get(SCHEDULE_NOTIFICATIONS).then(saved => {
  notificationsOn ??= saved[SCHEDULE_NOTIFICATIONS] === true;
}, () => { notificationsOn ??= false; });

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

async function flushNotices(): Promise<void> {
  if (flushingNotices) return;
  flushingNotices = true;
  try {
    await noticePreference;
    while (noticeWanted.size) {
      const batch = [...noticeWanted];
      noticeWanted.clear();
      for (const [name, notice] of batch) {
        const id = noticeId(name);
        if (notice === null) {
          await clearNotice(id);
          continue;
        }
        if (!notificationsOn || !await notificationsAllowed() || !chrome.notifications) {
          await clearNotice(id);
          continue;
        }
        if (noticeWanted.has(name)) continue;
        if (await schedulePanelVisible()) {
          await clearNotice(id);
          continue;
        }
        if (!notificationsOn || noticeWanted.has(name)) continue;
        registerNotificationClick();
        await chrome.notifications.create(id, {
          type: 'basic',
          iconUrl: chrome.runtime.getURL('icon-128.png'),
          title: 'metldr',
          message: noticeText(notice),
        }).catch(() => '');
      }
    }
  } finally {
    flushingNotices = false;
  }
}

function scheduleNotices(oldValue: unknown, newValue: unknown): void {
  if (notificationsOn === false) return;
  const previous = scheduleList(oldValue);
  const next = scheduleList(newValue);
  if (!previous || !next) return;
  const before = scheduleMap(previous);
  const after = scheduleMap(next);
  for (const [name, old] of before) {
    const schedule = after.get(name);
    if (!schedule) {
      noticeWanted.set(name, null);
      continue;
    }
    const oldPending = old.title?.pending;
    const pending = schedule.title?.pending;
    // Trimming history can uncover an earlier result. Never announce it again.
    const first = schedule.runs?.[0];
    const result = first && !old.runs?.some(run => run.due === first.due && run.outcome === first.outcome);
    const pendingNew = pending && (!oldPending || pending.at !== oldPending.at || pending.version !== oldPending.version);
    if (!pendingNew && !result && !(oldPending && !pending)) continue;
    noticeWanted.set(name, pending ? 'pending' : result ? String(first?.outcome ?? '') : null);
  }
  if (noticeWanted.size) void flushNotices();
}

chrome.storage.local.onChanged.addListener(changes => {
  if (changes[SCHEDULES]) {
    titleUrls = undefined;
    scheduleNotices(changes[SCHEDULES].oldValue, changes[SCHEDULES].newValue);
  }
  const setting = changes[SCHEDULE_NOTIFICATIONS];
  if (setting) {
    notificationsOn = setting.newValue === true;
    if (notificationsOn) {
      registerNotificationClick();
    } else {
      noticeWanted.clear();
      void clearScheduleNotifications();
    }
  }
});
async function reportTitles() {
  reporting = true;
  try {
    if (!await scheduleTabsReady) return;
    for (const [id, update] of titles) {
      if (scheduleTabs.has(id)) {
        titles.delete(id);
        continue;
      }
      if (!titleUrls) {
        const stored = (await chrome.storage.local.get(SCHEDULES))[SCHEDULES];
        const list = typeof stored === 'string' ? JSON.parse(stored) : [];
        titleUrls = new Set<string>();
        if (Array.isArray(list)) {
          for (const item of list) {
            if (item?.title && item.paused == null && typeof item.task?.url === 'string') titleUrls.add(item.task.url);
          }
        }
      }
      const watched = titleUrls.has(update.url);
      if (watched) await loadWorker();
      if (titles.get(id) !== update) continue;
      titles.delete(id);
      if (!watched) continue;
      await schedule(runStep, JSON.stringify({ op: 'title', ...update }));
    }
  } finally {
    titles.clear();
    reporting = false;
  }
}
chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  if (changeInfo.url) titles.delete(tabId);
  if (tab.incognito || !tab.url || typeof changeInfo.title !== 'string' || scheduleTabs.has(tabId)) return;
  if (titleUrls && !titleUrls.has(tab.url)) return;
  // Move a newer update behind other tabs, including when this tab is being checked.
  titles.delete(tabId);
  titles.set(tabId, { url: tab.url, title: changeInfo.title });
  if (!reporting) void reportTitles().catch(() =>
    console.error('metldr could not check a page title trigger.'));
});

type ScheduleOpen = { name: string; windowId?: number; at: number };
let scheduleClick = 0;

async function saveScheduleOpen(route: ScheduleOpen, fallback?: number): Promise<void> {
  await navigator.locks.request(SCHEDULE_OPEN, async () => {
    if (fallback !== undefined) {
      // The original click may have been consumed or replaced while the tab opened.
      const saved = (await chrome.storage.session.get(SCHEDULE_OPEN))[SCHEDULE_OPEN] as ScheduleOpen | undefined;
      if (!saved || saved.at !== route.at || saved.name !== route.name || saved.windowId !== route.windowId) return;
      route = { ...route, windowId: fallback };
    }
    await chrome.storage.session.set({ [SCHEDULE_OPEN]: route });
  });
}

async function openScheduleTab(route: ScheduleOpen, click: number): Promise<void> {
  if (click !== scheduleClick) return;
  const { windowId } = route;
  const url = chrome.runtime.getURL('chat.html');
  let opened = windowId !== undefined
    ? await chrome.tabs.create({ url, active: true, windowId }).catch(() => undefined)
    : await chrome.tabs.create({ url, active: true }).catch(() => undefined);
  if (!opened && windowId !== undefined) {
    opened = await chrome.tabs.create({ url, active: true }).catch(() => undefined);
  }
  if (click === scheduleClick && opened && opened.windowId !== windowId) {
    await saveScheduleOpen(route, opened.windowId).catch(() => {});
  }
}

// A notification click is a fresh gesture: open the schedule view, never run the task.
let notificationClickRegistered = false;
function registerNotificationClick(): void {
  if (notificationClickRegistered || !chrome.notifications || !chrome.notifications.onClicked) return;
  notificationClickRegistered = true;
  chrome.notifications.onClicked.addListener(id => {
    const match = /^metldr\.schedule:task:([^:]+)$/.exec(id);
    if (!match) return;
    const click = ++scheduleClick;
    void chrome.notifications.clear(id).catch(() => false);
    chrome.tabs.query({ active: true, lastFocusedWindow: true }, ([tab]) => {
      if (click !== scheduleClick) return;
      const windowId = tab?.windowId;
      const route = windowId === undefined
        ? { name: match[1], at: Date.now() }
        : { name: match[1], windowId, at: Date.now() };
      // Keep the click gesture for openPanel while the intent waits for the lock.
      void saveScheduleOpen(route).catch(() => {});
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
  noticeWanted.clear();
  void clearScheduleNotifications();
  void chrome.storage.local.get(SCHEDULE_NOTIFICATIONS).then(saved => {
    if (saved[SCHEDULE_NOTIFICATIONS] === true) return chrome.storage.local.set({ [SCHEDULE_NOTIFICATIONS]: false });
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
  void scheduleTabsReady.then(() => {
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
    noticeWanted.clear();
    void (async () => {
      await clearScheduleNotifications();
      await chrome.permissions.remove({ permissions: ['notifications'] }).catch(() => false);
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

// Tabs open before an install or update have no content script of this version: each gets the
// one its page would load (Gmail's or every other page's).
async function injectOpenTabs(): Promise<void> {
  const tabs = await chrome.tabs.query({ url: ['http://*/*', 'https://*/*', 'file:///*'] });
  for (const tab of tabs) {
    if (tab.id === undefined || tab.discarded) continue;
    const gmail = tab.url?.startsWith('https://mail.google.com/') === true;
    void chrome.scripting.executeScript({ target: { tabId: tab.id }, files: [gmail ? 'gmail.js' : 'content.js'] })
      .catch(() => undefined);
  }
}

// Installation can precede the first normal window. Keep the request through a
// worker restart, and serialize window events so only one can open the tab.
const WELCOME_KEY = 'metldr.welcomePending';
let welcomePending: boolean | undefined;
let welcomeWork = Promise.resolve();

function openWelcome(install = false): void {
  if (!install && welcomePending === false) return;
  welcomeWork = welcomeWork.then(async () => {
    if (install) {
      welcomePending = true;
      await chrome.storage.session.set({ [WELCOME_KEY]: true }).catch(() => {});
    }
    welcomePending ??= (await chrome.storage.session.get(WELCOME_KEY))[WELCOME_KEY] === true;
    if (!welcomePending) return;

    const windows = await chrome.windows.getAll({ windowTypes: ['normal'] });
    const target = windows.find(w => w.focused && !w.incognito) ?? windows.find(w => !w.incognito);
    if (target?.id === undefined) return;

    const url = chrome.runtime.getURL('welcome.html');
    if (!(await chrome.tabs.query({ url })).length) {
      await chrome.tabs.create({ windowId: target.id, url });
    }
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
