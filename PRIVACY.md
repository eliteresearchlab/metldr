# Privacy

Updated 29 December 2026.

metldr has no server of its own, no account and no analytics service. It reads a page, a PDF or a Gmail thread to answer you about it, to summarize it, to look up a word or to do a browser task you approved, and it sends that content only to the destinations below. Before it does any of this, metldr shows how it uses your data and waits until you accept. It asks again when that changes.

## Limited use

The use of information received by metldr adheres to the [Chrome Web Store User Data Policy](https://developer.chrome.com/docs/webstore/program-policies/user-data-faq), including the Limited Use requirements. metldr uses your data only for the features you see. It does not sell it, use it for advertising or credit decisions, use it to train models, or let people read it. It passes data on only to the model or service you chose, to do what you asked.

## Where content goes

Each route sends content only to the destination listed for it.

For page summaries, page questions and Search everything, metldr can include a source title, site and path. When it adds a web address to a source label, it leaves out login details, the query string and the fragment. It uses a generic label for local documents. Links in your question, the page text or earlier messages can still contain those details. The original addresses stay available locally for citations and cache lookups.

| Route | Destination |
| --- | --- |
| Chrome built-in AI and the bundled local models | Your computer |
| Dictation | Chrome uses a speech pack on this device. You can choose to download the pack from Chrome. metldr never uses Chrome’s cloud recognition. If on-device speech is unavailable, metldr asks before each recording. You can use your saved extension key for OpenAI (api.openai.com) or Groq (api.groq.com), or a local transcription server on your computer. The service receives the audio and language when you stop. Its data policy applies. |
| Local model servers | The server on your computer: Ollama at 127.0.0.1:11434, LM Studio at 127.0.0.1:1234, llama.cpp at 127.0.0.1:8080, or the local address you set. Ollama can also offer cloud models, so check the model you select. |
| Your own API key in the extension | The service the key belongs to: OpenAI (api.openai.com), Anthropic (api.anthropic.com), Google (generativelanguage.googleapis.com), OpenRouter (openrouter.ai), Groq (api.groq.com), DeepSeek (api.deepseek.com), Mistral (api.mistral.ai), Together (api.together.ai), xAI (api.x.ai), or the OpenAI compatible endpoint you set. It receives your question, the pictures you attach, the notes you saved for answers, the page content you ask about and the conversation so far. If you choose Connect OpenRouter, metldr opens openrouter.ai for your approval and exchanges a single-use code for your key. |
| Provider connections in the companion (Messages, Responses, Google Interactions, Chat Completions) | The endpoint you configure. It receives task instructions, page content, browser observations and relevant prior answers. |
| A decision connection in the companion (TypeSafe) | When you set one up, each step where the browser agent looks for a control sends the step's goal, its last three actions and the names of up to 40 shortlisted controls on the page to the endpoint you set (api.typesafe.ai by default), which orders them. Without one, the ordering runs on your computer. |
| Installed agents (Codex, Claude Code, OpenCode, Pi) | The agent on your computer, which sends what it needs to the account and model you configured for it |
| Connected desktop apps (Claude Desktop, Codex app, OpenCode, Cursor) | Only after you choose Connect for the app, allow its first use and lend it a tab. The app then reads that tab and the pages it opens there, and sends what it needs to the account and model you configured for it. The loan ends when you press Stop, a few seconds after you close the last side panel, or after five minutes without use. |
| Start task in a new tab | When you turn this on for a browser task, metldr opens the first web address in your request, or https://www.google.com/ if there is none. Your request is not added to that address. |
| Reading a page | When the page you ask about links to its own markdown copy on the same site over https, the extension fetches that copy from the site, without cookies, instead of reading the page's layout. It refuses redirects. It checks hostnames, but a hostname can resolve to a local network address. |
| Collecting rows | When the requested fields match a table or list, metldr reads up to 50 pages on the same site using your cookies. It sends nothing to a model during collection. If the fields do not match, metldr treats the request as a regular chat question. |
| Reading a PDF | On a tab that shows a PDF, the PDF tools and the chat fetch that PDF from its address, with your cookies for that site as the browser's viewer does, and read it inside the extension. If the PDF tools cannot fetch the address directly, you can choose a local copy. The tools summarize only the file you choose and leave it out of the page cache and search index. |
| Printing a pinned PDF page | Print preview creates a local PDF with an image of the selected page. You can open that copy in Chrome to print or choose a new file to save it. The extension checks the saved copy and does not keep write access. |
| Pinned files and folders | Chrome stores read access handles in this profile for the chat until you unpin them, clear the page chat or remove the extension. After a browser restart, metldr asks before reading again. Only a file you choose is previewed locally. Text you add to a prompt follows the same draft and chat rules as typed text. Unpinning does not remove copies already in drafts or chats. |
| Spreadsheet edits | metldr reads the selected spreadsheet on this device. You choose which cells to add to a draft. Review edits and save a new copy by default. Updating the original requires separate confirmation and write access to that file. Chrome may remember file permissions. |
| Document edits | metldr reads the selected document locally. You can review and save changes to a new copy. Only text you add to a draft and send goes to the chat provider. |
| Save and verify | When you choose this option, metldr reads back the saved file or ZIP on this device and compares it with the export. It does not keep the destination handle. |
| Dictionary lookups | Selecting a dictionary downloads language files from media.githubusercontent.com. MetLDR checks local dictionaries first. If they have no match, it sends the word and a language code to api.dictionaryapi.dev. Neither request includes cookies. If the word is still missing, your preferred model can receive the word and its surrounding sentence. |
| BigQuery | When you choose Estimate, metldr sends your OAuth access token and a read only query to bigquery.googleapis.com. Google receives the table name, selected columns or count, and billing limit. Only Run query authorizes execution, which may incur charges. The extension keeps the token in memory for this query and discards an unused estimate after five minutes. Results stay in the panel and do not go to your model or chat history. |
| Search everything | Your preferred model can receive your question to suggest search terms, even if there are no matches. To answer, it can also receive your saved notes, up to six recent messages, and excerpts and summaries from up to eight matching sources. These can include Gmail threads, pages and PDFs. |
| Search and language models | In Settings, open Offline models to download the search model (8 MB, WhiteHades/blink-8M-int8) or language detector (5.2 MB, WhiteHades/py3langid-compact). Each download requests a fixed revision from huggingface.co and may follow a redirect to its file delivery network. These requests omit cookies. MetLDR checks its SHA-256 before saving it in this browser. The request contains no page text or search terms. Both models run on your device. Keyword search works without either download. |
| Gmail features | On mail.google.com, your preferred model can receive the open thread and your saved notes when you ask for a summary or suggested replies. If you already have a saved summary, metldr can send the thread and notes again to refresh it when the number of messages changes and the thread is visible. The bundled InboxSDK library places metldr's cards in Gmail. metldr turns off its usage events and error reports, so it sends nothing to its makers. |

Installed agents' tools and metldr's browser tools can provide additional access, subject to the agent's permissions and metldr's browser approvals. Your provider's and agent's policies apply to their processing. Downloads you start contact the services that supply the requested files.

## What stays saved

The extension keeps these in your browser:

| What | How long |
| --- | --- |
| Spreadsheet recovery copies | Before updating an original, metldr saves its previous contents, name, time and a file handle for matching the same file in this browser profile. The next update replaces that backup. Unpinning a file or deleting a chat keeps the backup. To remove it, open Pinned files and choose Recovery copies. Clearing extension data or removing the extension also removes backups. |
| Settings, saved prompts, your notes, saved chats and downloaded dictionaries | Until you remove them or the extension. Page chats keep the 50 most recent. |
| Project names, briefs, files and chat links | In this browser profile until you remove them or the extension. Removing a project keeps its chats. Browser chats saved to projects stay outside the 50 page limit. Opening a project or previewing a file sends nothing. Only the content you add to a prompt and send goes to the selected model. Downloads stay on your device after project removal. |
| Taught tasks | The current steps and the version number last run, until you delete the task or remove the extension. |
| Schedules | The task version and values you approved, its time and time zone or page title rule, and up to 20 run results, including the latest time you chose to skip. These stay until you delete the schedule or its task, or remove the extension. |
| Collected rows, your request and the page addresses needed to continue | Until you clear the page chat, close the companion chat tab or collect new rows |
| Pictures in page chats | The file name and a reference stay with the question in Chrome’s local extension storage. The resized picture and preview stay in the extension’s IndexedDB until you delete the chat, the question leaves the saved history or the extension is removed. Pictures are limited to 4 MiB per chat and 64 MiB in total. At the total limit, metldr removes pictures from the oldest chats first and keeps their text. |
| Local Stats | This browser profile keeps daily totals, site names, model names and cost estimates for 400 days and hourly activity for 48 hours. The next recorded activity clears expired counts when data use is enabled. You can export the selected period as CSV or JSON, including the site and model names shown in Stats. Save and verify reads the file back to check its contents. Clearing extension data or removing the extension clears Stats but leaves exported files in place. Reset clears all dates and keeps an undo copy in memory for up to 30 seconds. Withdrawing consent or stopping the browser worker discards that copy. This browser uses a local identifier to count chat replies separately. Excluding a chat hides its counts from Stats and exports and skips new replies until you include it again. Deleting a chat in Projects removes its separate counts and exclusion setting. Starting a new chat keeps the old chat’s counts in the daily totals, without a link to it, unless you excluded that chat. Older combined totals stay until reset or expiry. |
| Page summaries | 7 days |
| Email summaries and suggested replies | 30 days |
| Search index, including text from pages, PDFs and Gmail threads, source titles and addresses, summaries and email action items | 60 days for each search copy. Indexing starts when a summary is requested, even if the summary fails. |
| Daily totals: summaries, questions, words read, tokens, models used, the names of the sites and how many actions fell in each hour | Until you remove the extension |

The search index has its own copies. A search can still find text after its cached summary expires. The extension removes expired entries during cache maintenance, which requires the extension to run. In Settings, open Page summaries and choose Clear cached summaries to delete page summaries and the search index, including its copies of Gmail threads. Saved chats, Gmail summaries and suggested replies stay on your device.

The totals hold site names, never page addresses or what you read or asked.

Chrome asks for microphone access when you set up dictation. You can revoke it in Chrome’s site settings for metldr. Recording starts only when you press a dictation control and stops after one minute at most. Press Escape or close the panel to discard a recording. metldr keeps audio only in memory and never saves it. The transcript goes into your editable draft. You decide when to send it.

When you choose Teach a task, metldr watches the selected tab until you stop, leave the tab or close the panel. You review the steps before saving. Saved steps include the starting address, sites, control names and values you keep. Saving an edit replaces the previous steps. Choose Ask each time to remove a saved value. When you run the task, metldr enters the values on the recorded sites. The task itself stays in this browser.

For each eligible step, metldr saves a fingerprint of the page address and the link or form destination on this device. It keeps the fingerprint with the task so a schedule can stop if a target changes. A fingerprint can reveal whether a guessed address matches. Steps with credentials, queries or fragments in these addresses cannot run on a schedule. Older tasks without fingerprints still work by hand.

When a scheduled task starts, metldr opens its starting address in a background tab, even with the panel closed. Chrome shows a debugging banner while metldr uses the debugger to detect page questions in that tab. The run stops if the page needs your input. Tasks with a password, code or card field cannot be scheduled. Schedules and their results stay in this browser. Chrome's alarms permission wakes metldr for scheduled runs and recovery.

If you choose a page title trigger, metldr checks title changes at the task's starting address on this device. It saves a fingerprint of the title you enter, whether the title matched, any pending request for approval and the last automatic start time. A guessed title can be checked against its fingerprint. The trigger does not save the title text or send it to a model. Choose Ask each time or set a minimum number of minutes between automatic runs. A page can change its own title repeatedly. To prevent a task from triggering itself, metldr keeps the IDs of tabs it opens for schedules in Chrome session storage until the tab closes or the session ends.

Schedule notifications are off by default. If you turn them on, metldr asks Chrome for notification permission and saves your choice on this device. While the panel is hidden, Chrome can show a result or approval request, including on the lock screen. The message omits task names, addresses, inputs and outputs. Clicking it opens the schedule without running the task. To open it in the right window, metldr briefly keeps the task name, window ID and click time in Chrome session storage.

When you paste, drop or choose a picture, metldr resizes it on this device and removes camera and location metadata. When you send the question, the model you choose receives the picture without its file name. Earlier pictures can go to the selected model again with later questions while they fit in the conversation.

An unsent question stays on this device until you send or clear it. When you queue questions, metldr sends them together after the current answer or task finishes successfully. Further text stays in the draft until you send or queue it. To keep the questions as a draft, press the queue notice or stop the task.

The companion saves conversations, results and recovery records on your computer. Installed agents can keep their own sessions and files.

Automatic companion updates are optional. If you enable them on Linux, the companion stores your choice and update status on this device. When the installed extension provides a newer compatible release record, the companion requests that version and platform from github.com and may follow a download link to release-assets.githubusercontent.com. These requests contain no chat content, profile key or browser cookies. The companion verifies the download against the extension’s record and keeps one earlier binary for rollback.

API keys you add in the extension are encrypted with a key that cannot leave this browser profile, and only the encrypted form is saved, locally and never synced. Keys you add in the companion stay in its credential store, outside page scripts. Installed agents keep their own authentication.

Connect adds one entry named `metldr` to the desktop app's own settings file. While the app is connected, the companion keeps a copy of that file as it was, a private key for the app and a local socket in its data folder, which only your user account can open. The key is not written to the app's settings. Disconnect deletes all three and puts the settings back; if the app changed the file in the meantime, it removes only the `metldr` entry.

Clearing the extension's cache or browser data does not remove companion records or agent files. Remove those separately using their storage locations and tools. The companion keeps its data in `~/.local/share/metldr`, or in `$XDG_DATA_HOME/metldr` when that is set.

## Browser access

Page permissions let metldr add its controls and read content for its features. Each chat has its own browser approval mode.

* **Ask** is the default. You approve the plan and each proposed action.
* **Auto** asks you to approve the plan. It can then perform some actions, including typing and clicking, without asking again.
* **Full access** lets the browser agent approve plans and act without prompting you.

In every mode, a secret entry requires separate consent. You type the secret in the panel for that one action. Installed agents also have their own permission rules.

If a control belongs to an embedded page with a different origin, the approval card and the saved action record include that origin. Auto asks before acting in that frame. An embedded page without an address always requires approval. For native lists the approval and record also include the labels of the requested options.

Pasting supplied text leaves your system clipboard alone. You must approve clipboard shortcuts and middle clicks, even in Full access. On Linux a middle click can paste selected text from another app. A page can read content you paste into it.

When an action opens a popup, the result can include its site. Approval for the original page does not grant access to the new tab.

Review your selected connection and permissions before sharing private content. For questions, use the support contact on the [Chrome Web Store listing](https://chromewebstore.google.com/detail/kbfdmfgmmibkdnbfdaeganjckfgbfjlh).
