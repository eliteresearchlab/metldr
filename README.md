<p align="center">
  <img src="public/assets/logo/metldr-mark.svg" width="96" height="96" alt="metldr">
</p>
<h1 align="center">metldr</h1>
<p align="center">
  <a href="https://chromewebstore.google.com/detail/kbfdmfgmmibkdnbfdaeganjckfgbfjlh"><img src="https://img.shields.io/badge/Chrome-extension-ff8338?style=flat-square" alt="Chrome extension"></a>
  <a href="#planned-features"><img src="https://img.shields.io/badge/AI-your%20key%20or%20local-b4befe?style=flat-square" alt="Your API key or local AI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/App-free-75659a?style=flat-square" alt="Free app"></a>
</p>

metldr is a free AI assistant for Chrome that reads, researches and does real browser work for you, with your approval, using the AI you choose: your API keys, the coding agents you already use, or fully local models.

> [!WARNING]
> **Work in progress: new version.** metldr is being rebuilt in Rust with a new Rune-based interface, a native companion, and expanded browser control. Features, interfaces and data formats may change, and some parts are not finished yet. The current extension remains the reference until each replacement reaches parity.

* Summarize pages, PDFs and Gmail, look up words and search pages.
* Run approved tasks, restore chats, and choose APIs, installed agents or local AI.

## Planned features

Some features are available today, and the full list is planned.

### Browser work and conversations

* Work in your allowed signed in tabs: read pages, inspect controls and layouts, and capture screenshots.
* Navigate pages, history and tabs, track new tabs and popups, and group tabs by task or conversation.
* Click, double click, hover, drag, drop, scroll and select, with context menus, keyboard shortcuts and the clipboard.
* Fill forms across pages, upload files, edit rich text, and run approved page scripts or WebMCP page tools.
* Review plans, set scoped approval rules and automatic approvals for each session, and see when browser control is active.
* Stop, pause and resume tasks, and verify results, redirects and dead links.
* Keep and restore chats, attachments, live activity and interrupted results, and continue work across conversations.
* Queue follow up questions while a reply or task is in progress. Use Send after task to save a question for later when Enter sends a correction.
* Send selected content and website prompts to the sidebar, and get contextual suggestions while browsing.
* Organize projects, goals and working directories.

### Tasks you can complete

* Summarize pages, emails, PDFs and video transcripts, explain code, contracts and research, and create study notes and flashcards.
* Triage inboxes, flag urgent messages and draft follow ups for unanswered threads.
* Research companies, suppliers and products, and compare prices, quotes and sources with citations.
* Find, qualify and track leads, and draft outreach and connection requests.
* Complete applications and surveys from documents, and extract invoices and reconcile payments.
* Screen applicants, update recruitment systems, and plan agendas, appointments and invitations.
* Build recurring reports across dashboards and query BigQuery and other connected data warehouses.
* Track orders, bookings and price changes.

### Workflows, Skills and memory

* Teach workflows through instructions or demonstrations, and save them as versioned templates with inputs, outputs and approval rules.
* Run workflows and Skills manually, through slash commands or on schedules with time zones, exceptions and overlap rules.
* Trigger a taught task when the title at its starting address matches. Ask before each run or choose how many minutes must pass between automatic runs.
* Pause, resume or remove scheduled work, recover missed and interrupted runs, and keep tasks running with the panel closed.
* See schedule results in chat and in the task history. Turn on Chrome notifications for updates while the panel is hidden.
* Start, track and manage tasks, exceptions and run histories from a dashboard.
* Create, share and browse built in, site and plugin Skills, and import them from URLs or ZIP files.
* Manage context files and editable memory: inspect, edit, disable or delete it, and scope corrections to projects or workflows.
* Optionally sync memory, projects, workflows and preferences, and manage team workspaces, member access and shared or individual budgets.
* Preview, edit, undo, list and remove site scripts, and run them automatically on matching pages.
* Reuse learned site tools and cached prompts, add custom tools and dashboards to pages, and apply reading preferences and page shortcuts.
* Receive completion alerts and approval requests.

### Files and interactive answers

