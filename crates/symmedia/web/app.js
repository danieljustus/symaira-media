// Symaira Media web UI. Pages are rendered by the server; this file sends forms to the JSON API
// (one authorization path) and adds small behaviours: confirm dialog, folder picker, copy, dates.
import { mountTopo } from "/assets/symaira-topo.js";

export const i18n = JSON.parse(document.getElementById("sym-i18n")?.textContent || "{}");
const lang = document.documentElement.lang || "en";
let topo = null;

const navigation = document.querySelector("details.navigation");
if (navigation) {
  const narrow = matchMedia("(max-width: 820px)");
  const adapt = () => { navigation.open = !narrow.matches || navigation.contains(document.activeElement); };
  adapt();
  narrow.addEventListener("change", adapt);
}

// A portrait the source no longer has leaves the symbol behind it.
for (const img of document.querySelectorAll("img[data-optional]")) {
  if (img.complete && img.src && !img.naturalWidth) img.remove();
  else img.addEventListener("error", () => img.remove(), { once: true });
}

// Browsers leave a tile alone that is half in view; the keyboard needs all of it.
document.addEventListener("focusin", (event) => {
  event.target.closest(".shelf > *")?.scrollIntoView({ block: "nearest", inline: "nearest" });
});

function expand(target) {
  for (let section = target?.closest("details"); section; section = section.parentElement?.closest("details")) {
    section.open = true;
  }
}

function revealFragment() {
  const target = document.getElementById(location.hash.slice(1));
  if (!target?.closest("details")) return;
  expand(target);
  const focus = target.matches("details") ? target.querySelector("summary") : target;
  if (focus.tabIndex < 0) focus.tabIndex = -1;
  focus.focus();
  target.scrollIntoView();
}
revealFragment();
window.addEventListener("hashchange", revealFragment);
document.addEventListener("invalid", event => {
  const field = event.target;
  const closed = field.closest("details:not([open])");
  expand(field);
  // WebKit cannot focus a field whose section was closed when it reported it, and shows no
  // message either; report the first one again now that it is visible.
  if (closed && field === field.form?.querySelector(":invalid")) requestAnimationFrame(() => field.reportValidity());
}, true);

export function message(error) {
  const reason = error?.details?.reason;
  const text = (reason && i18n.errors?.[reason]) || i18n.errors?.[error?.code] || i18n.generic;
  // Quota errors name the moment of the next free wish (R52).
  const next = error?.details?.next_at;
  if (!next) return text;
  const when = new Intl.DateTimeFormat(document.documentElement.lang, { dateStyle: "medium", timeStyle: "short" });
  return `${text} ${when.format(new Date(next * 1000))}.`;
}

export function show(element, text, tone) {
  if (!element) return;
  element.textContent = text || "";
  element.classList.remove("tone-critical", "tone-positive");
  if (tone) element.classList.add(`tone-${tone}`);
}

