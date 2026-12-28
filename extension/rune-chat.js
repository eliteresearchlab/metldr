import { dictation } from "./dictation.js";
import { taskBridge } from "./tasks.js";
import { capturePage } from "./page-capture.js";

const preview = location.hash.startsWith("#preview");
if (!preview && globalThis.chrome?.runtime?.onMessage) {
  chrome.runtime.onMessage.addListener((message, _sender, respond) => {
    if (message?.type !== "SCHEDULE_VISIBILITY_QUERY" || document.hidden) return false;
    respond({ visible: true });
    return false;
  });
}

// The browser keeps only a random ticket in its history. Only the tab we created
// can redeem it, once, and it receives the revision descriptor, never the bytes.
function openPreview(descriptor) {
  const ticket = crypto.randomUUID();
  const page = chrome.runtime.getURL("chat.html");
  const created = chrome.tabs.create({ url: page + "#preview=" + ticket });
  const expire = () => {
    descriptor = null;
    chrome.runtime.onMessage.removeListener(claim);
    clearTimeout(timer);
  };
  function claim(message, sender, respond) {
    if (message?.preview !== ticket || sender.id !== chrome.runtime.id || sender.frameId !== 0
        || sender.url?.split("#")[0] !== page || !sender.tab) return false;
    created.then(tab => {
      if (!descriptor || tab.id !== sender.tab.id) return respond(null);
      const file = descriptor;
      expire();
      respond(file);
    }, () => respond(null));
    return true;
  }
  const timer = setTimeout(expire, 30_000);
  chrome.runtime.onMessage.addListener(claim);
  created.catch(expire);
  return created;
}

async function showPreview(chat, files, wantFonts) {
  const ticket = location.hash.slice("#preview=".length);
  history.replaceState(null, "", "#preview");
  let expired = false;
  const changed = (changes, area) => {
    if (area !== "local" || !(changes.dataUse || changes["metldr.projects"])) return;
    expired = true;
    const catalog = changes.dataUse ? null : changes["metldr.projects"].newValue;
    chat.invalidate_saved_preview(typeof catalog === "string" ? catalog : null);
  };
  chrome.storage.onChanged.addListener(changed);
  window.addEventListener("pagehide", () => {
    expired = true;
    chrome.storage.onChanged.removeListener(changed);
    chat.stop_saved_preview();
    document.body.replaceChildren();
  }, { once: true });
  const descriptor = ticket && await chrome.runtime.sendMessage({ preview: ticket }).catch(() => null);
  if (!document.querySelector("canvas")) return;
  const thumbnailOnly = (blob, kind) => picture(blob, kind, chat);
  chat.start_saved_preview(files, wantFonts, thumbnailOnly, expired ? null : descriptor || null);
}

function listenForDrafts(chat) {
  if (!globalThis.chrome?.storage?.session) return;
  async function take() {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    if (document.hidden || tab?.id === undefined) return;
    const draft = await chat.address_bar_draft(tab.id);
    if (draft) chat.rune_chat_draft(draft);
  }
  chrome.storage.session.onChanged.addListener(changes => {
    if (Object.values(changes).some(change => change.newValue)) take();
  });
  chrome.tabs.onActivated.addListener(take);
  document.addEventListener("visibilitychange", take);
  take();
}

function listenForSchedule(chat) {
  if (!globalThis.chrome?.storage?.session) return;
  const key = "metldr.scheduleOpen";
  let taking = false;
  async function take() {
    if (taking || document.hidden) return;
    taking = true;
    try {
      const saved = await chrome.storage.session.get(key);
      const open = saved?.[key];
      if (!open || typeof open.name !== "string" || !open.name) return;
      if (typeof open.at === "number" && Date.now() - open.at > 120_000) {
        await chrome.storage.session.remove(key);
        return;
      }
      if (typeof open.windowId === "number") {
        const current = await chrome.windows.getCurrent().catch(() => null);
        if (typeof current?.id === "number" && current.id !== open.windowId) return;
      }
      if (typeof chat.rune_chat_open_schedule !== "function") return;
      await chrome.storage.session.remove(key);
      chat.rune_chat_open_schedule(open.name);
    } catch {} finally {
      taking = false;
    }
  }
  chrome.storage.session.onChanged.addListener(changes => {
    if (changes[key]?.newValue) void take();
  });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) void take();
  });
  void take();
}

// The fonts ship beside the wasm, not inside it. The interface fonts load while the graphics check
// runs; the italics and extended Latin, Greek and Cyrillic wait until the chat has drawn, and the
// fonts for other scripts and symbols, CJK and emoji until it lays out text that needs them.
async function load(url) {
  const response = await fetch(new URL(url, location.href));
  if (!response.ok) throw new Error(`${url} could not load (${response.status})`);
  return response;
}

