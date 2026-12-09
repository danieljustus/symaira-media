// E-book reader (Stufe 2, R28): one EPUB document at a time in a sandboxed frame (no script of
// the book runs; the server sends a sandbox CSP), styled and measured from here. PDF opens in the
// browser's own viewer. Progress goes to the server every few seconds and when leaving; the
// chapter is the last table-of-contents entry above the reading position (D65).
import { api, i18n, message, show } from "/assets/app.js";

const root = document.getElementById("reader");
const frame = document.getElementById("reader-frame");
const tocSelect = document.getElementById("reader-toc");
const status = document.getElementById("reader-status");
const errorBox = document.getElementById("reader-error");
const fileId = Number(root.dataset.fileId);
const titleId = Number(root.dataset.titleId);
const FONT_KEY = "symmedia-reader-font";
let book = null;
let spine = 0;
let font = Number(localStorage.getItem(FONT_KEY)) || 100;
let lastSaved = 0;
let finished = false;

function fail(error) {
  errorBox.textContent = message(error);
  errorBox.hidden = false;
  show(status, "");
}

function doc() {
  try {
    return frame.contentDocument;
  } catch {
    return null;
  }
}

function style() {
  const d = doc();
  if (!d || !d.documentElement) return;
  let el = d.getElementById("symmedia-reader-style");
  if (!el) {
    el = d.createElement("style");
    el.id = "symmedia-reader-style";
    (d.head || d.documentElement).append(el);
  }
  el.textContent = `
    :root { color-scheme: light dark; font-size: ${font}%; }
    body { max-width: 40em; margin: 0 auto !important; padding: 2em 1.5em 6em !important;
           line-height: 1.6; font-family: Georgia, "Iowan Old Style", serif;
           background: Canvas; color: CanvasText; }
    img, svg { max-width: 100%; height: auto; }
    a { color: LinkText; }`;
}

function scroller() {
  const d = doc();
  return d ? d.scrollingElement || d.documentElement : null;
}

// Share of the current document above the top of the frame.
function docFraction() {
  const s = scroller();
  if (!s) return 0;
  const room = s.scrollHeight - frame.clientHeight;
  return room > 0 ? Math.min(1, Math.max(0, s.scrollTop / room)) : 1;
}

function chapter() {
  const toc = book?.epub?.toc || [];
  const d = doc();
  const top = (scroller()?.scrollTop || 0) + 48;
  let current = null;
  toc.forEach((entry, i) => {
    if (entry.spine === null || entry.spine === undefined) return;
    if (entry.spine < spine) current = i;
    if (entry.spine === spine) {
      const target = entry.fragment && d ? d.getElementById(entry.fragment) : null;
      const offset = target ? target.getBoundingClientRect().top + (scroller()?.scrollTop || 0) : 0;
      if (offset <= top) current = i;
    }
  });
  return current;
}

function fraction() {
  const count = book?.epub?.spine?.length || 1;
  return Math.min(1, (spine + docFraction()) / count);
}

// The menu entry for a contents index: itself, or the last shown one before it.
function shownChapter(c) {
  let shown = c;
  for (const option of tocSelect.options) {
    if (Number(option.value) <= c) shown = Number(option.value);
  }
  return shown;
}

async function save(keepalive = false) {
  if (!book || book.container !== "epub") return;
  const c = chapter();
  if (c !== null) tocSelect.value = String(shownChapter(c));
  const body = {
    file_id: fileId,
    locator: { spine, fraction: Math.round(docFraction() * 1000) / 1000 },
    fraction: Math.round(fraction() * 1000) / 1000,
    finished,
  };
  if (c !== null) body.chapter = c;
  try {
    await fetch(`/api/v1/titles/${titleId}/reading`, {
      method: "PUT",
      credentials: "same-origin",
      keepalive,
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
    });
  } catch {
    /* the next save catches up */
  }
}

function onScroll() {
  if (Date.now() - lastSaved > 4000) {
    lastSaved = Date.now();
    save();
  }
}

// `floor`: contents entry the position must not be before; the share of a document differs with
// the screen size, so on another device the saved share alone can land a little earlier.
function load(index, at = 0, fragment = null, floor = null) {
  const list = book.epub.spine;
  spine = Math.min(Math.max(index, 0), list.length - 1);
  frame.addEventListener(
    "load",
    () => {
      style();
      const s = scroller();
      const d = doc();
      if (fragment && d?.getElementById(fragment)) {
        d.getElementById(fragment).scrollIntoView();
      } else if (s && at > 0) {
        s.scrollTop = at * (s.scrollHeight - frame.clientHeight);
        const entry = floor === null ? null : book.epub.toc[floor];
        const anchor = entry && entry.spine === spine && entry.fragment ? d?.getElementById(entry.fragment) : null;
        if (anchor) {
          const top = anchor.getBoundingClientRect().top + s.scrollTop;
          if (top > s.scrollTop) s.scrollTop = top;
        }
      }
      frame.contentWindow?.addEventListener("scroll", onScroll, { passive: true });
      d?.addEventListener("keydown", key);
      show(status, `${spine + 1} / ${list.length}`);
      save();
    },
    { once: true },
  );
  frame.src = list[spine].url;
}

