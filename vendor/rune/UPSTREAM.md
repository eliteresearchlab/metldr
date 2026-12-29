# Rune source

Source: https://github.com/anomalyco/rune
Revision: 781e2b6d87cd5f32d6f4365956fad4baaf24ee50
`crates/rune-markdown`: fe9b5cfd5409a32d66958d3ecad4645197ae2c75, unchanged, without its `tests` directory

This directory keeps the Rune runtime, motion, staging, layout and optional profiling crates with their original relative paths. The workspace lists these crates and retains the upstream edition, license and lint settings. Dependency versions are owned by the consuming crate lockfile.

Local changes:

* The initial KFGQPC faces cover Arabic without requesting the other script fonts. Arabic letters and combining marks use Uthmanic Script HAFS. Uthman Taha Naskh keeps digits and punctuation distinct from verse ornaments.

* The browser calls the existing frame-drawn hook after presentation, allowing restricted answer frames to follow submitted canvas geometry.
* Application fallback fonts are registered for Hebrew, Arabic, Devanagari, Bengali and Thai as well as CJK. Browser symbol fallback recognizes the supplied Noto Sans Symbols 2 family.
* The WebAssembly GPU instance cache uses thread local storage; native targets retain the upstream mutex.
* Browser field semantics share Rust paths and focus state with the existing text service bridge. Secure field values are omitted from the semantic mirror.
* The web mirror clips input rectangles to their scroll containers and keeps offscreen fields in the keyboard focus order.
* Disabled fields cannot take focus through traversal or restoration, or retain offscreen editing focus.
* Text test fixtures use the identical font already bundled in the runtime.
* Focus and semantic mirror regressions cover these changes.
* A composition whose end event is refused as untrusted is finished by the next trusted input or key that is no longer composing, so the field never stays in a preedit. Mirror nodes rewrite their style only when it changes.
* `El::my_auto` sets auto top and bottom margins, so a centred column in a scroll viewport keeps its top reachable when it overflows.
* On the web every keyed control with a press handler takes the native mirror button path for focus and keyboard or assistive activation, not only controls marked `native_activation`; pointer presses on the canvas are unchanged. A focused mirror button forwards Tab, Escape, the arrows, Home, End, Page Up and Page Down to the runtime, and a held Enter or Space does not repeat the press.
* A touch holds the focus change its press asked for until the finger lifts, and drops it when the touch turns into a pan, as a browser focuses only on a tap. A scroll step after the press is cancelled skips the press search.
* The web mirror gives each pressable control its ARIA role (checkbox, switch, radio, menu item, tab, option, tree item) and state (pressed, checked, selected, disabled, busy), and `El::busy` marks a control whose action is still running. Mirror attributes are rewritten only when they change.
* `El::unavailable` marks a control that reads as disabled yet keeps focus and its place in the tab order (ARIA `aria-disabled`), in the web mirror and the native tree; the native tree also reports busy.
* Focus groups take `El::focus_axis` and `El::focus_wrap` in place of their role's arrows and wrapping, and Tab returns to the item in a group that last had focus.
* `El::has_popup` names the kind of popup a control opens (ARIA `aria-haspopup`), on the web mirror.
* `El::press_travel` sinks a control while it is pressed and keeps its outer shadows in place, so a key comes down onto its lip.
* The web host tracks effect marks when a compositor is attached, as the native window does, so compositor effect slots draw in the browser.
* `El::caret_block` draws a text field's caret as a block the width of the character after it (a space wide at a line end), as CSS `caret-shape: block`; that character takes the given ink, and a selection or composition hides the block (`tests/caret_block.rs`).
* `El::on_press_down` runs as a primary pointer press lands on an enabled element, before the release activates it, so a key can sound its down-stroke (`tests/press_down.rs`).
* On the web the hidden text field reports the keys it types and every key it releases as physical input, so a focused field's `El::on_physical_input` hears typing as it does on a native host; the password field reports none.
* `El::focus_ring_default` sets the default keyboard focus ring for every control inside an element that sets none of its own, so a theme draws its ring once at its root (`tests/focus_ring_default.rs`). Painting checks an element's own ring before walking up to the focus, so elements without one skip the walk.
* `El::scroll_stop` makes a scroll view a Tab stop while its content overflows and nothing inside it can take focus; focused, the arrow keys scroll it a 40 point line and the page keys a page, and the web mirror shows it as a named region that takes native focus. The web host reconciles its native controls only when the mirror changes, not on every frame.
* `Runtime<S>` is split: `RuntimeCore` holds every field that does not depend on the app's state type and the methods that never touch it (layout, commit, paint, text, scrolling, selection), compiled once; `Runtime<S>` keeps the state, view and handlers, and derefs to the core. A test build with many state types compiled the whole runtime once per type.
* The web mirror keeps an article, group or table inside the region or tab panel that holds it, so a conversation reads in order.
* Web mirror elements carry stable ids hashed from their runtime paths, and `El::controls` and `El::active_descendant` reach the mirror as `aria-controls` and `aria-activedescendant` by those ids.
* A mirror sync sends an item that did not change as its place in the last sync (`{"same":n}`); the bridge keeps that element and only checks its order, and asks for a full sync (`a11y_resync`) if it ever lacks one.
* The web mirror shows a `role("listbox")` element as a listbox container around its options, and an element with a control role (option, tab, radio and the like) stays that control without a press handler, so a disabled option still reads as one.
* The workspace's dev and test profiles keep line tables only, not full debug info: a test build of the Rune crate links faster and its target takes 13 GiB instead of 37 GiB.
* `El::layer` makes a non-modal layer (popover, tooltip, list popup): the topmost one, above any modal, hears Escape, a press outside it and its anchor, focus moving out and the window losing focus, each with a `Dismiss` reason, and the app decides (`runtime/dismiss_layer_tests.rs`). A press counts as inside by the point, so text and padding inside a layer are inside.
* A press on a layer's anchor reaches the layer as `Dismiss::AnchorPress` beside the anchor's own handler, so a tooltip closes when its trigger is pressed.
* `El::on_focus_change` tells an element it gained or lost focus and whether the keyboard moved it, so a tooltip opens on keyboard focus and not on a click.
* Finding a node by its path, which each press, hover, dismissal and focus change does, uses the path index and falls back to a scan only for an exiting or unmounted node.
* The web mirror shows `role("tablist")` and a named `role("tabpanel")` as containers. `El::focus_manual` on a focus group lets the arrows move over its radio and tab items without pressing them, for tabs with manual activation.
* The web mirror shows `role("toolbar")` as a named container, and `role("progressbar")` and `role("meter")` as one element each with `aria-valuenow`, `aria-valuemin`, `aria-valuemax` and `aria-valuetext` (a progress bar with no value is indeterminate). The mirror's JSON is written straight into one buffer instead of through a `serde_json::Value` tree.
* The items an arrow key moves between come from the group's own subtree, with the membership test before the reachability one, instead of every node on the page.
* On start the web host corrects the canvas height as well as its width when Chromium's emulated device scale reports CSS pixels, so the chat no longer lays out at half height and scrolls its content under the tab bar.
* The thread's text measurer skips the glyph bitmap page used only for drawing.
* `text::add_fonts` registers fallback fonts on a running app: every text system on the thread (windows, overlays, the measurer) registers them as script and CJK fallbacks on its next frame and lays out again, and `font_epoch` moves.
* Web input stops untrusted (`isTrusted` false) input types in the window capture phase, before the page's listeners and winit's. Mirror presses and focus name the browser's trust and the mirror revision they were rendered from, and the runtime refuses any other (`runtime/input/provenance.rs`).
* The `examples` directory and its `[[example]]` entries are not vendored; metldr builds none of them.
* On the web an app with `WindowOptions::transparent` clears to transparent in both WebGPU and WebGL2. WebGPU requests premultiplied alpha. WebGL2 uses the canvas default even when the surface advertises only opaque mode.
* On the web a WebGPU adapter is requested before the canvas surface is made, so a browser that has WebGPU but no adapter falls back to WebGL2 on the same canvas instead of finding it already claimed.
* A lost WebGPU device or WebGL2 context gets up to three replacement attempts in five minutes. A new renderer uploads the live glyph and image atlases while the conversation, focus and draft stay in place. Notifications from retired devices are ignored. When WebGPU keeps losing its device the page loads once more and draws with WebGL2 for the rest of the session.
* `text::fallbacks_seen` reports italic text, extended Latin, Greek and Cyrillic so the app can defer their fonts until needed.
* `text::emoji_seen` turns true once text laid out on the thread holds an emoji (U+1F000 to U+1FAFF, the emoji presentation selector, ⭐ or ⭕), beside `cjk_seen`, so an app adds its colour emoji font only when text needs it.
* On the web a text field that takes focus without a gesture, such as from `Tx::focus`, also takes the browser's keyboard focus when the canvas or the empty page holds it, so typing goes into it at once. Touch waits for a tap.
* When the web mirror removes a menu containing the focused item, focus goes back to the canvas so the trigger can take it.
* On the web a focused text field leaves the browser's own shortcuts (address bar, reload, find, zoom) to the browser, as the canvas does.
* The web accessibility mirror borrows element and parent paths from the current layout until it finishes writing each update.
* `El::paint_inside_padding` draws a control’s face and focus ring inside its padding. Anchored overlays, including menus and tooltips, use that inset rectangle for layout and painting. Pointer input and the accessibility mirror use the full layout box.

* The web accessibility tree keeps empty live regions mounted. A window can mark plain status text with `global_status` to announce it while a modal is open.

The MIT license and bundled Inter and IBM Plex Mono font licenses remain beside their source assets.

Line endings and trailing blank lines are normalized without changing source tokens or license wording.
