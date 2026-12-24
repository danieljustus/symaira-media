// Web player (R10): the server decides direct file or HLS; Safari plays HLS natively, other
// browsers through hls.js (D18). Progress is saved every 10 s, on pause and when leaving.
// "Skip intro" and "Next episode" (D96) follow the same rules as the apps.
import { api, i18n, message, show } from "/assets/app.js";

const video = document.getElementById("player");
const frame = video.closest(".player-frame");
const status = document.getElementById("player-status");
const errorBox = document.getElementById("player-error");
const audioWrap = document.getElementById("audio-wrap");
const audioSelect = document.getElementById("audio-select");
const subtitleWrap = document.getElementById("subtitle-wrap");
const subtitleSelect = document.getElementById("subtitle-select");
const promptBox = document.getElementById("player-prompt");
const skipButton = document.getElementById("skip-intro");
const creditsButton = document.getElementById("watch-credits");
const nextButton = document.getElementById("next-episode");
/// Seconds "Next episode" counts down before it plays by itself (as in the apps).
const COUNTDOWN = 10;
let fileId = Number(video.dataset.fileId);
const mse = Boolean(window.ManagedMediaSource || window.MediaSource);
// D18: native HLS in Safari, hls.js elsewhere (Chrome's newer native HLS player is not used).
const nativeHls =
  video.canPlayType("application/vnd.apple.mpegurl") !== "" &&
  (navigator.vendor.startsWith("Apple") || !mse);
let playback = null;
let hls = null;
let lastSaved = 0;
let prompt = null;
let creditsDismissed = false;
let countdown = COUNTDOWN;
let ticker = null;
/// The subtitle track whose text this page loads itself (see `showSubtitle`).
let shown = null;
/// The picture runs: from here on a change of the text tracks comes from the browser's menu.
let running = false;

function supports(type) {
  if (video.canPlayType(type) !== "") return true;
  const source = window.ManagedMediaSource || window.MediaSource;
  return Boolean(source?.isTypeSupported?.(type));
}

// What this browser can decode; names follow ffprobe codec names.
function capabilities() {
  const videoCodecs = ["h264"];
  if (supports('video/mp4; codecs="hvc1.1.6.L120.90"')) videoCodecs.push("hevc");
  const audio = ["aac"];
  if (supports('audio/mp4; codecs="ac-3"')) audio.push("ac3");
  if (supports('audio/mp4; codecs="ec-3"')) audio.push("eac3");
  if (supports('audio/mp4; codecs="mp4a.6B"') || supports("audio/mpeg")) audio.push("mp3");
  if (supports('audio/mp4; codecs="flac"')) audio.push("flac");
  if (supports('audio/mp4; codecs="opus"')) audio.push("opus");
  return {
    containers: ["mp4"],
    video: videoCodecs,
    audio,
    hls: nativeHls || mse,
    hdr: matchMedia("(dynamic-range: high)").matches && videoCodecs.includes("hevc"),
    subtitles: "apart",
  };
}

function loadHls() {
  if (window.Hls) return Promise.resolve();
  return new Promise((resolve, reject) => {
    const script = document.createElement("script");
    script.src = "/assets/hls.light.min.js";
    script.onload = resolve;
    script.onerror = reject;
    document.head.append(script);
  });
}

function fail(text) {
  errorBox.textContent = text;
  errorBox.hidden = false;
  show(status, "");
}

// Language by name (D76); codec and channels only tell apart two tracks of one language.
function label(track, tracks) {
  const code = track.language || "und";
  const parts = [i18n.languages?.[code] || code];
  if (tracks.filter((other) => (other.language || "und") === code).length > 1) {
    parts.push(track.codec);
    if (track.channels) parts.push(`${track.channels} ch`);
  }
  if (track.title) parts.push(track.title);
  return parts.join(" · ");
}

function fillAudio() {
  const tracks = playback.audio_tracks || [];
  audioWrap.hidden = tracks.length < 2;
  audioSelect.replaceChildren(
    ...tracks.map((track) => {
      const option = document.createElement("option");
      option.value = track.language || "";
      option.textContent = label(track, tracks);
      option.selected = track.index === playback.audio_stream;
      return option;
    }),
  );
}

// Subtitles (R12): this page fetches the text around the current position and hands it to the
// browser as cues, so its own controls and full screen show them too. Safari could read them
// from the playlist, but now and then keeps a line on screen after a jump that way.
const SUBTITLES_KEY = "symmedia.subtitles";
/// Seconds of text loaded ahead.
const AHEAD = 30;

// The language chosen last in this browser, "off" for none; blocked storage only forgets it.
function remembered(value) {
  try {
    if (value !== undefined) localStorage.setItem(SUBTITLES_KEY, value);
    return localStorage.getItem(SUBTITLES_KEY);
  } catch {
    return null;
  }
}

const selectedSubtitle = () => (playback?.subtitles || []).find((t) => String(t.id) === subtitleSelect.value);