* Pin local files and folders to chats, and browse, read and write within approved working directories.
* Edit Excel, CSV, browser spreadsheets, Google Sheets cell blocks, Word and browser documents while preserving formulas and unrelated content.
* Search chats, pages, files and documents, and read large pages and files in chunks.
* Use PDF text, OCR and dictionary lookup, and preview, zoom and navigate PDFs, images and generated files.
* Attach files, clipboard images and selected text, and copy images between allowed websites.
* Get streamed answers with tables, charts, diagrams, calculators, maps, interactive explanations and local controls, and save them as reusable artifacts.
* Keep screenshot history during long tasks, record approved task videos for replay, and export results with screenshots or print them to PDF.
* Download all task outputs together, or folders as ZIP files.

### Email, voice and remote control

* Draft, reply, forward and send Gmail, and verify sent mail and approval outcomes.
* Read, search and manage WhatsApp chats: send approved messages, files and reactions, manage members, roles and invite links, and control read status and history.
* Dictate prompts, and review, edit or cancel voice recordings and transcripts.
* Send tasks, voice notes, photos and files through Telegram or WhatsApp, and receive results, screenshots and status updates.
* Approve or cancel remote actions, pair, switch and revoke devices or profiles, and let authorized MCP clients control tasks.

### Model choice and reliability

* Choose popular APIs, custom endpoints, local and browser models, or approved local and network model servers, using API keys, supported account sign ins, or no key where supported.
* Run Codex, OpenCode, Pi and Claude Code with their accounts, tools, permissions and sessions, and connect remote MCP servers and tools.
* Switch models with visible capability limits, set timeouts and connection settings, and choose separate speech and task providers.
* Inspect token usage and estimated costs, manage context with /compact and /usage, and select browser profiles through a CLI.
* Recover connections without silent provider switching, and review uncertain writes before any repeat attempt.
* Keep site, tab and file permissions explicit, isolate generated answers from browser authority, and keep local inference local unless you approve.
* See model data destinations and access limits, with bounded storage, memory and background work.
* Export, delete and recover saved data, preserved through upgrades and interrupted work.
* Use multilingual and accessible controls with themes, text size and sound preferences.
* Use Chrome, Edge, Brave and Chromebooks with Linux, Windows and macOS companions, and every feature without an app subscription.

