// One local selection per worker. The browser shares the immutable file with the worker.
import init, { read_sheet } from '/chat/rune/metldr_panel.js'

self.onmessage = async ({ data }) => {
  try {
    await init()
    self.postMessage(await read_sheet(...data))
  } catch (error) {
    self.postMessage({ error: typeof error === 'string' ? error : '' })
  }
}
