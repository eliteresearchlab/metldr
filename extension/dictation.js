// Chrome owns the microphone and Web Speech. Each press starts a new session or acts
// on the current one. Late permission grants, recorder events and replies cannot revive it.
export function dictation(report) {
  const Speech = window.SpeechRecognition ?? window.webkitSpeechRecognition;
  const language = navigator.language;
  const pack = { langs: [language], processLocally: true };
  const release = stream => stream?.getTracks().forEach(track => track.stop());
  let current;

  function show(session, event, detail = "") {
    queueMicrotask(() => report(session.id, event, detail));
  }

  function finish(session, event = "cancel", detail) {
    if (current !== session) return;
    current = undefined;
    clearTimeout(session.timer);
    session.port?.disconnect();
    session.speech?.abort();
    release(session.stream);
    show(session, event, detail);
  }

  function deadline(session, ms, action) {
    clearTimeout(session.timer);
    session.timer = setTimeout(() => {
      if (current === session) action();
    }, ms);
  }

  function gateway(session, request) {
    return new Promise((resolve, reject) => {
      const port = session.port = chrome.runtime.connect({ name: "metldr-gateway" });
      port.onDisconnect.addListener(() => reject());
      port.onMessage.addListener(reply => {
        port.disconnect();
        session.port = undefined;
        resolve(reply);
      });
      port.postMessage({ id: 1, ...request });
    });
  }

  async function start(session) {
    const local = Speech?.available && "processLocally" in Speech.prototype;
    const status = local ? await Promise.race([
      Speech.available(pack).catch(() => "unavailable"),
      new Promise(resolve => setTimeout(() => resolve("unavailable"), 3000)),
    ]) : "unavailable";
    if (current !== session) return;
    if (status === "available") return record(session);
    return fallback(session, status);
  }

  async function fallback(session, status) {
    session.speech = undefined;
    show(session, "checking");
    deadline(session, 5000, () => finish(session, "error", "The dictation check timed out. Try again."));
    const offer = await gateway(session, { op: "dictation" }).catch(() => ({}));
    if (current !== session) return;
    clearTimeout(session.timer);
    const install = status === "downloadable" && Speech.install;
    if (offer.route || install) {
      session.offer = offer;
      show(session, install ? "pack" : "offer", offer.name);
    } else {
      finish(session, "error", status === "downloading"
        ? "Chrome is downloading speech recognition. Try again in a moment."
        : "No speech pack is available here, so add an OpenAI or Groq key in Settings.");
    }
  }

  async function record(session) {
    deadline(session, 30_000, () => finish(session, "error", "Dictation timed out. Try again."));
    const permission = await navigator.permissions.query({ name: "microphone" });
    if (current !== session) return;
    if (permission.state === "denied") return finish(session, "denied");
    if (permission.state === "prompt") {
      // A side panel cannot reliably present Chrome's permission bubble. Use a regular
      // extension tab of the same origin and release its stream immediately.
      clearTimeout(session.timer);
      session.waitingForPermission = true;
      const tab = await chrome.tabs.create({ url: chrome.runtime.getURL("microphone.html") });
      if (current !== session) return chrome.tabs.remove(tab.id);
      show(session, "permission");
      const closed = id => {
        if (id !== tab.id) return;
        permission.onchange = null;
        chrome.tabs.onRemoved.removeListener(closed);
        if (permission.state === "denied") finish(session, "denied");
        else finish(session, "error", permission.state === "granted"
          ? "Microphone ready. Press the microphone to dictate."
          : "Allow microphone access in Chrome, then try again.");
      };
      chrome.tabs.onRemoved.addListener(closed);
      permission.onchange = () => {
        if (permission.state === "denied") {
          session.close();
          finish(session, "denied");
        }
      };
      session.close = () => {
        permission.onchange = null;
        chrome.tabs.onRemoved.removeListener(closed);
        chrome.tabs.get(tab.id).then(open => {
          if (open.url === chrome.runtime.getURL("microphone.html")) return chrome.tabs.remove(tab.id);
        }).catch(() => {});
      };
      return;
    }
    if (session.offer) {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      if (current !== session) return release(stream);
      session.stream = stream;
      const recorder = session.recorder = new MediaRecorder(stream, {
        mimeType: "audio/webm;codecs=opus", audioBitsPerSecond: 32000,
      });
      recorder.onerror = () => finish(session, "error", "Check your microphone and try again.");
      recorder.ondataavailable = async ({ data }) => {
        if (current !== session || !session.stopped) return;
        try {
          const audio = (await data.bytes()).toBase64();
          if (current !== session) return;
          const { route, endpoint, model } = session.offer;
          const reply = await gateway(session, {
            op: "transcribe", route, endpoint, model, audio, language: language.split("-")[0],
          });
          finish(session, reply.ok ? "text" : "error", reply.ok ? reply.text : reply.error);
        } catch {
          finish(session, "error", "Transcription failed. Try again.");
        }
      };
      recorder.onstop = () => {
        if (!session.stopped) finish(session, "error", "The microphone disconnected. Try again.");
      };
      recorder.start();
    } else {
      const speech = session.speech = new Speech();
      speech.processLocally = true;
      if (!speech.processLocally) return fallback(session, "unavailable");
      speech.lang = language;
      speech.continuous = true;
      let text = "";
      speech.onresult = ({ results, resultIndex }) => {
        for (let i = resultIndex; i < results.length; i++) {
          if (results[i].isFinal) text += " " + results[i][0].transcript.trim();
        }
      };
      speech.onerror = ({ error }) => {
        if (current !== session) return;
        if (text.trim() || error === "no-speech") finish(session, "text", text);
        else if (error === "not-allowed") finish(session, "denied");
        else if (error === "language-not-supported" || error === "service-not-allowed") {
          speech.onend = null;
          fallback(session, "unavailable");
        }
        else finish(session, "error", "Chrome couldn’t recognize speech on this device. Try again.");
      };
      speech.onend = () => finish(session, "text", text);
      speech.start();
    }
    show(session, "recording", session.offer ? `with ${session.offer.name}` : "on this device");
    deadline(session, 60_000, () => stop(session));
  }

  function stop(session) {
    session.stopped = true;
    show(session, "processing");
    deadline(session, 25_000, () => finish(session, "error", "Transcription timed out. Try again."));
    if (session.speech) session.speech.stop();
    else if (session.recorder?.state !== "recording") finish(session, "error", "The microphone disconnected. Try again.");
    else {
      session.recorder.stop();
      release(session.stream);
    }
  }

  function cancel() {
    if (current) {
      current.close?.();
      finish(current);
    }
  }
  window.addEventListener("keydown", event => {
    if (event.key === "Escape") cancel();
  }, true);
  window.addEventListener("pagehide", cancel);
  document.addEventListener("visibilitychange", () => {
    if (document.hidden && !current?.waitingForPermission) cancel();
  });

  return async (action, id) => {
    if (action === "cancel") return cancel();
    if (action === "start" || action === "settings") {
      cancel();
      current = { id };
    }
    const session = current;
    if (session?.id !== id) return;
    try {
      if (action === "start") await start(session);
      if (action === "stop") stop(session);
      if (action === "record" && session.offer?.route) await record(session);
      if (action === "install") {
        const ready = await Speech.install(pack);
        finish(session, "error", ready ? "Speech pack ready. Press the microphone to dictate."
          : "Chrome couldn’t install the speech pack. Try again.");
      }
      if (action === "settings") {
        await chrome.tabs.create({ url: "chrome://settings/content/siteDetails?site=" + encodeURIComponent(location.origin) });
        finish(session);
      }
    } catch (error) {
      if (error?.name === "NotAllowedError") finish(session, "denied");
      else finish(session, "error", "Check your microphone and try again.");
    }
  };
}