async function loadFile(name) {
  const response = await load(`/chat/fonts/${name}`);
  return response.arrayBuffer();
}

const loadFiles = names => Promise.all(names.map(loadFile));
const nextFrame = () => new Promise(resolve => requestAnimationFrame(resolve));
const idle = () => new Promise(resolve => requestIdleCallback(resolve, { timeout: 1000 }));

// A font group from the manifest, fetched now and parsed once the page is idle, so the copy into
// the renderer never delays a frame the user is waiting for. Without it the chat still works, so
// a failure is only logged.
async function addGroup(add, group) {
  try {
    const files = await loadFiles((await manifest)[group]);
    await idle();
    add(group, files);
  } catch (error) {
    console.error(`metldr chat could not load its ${group} fonts`, error);
  }
}

// The chat draws with WebGPU, or with WebGL2 where WebGPU has no adapter. Without either, say
// what to change instead of showing the renderer's error. `navigator.gpu` alone is not enough:
// with graphics acceleration off it is there and finds no adapter.
async function canDraw() {
  try {
    if (await navigator.gpu?.requestAdapter()) return true;
  } catch {
    // An adapter request that throws is no adapter.
  }
  try {
    return Boolean(document.createElement("canvas").getContext("webgl2"));
  } catch {
    return false;
  }
}

function explain(detail) {
  // A content grid: the text sits in a 34rem column with a 1rem gutter on narrow panels.
  const note = document.createElement("main");
  note.setAttribute("role", "alert");
  note.style.cssText = "display: grid; grid-template-columns: minmax(1rem, 1fr) min(100% - 2rem, 34rem) minmax(1rem, 1fr); padding-block: 3rem; font: 14px/1.5 system-ui, sans-serif;";
  const title = Object.assign(document.createElement("h1"), { textContent: "metldr cannot draw its chat here" });
  title.style.cssText = "grid-column: 2; margin-block: 0 0.5rem; font-size: 1.25rem; line-height: 1.25; text-wrap: balance;";
  const help = Object.assign(document.createElement("p"), { textContent: "It needs WebGPU or WebGL2. Turn on \u201cUse graphics acceleration when available\u201d in chrome://settings/system, relaunch Chrome, then open metldr again." });
  help.style.cssText = "grid-column: 2; margin: 0; text-wrap: pretty;";
  note.append(title, help);
  document.body.replaceChildren(note);
  if (detail) console.error("metldr chat could not start", detail);
}

// PDFs are read in this page by the PDF module, shared with the PDF tools, loaded the first time
// one is read; the file never crosses to the service worker.
const pdfReader = () => import(/* @vite-ignore */ new URL("/inpage/read-pdf.js", location.href).href);
async function attach(file, chat) {
  if (!file) return;
  try {
    const { readPdf } = await pdfReader();
    chat.rune_chat_attach(file.name, await readPdf(file));
  } catch (error) {
    chat.rune_chat_attach(file.name, "", `${file.name} could not be read as a PDF.`);
    console.error("metldr could not read a PDF", error);
  }
}

// Pinned files can stream directly in the worker without creating and fetching a blob URL.
async function readChatPdf(source, signal) {
  const pdf = await pdfReader();
  return source instanceof Blob ? pdf.readPdf(source, signal) : pdf.readPdfAt(source, signal);
}

// Decode one still frame from a byte-checked raster. Drawing into a new canvas discards
// camera and location metadata. The small RGBA preview is ready for Rune even after a reload.
async function raster(file, type, edge) {
  if (file.size > 16 * 1024 * 1024) throw "Choose a picture no larger than 16 MiB.";
  const url = URL.createObjectURL(file.slice(0, file.size, type));
  const image = new Image();
  try {
    await new Promise((resolve, reject) => {
      image.onload = resolve;
      image.onerror = reject;
      image.src = url;
    });
    const { naturalWidth: w, naturalHeight: h } = image;
    if (w * h > 32_000_000) throw "Choose a picture with at most 32 million pixels.";
    const scale = Math.min(1, edge / Math.max(w, h));
    const width = Math.max(1, Math.round(w * scale));
    const height = Math.max(1, Math.round(h * scale));
    const frame = await createImageBitmap(image, { resizeWidth: width, resizeHeight: height, resizeQuality: "high" });
    return { frame, width, height };
  } finally {
    URL.revokeObjectURL(url);
  }
}

function thumbnail(image, edge) {
  const ctx = new OffscreenCanvas(edge, edge).getContext("2d");
  const ratio = edge / Math.max(image.width, image.height);
  const w = image.width * ratio, h = image.height * ratio;
  ctx.drawImage(image, (edge - w) / 2, (edge - h) / 2, w, h);
  return new Uint8Array(ctx.getImageData(0, 0, edge, edge).data.buffer);
}

