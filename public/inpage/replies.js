// Gmail receives only size and dismissal through the page. The extension
// routes the chosen reply to the compose view that opened this card.
import init, { inpage_theme, replies_phase, start_replies } from '/chat/rune/metldr_panel.js'

const post = message => parent.postMessage({ metldr: 'replies', ...message }, '*')
const phase = report => replies_phase(JSON.stringify(report))
let job = null
let pending = null

async function fonts() {
  const manifest = await (await fetch('/chat/fonts/manifest.json')).json()
  const read = async name => (await fetch(`/chat/fonts/${name}`)).arrayBuffer()
  return Promise.all(manifest.fonts.map(read))
}

async function request(current, name, body) {
  const { thread: emailId, opening } = current
  const insert = name === 'insert'
  current.busy = true
  if (!insert) phase({ phase: 'writing' })
  const message = insert
    ? { type: 'INSERT_REPLY', emailId, opening, body }
    : { type: 'GENERATE_REPLY_SUGGESTIONS', emailId, opening, forceRegenerate: name === 'retry' }
  const reply = await chrome.runtime.sendMessage(message).catch(error => ({ error: error.message }))
  while (pending && job === current) await pending
  if (job !== current) return
  current.busy = false
  if (insert && reply?.success) return
  if (reply?.error || insert) phase({ phase: 'failed', opening, error: reply?.error || 'The reply could not be inserted.' })
  else if (reply?.suggestions?.length) phase({ phase: 'ready', opening, suggestions: reply.suggestions })
  else phase({ phase: 'empty', opening })
}

// Only repeated nudges for the very same opening share work. A reopened
// thread may have been refreshed while the frame was hidden.
async function pull() {
  const next = chrome.runtime.sendMessage({ type: 'INPAGE_PULL' }).catch(() => null)
  pending = next
  const received = await next
  if (pending !== next) return
  pending = null
  if (job && job.opening === received?.opening && job.thread === received.thread) return
  job = received?.thread && received.opening ? received : null
  if (job) void request(job, 'open')
  else phase({ phase: 'writing' })
}

const actions = (name, opening, body) => {
  if (pending || !job || job.busy || job.opening !== opening) return
  void request(job, name, body)
}

const [files, stored] = await Promise.all([fonts(), chrome.storage.local.get('theme'), init()])
const sized = (width, height) => post({ size: [width, height] })
start_replies(files, stored.theme ?? 'catppuccin', sized, () => post({ close: true, opening: job?.opening }), actions)
chrome.storage.onChanged.addListener((changes, area) => {
  const theme = area === 'local' ? changes.theme?.newValue : undefined
  if (typeof theme === 'string') inpage_theme(theme)
})
// The page's nudges carry no data: the frame pulls its next job itself.
addEventListener('message', event => {
  if (event.source === parent && event.data?.metldr === 'next') pull()
})
pull()
