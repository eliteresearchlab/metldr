import init, { add_rune_chat_fonts, inpage_theme } from '/chat/rune/metldr_panel.js'
import { loadFonts } from './fonts.js'

export async function startFrame(start, ...handlers) {
  const [{ files, addGroup }, stored] = await Promise.all([loadFonts(), chrome.storage.local.get('theme'), init()])
  const wantFonts = group => addGroup(add_rune_chat_fonts, group)
  start(files, stored.theme ?? 'dark', wantFonts, ...handlers)
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area !== 'local' || !changes.theme) return
    const theme = changes.theme.newValue
    inpage_theme(typeof theme === 'string' ? theme : 'dark')
  })
}