function fillSubtitles() {
  const tracks = playback.subtitles || [];
  const wanted = remembered();
  const first = tracks.find((t) => t.id === playback.subtitle);
  // Forced subtitles translate what nobody could follow otherwise: "off" does not mean them.
  const track =
    wanted === "off" ? (first?.forced ? first : undefined) : tracks.find((t) => !t.forced && t.language === wanted) || first;
  subtitleWrap.hidden = tracks.length === 0;
  subtitleSelect.replaceChildren(
    new Option(i18n.subtitles_off, ""),
    ...tracks.map((t) => new Option(t.name, String(t.id))),
  );
  subtitleSelect.value = track ? String(track.id) : "";
  // Listed at once, so the browser's own menu offers every track.
  tracks.forEach(textTrack);
}

// Text tracks cannot be taken away again: the next episode uses those of the same name.
function textTrack(track) {
  const same = [...video.textTracks].find((t) => t.label === track.name);
  return same || video.addTextTrack("subtitles", track.name, track.language || "");
}

async function showSubtitle() {
  const track = selectedSubtitle();
  const target = track && textTrack(track);
  for (const other of video.textTracks) {
    if (other !== target) other.mode = "disabled";
  }
  shown = null;
  if (!target) return;
  target.mode = "showing";
  for (const cue of [...(target.cues || [])]) target.removeCue(cue);
  const here = { target, base: playback.url.replace(/[^/]*$/, ""), parts: [], loaded: new Set(), seen: new Set() };
  shown = here;
  if (playback.mode === "direct") {
    here.parts = [{ start: 0, end: Infinity, uri: `s${track.id}.vtt` }];
  } else {
    try {
      const list = await (await fetch(`${here.base}s${track.id}.m3u8`, { credentials: "same-origin" })).text();
      let start = 0;
      for (const [, length, uri] of list.matchAll(/#EXTINF:([\d.]+),\n(\S+)/g)) {
        here.parts.push({ start, end: start + Number(length), uri });
        start += Number(length);
      }
    } catch {
      return;
    }
  }
  loadCues();
}

function loadCues() {
  const here = shown;
  const now = video.currentTime;
  for (const part of here?.parts || []) {
    if (part.end > now && part.start < now + AHEAD && !here.loaded.has(part.uri)) loadPart(here, part);
  }
}

async function loadPart(here, part) {
  here.loaded.add(part.uri);
  try {
    const response = await fetch(here.base + part.uri, { credentials: "same-origin" });
    if (!response.ok) throw response.status;
    const text = await response.text();
    if (shown === here) addCues(here, text);
  } catch {
    // The picture goes on; the next look tries again.
    setTimeout(() => here.loaded.delete(part.uri), 5000);
  }
}

const clock = (text) => text.split(":").reduce((sum, part) => sum * 60 + Number.parseFloat(part), 0);

function addCues({ target, seen }, text) {
  for (const block of text.split("\n\n").map((b) => b.trim())) {
    const [times, ...lines] = block.split("\n");
    const match = /^(\S+) --> (\S+)(.*)$/.exec(times);
    // A subtitle across a cut is in both segments.
    if (!match || seen.has(block)) continue;
    seen.add(block);
    const cue = new VTTCue(clock(match[1]), clock(match[2]), lines.join("\n"));
    if (match[3].includes("line:0")) cue.line = 0;
    target.addCue(cue);
  }
}

function rememberSubtitle() {
  const track = selectedSubtitle();
  if (!track) remembered("off");
  else if (track.language && !track.forced) remembered(track.language);
}

// `finished` saves the file as watched to the end ("Next episode" during the credits).
async function save(keepalive = false, finished = false) {
  if (!playback || !(video.currentTime > 1)) return;
  const duration = playback.duration || (Number.isFinite(video.duration) ? video.duration : undefined);
  const position = finished && duration ? duration : video.currentTime;
  try {
    await fetch("/api/v1/progress", {
      method: "PUT",
      credentials: "same-origin",
      keepalive,
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ file_id: fileId, position, duration }),
    });
  } catch {
    /* the next save catches up */
  }
}

function stop() {
  shown = null;
  running = false;
  if (hls) {
    hls.destroy();
    hls = null;
  }
  if (playback) {
    fetch(`/api/v1/playback/${playback.playback}`, { method: "DELETE", credentials: "same-origin", keepalive: true });
    playback = null;
  }
}

// "skip" while the opening runs, "next" from the credits on or at the end without known credits.
function currentPrompt() {
  const markers = playback?.markers || [];
  const position = video.currentTime;
  if (playback?.next) {
    if (video.ended) return "next";
    const credits = markers.find((m) => m.kind === "credits");
    if (!creditsDismissed && credits && position >= credits.start) return "next";
  }
  const intro = markers.find((m) => m.kind === "intro");
  if (!video.ended && intro && position >= intro.start && position < intro.end - 0.5) return "skip";
  return null;
}

function renderNext() {
  nextButton.querySelector(".label").textContent = nextButton.dataset.template.replace("{n}", Math.max(countdown, 0));
}