[Install from the Chrome Web Store](https://chromewebstore.google.com/detail/kbfdmfgmmibkdnbfdaeganjckfgbfjlh).
The app is free. Your model provider may charge.

The browser agent is in development. Its current build needs Linux and the companion.

metldr thanks [Grok](https://grok.com/), [ChatGPT](https://chatgpt.com/), [Claude](https://claude.ai/) and [Refero](https://refero.design/) for the chat layout, [King Fahd Glorious Quran Printing Complex](https://qurancomplex.gov.sa/) for the Uthmanic Script HAFS and Uthman Taha Naskh fonts, [Dassi](https://github.com/omnify-labs/dassi-docs) for the idea of grouping chats in projects, [Howard Hinnant](https://howardhinnant.github.io/date_algorithms.html) for the calendar calculations, [iA Writer](https://ia.net/writer/support/basics/settings) and [Linear](https://linear.app/now/settings-are-not-a-design-failure) for the Settings layout, [OpenRouter](https://openrouter.ai/rankings) for the Stats layout, [Chrome DevTools Recorder](https://developer.chrome.com/docs/devtools/recorder/reference) for ideas on identifying controls, [WebMCP](https://webmachinelearning.github.io/webmcp/) for tools offered by websites, [Open UI](https://github.com/21ar/open-ui), [beautiful-ui](https://github.com/slev12397/beautiful-ui), [Rune](https://github.com/anomalyco/rune), [browse](https://github.com/anomalyco/browse), [t3code](https://github.com/pingdotgg/t3code), [Chart.js](https://www.chartjs.org), [LiteLLM](https://github.com/BerriAI/litellm), [glimm](https://glimm.dev), [audio](https://github.com/raphaelsalaja/audio), [Sakuga VFX](https://github.com/finktheartist/sakuga-vfx), [Allo](https://github.com/joshpuckett/allo), [Lucide](https://lucide.dev), [How we built Intelligent UI](https://openai.com/index/how-we-built-intelligent-ui/) by OpenAI for charts in answers, [Code Mode](https://anoma.ly/notes/codemode/) by Anomaly for the welcome page example and the idea of grouping browser steps, [Defuddle](https://github.com/kepano/defuddle), [magic-scraper](https://github.com/Abomination81/magic-scraper) by [Abomination81](https://abomination81.com/), [LiteParse](https://github.com/run-llama/liteparse), [zip-rs](https://github.com/zip-rs/zip2) and [xml-rs](https://github.com/kornelski/xml-rs) for reading spreadsheets, [Tablextract](https://github.com/context-dot-dev/tablextract) by Context.dev for reading tables, [Model2Vec](https://github.com/MinishLab/model2vec), [py3langid](https://github.com/markusmobius/rust-py3langid) and langid.py, [Mind2Web](https://osu-nlp-group.github.io/Mind2Web/), [TypeSafe](https://typesafe.ai) for Jev, [PDFium](https://pdfium.googlesource.com/pdfium/), [flate2](https://github.com/rust-lang/flate2-rs) for PDF image compression, and the design skills of [Emil Kowalski](https://github.com/emilkowalski/skills), [Jakub Krehel](https://github.com/jakubkrehel/skills) and [Impeccable](https://github.com/pbakaus/impeccable).

Free for noncommercial use under the [PolyForm Noncommercial License](LICENSE). Commercial use needs written permission from [Elite Research Lab LLC](https://elitelab.ai).

## Build and setup

Install Node.js, the pinned Rust toolchain and Binaryen 133 (`wasm-opt`; `mise install` sets it up), then build:

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.128 --locked
npm ci
npm run install:chat
npm run build
```

In Chrome, open `chrome://extensions`, turn on Developer mode, choose **Load unpacked** and select `dist`. Press Alt+Shift+M to open the chat.

Provider and agent tasks need the native companion. Run `make dev-install` after each change to build the extension and register the companion with Chrome, Chromium, Brave and Edge. On Linux, this also registers Brave Origin. Open the browser once before installing so it can create its profile. If `chrome://extensions` shows a different extension ID, run `metldr-companion install <id>`. `metldr-companion uninstall` disconnects your desktop apps, removes the registration and keeps saved history.

**Automatic companion updates** are off by default. On GNU Linux (x86_64 or aarch64), run the installed companion to opt in for all profiles using that installation.

```sh
companion="${XDG_DATA_HOME:-$HOME/.local/share}/metldr/bin/metldr-companion"
"$companion" updates enable
"$companion" updates status
```

When a newer extension connects, the companion downloads its matching GitHub release and checks the platform, protocol, size and SHA-256 against the record bundled in that extension. The next launch uses the new binary. A download interrupted by closing the browser retries on a later connection. Use `"$companion" updates disable` to opt out. Use `"$companion" rollback` to restore the previous binary and turn updates off. For a protocol change or an extension built without a release record, update manually.

To build a matching pair on GNU Linux, run `make release` from a clean checkout. Package `dist` as the extension and publish the separate binary from the Cargo target's `release-assets` directory under the matching version tag, such as `v0.8.0`. Regular development builds omit the record.

To let a desktop app work in your browser, open **Settings**, then **Desktop apps**, and choose **Connect** beside Claude Desktop, Codex app, OpenCode or Cursor. Restart the app and ask it to use metldr. The chat asks you to allow the app once, and to lend it a tab each time. Press Stop or close the side panel to end the loan.

**Upgrading the companion** starts a new local history with format 26. Earlier chats and companion settings stay in the old files and do not appear in the new history. Set up your providers and installed agents again. Later launches reopen the new history.

Use `npm run build:fast` while editing and `npm run build` for a release. Run `make check` for native type checks and `make test` for native tests. Both exclude the PDF module. Run `make check-rust` for the browser modules, including PDF. To test one crate, use its shortcut, such as `make check-ui`.

[Privacy](PRIVACY.md)
