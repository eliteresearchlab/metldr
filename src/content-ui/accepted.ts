// Whether the reader accepted how metldr uses their data (`data_use.rs`, which asks). Nothing on a
// page starts before that; a page already open starts when they accept.
const VERSION = 1

export function onceAccepted(start: () => void | (() => void)): () => void {
  const changes = chrome.storage.onChanged
  let waiting = true
  let updated = false
  let stop: void | (() => void)

  function finish() {
    if (!waiting || !chrome.runtime?.id) return
    waiting = false
    changes.removeListener(changed)
    stop = start()
  }

  function changed(values: Record<string, chrome.storage.StorageChange>, area: string) {
    if (area !== 'local' || !values.dataUse) return
    updated = true
    if (values.dataUse.newValue === VERSION) finish()
  }

  // A change during the read supersedes the stored snapshot, including a removal.
  changes.addListener(changed)
  void chrome.storage.local.get('dataUse').then(kept => {
    if (!updated && kept.dataUse === VERSION) finish()
  }, () => { /* A later acceptance can still start this page. */ })

  return () => {
    if (waiting) {
      waiting = false
      if (chrome.runtime?.id) changes.removeListener(changed)
    } else stop?.()
  }
}
