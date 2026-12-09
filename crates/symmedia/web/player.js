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
  video.play().catch(() => {
    /* autoplay blocked: the controls start playback */
  });
}

video.addEventListener("timeupdate", () => {
  updatePrompt();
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
audioSelect.addEventListener("change", async () => {
  await save();
  start(audioSelect.value);
});
addEventListener("pagehide", () => {
  save(true);
  stop();
});

start();
