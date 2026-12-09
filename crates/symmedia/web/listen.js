// Audiobook player (Stufe 2, R27): the files of the audiobook format one after the other with
// one position across all of them, chapters to jump to, speed and 30-second steps. Progress
// goes to the server every 10 s, on pause and when leaving; the last chapter ends it.
import { api, i18n, message, show } from "/assets/app.js";

const root = document.getElementById("listen");
const audio = document.getElementById("listen-audio");
const status = document.getElementById("listen-status");
const errorBox = document.getElementById("listen-error");
const speed = document.getElementById("listen-speed");
const list = document.getElementById("listen-chapters");
const titleId = Number(root.dataset.titleId);
const SPEED_KEY = "symmedia-listen-speed";
let format = null;
let offsets = [];
let current = -1;
let urls = new Map();
let lastSaved = 0;

function fail(error) {
  errorBox.textContent = message(error);
  errorBox.hidden = false;
  show(status, "");
}

function position() {
  return current < 0 ? 0 : offsets[current] + (audio.currentTime || 0);
}

function chapterAt(pos) {
  let index = 0;
  format.chapters.forEach((c, i) => {
    if ((c.offset ?? 0) <= pos + 0.5) index = i;
  });
  return index;
}

function clock(seconds) {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const rest = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${rest}` : `${m}:${rest}`;
}

function mark() {
  const pos = position();
  const index = chapterAt(pos);
  for (const button of list.querySelectorAll("button")) {
    button.setAttribute("aria-current", Number(button.dataset.index) === index ? "true" : "false");
  }
  show(status, `${clock(pos)} / ${clock(format.duration || 0)}`);
}

async function save(keepalive = false, done = false) {
  if (!format || current < 0) return;
  const pos = position();
  const total = format.duration || 0;
  const fraction = done ? 1 : total > 0 ? Math.min(1, pos / total) : 0;
  try {
    await fetch(`/api/v1/titles/${titleId}/reading`, {
      method: "PUT",
      credentials: "same-origin",
      keepalive,
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        file_id: format.files[current],
        locator: { position: Math.round(pos * 10) / 10 },
        chapter: chapterAt(pos),
        fraction: Math.round(fraction * 1000) / 1000,
        finished: done,
      }),
    });
  } catch {
    /* the next save catches up */
  }
}

async function url(fileId) {
  if (!urls.has(fileId)) {
    const opened = await api("POST", `/api/v1/files/${fileId}/open`);
    urls.set(fileId, opened.url);
  }
  return urls.get(fileId);
}

// Plays the format from `pos` seconds (across all files).
async function seek(pos, play = true) {
  let index = 0;
  offsets.forEach((o, i) => {
    if (o <= pos) index = i;
  });
  const within = Math.max(0, pos - offsets[index]);
  try {
    if (index !== current) {
      current = index;
      audio.src = await url(format.files[index]);
      await new Promise((resolve) => audio.addEventListener("loadedmetadata", resolve, { once: true }));
      audio.playbackRate = Number(speed.value);
    }
    audio.currentTime = within;
    mark();
    if (play) await audio.play().catch(() => {});
  } catch (error) {
    fail(error);
  }
}

async function start() {
  try {
    const detail = await api("GET", `/api/v1/titles/${titleId}`);
    format = (detail.formats || []).find((f) => f.format === "audiobook");
  } catch (error) {
    fail(error);
    return;
  }
  if (!format) return;
  // Start of every file within the format, from the first chapter of each file.
  offsets = format.files.map((id) => {
    const c = format.chapters.find((x) => x.file_id === id);
    return c ? (c.offset ?? 0) - (c.start ?? 0) : 0;
  });
  list.replaceChildren(
    ...format.chapters.map((c, i) => {
      const li = document.createElement("li");
      const button = document.createElement("button");
      button.type = "button";
      button.className = "chapter";
      button.dataset.index = String(i);
      const name = document.createElement("span");
      name.textContent = c.title;
      const at = document.createElement("span");
      at.className = "caption";
      at.textContent = clock(c.offset ?? 0);
      button.append(name, at);
      button.addEventListener("click", () => seek(c.offset ?? 0));
      li.append(button);
      return li;
    }),
  );
  speed.value = localStorage.getItem(SPEED_KEY) || "1";
  speed.addEventListener("change", () => {
    audio.playbackRate = Number(speed.value);
    localStorage.setItem(SPEED_KEY, speed.value);
  });
  document.getElementById("listen-back").addEventListener("click", () => seek(Math.max(0, position() - 30)));
  document.getElementById("listen-forward").addEventListener("click", () => seek(position() + 30));
  const wanted = new URLSearchParams(location.search).get("chapter");
  let from = 0;
  if (wanted !== null && format.chapters[Number(wanted)]) {
    // Once only: a reload continues where listening stopped, not at the linked chapter.
    history.replaceState(null, "", location.pathname);
    from = format.chapters[Number(wanted)].offset ?? 0;
  } else {
    try {
      const reading = await api("GET", `/api/v1/titles/${titleId}/reading`);
      const own = (reading.progress || []).find((p) => p.format === "audiobook" && !p.finished);
      from = own?.locator?.position || 0;
    } catch {
      /* from the start */
    }
  }
  await seek(from, false);
}

audio.addEventListener("timeupdate", () => {
  mark();
  if (Date.now() - lastSaved > 10_000) {
    lastSaved = Date.now();
    save();
  }
});
audio.addEventListener("pause", () => save());
audio.addEventListener("ended", async () => {
  if (current + 1 < format.files.length) {
    await seek(offsets[current + 1]);
  } else {
    await save(false, true);
    show(status, i18n.saved, "positive");
  }
});
addEventListener("pagehide", () => save(true));
start();
