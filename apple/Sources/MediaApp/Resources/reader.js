// Reader runtime (D91). It runs in the app's own content world, never in the book's: scripts
// of the book stay off (allowsContentJavaScript = false). It lays the document out in pages
// (CSS columns) or as one scrolling column, turns pages on taps, swipes, the trackpad and the
// keyboard, reports position and selection, and paints highlights. Positions are characters of
// the document's text (Range.toString), so they mean the same sentence on every screen.
(() => {
  if (window.__symReader) return;
  const post = (message) => {
    try { window.webkit.messageHandlers.reader.postMessage(JSON.stringify(message)); } catch (e) { /* not attached yet */ }
  };
  const R = {
    cfg: { paged: true, css: '', lang: null, margin: 24, top: 48, bottom: 48, columns: 1, animate: true, touch: false, keys: true },
    page: 0, pages: 1, width: 0, height: 0, anchors: [], lastOffset: null, started: false,
  };
  window.__symReader = R;
  const doc = document;
  const body = () => doc.body || doc.documentElement;

  function styleElement() {
    let s = doc.getElementById('symmedia-style');
    if (!s) {
      s = doc.createElement('style');
      s.id = 'symmedia-style';
      (doc.head || doc.documentElement).appendChild(s);
    }
    return s;
  }

  // Books rarely carry a viewport: without one WebKit lays out 980 px wide and shrinks.
  function ensureViewport() {
    if (doc.querySelector('meta[name=viewport]')) return;
    const m = doc.createElement('meta');
    m.name = 'viewport';
    m.content = 'width=device-width, initial-scale=1';
    (doc.head || doc.documentElement).appendChild(m);
  }

  // Hyphenation needs a language; documents served as HTML ignore xml:lang.
  function ensureLanguage() {
    const root = doc.documentElement;
    if (root.getAttribute('lang')) return;
    const lang = root.getAttribute('xml:lang') || root.getAttributeNS('http://www.w3.org/XML/1998/namespace', 'lang') || R.cfg.lang;
    if (lang) root.setAttribute('lang', lang);
  }

  // Scrolling keeps its own 40em measure; the wide page margins of paged reading would crush it.
  function side() { return Math.min(R.cfg.margin, 64); }

  function layoutCSS() {
    const W = R.width, H = R.height, c = R.cfg;
    const media = `img, svg, video, image, object { max-width: 100% !important; max-height: ${Math.max(H - c.top - c.bottom - 8, 120)}px !important; object-fit: contain; break-inside: avoid; }`;
    if (!c.paged) {
      return `html { overflow-x: hidden !important; }
        body { max-width: 40em !important; margin: 0 auto !important; padding: ${c.top}px ${side()}px ${c.bottom + 40}px !important; box-sizing: border-box !important; }
        ${media}`;
    }
    const gap = 2 * c.margin;
    const column = Math.max(Math.floor(W / c.columns) - gap, 120);
    return `html { width: ${W}px !important; height: ${H}px !important; overflow: hidden !important; margin: 0 !important; padding: 0 !important; }
      body { box-sizing: border-box !important; width: ${W}px !important; height: ${H}px !important; max-width: none !important; min-width: 0 !important;
             margin: 0 !important; padding: ${c.top}px ${c.margin}px ${c.bottom}px !important; overflow: visible !important;
             column-width: ${column}px !important; column-gap: ${gap}px !important; column-fill: auto !important; }
      ${media}
      p, li, blockquote { orphans: 2; widows: 2; }
      h1, h2, h3, h4 { break-after: avoid; }`;
  }

  function measureSize() {
    R.width = Math.max(Math.floor(window.innerWidth), 200);
    R.height = Math.max(Math.floor(window.innerHeight), 200);
  }

  function countPages() {
    const b = body();
    const transform = b.style.transform, transition = b.style.transition;
    b.style.transition = 'none';
    b.style.transform = 'none';
    const width = Math.max(doc.documentElement.scrollWidth, b.scrollWidth);
    b.style.transform = transform;
    b.style.transition = transition;
    return Math.max(1, Math.ceil((width - R.cfg.margin / 2) / R.width));
  }

  R.layout = () => {
    measureSize();
    styleElement().textContent = R.cfg.css + '\n' + layoutCSS();
    if (R.cfg.paged) {
      R.pages = countPages();
      R.page = Math.min(R.page, R.pages - 1);
      place(false);
    } else {
      body().style.transform = 'none';
      R.pages = 1;
      R.page = 0;
    }
  };

  function place(animated) {
    const b = body();
    const animate = animated && R.cfg.animate;
    b.style.transition = animate ? 'transform 0.26s cubic-bezier(0.2, 0.8, 0.2, 1)' : 'none';
    b.style.transform = `translate3d(${-R.page * R.width}px, 0, 0)`;
  }

  // MARK: Positions

  function offsetOf(container, offset) {
    try {
      const r = doc.createRange();
      r.setStart(body(), 0);
      r.setEnd(container, offset);
      return r.toString().length;
    } catch (e) { return null; }
  }

  function textNodes() {
    const walker = doc.createTreeWalker(body(), NodeFilter.SHOW_TEXT);
    const list = [];
    for (let n = walker.nextNode(); n; n = walker.nextNode()) list.push(n);
    return list;
  }

  function pointAt(offset) {
    let acc = 0;
    let last = null;
    for (const n of textNodes()) {
      const len = n.data.length;
      if (offset <= acc + len && len > 0) return { node: n, offset: Math.max(offset - acc, 0) };
      acc += len;
      if (len > 0) last = n;
    }
    return last ? { node: last, offset: last.data.length } : null;
  }

  function rectAt(offset) {
    const p = pointAt(offset);
    if (!p) return null;
    const r = doc.createRange();
    const end = Math.min(p.offset + 1, p.node.data.length);
    r.setStart(p.node, Math.min(p.offset, end));
    r.setEnd(p.node, end);
    const rects = Array.from(r.getClientRects()).filter((x) => x.width > 0 || x.height > 0);
    return rects[0] || r.getBoundingClientRect();
  }

  // Page of a point in viewport coordinates of the current page.
  function pageOfX(x) {
    return Math.min(Math.max(Math.floor((x + R.page * R.width) / R.width), 0), R.pages - 1);
  }

  function pageOfOffset(offset) {
    const rect = rectAt(offset);
    return rect ? pageOfX(rect.left + 1) : 0;
  }

  function caretOffset(x, y) {
    const range = doc.caretRangeFromPoint ? doc.caretRangeFromPoint(x, y) : null;
    if (!range || !body().contains(range.startContainer)) return null;
    return offsetOf(range.startContainer, range.startOffset);
  }

  // First character on screen: probe down the first column, then across.
  R.offset = () => {
    const c = R.cfg;
    const xs = c.paged ? [c.margin + 2, c.margin + 24, R.width / (2 * c.columns)] : [Math.max((R.width - Math.min(R.width, 40 * 16)) / 2, 0) + side() + 2, R.width / 2];
    for (const x of xs) {
      for (let y = c.top + 2; y < R.height - c.bottom; y += 18) {
        const o = caretOffset(x, y);
        if (o !== null) return o;
      }
    }
    return null;
  };

  function within() {
    if (R.cfg.paged) return R.pages > 1 ? R.page / (R.pages - 1) : 0;
    const r = doc.scrollingElement;
    const room = r.scrollHeight - window.innerHeight;
    return room > 0 ? Math.min(Math.max(r.scrollTop / room, 0), 1) : 1;
  }

  function anchorPositions() {
    const out = {};
    for (const [index, fragment] of R.anchors) {
      const e = fragment ? doc.getElementById(fragment) : null;
      if (!e) { out[index] = 0; continue; }
      const rect = e.getBoundingClientRect();
      out[index] = R.cfg.paged ? pageOfX(rect.left + 1) : rect.top + doc.scrollingElement.scrollTop;
    }
    return out;
  }

  R.state = (bookmarks) => {
    const offset = R.offset();
    if (offset !== null) R.lastOffset = offset;
    const scroll = R.cfg.paged ? R.page : doc.scrollingElement.scrollTop;
    const marks = (bookmarks || []).filter((o) => (R.cfg.paged ? pageOfOffset(o) === R.page : Math.abs(rectAt(o)?.top ?? 1e9) < window.innerHeight));
    return { type: 'state', page: R.page, pages: R.pages, within: within(), offset, position: scroll, anchors: anchorPositions(), bookmarked: marks.length > 0 };
  };

  function report() { post(R.state(R.bookmarks)); }

  R.configure = (cfg) => {
    const keep = R.started ? R.lastOffset : null;
    Object.assign(R.cfg, cfg);
    ensureViewport();
    ensureLanguage();
    R.layout();
    if (keep !== null) R.goOffset(keep);
    R.started = true;
  };

  R.setAnchors = (list) => { R.anchors = list || []; };
  R.setBookmarks = (list) => { R.bookmarks = list || []; report(); };

  R.goPage = (n, animated) => {
    R.page = Math.min(Math.max(n, 0), R.pages - 1);
    place(animated);
    report();
  };
  R.goOffset = (offset) => {
    if (R.cfg.paged) { R.goPage(pageOfOffset(offset), false); return; }
    const rect = rectAt(offset);
    if (rect) doc.scrollingElement.scrollTop += rect.top - R.cfg.top;
    report();
  };
  R.goWithin = (share) => {
    if (R.cfg.paged) { R.goPage(Math.round(share * (R.pages - 1)), false); return; }
    const r = doc.scrollingElement;
    r.scrollTop = share * (r.scrollHeight - window.innerHeight);
    report();
  };
  R.goFragment = (fragment) => {
    const e = doc.getElementById(fragment);
    if (!e) { report(); return; }
    if (R.cfg.paged) { R.goPage(pageOfX(e.getBoundingClientRect().left + 1), false); return; }
    e.scrollIntoView();
    report();
  };
  // Never before `floor`, the start of the saved chapter: another screen size can put the saved
  // share of the document a little earlier.
  R.goFloor = (fragment) => {
    const e = doc.getElementById(fragment);
    if (!e) return;
    if (R.cfg.paged) {
      const p = pageOfX(e.getBoundingClientRect().left + 1);
      if (p > R.page) R.goPage(p, false);
      return;
    }
    const r = doc.scrollingElement;
    const t = e.getBoundingClientRect().top + r.scrollTop;
    if (t > r.scrollTop) { r.scrollTop = t; report(); }
  };
  R.goEnd = () => {
    if (R.cfg.paged) { R.goPage(R.pages - 1, false); return; }
    const r = doc.scrollingElement;
    r.scrollTop = r.scrollHeight;
    report();
  };

  R.next = () => {
    if (R.cfg.paged) {
      if (R.page < R.pages - 1) R.goPage(R.page + 1, true); else post({ type: 'edge', dir: 'next' });
      return;
    }
    const r = doc.scrollingElement;
    if (r.scrollTop + window.innerHeight >= r.scrollHeight - 2) { post({ type: 'edge', dir: 'next' }); return; }
    r.scrollBy({ top: window.innerHeight - R.cfg.top - R.cfg.bottom, behavior: R.cfg.animate ? 'smooth' : 'auto' });
    setTimeout(report, 350);
  };
  R.prev = () => {
    if (R.cfg.paged) {
      if (R.page > 0) R.goPage(R.page - 1, true); else post({ type: 'edge', dir: 'prev' });
      return;
    }
    const r = doc.scrollingElement;
    if (r.scrollTop <= 1) { post({ type: 'edge', dir: 'prev' }); return; }
    r.scrollBy({ top: -(window.innerHeight - R.cfg.top - R.cfg.bottom), behavior: R.cfg.animate ? 'smooth' : 'auto' });
    setTimeout(report, 350);
  };

  // MARK: Highlights

  function unpaint(id) {
    const marks = doc.querySelectorAll(id ? `mark[data-sym="${id}"]` : 'mark[data-sym]');
    const parents = new Set();
    marks.forEach((m) => {
      const p = m.parentNode;
      while (m.firstChild) p.insertBefore(m.firstChild, m);
      p.removeChild(m);
      parents.add(p);
    });
    parents.forEach((p) => p.normalize());
  }

  function textBetween(start, end) {
    const a = pointAt(start), b = pointAt(end);
    if (!a || !b) return '';
    const r = doc.createRange();
    r.setStart(a.node, a.offset);
    r.setEnd(b.node, b.offset);
    return r.toString();
  }

  function wrap(entry) {
    const pieces = [];
    let acc = 0;
    for (const n of textNodes()) {
      const len = n.data.length;
      const s = Math.max(entry.start, acc), e = Math.min(entry.end, acc + len);
      if (s < e && n.data.slice(s - acc, e - acc).trim().length > 0) pieces.push([n, s - acc, e - acc]);
      acc += len;
      if (acc >= entry.end) break;
    }
    for (const [node, s, e] of pieces) {
      let n = node;
      if (s > 0) n = n.splitText(s);
      if (e - s < n.data.length) n.splitText(e - s);
      const mark = doc.createElement('mark');
      mark.setAttribute('data-sym', entry.id);
      mark.className = `symmedia-hl c-${entry.color || 'yellow'}${entry.note ? ' has-note' : ''}`;
      n.parentNode.insertBefore(mark, n);
      mark.appendChild(n);
    }
  }

  // Paints this document's highlights; entries whose text no longer matches (another edition
  // of the book) stay unpainted and are reported back.
  R.paint = (list) => {
    unpaint(null);
    const missing = [];
    for (const entry of list || []) {
      if (entry.quote) {
        const now = textBetween(entry.start, entry.end).replace(/\s+/g, ' ').trim();
        const was = entry.quote.replace(/\s+/g, ' ').trim();
        if (now.slice(0, 40) !== was.slice(0, 40)) { missing.push(entry.id); continue; }
      }
      wrap(entry);
    }
    return JSON.stringify(missing);
  };

  R.goAnnotation = (start) => R.goOffset(start);

  function rectJSON(r) { return { x: r.left, y: r.top, w: r.width, h: r.height }; }

  R.clearSelection = () => { const s = window.getSelection(); if (s) s.removeAllRanges(); };

  let selectionTimer = null;
  function reportSelection() {
    const s = window.getSelection();
    if (!s || s.isCollapsed || s.rangeCount === 0) { post({ type: 'selection', text: null }); return; }
    const r = s.getRangeAt(0);
    if (!body().contains(r.commonAncestorContainer)) return;
    const start = offsetOf(r.startContainer, r.startOffset);
    const end = offsetOf(r.endContainer, r.endOffset);
    const text = r.toString();
    if (start === null || end === null || !text.trim()) { post({ type: 'selection', text: null }); return; }
    post({ type: 'selection', text: text.slice(0, 4000), start, end, rect: rectJSON(r.getBoundingClientRect()) });
  }
  doc.addEventListener('selectionchange', () => {
    clearTimeout(selectionTimer);
    selectionTimer = setTimeout(reportSelection, 120);
  });

  // MARK: Gestures

  function hasSelection() { const s = window.getSelection(); return s && !s.isCollapsed; }

  function tapAt(x, target) {
    const mark = target && target.closest ? target.closest('mark[data-sym]') : null;
    if (mark) { post({ type: 'annotation', id: mark.getAttribute('data-sym'), rect: rectJSON(mark.getBoundingClientRect()) }); return; }
    if (target && target.closest && target.closest('a[href]')) return;
    const share = x / window.innerWidth;
    if (R.cfg.paged && share < 0.28) R.prev();
    else if (R.cfg.paged && share > 0.72) R.next();
    else post({ type: 'tap' });
  }

  let touch = null;
  let selectedAtStart = false;
  doc.addEventListener('touchstart', (e) => {
    if (!R.cfg.touch || e.touches.length !== 1) { touch = null; return; }
    selectedAtStart = hasSelection();
    const t = e.touches[0];
    touch = { x: t.clientX, y: t.clientY, at: Date.now(), target: e.target };
  }, { passive: true });
  doc.addEventListener('touchend', (e) => {
    if (!R.cfg.touch || !touch) return;
    const t = e.changedTouches[0];
    const dx = t.clientX - touch.x, dy = t.clientY - touch.y, dt = Date.now() - touch.at;
    const start = touch;
    touch = null;
    if (selectedAtStart || hasSelection()) return;
    if (Math.abs(dx) > 40 && Math.abs(dx) > Math.abs(dy) * 1.4 && dt < 700) {
      if (R.cfg.paged) { if (dx < 0) R.next(); else R.prev(); }
      return;
    }
    if (Math.abs(dx) < 10 && Math.abs(dy) < 10 && dt < 350) tapAt(start.x, start.target);
  }, { passive: true });

  doc.addEventListener('click', (e) => {
    if (R.cfg.touch || e.button !== 0 || hasSelection()) return;
    tapAt(e.clientX, e.target);
  }, true);

  // Trackpad and mouse wheel turn one page per gesture: after a turn the wheel is ignored until
  // it rests for a moment, so the momentum of one swipe never turns two pages.
  let wheelArmed = true, wheelSum = 0, wheelRest = null;
  doc.addEventListener('wheel', (e) => {
    if (!R.cfg.paged) return;
    e.preventDefault();
    clearTimeout(wheelRest);
    wheelRest = setTimeout(() => { wheelArmed = true; wheelSum = 0; }, 180);
    if (!wheelArmed) return;
    wheelSum += Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : e.deltaY;
    if (Math.abs(wheelSum) > 50) {
      wheelArmed = false;
      if (wheelSum > 0) R.next(); else R.prev();
    }
  }, { passive: false });

  doc.addEventListener('keydown', (e) => {
    if (!R.cfg.keys || e.metaKey || e.ctrlKey || e.altKey) return;
    const forward = ['ArrowRight', 'PageDown'].includes(e.key) || (e.key === ' ' && !e.shiftKey) || (R.cfg.paged && e.key === 'ArrowDown');
    const backward = ['ArrowLeft', 'PageUp'].includes(e.key) || (e.key === ' ' && e.shiftKey) || (R.cfg.paged && e.key === 'ArrowUp');
    if (forward) { e.preventDefault(); R.next(); } else if (backward) { e.preventDefault(); R.prev(); }
  });

  let resizeTimer = null;
  window.addEventListener('resize', () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      if (!R.started) return;
      const keep = R.lastOffset;
      R.layout();
      if (keep !== null) R.goOffset(keep); else report();
    }, 60);
  });

  // Lays out again where the reader is; for content that changes size after the first layout.
  let relayoutTimer = null;
  function relayoutSoon() {
    clearTimeout(relayoutTimer);
    relayoutTimer = setTimeout(() => {
      if (!R.started) return;
      const keep = R.lastOffset;
      R.layout();
      if (keep !== null) R.goOffset(keep); else report();
    }, 30);
  }

  // The page shows once its images are in (at most a short wait): a cover arriving later would
  // pop in, and WebKit does not repaint images in a moved multi-column body on its own.
  R.settle = (done) => {
    const waiting = Array.from(doc.images).filter((i) => !i.complete);
    if (!waiting.length) { done(); return; }
    let finished = false;
    const finish = () => {
      if (finished) return;
      finished = true;
      R.layout();
      done();
    };
    let left = waiting.length;
    waiting.forEach((i) => {
      const one = () => { if (--left === 0) finish(); };
      i.addEventListener('load', one, { once: true });
      i.addEventListener('error', one, { once: true });
    });
    setTimeout(finish, 800);
  };
  R.ready = () => R.settle(() => post({ type: 'ready' }));

  // Images and web fonts arriving after the first layout change the page count.
  doc.addEventListener('load', (e) => { if (e.target && e.target.tagName === 'IMG') relayoutSoon(); }, true);
  if (doc.fonts && doc.fonts.ready) doc.fonts.ready.then(relayoutSoon);
  window.addEventListener('scroll', () => {
    if (R.cfg.paged || !R.started) return;
    clearTimeout(R.scrollTimer);
    R.scrollTimer = setTimeout(report, 150);
  }, { passive: true });
})();