function page(direction) {
  const s = scroller();
  if (!s) return;
  const end = s.scrollTop + frame.clientHeight >= s.scrollHeight - 4;
  const start = s.scrollTop <= 0;
  if (direction > 0 && end) {
    if (spine + 1 < book.epub.spine.length) load(spine + 1);
    return;
  }
  if (direction < 0 && start) {
    if (spine > 0) load(spine - 1, 1);
    return;
  }
  s.scrollBy({ top: direction * frame.clientHeight * 0.9 });
}

function key(event) {
  if (["ArrowRight", "PageDown", " "].includes(event.key)) {
    event.preventDefault();
    page(1);
  } else if (["ArrowLeft", "PageUp"].includes(event.key)) {
    event.preventDefault();
    page(-1);
  }
}

function goChapter(i) {
  const entry = Number.isInteger(i) ? book.epub.toc[i] : null;
  if (!entry || entry.spine === null || entry.spine === undefined) return false;
  load(entry.spine, 0, entry.fragment);
  return true;
}

async function markRead() {
  finished = true;
  const toc = book?.epub?.toc || [];
  const body = { file_id: fileId, locator: { spine }, fraction: 1, finished: true };
  if (toc.length) body.chapter = toc.length - 1;
  try {
    await api("PUT", `/api/v1/titles/${titleId}/reading`, body);
    show(status, i18n.saved, "positive");
  } catch (error) {
    fail(error);
  }
}

async function start() {
  show(status, i18n.reader_loading);
  try {
    book = await api("POST", `/api/v1/files/${fileId}/open`);
  } catch (error) {
    fail(error);
    return;
  }
  document.getElementById("reader-read").addEventListener("click", markRead);
  if (book.container !== "epub") {
    // PDF: the browser's viewer keeps its own page; reading ends with "mark as read".
    root.classList.add("is-pdf");
    frame.removeAttribute("sandbox");
    frame.src = book.url;
    show(status, "");
    return;
  }
  // The menu shows two levels of the contents, indented; deeper sections and entries outside
  // the reading order stay out (a lexicon would list thousands). Values stay contents indices.
  tocSelect.replaceChildren(
    ...book.epub.toc.flatMap((entry, i) => {
      if (entry.spine === null || entry.spine === undefined || (entry.level || 0) > 1) return [];
      const option = document.createElement("option");
      option.value = String(i);
      option.textContent = "\u00a0\u00a0\u00a0".repeat(entry.level || 0) + entry.title;
      return [option];
    }),
  );
  tocSelect.addEventListener("change", () => goChapter(Number(tocSelect.value)));
  document.getElementById("reader-prev").addEventListener("click", () => page(-1));
  document.getElementById("reader-next").addEventListener("click", () => page(1));
  for (const [id, step] of [["reader-smaller", -10], ["reader-larger", 10]]) {
    document.getElementById(id).addEventListener("click", () => {
      // Keep the reading position: the element at the top stays at the top after the reflow.
      const d = doc();
      const anchor = d?.elementFromPoint(frame.clientWidth / 2, 4);
      const before = anchor?.getBoundingClientRect().top ?? 0;
      font = Math.min(200, Math.max(70, font + step));
      localStorage.setItem(FONT_KEY, String(font));
      style();
      const s = scroller();
      if (s && anchor && anchor !== d.body && anchor !== d.documentElement) {
        s.scrollTop += anchor.getBoundingClientRect().top - before;
      }
    });
  }
  document.addEventListener("keydown", key);
  const wanted = new URLSearchParams(location.search).get("chapter");
  if (wanted !== null && wanted !== "") {
    // Once only: a reload continues where reading stopped, not at the linked chapter.
    history.replaceState(null, "", location.pathname);
    if (goChapter(Number(wanted))) return;
  }
  let resume = null;
  try {
    const reading = await api("GET", `/api/v1/titles/${titleId}/reading`);
    resume = (reading.progress || []).find((p) => p.file_id === fileId && !p.finished);
  } catch {
    /* start at the beginning */
  }
  load(resume?.locator?.spine || 0, resume?.locator?.fraction || 0, null, resume?.chapter ?? null);
}

addEventListener("pagehide", () => save(true));
start();
