// Every face ships with the extension. Only fetch a group when Rune needs it.
async function read(name) {
  const response = await fetch(`/chat/fonts/${name}`)
  if (!response.ok) throw new Error(`${name} could not load (${response.status})`)
  return response
}

export async function loadFonts() {
  const manifest = await (await read('manifest.json')).json()
  const load = group => Promise.all(manifest[group].map(async name => (await read(name)).arrayBuffer()))
  const files = await load('fonts')
  async function addGroup(add, group) {
    try {
      const extra = await load(group)
      await new Promise(resolve => requestIdleCallback(resolve, { timeout: 1000 }))
      add(group, extra)
    } catch (error) {
      console.error(`Could not load ${group} fonts`, error)
    }
  }
  return { files, addGroup }
}
