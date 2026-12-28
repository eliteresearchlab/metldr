import '@inboxsdk/core/background';
import initWorker, { accept_panel, append_prompt, background_message, gateway_accept, openrouter_return, stop_all_runs } from '../../crates/metldr-panel/pkg/metldr_panel';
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
chrome.tabs.onRemoved.addListener(tabId => void tabClosed(tabId).catch(() => {}));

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
  if (message?.type === 'OPEN_SIDE_PANEL') {
    if (sender.tab?.id === undefined) {
      respond({ success: false, error: 'no tab' });
      return false;
    }
    openPanel(sender.tab.id, respond);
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
