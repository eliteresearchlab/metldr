// The reader can accept or withdraw on an already open page. Each accepted period owns
// its listeners, frames and outstanding reads until withdrawal or script replacement.
export const DATA_USE_VERSION = 1

export function whileAccepted(start: (signal: AbortSignal) => void): void {
  document.dispatchEvent(new Event('metldr:retire'))
  for (const stale of document.querySelectorAll('iframe[aria-label^="metldr "]')) stale.remove()

  const changes = chrome.storage.onChanged
  let updated = false
  let active: AbortController | undefined

  function apply(value: unknown) {
    if (value !== DATA_USE_VERSION) {
      active?.abort()
      active = undefined
    } else if (!active && chrome.runtime?.id) {
      active = new AbortController()
      start(active.signal)
    }
  }

  function changed(values: Record<string, chrome.storage.StorageChange>, area: string) {
    if (area !== 'local' || !values.dataUse) return
    updated = true
    apply(values.dataUse.newValue)
  }

  document.addEventListener('metldr:retire', () => {
    updated = true
    if (chrome.runtime?.id) changes.removeListener(changed)
    active?.abort()
  }, { once: true })

  // A change during the read supersedes the stored snapshot, including a removal.
  changes.addListener(changed)
  void chrome.storage.local.get('dataUse').then(kept => {
    if (!updated) apply(kept.dataUse)
  }, () => { /* A later acceptance can still start this page. */ })
}
