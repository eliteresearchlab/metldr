// Browser text services and semantic DOM accessibility mirror.
const coarse = () => matchMedia('(pointer: coarse)').matches;
const high = n => n >= 0xd800 && n <= 0xdbff;
const low = n => n >= 0xdc00 && n <= 0xdfff;
function boundary(text, at, forward) {
    if (at > 0 && at < text.length && high(text.charCodeAt(at - 1)) && low(text.charCodeAt(at))) at += forward ? 1 : -1;
    return at;
}

function replacement(old, next, composition, caret) {
    let start = 0;
    while (start < old.length && start < next.length && old[start] === next[start]) start++;
    start = boundary(old, start, false);
    let end = old.length, nextEnd = next.length;
    while (end > start && nextEnd > start && old[end - 1] === next[nextEnd - 1]) { end--; nextEnd--; }
    const adjusted = boundary(old, end, true) - end;
    end += adjusted; nextEnd += adjusted;
    if (composition && caret >= composition.length && next.slice(caret - composition.length, caret) === composition) {
        const from = caret - composition.length;
        const to = caret + old.length - next.length;
        if (from <= to && to <= old.length) {
            if (old === next) { start = from; end = to; nextEnd = caret; }
            else { start = Math.min(start, from); end = Math.max(end, to); nextEnd = end + next.length - old.length; }
        }
    }
    return { start, end, text: next.slice(start, nextEnd) };
}

// Input types page script can dispatch synthetically. Untrusted events of these types aimed at this
// host's canvas, fields or mirror are stopped in the window's capture phase, which runs before the
// target listeners below and before winit's canvas listeners. Page script cannot press or type here.
const GATED_INPUT = ['pointerdown', 'pointerup', 'pointermove', 'pointercancel', 'mousedown', 'mouseup',
    'mousemove', 'click', 'dblclick', 'auxclick', 'wheel', 'touchstart', 'touchmove', 'touchend',
    'touchcancel', 'keydown', 'keyup', 'keypress', 'beforeinput', 'input', 'compositionstart',
    'compositionupdate', 'compositionend', 'select', 'paste', 'copy', 'cut'];

const nativeButtons = new WeakSet();

export function native_button(h, path) {
    // A scroll region that is a Tab stop takes focus through the same path as a button.
    return h.disposed ? null : h.a11yNodes.get(`button:${path}`) ?? h.a11yNodes.get(`semantic:${path}`) ?? null;
}

export function set_native_button(_h, node, enabled) {
    if (enabled) nativeButtons.add(node);
    else nativeButtons.delete(node);
}

export function focus_native_button(h, node, requested) {
    if (h.disposed || !nativeButtons.has(node)) return;
    const active = document.activeElement;
    if ((requested || active === h.canvas || nativeButtons.has(active)) && active !== node)
        node.focus({ preventScroll: true });
}

function browserShortcut(event) {
    const chord = event.metaKey || event.ctrlKey;
    if (event.key === 'F5' || event.key === 'F12') return true;
    if (!chord) return false;
    const k = event.key.toLowerCase();
    // Leave copy ('c') un-prevented too so the browser fires its synchronous `copy` event.
    return ['c', 'r', 'l', 't', 'w', 'n', 'f', 'g', '=', '+', '-', '0'].includes(k)
        || (event.altKey && ['i', 'j', 'u'].includes(k));
}

