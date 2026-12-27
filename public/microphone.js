// A reopened tab must never start a microphone, even if Chrome remembers a grant.
const allow = document.querySelector("button");
allow.addEventListener("click", async () => {
  allow.disabled = true;
  try {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    for (const track of stream.getTracks()) track.stop();
    window.close();
  } catch (error) {
    document.querySelector("p").textContent = error.name === "NotAllowedError"
      ? "Allow microphone access for metldr in Chrome’s site settings, then try again."
      : "Connect a microphone, close any app using it, then try again.";
    allow.disabled = false;
  }
});
