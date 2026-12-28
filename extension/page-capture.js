export function capturePage(find, about) {
  // Chrome serializes this function without its module scope: everything it uses lives inside.
  // It returns the page's main content as blocks, [kind, depth, text]; Rust renders the markdown.
  // Given words to find instead, it selects their first match and scrolls it into view. With
  // `about`, it also returns what the page tools' summary settings judge a page by (`signals`)
  // and the article's byline (`meta`).
  // A numeric limit asks only for selected page text. Leave edits and private form values out.
  if (typeof find === "number") {
    const selection = getSelection();
    const editable = "input,textarea,select,[contenteditable],[role='textbox']";
    let text = "";
    if (selection && !selection.isCollapsed && !document.activeElement?.closest(editable)) {
      const range = selection.getRangeAt(0);
      const root = range.commonAncestorContainer;
      const element = root.nodeType === Node.ELEMENT_NODE ? root : root.parentElement;
      if (element && !element.closest(editable) &&
          !Array.from(element.querySelectorAll(editable)).some(node => range.intersectsNode(node))) {
        // Two UTF-16 units per code point, plus one more character to detect truncation.
        text = selection.toString().trim().slice(0, 2 * (find + 1));
      }
    }
    return { url: location.href, text };
  }
  if (typeof find === "string") {
    // Letters and digits alone are compared, across elements: markdown marks, links and the space
    // between a heading and its paragraph differ between the page and the words.
    const letters = (text) => text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "");
    const words = letters(find.replace(/\]\([^)]*\)/gu, "")).slice(0, 60);
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, (node) =>
      node.parentElement?.closest("script,style,noscript,template") ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT);
    const nodes = [];
    let text = "";
    while (walker.nextNode()) {
      nodes.push([text.length, walker.currentNode]);
      text += letters(walker.currentNode.data);
    }
    const start = words ? text.indexOf(words) : -1;
    if (start < 0) return { found: false };
    // The node holding letter `at` of the page, and that letter's place in it.
    const place = (at) => {
      const [first, node] = nodes.findLast(([first]) => first <= at);
      let left = at - first, offset = 0;
      for (const char of node.data) {
        const size = letters(char).length;
        if (size > left) break;
        left -= size;
        offset += char.length;
      }
      return [node, offset];
    };
    const range = document.createRange();
    const [node, offset] = place(start);
    const [last, end] = place(start + words.length - 1);
    range.setStart(node, offset);
    range.setEnd(last, Math.min(last.data.length, end + 1));
    getSelection().removeAllRanges();
    getSelection().addRange(range);
    node.parentElement.scrollIntoView({ block: "center" });
    return { found: true };
  }
  // A PDF tab shows the browser's viewer, not the document; the chat reads the file instead.
  const pdf = document.contentType === "application/pdf";
  if (pdf && !find?.collect) {
    return { title: document.title || decodeURIComponent(location.pathname.split("/").pop() ?? ""), pdf: true };
  }
  const BLOCK_LIMIT = 4000;
  const TEXT_LIMIT = 65536;
  const SKIP = `script,style,noscript,template,svg,canvas,iframe,object,embed,video,audio,form,fieldset,label:has(input,textarea,select),input,textarea,select,${find?.collect ? "button:not(th button)" : "button"},nav,dialog,[hidden],[inert],[aria-hidden='true'],[role='navigation'],[role='banner'],[role='contentinfo'],[role='complementary'],[role='search'],[role='dialog'],[role='textbox']`;
  // The same without what a page may put on its real content by mistake.
  const NEVER = "script,style,noscript,template,svg,canvas,iframe,object,embed,video,audio,input,textarea,select,button,nav,[hidden],[role='navigation'],[role='search'],[role='textbox']";
  const CLUTTER = /(?:^|[\s_-])(share|sharing|social|comments?|related|promo|advert|advertisement|ads|sponsor(?:ed)?|cookie|consent|newsletter|subscribe|sidebar|breadcrumbs?|recommended|recommendations?|subscription|toc|popup|modal|pagination|skip-link)(?:$|[\s_-])/i;
  // Headings over lists of other pages; what follows is left out up to the next heading or prose.
  const ELSEWHERE = /^(?:(?:table of )?contents|on this page|in this article|related(?: (?:posts?|articles?|content|stories|reads?|reading))?|recommended(?: for you)?|you (?:might|may) also (?:like|enjoy)|read next|more (?:from .*|articles?|posts?|stories|like this)|latest (?:news|posts?|articles?|stories)|trending(?: now)?|most (?:read|popular)|subscribe.*|sign up.*|follow us|share this.*)$/i;
  const MATH = "math,mjx-container,.katex,.mwe-math-element,[data-math],script[type^='math/tex']";
  const GUTTER = ".lnt,.ln,.lineno,.linenos,.line-number,.line-numbers,.gutter,.rouge-gutter,.react-syntax-highlighter-line-number,.hljs-ln-numbers";
  const HEADING = { H1: "h1", H2: "h2", H3: "h3", H4: "h4", H5: "h5", H6: "h6" };
  const PARAGRAPH = new Set(["P", "DT", "DD", "FIGCAPTION", "SUMMARY", "CAPTION", "ADDRESS"]);
  const LISTS = new Set(["UL", "OL", "MENU"]);
  // Tags that are inline unless a stylesheet says otherwise; known without a style lookup.
  const INLINE = new Set(["A", "SPAN", "EM", "STRONG", "B", "I", "U", "S", "CODE", "KBD", "SAMP", "VAR", "SMALL", "SUB", "SUP", "MARK", "ABBR", "TIME", "Q", "CITE", "DFN", "LABEL", "DATA", "BDI", "BDO", "INS", "DEL", "WBR"]);
  const blocks = [];
  let size = 0;
  let truncated = false;
  let pending = "";
  let muted = 0;
  let total = 0;
  let lenient = false;

  // The letters an element holds, scripts and styles left out.
  const letters = (element) => {
    let count = element.textContent.length;
    for (const code of element.querySelectorAll("script,style,template,noscript")) count -= code.textContent.length;
    return count;
  };
  // A short aside of prose inside the article is a note to it, not a list of links.
  const beside = (aside) => {
    const size = aside.textContent.length;
    let linked = 0;
    for (const link of aside.getElementsByTagName("a")) linked += link.textContent.length;
    return size < 1200 && linked * 3 < size && aside.closest("article,main") !== null;
  };
  let detached = false;
  const detachedSkip = SKIP.replace("form,fieldset,", "") + ",[contenteditable]";
  const skipped = (element) => {
    if (detached) return !!element.closest(detachedSkip);
    if (element.matches(lenient ? NEVER : SKIP) || element.isContentEditable) return true;
    // A site header or footer is chrome; a header that holds the page's h1 is its title.
    if (element.tagName === "FOOTER" && !element.closest("article")) return true;
    const header = element.tagName === "HEADER";
    if (header && !element.closest("article") && !element.querySelector("h1")) return true;
    if (element.tagName === "ASIDE" && !lenient && !beside(element)) return true;
    const label = PARAGRAPH.has(element.tagName) || HEADING[element.tagName] || lenient ? "" : `${element.id} ${typeof element.className === "string" ? element.className : ""}`;
    // A wrapper named like clutter that holds most of the page is the page.
    if (label.length > 1 && CLUTTER.test(label) && letters(element) * 2 < (total ||= letters(document.body))) return true;
    if (element.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) return false;
    // An element without a box of its own (display: contents) shows its children, and a folded
    // section is there for the reader to open; neither may be hidden in another way too.
    const { display, visibility, opacity } = getComputedStyle(element);
    if (visibility !== "visible" || (display !== "contents" && !element.closest("details:not([open])"))) return true;
    return display === "none" || (display !== "contents" && opacity === "0");
  };
  const clean = (text) => text.replace(/\s+/gu, " ").trim();
  // What an element shows: a component's own tree, and what the page put in its slots.
  const inside = (element) => element.shadowRoot?.childNodes
    ?? (element.tagName === "SLOT" ? element.assignedNodes({ flatten: true }) : element.childNodes);
  // A block past the limit keeps the part that fits, so one long block never empties the page.
  const push = (kind, depth, text) => {
    if (!text || truncated) return;
    if (HEADING[kind.toUpperCase()]) muted = ELSEWHERE.test(text) ? +kind[1] : +kind[1] <= muted ? 0 : muted;
    else if (kind === "p" && text.length > 160) muted = 0;
    if (muted) return;
    if (blocks.length >= BLOCK_LIMIT) { truncated = true; return; }
    if (size + text.length > TEXT_LIMIT) {
      truncated = true;
      text = text.slice(0, TEXT_LIMIT - size);
      if (text.length < 200) return;
    }
    size += text.length;
    blocks.push([kind, depth, text]);
  };
  const flush = () => { push("p", 0, clean(pending)); pending = ""; };
  // A formula as its source; without one, as its symbols on one line.
  const formula = (node) => {
    const math = node.localName === "math" ? node : node.querySelector("math");
    const source = node.tagName === "SCRIPT" ? node.textContent
      : node.dataset?.math ?? math?.querySelector("annotation[encoding='application/x-tex']")?.textContent ?? math?.getAttribute("alttext");
    if (source) return ` $${clean(source).replace(/^\{\\displaystyle (.*)\}$/u, "$1")}$ `;
    const line = (part) => {
      const parts = [...part.children].map(line);
      const [a, b, c] = parts.map((text) => text.length > 1 ? `(${text})` : text);
      switch (part.localName) {
        case "mfrac": return `${a}/${b}`;
        case "msup": case "mover": return `${a}^${b}`;
        case "msub": case "munder": return `${a}_${b}`;
        case "msubsup": case "munderover": return `${a}_${b}^${c}`;
        case "msqrt": return `√(${parts.join("")})`;
        default: return parts.length ? parts.join("") : part.textContent.trim();
      }
    };
    return ` ${math ? line(math) : node.textContent} `;
  };
  // A formula drawn as an image, by its description or its address.
  const pictured = (image) => {
    const query = /(?:latex|tex)[^?]*\?(.+)/u.exec(image.src)?.[1];
    if (/\\[a-z]/u.test(image.alt)) return ` $${clean(image.alt)}$ `;
    try { return query ? ` $${clean(decodeURIComponent(query))}$ ` : ""; } catch { return ""; }
  };
  // The visible text inside an element, without nested lists (they become their own blocks).
  const inline = (element) => {
    let text = "";
    for (const node of inside(element)) {
      if (node.nodeType === Node.TEXT_NODE) text += node.data;
      else if (node.nodeType === Node.ELEMENT_NODE && !LISTS.has(node.tagName)) text += phrase(node);
    }
    return text;
  };
  const phrase = (node) => {
    const tag = node.tagName;
    if (tag === "BR") return " ";
    if (tag === "IMG") return pictured(node);
    if (node.matches(MATH)) return formula(node);
    if (skipped(node)) return "";
    const text = inline(node);
    if (tag === "SUP") {
      // A note's mark reads [^1], apart from the [1] that cites a section; a power reads ^2.
      const mark = clean(text).replace(/^\[|\]$/gu, "");
      if (mark && mark.length < 5 && node.querySelector("a[href*='#']")) return `[^${mark}]`;
      return /^[-−+]?\d+$/u.test(mark) ? `^${mark}` : text;
    }
    if (tag === "A" && /^[\s↩↑^\uFE0E]*$/u.test(text)) return "";
    // Two links side by side are two words; other inline tags may split one.
    return !INLINE.has(tag) || (tag === "A" && node.previousSibling?.nodeName === "A") ? ` ${text} ` : text;
  };
  // Code without its line numbers, each displayed line on its own.
  const code = (element) => {
    let text = "";
    for (const node of inside(element)) {
      if (node.nodeType === Node.TEXT_NODE) { text += node.data; continue; }
      if (node.nodeType !== Node.ELEMENT_NODE || node.matches(GUTTER) || node.matches("button,style,script")) continue;
      if (node.tagName === "BR") { text += "\n"; continue; }
      const style = node.childElementCount || node.tagName === "DIV" || /^\s*\d+\s*$/u.test(node.textContent) ? getComputedStyle(node) : null;
      if (style?.userSelect === "none" || style?.display === "none") continue;
      const part = code(node);
      const line = style && !style.display.startsWith("inline");
      if (line && text && !text.endsWith("\n")) text += "\n";
      text += line && !part.endsWith("\n") ? `${part}\n` : part;
    }
    return text;
  };
  const language = (pre) => {
    for (const node of [pre.querySelector("code"), pre, pre.parentElement, pre.parentElement?.parentElement]) {
      const named = node?.dataset.lang ?? node?.dataset.language
        ?? /(?:^|\s)(?:language|lang|highlight-source|highlight|brush:)[-\s]([\w+#]+)/u.exec(node?.className)?.[1];
      if (named) return /^(?!plain|text|none)[\w+#-]{1,20}$/u.test(named) ? ` ${named.toLowerCase()}` : "";
    }
    return "";
  };
  // A list of links to places on this same page is its table of contents.
  const contents = (list) => {
    const links = [...list.getElementsByTagName("a")];
    if (links.length < 3 || !links.every((link) => link.hash && link.pathname === location.pathname)) return false;
    return links.reduce((sum, link) => sum + clean(link.textContent).length, 0) > clean(list.textContent).length * 0.8;
  };
  // Two line breaks in a row end a paragraph (pages laid out with <br> instead of <p>).
  let breaks = 0;
  // The cells of a table row, each in its own column: a cell merged over other rows or columns is
  // marked there as the same, and an empty one stays, so every value reads under its heading.
  const placed = (row, spans, index) => {
    const line = [];
    const covered = () => {
      while (spans[line.length] > index) line.push(null);
    };
    for (const cell of row.cells) {
      const visible = detached || cell.hasAttributes()
        ? !skipped(cell)
        : cell.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true });
      // Invisible cells that still occupy space leave a blank column.
      if (!visible && (detached ? cell.hidden : !cell.checkVisibility())) continue;
      covered();
      if (find?.collect && line.length + cell.colSpan > 100) return null;
      const end = index + (cell.rowSpan || Infinity);
      for (let wide = 0; wide < cell.colSpan && line.length < 100; wide++) {
        spans[line.length] = end;
        line.push(wide ? null : visible ? cell : "");
      }
    }
    covered();
    return line;
  };
  const replacement = (root, status, words) => {
    if (words >= 1200) return "";
    if (root.querySelector("#challenge-form,#px-captcha,iframe[src*='captcha-delivery.com']")
        || status >= 400 && root.querySelector("script[src*='/cdn-cgi/challenge-platform/']")) return "check";
    if (status >= 400) return String(status);
    for (const node of root.querySelectorAll("form input[type='password']")) {
      if (detached ? !node.closest("[hidden]") : node.checkVisibility()) return "sign-in";
    }
    return "";
  };
  const entry = performance.getEntriesByType("navigation")[0];
  const status = entry?.name === location.href.split("#")[0] ? entry.responseStatus : 0;
  // A replayed task needs only this check, and a long page never cancels its stop.
  if (about === "task") return { instead: replacement(document, status, 0) };
  if (find?.collect) {
    // A pager supplies an address, never a command. Never follow a redirect or insert fetched
    // content into a live document. A template also keeps images and frames from loading.
    const { url, fields, limit, bytes, source, pager, from = source } = find.collect;
    const path = p => p.replace(/\/$/, "").replace(/\/(?:(?:page|p)[/_:-]?)?\d+$/i, "")
      .replace(/[-_]?\d+(?=\.\w+$)/, "").replace(/\d+$/, "#");
    const allowed = target => target && /^https?:$/.test(target.protocol) && target.origin === location.origin
      && !target.username && !target.password && target.href.length <= 2048;
    const current = URL.parse(url);
    if (location.href !== source || !allowed(current) || (!pager && path(current.pathname) !== path(URL.parse(from)?.pathname ?? ""))) return null;
    const empty = { columns: [], rows: [], table: false, full: false, next: "", instead: "" };
    if (pdf) return { ...empty, instead: "pdf" };
    if (fields.length > 12 || fields.some(f => f.length > 200)) return { ...empty, full: true };
    const next = root => {
      const usable = a => !a.closest("[aria-disabled=true],.disabled,[download],[hidden]");
      const loose = a => usable(a) && !a.closest(":not(body):is(article,[role=article],[role=comment],[class*='comment' i],[id*='comment' i],[rel~=ugc])");
      const named = a => /^(?:(?:go to )?next(?: page)?\s*[›»>→]?|[›»>→])$/i.test(clean(a.getAttribute("aria-label") || a.textContent));
      let target, best = 0, conflict = false;
      const consider = (a, rank) => {
        if (rank < best) return;
        const address = URL.parse(a.getAttribute("href"), url);
        if (address) address.hash = "";
        if (rank > best) {
          target = address;
          best = rank;
          conflict = false;
        } else if (target?.href !== address?.href) conflict = true;
      };
      for (const pager of root.querySelectorAll("nav,[role=navigation],.pagination,.pager,.nav-links,[aria-label*='pagination' i]")) {
        const links = Array.from(pager.querySelectorAll("a[href]")).filter(usable);
        const current = pager.querySelector("[aria-current=page],.active,.current,strong,b")
          ?? links.find(a => URL.parse(a.getAttribute("href"), url)?.href === url)
          ?? pager.querySelector("span:not(a span)");
        const number = Number(current?.textContent);
        const explicit = pager.matches(".pagination,.pager,[aria-label*='pagination' i]");
        for (const a of links) {
          const numbered = Number.isInteger(number) && number > 0 && Number(a.textContent) === number + 1;
          const related = a.relList.contains("next");
          if (numbered || named(a)) consider(a, 2 + (explicit ? 2 : 0) + (numbered || related ? 1 : 0));
          else if (related) consider(a, 1);
        }
      }
      const pager = best > 1;
      if (!pager) {
        for (const a of root.querySelectorAll("link[rel~=next][href],a[href]")) {
          if ((a.relList.contains("next") || named(a)) && loose(a)) consider(a, 1);
        }
      }
      if (!best || conflict) return { next: "" };
      if (!allowed(target)) return { next: null };
      if (!pager && path(target.pathname) !== path(current.pathname)) return { next: "", off_path: true };
      return { next: target.href, pager };
    };
    const collectionRoot = root => root.querySelector("main,[role=main]") ?? root;
    const extract = (root, code) => {
      const text = cell => cell ? clean(inline(cell)) : "";
      // Include unrequested list text in the page checksum.
      let digest = 2166136261;
      const include = value => {
        digest = Math.imul(digest ^ value.length, 16777619);
        for (let i = 0; i < value.length; i++) digest = Math.imul(digest ^ value.charCodeAt(i), 16777619);
      };
      const encoder = new TextEncoder();
      const byteLength = s => s.length > bytes ? s.length : encoder.encode(s).length;
      const clip = (s, n) => s.slice(0, n).replace(/[\uD800-\uDBFF]$/, "").toWellFormed();
      let columns = fields, rows = [], length = 0, full = false;
      const add = row => {
        if (!row.some(Boolean)) return;
        for (const value of row) length += byteLength(value);
        if (rows.length >= limit || length > bytes) full = true;
        else rows.push(row);
      };
      const main = collectionRoot(root);
      const requested = fields.map(name => name.toLowerCase());
      const grids = [];
      let slots = 0, remaining = bytes;
      const shaded = css => css.backgroundColor !== "rgba(0, 0, 0, 0)";
      for (const table of main.querySelectorAll("table")) {
        if (!table.rows.length || table.querySelector("table") || skipped(table)) continue;
        const cells = [];
        let nCols = 0, nRows = 0, group, spans, end, index = -1;
        const ends = []; // Visible row counts at each raw span boundary.
        for (const row of table.rows) {
          index++;
          if (ends[index]) for (const cell of ends[index]) cell.rowSpan = nRows - cell.row;
          if (group !== row.parentNode) {
            group = row.parentNode;
            spans = [];
            end = index + group.rows.length;
          }
          if (skipped(row)) continue;
          if (nRows > limit || slots >= (limit + 1) * 12) { full = true; break; }
          const line = placed(row, spans, index);
          if (!line) { full = true; break; }
          nCols = Math.max(nCols, line.length);
          slots += line.length || 1;
          const inThead = group.tagName === "THEAD", inTfoot = group.tagName === "TFOOT";
          const background = !detached && shaded(getComputedStyle(row));
          const start = cells.length;
          for (const [col, cell] of line.entries()) {
            if (cell === null) continue;
            const value = text(cell).toWellFormed();
            const size = byteLength(value);
            if (size > remaining) { full = true; break; }
            remaining -= size;
            const style = { inThead, inTfoot };
            if (cell) {
              style.th = cell.matches("th,[role=columnheader]");
              style.link = !!cell.querySelector("a[href]");
              if (!detached) {
                const css = getComputedStyle(cell);
                style.bold = Number(css.fontWeight) >= 600 || !!cell.querySelector("b:only-child,strong:only-child");
                style.italic = css.fontStyle === "italic";
                const indent = (parseFloat(css.paddingLeft) + parseFloat(css.textIndent)) / parseFloat(css.fontSize);
                if (Number.isFinite(indent)) style.indent = indent;
                style.align = { right: "r", center: "c", left: "l" }[css.textAlign];
                style.shaded = background || shaded(css);
              }
            }
            const rowSpan = cell ? Math.min(cell.rowSpan || Infinity, end - index) : 1;
            const entry = { row: nRows, col, text: value, style, rowSpan, colSpan: Math.min(cell.colSpan || 1, line.length - col) };
            if (rowSpan > 1) (ends[index + rowSpan] ??= []).push(entry);
            cells.push(entry);
          }
          if (full) { cells.length = start; break; }
          nRows++;
        }
        if (cells.length) {
          const attrs = {};
          for (const key of ["id", "class", "role", "border"]) {
            const attr = table.getAttribute(key);
            if (attr) attrs[key] = clip(attr, 256);
          }
          const caption = table.caption && !skipped(table.caption) ? clip(text(table.caption), 200) : null;
          for (const value of Object.values(attrs)) remaining -= byteLength(value);
          if (caption) remaining -= byteLength(caption);
          if (remaining < 0) { full = true; break; }
          grids.push({ cells, nRows, nCols, attrs, caption, full });
        }
        if (full) break;
      }
      const instead = replacement(root, code, 0);
      if (instead || find.collect.table || full) return { ...empty, grids, full, instead, ...next(root) };
      if (!fields.length) columns = ["Item"];
      const matched = new Set();
      for (const item of main.querySelectorAll("li,article,[role=listitem]")) {
        if (full) break;
        if (item.querySelector("table") || item.closest("nav,[role=navigation],.pager,.pagination,li li") || skipped(item)) continue;
        const value = text(item);
        include(value);
        if (!fields.length || fields.length === 1 && requested[0] === "item") {
          matched.add("item");
          add([value]);
        } else {
          const parts = item.querySelectorAll("[itemprop],[data-label]");
          add(requested.map(key => {
            for (const part of parts) {
              if ([part.getAttribute("itemprop"), part.getAttribute("data-label")].some(n => n?.toLowerCase() === key) && !skipped(part)) {
                matched.add(key);
                return text(part);
              }
            }
            return "";
          }));
        }
      }
      if (!matched.size || (!detached && requested.some(key => !matched.has(key)))) {
        return grids.length ? { ...empty, grids, ...next(root) } : empty;
      }
      return { columns, rows, grids, table: false, digest: digest >>> 0, full, ...next(root), instead };
    };
    if (url === source) return extract(document, status);
    return (async () => {
      const response = await fetch(url, { mode: "same-origin", redirect: "error", signal: AbortSignal.timeout(10000) });
      if (!response.body || !response.headers.get("Content-Type")?.startsWith("text/html")) {
        return response.ok ? null : { ...empty, instead: String(response.status) };
      }
      let html = "", bytes = 0;
      const decoder = new TextDecoder();
      for await (const chunk of response.body) {
        if ((bytes += chunk.length) > 2 * 1024 * 1024) return null;
        html += decoder.decode(chunk, { stream: true });
      }
      const template = document.createElement("template");
      template.innerHTML = html + decoder.decode();
      // Fetched pages have no computed styles. Learn each class combination once per position.
      const position = node => {
        const parent = node.parentElement;
        const place = node.closest("th,td")?.cellIndex ?? parent?.closest("[class]:not(body,html,main)")?.className ?? "list";
        return [place, parent?.tagName ?? "BODY", node.tagName].join("/");
      };
      const hidden = new Map();
      const visible = new Set();
      const combination = (key, names) => key + ":" + names.sort().join(" ");
      const check = { checkOpacity: true, checkVisibilityCSS: true };
      const items = ":is(table,li,article,[role=listitem])";
      const classes = `${items}[class],${items} [class],[class]:has(${items})`;
      for (const node of collectionRoot(document).querySelectorAll(classes)) {
        const key = position(node);
        if (node.checkVisibility(check) || getComputedStyle(node).display === "contents") {
          visible.add(combination(key, [...node.classList]));
          for (const name of node.classList) visible.add(key + "/" + name);
        } else if (node.parentElement?.checkVisibility(check) && !node.hidden && !node.style.display && !node.style.visibility && !node.style.opacity) {
          const names = [...node.classList];
          hidden.set(combination(key, names), { key, names, collapsed: getComputedStyle(node).display === "none" });
        }
      }
      // Classes can be visible separately and hidden only when combined. Look rules up by their rarest class.
      const uses = new Map(), rules = new Map();
      for (const { key, names } of hidden.values()) {
        for (const name of names) uses.set(key + "/" + name, (uses.get(key + "/" + name) ?? 0) + 1);
      }
      for (const { key, names, collapsed } of hidden.values()) {
        const unique = names.filter(name => !visible.has(key + "/" + name));
        // Classes that all show elsewhere say nothing about other combinations.
        if (!unique.length) continue;
        const rarest = key + "/" + unique.reduce((a, b) => uses.get(key + "/" + b) < uses.get(key + "/" + a) ? b : a);
        if (!rules.has(rarest)) rules.set(rarest, []);
        rules.get(rarest).push({ names: unique, collapsed });
      }
      const learned = node => {
        const key = position(node), names = [...node.classList];
        const signature = combination(key, names);
        if (visible.has(signature)) {
          if (hidden.has(signature) && node.matches("table,:has(table)")) return "uncertain";
          return;
        }
        if (hidden.has(signature)) return hidden.get(signature);
        for (const name of names) {
          const rule = rules.get(key + "/" + name)?.find(r => r.names.every(n => node.classList.contains(n)));
          if (rule) return rule;
        }
      };
      // Mark the inert copy so a lookup that jumps straight to a row or field also checks its parents.
      for (const node of template.content.querySelectorAll(hidden.size ? "[class],[style]" : "[style]")) {
        const rule = node.classList.length ? learned(node) : undefined;
        if (rule === "uncertain") return { ...empty, instead: "visibility" };
        if (rule?.collapsed || node.style?.display === "none") node.setAttribute("hidden", "");
        else if (rule || node.style?.visibility === "hidden" || node.style?.opacity === "0") node.setAttribute("aria-hidden", "true");
      }
      detached = true;
      return extract(template.content, response.status);
    })();
  }
  const walk = (element, depth) => {
    // Spans end at the row group boundary. Keep only the columns this walk reaches.
    let spans, row = 0;
    for (const node of inside(element)) {
      if (truncated) return;
      if (node.nodeType === Node.TEXT_NODE) {
        pending += node.data;
        if (node.data.trim()) breaks = 0;
        continue;
      }
      if (node.nodeType !== Node.ELEMENT_NODE) continue;
      if (node.matches(MATH)) { pending += formula(node); continue; }
      const tag = node.tagName;
      if (tag === "TR") row++;
      if (skipped(node) || (LISTS.has(tag) && contents(node))) continue;
      if (tag === "BR") {
        pending += " ";
        if (++breaks === 2) flush();
        continue;
      }
      if (HEADING[tag]) { flush(); push(HEADING[tag], 0, clean(inline(node))); }
      else if (PARAGRAPH.has(tag)) { flush(); push("p", 0, clean(inline(node))); }
      else if (tag === "LI") {
        flush();
        push("li", depth + 1, clean(inline(node)));
        for (const list of node.children) if (LISTS.has(list.tagName) && !skipped(list)) walk(list, depth + 1);
      }
      else if (tag === "PRE") {
        flush();
        const text = code(node).replace(/^\n+|\s+$/gu, "");
        // A column of line numbers alone is not code.
        if (!/^[\d\s]*$/u.test(text)) push(`pre${language(node)}`, 0, text);
      }
      else if (tag === "BLOCKQUOTE") { flush(); push("quote", 0, clean(inline(node))); }
      else if (tag === "TR") {
        flush();
        const cells = placed(node, spans ??= [], row);
        // A single cell beside a span from above still belongs in its column.
        if (node.querySelector("table,pre") || (node.cells.length < 2 && cells.length <= (node.cells[0]?.colSpan ?? 0))) {
          walk(node, depth);
          flush();
          continue;
        }
        let hasText = false, length = 0;
        for (let i = 0; i < cells.length; i++) {
          const cell = cells[i];
          let text = cell === null ? '"' : "";
          if (cell) text = clean(cell.childElementCount ? inline(cell) : cell.textContent);
          if (text) length = i + 1;
          if (cell && text) hasText = true;
          cells[i] = text || "-";
        }
        cells.length = length;
        if (hasText) push("row", 0, cells.join(" | "));
      }
      else if (tag === "IMG") pending += pictured(node);
      else if (tag === "PICTURE") continue;
      // Inline text that holds line breaks or blocks is read for its paragraphs.
      else if (INLINE.has(tag) || getComputedStyle(node).display.startsWith("inline")) {
        if (node.querySelector("br,p,div,ul,ol,table,pre,blockquote,h1,h2,h3,h4,h5,h6")) walk(node, depth);
        else pending += phrase(node);
      }
      else { flush(); walk(node, depth); flush(); }
    }
  };

  // The main content: the page's one article; a page of several articles (an index) is read whole.
  const articles = [...document.getElementsByTagName("article")].slice(0, 64);
  const visible = articles.filter((article) => !skipped(article));
  const main = document.querySelector("main,[role='main']") ?? document.body;
  const root = visible.length === 1 ? visible[0] : main;
  if (!root) throw new Error("Page content is unavailable.");
  walk(root, 0);
  flush();
  // Little of the page read: its content sits in what looked like clutter, such as a discussion.
  if (!truncated && size * 5 < (total ||= letters(document.body))) {
    const first = blocks.splice(0);
    const read = size;
    [lenient, size, muted] = [true, 0, 0];
    walk(document.body, 0);
    flush();
    if (size < 400 || size < read * 3) { blocks.splice(0, blocks.length, ...first); size = read; truncated = false; }
  }
  // Notes a page keeps beside its article.
  const notes = document.querySelector("[class*='footnotes' i],[role='doc-endnotes']");
  if (notes && !root.contains(notes) && !notes.contains(root) && !skipped(notes)) { walk(notes, 0); flush(); }
  // What answered in place of the page that was asked for: the server's error status, a check for
  // robots or a sign-in form. A page with enough text stands as itself, whatever its status.
  const instead = replacement(document, status, size);
  if (!blocks.length && !instead) throw new Error("Page content is unavailable.");
  // A page may offer its own markdown; the extension checks and fetches it.
  const offered = document.querySelector("link[rel~='alternate'][type='text/markdown']")?.href ?? "";
  const alternate = offered.startsWith("https://") ? offered.slice(0, 2048) : "";
  // Keep the raw statements separate from the visible text. The panel decides which to quote.
  const ld = [], micro = [], graph = Object.create(null);
  const SCRIPT_LIMIT = 256 * 1024;
  let scripts = 0;
  for (const script of document.querySelectorAll("script[type='application/ld+json' i]")) {
    if (++scripts > 20) break;
    const raw = script.textContent;
    if (raw.length > SCRIPT_LIMIT) continue;
    // A UTF-16 unit takes at most three UTF-8 bytes. Only measure near the limit.
    if (raw.length * 3 > SCRIPT_LIMIT && new TextEncoder().encode(raw).length > SCRIPT_LIMIT) continue;
    ld.push(raw);
  }
  const add = (item, name, value) => {
    if (!Object.hasOwn(item, name)) item[name] = value;
    else if (Array.isArray(item[name])) item[name].push(value);
    else item[name] = [item[name], value];
  };
  // Keep nested item scopes intact, so one offer's currency cannot become another's.
  const scopes = new Map();
  let properties = 0;
  for (const node of document.querySelectorAll("[itemscope],[itemprop]")) {
    if (++properties > 256 || scopes.size >= 32) { micro.length = 0; break; }
    const parent = scopes.get(node.parentElement?.closest("[itemscope]"));
    const key = node.getAttribute("itemprop");
    let value;
    if (node.hasAttribute("itemscope")) {
      value = Object.create(null);
      value["@type"] = node.getAttribute("itemtype")?.slice(0, 100);
      scopes.set(node, value);
      if (!parent || !key) micro.push(value);
    } else {
      if (!parent || node.matches("input,textarea,select,script,style,[contenteditable]")) continue;
      value = node.getAttribute("content") ?? node.getAttribute("datetime")
        ?? (node.tagName === "LINK" ? node.getAttribute("href") : node.textContent);
      if (!value || value.length > 256) continue;
    }
    if (parent && key && /^[a-z][a-z0-9]{0,40}$/i.test(key)) add(parent, key, value);
  }
  let metas = 0;
  for (const tag of document.getElementsByTagName("meta")) {
    if (++metas > 200) break;
    const key = (tag.getAttribute("property") || tag.name).toLowerCase();
    if (/^(og|product|article|video|place):[a-z_:]{1,48}$/.test(key) && tag.content.length <= 256) {
      add(graph, key, tag.content);
    }
  }
  const page = { url: location.href, title: document.title, blocks, truncated, alternate, instead, ld, micro, graph };
  if (!about) return page;
  const count = (selector) => document.querySelectorAll(selector).length;
  const meta = (selector) => document.querySelector(selector)?.content?.trim().slice(0, 200) || null;
  const byline = document.querySelector("[rel='author'],[itemprop='author'],.byline,.author")?.innerText.trim().split("\n")[0].slice(0, 200) || null;
  const body = document.body;
  const text = body.innerText.length || 1;
  const paragraphs = count("p");
  const controls = count("button") + count("input, select, textarea");
  const forms = count("form");
  const drawn = count("canvas") + count("svg");
  let linked = 0;
  for (const link of document.getElementsByTagName("a")) linked += link.innerText.length;
  const path = location.pathname;
  const ratio = paragraphs > 0 ? controls / paragraphs : controls;
  const hashRouting = location.hash.includes("#/");
  page.signals = {
    isNotThePage: instead !== "",
    isSPA: hashRouting || ratio > 1.4 || forms > paragraphs * 0.6,
    isDashboard: /(dashboard|admin|console|panel)/i.test(path),
    isSearch: /search/i.test(path) || /[?&](q|query|search)=/i.test(location.search),
    isCart: /(cart|checkout)/i.test(path),
    isFeed: /(\/feed|\/rss)/i.test(path),
    isSocialFeed: /(twitter\.com|facebook\.com|instagram\.com|tiktok\.com|linkedin\.com)/i.test(location.hostname),
    canvasHeavy: drawn >= 3,
    hasArticleTag: articles.length > 0,
    hasMain: document.querySelector("main") !== null,
    h1Count: count("h1"),
    textDensity: Math.min(1, text / Math.max(body.innerHTML.length, text)),
    linkDensity: linked / text,
    buttonToParagraphRatio: ratio,
  };
  page.meta = {
    author: meta("meta[name='author']"), byline,
    publication: meta("meta[property='og:site_name']") ?? meta("meta[name='application-name']"),
    hostname: location.hostname.replace(/^www\./, ""),
    publishDate: meta("meta[property='article:published_time']"), date: meta("meta[name='date']"),
  };
  return page;
}