export function mount(canvas, callback, raw, fieldReady, embedded, fitHeight) {
    const textarea = document.createElement('textarea');
    fieldReady(textarea);
    textarea.setAttribute('aria-label', 'Text input');
    textarea.setAttribute('autocapitalize', 'sentences');
    const password = document.createElement('input');
    password.type = 'password';
    password.setAttribute('aria-label', 'Password input');
    password.autocomplete = 'off';
    password.setAttribute('autocorrect', 'off');
    password.setAttribute('autocapitalize', 'off');
    password.spellcheck = false;
    for (const field of [textarea, password]) {
        field.style.cssText = 'position:fixed;left:0;top:0;width:1px;height:1px;padding:0;border:0;opacity:0;font-size:16px;resize:none;pointer-events:none;';
        field.tabIndex = -1;
        field.inputMode = coarse() ? 'none' : 'text';
        field.inert = true;
        field.setAttribute('aria-hidden', 'true');
        document.body.append(field);
    }
    const a11y = document.createElement('div');
    a11y.setAttribute('data-rune-a11y', '');
    a11y.setAttribute('role', 'document');
    if (embedded && canvas.parentElement) {
        if (getComputedStyle(canvas.parentElement).position === 'static') canvas.parentElement.style.position = 'relative';
        a11y.style.cssText = 'position:absolute;inset:0;overflow:hidden;pointer-events:none;z-index:1;color:transparent;';
        canvas.after(a11y);
    } else {
        a11y.style.cssText = 'position:fixed;inset:0;overflow:hidden;pointer-events:none;z-index:1;color:transparent;';
        document.body.append(a11y);
    }
    const h = { canvas, textarea, password, a11y, a11yNodes: new Map(), field: textarea, key: '', base: 0, value: '',
        copyText: '', composing: false, composition: '', shift: false, listeners: [], syncing: false, disposed: false,
        restoreFocus: false, embedded, fitHeight };
    const send = event => {
        const message = JSON.stringify(event);
        if (h.syncing) queueMicrotask(() => { if (!h.disposed) callback(message); });
        else if (!h.disposed) callback(message);
    };
    h.send = send;
    const listen = (target, name, handler, options) => {
        target.addEventListener(name, handler, options);
        h.listeners.push(() => target.removeEventListener(name, handler, options));
    };
    // Only this host's own nodes are gated, so the rest of the page keeps its scripted events.
    const owned = target => target === canvas || target === textarea || target === password || (target instanceof Node && a11y.contains(target));
    const refuseUntrusted = event => { if (!event.isTrusted && owned(event.target)) event.stopImmediatePropagation(); };
    for (const name of GATED_INPUT) listen(window, name, refuseUntrusted, { capture: true });
    for (const name of ['pointerdown', 'pointercancel', 'click', 'blur'])
        listen(window, name, raw, { capture: true });
    // The field's selection as anchor and focus, so a backward selection keeps its direction.
    const selection = () => textarea.selectionDirection === 'backward'
        ? { anchor: textarea.selectionEnd, focus: textarea.selectionStart }
        : { anchor: textarea.selectionStart, focus: textarea.selectionEnd };
    function changed(preedit = false) {
        if (h.field.disabled || h.field.readOnly) return;
        send({ kind: preedit ? 'preedit' : 'edit', key: h.key, base: h.base, expected: h.value,
            ...replacement(h.value, textarea.value, preedit ? h.composition : '', textarea.selectionEnd),
            ...selection() });
    }
    const key = (name, event = {}) => send({ kind: 'key', key: name, code: event.code ?? '', shift: !!event.shiftKey,
        ctrl: !!event.ctrlKey, alt: !!event.altKey, meta: !!event.metaKey, repeat: !!event.repeat });
    // A key the text field types or releases, for the focused element's physical input; its
    // text still arrives as an edit. The password field reports none of its keys.
    const physical = (event, pressed) => event.code && send({ kind: 'physical', code: event.code, pressed,
        shift: !!event.shiftKey, ctrl: !!event.ctrlKey, alt: !!event.altKey, meta: !!event.metaKey, repeat: !!event.repeat });
    // Commits the composition: the final text replaces the preedit and the mirror resyncs.
    const finishComposition = () => {
        changed();
        h.composing = false; h.composition = '';
        send({ kind: 'sync' });
    };
    // A composition can end without a trusted compositionend (Chrome sends an untrusted one when
    // text is committed through its input API), and the gate above refuses that. The next trusted
    // input or key that is no longer composing finishes it instead, so the field never stays in a
    // preedit that eats keys.
    const lostEnd = event => h.composing && !event.isComposing && event.keyCode !== 229;
    listen(textarea, 'input', event => {
        if (lostEnd(event)) finishComposition();
        else changed(h.composing || event.isComposing);
    });
    listen(textarea, 'compositionstart', () => { h.composing = true; h.composition = ''; });
    listen(textarea, 'compositionupdate', event => {
        h.composition = event.data ?? '';
        queueMicrotask(() => { if (!h.disposed && h.composing) changed(true); });
    });
    listen(textarea, 'compositionend', finishComposition);
    listen(password, 'input', () => {
        const text = password.value;
        password.value = '';
        if (text && !password.disabled && !password.readOnly) send({ kind: 'secure', key: h.key, text });
    });
    for (const field of [textarea, password]) {
        listen(field, 'paste', event => {
            event.preventDefault();
            if (field.disabled || field.readOnly) return;
            const data = event.clipboardData;
            h.image = field === textarea ? [...(data?.items ?? [])].find(i => i.kind === 'file' && i.type === 'image/png')?.getAsFile() ?? undefined : undefined;
            try {
                send({ kind: 'paste', text: data?.getData('text/plain') ?? '', html: field === textarea ? data?.getData('text/html') ?? '' : '', image: !!h.image });
            } finally {
                if (h.syncing) queueMicrotask(() => { h.image = undefined; });
                else h.image = undefined;
            }
        });
        listen(field, 'beforeinput', event => {
            if (field.disabled || field.readOnly) { event.preventDefault(); return; }
            if (event.inputType === 'insertLineBreak' || event.inputType === 'insertParagraph') {
                event.preventDefault();
                if (!h.composing && !event.isComposing) key('Enter', { shiftKey: h.shift, code: 'Enter' });
            } else if (field === password && event.inputType.startsWith('delete')) {
                event.preventDefault();
                const forward = event.inputType.endsWith('Forward');
                key(forward ? 'Delete' : 'Backspace',
                    { altKey: event.inputType.includes('Word'), code: forward ? 'Delete' : 'Backspace' });
            }
        });
        listen(field, 'keydown', event => {
            h.shift = event.shiftKey;
            if (field === textarea && lostEnd(event)) finishComposition();
            if (event.isComposing || h.composing || event.keyCode === 229) return;
            if (['Control', 'Meta', 'Alt', 'Shift'].includes(event.key)) return field === textarea ? physical(event, true) : undefined;
            const chord = event.metaKey || event.ctrlKey;
            if (field.disabled || (field.readOnly && (chord || ['Enter', 'Backspace', 'Delete'].includes(event.key)))) return;
            const editing = ['Enter', 'Tab', 'Escape', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'];
            if (field === password) editing.push('Backspace', 'Delete');
            if (!chord && !editing.includes(event.key)) {
                if (field === textarea) physical(event, true);
                return;
            }
            // The browser keeps its own shortcuts here as on the canvas: the address bar, reload, find, zoom.
            const letter = event.key.toLowerCase();
            if (chord && (letter === 'v' || (letter !== 'c' && browserShortcut(event)))) return;
            event.preventDefault();
            key(event.key, event);
        });
        listen(field, 'keyup', event => {
            h.shift = event.shiftKey;
            if (field === textarea && !event.isComposing && !h.composing) physical(event, false);
        });
        listen(field, 'blur', () => { h.shift = false; });
    }
    listen(textarea, 'select', () => {
        if (h.syncing || h.composing || document.activeElement !== textarea) return;
        send({ kind: 'selection', key: h.key, base: h.base, expected: h.value, ...selection() });
    });
    // Synchronous copy support for read-only `El::selectable` selections (`Edit › Copy` / ⌘C).
    listen(document, 'copy', event => {
        const active = document.activeElement;
        if (!h.key && h.copyText && event.clipboardData && (active === canvas || active === document.body)) {
            event.preventDefault();
            event.clipboardData.setData('text/plain', h.copyText);
        }
    });
    listen(canvas, 'pointerdown', event => event.preventDefault(), { capture: true });
    listen(canvas, 'keydown', event => {
        if (!browserShortcut(event)) event.preventDefault();
    });
    if (!fitHeight) {
        listen(canvas, 'wheel', event => event.preventDefault(), { passive: false });
        listen(document, 'gesturestart', event => event.preventDefault(), { passive: false });
    }
    queueMicrotask(() => {
        if (!h.disposed && !embedded && document.activeElement === document.body) canvas.focus({ preventScroll: true });
    });
    return h;
}

export function sync(h, key, text, base, anchor, focus, secure) {
    if (h.composing && key === h.key) return;
    h.composing = false;
    h.syncing = true;
    h.key = key; h.base = base; h.value = text;
    h.password.value = '';
    h.field = secure ? h.password : h.textarea;
    if (!key) {
        h.textarea.value = '';
        h.textarea.inputMode = h.password.inputMode = coarse() ? 'none' : 'text';
    } else {
        if (h.textarea.value !== text) h.textarea.value = text;
        if (!secure) {
            const start = Math.min(anchor, focus), end = Math.max(anchor, focus);
            const direction = anchor > focus ? 'backward' : 'forward';
            if (h.textarea.selectionStart !== start || h.textarea.selectionEnd !== end || h.textarea.selectionDirection !== direction) {
                h.textarea.setSelectionRange(start, end, direction);
            }
        }
    }
    h.syncing = false;
}

export function syncCopy(h, text) {
    h.copyText = text;
}

// A mirror element's id: a short hash of its runtime path, so relations name it as the runtime
// does (aria-controls, aria-activedescendant) and the same element keeps its id between syncs.
function mirrorId(path) {
    let h = 0x811c9dc5;
    for (let i = 0; i < path.length; i++) h = Math.imul(h ^ path.charCodeAt(i), 0x01000193);
    return `rune-${(h >>> 0).toString(36)}`;
}

function webLink(url) {
    return url.startsWith('https://') || url.startsWith('http://') || url.startsWith('mailto:');
}

export function syncA11y(h, json, revision) {
    if (h.disposed) return;
    h.revision = revision;
    h.restoreFocus ||= ownsFieldFocus(h);
    const items = JSON.parse(json);
    const seen = new Set();
    const cursors = new Map();
    const focused = document.activeElement;
    let restoreNativeFocus = false;
    const keys = [];
    for (let item of items) {
        // An unchanged item comes as its place in the last sync (`same`): its element already
        // says everything.
        const kept = item.same !== undefined;
        let el;
        if (kept) {
            el = h.a11yNodes.get(h.a11yKeys?.[item.same]);
            if (!el) { h.a11yKeys = []; h.send({ kind: 'a11y_resync' }); return; }
            item = el._data;
        }
        // The runtime marks every container kind (`A11yKind::group`), so a new one needs no list here.
        const group = item.g === true;
        const tag = group || item.k === 'input' || item.k === 'range' ? 'div' : item.k === 'heading' ? `h${item.l || 2}` : item.k === 'button' ? 'button' : 'p';
        const key = group ? `semantic:${item.p}` : item.k === 'input' ? `input:${item.p}` : `${tag}:${item.p}`;
        seen.add(key);
        keys.push(key);
        el ??= h.a11yNodes.get(key);
        if (kept) {
            place(h, item, el, cursors, focused) && (restoreNativeFocus = true);
            continue;
        }
        if (!el) {
            el = document.createElement(tag);
            if (item.k === 'input') {
                el.tabIndex = -1;
                el.addEventListener('focus', event => activateA11yInput(h, el, event));
                el.addEventListener('click', event => {
                    event.preventDefault();
                    if (!el._item?.disabled && document.activeElement !== el) el.focus({ preventScroll: true });
                });
            } else if (tag === 'button') {
                el.type = 'button';
                el.tabIndex = -1;
                el.addEventListener('click', ev => {
                    if (nativeButtons.has(el)) return;
                    ev.preventDefault();
                    h.send({ kind: 'a11y_press', path: item.p, trusted: ev.isTrusted === true, revision: h.revision });
                });
            }
            h.a11yNodes.set(key, el);
        }
        el._data = item;
        const [x, y, w, bh] = item.r;
        const fs = item.s || 14;
        // The mirror is an invisible proxy: Rune draws the keyboard focus ring on the canvas, so the
        // browser's own outline on a focused mirror control would be a second, misplaced ring.
        const css = group
            ? 'position:static;margin:0;padding:0;border:0;pointer-events:none;'
            : `position:absolute;left:${x}px;top:${y}px;width:${w}px;height:${bh}px;margin:0;padding:0;border:0;outline:none;background:transparent;color:transparent;font:${fs}px/1.25 sans-serif;overflow:hidden;white-space:pre-wrap;pointer-events:none;`;
        setOptionalAttribute(el, 'id', mirrorId(item.p));
        setOptionalAttribute(el, 'aria-controls', item.ctl ? mirrorId(item.ctl) : undefined);
        setOptionalAttribute(el, 'aria-activedescendant', item.ad ? mirrorId(item.ad) : undefined);
        // Writing an unchanged style still invalidates it; most nodes keep their geometry between syncs.
        if (el._css !== css) { el._css = css; el.style.cssText = css; }
        // Each write goes through setOptionalAttribute, which leaves an unchanged value alone: an
        // attribute rewrite still mutates the node, and most nodes keep their state between syncs.
        if (group) {
            // A box is only something another element names: it keeps no role of its own.
            setOptionalAttribute(el, 'role', item.k === 'box' ? undefined : item.k);
            setOptionalAttribute(el, 'aria-label', item.k === 'box' ? undefined : item.t);
            // A region the keyboard can reach scrolls; focus reaches it through the runtime's Tab.
            setOptionalAttribute(el, 'tabindex', item.focus ? '-1' : undefined);
        }
        const live = item.k === 'status' || item.k === 'alert';
        if (live || tag === 'p') {
            setOptionalAttribute(el, 'role', live ? item.k : undefined);
            setOptionalAttribute(el, 'aria-live', live ? (item.k === 'alert' ? 'assertive' : 'polite') : undefined);
            setOptionalAttribute(el, 'aria-atomic', live ? 'true' : undefined);
        }
        if (item.k === 'input') {
            el._item = item;
            setComboboxSemantics(el, item);
            setOptionalAttribute(el, 'aria-label', item.name);
            setOptionalAttribute(el, 'aria-description', item.description);
            setOptionalAttribute(el, 'aria-placeholder', item.placeholder);
            setOptionalAttribute(el, 'aria-multiline', String(item.multiline));
            setOptionalAttribute(el, 'aria-readonly', String(item.readOnly));
            setOptionalAttribute(el, 'aria-disabled', String(item.disabled));
            setOptionalAttribute(el, 'aria-invalid', item.invalid ? 'true' : undefined);
        }
        if (item.k === 'range') {
            setOptionalAttribute(el, 'role', item.role);
            setOptionalAttribute(el, 'aria-label', item.t);
            setOptionalAttribute(el, 'aria-valuemin', String(item.vmin));
            setOptionalAttribute(el, 'aria-valuemax', String(item.vmax));
            setOptionalAttribute(el, 'aria-valuenow', item.vn === undefined ? undefined : String(item.vn));
            setOptionalAttribute(el, 'aria-valuetext', item.vt);
        }
        if (tag === 'button') {
            setOptionalAttribute(el, 'aria-expanded', item.x === true || item.x === false ? String(item.x) : undefined);
            // The control's own role and state: a toggle says pressed, a menu item radio checked,
            // a tab selected, and any of them unavailable or busy.
            setOptionalAttribute(el, 'role', item.role);
            setOptionalAttribute(el, item.role ? 'aria-checked' : 'aria-pressed', item.c);
            setOptionalAttribute(el, item.role ? 'aria-pressed' : 'aria-checked', undefined);
            setOptionalAttribute(el, 'aria-selected', item.sel === undefined ? undefined : String(item.sel));
            setOptionalAttribute(el, 'aria-disabled', item.d ? 'true' : undefined);
            setOptionalAttribute(el, 'aria-busy', item.b ? 'true' : undefined);
            setOptionalAttribute(el, 'aria-haspopup', item.popup);
        }
        const sig = item.k === 'input' || item.k === 'range' ? item.value ?? '' : item.u?.length ? JSON.stringify(item.u) : item.t ?? '';
        if (!group && el._sig !== sig) {
            el._sig = sig;
            el.replaceChildren();
            if (item.u?.length) {
                for (const run of item.u) {
                    if (run.h) {
                        const a = document.createElement('a');
                        a.textContent = run.t;
                        a.style.cssText = 'color:transparent;text-decoration:none;outline:none;pointer-events:none;';
                        if (webLink(run.h)) {
                            a.href = run.h;
                            a.target = '_blank';
                            a.rel = 'noopener noreferrer';
                        } else {
                            a.href = '#';
                            a.addEventListener('click', ev => {
                                ev.preventDefault();
                                h.send({ kind: 'a11y_link', path: run.p, link: run.i, trusted: ev.isTrusted === true, revision: h.revision });
                            });
                        }
                        el.append(a);
                    } else {
                        el.append(document.createTextNode(run.t));
                    }
                }
            } else {
                el.textContent = item.k === 'input' ? item.value ?? '' : item.t ?? '';
            }
        }
        place(h, item, el, cursors, focused) && (restoreNativeFocus = true);
    }
    h.a11yKeys = keys;
    for (const [key, el] of h.a11yNodes) {
        if (!seen.has(key)) {
            // Removing a menu can detach its focused item before the item itself is visited.
            if (el.contains(document.activeElement)) h.canvas.focus({ preventScroll: true });
            el.remove();
            h.a11yNodes.delete(key);
        }
    }
    if (restoreNativeFocus && focused.isConnected && document.activeElement !== focused)
        focused.focus({ preventScroll: true });
}

// Puts `el` after the last element placed in its parent this sync. True when that moved a native
// button holding focus, which the caller then gives back.
function place(h, item, el, cursors, focused) {
    const parent = item.parent ? h.a11yNodes.get(`semantic:${item.parent}`) ?? h.a11y : h.a11y;
    const previous = cursors.get(parent);
    const cursor = previous ? previous.nextElementSibling : parent.firstElementChild;
    cursors.set(parent, el);
    if (cursor === el) return false;
    const moved = nativeButtons.has(focused) && (focused === el || el.contains(focused));
    parent.insertBefore(el, cursor);
    return moved;
}

function setOptionalAttribute(el, name, value) {
    if (value) { if (el.getAttribute(name) !== value) el.setAttribute(name, value); }
    else if (el.hasAttribute(name)) el.removeAttribute(name);
}

// A field is a textbox, or a combobox that says whether its list is open (aria-expanded) and,
// through the relations every item carries, which list it controls and which option is active.
// The focused field is the native one, so it carries the same words as its mirror element.
function setComboboxSemantics(el, item) {
    const combobox = item?.role === 'combobox';
    setOptionalAttribute(el, 'role', combobox ? 'combobox' : 'textbox');
    setOptionalAttribute(el, 'aria-expanded', combobox ? String(item.x === true) : undefined);
    setOptionalAttribute(el, 'aria-haspopup', combobox ? item.popup : undefined);
    setOptionalAttribute(el, 'aria-controls', item?.ctl ? mirrorId(item.ctl) : undefined);
    setOptionalAttribute(el, 'aria-activedescendant', item?.ad ? mirrorId(item.ad) : undefined);
}

function setA11yInputHidden(el, hidden) {
    el.inert = hidden;
    if (hidden) el.setAttribute('aria-hidden', 'true');
    else el.removeAttribute('aria-hidden');
}

function activateA11yInput(h, el, event) {
    const item = el._item;
    if (!h.disposed && item && !item.disabled) h.send({ kind: 'a11y_focus', path: item.p, trusted: event.isTrusted === true, revision: h.revision });
}

function ownsFieldFocus(h) {
    const focused = document.activeElement;
    return focused === h.textarea || focused === h.password || (h.a11y.contains(focused) && focused?._item?.k === 'input');
}

function syncFieldSemantics(h, requestFocus) {
    const semantic = h.a11yNodes.get(`input:${h.key}`);
    const item = semantic?._item;
    const target = h.key && item && !item.disabled ? h.field : null;
    // A field the runtime focused without a gesture takes the keyboard from the canvas or the
    // empty page, never from another element. Touch waits for a tap, which opens its keyboard.
    const idle = document.activeElement === h.canvas || (!h.embedded && document.activeElement === document.body);
    const ownedFocus = h.restoreFocus || ownsFieldFocus(h) || (h.key !== '' && idle && !coarse());
    h.restoreFocus = false;
    if (target) {
        target.setAttribute('aria-label', item.name);
        setComboboxSemantics(target, item);
        setOptionalAttribute(target, 'aria-description', item.description);
        setOptionalAttribute(target, 'placeholder', item.placeholder);
        target.setAttribute('aria-multiline', String(item.multiline));
        if (item.invalid) target.setAttribute('aria-invalid', 'true');
        else target.removeAttribute('aria-invalid');
        target.readOnly = item.readOnly;
        target.disabled = false;
        target.removeAttribute('aria-disabled');
        target.inert = false;
        target.removeAttribute('aria-hidden');
        if ((requestFocus || ownedFocus) && document.activeElement !== target) {
            target.inputMode = 'text';
            target.focus({ preventScroll: true });
        }
    } else if ((requestFocus || ownedFocus) && document.activeElement !== h.canvas) {
        h.canvas.focus({ preventScroll: true });
    }
    for (const field of [h.textarea, h.password]) {
        if (field === target) continue;
        field.inert = true;
        field.setAttribute('aria-hidden', 'true');
        field.setAttribute('aria-label', field === h.password ? 'Password input' : 'Text input');
        setComboboxSemantics(field, undefined);
        for (const name of ['aria-description', 'placeholder', 'aria-multiline', 'aria-invalid', 'aria-disabled']) field.removeAttribute(name);
        field.readOnly = false;
        field.disabled = false;
    }
    for (const el of h.a11yNodes.values()) {
        if (el._item?.k === 'input') setA11yInputHidden(el, el === semantic && target !== null);
    }
}

export function activate(h, requestFocus) {
    syncFieldSemantics(h, requestFocus);
}

export async function pastedImage(h, max) {
    const file = h.image;
    h.image = undefined;
    return file && file.size <= max ? new Uint8Array(await file.arrayBuffer()) : undefined;
}

export function destroy(h) {
    h.disposed = true;
    h.image = undefined;
    for (const remove of h.listeners) remove();
    h.password.value = ''; h.textarea.value = ''; h.copyText = '';
    h.a11yNodes.clear();
    h.a11y.remove();
    h.password.remove(); h.textarea.remove();
}
