// Opening the panel can race its first read and a second question. Only the visible
// panel for this tab takes the draft, under the same lock as the writer.
export function addressBarDraft(tabId: number, append?: (draft: string) => string) {
  const key = `metldr.omnibox.${tabId}`;
  return navigator.locks.request(key, async () => {
    const session = chrome.storage.session;
    const draft = (await session.get(key))[key] as string | undefined;
    if (append) {
      const text = append(draft ?? '');
      if (text && text !== draft) await session.set({ [key]: text });
    } else if (draft) {
      await session.remove(key);
      return draft;
    }
  });
}
