"use strict";
const KINDS = { fix: "수정", check: "확인" };
const STATES = { waiting: "대기", running: "진행 중", done: "통과", stopped: "멈춤", paused: "일시 정지" };
/** 받아들인 수정의 고치기 전후 화면을 찍는 단계. 판정에 들지 않는 증거다. */
const SHOTS = "화면 캡처";
/** 통과한 수정을 원격의 새 브랜치로 올리는 단계와, 원격이 GitHub일 때 이어서 하는 단계. 사람이 누른 작업에만 있고, 그림에서는 한 칸이다. */
const PUBLISH = "올리기", PULL = "PR 만들기";
const WORDS = { look: "마침", now: "하는 중", bad: "문제 있음", done: "마침", cut: "끝나지 않음", skip: "하지 않음", "": "아직" };
const LANES = [
  ["running", "진행 중", (job) => job.status === "running"],
  ["deciding", "결정 필요", (job) => job.status === "stopped" || job.status === "paused"],
  ["waiting", "대기", (job) => job.status === "waiting"],
  ["done", "통과", (job) => job.status === "done"],
];
/** 진행 막대의 칸. 저장된 단계 이름을 칸 하나로 묶는다. */
const STAGES = {
  fix: [["고치기", ["고치기"]], ["새 테스트", ["새 테스트"]], ["앱 확인", ["앱 확인(고치기 전)", "앱 확인(고친 뒤)"]], ["검토", ["검토", "지적 확인"]], ["전체 테스트", ["전체 테스트"]]],
  check: [["앱 확인", ["앱 확인"]]],
};
/** 캔버스의 배치. S는 흐름 방향의 간격, C는 곁가지의 거리, D는 되돌아가는 선의 깊이, w는 되돌아가는 선이 도는 쪽. 곁가지는 그 반대쪽에 둔다. */
const LAYOUT = {
  h: { S: 230, C: 170, D: 150, u: [1, 0], w: [0, 1] },
  v: { S: 128, C: 122, D: 184, u: [0, 1], w: [1, 0] },
};
const BOX = 76;
const ICONS = {
  wrench: "M14.5 5.5a4 4 0 0 0-5 5L4 16a1.8 1.8 0 0 0 2.5 2.5l5.5-5.5a4 4 0 0 0 5-5l-2.4 2.4-2.1-.5-.5-2.1z",
  flask: "M9 3h6M10 3v6l-5.4 9.2A1.8 1.8 0 0 0 6.2 21h11.6a1.8 1.8 0 0 0 1.6-2.8L14 9V3M7.2 15h9.6",
  window: "M5 4h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2zM3 9h18M6.5 6.5h.01M9 6.5h.01",
  eye: "M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12zM12 9.2a2.8 2.8 0 1 0 0 5.6 2.8 2.8 0 0 0 0-5.6z",
  list: "M10 6h10M10 12h10M10 18h10M4 6l1.2 1.2L7.5 5M4 12l1.2 1.2L7.5 11M4 18l1.2 1.2L7.5 17",
  layers: "M12 3l9 4.5-9 4.5-9-4.5zM3 12l9 4.5 9-4.5M3 16.5l9 4.5 9-4.5",
  bolt: "M13 2.5L4.5 13.5h6.5l-1 8 8.5-11h-6.5z",
  note: "M14 3H6.5A1.5 1.5 0 0 0 5 4.5v15A1.5 1.5 0 0 0 6.5 21h11a1.5 1.5 0 0 0 1.5-1.5V8zM14 3v5h5M8.5 13h7M8.5 16.5h4.5",
  commit: "M12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7zM2.5 12h6M15.5 12h6",
  step: "M6 6h12v12H6z",
  check: "M5.5 12.5l4 4L18.5 7.5",
  alert: "M12 6.5v7M12 17.4v.1",
  pause: "M9.5 7v10M14.5 7v10",
  dash: "M7.5 12h9",
  plus: "M12 5.5v13M5.5 12h13",
  minus: "M5.5 12h13",
  fit: "M4.5 9V4.5H9M15 4.5h4.5V9M19.5 15v4.5H15M9 19.5H4.5V15",
  close: "M6.5 6.5l11 11M17.5 6.5l-11 11",
  grow: "M14 4.5h5.5V10M19.5 4.5l-6 6M10 19.5H4.5V14M4.5 19.5l6-6",
  shrink: "M19.5 10H14V4.5M14 10l6-6M4.5 14H10v5.5M10 14l-6 6",
  up: "M6.5 14.5l5.5-5.5 5.5 5.5",
  down: "M6.5 9.5l5.5 5.5 5.5-5.5",
  back: "M14.5 6.5L9 12l5.5 5.5",
  search: "M10.5 5a5.5 5.5 0 1 0 0 11 5.5 5.5 0 0 0 0-11zM14.6 14.6L19.5 19.5",
  side: "M5 4.5h14A1.5 1.5 0 0 1 20.5 6v12a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18V6A1.5 1.5 0 0 1 5 4.5zM9.5 4.5v15",
  send: "M12 15.5V4.5M7 9.5l5-5 5 5M4.5 15v3A1.5 1.5 0 0 0 6 19.5h12a1.5 1.5 0 0 0 1.5-1.5v-3",
  image: "M5 4.5h14A1.5 1.5 0 0 1 20.5 6v12a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 18V6A1.5 1.5 0 0 1 5 4.5zM4 16.5l4.5-4.5 4 4 2.5-2.5 5 5M15.5 9h.01",
  next: "M9.5 6.5L15 12l-5.5 5.5",
  sliders: "M4 7h9M17 7h3M4 17h3M11 17h9M15 4.5v5M9 14.5v5",
  person: "M12 3.5a4.2 4.2 0 1 0 0 8.4 4.2 4.2 0 0 0 0-8.4zM4 20.5c.7-4 3.9-6.2 8-6.2s7.3 2.2 8 6.2",
  handed: "M5 4v7.5A3.5 3.5 0 0 0 8.5 15H20M14.5 9.5L20 15l-5.5 5.5",
  again: "M20.5 4v5.5H15M20 14.8a8.4 8.4 0 1 1-1.9-8.5l2.4 3.2",
};

const $ = (id) => document.getElementById(id);
const SVG = "http://www.w3.org/2000/svg";
/** 거르기. 프로젝트, 상태, 종류, 제목 글자. 다시 열어도 남는다. */
const FILTER_KEY = "boxbox.filter";
const filter = { project: "", state: "", kind: "", text: "", ...JSON.parse(localStorage.getItem(FILTER_KEY) ?? "{}") };
let projects = [];
let jobs = [];
let watched = [];
let loaded = false;
const drawn = { main: "", list: "", bar: "", at: null };
/** 진행 막대를 그리려고 받은 작업 상세. 목록의 그 줄이 바뀔 때만 다시 받는다. */
const details = new Map();
/** 작업마다 캔버스의 위치와 배율, 고른 노드와 회차. */
const views = new Map();
const lanesOpen = new Set();
/** 열려 있는 작업의 캔버스. */
let canvas = null;

/** 글은 모두 textContent로 넣는다. 앱과 AI가 낸 글이 화면의 코드로 돌지 않는다. */
function el(tag, options = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(options)) {
    if (key === "class") node.className = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else if (value !== undefined && value !== false) node.setAttribute(key, value);
  }
  node.append(...children.filter((child) => child !== null && child !== undefined));
  return node;
}

function icon(name, cls = "icon") {
  const svg = document.createElementNS(SVG, "svg");
  for (const [key, value] of Object.entries({ viewBox: "0 0 24 24", class: cls, "aria-hidden": "true" })) svg.setAttribute(key, value);
  const path = document.createElementNS(SVG, "path");
  path.setAttribute("d", ICONS[name]);
  svg.append(path);
  return svg;
}

async function call(path, body) {
  const options = body === undefined ? {} : { method: "POST", headers: { "X-Boxbox": "1" }, body: JSON.stringify(body) };
  const answer = await fetch(path, options);
  const value = await answer.json();
  if (!answer.ok) throw new Error(value.message);
  return value;
}

function notice(text) {
  $("notice").textContent = text;
  $("notice").hidden = !text;
}

const two = (number) => String(number).padStart(2, "0");
/** 오늘이면 시각만, 아니면 날짜와 시각. */
function clock(seconds) {
  const date = new Date(seconds * 1000);
  const time = `${two(date.getHours())}:${two(date.getMinutes())}`;
  return date.toDateString() === new Date().toDateString() ? time : `${date.getMonth() + 1}.${two(date.getDate())} ${time}`;
}

