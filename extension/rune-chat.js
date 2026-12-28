import { dictation } from "./dictation.js";
import { taskBridge } from "./tasks.js";
import { capturePage } from "./page-capture.js";
import { addressBarDraft } from "../src/omnibox";

function listenForDrafts(chat) {
  if (!globalThis.chrome?.storage?.session) return;
  async function take() {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    if (document.hidden || tab?.id === undefined) return;
    const draft = await addressBarDraft(tab.id);
    if (draft) chat.rune_chat_draft(draft);
  }
  chrome.storage.session.onChanged.addListener(changes => {
    if (Object.values(changes).some(change => change.newValue)) take();
  });
  chrome.tabs.onActivated.addListener(take);
  document.addEventListener("visibilitychange", take);
  take();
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
    chat.rune_chat_attach(file.name, await readPdf(new Uint8Array(await file.arrayBuffer())));
  } catch (error) {
    chat.rune_chat_attach(file.name, "", `${file.name} could not be read as a PDF.`);
    console.error("metldr could not read a PDF", error);
  }
}

// The PDF a tab shows, for the chat about it.
const readTabPdf = async url => (await pdfReader()).readPdfAt(url);

const PICTURE_TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"];

// Decode one still frame from a byte-checked raster. Drawing into a new canvas discards
// camera and location metadata. The small RGBA preview is ready for Rune even after a reload.
async function raster(file, type) {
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
    const scale = Math.min(1, 1568 / Math.max(w, h));
    const width = Math.max(1, Math.round(w * scale));
    const height = Math.max(1, Math.round(h * scale));
    const frame = await createImageBitmap(image, { resizeWidth: width, resizeHeight: height, resizeQuality: "high" });
    return { frame, width, height };
  } finally {
    URL.revokeObjectURL(url);
  }
}

async function picture(file, type, chat, budget) {
  const { frame, width, height } = await raster(file, type);
  try {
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
        const thumb = new OffscreenCanvas(32, 32).getContext("2d");
        const ratio = 32 / Math.max(width, height);
        const x = width * ratio, y = height * ratio;
        thumb.drawImage(canvas, (32 - x) / 2, (32 - y) / 2, x, y);
        const rgba = thumb.getImageData(0, 0, 32, 32).data;
        return { data: jpeg, preview: new Uint8Array(rgba.buffer).toBase64() };
      }
    }
    throw "There is no room for this picture, so remove one or start a new chat.";
  } finally {
    frame.close();
  }
}

async function preview(file, type) {
  const { frame, width, height } = await raster(file, type);
  try {
    const canvas = new OffscreenCanvas(160, 160);
    const ctx = canvas.getContext("2d");
    const scale = Math.min(160 / width, 160 / height);
    const w = width * scale;
    const h = height * scale;
    ctx.clearRect(0, 0, 160, 160);
    ctx.drawImage(frame, (160 - w) / 2, (160 - h) / 2, w, h);
    const rgba = ctx.getImageData(0, 0, 160, 160).data;
    return new Uint8Array(rgba.buffer);
  } finally {
    frame.close();
  }
}

async function projectPicture(blob, kind, attach, chat) {
  if (!(blob instanceof Blob) || !PICTURE_TYPES.includes(kind)) {
    throw "Choose a PNG, JPEG, WebP or GIF picture.";
  }
  if (blob.size > 16 * 1024 * 1024) throw "Choose a picture no larger than 16 MiB.";
  return attach ? picture(blob, kind, chat, chat.rune_picture_room(1)) : preview(blob, kind);
}

function documents(chat) {
  const picker = { type: "file", accept: "application/pdf,.pdf,image/png,image/jpeg,image/webp,image/gif", multiple: true, hidden: true };
  const input = Object.assign(document.createElement("input"), picker);
  let busy = false;
  async function read(files, paste = false) {
    if (!files.length) return;
    const refuse = reason => chat.rune_chat_picture("", "", "", reason);
    if (busy) return refuse("Wait for the pictures to finish loading.");
    if (files.length > 4) return refuse("Attach up to four pictures at a time.");
    if (!chat.rune_picture_loading(true)) return;
    busy = true;
    try {
      let room = chat.rune_picture_room(files.length);
      for (const [index, file] of files.entries()) {
        const type = chat.rune_picture_type(new Uint8Array(await file.slice(0, 12).arrayBuffer()));
        const pdf = type === "application/pdf" || (!type && (file.type === "application/pdf" || /\.pdf$/i.test(file.name)));
        if (!paste && pdf) {
          if (files.length !== 1) return refuse("Choose one PDF by itself.");
          await attach(file, chat);
        } else if (type.startsWith("image/")) {
          const remaining = files.length - index;
          const result = await picture(file, type, chat, Math.floor(room / remaining));
          chat.rune_chat_picture(file.name || "Screenshot", result.data, result.preview);
          room -= result.data.length;
        } else {
          refuse("Choose a PNG, JPEG, WebP or GIF picture.");
        }
      }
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
  return (...args) => {
    if (args.length === 0) return input.click();
    const [blob, kind, attach] = args;
    return projectPicture(blob, kind, attach, chat);
  };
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
  start_rune_chat(capturePage, documents(chat), readTabPdf, files,
    group => addGroup(add_rune_chat_fonts, group), () => listenForDrafts(chat), dictation(chat.rune_chat_dictation), taskBridge(chat));
  window.addEventListener("pagehide", stop_rune_chat, { once: true });
  // Two frames in, the chat has drawn; the italics and extended Latin follow.
  nextFrame().then(nextFrame).then(() => addGroup(add_rune_chat_fonts, "fallbacks"));
} catch (error) {
  explain(error);
}
