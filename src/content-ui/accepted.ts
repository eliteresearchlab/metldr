// Whether the reader accepted how metldr uses their data (`data_use.rs`, which asks). Nothing on a
// page starts before that; a page already open starts when they accept.
const VERSION = 1

export async function onceAccepted(start: () => void): Promise<void> {
  const kept = await chrome.storage.local.get('dataUse') as { dataUse?: number }
  if (kept.dataUse === VERSION) return start()
  chrome.storage.onChanged.addListener(function changed(changes, area) {
    if (area !== 'local' || changes.dataUse?.newValue !== VERSION) return
    chrome.storage.onChanged.removeListener(changed)
    start()
  })
}
