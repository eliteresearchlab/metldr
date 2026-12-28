import '@inboxsdk/core/background';
import initWorker, { accept_panel, append_prompt, background_message, gateway_accept, openrouter_return, schedule, stop_all_runs } from '../../crates/metldr-panel/pkg/metldr_panel';
import { taskBridge } from '../../extension/tasks.js';
import { addressBarDraft } from '../omnibox';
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
// command one answer. Calling without a command stops the tab and releases a pending wait.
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
let answered: (event: string) => void = () => {};
const inTab = taskBridge({ rune_task: (_, event) => answered(event) }, async id => {
  if (!await scheduleTabsReady) throw Error('Could not check schedule tabs.');
  scheduleTabs.add(id);
  await saveScheduleTabs();
});
function runStep(command?: string) {
  if (command === undefined) {
    inTab('{"stop":true}');
    answered('{}');
    return;
  }
  return new Promise<string>(resolve => {
    const timer = setTimeout(resolve, 25_000, '{"error":"The page did not answer.","lost":true}');
    answered = event => {
      clearTimeout(timer);
      resolve(event);
    };
    inTab(command);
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

type StoredRun = { due?: unknown; outcome?: unknown; why?: unknown };
type StoredTitle = { pending?: { at?: unknown; version?: unknown } | null };
type StoredSchedule = { task?: { name?: unknown }; title?: StoredTitle | null; runs?: StoredRun[] | null };
type ScheduleNotice =
  | { kind: 'pending'; name: string; at: unknown; version: unknown }
  | { kind: 'result'; name: string; run: StoredRun };
let noticeSerial = 0;
let noticeQueue = Promise.resolve();

function scheduleList(value: unknown): StoredSchedule[] | null {
  try {
    const parsed = typeof value === 'string' ? JSON.parse(value) : value;
    return Array.isArray(parsed) ? parsed as StoredSchedule[] : null;
  } catch {
    return null;
  }
}

function scheduleRunKey(run: StoredRun): string {
  return JSON.stringify([run?.due ?? null, run?.outcome ?? '', run?.why ?? '']);
}

function addedRunRecords(previous: StoredRun[], next: StoredRun[]): StoredRun[] {
  const old = new Map<string, number>();
  for (const run of previous) {
    const key = scheduleRunKey(run);
    old.set(key, (old.get(key) ?? 0) + 1);
  }
  const added: StoredRun[] = [];
  for (const run of next) {
    const key = scheduleRunKey(run);
    const count = old.get(key) ?? 0;
    if (count > 0) old.set(key, count - 1);
    else added.push(run);
  }
  return added;
}

function pendingNoticeId(name: string, at: unknown, version: unknown): string {
  return `${SCHEDULE_NOTICE_PREFIX}pending:${name}:${String(at)}:${String(version)}`;
}

function resultNoticeId(name: string, run: StoredRun): string {
  return `${SCHEDULE_NOTICE_PREFIX}result:${name}:${String(run.due)}:${String(run.outcome)}:${Date.now()}:${++noticeSerial}`;
}

function noticeMessage(notice: ScheduleNotice): string {
  if (notice.kind === 'pending') return 'A schedule is waiting for your approval.';
  switch (notice.run.outcome) {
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

async function notificationsEnabled(): Promise<boolean> {
  try {
    if ((await chrome.storage.local.get(SCHEDULE_NOTIFICATIONS))[SCHEDULE_NOTIFICATIONS] !== true) return false;
  } catch {
    return false;
  }
  return notificationsAllowed();
}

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
  if (!await notificationsAllowed() || !chrome.notifications) return;
  try {
    const all = await chrome.notifications.getAll();
    await Promise.all(Object.keys(all).filter(id => id.startsWith(SCHEDULE_NOTICE_PREFIX)).map(clearNotice));
  } catch {}
}

async function showScheduleNotices(notices: ScheduleNotice[]): Promise<void> {
  if (!notices.length || !await notificationsEnabled() || !chrome.notifications) return;
  if (await schedulePanelVisible()) return;
  registerNotificationClick();
  for (const notice of notices) {
    const id = notice.kind === 'pending'
      ? pendingNoticeId(notice.name, notice.at, notice.version)
      : resultNoticeId(notice.name, notice.run);
    await chrome.notifications.create(id, {
      type: 'basic',
      iconUrl: chrome.runtime.getURL('icon-128.png'),
      title: 'metldr',
      message: noticeMessage(notice),
    }).catch(() => '');
  }
}

async function scheduleChanged(oldValue: unknown, newValue: unknown): Promise<void> {
  const previous = scheduleList(oldValue);
  const next = scheduleList(newValue);
  if (!previous || !next) return;
  const before = new Map<string, StoredSchedule>();
  for (const schedule of previous) {
    const name = schedule?.task?.name;
    if (typeof name === 'string' && name) before.set(name, schedule);
  }
  const after = new Map<string, StoredSchedule>();
  for (const schedule of next) {
    const name = schedule?.task?.name;
    if (typeof name === 'string' && name) after.set(name, schedule);
  }
  const notices: ScheduleNotice[] = [];
  const cleared: Promise<boolean>[] = [];
  for (const [name, schedule] of before) {
    const oldPending = schedule.title?.pending;
    const scheduleNext = after.get(name);
    const newPending = scheduleNext?.title?.pending;
    if (oldPending && (!newPending || oldPending.at !== newPending.at || oldPending.version !== newPending.version)) {
      cleared.push(clearNotice(pendingNoticeId(name, oldPending.at, oldPending.version)));
    }
    if (!scheduleNext) continue;
    const pending = scheduleNext.title?.pending;
    if (pending && (!oldPending || pending.at !== oldPending.at || pending.version !== oldPending.version)) {
      notices.push({ kind: 'pending', name, at: pending.at, version: pending.version });
    }
    const added = addedRunRecords(
      Array.isArray(schedule.runs) ? schedule.runs : [],
      Array.isArray(scheduleNext.runs) ? scheduleNext.runs : [],
    );
    for (const run of added) notices.push({ kind: 'result', name, run });
  }
  if (!notices.length && !cleared.length) return;
  if (cleared.length) await Promise.all(cleared);
  if (notices.length) await showScheduleNotices(notices);
}

function queueScheduleNotices(oldValue: unknown, newValue: unknown): void {
  noticeQueue = noticeQueue.then(() => scheduleChanged(oldValue, newValue)).catch(() =>
    console.error('metldr could not show a schedule notification.'));
}

chrome.storage.local.onChanged.addListener(changes => {
  if (changes[SCHEDULES]) {
    titleUrls = undefined;
    queueScheduleNotices(changes[SCHEDULES].oldValue, changes[SCHEDULES].newValue);
  }
  if (changes[SCHEDULE_NOTIFICATIONS]?.newValue === true) registerNotificationClick();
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

async function openScheduleTab(name: string, windowId?: number): Promise<void> {
  const url = chrome.runtime.getURL('chat.html');
  let opened = windowId !== undefined
    ? await chrome.tabs.create({ url, active: true, windowId }).catch(() => undefined)
    : await chrome.tabs.create({ url, active: true }).catch(() => undefined);
  if (!opened && windowId !== undefined) {
    opened = await chrome.tabs.create({ url, active: true }).catch(() => undefined);
  }
  if (opened && opened.windowId !== windowId) {
    await chrome.storage.session.set({
      [SCHEDULE_OPEN]: { name, windowId: opened.windowId, at: Date.now() },
    }).catch(() => {});
  }
}

// A notification click is a fresh gesture: open the schedule view, never run the task.
let notificationClickRegistered = false;
function registerNotificationClick(): void {
  if (notificationClickRegistered || !chrome.notifications || !chrome.notifications.onClicked) return;
  notificationClickRegistered = true;
  chrome.notifications.onClicked.addListener(id => {
    const match = /^metldr\.schedule:(?:pending|result):([^:]+):/.exec(id);
    if (!match) return;
    void chrome.notifications.clear(id).catch(() => false);
    chrome.tabs.query({ active: true, lastFocusedWindow: true }, ([tab]) => {
      const windowId = tab?.windowId;
      const route = windowId === undefined
        ? { name: match[1], at: Date.now() }
        : { name: match[1], windowId, at: Date.now() };
      void chrome.storage.session.set({ [SCHEDULE_OPEN]: route }).catch(() => {});
      if (tab?.id !== undefined && tab.id >= 0) {
        openPanel(tab.id, answer => {
          if (!(answer as { success?: boolean })?.success) void openScheduleTab(match[1], windowId);
        });
      } else {
        void openScheduleTab(match[1], windowId);
      }
    });
  });
}
registerNotificationClick();
chrome.permissions.onAdded.addListener(added => {
  if (added.permissions?.includes('notifications')) registerNotificationClick();
});
void chrome.permissions.contains({ permissions: ['notifications'] }).then(async granted => {
  if (granted) {
    registerNotificationClick();
    return;
  }
  const saved = await chrome.storage.local.get(SCHEDULE_NOTIFICATIONS);
  if (saved[SCHEDULE_NOTIFICATIONS] === true) {
    await chrome.storage.local.set({ [SCHEDULE_NOTIFICATIONS]: false });
  }
}).catch(() => {});
chrome.permissions.onRemoved.addListener(removed => {
  if (!removed.permissions?.includes('notifications')) return;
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
      .then(() => addressBarDraft(tabId, draft => append_prompt(draft, text)))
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
  await Promise.all(tabs.map(tab => {
    if (tab.id === undefined || tab.discarded) return undefined;
    const gmail = tab.url?.startsWith('https://mail.google.com/') === true;
    return chrome.scripting.executeScript({ target: { tabId: tab.id }, files: [gmail ? 'gmail.js' : 'content.js'] })
      .catch(() => undefined);
  }));
}

chrome.runtime.onInstalled.addListener((details) => {
  if (details.reason === 'install') {
    chrome.tabs.create({ url: chrome.runtime.getURL('welcome.html') });
  }
  if (details.reason === 'install' || details.reason === 'update') {
    injectOpenTabs().catch(error => console.error('metldr could not reach the open tabs.', error));
  }
});