function updatePrompt() {
  const next = currentPrompt();
  if (next === prompt) return;
  prompt = next;
  clearInterval(ticker);
  ticker = null;
  countdown = COUNTDOWN;
  const focused = document.activeElement;
  promptBox.hidden = !next;
  skipButton.hidden = next !== "skip";
  nextButton.hidden = next !== "next";
  creditsButton.hidden = next !== "next" || video.ended;
  // Keep keyboard focus in the player when its focused action disappears.
  if (promptBox.contains(focused) && (promptBox.hidden || focused.hidden)) {
    video.focus({ preventScroll: true });
  }
  if (next !== "next") return;
  renderNext();
  // Counts only while the picture plays or the file has ended, so a pause stops it.
  ticker = setInterval(() => {
    if (video.paused && !video.ended) return;
    countdown -= 1;
    renderNext();
    if (countdown <= 0) playNext();
  }, 1000);
}

// The next episode in this page: the video element keeps the permission to play it has from
// the first click, a new page would land on a paused player in most browsers.
async function playNext() {
  const next = playback?.next;
  if (!next) return;
  clearInterval(ticker);
  ticker = null;
  await save(false, true);
  fileId = next.file_id;
  video.dataset.fileId = String(fileId);
  history.replaceState(null, "", `/watch/${fileId}`);
  creditsDismissed = false;
  start();
  try {
    const page = new DOMParser().parseFromString(await (await fetch(`/watch/${fileId}`, { credentials: "same-origin" })).text(), "text/html");
    for (const selector of [".page-head h1", ".page-head p"]) {
      const fresh = page.querySelector(selector);
      const here = document.querySelector(selector);
      if (fresh && here) here.textContent = fresh.textContent;
    }
    document.title = page.title || document.title;
  } catch {
    /* the heading stays on the previous episode */
  }
}

async function start(audioLanguage) {
  stop();
  prompt = undefined;
  updatePrompt();
  errorBox.hidden = true;
  show(status, i18n.player_loading);
  try {
    const body = { file_id: fileId, capabilities: capabilities() };
    if (audioLanguage) body.audio_language = audioLanguage;
    playback = await api("POST", "/api/v1/playback", body);
  } catch (error) {
    fail(message(error));
    return;
  }
  const mode = i18n.modes?.[playback.mode] || playback.mode;
  show(status, playback.mode === "video_transcode" ? `${mode} (${playback.reason})` : mode);
  fillAudio();
  fillSubtitles();
  const resumeAt = playback.resume && !playback.resume.watched ? playback.resume.position : 0;
  if (playback.mode === "direct" || nativeHls) {
    video.src = playback.url;
    if (resumeAt) {
      video.addEventListener("loadedmetadata", () => { video.currentTime = resumeAt; }, { once: true });
    }
  } else {
    try {
      await loadHls();
    } catch {
      fail(i18n.errors?.unsupported_media || i18n.generic);
      return;
    }
    hls = new window.Hls({ enableWorker: false, startPosition: resumeAt || -1 });
    hls.on(window.Hls.Events.ERROR, (_, data) => {
      if (data.fatal) fail(i18n.errors?.unsupported_media || i18n.generic);
    });
    hls.loadSource(playback.url);
    hls.attachMedia(video);
  }
  showSubtitle();
  video.play().catch(() => {
    /* autoplay blocked: the controls start playback */
  });
}

video.addEventListener("timeupdate", () => {
  running = Boolean(playback) && video.currentTime > 0;
  updatePrompt();
  loadCues();
  if (Date.now() - lastSaved > 10_000) {
    lastSaved = Date.now();
    save();
  }
});
video.addEventListener("pause", () => save());
video.addEventListener("ended", () => {
  updatePrompt();
  save();
});
skipButton.addEventListener("click", () => {
  const intro = playback?.markers?.find((m) => m.kind === "intro");
  if (intro) video.currentTime = intro.end;
});
creditsButton.addEventListener("click", () => {
  creditsDismissed = true;
  updatePrompt();
});
nextButton.addEventListener("click", () => playNext());
// The browser's own full-screen button enlarges the video alone, without the prompts on top;
// the frame takes its place where the browser allows it.
document.addEventListener("fullscreenchange", () => {
  if (document.fullscreenElement === video) frame.requestFullscreen?.().catch(() => {});
});
video.addEventListener("seeking", loadCues);
subtitleSelect.addEventListener("change", () => {
  rememberSubtitle();
  showSubtitle();
});
// The browser's own menu, the only one in full screen, chooses here too. While a film loads,
// Chrome turns tracks off by itself; then the choice of this page wins.
video.textTracks.addEventListener("change", () => {
  const showing = [...video.textTracks].find((t) => t.mode === "showing");
  const track = (playback?.subtitles || []).find((t) => t.name === showing?.label);
  const value = track ? String(track.id) : "";
  if (!playback || (showing && !track) || value === subtitleSelect.value) return;
  if (!running) {
    showSubtitle();
    return;
  }
  subtitleSelect.value = value;
  rememberSubtitle();
  showSubtitle();
});
audioSelect.addEventListener("change", async () => {
  await save();
  start(audioSelect.value);
});
addEventListener("pagehide", () => {
  save(true);
  stop();
});

start();