export async function api(method, url, body) {
  let response;
  try {
    response = await fetch(url, {
      method,
      credentials: "same-origin",
      headers: body === undefined ? {} : { "content-type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw { code: "offline", message: i18n.offline };
  }
  const text = await response.text();
  let data = {};
  try {
    data = text ? JSON.parse(text) : {};
  } catch {
    data = {};
  }
  if (!response.ok) throw data.error || { code: response.status >= 500 ? "internal" : "invalid_request" };
  return data;
}

function setBusy(button, busy) {
  if (!button) return;
  button.disabled = busy;
  button.setAttribute("aria-busy", busy ? "true" : "false");
}

function state(name) {
  try {
    topo?.setState(name);
  } catch {
    /* topography is decoration only */
  }
}

// Collects named fields as JSON. data-type: int, float, list, names (people, separated by
// semicolons), set, upper, json, ref (Wikidata Q-id or TVmaze number), clearable (sent even when
// empty, so the server can clear it).
// data-option puts the field into the nested `options` object, data-in="x" into `x`.
function payload(form) {
  // Path map: two visible fields become one JSON entry.
  const map = form.querySelector("[data-path-map]");
  if (map) {
    const remote = form.elements.map_remote?.value.trim();
    const local = form.elements.map_local?.value.trim();
    map.value = JSON.stringify(remote && local ? [{ remote, local }] : []);
  }
  const body = {};
  for (const el of form.elements) {
    if (!el.name || el.disabled || el.dataset.skip !== undefined || el.closest("[hidden]")) continue;
    const type = el.dataset.type;
    const group = el.dataset.option !== undefined ? "options" : el.dataset.in;
    const target = group ? (body[group] ??= {}) : body;
    if (el.type === "checkbox") {
      // data-type="set": checked values of all boxes with this name, as a list.
      if (type === "set") {
        target[el.name] ??= [];
        if (el.checked) target[el.name].push(el.value);
      } else target[el.name] = el.checked;
      continue;
    }
    if (el.type === "radio") {
      if (el.checked) target[el.name] = type === "int" ? Number.parseInt(el.value, 10) : el.value;
      continue;
    }
    const value = el.type === "password" || el.dataset.secret !== undefined ? el.value : el.value.trim();
    if (type === "list") {
      target[el.name] = value.split(/[\s,;]+/).filter(Boolean).map((v) => v.toLowerCase());
      continue;
    }
    if (type === "clearable") {
      target[el.name] = value;
      continue;
    }
    if (value === "") continue;
    if (type === "bool") target[el.name] = value === "true";
    else if (type === "int") target[el.name] = Number.parseInt(value, 10);
    else if (type === "float") target[el.name] = Number.parseFloat(value.replace(",", "."));
    else if (type === "names") target[el.name] = value.split(";").map((v) => v.trim()).filter(Boolean);
    else if (type === "json") target[el.name] = JSON.parse(value);
    else if (type === "upper") target[el.name] = value.toUpperCase();
    else if (type === "ref") {
      if (/^q\d+$/i.test(value)) target.wikidata_id = value.toUpperCase();
      else target.tvmaze_id = Number.parseInt(value, 10);
    } else target[el.name] = value;
  }
  return body;
}

function confirmDialog(form) {
  const dialog = document.getElementById("confirm-dialog");
  if (!dialog?.showModal) return Promise.resolve(window.confirm(form.dataset.confirm));
  dialog.querySelector("p").textContent = form.dataset.confirm;
  const confirmBtn = dialog.querySelector("[value=confirm]");
  confirmBtn.textContent =
    form.querySelector("[type=submit]")?.textContent.trim() ||
    confirmBtn.dataset.defaultLabel ||
    "OK";
  dialog.returnValue = "";
  dialog.showModal();
  return new Promise((resolve) =>
    dialog.addEventListener("close", () => resolve(dialog.returnValue === "confirm"), { once: true }),
  );
}

function after(form, data, status) {
  if (form.dataset.fill) {
    for (const pair of form.dataset.fill.split(",")) {
      // "~key" puts this page's origin in front of a path from the answer.
      const [name, selector] = pair.split(":");
      const key = name.replace(/^~/, "");
      const target = document.querySelector(selector);
      if (!target) continue;
      let value = String(data[key] ?? "");
      if (value && name.startsWith("~")) {
        value = location.origin + value;
      }
      if (target.tagName === "IMG") {
        target.src = value;
        target.hidden = !value;
      } else if (target.tagName === "A") {
        target.href = value || "#";
        target.closest("p")?.toggleAttribute("hidden", !value);
      }
      else if (target.tagName === "INPUT") target.value = value;
      else target.textContent = value;
    }
  }
  if (form.dataset.reveal) {
    const target = document.querySelector(form.dataset.reveal);
    if (target) target.hidden = false;
  }
  const next = form.dataset.next;
  if (next === "reload") location.reload();
  else if (next === "saved") show(status, i18n.saved, "positive");
  // "{key}" takes a value from the answer, e.g. the id of what was just made.
  else if (next) location.assign(next.replace(/\{(\w+)\}/g, (_, key) => encodeURIComponent(data[key] ?? "")));
}

// Watch now (D108): follows the wish until the film plays, then opens the player.
async function followWatchNow(card) {
  const line = card.querySelector(".watch-now-state");
  const actions = card.querySelector(".watch-now-actions");
  for (;;) {
    let s = null;
    try {
      s = await api("GET", `/api/v1/watch-now/${card.dataset.watchNow}`);
    } catch {
      /* try again with the next tick */
    }
    if (s?.state === "ready" && s.file_id) return location.assign(`/watch/${s.file_id}`);
    if (s?.state === "ready" && s.title_id) return location.assign(`/titles/${s.title_id}`);
    // Kept from another device or tab: the page then has nothing left to decide.
    if (s?.kept && actions) return location.reload();
    if (s) {
      const missing = s.nothing_fits?.missing;
      line.textContent = missing
        ? card.dataset.otherLanguages.replace("{languages}", missing.map(code => i18n.languages[code] ?? code).join(", "))
        : card.dataset[s.state.replace(/_(\w)/g, (_, c) => c.toUpperCase())] || "";
      if (["failed", "not_found", "gone"].includes(s.state)) {
        if (actions) actions.hidden = s.state === "gone";
        return;
      }
    }
    await new Promise(resolve => setTimeout(resolve, 500));
  }
}
const watchNowCard = document.querySelector("[data-watch-now]");
if (watchNowCard) followWatchNow(watchNowCard);

// The empty library (D76) says that copied files appear by themselves: it looks for them and
// loads again once it has something else to say.
const waiting = document.querySelector("[data-await-titles]");
async function awaitTitles() {
  if (!document.hidden) {
    try {
      const page = await (await fetch(location.href, { credentials: "same-origin" })).text();
      const now = new DOMParser().parseFromString(page, "text/html").querySelector("[data-await-titles]");
      if (now?.textContent !== waiting.textContent) return location.reload();
    } catch {
      /* the server is away; the next look tries again */
    }
  }
  setTimeout(awaitTitles, 4000);
}
if (waiting) setTimeout(awaitTitles, 4000);

document.addEventListener("submit", async (event) => {
  const form = event.target.closest("form[data-api]");
  if (!form) return;
  event.preventDefault();
  const status = form.querySelector(":scope > .form-status");
  for (const input of form.querySelectorAll("[data-match]")) {
    if (input.value !== form.elements[input.dataset.match]?.value) {
      show(status, i18n.passwords_differ, "critical");
      input.focus();
      return;
    }
  }
  if (form.dataset.confirm && !(await confirmDialog(form))) return;
  const button = event.submitter || form.querySelector("[type=submit]");
  const method = form.dataset.method || "POST";
  setBusy(button, true);
  show(status, i18n.working);
  state("thinking");
  try {
    const data = await api(method, form.dataset.api, method === "DELETE" ? undefined : payload(form));
    state("idle");
    show(status, "");
    after(form, data, status);
  } catch (error) {
    state("problem");
    setTimeout(() => state("idle"), 2400);
    const code = error?.details?.reason || error?.code;
    const reveal = code && form.querySelector(`[data-reveal-on~="${code}"]`);
    if (reveal) {
      expand(reveal);
      reveal.hidden = false;
      reveal.querySelector("input")?.focus();
    }
    expand(form);
    show(status, error?.code === "offline" ? i18n.offline : message(error), "critical");
    if (!reveal && status) {
      status.tabIndex = -1;
      status.focus();
    }
  } finally {
    setBusy(button, false);
  }
});

// Presets (quality profiles) fill their form; nothing is saved before the form's own button.
document.addEventListener("click", (event) => {
  const button = event.target.closest("[data-preset]");
  const form = button?.form;
  if (!form) return;
  for (const [name, value] of Object.entries(JSON.parse(button.dataset.preset))) {
    for (const el of form.querySelectorAll(`[name="${name}"]`)) {
      if (el.type !== "checkbox") el.value = value;
      else el.checked = Array.isArray(value) ? value.includes(el.value) : value;
    }
  }
  show(form.querySelector(".preset-status"), button.dataset.filled, "positive");
});

// A switch that applies at once (advanced view, D76) sends its form on change.
document.addEventListener("change", (event) => {
  if (event.target.matches("[data-autosubmit]")) event.target.form?.requestSubmit();
});

// "Show password": switches the named field between hidden and readable.
document.addEventListener("change", (event) => {
  const box = event.target.closest("[data-show-password]");
  const field = box && document.querySelector(box.dataset.showPassword);
  if (field) field.type = box.checked ? "text" : "password";
});

// Copy buttons; the clipboard API needs HTTPS or localhost, so fall back to selection.
document.addEventListener("click", async (event) => {
  const button = event.target.closest("[data-copy]");
  if (!button) return;
  const input = document.querySelector(button.dataset.copy);
  if (!input) return;
  try {
    await navigator.clipboard.writeText(input.value);
  } catch {
    input.select();
    document.execCommand("copy");
  }
  button.setAttribute("title", i18n.copied);
});

// Server folder picker (R39): browse subfolders, then take the current one.
for (const picker of document.querySelectorAll("[data-dir-picker]")) {
  const target = document.querySelector(picker.dataset.target);
  const panel = picker.querySelector(".dir-panel");
  const list = picker.querySelector(".dir-list");
  const current = picker.querySelector(".dir-current");
  const status = panel.querySelector(".form-status");
  let here = "";
  const item = (label, path) => {
    const li = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.className = "dir-item";
    button.textContent = label;
    button.addEventListener("click", () => load(path));
    li.append(button);
    return li;
  };
  async function load(path) {
    show(status, i18n.working);
    try {
      const data = await api("GET", "/api/v1/fs/dirs" + (path ? `?path=${encodeURIComponent(path)}` : ""));
      here = data.path;
      current.textContent = data.path;
      const items = [];
      if (data.parent) items.push(item(`↑ ${i18n.folder_up}`, data.parent));
      const base = data.path.endsWith("/") ? data.path : `${data.path}/`;
      for (const name of data.dirs) items.push(item(name, base + name));
      list.replaceChildren(...items);
      show(status, data.dirs.length ? "" : i18n.folder_empty);
    } catch (error) {
      show(status, message(error), "critical");
    }
  }
  picker.querySelector("[data-dir-open]").addEventListener("click", () => {
    panel.hidden = !panel.hidden;
    if (!panel.hidden) load(target.value.trim());
  });
  picker.querySelector("[data-dir-use]").addEventListener("click", () => {
    target.value = here;
    panel.hidden = true;
    const folder = here.split("/").filter(Boolean).pop() || "";
    const name = target.form?.elements.name;
    if (name && !name.value) name.value = folder;
    // Preselect the kind from the folder name; a series folder kept as "films" matches nothing.
    const kind = /seri|show|tv|staffel/i.test(folder) ? "series" : /film|movie|kino/i.test(folder) ? "movie" : null;
    const radio = kind && target.form?.querySelector(`input[name=kind][value=${kind}]`);
    if (radio) radio.checked = true;
    target.focus();
  });
}

// Dates arrive as UTC; show them in the viewer's time zone.
const format = new Intl.DateTimeFormat(lang, { dateStyle: "medium", timeStyle: "short" });
function localDates(root) {
  for (const el of root.querySelectorAll("time[data-ts]")) {
    el.textContent = format.format(new Date(Number(el.dataset.ts) * 1000));
  }
}
localDates(document);

// Refresh only the activity sections. Never replace a focused or submitting control.
if (document.querySelector("[data-live-section]")) {
  const refresh = async () => {
    try {
      if (document.hidden) return;
      const response = await fetch(location.href, { cache: "no-store" });
      if (!response.ok || response.redirected) return;
      const page = new DOMParser().parseFromString(await response.text(), "text/html");
      for (const current of document.querySelectorAll("[data-live-section]")) {
        if (current.contains(document.activeElement) || current.querySelector('[aria-busy="true"], .tone-critical.form-status') || document.querySelector("dialog[open]")) continue;
        const fresh = page.getElementById(current.id);
        if (!fresh?.matches("[data-live-section]")) continue;
        localDates(fresh);
        if (!current.isEqualNode(fresh)) current.replaceWith(fresh);
      }
    } catch {
      // Keep the last known state if the server cannot be reached temporarily.
    } finally {
      setTimeout(refresh, 5000);
    }
  };
  setTimeout(refresh, 5000);
}

// Liquid Topography behind the content (D71); text and controls stay protected.
const background = document.getElementById("topo-background");
if (background) {
  try {
    const params = await (await fetch("/assets/topo.json")).json();
    topo = mountTopo(background, {
      params,
      pointerTarget: window,
      root: document,
      protect: ".sidebar, .page-head, .toolbar, .steps, .brand, .back, .player-bar, .notice",
      hill: ".card, .empty",
    });
  } catch {
    topo = null;
  }
}