function span(from, to) {
  const seconds = Math.max(0, (to ?? Date.now() / 1000) - from);
  if (seconds < 60) return `${Math.round(seconds)}초`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}분`;
  return `${Math.floor(seconds / 3600)}시간 ${Math.floor((seconds % 3600) / 60)}분`;
}

/** 지금까지 걸린 시간. 화면을 다시 그리지 않고 글자만 바꾼다. */
const live = (from, after = "") => el("span", { class: "live", "data-from": from, "data-after": after }, span(from) + after);
function tick() {
  for (const node of document.querySelectorAll(".live")) node.textContent = span(Number(node.dataset.from)) + node.dataset.after;
}

/** 다시 그린 뒤에도 키보드 초점이 같은 자리에 남게 한다. */
function keep(draw) {
  const key = document.activeElement?.dataset?.key;
  draw();
  if (key && (document.activeElement === document.body || !document.activeElement?.isConnected)) {
    document.querySelector(`[data-key="${CSS.escape(key)}"]`)?.focus({ preventScroll: true });
  }
}

const selected = () => Number(location.hash.slice(1)) || null;
const kindOf = (job) => (job.kind === "fix" ? "fix" : naming(job).auto ? "auto" : "check");
const lane = (id) => LANES.find(([key]) => key === id);
const MATCH = {
  project: (job) => !filter.project || job.project === filter.project,
  state: (job) => !filter.state || lane(filter.state)[2](job),
  kind: (job) => !filter.kind || kindOf(job) === filter.kind,
  text: (job) => job.title.toLowerCase().includes(filter.text.trim().toLowerCase()),
};
/** 거른 작업. except는 건수를 셀 때 빼는 조건이다. */
const shownJobs = (except = "") => jobs.filter((job) => Object.entries(MATCH).every(([key, test]) => key === except || test(job)));

/** 자동 확인의 제목은 "브랜치 커밋 제목"이다. 무엇을 확인하는지를 앞에 둔다. */
function naming(job) {
  if (job.kind === "check") {
    const auto = job.title.match(/^(\S+) ([0-9a-f]{7}) (.+)$/);
    if (auto) return { main: auto[3], branch: auto[1], kind: "자동 확인", auto: true };
    const plain = job.title.match(/^([0-9a-f]{7}) 확인$/);
    return { main: plain ? `커밋 ${plain[1]}` : job.title, kind: KINDS.check, auto: false };
  }
  return { main: job.title, kind: KINDS.fix, auto: false };
}

/** 들어온 경로마다 목록에 붙이는 표시와 상세에 쓰는 글. person은 출처를 적지 않던 때의 작업이다. */
const ORIGINS = {
  watch: ["bolt", ({ origin }) => ["원격 " + origin.branch + "의 새 커밋 자동 확인"]],
  screen: ["person", () => ["사람이 화면에서 등록"]],
  person: ["person", () => ["사람이 등록"]],
  check: ["handed", ({ origin, received }) => ["확인 ", jobLink(origin.job), "의 실패" + (received?.failed.length ? " " + received.failed.length + "건" : "") + "에서 넘김"]],
};
const jobLink = (id) => el("a", { href: "#" + id, "data-key": "from:" + id }, id + "번");
const originMark = ({ origin }) => icon(origin.again ? "again" : ORIGINS[origin.route][0]);
function originParts(job) {
  const first = ORIGINS[job.origin.route][1](job);
  return job.origin.again ? [jobLink(job.origin.again), "을 다시 실행, 원래는 ", ...first] : first;
}
const originText = (job) => originParts(job).map((part) => part.textContent ?? part).join("");

const isPublish = (step) => step?.name === PUBLISH || step?.name === PULL;
/** 두 단계 가운데 지금 볼 것. GitHub에 올린 뒤에는 PR 만들기, 올리기를 하거나 다시 하는 동안과 하지 못했을 때는 올리기다. */
function publishStep(steps) {
  const [up, pull] = [PUBLISH, PULL].map((name) => steps.find((step) => step.name === name));
  return up?.value?.repository && pull ? pull : up;
}
const publishOf = (job) => publishStep(job?.steps ?? []);
const lastAttempt = (job) => Math.max(0, ...job.steps.map((step) => step.attempt));
/** 그 회차의 단계. 고치기 전 앱 확인(0회차)은 1번째 회차에 든다. */
const stepsOf = (job, names, attempt) => job.steps.filter((step) => names.includes(step.name) && (step.attempt === attempt || (step.attempt === 0 && attempt <= 1)));

/** 올리는 중인지. 작업은 이미 통과로 끝나 있어 시작한 시각으로 본다. 원격에 닿는 명령 3개의 시간 상한(2분씩)을 넘으면 끊긴 것이다. PR 만들기의 상한은 더 짧다. */
const uploading = (step) => isPublish(step) && !step.finished && Date.now() / 1000 - step.started < 400;

function stateOf(job, steps, attempt, last) {
  if (steps.some((step) => !step.finished)) return job.status === "running" || steps.some(uploading) ? "now" : "cut";
  if (steps.some(isBad)) return "bad";
  if (steps.length) return "done";
  if (attempt < last) return "skip";
  return job.status === "done" || job.status === "stopped" ? "skip" : "";
}

const stagesAt = (job, attempt) => (STAGES[job.kind] ?? []).map(([, names]) => stateOf(job, stepsOf(job, names, attempt), attempt, lastAttempt(job)));

function statusLine(job) {
  if (job.status === "running") return job.stopping ? "멈추는 중" : job.step ? job.step.name + (job.step.attempt > 1 && job.step.name !== SHOTS ? ` ${job.step.attempt}번째` : "") : "준비 중";
  if (job.status === "waiting") return job.held ? "전원 연결 대기" : "차례 대기";
  if (job.status === "done") return job.started && job.finished ? `${span(job.started, job.finished)} 걸림` : "통과";
  return job.reasons.length ? headline(job.reasons[0]) : STATES[job.status];
}

/** 멈춘 이유의 첫머리. "…필요: 긴 설명"은 앞부분만, 여러 문장이면 첫 문장만 쓴다. */
function headline(reason) {
  const first = problem(reason).split("\n")[0];
  return first.match(/^([^:\n]{2,40}필요): /)?.[1] ?? first.match(/^(.+?)\. /)?.[1] ?? first;
}

/* 개요 */

/** 묶음의 순서. 결정할 것이 먼저다. */
const ORDER = ["deciding", "running", "waiting", "done"];
const KIND_FILTERS = [["fix", "수정", "wrench"], ["check", "확인", "window"], ["auto", "자동 확인", "bolt"]];
/** 접어 둔 통과 묶음에 처음 보이는 건수. */
const SHORT = 8;
/** 개요의 머리와 목록 자리. 머리는 다시 그리지 않아 검색 칸의 입력이 끊기지 않는다. */
let home = null;
/** 좁은 화면에서 옆 메뉴의 나머지 거르기를 펼쳤는지. */
let railOpen = false;

function drawHome() {
  const slow = jobs.filter((job) => job.status === "running").map(slowText);
  const key = JSON.stringify([projects, filter, jobs, watched, slow, railOpen, [...lanesOpen], [...details].map(([id, value]) => [id, value.key])]);
  if (key === drawn.main) return;
  drawn.main = key;
  closeCanvas();
  const main = $("main"), bare = !projects.length;
  $("rail").classList.toggle("open", railOpen);
  keep(() => $("rail").replaceChildren(...(bare ? [] : railParts())));
  if (bare) {
    home = null;
    main.className = "home bare";
    main.replaceChildren(blank("프로젝트 없음", "터미널에서 아래 명령을 실행하면 여기에 나타납니다.", "boxbox <project.json> register"));
    return;
  }
  if (!home || main.className !== "home") {
    home = homeFrame();
    main.className = "home";
    main.replaceChildren(home.head, home.body);
  }
  syncHead();
  keep(() => home.body.replaceChildren(...homeBody()));
}

const blank = (title, text, command, ...extra) => el("section", { class: "blank" }, el("h2", {}, title), el("p", {}, text), command ? el("pre", {}, el("span", {}, command)) : null, ...extra);

/** 작업이 없을 때의 첫 화면. */
function starts() {
  const start = (kind, glyph, title, text) => el("button", { type: "button", class: "start", "data-key": "start:" + kind, onclick: () => openForm(kind) }, icon(glyph), el("b", {}, title), el("span", {}, text));
  return blank("작업 없음", "작업은 소스 사본에서만 진행하고 저장소에 커밋하지 않습니다.", null,
    start("check", "window", "확인", "커밋이나 브랜치를 골라 앱을 띄우고 정상 동작하는지 검사합니다. 코드를 바꾸지 않습니다."),
    start("fix", "wrench", "수정", "증상을 적으면 원인을 찾아 고치고, 테스트와 앱 검사와 검토까지 마친 뒤 바뀐 코드를 보여 줍니다."));
}

function setFilter(change) {
  Object.assign(filter, change);
  localStorage.setItem(FILTER_KEY, JSON.stringify(filter));
  if (selected() === null) drawHome(); else drawPanel();
}
const clearFilter = () => setFilter({ project: "", state: "", kind: "", text: "" });

/** 옆 메뉴: 상태, 프로젝트, 종류로 거르기, 자동 검사, 기록. */
function railParts() {
  if (!jobs.length) return [watching()].filter(Boolean);
  const item = (group, value, label, lead, tone = "") => {
    const on = filter[group] === value, test = value && { project: (job) => job.project === value, kind: (job) => kindOf(job) === value, state: (job) => lane(value)[2](job) }[group];
    const count = shownJobs(group).filter((job) => !test || test(job)).length;
    return el("button", { type: "button", class: "pick" + (tone && count ? " " + tone : ""), "data-key": "f:" + group + ":" + value, "aria-pressed": String(on), onclick: () => setFilter({ [group]: on ? "" : value }) },
      lead, el("span", { class: "name" }, label), el("span", { class: "n" }, String(count)));
  };
  const chosen = [filter.project, filter.kind].filter(Boolean).length;
  return [
    el("nav", { class: "states", "aria-label": "상태" }, item("state", "", "전체", icon("list")), ...ORDER.map((id) => item("state", id, lane(id)[1], stateIcon({ deciding: "stopped", running: "running", waiting: "waiting", done: "done" }[id]), id === "deciding" ? "asking" : ""))),
    el("button", { type: "button", class: "unfold", "data-key": "f:unfold", "aria-expanded": String(railOpen), onclick: () => { railOpen = !railOpen; drawHome(); } }, icon("sliders"), "거르기" + (chosen ? " " + chosen : "")),
    el("div", { class: "rest" },
      el("nav", { "aria-label": "프로젝트" }, el("h2", {}, "프로젝트"), ...projects.map((name) => item("project", name, name, null))),
      el("nav", { "aria-label": "종류" }, el("h2", {}, "종류"), ...KIND_FILTERS.map(([value, label, glyph]) => item("kind", value, label, icon(glyph))))),
    watching(),
    record(shownJobs("state")),
  ].filter(Boolean);
}

/** 새 커밋을 지켜보는 프로젝트. 조회에 실패하면 까닭을 함께 보인다. */
function watching() {
  if (!watched.length) return null;
  return el("section", { class: "watch" + (watched.some((row) => row.trouble) ? " bad" : ""), "aria-label": "자동 검사" }, el("h2", {}, "자동 검사"), el("ul", {}, ...watched.map((row) =>
    el("li", { class: row.trouble ? "bad" : "", title: row.branch + " 브랜치" }, el("span", { class: "name" }, row.project), el("span", { class: "n" }, row.trouble ? "조회 실패" : row.checked ? live(row.checked, " 전") : "조회 중"), row.trouble ? el("p", {}, row.trouble) : null))));
}

function homeFrame() {
  const title = el("h2", {});
  const picks = el("div", { class: "picks" });
  const search = el("input", { type: "search", "data-key": "f:text", placeholder: "제목 검색", "aria-label": "제목 검색", autocomplete: "off", spellcheck: "false", oninput: (event) => setFilter({ text: event.target.value }) });
  const head = el("div", { class: "pagehead" }, title, picks, el("div", { class: "search" }, icon("search"), search),
    el("button", { type: "button", class: "main", "data-key": "new", onclick: () => openForm("fix") }, icon("plus"), "새 작업"));
  return { head, title, picks, search, body: el("div", { class: "groups" }) };
}

/** 머리의 제목과 고른 조건만 고친다. */
function syncHead() {
  home.title.textContent = filter.state ? lane(filter.state)[1] : "전체 작업";
  home.search.parentElement.hidden = !jobs.length;
  if (home.search.value !== filter.text) home.search.value = filter.text;
  const drop = (group, label) => el("button", { type: "button", "data-key": "f:drop:" + group, "aria-label": label + " 조건 지우기", onclick: () => setFilter({ [group]: "" }) }, label, icon("close"));
  const chosen = [filter.project ? drop("project", filter.project) : null, filter.kind ? drop("kind", KIND_FILTERS.find(([value]) => value === filter.kind)[1]) : null].filter(Boolean);
  keep(() => home.picks.replaceChildren(...chosen));
}

function homeBody() {
  if (!jobs.length) return [starts()];
  const deciding = lane("deciding")[2], shown = shownJobs();
  const total = jobs.filter(deciding).length, hidden = total - shownJobs("state").filter(deciding).length;
  const calm = !total && (!filter.state || filter.state === "deciding");
  const groups = ORDER.filter((id) => !filter.state || filter.state === id).map((id) => [id, shown.filter(lane(id)[2])]).filter(([, found]) => found.length);
  return [
    calm ? el("p", { class: "calm" }, stateIcon("done"), "결정할 일 없음") : null,
    hidden ? el("p", { class: "elsewhere" }, stateIcon("stopped"), el("span", {}, "다른 조건에 결정 필요 " + hidden + "건"), el("button", { type: "button", "data-key": "f:elsewhere", onclick: () => setFilter({ project: "", state: "deciding", kind: "", text: "" }) }, "보기")) : null,
    ...groups.map(([id, found]) => group(id, found)),
    groups.length || (calm && !filter.project && !filter.kind && !filter.text.trim()) ? null : el("section", { class: "nothing" }, el("h3", {}, "조건에 맞는 작업 없음"), el("button", { type: "button", "data-key": "f:reset", onclick: () => clearFilter() }, "조건 모두 지우기")),
  ].filter(Boolean);
}

function group(id, found) {
  const all = id !== "done" || filter.state === "done" || lanesOpen.has(id);
  const rows = all ? found : found.slice(0, SHORT);
  const toggle = () => { if (lanesOpen.has(id)) lanesOpen.delete(id); else lanesOpen.add(id); drawHome(); };
  return el("section", { class: "group " + id, "aria-label": lane(id)[1] },
    el("h3", {}, lane(id)[1], el("span", { class: "n" }, String(found.length))),
    el("ul", {}, ...rows.map(item)),
    id === "done" && !filter.state && found.length > SHORT ? el("button", { type: "button", class: "more", "data-key": "more:" + id, onclick: toggle }, all ? "접기" : "통과 " + found.length + "건 모두 보기") : null);
}

/** 작업 한 줄. 줄 전체를 눌러 열고, 멈춘 작업은 이유와 단추가 함께 있다. */
function item(job) {
  const name = naming(job), s = situation(job), detail = details.get(job.id)?.job;
  return el("li", { class: "item " + job.status }, stateIcon(job.status),
    el("a", { class: "name", href: "#" + job.id, "data-key": "j:" + job.id, title: job.title + "\n" + originText(job) }, name.main),
    el("span", { class: "project" }, job.project),
    el("span", { class: "kind" }, originMark(job), el("span", {}, name.kind)),
    el("span", { class: "when" }, when(job)),
    el("p", { class: "now" }, s.where ? el("b", {}, s.where) : null, el("span", {}, s.text), s.slow ? el("b", { class: "slow" }, s.slow) : null, s.more ? el("small", {}, s.more) : null),
    asking(job) && detail ? el("div", { class: "acts" }, ...buttons(detail, job.id + ":")) : null);
}

/** 상태 표시. 결정할 일만 채운 색이고, 도는 작업은 고리가 돈다. */
const STATE_MARKS = { stopped: "M8 4.6v4M8 11.1v.1", paused: "M6.4 5.6v4.8M9.6 5.6v4.8", running: "M8 2a6 6 0 0 1 6 6", waiting: "", done: "M5.2 8.2l2 2 3.7-4.1" };
function stateIcon(status) {
  const svg = document.createElementNS(SVG, "svg");
  for (const [key, value] of Object.entries({ viewBox: "0 0 16 16", class: "st " + status, "aria-hidden": "true" })) svg.setAttribute(key, value);
  const circle = document.createElementNS(SVG, "circle");
  for (const [key, value] of Object.entries({ cx: 8, cy: 8, r: status === "running" || status === "waiting" ? 6 : 7 })) circle.setAttribute(key, value);
  const path = document.createElementNS(SVG, "path");
  path.setAttribute("d", STATE_MARKS[status]);
  svg.append(circle, path);
  return svg;
}

/** 무슨 시각인지 함께 쓴다. */
function when(job) {
  if (job.status === "running") return live(job.started, "째");
  if (job.status === "waiting") return clock(job.created) + " 등록";
  return clock(job.finished ?? job.created) + " " + { done: "끝남", stopped: "멈춤", paused: "멈춤" }[job.status];
}

/** 같은 종류로 통과한 작업의 평균보다 오래 도는 작업에 붙인다. */
function slowText(job) {
  const ended = jobs.filter((row) => row.kind === job.kind && row.status === "done" && row.started && row.finished);
  if (!ended.length) return "";
  const usual = ended.reduce((sum, row) => sum + row.finished - row.started, 0) / ended.length;
  return Date.now() / 1000 - job.started > usual ? KINDS[job.kind] + " 평균 " + span(0, usual) + "보다 오래 걸림" : "";
}

/** 지금 상황. 멈춘 작업은 멈춘 곳(where), 멈춘 이유(text), 덧붙임(more). */
function situation(job) {
  if (job.status === "running") {
    const plan = STAGES[job.kind] ?? [];
    const at = job.step ? plan.findIndex(([, names]) => names.includes(job.step.name)) : -1;
    return { text: statusLine(job) + (job.step && !job.stopping ? " 하는 중" : "") + (at >= 0 && plan.length > 1 ? ", " + plan.length + "단계 중 " + (at + 1) + "단계" : ""), slow: slowText(job) };
  }
  if (job.status === "waiting" || job.status === "done") return { text: statusLine(job) };
  const detail = details.get(job.id)?.job;
  const where = detail ? progressText(detail, stagesAt(detail, lastAttempt(detail))) : STATES[job.status];
  const { top, lead, list } = reasonParts(job);
  const others = list.filter((line) => line.split("\n")[0] !== top).length;
  return { where, text: others && others < list.length ? top + " 외\u{a0}" + others + "건" : top, more: lead.split("\n")[0] };
}

/** 멈춘 이유를 첫머리(top), 첫머리 뒤의 설명(lead), 나머지 줄(list)로 나눈다. */
function reasonParts(job) {
  const [first = "", ...others] = job.reasons.map(problem);
  const top = job.reasons.length ? headline(job.reasons[0]) : "";
  const after = first.startsWith(top) ? first.slice(top.length) : "";
  const lead = /^[:.] /.test(after) ? after.slice(2) : "";
  return { top, lead, list: first === top || lead ? others : [first, ...others] };
}

/** 끝난 작업의 수와 걸린 시간. */
function record(shown) {
  const ended = shown.filter((job) => job.finished && job.started);
  if (!ended.length) return null;
  const count = (status) => `${ended.filter((job) => job.status === status).length}건`;
  const passed = ended.filter((job) => job.status === "done");
  const average = passed.reduce((sum, job) => sum + job.finished - job.started, 0) / passed.length;
  const rows = [["통과", count("done")], ["멈춤", count("stopped")], ["일시 정지", count("paused")], ...(passed.length ? [["통과 평균 시간", span(0, average)]] : [])];
  return el("section", { class: "record", "aria-label": "기록" }, el("h2", {}, "기록"), el("dl", {}, ...rows.map(([name, value]) => el("div", {}, el("dt", {}, name), el("dd", {}, value)))));
}

/* 작업 화면: 왼쪽 패널, 위쪽 줄, 캔버스 */

function jobFrame() {
  if ($("main").className === "work") return;
  $("main").className = "work";
  Object.assign(drawn, { main: "", list: "", bar: "", at: null });
  closeCanvas();
  $("rail").replaceChildren();
  panelFrame();
  $("main").replaceChildren(el("section", { id: "jobbar", "aria-label": "작업 요약" }), el("section", { id: "job", "aria-label": "단계 그림" }));
}

const asking = (job) => job.status === "stopped" || job.status === "paused";

function drawBar(job) {
  const name = naming(job), held = jobs.find((row) => row.id === job.id)?.held, slow = job.status === "running" ? slowText(job) : "";
  const key = JSON.stringify([job.id, job.status, job.stopping, job.title, job.finished, job.reasons, held, slow, job.publishable, publishOf(job), uploading(publishOf(job))]);
  if (key === drawn.bar) return;
  drawn.bar = key;
  keep(() => $("jobbar").replaceChildren(
    el("a", { class: "back", href: "#", "data-key": "back" }, icon("back"), "전체 작업"),
    el("span", { class: "state " + job.status }, stateIcon(job.status), job.stopping ? "멈추는 중" : STATES[job.status]),
    el("h2", { title: job.title }, name.main),
    el("p", { class: "about" }, job.project + ", " + name.kind + ", ", job.status === "waiting" ? statusLine({ ...job, held }) : when(job), slow ? el("b", { class: "slow" }, slow) : null),
    el("div", { class: "acts" }, ...buttons(job))));
}

/* 왼쪽 패널: 지금 볼 작업 고르기. 접으면 묶음별 건수만 남는다 */

const PANEL_KEY = "boxbox.panel";
/** folded는 패널을 접었는지(고른 적이 없으면 처음 연 화면의 폭을 따른다), shut은 접은 묶음. 다시 열어도 남는다. */
const panel = { folded: null, shut: ["done"], ...JSON.parse(localStorage.getItem(PANEL_KEY) ?? "{}") };
/** 휴대폰 폭에서는 목록이 그림 위로 열린다. 열어 둔 것을 기억하지 않는다. */
const narrow = matchMedia("(max-width: 760px)");
let drawer = false;
const spacious = innerWidth >= 1100;
/** 대기 묶음에 처음 보이는 건수. */
const NEXT = 3;

function savePanel(change) {
  Object.assign(panel, change);
  localStorage.setItem(PANEL_KEY, JSON.stringify(panel));
}

/** 새 작업 단추와 프로젝트 고르기는 다시 그리지 않아 열어 둔 고르기가 닫히지 않는다. */
function panelFrame() {
  const glyph = (key, label, open) => el("button", { type: "button", class: "close", "data-key": key, "aria-label": label, title: label, onclick: () => setPanel(open) }, icon("side"));
  $("panel").replaceChildren(
    el("div", { class: "strip" }, glyph("p:unfold", "작업 목록 펼치기", true), el("div", { class: "tallies" })),
    el("div", { class: "veil", onclick: () => setPanel(false) }),
    el("div", { class: "full" },
      el("div", { class: "top" }, el("button", { type: "button", class: "new", "data-key": "p:new", onclick: () => openForm("fix") }, icon("plus"), "새 작업"), glyph("p:fold", "작업 목록 접기", false)),
      el("select", { "data-key": "p:project", "aria-label": "프로젝트", onchange: (event) => setFilter({ project: event.target.value }) }),
      el("nav", { id: "list", "aria-label": "작업", onclick: (event) => { if (drawer && event.target.closest("a")) setPanel(false); } }),
      el("div", { class: "watchline" })));
  placePanel();
}

function placePanel() {
  document.body.classList.toggle("folded", narrow.matches ? !drawer : panel.folded ?? !spacious);
  for (const behind of [$("stage"), $("panel").querySelector(".strip")]) if (behind) behind.inert = narrow.matches && drawer;
}

/** 패널을 펴거나 접는다. id를 주면 그 묶음까지 펼쳐 보인다. */
function setPanel(open, id) {
  if (narrow.matches) drawer = open; else savePanel({ folded: !open });
  if (id) savePanel({ shut: panel.shut.filter((key) => key !== id) });
  placePanel();
  drawPanel();
  const find = (key) => $("panel").querySelector('[data-key="' + key + '"]'), target = open ? (id && find("p:g:" + id)) || find("p:fold") : find("p:unfold");
  target.focus({ preventScroll: true });
  if (id) target.closest(".lane")?.scrollIntoView({ block: "start" }); else showCurrent();
}

const showCurrent = () => $("list")?.querySelector("[aria-current]")?.scrollIntoView({ block: "nearest" });
const MARK = { deciding: "stopped", running: "running", waiting: "waiting", done: "done" };

function drawPanel() {
  const key = JSON.stringify([projects, filter.project, jobs, watched, selected(), panel.shut, lanesOpen.has("waiting"), [...details].map(([id, value]) => [id, value.key])]);
  if (key === drawn.list) return;
  const moved = drawn.at !== selected();
  Object.assign(drawn, { list: key, at: selected() });
  const pick = $("panel").querySelector("select");
  if (pick.options.length !== projects.length + 1 || projects.some((name, index) => pick.options[index + 1].value !== name)) pick.replaceChildren(el("option", { value: "" }, "전체 프로젝트"), ...projects.map((name) => el("option", { value: name }, name)));
  pick.value = filter.project;
  keep(() => {
    $("panel").querySelector(".tallies").replaceChildren(...ORDER.map(tally));
    $("list").replaceChildren(...ORDER.map(laneOf));
    $("panel").querySelector(".watchline").replaceChildren(...watchLine());
  });
  if (moved) showCurrent();
}

/** 접은 띠의 건수. 고른 프로젝트가 띠에는 보이지 않아 모든 프로젝트를 센다. */
function tally(id) {
  const [, name, test] = lane(id), count = jobs.filter(test).length;
  return el("button", { type: "button", class: "tally " + id + (count ? "" : " none"), "data-key": "p:t:" + id, title: name + " " + count + "건", "aria-label": name + " " + count + "건, 목록 펼치기", onclick: () => setPanel(true, id) },
    stateIcon(MARK[id]), el("span", { class: "name" }, name), el("span", { class: "n" }, String(count)));
}

/** 묶음 하나. 접었거나 줄인 묶음에도 지금 보는 작업은 남긴다. 대기는 먼저 시작할 것부터 놓고, 전원 연결을 기다리는 것은 끝에 둔다. */
function laneOf(id) {
  const [, name, test] = lane(id), all = jobs.filter(test), found = all.filter(MATCH.project), elsewhere = all.length - found.length;
  if (id === "waiting") found.reverse().sort((a, b) => Boolean(a.held) - Boolean(b.held));
  const open = !panel.shut.includes(id), more = lanesOpen.has("waiting");
  const rows = found.filter((job, index) => job.id === selected() || (open && (id !== "waiting" || more || index < NEXT)));
  const head = [stateIcon(MARK[id]), el("span", { class: "name" }, name), el("span", { class: "n" }, String(found.length))];
  const toggle = () => { savePanel({ shut: open ? [...panel.shut, id] : panel.shut.filter((key) => key !== id) }); drawPanel(); };
  const rest = () => { if (more) lanesOpen.delete("waiting"); else lanesOpen.add("waiting"); drawPanel(); };
  const text = (key, label, act) => el("button", { type: "button", class: "text", "data-key": key, onclick: act }, label);
  return el("section", { class: "lane " + id + (found.length ? "" : " none"), "aria-label": name },
    el("h3", {}, found.length ? el("button", { type: "button", "data-key": "p:g:" + id, "aria-expanded": String(open), onclick: toggle }, ...head, icon("down")) : el("span", { class: "still" }, ...head)),
    ...rows.map(panelRow),
    open && id === "waiting" && found.length > (more ? NEXT : rows.length) ? text("p:more", more ? NEXT + "건만 보기" : "그 밖 " + (found.length - rows.length) + "건", rest) : null,
    id === "deciding" && elsewhere ? text("p:elsewhere", "다른 프로젝트에 " + elsewhere + "건", () => setFilter({ project: "" })) : null);
}

/** 작업 한 줄. 제목과 상태 한 줄까지만 둔다. */
function panelRow(job) {
  const state = asking(job) ? [stopText(job)]
    : job.status === "running" ? [statusLine(job), ", ", live(job.step?.started ?? job.started)]
    : job.status === "done" ? [clock(job.finished) + " 끝남"] : job.held ? [statusLine(job)] : null;
  return el("a", { href: "#" + job.id, class: "row", "data-key": "p:j:" + job.id, "aria-current": job.id === selected() ? "true" : undefined, title: job.project + ", " + job.title + "\n" + originText(job) },
    originMark(job), el("b", {}, naming(job).main), state ? el("small", {}, ...state) : null);
}

/** 멈춘 이유 한 줄. 검사에서 걸렸으면 어느 검사에서 몇 개인지, 아니면 이유의 첫머리. 고치기 전부터 있던 실패는 이유가 아니라서 세지 않는다. */
function stopText(job) {
  const detail = details.get(job.id)?.job, first = job.reasons.length ? headline(job.reasons[0]) : STATES[job.status];
  if (!detail || job.status === "paused") return first;
  const node = graphOf(detail).nodes.find((item) => item.id === troubleOf(detail)), last = lastAttempt(detail);
  if (node.trigger || node.id === "fix" || nodeState(detail, node, last, last) !== "bad") return first;
  const value = (name, attempt) => detail.steps.findLast((step) => step.name === name && step.attempt === attempt)?.value;
  if (node.id === "after") {
    const known = new Set(value("앱 확인(고치기 전)", 0)?.failed?.map((check) => check.id)), fresh = value("앱 확인(고친 뒤)", last).failed.filter((check) => !known.has(check.id)).length;
    return fresh ? node.name + " " + fresh + "개 실패" : first;
  }
  if (node.id !== "confirm") return node.name + " " + resultOf(detail, node, "bad", last);
  const unsure = value("지적 확인", last).verdicts.filter((row) => row.verdict === "unsure").length;
  return unsure ? "판단 못 한 지적 " + unsure + "건" : resultOf(detail, node, "bad", last);
}

/** 자동 검사 한 줄. 조회에 실패한 프로젝트가 있으면 첫 까닭을 보이고 나머지는 도움말에 둔다. */
function watchLine() {
  const bad = watched.filter((row) => row.trouble);
  if (bad.length) return [el("p", { class: "bad", title: bad.map((row) => row.project + ": " + row.trouble).join("\n") }, "자동 검사 실패, " + bad[0].project + (bad.length > 1 ? " 외 " + (bad.length - 1) + "개" : "") + ": " + bad[0].trouble)];
  if (!watched.length) return [];
  return [el("p", {}, "자동 검사 ", watched.every((row) => row.checked) ? live(Math.min(...watched.map((row) => row.checked)), " 전 조회") : "조회 중")];
}

narrow.addEventListener("change", () => { drawer = false; placePanel(); });
document.addEventListener("keydown", (event) => { if (drawer && event.key === "Escape" && !$("form").open) setPanel(false); });

/** 정해진 흐름. m은 흐름 방향의 자리, c는 곁가지(-1), down은 세로 배치에서만 다른 자리. */
function graphOf(job) {
  const name = naming(job);
  const start = { id: "start", trigger: true, m: 0, c: 0, icon: job.kind === "fix" ? "note" : name.auto ? "bolt" : "commit", name: job.kind === "fix" ? "증상" : name.auto ? "새 커밋" : "커밋" };
  const node = (id, title, steps, glyph, m, c = 0, note = "") => ({ id, name: title, steps, icon: glyph, m, c, note });
  let nodes, edges;
  if (job.kind === "check") {
    nodes = [start, node("app", "앱 확인", ["앱 확인"], "window", 1)];
    edges = [["start", "out", "app", "in"]];
  } else {
    nodes = [start, node("fix", "고치기", ["고치기"], "wrench", 1), node("tests", "새 테스트", ["새 테스트"], "flask", 2),
      node("before", "앱 확인", ["앱 확인(고치기 전)"], "window", 2, -1, "고치기 전"), node("after", "앱 확인", ["앱 확인(고친 뒤)"], "window", 3, 0, "고친 뒤"),
      node("review", "검토", ["검토"], "eye", 4), node("confirm", "지적 확인", ["지적 확인"], "list", 4.5, -1), node("full", "전체 테스트", ["전체 테스트"], "layers", 5)];
    edges = [["start", "out", "fix", "in"], ["fix", "out", "tests", "in"], ["tests", "out", "after", "in"], ["start", "top", "before", "in"], ["before", "out", "after", "top"],
      ["after", "out", "review", "in"], ["review", "top", "confirm", "in"], ["confirm", "out", "full", "top"], ["review", "out", "full", "in"]];
  }
  let previous = nodes.at(-1);
  // 화면 캡처는 찍은 작업에만, 흐름 옆의 곁가지로 둔다.
  if (job.kind === "fix" && job.steps.some((step) => step.name === SHOTS)) {
    nodes.push({ ...node("screens", SHOTS, [SHOTS], "image", 5.5, -1), look: true, down: 5.8 });
    edges.push(["full", "out", "screens", "bottom"]);
  }
  if (job.steps.some((step) => step.name === PUBLISH)) {
    // 세로 그림에서는 화면 캡처로 가는 선과 겹치지 않게 더 내린다.
    previous = { ...node("publish", PUBLISH, [PUBLISH, PULL], "send", 6), down: nodes.at(-1).look ? 6.6 : 6 };
    nodes.push(previous);
    edges.push(["full", "out", "publish", "in"]);
  }
  // 흐름에 없는 이름의 단계도 버리지 않고 끝에 잇는다.
  const known = new Set(nodes.flatMap((item) => item.steps ?? []));
  for (const extra of [...new Set(job.steps.map((step) => step.name).filter((title) => !known.has(title)))]) {
    const added = node(`extra:${extra}`, extra, [extra], "step", previous.m + 1);
    edges.push([previous.id, "out", added.id, "in"]);
    nodes.push(added);
    previous = added;
  }
  return { nodes, edges };
}

const shownAttempt = (job, view) => view.attempt ?? lastAttempt(job);

function nodeState(job, node, attempt, last) {
  if (node.trigger) return "done";
  const found = job.steps.filter((step) => node.steps.includes(step.name) && (step.attempt === attempt || step.attempt === 0));
  const steps = node.id === "publish" && found.length ? [publishStep(found)] : found, state = stateOf(job, steps, attempt, last);
  // 화면 캡처는 통과나 문제로 칠하지 않는다. 볼 그림이 있는지만 나타낸다.
  return node.look && steps.length && state !== "now" ? (steps.at(-1).value?.screens?.some((screen) => screen.after?.file) ? "look" : "skip") : state;
}

const place = (L, node) => [L.u[0] * node.m * L.S + L.w[0] * node.c * L.C, L.u[1] * (node.down ?? node.m) * L.S + L.w[1] * node.c * L.C];

function port(L, [x, y], side) {
  const n = { in: [-L.u[0], -L.u[1]], out: L.u, top: [-L.w[0], -L.w[1]], bottom: L.w }[side];
  return { x: x + (n[0] * BOX) / 2, y: y + (n[1] * BOX) / 2, n };
}

function curve(a, b) {
  const d = Math.max(40, Math.hypot(b.x - a.x, b.y - a.y) * 0.45);
  return [a, { x: a.x + a.n[0] * d, y: a.y + a.n[1] * d }, { x: b.x + b.n[0] * d, y: b.y + b.n[1] * d }, b];
}

/** 문제가 난 노드에서 고치기로 돌아가는 선. 이름표 사이의 빈 곳으로 빠져 아래로 돌고, 고치기로 들어가는 선과 만나는 곳에서 끝난다. 곁가지 노드는 흐름의 두 노드 사이로 곧게 내려온다. */
function loopPoints(L, from, to, depth, index, aside) {
  const a = port(L, from, aside ? "bottom" : "out"), b = port(L, to, "in");
  const stub = (L.S - BOX) / 2;
  const at = (base, along, across) => ({ x: base.x + L.u[0] * along + L.w[0] * across, y: base.y + L.u[1] * along + L.w[1] * across });
  const down = aside ? [at(a, 0, depth - L.w[0] * a.x - L.w[1] * a.y)] : [at(a, stub, 0), at(a, stub, depth)];
  return [a, ...down, at(b, -(stub - 8 * index), depth), at(b, -(stub - 8 * index), 0)];
}

/** 꺾이는 곳을 둥글린 선. */
function rounded(points, radius = 22) {
  let d = `M${points[0].x} ${points[0].y}`;
  for (let index = 1; index < points.length - 1; index++) {
    const [p, q, n] = [points[index - 1], points[index], points[index + 1]];
    const before = Math.hypot(q.x - p.x, q.y - p.y) || 1, after = Math.hypot(n.x - q.x, n.y - q.y) || 1;
    const k1 = Math.min(radius, before / 2) / before, k2 = Math.min(radius, after / 2) / after;
    d += `L${q.x - (q.x - p.x) * k1} ${q.y - (q.y - p.y) * k1}Q${q.x} ${q.y} ${q.x + (n.x - q.x) * k2} ${q.y + (n.y - q.y) * k2}`;
  }
  return `${d}L${points.at(-1).x} ${points.at(-1).y}`;
}

const pathOf = ([a, b, c, d]) => `M${a.x} ${a.y}C${b.x} ${b.y} ${c.x} ${c.y} ${d.x} ${d.y}`;
function pointAt([a, b, c, d], t) {
  const s = 1 - t;
  return [s * s * s * a.x + 3 * s * s * t * b.x + 3 * s * t * t * c.x + t * t * t * d.x, s * s * s * a.y + 3 * s * s * t * b.y + 3 * s * t * t * c.y + t * t * t * d.y];
}

const reached = (state) => state === "done" || state === "look" || state === "bad" || state === "now" || state === "cut";
function edgeState(from, to, states) {
  const a = states.get(from), b = states.get(to);
  const bypassed = from === "review" && to === "full" && reached(states.get("confirm"));
  if (reached(a) && reached(b) && !bypassed) return b === "now" ? "now" : "done";
  return a === "skip" || b === "skip" || bypassed ? "off" : "";
}

/** 앞 회차에서 문제가 난 노드와 그 회차. */
function loops(job, graph, last) {
  const found = new Map();
  for (let attempt = 1; attempt < last; attempt++) {
    const failed = graph.nodes.find((node) => node.steps && node.id !== "before" && nodeState(job, node, attempt, last) === "bad");
    if (failed) found.set(failed.id, [...(found.get(failed.id) ?? []), attempt]);
  }
  return found;
}

function extent() {
  const box = { x0: Infinity, y0: Infinity, x1: -Infinity, y1: -Infinity };
  return {
    add(x, y) { box.x0 = Math.min(box.x0, x); box.y0 = Math.min(box.y0, y); box.x1 = Math.max(box.x1, x); box.y1 = Math.max(box.y1, y); },
    box: (pad) => ({ x: box.x0 - pad, y: box.y0 - pad, w: box.x1 - box.x0 + 2 * pad, h: box.y1 - box.y0 + 2 * pad }),
  };
}

function drawGraph(job, view) {
  const graph = graphOf(job), L = LAYOUT[view.dir], last = lastAttempt(job), attempt = shownAttempt(job, view);
  const at = new Map(graph.nodes.map((node) => [node.id, place(L, node)]));
  const states = new Map(graph.nodes.map((node) => [node.id, nodeState(job, node, attempt, last)]));
  const area = extent();
  const paths = [], labels = [];
  const line = (d, samples, [x, y], cls, text, textCls) => {
    const path = document.createElementNS(SVG, "path");
    path.setAttribute("d", d);
    path.setAttribute("class", `edge ${cls}`);
    paths.push(path);
    for (const point of samples) area.add(...point);
    if (!text) return;
    const label = el("span", { class: `elabel ${textCls}` }, text);
    label.style.left = `${x}px`;
    label.style.top = `${y}px`;
    labels.push(label);
  };
  for (const [from, fromSide, to, toSide] of graph.edges) {
    const state = edgeState(from, to, states);
    const points = curve(port(L, at.get(from), fromSide), port(L, at.get(to), toSide));
    line(pathOf(points), [0, 0.25, 0.5, 0.75, 1].map((t) => pointAt(points, t)), pointAt(points, 0.5), state);
  }
  const back = loops(job, graph, last);
  [...back].forEach(([id, rounds], index) => {
    const depth = L.D + 40 * index, points = loopPoints(L, at.get(id), at.get("fix"), depth, index, graph.nodes.find((node) => node.id === id).c < 0);
    // 이름표는 가로 그림에서 선의 가운데, 세로 그림에서 고치기와 다음 노드 사이에 둔다.
    const tag = view.dir === "v" ? [depth, 1.5 * L.S + 28 * index] : [(points.at(-3).x + points.at(-2).x) / 2, depth];
    line(rounded(points), points.map((point) => [point.x, point.y]), tag,
      `loop${rounds.includes(attempt) ? " here" : ""}`, rounds.join(", ") + "번째" + (states.get(id) === "bad" && view.dir === "h" ? "도 여기서 실패" : " 실패"), "loop");
  });
  const nodes = graph.nodes.map((node) => nodeEl(job, node, states.get(node.id), at.get(node.id), view, attempt, area, back.has(node.id)));
  const box = area.box(24);
  const svg = document.createElementNS(SVG, "svg");
  for (const [key, value] of Object.entries({ class: "edges", viewBox: `${box.x} ${box.y} ${box.w} ${box.h}`, width: box.w, height: box.h, "aria-hidden": "true" })) svg.setAttribute(key, value);
  svg.style.left = `${box.x}px`;
  svg.style.top = `${box.y}px`;
  const loop = (path) => path.classList.contains("loop");
  svg.append(...paths.filter(loop), ...paths.filter((path) => !loop(path)));
  canvas.world.className = `world ${view.dir}`;
  canvas.world.replaceChildren(svg, ...labels, ...nodes);
  canvas.bbox = box;
}

/** 노드 아래의 한 줄. 눌러 보지 않아도 그 단계에서 나온 결과를 안다. */
function resultOf(job, node, state, attempt) {
  if (node.trigger) return job.sha.slice(0, 7);
  const rows = job.steps.filter((row) => node.steps.includes(row.name) && (row.attempt === attempt || row.attempt === 0)), step = node.id === "publish" ? publishStep(rows) : rows.at(-1);
  if (!step || state === "cut") return WORDS[state];
  if (node.look && state !== "now") return !step.finished ? WORDS.cut : state === "look" ? "화면 " + step.value.screens.filter((screen) => screen.after?.file).length + "개" : step.value?.screens?.length ? "고친 뒤 화면 없음" : "찍지 못함";
  if (state === "now") return el("span", {}, attempt > 1 && !node.look && node.id !== "publish" ? attempt + "번째, " : null, live(step.started, "째 하는 중"));
  const value = step.value;
  if (node.id === "publish") return value.problem ? (step.name === PULL ? "PR을 만들지 못함" : "올리지 않음") : value.number ? "PR #" + value.number : value.branch;
  if (Array.isArray(value)) return value.length ? "문제 " + value.length + "건" : "통과";
  if (value?.blocked) return "고치지 않음";
  if (node.id === "before" && value?.completed === false) return "도중에 멈춤";
  if (value?.failed) return value.failed.length ? value.failed.length + "개 실패" + (node.id === "before" ? " 확인" : "") : value.passed + "개 통과";
  if (value?.findings) return value.findings.length ? "지적 " + value.findings.length + "건" : "지적 없음";
  if (value?.verdicts) { const real = value.verdicts.filter((row) => row.verdict !== "not_real").length; return real ? "맞는 지적 " + real + "건" : "맞는 지적 없음"; }
  const runs = new Set(job.steps.filter((row) => node.steps.includes(row.name) && row.attempt > 0).map((row) => row.attempt)).size;
  return runs > 1 && attempt === lastAttempt(job) ? runs + "번 함" : span(step.started, step.finished) + " 걸림";
}

function nodeEl(job, node, state, [x, y], view, attempt, area, failed) {
  const side = node.c < 0 && view.dir === "h" ? "above" : node.c < 0 || view.dir === "h" ? "below" : "right";
  const mark = { done: "check", bad: "alert", cut: "pause", skip: "dash" }[state], result = resultOf(job, node, state, attempt);
  const button = el("button", {
    type: "button", class: "node " + state + (node.trigger ? " trigger" : "") + (view.node === node.id ? " picked" : "") + " lab-" + side, "data-key": "node:" + node.id,
    "aria-pressed": String(view.node === node.id), "aria-label": titleOf(node) + ", " + (node.trigger ? result : WORDS[state] + ", " + (result.textContent ?? result)), onclick: () => pick(node.id),
  },
  icon(node.icon),
  !node.trigger && state && state !== "look" ? el("span", { class: "badge " + state, "aria-hidden": "true" }, mark ? icon(mark, "mark") : null) : null,
  ...(node.look ? ["side"] : node.trigger ? ["out"] : failed && node.c < 0 ? ["in", "out", "side"] : ["in", "out"]).map((at) => el("span", { class: "port " + at })),
  el("span", { class: "label", "aria-hidden": "true" }, el("b", {}, titleOf(node)), el("span", { class: "word " + (node.trigger ? "" : state) }, result)));
  button.style.left = x - BOX / 2 + "px";
  button.style.top = y - BOX / 2 + "px";
  area.add(x - BOX / 2, y - BOX / 2);
  area.add(x + BOX / 2, y + BOX / 2);
  if (side === "right") area.add(x + BOX / 2 + 96, y);
  else { const dy = side === "below" ? BOX / 2 + 52 : -BOX / 2 - 52; area.add(x - 62, y + dy); area.add(x + 62, y + dy); }
  return button;
}
const titleOf = (node) => node.name + (node.note ? ", " + node.note : "");

function progressText(job, states) {
  const plan = STAGES[job.kind] ?? [];
  const at = (state) => plan[states.indexOf(state)]?.[0];
  if (job.stopping) return "멈추는 중";
  if (job.status === "running") return at("now") ? `${at("now")} 하는 중` : "준비 중";
  if (job.status === "done") return "모든 단계 통과";
  if (job.status === "stopped") return at("bad") ? `${at("bad")}에서 멈춤` : "멈춤";
  if (job.status === "paused") return at("cut") ? `${at("cut")}에서 일시 정지` : "일시 정지";
  return job.held ? "전원 연결 대기" : "차례 대기";
}

/* 말풍선: 누른 단계의 결과 */

/** 멈춘 작업에서 처음 열어 보일 단계. 문제가 난 곳, 없으면 끝나지 않은 곳, 그것도 없으면 시작. */
function troubleOf(job) {
  const last = lastAttempt(job), nodes = graphOf(job).nodes.filter((node) => node.id !== "before");
  const find = (state) => nodes.findLast((node) => !node.trigger && nodeState(job, node, last, last) === state);
  return (find("bad") ?? find("cut") ?? nodes[0]).id;
}

function drawInspector(job, view) {
  const node = graphOf(job).nodes.find((item) => item.id === view.node);
  const panel = canvas.inspector;
  panel.hidden = !node;
  if (!node) return panel.replaceChildren();
  const shown = node.id + (view.wide ? " wide " + view.shot : ""), scrolled = panel.dataset.shown === shown ? panel.querySelector(".body")?.scrollTop ?? 0 : 0;
  panel.dataset.shown = shown;
  const last = lastAttempt(job), attempt = Math.max(1, shownAttempt(job, view));
  const steps = node.trigger ? [] : job.steps.filter((step) => node.steps.includes(step.name));
  const rounds = [...new Set(steps.map((step) => Math.max(1, step.attempt)))];
  const tabs = last > 1 && rounds.length && !(rounds.length === 1 && rounds[0] === last) ? el("div", { class: "tabs", role: "group", "aria-label": "몇 번째 시도" }, ...rounds.map((round) => el("button", {
    type: "button", class: stateOf(job, steps.filter((step) => Math.max(1, step.attempt) === round), round, last), "data-key": "tab:" + round, "aria-pressed": String(round === attempt),
    onclick: () => { view.attempt = round === last ? null : round; redraw(); },
  }, round + "번째"))) : null;
  const small = (key, label, glyph, action) => el("button", { type: "button", class: "close", "data-key": key, "aria-label": label, title: label, onclick: action }, icon(glyph));
  const body = el("div", { class: "body" }, ...(node.trigger ? startBody(job, view) : nodeBody(job, node, view, steps, attempt, last)));
  panel.replaceChildren(el("div", { class: "head" }, el("h2", {}, titleOf(node)), node.look && !shotsOf(job).length ? null : small("wide", view.wide ? "작게 보기" : "크게 보기", view.wide ? "shrink" : "grow", () => { if (view.wide) return shrink(view); view.wide = true; redraw(); }), small("close", "닫기", "close", () => closeInspector())), ...[tabs, body].filter(Boolean));
  body.scrollTop = scrolled;
}

/** 멈춘 이유. 단계의 결과에 같은 내용이 있으면 첫머리만 쓴다. */
function reasonOf(job, steps) {
  const { top, lead, list } = reasonParts(job), value = steps.at(-1)?.value;
  return [el("p", { class: "reason" }, top), lead && !value?.blocked ? el("p", { class: "text" }, lead) : null, !value && list.length ? bullets(list) : null].filter(Boolean);
}

function nodeBody(job, node, view, steps, attempt, last) {
  const chosen = steps.filter((step) => Math.max(1, step.attempt) === attempt);
  const why = asking(job) && attempt === Math.max(1, last) && node.id === troubleOf(job) ? reasonOf(job, chosen) : [];
  if (!chosen.length) return [...why, el("p", { class: "hint" }, steps.length ? attempt + "번째 시도에서는 하지 않음" : job.status === "done" || job.status === "stopped" ? "이 작업에서 하지 않음" : "아직 시작하지 않음")];
  const told = why.length ? reasonParts(job).top : "";
  if (node.look && view.wide && shotsOf(job).length) return shotLarge(job, view);
  if (node.id === "publish") return publishPart(chosen, view);
  const one = (step) => (step.finished ? [el("p", { class: "meta" }, span(step.started, step.finished) + " 걸림"), ...(node.look ? shotList(job, view, step.value ?? {}) : stepBody(step, told))]
    : job.status === "running" ? [el("p", { class: "meta" }, live(step.started, "째 하는 중"))] : told ? [] : [el("p", { class: "meta" }, "끝나지 않음")]);
  return [...why, ...chosen.flatMap(one),
    ...(node.id === "fix" && job.diff && attempt === Math.max(1, last) ? codePart(job, view) : [])];
}

/* 고치기 전후 화면 */

const shotsOf = (job) => job.steps.findLast((step) => step.name === SHOTS)?.value?.screens ?? [];
const SIDES = [["before", "고치기 전"], ["after", "고친 뒤"]];
/** 열어 본 그림. 다시 그릴 때 새로 받지 않게 남겨 두고, 다른 작업을 열면 비운다. */
const pictures = new Map();

const nameOf = (screen) => screen.name || screen.id;

function pictureOf(job, screen, side, when) {
  const file = screen[side]?.file;
  // 까닭은 없는 쪽의 첫 자리에만 쓴다.
  if (!file) return el("span", { class: "gone" }, when + " 화면 없음", screen.note && (side === "before" || screen.before?.file) ? el("small", { title: screen.note }, screen.note) : null);
  const url = "/api/jobs/" + job.id + "/screens/" + encodeURIComponent(file);
  if (!pictures.has(url)) {
    // 지워진 그림과 연결이 끊겨 못 받은 그림을 구별한다.
    const lost = async () => {
      pictures.delete(url);
      const gone = await fetch(url).then((answer) => answer.status === 404, () => false);
      frame.closest("a")?.removeAttribute("href");
      frame.className = "gone";
      frame.replaceChildren(gone ? "정리되어 없음" : "그림을 받지 못함");
    };
    const frame = el("span", { class: "pic" }, el("img", { loading: "lazy", alt: nameOf(screen) + ", " + when, src: url, onerror: lost }));
    pictures.set(url, frame);
  }
  return pictures.get(url);
}

/** 응답 코드. 한쪽만 있으면 어느 쪽인지 쓴다. */
function codesOf(screen) {
  const found = SIDES.filter(([side]) => screen[side]?.code != null);
  return found.length === 2 ? screen.before.code + " → " + screen.after.code : found.map(([side, when]) => when + " " + screen[side].code).join("");
}

/** 작은 그림을 모두 늘어놓는다. 누르면 크게 본다. */
function shotList(job, view, { screens = [], more = 0, problem = null }) {
  const open = (index) => { Object.assign(view, { wide: true, shot: index }); redraw(); };
  return [
    problem ? el("p", { class: "text" }, (screens.length ? "일부 화면을" : "화면을") + " 찍지 못함: " + problem) : screens.length ? null : el("p", { class: "hint" }, "찍은 화면 없음"),
    screens.length ? el("div", { class: "captions", "aria-hidden": "true" }, ...SIDES.map(([, when]) => el("span", {}, when))) : null,
    ...screens.map((screen, index) => el("button", { type: "button", class: "shot", "data-key": "shot:" + index, title: "크게 보기", onclick: () => open(index) },
      el("span", { class: "title" }, el("b", {}, nameOf(screen)), codesOf(screen) ? el("span", { class: "codes" }, codesOf(screen)) : null),
      el("span", { class: "pair" }, ...SIDES.map(([side, when]) => pictureOf(job, screen, side, when))))),
    more ? el("p", { class: "hint" }, "그 밖 " + more + "개") : null,
  ].filter(Boolean);
}

/** 화면 하나의 고치기 전과 고친 뒤를 나란히, 자르지 않고 둔다. 함께 스크롤된다. */
function shotLarge(job, view) {
  const screens = shotsOf(job), index = Math.min(view.shot, screens.length - 1), screen = screens[index];
  const turn = (key, label, glyph, by) => el("button", { type: "button", class: "close", "data-key": key, "aria-label": label, title: label, onclick: () => { view.shot = (index + by + screens.length) % screens.length; redraw(); } }, icon(glyph));
  const whole = (side, when) => { const picture = pictureOf(job, screen, side, when); return picture.className === "pic" ? el("a", { href: picture.firstChild.getAttribute("src"), target: "_blank", title: "새 탭에서 열기" }, picture) : picture; };
  return [
    el("div", { class: "shotbar" }, ...(screens.length > 1 ? [turn("shot:prev", "앞 화면", "back", -1), el("span", { class: "count" }, index + 1 + " / " + screens.length), turn("shot:next", "다음 화면", "next", 1)] : []),
      el("b", {}, nameOf(screen)), codesOf(screen) ? el("span", { class: "codes" }, codesOf(screen)) : null),
    screen.note && screen.before?.file && screen.after?.file ? el("p", { class: "hint" }, screen.note) : null,
    el("div", { class: "sides" }, ...SIDES.map(([side, when]) => el("figure", {}, el("figcaption", {}, when), whole(side, when)))),
  ].filter(Boolean);
}

/** 바뀐 코드. 말풍선에서는 양만, 크게 볼 때 전부. */
function codePart(job, view) {
  const lines = job.diff.split("\n"), count = (mark) => lines.filter((line) => line.startsWith(mark) && !line.startsWith(mark.repeat(3))).length;
  const size = "파일 " + lines.filter((line) => line.startsWith("+++")).length + "개, " + count("+") + "줄 더하고 " + count("-") + "줄 뺌";
  return [el("h3", {}, "바뀐 코드"), el("p", { class: "size" }, size, view.wide ? null : el("button", { type: "button", class: "link", "data-key": "code", onclick: () => { view.wide = true; redraw(); } }, "코드 보기")), view.wide ? diffView(job.diff) : null].filter(Boolean);
}

/** 올린 브랜치와 커밋, 이어서 만든 PR. 본문은 크게 볼 때 보인다. 하지 못했으면 까닭. */
function publishPart(steps, view) {
  const first = steps.find((step) => step.name === PUBLISH), last = publishStep(steps), up = first.value, pull = last === first ? null : last.value;
  const took = [...new Set([first, last])].reduce((sum, step) => sum + step.finished - step.started, 0), problem = last.value?.problem;
  const parts = [
    el("p", { class: "meta" }, last.finished ? span(0, took) + " 걸림" : uploading(last) ? live(last.started, "째 하는 중") : "끝나지 않음"),
    ...(problem ? [el("p", { class: "reason" }, last.name === PULL ? "PR을 만들지 못함" : "올리지 않음"), el("p", { class: "text" }, problem)] : []),
  ];
  if (!up?.commit) return parts;
  const { branch, commit, target, behind, body } = up;
  const facts = [pull?.number ? ["PR", el("span", {}, el("a", { href: pull.url, target: "_blank", rel: "noreferrer", title: "GitHub에서 열기", "data-key": "pull" }, "#" + pull.number), pull.draft ? ", 초안" : ", 초안이 아님")] : null,
    ["브랜치", el("code", {}, branch)], ["커밋", el("code", { title: commit }, commit.slice(0, 12))], ["대상 브랜치", target + (behind ? ", 원본 커밋보다 " + behind + "개 앞서 있음" : "")]].filter(Boolean);
  return [
    ...parts,
    el("dl", { class: "facts" }, ...facts.map(([key, value]) => el("div", {}, el("dt", {}, key), el("dd", {}, value)))),
    el("h3", {}, "PR 본문"),
    el("p", { class: "size" }, pull?.number ? "GitHub의 PR에 적은 글" : "PR은 아직 만들지 않음", view.wide ? copyButton(body) : el("button", { type: "button", class: "link", "data-key": "body", onclick: () => { view.wide = true; redraw(); } }, "본문 보기")),
    view.wide ? el("pre", { class: "received", tabindex: "0", "aria-label": "PR 본문" }, body) : null,
  ].filter(Boolean);
}

function copyButton(text) {
  const copy = async ({ currentTarget }) => {
    try { await navigator.clipboard.writeText(text); currentTarget.textContent = "복사함"; notice(""); } catch { notice("복사하지 못했습니다. 글을 끌어서 고른 뒤 복사하세요."); }
  };
  return el("button", { type: "button", class: "link", "data-key": "copy", onclick: copy }, "복사");
}

/** 그 경로에서 받은 내용 그대로. 접어 두고, 펼치면 줄이지 않고 보인다. */
function receivedPart(job, view) {
  if (job.received === null) return [];
  const text = typeof job.received === "string" ? job.received : JSON.stringify(job.received, null, 2);
  return [
    el("div", { class: "size unfolds" }, el("button", { type: "button", class: "link", "data-key": "received", "aria-expanded": String(view.received), onclick: () => { view.received = !view.received; redraw(); putBubble(view, "room"); } }, "받은 내용", icon("down")),
      view.received ? copyButton(text) : null),
    view.received ? el("pre", { class: "received", tabindex: "0", "aria-label": "받은 내용" }, text) : null,
  ];
}

function startBody(job, view) {
  const name = naming(job);
  const cost = job.steps.reduce((sum, step) => sum + (step.value?.cost_usd ?? 0), 0);
  const facts = [["대상 커밋", el("code", { title: job.sha }, job.sha.slice(0, 12))], name.branch ? ["브랜치", name.branch] : null,
    job.started ? ["걸린 시간", job.finished ? span(job.started, job.finished) : live(job.started)] : ["등록", clock(job.created)],
    cost ? ["비용", cost.toFixed(2) + "달러"] : null, job.restarts ? ["자동 재시작", job.restarts + "번"] : null].filter(Boolean);
  return [
    ...(asking(job) && troubleOf(job) === "start" ? reasonOf(job, []) : []),
    el("p", { class: "meta origin" }, originMark(job), el("span", {}, ...originParts(job))),
    job.symptom ? el("p", { class: "text" }, job.symptom) : null,
    job.commits?.length ? el("h3", {}, "지난 통과 뒤 들어온 커밋") : null,
    job.commits?.length ? el("ul", { class: "commits" }, ...job.commits.map(commitLine)) : null,
    job.more_commits ? el("p", { class: "hint" }, "그 밖에 " + job.more_commits + "개") : null,
    ...receivedPart(job, view),
    el("dl", { class: "facts" }, ...facts.map(([key, value]) => el("div", {}, el("dt", {}, key), el("dd", {}, value)))),
  ].filter(Boolean);
}

function pick(id) {
  const view = views.get(canvas.id);
  Object.assign(view, { node: view.node === id ? null : id, wide: false });
  redraw();
  putBubble(view, "room");
}

/** 크게 보던 것을 줄인다. 화면 캡처에서는 보던 그림으로 돌아간다. */
function shrink(view) {
  view.wide = false;
  redraw();
  canvas.inspector.querySelector('[data-key="shot:' + view.shot + '"]')?.focus();
}

function closeInspector() {
  const view = views.get(canvas.id), id = view.node;
  Object.assign(view, { node: null, wide: false });
  redraw();
  canvas.world.querySelector('[data-key="' + CSS.escape("node:" + id) + '"]')?.focus({ preventScroll: true });
}

const bubbleMode = (view) => (view.wide ? "wide" : canvas.root.clientWidth < 760 ? "sheet" : "");

/** 말풍선을 노드 둘레에 둔다. 화면을 넘지 않고 다른 노드를 덜 가리는 자리를 고른다. room은 자리가 모자라면 그림을 옮기고, follow는 고른 자리를 지킨다. */
function putBubble(view, how = "") {
  const panel = canvas?.inspector, picked = canvas?.world.querySelector(".node.picked");
  if (!panel || panel.hidden || !picked) return;
  const mode = bubbleMode(view);
  panel.className = ("inspector overlay " + mode + (view.node === "screens" ? " shots" : "")).trim();
  if (mode) {
    Object.assign(panel.style, { left: "", top: "" });
    delete panel.dataset.side;
    if (how === "room" && mode === "sheet") reveal(view.node);
    return;
  }
  const base = canvas.root.getBoundingClientRect(), W = base.width, H = base.height, w = panel.offsetWidth, h = panel.offsetHeight, gap = 16, pad = 12;
  const rect = (element) => { const r = element.getBoundingClientRect(); return { l: r.left - base.left, t: r.top - base.top, r: r.right - base.left, b: r.bottom - base.top }; };
  const whole = (node) => { const a = rect(node), b = rect(node.querySelector(".label")); return { l: Math.min(a.l, b.l), t: Math.min(a.t, b.t), r: Math.max(a.r, b.r), b: Math.max(a.b, b.b) }; };
  const me = rect(picked), all = whole(picked), cx = (me.l + me.r) / 2, cy = (me.t + me.b) / 2;
  const others = [...canvas.world.querySelectorAll(".node:not(.picked)")].map(whole);
  const beside = others.flatMap((o) => [cx - o.r - 10, cx - o.l + w + 10]).filter((at) => at >= 24 && at <= w - 24);
  const spots = [...[...[0.5, 0.4, 0.6, 0.25, 0.75, 0.12, 0.88].map((part) => w * part), ...beside].flatMap((at) => [{ side: "above", at, x: cx - at, y: all.t - gap - h }, { side: "under", at, x: cx - at, y: all.b + gap }]),
    ...[0.5, 0.3, 0.7, 0.15, 0.85].map((part) => h * part).flatMap((at) => [{ side: "after", at, x: all.r + gap, y: cy - at }, { side: "ahead", at, x: all.l - gap - w, y: cy - at }])];
  const over = (s) => Math.max(0, pad - s.x) + Math.max(0, s.x + w + pad - W) + Math.max(0, pad - s.y) + Math.max(0, s.y + h + pad - H);
  const cover = (s) => others.reduce((sum, o) => sum + Math.max(0, Math.min(o.r, s.x + w) - Math.max(o.l, s.x)) * Math.max(0, Math.min(o.b, s.y + h) - Math.max(o.t, s.y)), 0);
  if (how !== "follow" || !(view.spot < spots.length)) view.spot = spots.map((s, index) => [over(s) * 60 + cover(s), index]).sort((a, b) => a[0] - b[0] || a[1] - b[1])[0][1];
  const spot = spots[view.spot], inside = (value, size, limit) => Math.max(pad, Math.min(value, limit - size - pad));
  const x = inside(spot.x, w, W), y = inside(spot.y, h, H);
  if (how === "room" && (x !== spot.x || y !== spot.y)) {
    view.x += x - spot.x;
    view.y += y - spot.y;
    return apply(view, "follow");
  }
  // 끄는 동안에는 노드를 따라가고, 놓으면 화면 안으로 들어온다.
  const [left, top] = how === "follow" ? [spot.x, spot.y] : [x, y];
  panel.style.left = left + "px";
  panel.style.top = top + "px";
  panel.style.setProperty("--at", (spot.side === "above" || spot.side === "under" ? cx - left : cy - top) + "px");
  if (left === spot.x && top === spot.y) panel.dataset.side = spot.side; else delete panel.dataset.side;
}

/* 캔버스: 끌어서 옮기기와 확대 */

/** 화면 캡처나 올리기가 있으면 그림이 옆으로 더 길다. */
const directionOf = (root, job) => {
  const has = (name) => job?.steps.some((step) => step.name === name);
  return root.clientWidth >= (has(PUBLISH) ? 1330 : has(SHOTS) ? 1175 : 1120) ? "h" : "v";
};
const observer = new ResizeObserver(() => {
  if (!canvas?.job) return;
  const view = views.get(canvas.id), dir = directionOf(canvas.root, canvas.job);
  if (dir !== view.dir) { view.dir = dir; view.moved = false; redraw(); }
  if (!view.moved) fit(view); else putBubble(view);
});

function closeCanvas() {
  observer.disconnect();
  canvas = null;
}

function openCanvas(id) {
  if (!views.has(id)) views.set(id, { x: 0, y: 0, k: 1, attempt: null, node: null, wide: false, received: false, shot: 0, spot: -1, moved: false, fitted: false, asked: false, dir: "h" });
  const view = views.get(id);
  pictures.clear();
  const zoom = el("span", { class: "zoom" }, "100%");
  const button = (key, label, glyph, action) => el("button", { type: "button", "data-key": key, "aria-label": label, title: label, onclick: action }, icon(glyph));
  const controls = el("div", { class: "controls overlay", role: "group", "aria-label": "보기 조절" },
    button("zoom:out", "축소", "minus", () => zoomBy(0.8)), zoom, button("zoom:in", "확대", "plus", () => zoomBy(1.25)),
    button("zoom:fit", "화면에 맞춤", "fit", () => { view.moved = false; fit(view); }));
  const world = el("div", { class: "world" });
  const inspector = el("aside", { class: "inspector overlay", "aria-label": "단계 결과", hidden: "" });
  const past = el("p", { class: "past overlay", hidden: "" });
  const root = el("div", { class: "canvas", tabindex: "0", role: "region", "data-key": "canvas", "aria-label": "단계 그림. 화살표 키로 옮기고 더하기, 빼기 키로 확대합니다" }, world, inspector, controls, past);
  bindCanvas(root, view);
  $("job").replaceChildren(root);
  canvas = { id, root, world, zoom, past, inspector, key: "", job: null, bbox: null };
  observer.disconnect();
  observer.observe(root);
}

function apply(view, how = "") {
  if (!canvas || views.get(canvas.id) !== view) return;
  canvas.world.style.transform = "translate(" + view.x + "px, " + view.y + "px) scale(" + view.k + ")";
  canvas.root.style.backgroundPosition = view.x + "px " + view.y + "px";
  canvas.root.style.backgroundSize = 24 * view.k + "px " + 24 * view.k + "px";
  canvas.zoom.textContent = Math.round(view.k * 100) + "%";
  putBubble(view, how);
}

/** 흐름 전체가 들어오게 한다. 말풍선이 열려 있으면 위를 비운다. 글자가 안 읽힐 만큼 줄이지는 않는다. */
function fit(view) {
  if (!canvas?.bbox || !canvas.root.clientWidth) return;
  const box = canvas.bbox, W = canvas.root.clientWidth, H = canvas.root.clientHeight - 60;
  view.k = Math.min(1, Math.max(0.8, Math.min((W - 24) / box.w, (H - 12) / box.h)));
  const free = H - box.h * view.k, share = view.node && view.dir === "h" ? 0.85 : 0.5;
  view.x = Math.max(12, (W - box.w * view.k) / 2) - box.x * view.k;
  view.y = Math.max(12, free * share) - box.y * view.k;
  apply(view, "room");
}

function zoomAt(view, factor, px, py) {
  const k = Math.min(2.5, Math.max(0.3, view.k * factor));
  view.x = px - ((px - view.x) * k) / view.k;
  view.y = py - ((py - view.y) * k) / view.k;
  view.k = k;
  view.moved = true;
  apply(view);
}

function zoomBy(factor) {
  const view = views.get(canvas.id);
  zoomAt(view, factor, canvas.root.clientWidth / 2, canvas.root.clientHeight / 2);
}

/** 노드가 화면 밖이나 아래에서 올라온 결과 창 뒤에 있으면 보이는 곳으로 옮긴다. */
function reveal(id) {
  const node = canvas.world.querySelector('[data-key="' + CSS.escape("node:" + id) + '"]');
  if (!node) return;
  const view = views.get(canvas.id), box = canvas.root.getBoundingClientRect(), rect = node.getBoundingClientRect(), panel = canvas.inspector;
  const bottom = !panel.hidden && bubbleMode(view) === "sheet" ? panel.getBoundingClientRect().top : box.bottom;
  const shift = (low, high, from, to) => (high - low > to - from ? from - low : low < from ? from - low : high > to ? to - high : 0);
  const dx = shift(rect.left, rect.right, box.left + 24, box.right - 24), dy = shift(rect.top, rect.bottom, box.top + 24, bottom - 24);
  if (!dx && !dy) return;
  view.x += dx;
  view.y += dy;
  apply(view, "follow");
}

function bindCanvas(root, view) {
  const pointers = new Map();
  root.addEventListener("pointerdown", (event) => {
    if (event.target.closest(".overlay, .node") || event.button > 0) return;
    root.setPointerCapture(event.pointerId);
    pointers.set(event.pointerId, [event.clientX, event.clientY]);
    root.classList.add("grabbing");
  });
  root.addEventListener("pointermove", (event) => {
    if (!pointers.has(event.pointerId)) return;
    const before = [...pointers.values()];
    pointers.set(event.pointerId, [event.clientX, event.clientY]);
    const after = [...pointers.values()];
    if (after.length === 1) {
      view.x += after[0][0] - before[0][0];
      view.y += after[0][1] - before[0][1];
      view.moved = true;
      apply(view, "follow");
    } else if (after.length === 2) {
      const gap = (points) => Math.hypot(points[0][0] - points[1][0], points[0][1] - points[1][1]);
      const rect = root.getBoundingClientRect();
      zoomAt(view, gap(after) / gap(before), (after[0][0] + after[1][0]) / 2 - rect.left, (after[0][1] + after[1][1]) / 2 - rect.top);
    }
  });
  const release = (event) => {
    pointers.delete(event.pointerId);
    if (!pointers.size) root.classList.remove("grabbing");
    putBubble(view);
  };
  root.addEventListener("pointerup", release);
  root.addEventListener("pointercancel", release);
  let settled = 0;
  root.addEventListener("wheel", (event) => {
    if (event.target.closest(".overlay")) return;
    event.preventDefault();
    if (event.ctrlKey || event.metaKey) {
      const rect = root.getBoundingClientRect();
      zoomAt(view, Math.min(1.25, Math.max(0.8, Math.exp(-event.deltaY * 0.006))), event.clientX - rect.left, event.clientY - rect.top);
    } else {
      view.x -= event.deltaX;
      view.y -= event.deltaY;
      view.moved = true;
      apply(view, "follow");
      clearTimeout(settled);
      settled = setTimeout(() => putBubble(view), 150);
    }
  }, { passive: false });
  root.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && view.node) { if (view.wide) shrink(view); else closeInspector(); return; }
    if (event.target !== root) return;
    const moves = { ArrowLeft: [60, 0], ArrowRight: [-60, 0], ArrowUp: [0, 60], ArrowDown: [0, -60] };
    if (moves[event.key]) {
      view.x += moves[event.key][0];
      view.y += moves[event.key][1];
      view.moved = true;
      apply(view);
    } else if (event.key === "+" || event.key === "=") zoomBy(1.25);
    else if (event.key === "-") zoomBy(0.8);
    else if (event.key === "0") { view.moved = false; fit(view); }
    else return;
    event.preventDefault();
  });
  root.addEventListener("focusin", (event) => {
    const node = event.target.closest(".node");
    if (node) reveal(node.dataset.key.slice(5));
  });
}

/** 같은 자료로 캔버스와 말풍선을 다시 그린다. 위치와 배율은 그대로 둔다. 누른 단추가 없어지면 초점을 말풍선 안에 남긴다. */
function redraw() {
  const panel = canvas.inspector, inside = panel.contains(document.activeElement);
  canvas.key = "";
  drawJob(canvas.job);
  if (inside && !panel.hidden && !panel.contains(document.activeElement)) panel.querySelector("button").focus();
}

function drawJob(job) {
  if (!canvas || canvas.id !== job.id) openCanvas(job.id);
  drawBar(job);
  const view = views.get(job.id), dir = directionOf(canvas.root, job);
  if (dir !== view.dir) Object.assign(view, { dir, moved: false, fitted: false });
  // 사람이 볼 것이 있으면 그 단계를 한 번 열어 둔다. 멈춘 작업은 문제가 난 곳, 통과한 수정은 고치기 전후 화면.
  const calls = asking(job) || (job.status === "done" && shotsOf(job).some((screen) => screen.after?.file)), opened = calls && !view.asked && !view.node;
  if (opened) view.node = asking(job) ? troubleOf(job) : "screens";
  view.asked = calls;
  const key = JSON.stringify([job, view.attempt, view.node, view.wide, view.shot, view.dir, uploading(publishOf(job))]);
  if (key === canvas.key) return;
  canvas.key = key;
  canvas.job = job;
  const before = JSON.stringify(canvas.bbox);
  keep(() => {
    drawGraph(job, view);
    drawInspector(job, view);
    const past = view.attempt !== null && view.attempt !== lastAttempt(job);
    canvas.past.hidden = !past;
    canvas.past.replaceChildren(...(past ? [view.attempt + "번째 시도를 보는 중", el("button", { type: "button", class: "link", "data-key": "latest", onclick: () => { view.attempt = null; redraw(); } }, "마지막 시도로")] : []));
  });
  // 열어 둔 사이에 그림이 커지거나 캡처가 열리면 다시 맞춘다. 사람이 옮긴 자리는 지킨다.
  if (!view.fitted || (!view.moved && (JSON.stringify(canvas.bbox) !== before || (opened && view.node === "screens")))) { fit(view); view.fitted = Boolean(canvas.root.clientWidth); } else apply(view, opened ? "room" : "");
}

/* 단계 결과의 글 */

function isBad(step) {
  const value = step.value;
  if (!step.finished || !value) return false;
  if (isPublish(step)) return Boolean(value.problem);
  if (Array.isArray(value)) return value.length > 0;
  if (step.name === "앱 확인(고치기 전)") return false;
  return Boolean(value.blocked || value.forbidden?.length || value.changed === false || value.failed?.length || value.verdicts?.some((row) => row.verdict !== "not_real"));
}

function stepBody(step, told = "") {
  const value = step.value;
  if (!value) return [el("p", { class: "hint" }, step.finished ? "남긴 내용 없음" : "아직 끝나지 않음")];
  if (Array.isArray(value)) return value.length ? [bullets(value.map(problem))] : [el("p", {}, "문제 없음")];
  const parts = [];
  for (const [key, label] of [["blocked", "고치지 않은 이유"], ["cause", "원인"], ["change", "바뀐 동작"]]) {
    if (value[key]) parts.push(el("h3", {}, label), el("p", { class: "text" }, value[key]));
  }
  if (value.verdict) parts.push(el("p", {}, value.passed + "개 통과, " + value.failed.length + "개 실패"), ...value.failed.map((check) => failureBlock(check, told)));
  if (value.findings) parts.push(value.findings.length ? bullets(value.findings.map((row) => `${row.file}: ${row.problem} ${row.scenario}`)) : el("p", {}, "지적 없음"));
  if (value.verdicts) parts.push(bullets(value.verdicts.map((row) => `${{ real: "맞는 지적", not_real: "틀린 지적", unsure: "판단 못 함" }[row.verdict]}: ${row.problem} ${row.reason}`)));
  return parts;
}

/** 실패한 검사 하나. 기대한 값과 실제 값을 나란히 둔다. 이름이 위에 쓴 이유(told)와 같으면 뺀다. */
function failureBlock(check, told) {
  const error = check.error ?? {}, show = (value) => (typeof value === "string" ? value : JSON.stringify(value));
  const values = [["기대", check.expected], ["실제", check.actual]].filter(([, value]) => value !== undefined).map(([name, value]) => [name, show(value)]);
  const long = values.some(([, value]) => value.length > 12);
  return el("section", { class: "failure" + (long ? " long" : "") }, (error.message ?? check.id) === told ? null : el("h3", {}, error.message ?? check.id),
    el("dl", {}, ...values.map(([name, value]) => el("div", {}, el("dt", {}, name), el("dd", {}, value)))),
    ...[error.where ?? error.template, check.reproduce].filter(Boolean).map((text) => el("small", { class: "where" }, text)));
}

/** 첫 줄은 내용, 그 아래는 자리와 부른 주소. */
const bullets = (lines) => el("ul", {}, ...lines.map((line) => {
  const [first, ...rest] = line.split("\n");
  return el("li", {}, first, ...rest.map((text) => el("small", { class: "where" }, text)));
}));

/** 검사에서 온 문제는 JSON 글이다. 읽을 수 있는 한 줄로 바꾼다. */
function problem(text) {
  try { return failure(JSON.parse(text)); } catch { return text; }
}

function failure(check) {
  const error = check.error ?? {};
  const where = error.where ?? error.template;
  const short = (value) => typeof value === "string" ? value : JSON.stringify(value);
  const what = error.message ?? `${check.id}: 기대 ${short(check.expected)}, 실제 ${short(check.actual)}`;
  return [what, where, check.reproduce].filter(Boolean).join("\n").slice(0, 600);
}

/** "짧은 번호 제목" 한 줄. 번호만 고정폭 글꼴로 쓴다. */
function commitLine(line) {
  const [sha, ...subject] = line.split(" ");
  return el("li", {}, el("code", {}, sha), " ", subject.join(" "));
}

function diffView(text) {
  const kind = (line) => line.startsWith("+++") || line.startsWith("---") ? "file" : line.startsWith("@@") ? "at" : line.startsWith("+") ? "add" : line.startsWith("-") ? "cut" : "";
  return el("pre", { tabindex: "0", "aria-label": "바뀐 코드" }, ...text.split("\n").filter((line) => !line.startsWith("---")).map((line) => el("span", { class: kind(line) }, line.startsWith("+++") ? line.slice(6) : line || " ")));
}

function buttons(job, scope = "") {
  const press = (action, label, main, about) => el("button", { class: main ? "main" : "", "data-key": `a:${scope}${action}`, title: about, disabled: job.stopping ? "" : undefined, onclick: async (event) => {
    event.currentTarget.disabled = true;
    try { const { id } = await call(`/api/jobs/${job.id}/${action}`, {}); location.hash = id; notice(""); } catch (error) { notice(error.message); }
    refresh();
  } }, label);
  /** 올리기. 결과와 올리지 않은 까닭은 단계를 열어 보인다. 까닭이 기록에 없을 때만 위에 알린다. */
  const publish = async (event) => {
    const button = event.currentTarget;
    button.disabled = true;
    const failed = await call("/api/jobs/" + job.id + "/publish", {}).then(() => "", (error) => error.message);
    button.disabled = false;
    Object.assign(views.get(job.id), { node: "publish", wide: false, attempt: null });
    await refresh();
    if (selected() === job.id) notice(publishOf(canvas?.job)?.value?.problem === failed ? "" : failed);
  };
  const again = press("again", "처음부터 다시", false, "같은 커밋과 증상으로 새 작업을 만듭니다");
  if (job.status === "running" || job.status === "waiting") return [press("stop", job.stopping ? "멈추는 중" : "멈춤")];
  if (job.status === "paused") return [again, press("resume", "이어서 진행", true, "끝난 단계는 건너뛰고 이어 갑니다")];
  if (job.publishable) {
    const busy = uploading(publishOf(job)), up = job.steps.some((step) => step.name === PUBLISH && step.value?.commit);
    const about = up ? "브랜치는 올라갔습니다. 이어서 PR을 만듭니다. 브랜치가 없어졌으면 다시 올립니다" : "통과한 변경을 원격의 새 브랜치 boxbox/fix-" + job.id + "에 올립니다. 원격이 GitHub면 PR도 초안으로 만듭니다";
    return [again, el("button", { class: "main", "data-key": "a:" + scope + "publish", title: about, disabled: busy ? "" : undefined, onclick: publish }, busy ? "올리는 중" : "올리기")];
  }
  if (job.kind !== "check" || job.status !== "stopped") return [again];
  const symptom = ["앱 확인에서 아래 문제가 나온다.", ...job.reasons.map((text) => `- ${problem(text).replaceAll("\n", " / ")}`)].join("\n");
  return [again, el("button", { class: "main", "data-key": `a:${scope}fix`, title: "이 문제를 증상으로 채운 수정 작업 창을 엽니다", onclick: () => openForm("fix", { project: job.project, revision: job.sha, symptom, from: job.id }) }, "수정 맡기기")];
}

/* 새로 받기 */

/** 멈춤, 일시 정지, 대기 작업의 진행 막대에 쓸 상세. 목록의 줄이 바뀐 것만 하나씩 받는다. */
async function fillDetails() {
  for (const job of jobs.filter((row) => row.status === "stopped" || row.status === "paused" || row.status === "waiting")) {
    const key = JSON.stringify(job);
    if (details.get(job.id)?.key !== key) details.set(job.id, { key, job: await call(`/api/jobs/${job.id}`) });
  }
}

async function refresh() {
  try {
    const state = await call("/api/jobs");
    ({ projects, jobs, watched } = state);
    loaded = true;
    if (filter.project && !projects.includes(filter.project)) filter.project = "";
    const deciding = jobs.filter(LANES[1][2]).length;
    document.title = deciding ? `결정 필요 ${deciding}건 - Boxbox` : "Boxbox";
    await fillDetails();
    const id = selected();
    document.body.classList.toggle("picked", id !== null);
    if (id === null) $("overview").setAttribute("aria-current", "page");
    else $("overview").removeAttribute("aria-current");
    if (id === null) drawHome();
    else {
      jobFrame();
      drawPanel();
      drawJob(await call(`/api/jobs/${id}`));
    }
    tick();
    if ($("notice").dataset.lost) { delete $("notice").dataset.lost; notice(""); }
  } catch (error) {
    $("notice").dataset.lost = "1";
    const off = error instanceof TypeError;
    notice(off ? "프로그램이 꺼져 있습니다. 터미널에서 boxbox serve를 다시 실행하세요." : error.message);
    if (off && !loaded && $("main").className !== "off") {
      $("main").className = "off";
      $("main").replaceChildren(blank("연결 끊김", "터미널에서 아래 명령을 실행하면 2초 안에 다시 연결합니다.", "boxbox serve"));
    }
  }
}

const form = $("form").querySelector("form");
/** 입력 창에 채워 넣은 것. 넘긴 확인 작업(from)은 그 프로젝트의 수정으로 시작할 때만 함께 보낸다. */
let handed = {};
async function openForm(kind, filled = {}) {
  const { projects: names } = await call("/api/jobs");
  handed = filled;
  form.project.replaceChildren(...names.map((name) => el("option", { value: name, selected: name === filter.project ? "" : undefined }, name)));
  $("form-error").textContent = "";
  form.kind.value = kind;
  if (filled.project) form.project.value = filled.project;
  form.revision.value = filled.revision ?? "develop";
  if (filled.symptom) form.symptom.value = filled.symptom;
  $("symptom").hidden = kind !== "fix";
  $("form").showModal();
}
$("cancel").addEventListener("click", () => $("form").close());
form.addEventListener("change", () => { $("symptom").hidden = form.kind.value !== "fix"; });
form.addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    const fix = form.kind.value === "fix";
    const { id } = await call("/api/jobs", { project: form.project.value, kind: form.kind.value, revision: form.revision.value, symptom: fix ? form.symptom.value : "", from: fix && form.project.value === handed.project ? handed.from : undefined });
    $("form").close();
    form.symptom.value = "";
    location.hash = id;
  } catch (error) { $("form-error").textContent = error.message; }
});
addEventListener("hashchange", () => {
  drawn.main = "";
  drawn.list = "";
  drawer = false;
  placePanel();
  refresh();
});
refresh();
setInterval(() => { if (!document.hidden) refresh(); }, 2000);
document.addEventListener("visibilitychange", () => { if (!document.hidden) refresh(); });