async function picture(file, type, chat, budget) {
  const { frame, width, height } = await raster(file, type, budget === undefined ? 160 : 1568);
  try {
    if (budget === undefined) return thumbnail(frame, 160);
    const canvas = document.createElement("canvas");
    const ctx = canvas.getContext("2d");
    // Try a smaller JPEG at the original resolution before losing fine detail.
    for (let factor = 1; factor >= 0.125; factor /= 2) {
      canvas.width = Math.max(1, Math.round(width * factor));
      canvas.height = Math.max(1, Math.round(height * factor));
      ctx.fillStyle = chat.rune_picture_paper();
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      ctx.drawImage(frame, 0, 0, canvas.width, canvas.height);
      for (const quality of [0.88, 0.71, 0.5]) {
        const jpeg = canvas.toDataURL("image/jpeg", quality).split(",")[1];
        if (jpeg.length > budget) continue;
        return { data: jpeg, preview: thumbnail(canvas, 32).toBase64() };
      }
    }
    throw "There is no room for this picture, so remove one or start a new chat.";
  } finally {
    frame.close();
  }
}

function documents(chat) {
  const picker = { type: "file", accept: "application/pdf,.pdf,image/png,image/jpeg,image/webp,image/gif", multiple: true, hidden: true };
  const input = Object.assign(document.createElement("input"), picker);
  let busy = false;
  async function read(files, paste = false) {
    if (!files.length) return;
    const refuse = reason => chat.rune_chat_picture("", "", "", reason);
    if (busy) return refuse("Wait for the pictures to finish loading.");
    if (!chat.rune_picture_loading(true)) return;
    busy = true;
    try {
      const types = await chat.rune_attachment_types(files, paste);
      if (types[0] === "application/pdf") return await attach(files[0], chat);
      const pictures = [];
      let room = chat.rune_picture_room(files.length);
      for (const [index, file] of files.entries()) {
        const budget = Math.floor(room / (files.length - index));
        const image = await picture(file, types[index], chat, budget);
        room -= image.data.length;
        pictures.push({ name: file.name || "Screenshot", ...image });
      }
      // A failed decode leaves the whole selection out of the draft.
      for (const { name, data, preview } of pictures) chat.rune_chat_picture(name, data, preview);
    } catch (error) {
      refuse(typeof error === "string" ? error : "The picture could not be read.");
    } finally {
      busy = false;
      chat.rune_picture_loading(false);
    }
  }
  input.addEventListener("change", () => {
    read([...input.files]);
    input.value = "";
  });
  document.body.append(input);
  window.addEventListener("dragover", event => event.preventDefault());
  window.addEventListener("drop", event => {
    event.preventDefault();
    read([...event.dataTransfer.files]);
  });
  // Spreadsheet cells often include a PNG copy. Leave the whole paste to Rune when there is text.
  window.addEventListener("paste", event => {
    const data = event.clipboardData;
    if (!data?.files.length || event.target !== document.activeElement ||
        !(event.target instanceof HTMLTextAreaElement) || !chat.rune_picture_paste(!!data.getData("text/plain"))) return;
    read([...data.files], true);
  }, true);
  return (blob, kind, attach) => blob
    ? picture(blob, kind, chat, attach ? chat.rune_picture_room(1) : undefined)
    : input.click();
}

// The renderer's glue and the interface fonts load while the graphics check runs, instead of
// after it: the check waits on the GPU process, and the chat needs both anyway. A failed load
// reports itself only once the check has passed.
const glue = import(/* @vite-ignore */ new URL("/chat/rune/metldr_panel.js", location.href).href);
const manifest = load("/chat/fonts/manifest.json").then(response => response.json());
const fonts = manifest.then(({ fonts }) => loadFiles(fonts));
glue.catch(() => {});
fonts.catch(() => {});
if (!(await canDraw())) {
  explain();
} else try {
  const chat = await glue;
  const { default: init, start_rune_chat, stop_rune_chat, add_rune_chat_fonts } = chat;
  const [files] = await Promise.all([fonts, init()]);
  // The chat asks for the other scripts and symbols (about 2.6 MB), the CJK collection (about
  // 19.5 MB) and the colour emoji (about 10.5 MB) only once it lays out text that needs them.
  const wantFonts = group => addGroup(add_rune_chat_fonts, group);
  if (preview) {
    await showPreview(chat, files, wantFonts);
  } else {
    start_rune_chat(capturePage, documents(chat), readChatPdf, files,
      wantFonts, () => listenForDrafts(chat), dictation(chat.rune_chat_dictation),
      taskBridge(chat), () => listenForSchedule(chat), openPreview);
    window.addEventListener("pagehide", stop_rune_chat, { once: true });
  }
  // Two frames in, the chat has drawn; the italics and extended Latin follow.
  nextFrame().then(nextFrame).then(() => addGroup(add_rune_chat_fonts, "fallbacks"));
} catch (error) {
  explain(error);
}
