import {
  LANGUAGES,
  announce,
  getLanguage,
  initI18n,
  isSupportedLanguage,
  onLanguageChange,
  setLanguage,
  t,
} from "./i18n.js";
import {
  applyTargetChange,
  checkPdfBatchLimits,
  composeOutputName,
  defaultOutputStem,
  defaultParameters,
  formatValidationError,
  getAcceptedExtensions,
  getDefaultOperation,
  getDefaultTarget,
  getParameterDefinitions,
  getSectionCapability,
  isOperationAllowed,
  isTargetAllowed,
  renderParameterControls,
  setCapabilities,
  showFormErrors,
  validateNaming,
  validateNamingRules,
  validateParameterState,
} from "./forms.js";

const DEFAULT_SETTINGS = Object.freeze({
  schema: 1,
  language: "zh-CN",
  targets: Object.freeze({
    image: "jpg",
    audio: "mp3",
    video: "mp4",
    pdf: "merge",
  }),
  export: Object.freeze({ mode: "source", directory: null }),
  naming: Object.freeze({ prefix: "", suffix: "" }),
});

const KNOWN_ERROR_CODES = new Set([
  "ARGS",
  "INPUT",
  "OUTPUT",
  "POOL",
  "SPECIAL",
  "UNSUPPORTED",
  "EXISTS",
  "PATH",
  "COLLISION",
  "IO",
  "LIMIT",
  "ENGINE",
  "TRANSCODE",
  "INVALID_IMAGE",
  "ENCODE",
  "INVALID_PDF",
  "ENCRYPTED",
  "PAGE_RANGE",
  "PDF_WRITE",
  "INTERNAL",
]);

const TERMINAL_STATES = new Set(["success", "skipped", "failed", "cancelled"]);
const MEDIA_SECTIONS = new Set(["audio", "video"]);
const PDF_OPERATIONS = ["merge", "split", "rotate", "extract", "compress"];
const MERGE_TOTAL_ID = "merge";
const MERGE_TOTAL_ROW_KEY = "merge-total";
const U64_MAX = 18446744073709551615n;

const state = {
  booted: false,
  page: "home",
  section: null,
  operation: null,
  target: null,
  params: {},
  sources: [],
  sourceSeq: 0,
  overrides: {},
  expandedPaths: new Set(),
  rejections: [],
  openFailures: [],
  settings: normalizeSettings(DEFAULT_SETTINGS),
  missingDirectory: false,
  settingsDirty: false,
  settingsVersion: 0,
  settingsSaveTimer: null,
  settingsSavePromise: null,
  settingsSaveAgain: false,
  settingsSaveFailed: false,
  plan: null,
  planRevision: 0,
  planTimer: null,
  planLoading: false,
  planTransportFailed: false,
  planBlockingErrors: [],
  localErrors: [],
  exportBlocking: false,
  localValid: false,
  batchError: null,
  batchId: null,
  running: false,
  completed: false,
  finishRequested: false,
  starting: false,
  startPromise: null,
  snapshot: null,
  pollTimer: null,
  cancelRequested: new Set(),
  inspectBusy: 0,
  collectionEpoch: 0,
  picking: false,
  dragActive: false,
  dialogStack: [],
  confirm: null,
  toasts: [],
  lastConnectionToast: 0,
};

const els = {};
let bootPromise = null;
let inspectChain = Promise.resolve();
// True while the backend planner may still hold source records the frontend
// has already dropped. Set after every successful inspect/plan; cleared only
// by a successful empty-sourceIds plan sync (see syncPlannerClear).
let plannerClearNeeded = false;
let toastId = 0;
let closeHandling = false;
let languageChangeBound = false;

function hasOwn(object, key) {
  return Object.prototype.hasOwnProperty.call(object, key);
}

function asArray(value) {
  if (Array.isArray(value)) {
    return value;
  }
  if (value === undefined || value === null) {
    return [];
  }
  return [value];
}

function candidateList(keys) {
  if (Array.isArray(keys)) {
    return keys;
  }
  return keys ? [keys] : [];
}

function findExistingKey(keys) {
  for (const key of candidateList(keys)) {
    if (typeof key !== "string" || !key) {
      continue;
    }
    if (t(key) !== key) {
      return key;
    }
  }
  return null;
}

function translateAny(keys, params) {
  for (const key of candidateList(keys)) {
    if (typeof key !== "string" || !key) {
      continue;
    }
    const value = t(key, params);
    if (value !== key) {
      return value;
    }
  }
  return null;
}

function pickKey(keys) {
  return findExistingKey(keys) ?? candidateList(keys)[0] ?? "";
}

function tr(keys, params, fallbackKeys) {
  const value = translateAny(keys, params);
  if (value !== null) {
    return value;
  }
  const fallback = translateAny(fallbackKeys, params);
  if (fallback !== null) {
    return fallback;
  }
  const first = candidateList(keys)[0] ?? "";
  return first ? t(first, params) : "";
}

function setI18nText(element, keys, params) {
  if (!element) {
    return;
  }
  const key = pickKey(keys);
  element.setAttribute("data-i18n", key);
  if (params !== undefined && params !== null) {
    element.setAttribute("data-i18n-params", JSON.stringify(params));
  } else {
    element.removeAttribute("data-i18n-params");
  }
  const text = t(key, params);
  if (element.textContent !== text) {
    element.textContent = text;
  }
}

function createElement(tag, className = "", text) {
  const node = document.createElement(tag);
  if (className) {
    node.className = className;
  }
  if (text !== undefined) {
    node.textContent = text;
  }
  return node;
}

function svgIconText(text) {
  const node = createElement("span", "status-icon", text);
  node.setAttribute("aria-hidden", "true");
  return node;
}

function normalizeLocales(raw) {
  if (raw && typeof raw === "object" && !Array.isArray(raw) && Array.isArray(raw.locales)) {
    raw = raw.locales;
  }
  if (raw && typeof raw === "object" && !Array.isArray(raw)) {
    return raw;
  }
  const result = {};
  if (Array.isArray(raw)) {
    for (const entry of raw) {
      if (!entry || typeof entry !== "object") {
        continue;
      }
      const code = entry.language ?? entry.locale ?? entry.code;
      const pack = entry.messages ?? entry.pack ?? entry.values ?? entry;
      if (typeof code === "string" && pack && typeof pack === "object") {
        result[code] = pack;
      }
    }
  }
  return result;
}

function normalizeSettings(raw) {
  const source = raw && typeof raw === "object" ? raw : {};
  const targets = source.targets && typeof source.targets === "object" ? source.targets : {};
  const exportValue = source.export && typeof source.export === "object" ? source.export : {};
  const naming = source.naming && typeof source.naming === "object" ? source.naming : {};
  const mode = exportValue.mode === "custom" ? "custom" : "source";
  return {
    schema: 1,
    language: isSupportedLanguage(source.language) ? source.language : "zh-CN",
    targets: {
      image: typeof targets.image === "string" && targets.image ? targets.image : DEFAULT_SETTINGS.targets.image,
      audio: typeof targets.audio === "string" && targets.audio ? targets.audio : DEFAULT_SETTINGS.targets.audio,
      video: typeof targets.video === "string" && targets.video ? targets.video : DEFAULT_SETTINGS.targets.video,
      pdf: typeof targets.pdf === "string" && targets.pdf ? targets.pdf : DEFAULT_SETTINGS.targets.pdf,
    },
    export: {
      mode,
      directory:
        mode === "custom" && typeof exportValue.directory === "string" && exportValue.directory
          ? exportValue.directory
          : null,
    },
    naming: {
      prefix: typeof naming.prefix === "string" ? naming.prefix : "",
      suffix: typeof naming.suffix === "string" ? naming.suffix : "",
    },
  };
}

function settingsSnapshot() {
  return {
    schema: 1,
    language: state.settings.language,
    targets: { ...state.settings.targets },
    export: { ...state.settings.export },
    naming: { ...state.settings.naming },
  };
}

function sanitizeDomId(value) {
  return String(value ?? "").replace(/[^A-Za-z0-9_-]/g, "_");
}

function renameFieldId(id) {
  if (id === MERGE_TOTAL_ID) {
    return "rename-merge";
  }
  return `rename-${sanitizeDomId(id)}`;
}

function sourceDisplayName(source) {
  if (source && typeof source.name === "string" && source.name) {
    return source.name;
  }
  return baseName(source?.path ?? "");
}

function baseName(path) {
  const text = String(path ?? "").replace(/[\\/]+$/g, "");
  const index = Math.max(text.lastIndexOf("\\"), text.lastIndexOf("/"));
  return index >= 0 ? text.slice(index + 1) : text;
}

function windowsParent(path) {
  const text = String(path ?? "").replace(/[\\/]+$/g, "");
  if (!text) {
    return null;
  }
  const index = Math.max(text.lastIndexOf("\\"), text.lastIndexOf("/"));
  if (index < 0) {
    return null;
  }
  if (index === 2 && text[1] === ":") {
    return text.slice(0, 3);
  }
  if (index === 0) {
    return text.slice(0, 1);
  }
  return text.slice(0, index);
}

function joinWindowsPath(directory, name) {
  if (!directory) {
    return null;
  }
  const dir = String(directory);
  if (/^[A-Za-z]:[\\/]$/.test(dir) || /^[\\/]$/.test(dir)) {
    return `${dir}${name}`;
  }
  return `${dir.replace(/[\\/]+$/g, "")}\\${name}`;
}

function normalizeForComparison(path) {
  let text = String(path ?? "").replace(/\//g, "\\").replace(/[A-Z]/g, (character) =>
    String.fromCharCode(character.charCodeAt(0) + 32),
  );
  if (!/^[a-z]:\\$/.test(text)) {
    text = text.replace(/\\+$/g, "");
  }
  return text;
}

function shortMiddle(text, maxLength = 64) {
  const value = String(text ?? "");
  if (value.length <= maxLength) {
    return value;
  }
  const side = Math.max(8, Math.floor((maxLength - 1) / 2));
  return `${value.slice(0, side)}…${value.slice(-side)}`;
}

function formatList(items) {
  return items.filter(Boolean).join(", ");
}

function formatExtensions(extensions) {
  return extensions
    .map((extension) => `.${String(extension).replace(/^\./, "")}`)
    .join(" ");
}

function localizedSectionName(section) {
  if (!section) {
    return "";
  }
  const key = `home.${section}`;
  const value = t(key);
  return value === key ? String(section) : value;
}

function formatInteger(value) {
  if (value === undefined || value === null || value === "") {
    return "";
  }
  if (typeof value === "bigint") {
    const numeric = Number(value);
    if (Number.isSafeInteger(numeric)) {
      return new Intl.NumberFormat(getLanguage()).format(numeric);
    }
    return value.toString();
  }
  if (typeof value === "number" && Number.isFinite(value)) {
    return new Intl.NumberFormat(getLanguage()).format(value);
  }
  const text = String(value);
  if (/^[0-9]+$/.test(text)) {
    try {
      const bigint = BigInt(text);
      const numeric = Number(bigint);
      if (!Number.isSafeInteger(numeric)) {
        return text;
      }
      return new Intl.NumberFormat(getLanguage()).format(numeric);
    } catch {
      return text;
    }
  }
  return "";
}

function formatBytes(rawBytes) {
  const bytes = Number(rawBytes);
  if (!Number.isFinite(bytes) || bytes < 0) {
    return "";
  }
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = bytes;
  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }
  const formatter = new Intl.NumberFormat(getLanguage(), {
    maximumFractionDigits: unitIndex === 0 ? 0 : 2,
  });
  return `${formatter.format(value)} ${units[unitIndex]}`;
}

function parseU64(value) {
  if (value === undefined || value === null) {
    return null;
  }
  try {
    let bigint;
    if (typeof value === "bigint") {
      bigint = value;
    } else if (typeof value === "number") {
      if (!Number.isFinite(value) || !Number.isInteger(value) || value < 0) {
        return null;
      }
      bigint = BigInt(value);
    } else if (typeof value === "string") {
      if (!/^[0-9]+$/.test(value)) {
        return null;
      }
      bigint = BigInt(value);
    } else {
      return null;
    }
    if (bigint < 0n || bigint > U64_MAX) {
      return null;
    }
    return bigint;
  } catch {
    return null;
  }
}

function formatMediaTime(rawUs) {
  const totalUs = parseU64(rawUs);
  if (totalUs === null) {
    return null;
  }
  const hours = totalUs / 3600000000n;
  const remainderAfterHours = totalUs % 3600000000n;
  const minutes = remainderAfterHours / 60000000n;
  const remainderAfterMinutes = remainderAfterHours % 60000000n;
  const seconds = remainderAfterMinutes / 1000000n;
  const tenths = (remainderAfterMinutes % 1000000n) / 100000n;
  return `${hours.toString().padStart(2, "0")}:${minutes
    .toString()
    .padStart(2, "0")}:${seconds.toString().padStart(2, "0")}.${tenths.toString()}`;
}

function normalizeStateName(raw) {
  const value = String(raw ?? "queued").toLowerCase();
  if (value === "pending" || value === "wait" || value === "waiting" || value === "queued") {
    return "queued";
  }
  if (value === "prepare" || value === "preparing") {
    return "preparing";
  }
  if (value === "running" || value === "processing" || value === "transcoding" || value === "encode") {
    return "processing";
  }
  if (value === "saving" || value === "commit" || value === "committing") {
    return "saving";
  }
  if (value === "success" || value === "succeeded" || value === "done") {
    return "success";
  }
  if (value === "skip" || value === "skipped") {
    return "skipped";
  }
  if (value === "failed" || value === "error") {
    return "failed";
  }
  if (value === "cancelling" || value === "canceling") {
    return "cancelling";
  }
  if (value === "cancelled" || value === "canceled") {
    return "cancelled";
  }
  return "queued";
}

function normalizeErrorCode(raw) {
  const value = String(raw ?? "").trim().toUpperCase();
  return KNOWN_ERROR_CODES.has(value) ? value : "INTERNAL";
}

function extractErrorCode(error) {
  if (error === undefined || error === null) {
    return null;
  }
  if (typeof error === "string") {
    const text = error.trim();
    if (KNOWN_ERROR_CODES.has(text.toUpperCase())) {
      return text.toUpperCase();
    }
    try {
      const parsed = JSON.parse(text);
      return extractErrorCode(parsed);
    } catch {
      return null;
    }
  }
  if (typeof error === "object") {
    const direct = error.code ?? error.reason ?? error.reasonCode ?? error.reason_code;
    if (typeof direct === "string" && KNOWN_ERROR_CODES.has(direct.toUpperCase())) {
      return direct.toUpperCase();
    }
    if (error.error !== undefined) {
      const nested = extractErrorCode(error.error);
      if (nested) {
        return nested;
      }
    }
    for (const key of Object.keys(error)) {
      if (KNOWN_ERROR_CODES.has(key.toUpperCase())) {
        return key.toUpperCase();
      }
    }
  }
  return null;
}

function limitKeysFor(section, operation) {
  if (section === "image") {
    return ["limits.image", "error.LIMIT.limits.image", "limit.image", "limits.image.full"];
  }
  if (section === "pdf") {
    if (operation === "merge") {
      return [
        "limits.pdf.merge",
        "error.LIMIT.limits.pdf.merge",
        "limit.pdf.merge",
        "limits.pdfMerge",
      ];
    }
    if (operation === "split") {
      return [
        "limits.pdf.split",
        "error.LIMIT.limits.pdf.split",
        "limit.pdf.split",
        "limits.pdfSplit",
      ];
    }
    return [
      "limits.pdf.other",
      "error.LIMIT.limits.pdf.other",
      "limit.pdf.other",
      "limits.pdfOther",
    ];
  }
  return ["limits.none", "limits.unbounded"];
}

function formatLimitText(detail, section, operation) {
  const base = translateAny(limitKeysFor(section, operation)) ?? "";
  let extra = "";
  let data = detail;
  if (data && typeof data === "object" && data.detail && typeof data.detail === "object") {
    data = data.detail;
  }
  if (data && typeof data === "object") {
    const actual = data.actual ?? data.actualValue ?? data.measured;
    const limit = data.limit ?? data.max ?? data.maximum;
    const kind = String(data.kind ?? data.resource ?? data.unit ?? "").toLowerCase();
    const dimension = String(data.dimension ?? "").toLowerCase();
    const scope = data.scope;
    if (actual !== undefined && actual !== null) {
      const params = {
        actual: formatInteger(actual),
        limit: limit !== undefined && limit !== null ? formatInteger(limit) : "",
        dimension,
        scope: scope ?? "",
      };
      const candidates = ["limits.detail", "limit.detail", "limits.actualDetail"];
      if (kind.includes("byte") || kind.includes("size")) {
        candidates.push("limits.actual.bytes", "limits.actualBytes", "error.LIMIT.actualBytes");
      } else if (kind.includes("page")) {
        candidates.push("limits.actual.pages", "limits.actualPages", "error.LIMIT.actualPages");
      } else if (kind.includes("pixel")) {
        candidates.push("limits.actual.pixels", "limits.actualPixels", "error.LIMIT.actualPixels");
      } else if (kind.includes("side") || dimension) {
        candidates.push("limits.actual.side", "limits.actualSide", "error.LIMIT.actualSide");
      } else if (kind.includes("count") || kind.includes("file")) {
        candidates.push("limits.actual.count", "limits.actualCount", "error.LIMIT.actualCount");
      }
      extra = translateAny(candidates, params) ?? "";
    }
  }
  return [base, extra].filter(Boolean).join(" ");
}

function diagnosticText(code, detail, context = {}) {
  const normalized = normalizeErrorCode(code);
  const section = context.section ?? state.section;
  const operation = context.operation ?? state.operation;
  const reasonKey = `error.${normalized}.reason`;
  const actionKey = `error.${normalized}.action`;
  let reason;
  if (normalized === "LIMIT") {
    const limits = formatLimitText(detail, section, operation);
    reason = t(reasonKey, { limits });
    if (reason === reasonKey) {
      reason = translateAny([reasonKey], { limits }) ?? t("error.INTERNAL.reason");
    }
  } else {
    reason = t(reasonKey);
  }
  if (reason === reasonKey) {
    reason = t("error.INTERNAL.reason");
  }
  let action = t(actionKey);
  if (action === actionKey) {
    action = t("error.INTERNAL.action");
  }
  return { code: normalized, reason, action };
}

function formatDiagnosticFormError(error) {
  if (error && error.__diagnostic) {
    return diagnosticText(error.diagnosticCode, error.detail, {
      section: error.section ?? state.section,
      operation: error.operation ?? state.operation,
    }).reason;
  }
  if (error && typeof error.messageKey === "string") {
    return t(error.messageKey, error.params ?? {});
  }
  return formatValidationError(error);
}

function makeDiagnosticFormError(error) {
  return {
    field: error.field ?? null,
    code: "PLAN",
    params: {},
    __diagnostic: true,
    diagnosticCode: error.code,
    detail: error.detail ?? null,
    section: error.section ?? state.section,
    operation: error.operation ?? state.operation,
  };
}

function formatRejected(item) {
  const source = item && typeof item === "object" ? item : { path: String(item ?? "") };
  const path = String(source.path ?? "");
  const name = String(source.name ?? baseName(path) ?? "");
  const rawReason = String(source.reason ?? source.code ?? "UNSUPPORTED");
  const upper = rawReason.toUpperCase();
  const detail =
    source.detail && typeof source.detail === "object"
      ? source.detail
      : source.detail && typeof source.detail === "string" && rawReason.includes(".")
        ? source.detail
        : {};

  if (upper === "UNSUPPORTED" || rawReason === "wrongType" || rawReason === "WRONG_TYPE") {
    const suggested = String(detail.section ?? source.section ?? "").toLowerCase();
    if (suggested && ["image", "audio", "video", "pdf"].includes(suggested)) {
      return t("file.wrongType", {
        name,
        section: localizedSectionName(suggested),
      });
    }
  }
  if (upper === "DUPLICATE" || upper === "ALREADY_ADDED" || upper === "DUPLICATE_FILE") {
    const duplicate = translateAny(
      ["file.duplicate", "file.alreadyAdded", "file.duplicateSkipped"],
      { name },
    );
    if (duplicate) {
      return duplicate;
    }
  }
  if (upper === "DIRECTORY" || upper === "DIR") {
    const directory = translateAny(
      ["file.directory", "file.rejected.directory", "file.directoryRejected"],
      { name },
    );
    if (directory) {
      return directory;
    }
  }
  if (upper === "NO_EXTENSION" || upper === "NO_EXT" || upper === "MISSING_EXTENSION") {
    const noExtension = translateAny(
      ["file.noExtension", "file.rejected.noExtension", "file.missingExtension"],
      { name },
    );
    if (noExtension) {
      return noExtension;
    }
  }
  if (upper === "LINK" || upper === "SYMLINK" || upper === "SPECIAL") {
    const diagnostic = diagnosticText("SPECIAL", detail);
    return `${name}: ${diagnostic.reason} ${diagnostic.action}`.trim();
  }
  if (KNOWN_ERROR_CODES.has(upper)) {
    const diagnostic = diagnosticText(upper, detail);
    return `${name}: ${diagnostic.reason} ${diagnostic.action}`.trim();
  }
  const direct = translateAny([rawReason], detail);
  if (direct) {
    return direct;
  }
  const fallback = diagnosticText("UNSUPPORTED", detail);
  return `${name}: ${fallback.reason} ${fallback.action}`.trim();
}

function announceAny(keys, params) {
  const key = findExistingKey(keys);
  if (key) {
    announce(key, params);
  }
}

function toastEntry(keys, params, kind = "info", ttl = 5000) {
  const id = ++toastId;
  const entry = {
    id,
    keys: candidateList(keys),
    params: params ?? {},
    kind,
    timer: null,
  };
  if (ttl > 0) {
    entry.timer = window.setTimeout(() => removeToast(id), ttl);
  }
  state.toasts.push(entry);
  renderToasts();
  return id;
}

function removeToast(id) {
  const index = state.toasts.findIndex((entry) => entry.id === id);
  if (index < 0) {
    return;
  }
  const [entry] = state.toasts.splice(index, 1);
  if (entry.timer) {
    window.clearTimeout(entry.timer);
  }
  renderToasts();
}

function renderToasts() {
  if (!els.toastRegion) {
    return;
  }
  els.toastRegion.replaceChildren();
  for (const entry of state.toasts) {
    const node = createElement("div", `toast banner ${entry.kind === "error" ? "error" : ""}`.trim());
    node.setAttribute("role", entry.kind === "error" ? "alert" : "status");
    const icon = svgIconText(entry.kind === "error" ? "!" : "i");
    const text = createElement(
      "span",
      "toast-text",
      tr(entry.keys, entry.params, ["error.INTERNAL.reason"]),
    );
    const close = createElement("button", "button small", "×");
    close.type = "button";
    close.setAttribute("aria-label", tr(["dialog.close"], {}, ["error.INTERNAL.reason"]));
    close.addEventListener("click", () => removeToast(entry.id));
    node.append(icon, text, close);
    els.toastRegion.append(node);
  }
}

function notifyConnectionIssue() {
  const now = Date.now();
  if (now - state.lastConnectionToast < 4000) {
    return;
  }
  state.lastConnectionToast = now;
  toastEntry(
    ["error.connectionLost", "error.connection", "connection.lost", "toast.connectionLost"],
    {},
    "error",
    5000,
  );
}

function notifyErrorCode(code) {
  if (code && KNOWN_ERROR_CODES.has(code)) {
    toastEntry([`error.${code}.reason`, `error.${code}.action`], {}, "error", 5000);
  } else {
    notifyConnectionIssue();
  }
}

function invoke(command, args) {
  const core = window.__TAURI__ && window.__TAURI__.core;
  if (!core || typeof core.invoke !== "function") {
    return Promise.reject(new Error("transport"));
  }
  if (args === undefined) {
    return core.invoke(command);
  }
  return core.invoke(command, args);
}

function listenEvent(name, handler) {
  const eventApi = window.__TAURI__ && window.__TAURI__.event;
  if (!eventApi || typeof eventApi.listen !== "function") {
    return Promise.resolve(() => {});
  }
  try {
    return Promise.resolve(eventApi.listen(name, handler)).catch(() => () => {});
  } catch {
    return Promise.resolve(() => {});
  }
}

function captureViewState() {
  const active = document.activeElement;
  const result = {
    focusKey: null,
    focusId: null,
    selectionStart: null,
    selectionEnd: null,
    windowScroll: 0,
    fileListScroll: 0,
    contentScroll: 0,
  };
  if (active && typeof active.getAttribute === "function") {
    result.focusKey = active.getAttribute("data-focus-key");
    result.focusId = active.id || null;
    try {
      if (typeof active.selectionStart === "number" && typeof active.selectionEnd === "number") {
        result.selectionStart = active.selectionStart;
        result.selectionEnd = active.selectionEnd;
      }
    } catch {
      result.selectionStart = null;
    }
  }
  const scrolling = document.scrollingElement;
  result.windowScroll = scrolling ? scrolling.scrollTop : window.scrollY || 0;
  result.fileListScroll = els.fileList ? els.fileList.scrollTop : 0;
  const content = document.querySelector(".work-content");
  result.contentScroll = content ? content.scrollTop : 0;
  return result;
}

function restoreViewState(view) {
  if (!view) {
    return;
  }
  let target = null;
  if (view.focusKey) {
    for (const element of document.querySelectorAll("[data-focus-key]")) {
      if (element.getAttribute("data-focus-key") === view.focusKey) {
        target = element;
        break;
      }
    }
  }
  if (!target && view.focusId) {
    target = document.getElementById(view.focusId);
  }
  if (
    target &&
    typeof target.focus === "function" &&
    !target.disabled &&
    !(target.closest && target.closest("[hidden]"))
  ) {
    try {
      target.focus({ preventScroll: true });
      if (
        view.selectionStart !== null &&
        typeof target.setSelectionRange === "function"
      ) {
        target.setSelectionRange(view.selectionStart, view.selectionEnd);
      }
    } catch {
      // Focus restoration is best effort.
    }
  }
  if (els.fileList) {
    els.fileList.scrollTop = view.fileListScroll;
  }
  const content = document.querySelector(".work-content");
  if (content) {
    content.scrollTop = view.contentScroll;
  }
  const scrolling = document.scrollingElement;
  if (scrolling) {
    scrolling.scrollTop = view.windowScroll;
  }
}

function withPreservedView(callback) {
  const view = captureViewState();
  try {
    return callback();
  } finally {
    restoreViewState(view);
  }
}

function setupDynamicDom() {
  const app = els.app;
  const topbar = app.querySelector(".topbar");
  const settingsSaveBanner = createElement("div", "banner");
  settingsSaveBanner.id = "settings-save-banner";
  settingsSaveBanner.dataset.testid = "settings-save-banner";
  settingsSaveBanner.setAttribute("role", "alert");
  settingsSaveBanner.hidden = true;
  const saveIcon = svgIconText("!");
  const saveText = createElement("span", "", "");
  saveText.setAttribute("data-i18n", "settings.unsaved");
  const saveRetry = createElement("button", "button small");
  saveRetry.type = "button";
  saveRetry.dataset.testid = "settings-retry-global";
  saveRetry.addEventListener("click", () => {
    flushSettingsSave();
  });
  settingsSaveBanner.append(saveIcon, saveText, saveRetry);
  if (topbar && topbar.nextSibling) {
    app.insertBefore(settingsSaveBanner, topbar.nextSibling);
  } else {
    app.append(settingsSaveBanner);
  }
  els.settingsSaveBanner = settingsSaveBanner;
  els.settingsSaveBannerText = saveText;
  els.settingsSaveBannerRetry = saveRetry;

  const workContent = els.workPage.querySelector(".work-content");
  const rejectionNotice = createElement("div", "banner");
  rejectionNotice.id = "rejection-notice";
  rejectionNotice.dataset.testid = "rejection-notice";
  rejectionNotice.setAttribute("role", "status");
  rejectionNotice.hidden = true;
  els.workPage.insertBefore(rejectionNotice, workContent);
  els.rejectionNotice = rejectionNotice;

  const openFailures = createElement("div", "banner");
  openFailures.id = "open-result-errors";
  openFailures.dataset.testid = "open-result-errors";
  openFailures.setAttribute("role", "alert");
  openFailures.hidden = true;
  els.workPage.insertBefore(openFailures, workContent);
  els.openResultErrors = openFailures;
}

function cacheDom() {
  els.app = document.getElementById("app");
  els.homePage = document.getElementById("home-page");
  els.workPage = document.getElementById("work-page");
  els.navHome = document.getElementById("nav-home");
  els.openSettings = document.getElementById("open-settings");
  els.addFiles = document.getElementById("add-files");
  els.clearFiles = document.getElementById("clear-files");
  els.receivedCount = document.getElementById("received-count");
  els.pdfActions = document.getElementById("pdf-actions");
  els.batchBanner = document.getElementById("batch-banner");
  els.workContent = document.querySelector(".work-content");
  els.emptyDropzone = document.getElementById("empty-dropzone");
  els.fileList = document.getElementById("file-list");
  els.emptyFormats = document.getElementById("empty-formats");
  els.emptyLimits = document.getElementById("empty-limits");
  els.workTitle = document.getElementById("work-title");
  els.allowedInput = document.getElementById("allowed-input");
  els.parametersTitle = document.getElementById("parameters-title");
  els.parametersBody = document.getElementById("parameters-body");
  els.exportTitle = document.getElementById("export-title");
  els.exportModeSource = document.getElementById("export-mode-source");
  els.exportModeCustom = document.getElementById("export-mode-custom");
  els.exportModeSourceLabel = document.getElementById("export-mode-source-label");
  els.exportModeCustomLabel = document.getElementById("export-mode-custom-label");
  els.exportDirectoryPath = document.getElementById("export-directory-path");
  els.exportChooseDirectory = document.getElementById("export-choose-directory");
  els.exportDirectoryError = document.getElementById("export-directory-error");
  els.namingTitle = document.getElementById("naming-title");
  els.namingPrefixLabel = document.getElementById("naming-prefix-label");
  els.namingPrefix = document.getElementById("naming-prefix");
  els.namingSuffixLabel = document.getElementById("naming-suffix-label");
  els.namingSuffix = document.getElementById("naming-suffix");
  els.previewTitle = document.getElementById("preview-title");
  els.previewBody = document.getElementById("preview-body");
  els.dropOverlay = document.getElementById("drop-overlay");
  els.taskCounts = document.getElementById("task-counts");
  els.taskSummary = document.getElementById("task-summary");
  els.newBatchButton = document.getElementById("new-batch-button");
  els.continueEditButton = document.getElementById("continue-edit-button");
  els.startButton = document.getElementById("start-button");
  els.openOutput = document.getElementById("open-output");
  els.workFooter = document.getElementById("work-footer");
  els.modalLayer = document.getElementById("modal-layer");
  els.settingsDialog = document.getElementById("settings-dialog");
  els.settingsTitle = document.getElementById("settings-title");
  els.settingsSaveError = document.getElementById("settings-save-error");
  els.settingsLanguage = document.getElementById("settings-language");
  els.settingsExportTitle = document.getElementById("settings-export-title");
  els.settingsExportSource = document.getElementById("settings-export-source");
  els.settingsExportCustom = document.getElementById("settings-export-custom");
  els.settingsExportSourceLabel = document.getElementById("settings-export-source-label");
  els.settingsExportCustomLabel = document.getElementById("settings-export-custom-label");
  els.settingsDirectoryPath = document.getElementById("settings-directory-path");
  els.settingsChooseDirectory = document.getElementById("settings-choose-directory");
  els.settingsDirectoryError = document.getElementById("settings-directory-error");
  els.settingsNamingTitle = document.getElementById("settings-naming-title");
  els.settingsPrefixLabel = document.getElementById("settings-prefix-label");
  els.settingsPrefix = document.getElementById("settings-prefix");
  els.settingsSuffixLabel = document.getElementById("settings-suffix-label");
  els.settingsSuffix = document.getElementById("settings-suffix");
  els.settingsReset = document.getElementById("settings-reset");
  els.settingsRetrySave = document.getElementById("settings-retry-save");
  els.settingsClose = document.getElementById("settings-close");
  els.confirmDialog = document.getElementById("confirm-dialog");
  els.confirmTitle = document.getElementById("confirm-title");
  els.confirmMessage = document.getElementById("confirm-message");
  els.confirmActions = document.getElementById("confirm-actions");
  els.toastRegion = document.getElementById("toast-region");
  els.liveRegion = document.getElementById("live-region");
  if (els.batchBanner) {
    els.batchBanner.tabIndex = -1;
  }
  if (els.settingsSaveError) {
    els.settingsSaveError.setAttribute("data-i18n", "settings.unsaved");
  }
  if (els.exportDirectoryError) {
    els.exportDirectoryError.setAttribute("data-i18n", "settings.missingDir");
  }
  if (els.settingsDirectoryError) {
    els.settingsDirectoryError.setAttribute("data-i18n", "settings.missingDir");
  }
}

function bindStaticEvents() {
  if (els.navHome) {
    els.navHome.addEventListener("click", requestGoHome);
  }
  if (els.openSettings) {
    els.openSettings.addEventListener("click", openSettingsDialog);
  }
  if (els.homePage) {
    els.homePage.addEventListener("click", (event) => {
      const card = event.target.closest(".home-card");
      if (!card || !state.booted) {
        return;
      }
      enterSection(card.dataset.section);
    });
  }
  if (els.addFiles) {
    els.addFiles.addEventListener("click", handlePickFiles);
  }
  if (els.emptyDropzone) {
    els.emptyDropzone.addEventListener("click", handlePickFiles);
  }
  if (els.clearFiles) {
    els.clearFiles.addEventListener("click", handleClearFiles);
  }
  if (els.pdfActions) {
    els.pdfActions.addEventListener("change", (event) => {
      const target = event.target;
      if (target && target.name === "pdf-operation") {
        requestOperationChange(target.value);
      }
    });
  }
  if (els.parametersBody) {
    els.parametersBody.addEventListener("change", (event) => {
      if (event.target && event.target.id === "target-select") {
        handleTargetChange(event.target.value);
      }
    });
  }
  const exportRadios = [
    els.exportModeSource,
    els.exportModeCustom,
    els.settingsExportSource,
    els.settingsExportCustom,
  ].filter(Boolean);
  for (const radio of exportRadios) {
    radio.addEventListener("change", handleExportModeChange);
  }
  if (els.exportChooseDirectory) {
    els.exportChooseDirectory.addEventListener("click", handleChooseExportDirectory);
  }
  if (els.settingsChooseDirectory) {
    els.settingsChooseDirectory.addEventListener("click", handleChooseExportDirectory);
  }
  const namingInputs = [
    els.namingPrefix,
    els.namingSuffix,
    els.settingsPrefix,
    els.settingsSuffix,
  ].filter(Boolean);
  for (const input of namingInputs) {
    input.addEventListener("input", handleNamingInput);
  }
  if (els.settingsLanguage) {
    els.settingsLanguage.addEventListener("change", handleLanguageSelect);
  }
  if (els.settingsReset) {
    els.settingsReset.addEventListener("click", handleSettingsReset);
  }
  if (els.settingsRetrySave) {
    els.settingsRetrySave.addEventListener("click", () => {
      flushSettingsSave();
    });
  }
  if (els.settingsClose) {
    els.settingsClose.addEventListener("click", closeSettingsDialog);
  }
  if (els.startButton) {
    els.startButton.addEventListener("click", handleStart);
  }
  if (els.openOutput) {
    els.openOutput.addEventListener("click", () => openResults(null));
  }
  if (els.newBatchButton) {
    els.newBatchButton.addEventListener("click", handleNewBatch);
  }
  if (els.continueEditButton) {
    els.continueEditButton.addEventListener("click", handleContinueEdit);
  }
  if (els.fileList) {
    els.fileList.addEventListener("click", handleFileListClick);
    els.fileList.addEventListener("input", handleFileListInput);
  }
  document.addEventListener("keydown", handleDocumentKeydown);
}

function bindLanguageListener() {
  if (languageChangeBound) {
    return;
  }
  languageChangeBound = true;
  onLanguageChange(() => {
    withPreservedView(() => {
      renderTopbar();
      renderHomeExtensions();
      if (state.page === "work") {
        renderWorkHeader();
        renderParametersLabelsOnly();
        renderPdfActions();
        renderExportControls();
        renderNamingInputs();
        renderRejectionNotice();
        renderFileList();
        renderPreviewPanel();
        renderFooter();
        renderBatchBanner();
        renderOpenFailures();
        applyFormErrors(false);
      }
      renderSettingsControls();
      renderConfirmDialog();
      renderSettingsSaveState();
      renderToasts();
      renderDropOverlay();
    });
  });
}

function renderTopbar() {
  const brand = document.getElementById("app-brand");
  if (brand) {
    brand.textContent = "format-forge";
  }
  if (els.navHome) {
    els.navHome.hidden = state.page !== "work";
    setI18nText(els.navHome, ["nav.home", "home.back", "action.home"]);
    els.navHome.disabled = state.running || state.starting || state.finishRequested;
  }
  if (els.openSettings) {
    els.openSettings.disabled = !state.booted;
  }
}

function renderHomeExtensions() {
  for (const node of document.querySelectorAll("[data-extensions]")) {
    const section = node.getAttribute("data-extensions");
    const extensions = getAcceptedExtensions(section);
    node.textContent = formatExtensions(extensions);
  }
}

function setPageVisibility() {
  if (els.homePage) {
    els.homePage.hidden = state.page !== "home";
  }
  if (els.workPage) {
    els.workPage.hidden = state.page !== "work";
  }
  if (els.navHome) {
    els.navHome.hidden = state.page !== "work";
  }
  if (state.page !== "work") {
    if (els.batchBanner) {
      els.batchBanner.hidden = true;
    }
    if (els.rejectionNotice) {
      els.rejectionNotice.hidden = true;
    }
    if (els.openResultErrors) {
      els.openResultErrors.hidden = true;
    }
  }
  renderDropOverlay();
}

function showHomePage() {
  state.page = "home";
  state.section = null;
  state.operation = null;
  state.target = null;
  state.params = {};
  state.sources = [];
  state.overrides = {};
  state.expandedPaths.clear();
  state.rejections = [];
  state.openFailures = [];
  state.plan = null;
  state.planBlockingErrors = [];
  state.localErrors = [];
  state.exportBlocking = false;
  state.localValid = false;
  state.batchError = null;
  state.batchId = null;
  state.running = false;
  state.completed = false;
  state.finishRequested = false;
  state.starting = false;
  state.snapshot = null;
  state.cancelRequested.clear();
  state.collectionEpoch += 1;
  clearPlanTimer();
  stopPolling();
  setPageVisibility();
  renderTopbar();
  renderRejectionNotice();
  renderOpenFailures();
}

function enterSection(section) {
  if (!state.booted || !["image", "audio", "video", "pdf"].includes(section)) {
    return;
  }
  if (!getSectionCapability(section)) {
    return;
  }
  state.page = "work";
  state.section = section;
  state.sources = [];
  state.overrides = {};
  state.expandedPaths.clear();
  state.rejections = [];
  state.openFailures = [];
  state.plan = null;
  state.planBlockingErrors = [];
  state.batchError = null;
  state.batchId = null;
  state.running = false;
  state.completed = false;
  state.finishRequested = false;
  state.starting = false;
  state.snapshot = null;
  state.cancelRequested.clear();
  state.collectionEpoch += 1;
  if (section === "pdf") {
    state.target = "pdf";
    const storedOperation = state.settings.targets.pdf;
    state.operation = isOperationAllowed("pdf", storedOperation)
      ? storedOperation
      : getDefaultOperation("pdf");
    if (!state.operation) {
      state.operation = "merge";
    }
    state.params = defaultParameters("pdf", "pdf", state.operation);
  } else {
    state.operation = null;
    const storedTarget = state.settings.targets[section];
    state.target = isTargetAllowed(section, storedTarget)
      ? storedTarget
      : getDefaultTarget(section);
    state.params = defaultParameters(section, state.target, null);
  }
  setPageVisibility();
  renderWorkFull();
  invalidatePlanAndValidate({ delay: 0, focus: false });
}

function renderWorkFull() {
  renderTopbar();
  renderWorkHeader();
  renderPdfActions();
  renderParameters();
  renderExportControls();
  renderNamingInputs();
  renderRejectionNotice();
  renderOpenFailures();
  renderFileList();
  renderPreviewPanel();
  renderFooter();
  renderBatchBanner();
  applyFormErrors(false);
  renderDropOverlay();
}

function isSettingsLocked() {
  return state.running || state.starting || state.finishRequested;
}

function isEditingLocked() {
  return state.running || state.completed || state.starting || state.finishRequested;
}

function currentTaskTotalFallback() {
  if (state.section === "pdf" && state.operation === "merge") {
    return state.sources.length > 0 ? 1 : 0;
  }
  return state.sources.length;
}

function renderWorkHeader() {
  if (state.page !== "work" || !els.workPage) {
    return;
  }
  if (els.workTitle) {
    const key = `home.${state.section}`;
    els.workTitle.setAttribute("data-i18n", key);
    els.workTitle.removeAttribute("data-i18n-params");
    els.workTitle.textContent = t(key);
  }
  const extensions = getAcceptedExtensions(state.section);
  const formats = formatExtensions(extensions);
  if (els.allowedInput) {
    const text =
      translateAny(["file.allowed", "file.accepts", "file.acceptedFormats"], { formats }) ??
      formats;
    els.allowedInput.textContent = text;
  }
  if (els.receivedCount) {
    const count = state.sources.length;
    const text =
      translateAny(
        ["file.receivedCount", "file.count", "batch.fileCount", "file.received"],
        { count },
      ) ?? String(count);
    els.receivedCount.textContent = text;
  }
  const locked = isEditingLocked();
  if (els.addFiles) {
    els.addFiles.disabled = locked || state.picking;
  }
  if (els.clearFiles) {
    els.clearFiles.disabled = locked || state.sources.length === 0;
  }
  if (els.emptyDropzone) {
    els.emptyDropzone.hidden = state.sources.length > 0;
    els.emptyDropzone.disabled = locked || state.picking;
  }
  if (els.emptyFormats) {
    const text =
      translateAny(["file.emptyFormats", "file.formats"], { formats }) ?? formats;
    els.emptyFormats.textContent = text;
    els.emptyFormats.hidden = !text;
  }
  if (els.emptyLimits) {
    let limitText = null;
    if (state.section === "image" || state.section === "pdf") {
      limitText = translateAny(limitKeysFor(state.section, state.operation));
    } else {
      limitText = translateAny(["limits.none", "limits.unbounded"]);
    }
    els.emptyLimits.textContent = limitText ?? "";
    els.emptyLimits.hidden = !limitText;
  }
}

function renderPdfActions() {
  if (!els.pdfActions) {
    return;
  }
  if (state.page !== "work" || state.section !== "pdf") {
    els.pdfActions.hidden = true;
    els.pdfActions.replaceChildren();
    return;
  }
  els.pdfActions.hidden = false;
  els.pdfActions.replaceChildren();
  const capability = getSectionCapability("pdf");
  const operations =
    capability && capability.operations && capability.operations.length > 0
      ? capability.operations
      : [];
  const locked = isEditingLocked();
  for (const operation of operations) {
    const label = createElement("label", "radio-option");
    const input = createElement("input");
    input.type = "radio";
    input.name = "pdf-operation";
    input.value = operation;
    input.checked = operation === state.operation;
    input.disabled = locked;
    input.dataset.testid = `pdf-operation-${operation}`;
    input.dataset.focusKey = `pdf-operation-${operation}`;
    const text = createElement("span");
    const key = `pdf.action.${operation}`;
    text.setAttribute("data-i18n", key);
    text.textContent = t(key);
    label.append(input, text);
    els.pdfActions.append(label);
  }
}

function renderParametersLabelsOnly() {
  if (els.parametersTitle) {
    setI18nText(els.parametersTitle, ["parameters.title", "params.title"]);
  }
  const targetLabel = document.getElementById("target-label");
  if (targetLabel) {
    setI18nText(targetLabel, ["target.label", "file.target"]);
  }
}

function appendNote(parent, keys, params, className = "field-help") {
  const key = findExistingKey(keys);
  if (!key) {
    return null;
  }
  const node = createElement("p", className);
  setI18nText(node, [key], params);
  parent.append(node);
  return node;
}

function renderParameters() {
  if (!els.parametersBody) {
    return;
  }
  if (els.parametersTitle) {
    setI18nText(els.parametersTitle, ["parameters.title", "params.title"]);
  }
  els.parametersBody.replaceChildren();
  if (state.page !== "work" || !state.section) {
    return;
  }
  if (state.section !== "pdf") {
    const capability = getSectionCapability(state.section);
    const targets = capability ? capability.targets : [];
    const wrapper = createElement("div", "field");
    const label = createElement("label", "field-label");
    label.id = "target-label";
    label.htmlFor = "target-select";
    setI18nText(label, ["target.label", "file.target"]);
    const select = createElement("select");
    select.id = "target-select";
    select.dataset.testid = "target-select";
    select.dataset.focusKey = "target-select";
    for (const target of targets) {
      const option = createElement("option");
      option.value = target;
      option.textContent = `.${target}`;
      option.dataset.testid = `target-${target}`;
      if (target === state.target) {
        option.selected = true;
      }
      select.append(option);
    }
    select.value = state.target ?? "";
    select.disabled = state.sources.length === 0 || isEditingLocked();
    select.addEventListener("change", (event) => {
      handleTargetChange(event.target.value);
    });
    wrapper.append(label, select);
    els.parametersBody.append(wrapper);
  }
  const controls = createElement("div", "parameter-controls");
  controls.id = "param-controls";
  els.parametersBody.append(controls);
  renderParameterControls(
    controls,
    state.section,
    state.section === "pdf" ? "pdf" : state.target,
    state.operation,
    state.params,
    {
      onChange: (change) => {
        state.params = { ...state.params, ...(change.values ?? {}) };
        state.params[change.name] = change.value;
        onSharedParamsChanged();
      },
    },
  );
  if (isEditingLocked()) {
    for (const control of controls.querySelectorAll("input, select, button")) {
      control.disabled = true;
    }
  }
  if (state.section === "image") {
    appendNote(els.parametersBody, [
      "image.stillNote",
      "image.singleFrameNote",
      "image.note",
      "image.hint",
    ]);
    appendNote(els.parametersBody, [
      "image.resizeNote",
      "image.resizeHint",
      "image.resize.help",
    ]);
    appendNote(els.parametersBody, limitKeysFor("image", null));
  } else if (state.section === "audio") {
    appendNote(els.parametersBody, [
      "audio.bitrateNote",
      "audio.bitrate.hint",
      "audio.note",
      "audio.hint",
    ]);
    appendNote(els.parametersBody, [
      "audio.outputNote",
      "media.outputNote",
      "audio.outputFormat",
    ]);
    appendNote(els.parametersBody, [
      "media.tempNote",
      "audio.tempNote",
      "engine.tempNote",
    ]);
    appendNote(els.parametersBody, [
      "progress.mediaTimeNote",
      "progress.mediaTime",
      "media.timeNote",
    ]);
  } else if (state.section === "video") {
    appendNote(els.parametersBody, [
      "video.note",
      "video.hint",
      "video.muteNote",
    ]);
    appendNote(els.parametersBody, [
      "video.outputNote",
      "media.outputNote",
      "video.outputFormat",
    ]);
    appendNote(els.parametersBody, [
      "media.tempNote",
      "video.tempNote",
      "engine.tempNote",
    ]);
    appendNote(els.parametersBody, [
      "progress.mediaTimeNote",
      "progress.mediaTime",
      "media.timeNote",
    ]);
  } else if (state.section === "pdf") {
    appendNote(els.parametersBody, limitKeysFor("pdf", state.operation));
    appendNote(
      els.parametersBody,
      ["pdf.lossWarning", "pdf.discardWarning", "pdf.warning"],
      null,
      "field-help warning",
    );
    if (state.operation === "merge") {
      appendNote(els.parametersBody, ["pdf.merge.note", "pdf.merge.hint"]);
    } else if (state.operation === "split") {
      appendNote(els.parametersBody, ["pdf.split.note", "pdf.split.hint"]);
    } else if (state.operation === "rotate") {
      appendNote(els.parametersBody, ["pdf.rotate.note", "pdf.rotate.hint"]);
    } else if (state.operation === "extract") {
      appendNote(els.parametersBody, [
        "pdf.extract.note",
        "pdf.extract.orderNote",
        "pdf.extract.hint",
      ]);
    } else if (state.operation === "compress") {
      appendNote(els.parametersBody, [
        "pdf.compress.note",
        "pdf.compress.hint",
      ]);
    }
  }
}

function handleTargetChange(requested) {
  if (isEditingLocked()) {
    renderParameters();
    return;
  }
  const nextTarget = String(requested ?? "").toLowerCase();
  if (!nextTarget || nextTarget === state.target) {
    renderParameters();
    return;
  }
  if (!isTargetAllowed(state.section, nextTarget)) {
    renderParameters();
    return;
  }
  const changed = applyTargetChange(
    {
      section: state.section,
      target: state.target,
      operation: state.operation,
      params: state.params,
      overrides: state.overrides,
    },
    nextTarget,
  );
  state.target = changed.target;
  state.params = changed.params;
  state.settings.targets[state.section] = state.target;
  state.batchError = null;
  markSettingsDirty(true);
  renderParameters();
  const select = document.getElementById("target-select");
  if (select && typeof select.focus === "function") {
    select.focus({ preventScroll: true });
  }
  renderFileList();
  invalidatePlanAndValidate({ delay: 20, focus: false });
}

function requestOperationChange(requested) {
  if (isEditingLocked()) {
    renderPdfActions();
    return;
  }
  const nextOperation = String(requested ?? "").toLowerCase();
  if (!isOperationAllowed("pdf", nextOperation) || nextOperation === state.operation) {
    renderPdfActions();
    return;
  }
  const proceed = async () => {
    if (Object.keys(state.overrides).length > 0) {
      const accepted = await showConfirm({
        titleKeys: ["dialog.discardRename.title", "dialog.discardRenameTitle"],
        messageKeys: ["dialog.discardRename.message", "dialog.discardRenameMessage"],
        params: { operation: t(`pdf.action.${nextOperation}`) },
        cancelKeys: ["dialog.cancel", "batch.cancel"],
        confirmKeys: ["dialog.discard", "dialog.confirm", "dialog.ok"],
      });
      if (!accepted) {
        renderPdfActions();
        const selected = document.querySelector(
          `[data-testid="pdf-operation-${state.operation}"]`,
        );
        if (selected && typeof selected.focus === "function") {
          selected.focus({ preventScroll: true });
        }
        return;
      }
    }
    state.operation = nextOperation;
    state.params = defaultParameters("pdf", "pdf", nextOperation);
    state.overrides = {};
    state.batchError = null;
    state.collectionEpoch += 1;
    state.settings.targets.pdf = nextOperation;
    markSettingsDirty(true);
    renderPdfActions();
    const selected = document.querySelector(
      `[data-testid="pdf-operation-${nextOperation}"]`,
    );
    if (selected && typeof selected.focus === "function") {
      selected.focus({ preventScroll: true });
    }
    renderParameters();
    renderFileList();
    invalidatePlanAndValidate({ delay: 20, focus: false });
  };
  proceed();
}

function renderExportControls() {
  if (!els.workPage) {
    return;
  }
  const workLocked = isEditingLocked() || state.picking;
  const settingsLocked = isSettingsLocked() || state.picking;
  const mode = state.settings.export.mode;
  const directory = state.settings.export.directory;
  const custom = mode === "custom";
  const missing = custom && (state.missingDirectory || !directory);

  if (els.exportTitle) {
    setI18nText(els.exportTitle, ["export.title", "export.location"]);
  }
  if (els.exportModeSourceLabel) {
    setI18nText(els.exportModeSourceLabel, [
      "export.source",
      "export.sourceMode",
      "export.withSource",
    ]);
  }
  if (els.exportModeCustomLabel) {
    setI18nText(els.exportModeCustomLabel, [
      "export.custom",
      "export.customFolder",
      "export.specifiedFolder",
    ]);
  }
  if (els.exportModeSource) {
    els.exportModeSource.checked = !custom;
    els.exportModeSource.disabled = workLocked;
  }
  if (els.exportModeCustom) {
    els.exportModeCustom.checked = custom;
    els.exportModeCustom.disabled = workLocked;
  }
  if (els.exportChooseDirectory) {
    setI18nText(els.exportChooseDirectory, [
      "export.choose",
      "export.chooseDirectory",
      "export.selectFolder",
    ]);
    els.exportChooseDirectory.disabled = workLocked || !custom;
  }
  if (els.exportDirectoryPath) {
    if (custom) {
      els.exportDirectoryPath.textContent = directory ?? "";
      els.exportDirectoryPath.title = directory ?? "";
    } else {
      const sourceText =
        translateAny(["export.sourcePathHint", "export.sourceDirectoryHint", "export.source"]) ??
        "";
      els.exportDirectoryPath.textContent = sourceText;
      els.exportDirectoryPath.removeAttribute("title");
    }
  }
  if (els.exportDirectoryError) {
    els.exportDirectoryError.hidden = !missing;
  }

  if (els.settingsExportTitle) {
    setI18nText(els.settingsExportTitle, ["export.title", "export.location"]);
  }
  if (els.settingsExportSourceLabel) {
    setI18nText(els.settingsExportSourceLabel, [
      "export.source",
      "export.sourceMode",
      "export.withSource",
    ]);
  }
  if (els.settingsExportCustomLabel) {
    setI18nText(els.settingsExportCustomLabel, [
      "export.custom",
      "export.customFolder",
      "export.specifiedFolder",
    ]);
  }
  if (els.settingsExportSource) {
    els.settingsExportSource.checked = !custom;
    els.settingsExportSource.disabled = settingsLocked;
  }
  if (els.settingsExportCustom) {
    els.settingsExportCustom.checked = custom;
    els.settingsExportCustom.disabled = settingsLocked;
  }
  if (els.settingsChooseDirectory) {
    setI18nText(els.settingsChooseDirectory, [
      "export.choose",
      "export.chooseDirectory",
      "export.selectFolder",
    ]);
    els.settingsChooseDirectory.disabled = settingsLocked || !custom;
  }
  if (els.settingsDirectoryPath) {
    if (custom) {
      els.settingsDirectoryPath.textContent = directory ?? "";
      els.settingsDirectoryPath.title = directory ?? "";
    } else {
      const sourceText =
        translateAny(["export.sourcePathHint", "export.sourceDirectoryHint", "export.source"]) ??
        "";
      els.settingsDirectoryPath.textContent = sourceText;
      els.settingsDirectoryPath.removeAttribute("title");
    }
  }
  if (els.settingsDirectoryError) {
    els.settingsDirectoryError.hidden = !missing;
  }
}

function syncInputValue(input, value) {
  if (input && input.value !== value) {
    input.value = value;
  }
}

function renderNamingInputs() {
  if (els.namingTitle) {
    setI18nText(els.namingTitle, ["naming.title", "batchNaming.title"]);
  }
  if (els.namingPrefixLabel) {
    setI18nText(els.namingPrefixLabel, ["naming.prefix", "batchNaming.prefix"]);
  }
  if (els.namingSuffixLabel) {
    setI18nText(els.namingSuffixLabel, ["naming.suffix", "batchNaming.suffix"]);
  }
  if (els.settingsNamingTitle) {
    setI18nText(els.settingsNamingTitle, ["naming.title", "batchNaming.title"]);
  }
  if (els.settingsPrefixLabel) {
    setI18nText(els.settingsPrefixLabel, ["naming.prefix", "batchNaming.prefix"]);
  }
  if (els.settingsSuffixLabel) {
    setI18nText(els.settingsSuffixLabel, ["naming.suffix", "batchNaming.suffix"]);
  }
  const prefix = state.settings.naming.prefix;
  const suffix = state.settings.naming.suffix;
  syncInputValue(els.namingPrefix, prefix);
  syncInputValue(els.namingSuffix, suffix);
  syncInputValue(els.settingsPrefix, prefix);
  syncInputValue(els.settingsSuffix, suffix);
  const workLocked = isEditingLocked();
  const settingsLocked = isSettingsLocked();
  if (els.namingPrefix) {
    els.namingPrefix.disabled = workLocked;
  }
  if (els.namingSuffix) {
    els.namingSuffix.disabled = workLocked;
  }
  if (els.settingsPrefix) {
    els.settingsPrefix.disabled = settingsLocked;
  }
  if (els.settingsSuffix) {
    els.settingsSuffix.disabled = settingsLocked;
  }
}

function renderSettingsControls() {
  if (!els.settingsDialog) {
    return;
  }
  if (els.settingsLanguage) {
    const previous = state.settings.language;
    els.settingsLanguage.replaceChildren();
    for (const code of LANGUAGES) {
      const option = createElement("option");
      option.value = code;
      const label =
        translateAny(
          [
            `language.${code}`,
            `settings.language.${code}`,
            `settings.languageOption.${code}`,
          ],
        ) ?? code;
      option.textContent = label;
      els.settingsLanguage.append(option);
    }
    els.settingsLanguage.value = previous;
    els.settingsLanguage.disabled = false;
    els.settingsLanguage.dataset.focusKey = "settings-language";
  }
  renderExportControls();
  renderNamingInputs();
  if (els.settingsReset) {
    setI18nText(els.settingsReset, ["settings.resetDefaults", "settings.reset", "settings.restoreDefaults"]);
    els.settingsReset.disabled = isSettingsLocked();
  }
  if (els.settingsClose) {
    setI18nText(els.settingsClose, ["settings.close", "dialog.close"]);
  }
  if (els.settingsRetrySave) {
    setI18nText(els.settingsRetrySave, ["settings.retrySave", "settings.retry"]);
  }
  renderSettingsSaveState();
}

function renderSettingsSaveState() {
  const failed = Boolean(state.settingsSaveFailed);
  if (els.settingsSaveError) {
    els.settingsSaveError.hidden = !failed;
  }
  if (els.settingsRetrySave) {
    els.settingsRetrySave.hidden = !failed;
  }
  if (els.settingsSaveBanner) {
    els.settingsSaveBanner.hidden = !failed;
  }
  if (els.settingsSaveBannerRetry) {
    setI18nText(els.settingsSaveBannerRetry, ["settings.retrySave", "settings.retry"]);
  }
}

function refreshSettingsNamingErrors(focus = false) {
  if (!els.settingsDialog) {
    return;
  }
  const errors = validateNamingRules(
    state.settings.naming.prefix,
    state.settings.naming.suffix,
    {
      prefix: "settings-prefix",
      suffix: "settings-suffix",
    },
  ).errors;
  showFormErrors(errors, {
    root: els.settingsDialog,
    formatError: formatValidationError,
    focus,
  });
}

function handleNamingInput(event) {
  const target = event.target;
  if (!target) {
    return;
  }
  const isSuffix = target.id === "naming-suffix" || target.id === "settings-suffix";
  const value = target.value;
  if (isSuffix) {
    state.settings.naming.suffix = value;
  } else {
    state.settings.naming.prefix = value;
  }
  const prefix = state.settings.naming.prefix;
  const suffix = state.settings.naming.suffix;
  for (const input of [els.namingPrefix, els.settingsPrefix]) {
    if (input && input !== target) {
      syncInputValue(input, prefix);
    }
  }
  for (const input of [els.namingSuffix, els.settingsSuffix]) {
    if (input && input !== target) {
      syncInputValue(input, suffix);
    }
  }
  markSettingsDirty(false);
  refreshSettingsNamingErrors(false);
  if (state.page === "work") {
    state.batchError = null;
    invalidatePlanAndValidate({ delay: 180, focus: false });
  }
}

function handleLanguageSelect(event) {
  const next = event.target.value;
  if (!isSupportedLanguage(next) || next === state.settings.language) {
    return;
  }
  state.settings.language = next;
  setLanguage(next);
  markSettingsDirty(true);
}

function calculateMissingDirectory(bootstrapResponse, settings) {
  const response = bootstrapResponse && typeof bootstrapResponse === "object" ? bootstrapResponse : {};
  const explicit =
    response.missingDirectory ??
    response.missingDir ??
    response.exportMissing ??
    response.exportUnavailable ??
    settings?.export?.missing ??
    settings?.export?.available === false;
  if (explicit !== undefined && explicit !== null) {
    return Boolean(explicit);
  }
  return settings.export.mode === "custom" && !settings.export.directory;
}

function markSettingsDirty(immediate) {
  state.settingsVersion += 1;
  state.settingsDirty = true;
  if (state.settingsSaveTimer !== null) {
    window.clearTimeout(state.settingsSaveTimer);
    state.settingsSaveTimer = null;
  }
  if (immediate) {
    flushSettingsSave();
    return;
  }
  state.settingsSaveTimer = window.setTimeout(() => {
    state.settingsSaveTimer = null;
    flushSettingsSave();
  }, 300);
}

async function flushSettingsSave() {
  if (state.settingsSaveTimer !== null) {
    window.clearTimeout(state.settingsSaveTimer);
    state.settingsSaveTimer = null;
  }
  if (state.settingsSavePromise) {
    state.settingsSaveAgain = true;
    return state.settingsSavePromise;
  }
  if (!state.settingsDirty) {
    return;
  }
  const runner = (async () => {
    do {
      state.settingsSaveAgain = false;
      const version = state.settingsVersion;
      const payload = settingsSnapshot();
      state.settingsDirty = false;
      let ok = false;
      try {
        const response = await invoke("save_settings", { settings: payload });
        if (response === false) {
          ok = false;
        } else if (
          response &&
          typeof response === "object" &&
          (response.ok === false || response.saved === false || response.code)
        ) {
          ok = false;
        }	else if (typeof response === "string" && response.length > 0) {
          ok = false;
        } else {
          ok = true;
        }
      } catch {
        ok = false;
      }
      const changed = state.settingsVersion !== version;
      if (ok) {
        state.settingsSaveFailed = false;
        state.settingsDirty = changed;
      } else {
        state.settingsSaveFailed = true;
        state.settingsDirty = true;
      }
      renderSettingsSaveState();
      if (state.settingsSaveAgain) {
        continue;
      }
      if (ok && changed) {
        continue;
      }
      break;
    } while (state.settingsDirty || state.settingsSaveAgain);
  })();
  state.settingsSavePromise = runner;
  try {
    await runner;
  } finally {
    state.settingsSavePromise = null;
  }
}

function normalizePickPaths(raw) {
  if (raw === undefined || raw === null || raw === false) {
    return [];
  }
  if (typeof raw === "string") {
    return [raw];
  }
  if (Array.isArray(raw)) {
    const result = [];
    for (const entry of raw) {
      if (typeof entry === "string" && entry) {
        result.push(entry);
      } else if (entry && typeof entry === "object") {
        const path = entry.path ?? entry.file;
        if (typeof path === "string" && path) {
          result.push(path);
        }
      }
    }
    return result;
  }
  if (typeof raw === "object") {
    if (raw.canceled || raw.cancelled) {
      return [];
    }
    const list = raw.paths ?? raw.files ?? raw.selected;
    if (Array.isArray(list)) {
      return normalizePickPaths(list);
    }
    const direct = raw.path ?? raw.file;
    if (typeof direct === "string" && direct) {
      return [direct];
    }
  }
  return [];
}

function normalizePickedDirectory(raw) {
  if (raw === undefined || raw === null || raw === false) {
    return null;
  }
  if (typeof raw === "string") {
    return raw || null;
  }
  if (typeof raw === "object") {
    if (raw.canceled || raw.cancelled) {
      return null;
    }
    const path = raw.path ?? raw.directory ?? raw.folder;
    if (typeof path === "string" && path) {
      return path;
    }
  }
  return null;
}

async function handlePickFiles() {
  if (!state.booted || state.page !== "work" || isEditingLocked() || state.picking) {
    return;
  }
  state.picking = true;
  renderWorkHeader();
  renderExportControls();
  renderFooter();
  try {
    const response = await invoke("pick_files", {
      section: state.section,
      operation: state.section === "pdf" ? state.operation : null,
    });
    const paths = normalizePickPaths(response);
    if (paths.length > 0) {
      await addPaths(paths);
    }
  } catch (error) {
    notifyErrorCode(extractErrorCode(error));
  } finally {
    state.picking = false;
    renderWorkHeader();
    renderExportControls();
    renderFooter();
  }
}

async function pickDirectoryNative() {
  try {
    const response = await invoke("pick_directory", {});
    return normalizePickedDirectory(response);
  } catch (error) {
    notifyErrorCode(extractErrorCode(error));
    return null;
  }
}

async function handleExportModeChange(event) {
  if (!event || !event.target || state.picking) {
    return;
  }
  const requestedMode = event.target.value === "custom" ? "custom" : "source";
  const locked = event.target.id.startsWith("settings-")
    ? isSettingsLocked()
    : isEditingLocked();
  if (locked) {
    renderExportControls();
    return;
  }
  if (requestedMode === "source") {
    state.settings.export.mode = "source";
    state.settings.export.directory = null;
    state.missingDirectory = false;
    markSettingsDirty(true);
    applyExportSettingChange();
    return;
  }
  if (state.settings.export.mode === "custom") {
    renderExportControls();
    return;
  }
  state.picking = true;
  renderExportControls();
  renderFooter();
  const directory = await pickDirectoryNative();
  state.picking = false;
  if (!directory) {
    renderExportControls();
    renderFooter();
    return;
  }
  state.settings.export.mode = "custom";
  state.settings.export.directory = directory;
  state.missingDirectory = false;
  markSettingsDirty(true);
  applyExportSettingChange();
}

async function handleChooseExportDirectory(event) {
  const fromSettings = event?.currentTarget?.id === "settings-choose-directory";
  const locked = fromSettings ? isSettingsLocked() : isEditingLocked();
  if (locked || state.picking || state.settings.export.mode !== "custom") {
    return;
  }
  state.picking = true;
  renderExportControls();
  renderFooter();
  const directory = await pickDirectoryNative();
  state.picking = false;
  if (!directory) {
    renderExportControls();
    renderFooter();
    return;
  }
  state.settings.export.mode = "custom";
  state.settings.export.directory = directory;
  state.missingDirectory = false;
  markSettingsDirty(true);
  applyExportSettingChange();
}

function applyExportSettingChange() {
  renderExportControls();
  if (state.page === "work") {
    state.batchError = null;
    invalidatePlanAndValidate({ delay: 30, focus: false });
  }
  renderFooter();
}

function getPlanItem(id) {
  if (!state.plan || !state.plan.byId) {
    return null;
  }
  return state.plan.byId[id] ?? null;
}

function normalizePlanError(rawError, fallbackCode = null) {
  if (rawError === undefined || rawError === null) {
    return null;
  }
  if (typeof rawError === "string") {
    return {
      code: rawError,
      detail: null,
      field: null,
      blocking: true,
    };
  }
  if (typeof rawError === "object") {
    const code =
      rawError.code ??
      rawError.reason ??
      rawError.reasonCode ??
      rawError.reason_code ??
      fallbackCode ??
      "ARGS";
    const detail = rawError.detail ?? rawError.details ?? rawError.params ?? null;
    const field = rawError.field ?? rawError.fieldId ?? null;
    const blocking =
      rawError.blocking !== undefined
        ? Boolean(rawError.blocking)
        : rawError.fatal !== undefined
          ? Boolean(rawError.fatal)
          : true;
    return { code: String(code), detail, field, blocking };
  }
  return null;
}

function normalizePathValue(value) {
  if (typeof value === "string") {
    return value;
  }
  if (value && typeof value === "object") {
    const path = value.path ?? value.output ?? value.directory ?? value.name;
    if (typeof path === "string") {
      return path;
    }
  }
  return null;
}

function normalizePlan(rawPlan) {
  const raw = rawPlan && typeof rawPlan === "object" ? rawPlan : {};
  const itemsRaw = raw.items ?? raw.rows ?? raw.outputs ?? [];
  const byId = {};
  let firstItem = null;
  for (const entry of asArray(itemsRaw)) {
    if (!entry || typeof entry !== "object") {
      continue;
    }
    const rawId = entry.id ?? entry.sourceId ?? entry.source_id ?? entry.rowId ?? entry.row_id;
    if (rawId === undefined || rawId === null) {
      continue;
    }
    const id = String(rawId);
    const errorValue =
      entry.error ??
      (Array.isArray(entry.errors) ? entry.errors[0] : null) ??
      (entry.reason || entry.reasonCode || entry.reason_code || entry.code
        ? {
            code: entry.reason ?? entry.reasonCode ?? entry.reason_code ?? entry.code,
            detail: entry.detail ?? entry.details ?? null,
            field: entry.field ?? null,
            blocking: entry.blocking ?? false,
          }
        : null);
    let error = normalizePlanError(errorValue, entry.valid === false ? "ARGS" : null);
    if (error) {
      const upper = String(error.code).toUpperCase();
      const duplicate = upper === "DUPLICATE" || upper === "DUPLICATE_ITEM" || upper === "ALREADY_ADDED";
      const blocking =
        entry.blocking !== undefined
          ? Boolean(entry.blocking)
          : duplicate || entry.status === "blocking"
            ? true
            : error.blocking === true && duplicate;
      error = { ...error, blocking };
    }
    const item = {
      id,
      // A plan row's `path` is its SOURCE path, never its output. The old
      // `?? entry.path` fallback promoted the source path into the output
      // slot for rows whose output is null — above all PDF merge rows, whose
      // per-row outputs are always null — so the merged-output preview was
      // pinned to the first source's own path and renaming the merged output
      // never showed up in the preview (round 25 laptop repro with the real
      // CI smoke: waitStartAndPreview timed out on the renamed joined.pdf).
      output: normalizePathValue(entry.output ?? entry.outputPath ?? entry.output_path),
      error,
      blocking: Boolean(error && error.blocking),
      raw: entry,
    };
    byId[id] = item;
    if (!firstItem) {
      firstItem = { ...item, id };
    }
  }
  if (state.section === "pdf" && state.operation === "merge" && !byId[MERGE_TOTAL_ID]) {
    const mergeOutput = normalizePathValue(raw.mergeOutput ?? raw.merge_output);
    if (mergeOutput || firstItem) {
      byId[MERGE_TOTAL_ID] = {
        id: MERGE_TOTAL_ID,
        output: mergeOutput ?? firstItem?.output ?? null,
        error: firstItem?.error ?? normalizePlanError(raw.error ?? raw.errors?.[0] ?? null),
        blocking: false,
        raw: firstItem?.raw ?? null,
      };
    }
  }
  const topErrorsRaw = raw.blockingErrors ?? raw.blocking_errors ?? raw.errors ?? raw.batchErrors ?? [];
  const blockingErrors = [];
  for (const errorRaw of asArray(topErrorsRaw)) {
    const normalized = normalizePlanError(errorRaw, "ARGS");
    if (!normalized) {
      continue;
    }
    normalized.blocking = true;
    blockingErrors.push(normalized);
  }
  return { byId, blockingErrors };
}

function computeLocalValidation() {
  if (state.page !== "work" || !state.section) {
    state.localErrors = [];
    state.exportBlocking = false;
    state.localValid = false;
    return;
  }
  const errors = [];
  const section = state.section;
  const target = section === "pdf" ? "pdf" : state.target;
  const operation = section === "pdf" ? state.operation : null;
  const prefix = state.settings.naming.prefix;
  const suffix = state.settings.naming.suffix;

  state.exportBlocking =
    state.settings.export.mode === "custom" &&
    (state.missingDirectory || !state.settings.export.directory);

  const ruleResult = validateNamingRules(prefix, suffix, {
    prefix: "naming-prefix",
    suffix: "naming-suffix",
  });
  errors.push(...ruleResult.errors);

  const paramResult = validateParameterState(
    section,
    target,
    operation,
    state.params,
  );
  errors.push(...paramResult.errors);

  if (section === "pdf" && operation === "merge" && state.sources.length > 0) {
    const limits = checkPdfBatchLimits({
      operation: "merge",
      sources: state.sources.map((source) => ({
        id: source.id,
        bytes: source.bytes,
      })),
    });
    for (const limitError of limits.errors) {
      if (!limitError.rowId) {
        errors.push(limitError);
      }
    }
  }

  if (state.sources.length > 0 && target) {
    let ids;
    if (section === "pdf" && operation === "merge") {
      if (state.sources.length === 0) {
        ids = [];
      } else {
        ids = [MERGE_TOTAL_ID];
      }
    } else {
      ids = state.sources.map((source) => source.id);
    }
    for (const id of ids) {
      let source = null;
      if (id === MERGE_TOTAL_ID) {
        source = state.sources[0] ?? null;
      } else {
        source = state.sources.find((entry) => entry.id === id) ?? null;
      }
      if (!source) {
        continue;
      }
      const defaultStem = defaultOutputStem(sourceDisplayName(source), {
        section,
        operation,
        target: section === "pdf" ? "pdf" : state.target,
      });
      const overrideExists = hasOwn(state.overrides, id);
      const override = overrideExists ? state.overrides[id] : undefined;
      const fieldId = renameFieldId(id);
      const namingResult = validateNaming({
        section,
        operation,
        target: section === "pdf" ? "pdf" : state.target,
        prefix,
        suffix,
        stem: defaultStem,
        override: overrideExists ? override : undefined,
        split: section === "pdf" && operation === "split",
        fields: {
          prefix: "naming-prefix",
          suffix: "naming-suffix",
          override: fieldId,
          stem: fieldId,
          final: fieldId,
        },
      });
      errors.push(...namingResult.errors);
    }
  }

  const deduped = [];
  const seen = new Set();
  for (const error of errors) {
    if (!error) {
      continue;
    }
    const key = `${error.field ?? ""}|${error.code ?? ""}|${JSON.stringify(error.params ?? {})}`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    deduped.push(error);
  }
  state.localErrors = deduped;
  state.localValid = deduped.length === 0 && !state.exportBlocking;
}

function applyFormErrors(focus) {
  if (state.page !== "work" || !els.workPage) {
    return;
  }
  const combined = [...state.localErrors];
  for (const planError of state.planBlockingErrors) {
    if (planError && planError.field) {
      combined.push(makeDiagnosticFormError(planError));
    }
  }
  showFormErrors(combined, {
    root: els.workPage,
    formatError: formatDiagnosticFormError,
    focus,
  });
  if (focus && els.batchBanner && !els.batchBanner.hidden) {
    const active = document.activeElement;
    if (!active || active.getAttribute("aria-invalid") !== "true") {
      try {
        els.batchBanner.focus({ preventScroll: true });
      } catch {
        // Best effort focus.
      }
    }
  }
}

function fieldExistsInWork(field) {
  if (!field) {
    return false;
  }
  return Boolean(document.getElementById(field) && els.workPage.contains(document.getElementById(field)));
}

function renderBatchBanner() {
  if (!els.batchBanner) {
    return;
  }
  if (state.page !== "work") {
    els.batchBanner.hidden = true;
    return;
  }
  const messages = [];
  if (state.batchError) {
    const diagnostic = diagnosticText(state.batchError.code, state.batchError.detail);
    messages.push({ reason: diagnostic.reason, action: diagnostic.action });
  }
  for (const planError of state.planBlockingErrors) {
    if (!planError) {
      continue;
    }
    if (planError.field && fieldExistsInWork(planError.field)) {
      continue;
    }
    const diagnostic = diagnosticText(planError.code, planError.detail);
    messages.push({ reason: diagnostic.reason, action: diagnostic.action });
  }
  if (state.exportBlocking) {
    messages.push({ reason: t("settings.missingDir"), action: "" });
  }
  for (const error of state.localErrors) {
    if (!error) {
      continue;
    }
    if (error.field && fieldExistsInWork(error.field)) {
      continue;
    }
    messages.push({
      reason: formatDiagnosticFormError(error),
      action: "",
    });
  }
  els.batchBanner.replaceChildren();
  if (messages.length === 0) {
    els.batchBanner.hidden = true;
    return;
  }
  els.batchBanner.hidden = false;
  const icon = svgIconText("!");
  const container = createElement("div", "banner-messages");
  const seen = new Set();
  for (const message of messages) {
    const key = `${message.reason}|${message.action}`;
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    const block = createElement("div", "banner-message");
    block.append(createElement("span", "banner-reason", message.reason));
    if (message.action) {
      block.append(createElement("span", "field-help", message.action));
    }
    container.append(block);
  }
  els.batchBanner.append(icon, container);
}

function clearPlanTimer() {
  if (state.planTimer !== null) {
    window.clearTimeout(state.planTimer);
    state.planTimer = null;
  }
}

function canPlanNow() {
  return (
    state.booted &&
    state.page === "work" &&
    state.section &&
    state.sources.length > 0 &&
    state.localValid &&
    !isEditingLocked() &&
    !state.inspectBusy
  );
}

function invisiblePlanStale() {
  state.plan = null;
  state.planBlockingErrors = [];
  state.planLoading = false;
  state.planTransportFailed = false;
}

function syncPlannerClear() {
  if (!plannerClearNeeded || state.sources.length > 0 || !state.section) {
    return;
  }
  // The backend planner syncs its records only from plan calls, and a plan
  // with an empty sourceIds clears them all (build_plan_locked). canPlanNow
  // never fires a plan for an empty source list, so without this sync the
  // previous section's/batch's records stay active in the backend forever:
  // the next section's inspect is rejected with ARGS/section and re-adding a
  // file after "new batch" is rejected as a duplicate (round 22). Queue the
  // clear on inspectChain so it lands before any later inspect.
  const request = buildRequest({ revision: state.planRevision });
  const run = inspectChain.then(async () => {
    try {
      await invoke("plan", { request });
      plannerClearNeeded = false;
    } catch {
      // Keep the flag set: the next invalidatePlanAndValidate retries.
    }
  });
  inspectChain = run.catch(() => {});
}

function invalidatePlanAndValidate(options = {}) {
  const delay = Number.isFinite(options.delay) ? options.delay : 120;
  const focus = options.focus === true;
  clearPlanTimer();
  state.planRevision += 1;
  invisiblePlanStale();
  if (state.page !== "work") {
    return;
  }
  computeLocalValidation();
  applyFormErrors(focus);
  renderBatchBanner();
  renderFooter();
  updateProvisionalTargets();
  renderPreviewPanel();
  syncPlannerClear();
  if (!canPlanNow()) {
    return;
  }
  const revision = state.planRevision;
  state.planLoading = true;
  renderFooter();
  state.planTimer = window.setTimeout(() => {
    state.planTimer = null;
    runPlan(revision);
  }, Math.max(0, delay));
}

function buildWireParams() {
  const definitions = getParameterDefinitions(
    state.section,
    state.section === "pdf" ? "pdf" : state.target,
    state.operation,
  );
  const visible = {};
  for (const definition of definitions) {
    let shown = true;
    if (definition.showWhen) {
      const current = state.params[definition.showWhen.name];
      if (hasOwn(definition.showWhen, "equals")) {
        shown = current === definition.showWhen.equals;
      } else if (hasOwn(definition.showWhen, "truthy")) {
        shown = Boolean(current) === definition.showWhen.truthy;
      }
    }
    if (!shown) {
      continue;
    }
    visible[definition.name] =
      state.params[definition.name] !== undefined && state.params[definition.name] !== null
        ? state.params[definition.name]
        : definition.defaultValue;
  }
  if (state.section === "image") {
    const result = {};
    if (visible.resizeEnabled) {
      result.resize = {
        width: String(visible.width ?? ""),
        height: String(visible.height ?? ""),
      };
    }
    if (hasOwn(visible, "quality")) {
      result.quality = String(visible.quality ?? "");
    }
    return result;
  }
  if (state.section === "audio") {
    if (hasOwn(visible, "bitrate")) {
      return { bitrate: Number(visible.bitrate) };
    }
    return {};
  }
  if (state.section === "video") {
    return { mute: Boolean(visible.mute) };
  }
  if (state.section === "pdf") {
    if (state.operation === "rotate") {
      const result = {
        angle: Number(visible.angle ?? state.params.angle ?? 90),
      };
      if (state.params.rotateScope === "custom") {
        result.pages = String(visible.rotatePages ?? state.params.rotatePages ?? "");
      }
      return result;
    }
    if (state.operation === "extract") {
      return { pages: String(state.params.extractPages ?? "") };
    }
    return {};
  }
  return {};
}

function buildRequest(extra = {}) {
  const operation = state.section === "pdf" ? state.operation : null;
  const target = state.section === "pdf" ? "pdf" : state.target;
  const overrides = {};
  let overrideIds;
  if (state.section === "pdf" && state.operation === "merge") {
    overrideIds = [MERGE_TOTAL_ID];
  } else {
    overrideIds = state.sources.map((source) => source.id);
  }
  for (const id of overrideIds) {
    if (hasOwn(state.overrides, id)) {
      // PlanRequest.overrides is a BTreeMap<String, Option<String>> keyed by
      // source id; the merged-output override uses the reserved key "0"
      // (plan.rs merge_override checks "0" before the first source id).
      const key = id === MERGE_TOTAL_ID ? "0" : String(id);
      overrides[key] = String(state.overrides[id] ?? "");
    }
  }
  return {
    section: state.section,
    operation,
    target,
    sourceIds: state.sources.map((source) => Number(source.id)),
    options: buildWireParams(),
    rules: {
      prefix: state.settings.naming.prefix,
      suffix: state.settings.naming.suffix,
    },
    overrides,
    export: {
      mode: state.settings.export.mode,
      directory:
        state.settings.export.mode === "custom" ? state.settings.export.directory : null,
    },
    ...extra,
  };
}

async function runPlan(revision) {
  if (revision !== state.planRevision) {
    return;
  }
  if (!canPlanNow()) {
    state.planLoading = false;
    renderFooter();
    return;
  }
  let raw;
  try {
    raw = await invoke("plan", { request: buildRequest({ revision }) });
    plannerClearNeeded = true;
  } catch (error) {
    if (revision !== state.planRevision) {
      return;
    }
    state.planLoading = false;
    state.plan = null;
    const code = extractErrorCode(error);
    if (code) {
      state.planTransportFailed = false;
      state.planBlockingErrors = [
        {
          code,
          detail: null,
          field: null,
          blocking: true,
        },
      ];
      applyFormErrors(false);
      renderBatchBanner();
      renderFileListPreservingFocus();
      renderPreviewPanel();
      renderFooter();
      return;
    }
    state.planTransportFailed = true;
    state.planBlockingErrors = [];
    notifyConnectionIssue();
    renderBatchBanner();
    renderFileListPreservingFocus();
    renderFooter();
    clearPlanTimer();
    state.planTimer = window.setTimeout(() => {
      state.planTimer = null;
      if (
        revision === state.planRevision &&
        canPlanNow()
      ) {
        state.planLoading = true;
        renderFooter();
        runPlan(revision);
      }
    }, 1000);
    return;
  }
  if (revision !== state.planRevision) {
    return;
  }
  // The response revision is the backend planner's own counter (bumped by
  // inspect, plan, freeze and clear alike), not an echo of the frontend
  // planRevision, so the two drift apart whenever an invalidate fires no
  // plan (operation switch, settings change) or an inspect changes records.
  // Comparing them discarded healthy plan responses — round 24 laptop repro:
  // the PDF split plan returned canStart=true/ready with backend revision 6
  // against frontend revision 7 and was silently dropped, leaving the UI in
  // the checking state forever. Staleness is already guarded by the
  // planRevision check above, so the response is applied as-is.
  state.planLoading = false;
  state.planTransportFailed = false;
  const normalized = normalizePlan(raw);
  state.plan = normalized;
  state.planBlockingErrors = normalized.blockingErrors;
  applyFormErrors(false);
  renderBatchBanner();
  renderAfterPlanApplied();
  renderPreviewPanel();
  renderFooter();
}

// Structural signature of what renderFileList builds. When a plan response
// applies and the signature is unchanged, only plan-derived cells (status,
// output preview) can differ, so they are refreshed in place instead of
// rebuilding the list: a full rebuild replaces every row node, including a
// rename input the user is interacting with at that moment (round 26: the
// post-addPaths plan landed mid-rename and destroyed the input node).
let lastFileListSignature = null;

function fileListSignature() {
  return JSON.stringify([
    state.section,
    state.operation,
    state.target,
    state.sources.map((source) => `${source.id}#${source.rowKey}`),
    state.running,
    state.completed,
    state.snapshot ? (state.snapshot.revision ?? "snapshot") : null,
  ]);
}

function refreshPlanCellsInPlace() {
  if (!els.fileList || lastFileListSignature === null) {
    return false;
  }
  if (fileListSignature() !== lastFileListSignature) {
    return false;
  }
  for (const row of els.fileList.querySelectorAll(".file-row")) {
    const statusCell = row.querySelector(".status-cell");
    if (!statusCell) {
      continue;
    }
    const rowId = row.dataset.rowId;
    if (
      state.section === "pdf" &&
      state.operation === "merge" &&
      rowId === MERGE_TOTAL_ID
    ) {
      const snapshotItem = state.snapshot?.items?.[0] ?? null;
      if (state.running || state.completed || snapshotItem) {
        renderTaskStatusCell(statusCell, snapshotItem, MERGE_TOTAL_ID);
      } else {
        renderPlanStatusCell(statusCell, getPlanItem(MERGE_TOTAL_ID));
      }
      continue;
    }
    const source = state.sources.find((entry) => String(entry.id) === String(rowId));
    if (!source) {
      return false;
    }
    const snapshotItem = findSnapshotItemForSource(source, state.sources.indexOf(source));
    if (state.running || state.completed || snapshotItem) {
      renderTaskStatusCell(statusCell, snapshotItem, source.id);
    } else {
      renderPlanStatusCell(statusCell, getPlanItem(source.id));
    }
  }
  updateProvisionalTargets();
  return true;
}

function renderAfterPlanApplied() {
  if (state.page !== "work") {
    return;
  }
  if (refreshPlanCellsInPlace()) {
    applyFormErrors(false);
    return;
  }
  renderFileListPreservingFocus();
}

function renderFileListPreservingFocus() {
  if (state.page !== "work") {
    return;
  }
  withPreservedView(() => {
    renderFileList();
  });
  applyFormErrors(false);
}

function findSourceByRowKey(rowKey) {
  return state.sources.find((source) => source.rowKey === rowKey) ?? null;
}

function defaultStemForSource(source) {
  if (!source) {
    return "";
  }
  return defaultOutputStem(sourceDisplayName(source), {
    section: state.section,
    target: state.section === "pdf" ? "pdf" : state.target,
    operation: state.operation,
  });
}

function provisionalOutputForSource(source) {
  if (!source || !state.section) {
    return null;
  }
  const custom = state.settings.export.mode === "custom";
  let directory;
  if (custom) {
    directory = state.settings.export.directory;
    if (!directory) {
      return null;
    }
  } else {
    directory = windowsParent(source.path);
    if (!directory) {
      return null;
    }
  }
  const id = source.id;
  const hasOverride = hasOwn(state.overrides, id);
  const stem = defaultStemForSource(source);
  const override = hasOverride ? state.overrides[id] : undefined;
  const target = state.section === "pdf" ? "pdf" : state.target;
  if (!target) {
    return null;
  }
  const split = state.section === "pdf" && state.operation === "split";
  const name = composeOutputName({
    prefix: state.settings.naming.prefix,
    suffix: state.settings.naming.suffix,
    stem,
    override: hasOverride ? override : undefined,
    target,
    split,
  });
  return joinWindowsPath(directory, name);
}

function provisionalOutputForMerge() {
  if (state.section !== "pdf" || state.operation !== "merge" || state.sources.length === 0) {
    return null;
  }
  const first = state.sources[0];
  const custom = state.settings.export.mode === "custom";
  let directory;
  if (custom) {
    directory = state.settings.export.directory;
    if (!directory) {
      return null;
    }
  } else {
    directory = windowsParent(first.path);
    if (!directory) {
      return null;
    }
  }
  const hasOverride = hasOwn(state.overrides, MERGE_TOTAL_ID);
  const stem = defaultStemForSource(first);
  const override = hasOverride ? state.overrides[MERGE_TOTAL_ID] : undefined;
  const name = composeOutputName({
    prefix: state.settings.naming.prefix,
    suffix: state.settings.naming.suffix,
    stem,
    override: hasOverride ? override : undefined,
    target: "pdf",
    split: false,
  });
  return joinWindowsPath(directory, name);
}

function findSnapshotItemForSource(source, index) {
  if (!state.snapshot || !Array.isArray(state.snapshot.items)) {
    return null;
  }
  if (state.section === "pdf" && state.operation === "merge") {
    return state.snapshot.items[0] ?? null;
  }
  const byId = state.snapshot.items.find((item) => item.id === source.id);
  if (byId) {
    return byId;
  }
  if (
    state.snapshot.items.length === state.sources.length &&
    index !== undefined &&
    index >= 0 &&
    state.snapshot.items[index]
  ) {
    return state.snapshot.items[index];
  }
  return null;
}

function outputPathForSource(source, index) {
  const snapshotItem = findSnapshotItemForSource(source, index);
  if (snapshotItem && snapshotItem.output) {
    return snapshotItem.output;
  }
  const planItem = getPlanItem(source.id);
  if (planItem && planItem.output) {
    return planItem.output;
  }
  return provisionalOutputForSource(source);
}

function outputPathForMerge() {
  if (!state.snapshot || !Array.isArray(state.snapshot.items)) {
    const planItem = getPlanItem(MERGE_TOTAL_ID);
    if (planItem && planItem.output) {
      return planItem.output;
    }
    return provisionalOutputForMerge();
  }
  const snapshotItem = state.snapshot.items[0];
  if (snapshotItem && snapshotItem.output) {
    return snapshotItem.output;
  }
  const planItem = getPlanItem(MERGE_TOTAL_ID);
  if (planItem && planItem.output) {
    return planItem.output;
  }
  return provisionalOutputForMerge();
}

function outputPathForRowId(rowId, index) {
  if (state.section === "pdf" && state.operation === "merge" && rowId === MERGE_TOTAL_ID) {
    return outputPathForMerge();
  }
  const source =
    index !== undefined && index >= 0 && state.sources[index] && state.sources[index].id === rowId
      ? state.sources[index]
      : state.sources.find((entry) => entry.id === rowId);
  if (!source) {
    return null;
  }
  return outputPathForSource(source, state.sources.indexOf(source));
}

function updateProvisionalTargets() {
  if (!els.fileList) {
    return;
  }
  for (const span of els.fileList.querySelectorAll('[data-role="output-path"]')) {
    const row = span.closest(".file-row");
    if (!row) {
      continue;
    }
    const rowId = row.dataset.rowId;
    const index = Number(row.dataset.rowIndex);
    const path = outputPathForRowId(rowId, Number.isFinite(index) ? index : undefined);
    const pending = tr(["preview.pending", "file.pending"], {}, ["error.INTERNAL.reason"]);
    const text = path ?? "…";
    if (span.textContent !== text) {
      span.textContent = text;
    }
    if (path) {
      span.title = path;
    } else {
      span.removeAttribute("title");
    }
    span.dataset.pending = path ? "" : pending;
  }
}

function pathToggleButton(rowKey, path) {
  const expanded = state.expandedPaths.has(rowKey);
  const button = createElement("button", "path-toggle");
  button.type = "button";
  button.dataset.action = "toggle-path";
  button.dataset.focusKey = `path-${rowKey}`;
  button.dataset.testid = `row-path-${rowKey}`;
  button.setAttribute("aria-expanded", expanded ? "true" : "false");
  button.textContent = shortMiddle(path);
  button.title = path;
  return button;
}

function renderPathInfo(container, source) {
  const path = String(source.path ?? "");
  container.append(pathToggleButton(source.rowKey, path));
  const full = createElement("span", "file-path-full field-help", path);
  full.hidden = !state.expandedPaths.has(source.rowKey);
  container.append(full);
}

function suffixForCurrentSelection() {
  if (state.section === "pdf") {
    return state.operation === "split" ? ".pages" : ".pdf";
  }
  return `.${state.target}`;
}

function renderStatusIconAndText(status, text) {
  const line = createElement("div", "status-line");
  const icons = {
    success: "✓",
    failed: "✕",
    skipped: "↷",
    cancelled: "⊘",
    cancelling: "…",
    queued: "○",
    preparing: "…",
    processing: "…",
    saving: "…",
    ready: "○",
    planError: "!",
    checking: "…",
  };
  line.append(svgIconText(icons[status] ?? "○"));
  line.append(createElement("span", "status-text", text));
  return line;
}

function statusLabelFor(kind) {
  const map = {
    queued: ["status.queued", "status.pending"],
    preparing: ["status.preparing"],
    processing: ["status.processing"],
    saving: ["status.saving"],
    success: ["status.success"],
    skipped: ["status.skipped"],
    failed: ["status.failed"],
    cancelling: ["status.cancelling"],
    cancelled: ["status.cancelled"],
    ready: ["status.ready"],
    checking: ["status.checking"],
  };
  return tr(map[kind] ?? ["status.pending"], {}, ["error.INTERNAL.reason"]);
}

function createProgressElement(options = {}) {
  const progress = createElement("progress");
  progress.max = 100;
  if (options.indeterminate) {
    progress.removeAttribute("value");
  } else if (typeof options.value === "number" && Number.isFinite(options.value)) {
    progress.value = Math.max(0, Math.min(100, Math.floor(options.value)));
  }
  if (options.label) {
    progress.setAttribute("aria-label", options.label);
  }
  if (options.valueText) {
    progress.setAttribute("aria-valuetext", options.valueText);
  }
  return progress;
}

function mediaProgressData(item) {
  const processed = parseU64(item.processedUs);
  const duration = parseU64(item.durationUs);
  if (processed !== null) {
    const processedText = formatMediaTime(processed);
    if (duration !== null && duration > 0n) {
      const percent = Math.min(
        99,
        Number((processed * 100n) / duration),
      );
      const totalText = formatMediaTime(duration);
      const text = tr(
        ["progress.known", "progress.mediaKnown"],
        { processed: processedText, total: totalText, percent },
        ["progress.unknown"],
      );
      return {
        indeterminate: false,
        value: percent,
        text,
      };
    }
    return {
      indeterminate: true,
      value: null,
      text: t("progress.unknown", { time: processedText }),
    };
  }
  return {
    indeterminate: true,
    value: null,
    text: tr(
      ["progress.readingMediaTime", "progress.reading"],
      {},
      ["progress.unknown"],
    ),
  };
}

function diagnosticForRowError(error) {
  if (!error) {
    return null;
  }
  const upper = String(error.code ?? "").toUpperCase();
  if (upper === "DUPLICATE" || upper === "DUPLICATE_ITEM" || upper === "ALREADY_ADDED") {
    return {
      reason: tr(["file.duplicateItem", "file.duplicate"], {}, ["error.ARGS.reason"]),
      action: "",
    };
  }
  return diagnosticText(error.code, error.detail);
}

function renderPlanStatusCell(cell, planItem) {
  cell.replaceChildren();
  if (planItem && planItem.error) {
    const diagnostic = diagnosticForRowError(planItem.error);
    cell.append(renderStatusIconAndText("planError", diagnostic.reason));
    if (diagnostic.action) {
      cell.append(createElement("div", "field-help", diagnostic.action));
    }
    cell.append(createProgressElement({ value: 0 }));
    return;
  }
  if (state.planLoading || !state.plan) {
    cell.append(renderStatusIconAndText("checking", statusLabelFor("checking")));
    cell.append(createProgressElement({ value: 0 }));
    return;
  }
  cell.append(renderStatusIconAndText("ready", statusLabelFor("ready")));
  cell.append(createProgressElement({ value: 0 }));
}

function renderTaskStatusCell(cell, item, rowId) {
  cell.replaceChildren();
  if (!item) {
    const label = statusLabelFor("queued");
    cell.append(renderStatusIconAndText("queued", label));
    cell.append(
      createProgressElement({
        value: 0,
        label: tr(["progress.label"], { status: label }, [label]),
      }),
    );
    return;
  }
  const kind = item.state;
  if (item.cleanupFailed) {
    const path = String(item.cleanupPath ?? item.detail?.path ?? "");
    const text = t("status.cleanupFailed", { path });
    cell.append(renderStatusIconAndText("failed", text));
    return;
  }
  if (kind === "success") {
    const label = statusLabelFor("success");
    cell.append(renderStatusIconAndText("success", label));
    cell.append(
      createProgressElement({
        value: 100,
        label: tr(["progress.label"], { status: label }, [label]),
      }),
    );
    return;
  }
  if (kind === "cancelled") {
    cell.append(renderStatusIconAndText("cancelled", statusLabelFor("cancelled")));
    return;
  }
  if (kind === "failed" || kind === "skipped") {
    const label = statusLabelFor(kind);
    cell.append(renderStatusIconAndText(kind, label));
    const diagnostic = diagnosticText(item.reason, item.detail);
    cell.append(createElement("div", "field-help", diagnostic.reason));
    if (diagnostic.action) {
      cell.append(createElement("div", "field-help", diagnostic.action));
    }
    return;
  }
  const label = statusLabelFor(kind);
  cell.append(renderStatusIconAndText(kind, label));
  const media = MEDIA_SECTIONS.has(state.section);
  if (media && (kind === "processing" || kind === "saving" || kind === "preparing")) {
    const progressData = mediaProgressData(item);
    const progressLabel = tr(
      ["progress.label"],
      { status: label },
      [label],
    );
    cell.append(
      createProgressElement({
        indeterminate: progressData.indeterminate,
        value: progressData.value,
        label: progressLabel,
        valueText: progressData.text,
      }),
    );
    if (progressData.text) {
      cell.append(createElement("div", "field-help", progressData.text));
    }
    return;
  }
  if (kind === "queued") {
    cell.append(
      createProgressElement({
        value: 0,
        label: tr(["progress.label"], { status: label }, [label]),
      }),
    );
    return;
  }
  if (kind === "preparing" || kind === "processing" || kind === "saving") {
    cell.append(
      createProgressElement({
        indeterminate: true,
        label: tr(["progress.label"], { status: label }, [label]),
      }),
    );
    return;
  }
  if (kind === "cancelling") {
    cell.append(createProgressElement({ indeterminate: true }));
  }
}

function appendRenameEditor(container, rowId, source, locked, rowKey) {
  const fieldId = renameFieldId(rowId);
  const wrapper = createElement("div", "rename-editor field");
  const label = createElement("label", "sr-only");
  label.htmlFor = fieldId;
  label.textContent = tr(["naming.override", "file.rename", "naming.single"]);
  const input = createElement("input");
  input.type = "text";
  input.id = fieldId;
  input.dataset.field = fieldId;
  input.dataset.role = "row-rename";
  input.dataset.testid = fieldId;
  input.dataset.focusKey = `rename-input-${rowKey}`;
  input.autocomplete = "off";
  input.spellcheck = false;
  input.value = hasOwn(state.overrides, rowId) ? String(state.overrides[rowId] ?? "") : "";
  input.placeholder = defaultStemForSource(source);
  input.disabled = locked;
  input.setAttribute("aria-label", tr(["naming.override", "file.rename"], {}, [fieldId]));
  const suffix = createElement("span", "file-suffix", suffixForCurrentSelection());
  const restore = createElement("button", "button small");
  restore.type = "button";
  restore.dataset.action = "restore-rename";
  restore.dataset.focusKey = `restore-rename-${rowKey}`;
  restore.dataset.testid = `restore-rename-${rowId}`;
  restore.disabled = locked || !hasOwn(state.overrides, rowId);
  restore.textContent = tr(["naming.restoreDefault", "naming.restore", "file.restoreDefault"]);
  wrapper.append(label, input, suffix, restore);
  container.append(wrapper);
}

function renderSourceRow(source, index) {
  const locked = isEditingLocked();
  const row = createElement("li", "file-row");
  row.dataset.rowKey = source.rowKey;
  row.dataset.rowId = source.id;
  row.dataset.rowIndex = String(index);
  const sequence = createElement("span", "row-index", String(index + 1));
  const info = createElement("div", "file-info");
  const nameLine = createElement("div", "file-name-line");
  nameLine.append(createElement("strong", "file-name", sourceDisplayName(source)));
  if (source.bytes !== undefined && source.bytes !== null) {
    nameLine.append(createElement("span", "file-size", formatBytes(source.bytes)));
  }
  info.append(nameLine);
  renderPathInfo(info, source);
  row.append(sequence, info);

  const mergeInput =
    state.section === "pdf" && state.operation === "merge";

  if (!mergeInput) {
    const renameContainer = createElement("div", "rename-column");
    appendRenameEditor(renameContainer, source.id, source, locked, source.rowKey);
    row.append(renameContainer);

    const outputCell = createElement("div", "target-preview");
    const outputPath = outputPathForSource(source, index);
    const outputSpan = createElement("span", "output-path", outputPath ?? "…");
    outputSpan.dataset.role = "output-path";
    outputSpan.dataset.testid = `row-output-${source.id}`;
    if (outputPath) {
      outputSpan.title = outputPath;
    }
    outputCell.append(outputSpan);
    row.append(outputCell);

    const statusCell = createElement("div", "status-cell");
    statusCell.dataset.testid = `row-status-${source.id}`;
    const snapshotItem = findSnapshotItemForSource(source, index);
    if (state.running || state.completed || snapshotItem) {
      renderTaskStatusCell(statusCell, snapshotItem, source.id);
    } else {
      renderPlanStatusCell(statusCell, getPlanItem(source.id));
    }
    row.append(statusCell);
  }

  const actions = createElement("div", "row-actions");
  if (state.section === "pdf" && state.operation === "merge") {
    const up = createElement("button", "button small", "↑");
    up.type = "button";
    up.dataset.action = "move-up";
    up.dataset.focusKey = `move-up-${source.rowKey}`;
    up.disabled = locked || index === 0;
    up.setAttribute("aria-label", tr(["file.moveUp", "file.up"], {}, ["file.remove"]));
    const down = createElement("button", "button small", "↓");
    down.type = "button";
    down.dataset.action = "move-down";
    down.dataset.focusKey = `move-down-${source.rowKey}`;
    down.disabled = locked || index === state.sources.length - 1;
    down.setAttribute("aria-label", tr(["file.moveDown", "file.down"], {}, ["file.remove"]));
    actions.append(up, down);
  }
  const remove = createElement("button", "button small");
  remove.type = "button";
  remove.dataset.action = "remove-row";
  remove.dataset.focusKey = `remove-${source.rowKey}`;
  remove.dataset.testid = `remove-${source.id}`;
  remove.disabled = locked;
  remove.textContent = tr(["file.remove"], {}, ["dialog.cancel"]);
  actions.append(remove);

  if (MEDIA_SECTIONS.has(state.section) && state.running) {
    const snapshotItem = findSnapshotItemForSource(source, index);
    const itemState = snapshotItem ? snapshotItem.state : "queued";
    if (!TERMINAL_STATES.has(itemState)) {
      const cancel = createElement("button", "button small");
      cancel.type = "button";
      cancel.dataset.action = "cancel-item";
      cancel.dataset.focusKey = `cancel-${source.rowKey}`;
      cancel.dataset.testid = `cancel-${source.id}`;
      const cancelling =
        state.cancelRequested.has(source.id) || itemState === "cancelling";
      cancel.disabled = cancelling;
      cancel.textContent = cancelling
        ? tr(["status.cancelling", "batch.cancelling"], {}, ["batch.cancel"])
        : tr(["batch.cancel"]);
      actions.append(cancel);
    }
  }

  const snapshotItem = findSnapshotItemForSource(source, index);
  if (state.completed && snapshotItem && snapshotItem.state === "success" && snapshotItem.output) {
    const open = createElement("button", "button small");
    open.type = "button";
    open.dataset.action = "open-row";
    open.dataset.focusKey = `open-${source.rowKey}`;
    open.dataset.testid = `open-row-${source.id}`;
    open.textContent = tr(["batch.openOne", "batch.openFolder"], {}, [t("batch.open")]);
    actions.append(open);
  }
  row.append(actions);
  return row;
}

function renderMergeTotalRow() {
  if (state.section !== "pdf" || state.operation !== "merge" || state.sources.length === 0) {
    return null;
  }
  const locked = isEditingLocked();
  const first = state.sources[0];
  const row = createElement("li", "file-row merge-total");
  row.dataset.rowKey = MERGE_TOTAL_ROW_KEY;
  row.dataset.rowId = MERGE_TOTAL_ID;
  row.dataset.rowIndex = "0";
  const sequence = createElement("span", "row-index", "Σ");
  sequence.setAttribute(
    "aria-label",
    tr(["pdf.merge.output", "preview.mergeOutput"], {}, ["pdf.action.merge"]),
  );
  const info = createElement("div", "file-info");
  info.append(
    createElement(
      "strong",
      "file-name",
      tr(["pdf.merge.output", "preview.mergeOutput"], {}, ["pdf.action.merge"]),
    ),
  );
  row.append(sequence, info);

  const renameContainer = createElement("div", "rename-column");
  appendRenameEditor(
    renameContainer,
    MERGE_TOTAL_ID,
    first,
    locked,
    MERGE_TOTAL_ROW_KEY,
  );
  row.append(renameContainer);

  const outputCell = createElement("div", "target-preview");
  const outputPath = outputPathForMerge();
  const outputSpan = createElement("span", "output-path", outputPath ?? "…");
  outputSpan.dataset.role = "output-path";
  outputSpan.dataset.testid = "row-output-merge";
  if (outputPath) {
    outputSpan.title = outputPath;
  }
  outputCell.append(outputSpan);
  row.append(outputCell);

  const statusCell = createElement("div", "status-cell");
  statusCell.dataset.testid = "row-status-merge";
  const snapshotItem = state.snapshot?.items?.[0] ?? null;
  if (state.running || state.completed || snapshotItem) {
    renderTaskStatusCell(statusCell, snapshotItem, MERGE_TOTAL_ID);
  } else {
    renderPlanStatusCell(statusCell, getPlanItem(MERGE_TOTAL_ID));
  }
  row.append(statusCell);

  const actions = createElement("div", "row-actions");
  if (state.completed && snapshotItem && snapshotItem.state === "success" && snapshotItem.output) {
    const open = createElement("button", "button small");
    open.type = "button";
    open.dataset.action = "open-row";
    open.dataset.focusKey = "open-merge";
    open.dataset.testid = "open-row-merge";
    open.textContent = tr(["batch.openOne", "batch.openFolder"], {}, [t("batch.open")]);
    actions.append(open);
  }
  row.append(actions);
  return row;
}

function renderFileList() {
  if (!els.fileList) {
    return;
  }
  els.fileList.replaceChildren();
  for (let index = 0; index < state.sources.length; index += 1) {
    const source = state.sources[index];
    els.fileList.append(renderSourceRow(source, index));
  }
  const mergeRow = renderMergeTotalRow();
  if (mergeRow) {
    els.fileList.append(mergeRow);
  }
  lastFileListSignature = fileListSignature();
}

function renderRejectionNotice() {
  if (!els.rejectionNotice) {
    return;
  }
  if (state.page !== "work" || state.rejections.length === 0) {
    els.rejectionNotice.hidden = true;
    els.rejectionNotice.replaceChildren();
    return;
  }
  els.rejectionNotice.hidden = false;
  els.rejectionNotice.replaceChildren();
  const heading = createElement(
    "strong",
    "",
    tr(["file.rejected.title", "file.rejected", "file.notAccepted"], {}, [
      "error.UNSUPPORTED.reason",
    ]),
  );
  const list = createElement("ul", "notice-list");
  for (const rejection of state.rejections) {
    const item = createElement("li", "", formatRejected(rejection));
    list.append(item);
  }
  const dismiss = createElement("button", "button small");
  dismiss.type = "button";
  dismiss.textContent = tr(["file.rejected.dismiss", "dialog.close"], {}, ["file.clear"]);
  dismiss.addEventListener("click", () => {
    state.rejections = [];
    renderRejectionNotice();
  });
  els.rejectionNotice.append(heading, list, dismiss);
}

function renderOpenFailures() {
  if (!els.openResultErrors) {
    return;
  }
  if (state.page !== "work" || state.openFailures.length === 0) {
    els.openResultErrors.hidden = true;
    els.openResultErrors.replaceChildren();
    return;
  }
  els.openResultErrors.hidden = false;
  els.openResultErrors.replaceChildren();
  const heading = createElement(
    "strong",
    "",
    tr(["open.failedTitle", "open.failed", "batch.openFailed"], {}, [
      "error.INTERNAL.reason",
    ]),
  );
  els.openResultErrors.append(heading);
  for (const failure of state.openFailures) {
    const row = createElement("div", "directory-row");
    const pathValue = String(failure.path ?? "");
    let prefix = "";
    if (failure.code && KNOWN_ERROR_CODES.has(String(failure.code).toUpperCase())) {
      const diagnostic = diagnosticText(failure.code, failure.detail);
      prefix = `${diagnostic.reason} `;
    }
    if (prefix) {
      row.append(createElement("span", "field-help", prefix.trim()));
    }
    const input = createElement("input");
    input.type = "text";
    input.readOnly = true;
    input.className = "directory-path";
    input.value = pathValue;
    input.setAttribute("aria-label", tr(["file.path", "file.fullPath"], {}, [pathValue]));
    row.append(input);
    els.openResultErrors.append(row);
  }
  const dismiss = createElement("button", "button small");
  dismiss.type = "button";
  dismiss.textContent = tr(["dialog.close"], {}, ["file.clear"]);
  dismiss.addEventListener("click", () => {
    state.openFailures = [];
    renderOpenFailures();
  });
  els.openResultErrors.append(dismiss);
}

function renderPreviewPanel() {
  if (!els.previewTitle || !els.previewBody) {
    return;
  }
  setI18nText(els.previewTitle, ["preview.title", "preview.results", "preview.outputs"]);
  els.previewBody.replaceChildren();
  if (state.page !== "work") {
    return;
  }
  if (state.sources.length === 0) {
    const empty = createElement(
      "p",
      "field-help",
      tr(["preview.empty", "preview.noOutputs"], {}, ["file.empty"]),
    );
    els.previewBody.append(empty);
    return;
  }
  const list = createElement("ul", "preview-list");
  const appendPreview = (label, path, planItem) => {
    const item = createElement("li", "preview-item");
    if (label) {
      item.append(createElement("strong", "", label));
    }
    const output = createElement("span", "output-path", path ?? "…");
    if (path) {
      output.title = path;
    }
    item.append(output);
    if (planItem && planItem.error) {
      const diagnostic = diagnosticForRowError(planItem.error);
      item.append(createElement("div", "field-help", diagnostic.reason));
      if (diagnostic.action) {
        item.append(createElement("div", "field-help", diagnostic.action));
      }
    }
    list.append(item);
  };
  if (state.section === "pdf" && state.operation === "merge") {
    appendPreview(
      tr(["pdf.merge.output", "preview.mergeOutput"], {}, ["pdf.action.merge"]),
      outputPathForMerge(),
      getPlanItem(MERGE_TOTAL_ID),
    );
    if (state.operation === "merge") {
      const note = translateAny(["pdf.merge.totalNote", "pdf.merge.reorderNote"]);
      if (note) {
        els.previewBody.append(list, createElement("p", "field-help", note));
        return;
      }
    }
  } else {
    for (let index = 0; index < state.sources.length; index += 1) {
      const source = state.sources[index];
      appendPreview(
        sourceDisplayName(source),
        outputPathForSource(source, index),
        getPlanItem(source.id),
      );
    }
  }
  els.previewBody.append(list);
  if (state.section === "pdf" && state.operation === "split") {
    const note = translateAny([
      "pdf.split.pageNamesNote",
      "pdf.split.namingNote",
      "pdf.split.outputNote",
    ]);
    if (note) {
      els.previewBody.append(createElement("p", "field-help", note));
    }
  }
}

function normalizeSnapshotItem(raw) {
  const item = raw && typeof raw === "object" ? raw : {};
  const detail = item.detail ?? item.details ?? null;
  let itemState = normalizeStateName(item.state ?? item.status);
  const cleanupPathRaw =
    item.cleanupPath ??
    item.cleanup_path ??
    item.cleanupFailedPath ??
    (detail && typeof detail === "object" ? detail.cleanupPath ?? detail.path : null);
  const rawReason = item.reason ?? item.reasonCode ?? item.reason_code ?? item.code ?? null;
  const reasonUpper = String(rawReason ?? "").toUpperCase();
  const cleanupFailed =
    item.cleanupFailed === true ||
    item.cleanup_failed === true ||
    Boolean(cleanupPathRaw) ||
    reasonUpper === "CLEANUP" ||
    reasonUpper === "CLEANUP_FAILED";
  if (cleanupFailed && itemState === "cancelled") {
    itemState = "failed";
  }
  return {
    id: String(item.id ?? item.taskId ?? item.task_id ?? ""),
    state: itemState,
    processedUs: item.processedUs ?? item.processed_us ?? item.out_time_us ?? null,
    durationUs: item.durationUs ?? item.duration_us ?? null,
    percent: item.percent ?? null,
    reason: cleanupFailed ? "INTERNAL" : rawReason,
    rawReason,
    detail,
    output: normalizePathValue(item.output ?? item.outputPath ?? item.output_path),
    cleanupFailed,
    cleanupPath: cleanupPathRaw ? String(cleanupPathRaw) : null,
  };
}

function deriveCounts(rawSnapshot, items, fallbackTotal) {
  const rawCounts =
    rawSnapshot && typeof rawSnapshot.counts === "object" ? rawSnapshot.counts : {};
  const readCount = (names) => {
    for (const name of names) {
      if (rawCounts[name] !== undefined && rawCounts[name] !== null) {
        const value = Number(rawCounts[name]);
        if (Number.isFinite(value) && value >= 0) {
          return Math.floor(value);
        }
      }
    }
    return null;
  };
  let total =
    Number.isFinite(Number(rawSnapshot?.total))
      ? Number(rawSnapshot.total)
      : readCount(["total"]) ??
        (items.length > 0 ? items.length : fallbackTotal ?? 0);
  if (!Number.isFinite(total) || total < 0) {
    total = items.length || fallbackTotal || 0;
  }
  total = Math.floor(total);
  if (items.length > total) {
    total = items.length;
  }
  let success = 0;
  let skipped = 0;
  let failed = 0;
  let cancelled = 0;
  if (items.length > 0) {
    for (const item of items) {
      if (item.state === "success") {
        success += 1;
      } else if (item.state === "skipped") {
        skipped += 1;
      } else if (item.state === "failed") {
        failed += 1;
      } else if (item.state === "cancelled") {
        cancelled += 1;
      }
    }
  } else {
    success = readCount(["success", "succeeded"]) ?? 0;
    skipped = readCount(["skipped", "skip"]) ?? 0;
    failed = readCount(["failed", "failure"]) ?? 0;
    cancelled = readCount(["cancelled", "canceled"]) ?? 0;
  }
  const terminal = success + skipped + failed + cancelled;
  const explicitPending = readCount(["pending", "unfinished", "remaining"]);
  let pending = Math.max(0, total - terminal);
  if (explicitPending !== null && items.length < total) {
    pending = explicitPending;
  }
  if (terminal + pending < total) {
    pending = total - terminal;
  }
  return {
    total,
    success,
    skipped,
    failed,
    cancelled,
    pending: Math.max(0, pending),
  };
}

function normalizeSnapshot(rawSnapshot, requestedBatchId, fallbackTotal) {
  const raw = rawSnapshot && typeof rawSnapshot === "object" ? rawSnapshot : {};
  const batchIdRaw = raw.batchId ?? raw.batch_id ?? raw.id ?? requestedBatchId;
  const batchIdNumber = Number(batchIdRaw);
  const batchId =
    batchIdRaw !== undefined && batchIdRaw !== null && Number.isFinite(batchIdNumber)
      ? batchIdNumber
      : null;
  const revisionValue = Number(raw.revision ?? raw.rev ?? 0);
  const revision = Number.isFinite(revisionValue) ? revisionValue : 0;
  const itemsRaw = raw.items ?? raw.tasks ?? raw.rows ?? [];
  const items = asArray(itemsRaw).map(normalizeSnapshotItem);
  const counts = deriveCounts(raw, items, fallbackTotal);
  return {
    batchId,
    revision,
    items,
    counts,
    unchanged: Boolean(raw.unchanged || raw.notModified || raw.not_modified),
    hasItems: Array.isArray(itemsRaw),
    raw,
  };
}

function stopPolling() {
  if (state.pollTimer !== null) {
    window.clearTimeout(state.pollTimer);
    state.pollTimer = null;
  }
}

function schedulePoll(delay = 250) {
  stopPolling();
  if (!state.batchId || !state.running) {
    return;
  }
  state.pollTimer = window.setTimeout(() => {
    state.pollTimer = null;
    pollSnapshot();
  }, delay);
}

async function pollSnapshot() {
  const batchId = state.batchId;
  if (!state.running || !batchId) {
    return;
  }
  let raw;
  try {
    raw = await invoke("snapshot", { batchId });
  } catch (error) {
    if (batchId === state.batchId && state.running) {
      const code = extractErrorCode(error);
      if (!code) {
        notifyConnectionIssue();
      }
      schedulePoll(250);
    }
    return;
  }
  if (batchId !== state.batchId || !state.running) {
    return;
  }
  // The backend snapshot command serializes its Result<QueueSnapshot, ApiError>
  // return value, so invoke resolves with an {"Ok": snapshot} / {"Err": error}
  // envelope (unlike start, whose response is a bare struct). Unwrap before any
  // snapshot field is read; an Err goes through the same error surface as the
  // start handler instead of being normalized into an empty snapshot and then
  // silently discarded by the stale-revision guard below.
  if (raw && typeof raw === "object" && ("Ok" in raw || "Err" in raw)) {
    if ("Err" in raw) {
      const code = extractErrorCode(raw.Err);
      if (code) {
        state.batchError = {
          code,
          detail:
            raw.Err && typeof raw.Err === "object"
              ? (raw.Err.detail ?? raw.Err.message ?? null)
              : null,
        };
        renderBatchBanner();
      } else {
        notifyConnectionIssue();
      }
      schedulePoll(250);
      return;
    }
    raw = raw.Ok;
  }
  if (raw && typeof raw === "object" && raw.unchanged) {
    schedulePoll(250);
    return;
  }
  const normalized = normalizeSnapshot(raw, batchId, currentTaskTotalFallback());
  if (normalized.batchId && normalized.batchId !== batchId) {
    schedulePoll(250);
    return;
  }
  const currentRevision = state.snapshot ? state.snapshot.revision : -1;
  if (
    normalized.revision < currentRevision ||
    (normalized.revision === currentRevision &&
      (!normalized.hasItems || normalized.items.length === 0) &&
      !raw?.counts)
  ) {
    schedulePoll(250);
    return;
  }
  applySnapshot(normalized);
  if (state.running) {
    schedulePoll(250);
  }
}

function clearTerminalCancelRequests(items) {
  for (const item of items) {
    if (TERMINAL_STATES.has(item.state)) {
      state.cancelRequested.delete(item.id);
    }
  }
}

function applySnapshot(snapshot) {
  state.snapshot = snapshot;
  clearTerminalCancelRequests(snapshot.items);
  const wasComplete = state.completed;
  const counts = snapshot.counts;
  if (state.running && counts.total > 0 && counts.pending === 0) {
    state.running = false;
    state.completed = true;
    stopPolling();
    state.cancelRequested.clear();
    renderHeaderAndLocks();
    if (!wasComplete) {
      announceAny(
        ["announce.batchComplete", "announce.complete", "batch.complete"],
        {
          success: counts.success,
          skipped: counts.skipped,
          failed: counts.failed,
          cancelled: counts.cancelled,
        },
      );
    }
  } else {
    withPreservedView(() => {
      renderFileList();
      renderFooter();
    });
  }
  renderPreviewPanel();
  renderBatchBanner();
}

function renderHeaderAndLocks() {
  withPreservedView(() => {
    renderTopbar();
    renderWorkHeader();
    renderPdfActions();
    renderParameters();
    renderExportControls();
    renderNamingInputs();
    renderFileList();
    renderPreviewPanel();
    renderFooter();
    renderBatchBanner();
  });
}

function countValuesFromSnapshotOrPlan() {
  if (state.snapshot && state.snapshot.counts) {
    return { ...state.snapshot.counts };
  }
  const total = currentTaskTotalFallback();
  return {
    total,
    success: 0,
    skipped: 0,
    failed: 0,
    cancelled: 0,
    pending: total,
  };
}

function taskCountsText(counts) {
  const translated = translateAny(
    ["batch.counts", "task.counts", "footer.counts"],
    counts,
  );
  if (translated) {
    return translated;
  }
  const parts = [
    `${tr(["status.success"], {}, ["status.success"])} ${counts.success}`,
    `${tr(["status.skipped"], {}, ["status.skipped"])} ${counts.skipped}`,
    `${tr(["status.failed"], {}, ["status.failed"])} ${counts.failed}`,
    `${tr(["status.cancelled"], {}, ["status.cancelled"])} ${counts.cancelled}`,
    `${tr(["status.pending", "status.queued"], {}, ["status.pending"])} ${counts.pending}`,
  ];
  return parts.join(" · ");
}

function taskSummaryText(counts) {
  return (
    translateAny(
      ["batch.summary", "batch.completeSummary", "batch.completed"],
      counts,
    ) ?? taskCountsText(counts)
  );
}

function computeStartDisabled() {
  if (!state.booted || state.page !== "work" || !state.section) {
    return true;
  }
  if (isEditingLocked() || state.starting || state.finishRequested) {
    return true;
  }
  if (state.inspectBusy > 0 || state.picking) {
    return true;
  }
  if (state.sources.length === 0) {
    return true;
  }
  if (state.section !== "pdf" && !state.target) {
    return true;
  }
  if (state.section === "pdf" && !state.operation) {
    return true;
  }
  computeLocalValidation();
  if (!state.localValid || state.exportBlocking) {
    return true;
  }
  if (state.planBlockingErrors.length > 0) {
    return true;
  }
  if (!state.plan || state.planLoading || state.planTransportFailed) {
    return true;
  }
  if (state.plan.byId) {
    for (const item of Object.values(state.plan.byId)) {
      if (item && item.blocking) {
        return true;
      }
      if (item && item.error) {
        const upper = String(item.error.code ?? "").toUpperCase();
        if (
          upper === "DUPLICATE" ||
          upper === "DUPLICATE_ITEM" ||
          upper === "ALREADY_ADDED"
        ) {
          return true;
        }
      }
    }
  }
  return false;
}

function successfulItems() {
  if (!state.snapshot || !Array.isArray(state.snapshot.items)) {
    return [];
  }
  return state.snapshot.items.filter(
    (item) => item.state === "success" && typeof item.output === "string" && item.output,
  );
}

function successfulDirectories() {
  const directories = [];
  const seen = new Set();
  const split = state.section === "pdf" && state.operation === "split";
  for (const item of successfulItems()) {
    let directory;
    if (split) {
      directory = item.output;
    } else {
      directory = windowsParent(item.output);
    }
    if (!directory) {
      continue;
    }
    const key = normalizeForComparison(directory);
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    directories.push(directory);
  }
  return directories;
}

function canOpenResults() {
  return state.completed && successfulItems().length > 0 && successfulDirectories().length > 0;
}

function renderFooter() {
  if (!els.taskCounts || state.page !== "work") {
    return;
  }
  const counts = countValuesFromSnapshotOrPlan();
  els.taskCounts.textContent = taskCountsText(counts);

  if (els.startButton) {
    els.startButton.disabled = computeStartDisabled();
  }
  if (els.newBatchButton) {
    els.newBatchButton.hidden = !state.completed;
    els.newBatchButton.disabled = state.finishRequested || state.starting;
    setI18nText(els.newBatchButton, ["batch.newBatch", "batch.new", "batch.startNew"]);
  }
  if (els.continueEditButton) {
    els.continueEditButton.hidden = !state.completed;
    els.continueEditButton.disabled = state.finishRequested || state.starting;
    setI18nText(els.continueEditButton, [
      "batch.continueEdit",
      "batch.continueEditing",
      "batch.editAgain",
    ]);
  }
  if (els.taskSummary) {
    els.taskSummary.hidden = !state.completed;
    if (state.completed) {
      els.taskSummary.textContent = taskSummaryText(counts);
    } else {
      els.taskSummary.textContent = "";
    }
  }
  if (els.openOutput) {
    const directories = successfulDirectories();
    const count = directories.length;
    els.openOutput.disabled = !canOpenResults();
    const base = t("batch.open");
    if (count > 0) {
      const text =
        translateAny(
          ["batch.openCount", "batch.openDirectories"],
          { count, directories: count },
        ) ?? `${base} (${count})`;
      els.openOutput.textContent = text;
    } else {
      els.openOutput.textContent = base;
    }
  }
}

async function handleStart() {
  if (state.starting || state.startPromise) {
    return;
  }
  if (computeStartDisabled()) {
    computeLocalValidation();
    applyFormErrors(true);
    renderBatchBanner();
    renderFooter();
    return;
  }
  state.batchError = null;
  state.starting = true;
  renderBatchBanner();
  renderHeaderAndLocks();
  const run = (async () => {
    await flushSettingsSave();
    if (!state.booted || state.page !== "work") {
      return;
    }
    computeLocalValidation();
    if (!state.localValid || state.exportBlocking) {
      return;
    }
    let response;
    try {
      response = await invoke("start", { request: buildRequest() });
    } catch (error) {
      const code = extractErrorCode(error);
      state.starting = false;
      if (code) {
        state.batchError = { code, detail: null };
        renderBatchBanner();
      } else {
        notifyConnectionIssue();
      }
      renderHeaderAndLocks();
      return;
    }
    const batchIdRaw =
      response?.batchId ?? response?.batch_id ?? response?.batch?.batchId ?? response?.batch?.batch_id;
    if (batchIdRaw === undefined || batchIdRaw === null) {
      const code =
        extractErrorCode(response) ??
        extractErrorCode(response?.error) ??
        (response?.code ? normalizeErrorCode(response.code) : "POOL");
      state.starting = false;
      state.batchError = { code, detail: response?.detail ?? null };
      renderBatchBanner();
      renderHeaderAndLocks();
      return;
    }
    const batchId = Number(batchIdRaw);
    state.batchId = batchId;
    state.starting = false;
    state.running = true;
    state.completed = false;
    state.finishRequested = false;
    state.cancelRequested.clear();
    state.openFailures = [];
    state.batchError = null;
    const initialRaw =
      response.snapshot ??
      response.initialSnapshot ??
      response.initial_snapshot ??
      response;
    const initialSnapshot = normalizeSnapshot(
      initialRaw,
      batchId,
      currentTaskTotalFallback(),
    );
    initialSnapshot.batchId = batchId;
    renderOpenFailures();
    applySnapshot(initialSnapshot);
    renderHeaderAndLocks();
    announceAny(["announce.started", "batch.started"], {});
    if (state.running) {
      schedulePoll(250);
    }
  })();
  state.startPromise = run;
  try {
    await run;
  } finally {
    state.startPromise = null;
  }
}

async function handleCancel(itemId) {
  if (!state.running || !state.batchId) {
    return;
  }
  const id = String(itemId ?? "");
  if (!id) {
    return;
  }
  state.cancelRequested.add(id);
  renderFileListPreservingFocus();
  try {
    await invoke("cancel", { batchId: state.batchId, id });
    announceAny(["announce.cancelRequested", "batch.cancelRequested"], {});
  } catch (error) {
    const code = extractErrorCode(error);
    if (code) {
      if (String(code).includes("SAV")) {
        state.cancelRequested.delete(id);
        toastEntry(["cancel.saving", "batch.alreadySaving"], {}, "info", 3500);
        renderFileListPreservingFocus();
      }
    } else {
      notifyConnectionIssue();
    }
  }
}

async function openResults(itemId) {
  if (!canOpenResults() || !state.batchId) {
    return;
  }
  const args = { batchId: state.batchId };
  if (itemId !== null && itemId !== undefined) {
    args.id = String(itemId);
  }
  let response;
  try {
    response = await invoke("open_results", args);
  } catch (error) {
    notifyErrorCode(extractErrorCode(error));
    return;
  }
  const failuresRaw =
    response?.failed ??
    response?.failures ??
    response?.errors ??
    (Array.isArray(response) ? response : []);
  const failures = [];
  for (const failure of asArray(failuresRaw)) {
    if (typeof failure === "string") {
      failures.push({ path: failure, code: null, detail: null });
    } else if (failure && typeof failure === "object") {
      failures.push({
        path: normalizePathValue(failure.path ?? failure.directory ?? failure.output) ?? "",
        code:
          failure.reason ?? failure.code ?? failure.reasonCode ?? failure.reason_code ?? null,
        detail: failure.detail ?? null,
      });
    }
  }
  state.openFailures = failures;
  renderOpenFailures();
  if (failures.length === 0) {
    announceAny(["announce.opened", "batch.opened"], {});
  }
}

async function handleClearFiles() {
  if (state.page !== "work" || isEditingLocked()) {
    return;
  }
  state.collectionEpoch += 1;
  state.sources = [];
  state.overrides = {};
  state.expandedPaths.clear();
  state.snapshot = null;
  state.batchId = null;
  state.batchError = null;
  renderWorkHeader();
  renderParameters();
  renderFileList();
  invalidatePlanAndValidate({ delay: 0, focus: false });
}

function handleFileListClick(event) {
  const actionNode = event.target.closest("[data-action]");
  if (!actionNode) {
    return;
  }
  const action = actionNode.dataset.action;
  const row = actionNode.closest(".file-row");
  if (!row) {
    return;
  }
  const rowKey = row.dataset.rowKey;
  const rowId = row.dataset.rowId;
  if (action === "toggle-path") {
    const source = findSourceByRowKey(rowKey);
    if (!source) {
      return;
    }
    if (state.expandedPaths.has(rowKey)) {
      state.expandedPaths.delete(rowKey);
    } else {
      state.expandedPaths.add(rowKey);
    }
    renderFileListPreservingFocus();
    return;
  }
  if (action === "remove-row") {
    handleRemoveRow(rowKey);
    return;
  }
  if (action === "move-up") {
    handleReorder(rowKey, -1);
    return;
  }
  if (action === "move-down") {
    handleReorder(rowKey, 1);
    return;
  }
  if (action === "restore-rename") {
    handleRestoreOverride(rowId);
    return;
  }
  if (action === "cancel-item") {
    const source = findSourceByRowKey(rowKey);
    const index = source ? state.sources.indexOf(source) : -1;
    const snapshotItem = source ? findSnapshotItemForSource(source, index) : null;
    const taskId = snapshotItem && snapshotItem.id ? snapshotItem.id : rowId;
    handleCancel(taskId);
    return;
  }
  if (action === "open-row") {
    const source = findSourceByRowKey(rowKey);
    const index = source ? state.sources.indexOf(source) : -1;
    const snapshotItem = source ? findSnapshotItemForSource(source, index) : state.snapshot?.items?.[0];
    const taskId = snapshotItem && snapshotItem.id ? snapshotItem.id : rowId;
    openResults(taskId);
  }
}

function handleFileListInput(event) {
  const input = event.target;
  if (!input || input.dataset.role !== "row-rename") {
    return;
  }
  if (isEditingLocked()) {
    return;
  }
  const row = input.closest(".file-row");
  if (!row) {
    return;
  }
  const rowId = row.dataset.rowId;
  state.overrides[rowId] = input.value;
  state.batchError = null;
  updateProvisionalTargets();
  invalidatePlanAndValidate({ delay: 180, focus: false });
}

function handleRemoveRow(rowKey) {
  if (isEditingLocked()) {
    return;
  }
  const source = findSourceByRowKey(rowKey);
  if (!source) {
    return;
  }
  state.sources = state.sources.filter((entry) => entry.rowKey !== rowKey);
  state.expandedPaths.delete(rowKey);
  if (state.section === "pdf" && state.operation === "merge") {
    if (state.sources.length === 0) {
      delete state.overrides[MERGE_TOTAL_ID];
    }
  } else {
    delete state.overrides[source.id];
  }
  state.batchError = null;
  renderWorkHeader();
  renderParameters();
  renderFileList();
  invalidatePlanAndValidate({ delay: 20, focus: false });
}

function handleReorder(rowKey, delta) {
  if (isEditingLocked() || state.section !== "pdf" || state.operation !== "merge") {
    return;
  }
  const index = state.sources.findIndex((source) => source.rowKey === rowKey);
  const nextIndex = index + delta;
  if (index < 0 || nextIndex < 0 || nextIndex >= state.sources.length) {
    return;
  }
  const next = [...state.sources];
  const [moved] = next.splice(index, 1);
  next.splice(nextIndex, 0, moved);
  state.sources = next;
  state.batchError = null;
  renderFileListPreservingFocus();
  invalidatePlanAndValidate({ delay: 20, focus: false });
}

function handleRestoreOverride(rowId) {
  if (isEditingLocked() || !hasOwn(state.overrides, rowId)) {
    return;
  }
  delete state.overrides[rowId];
  state.batchError = null;
  renderFileListPreservingFocus();
  const fieldId = renameFieldId(rowId);
  const input = document.getElementById(fieldId);
  if (input && typeof input.focus === "function") {
    input.focus({ preventScroll: true });
  }
  invalidatePlanAndValidate({ delay: 20, focus: false });
}

function handleNewBatch() {
  if (!state.completed || state.finishRequested || state.starting) {
    return;
  }
  state.sources = [];
  state.overrides = {};
  state.expandedPaths.clear();
  state.snapshot = null;
  state.batchId = null;
  state.running = false;
  state.completed = false;
  state.finishRequested = false;
  state.cancelRequested.clear();
  state.openFailures = [];
  state.batchError = null;
  state.rejections = [];
  stopPolling();
  clearPlanTimer();
  state.collectionEpoch += 1;
  if (state.section === "pdf") {
    state.params = defaultParameters("pdf", "pdf", state.operation);
  } else {
    state.params = defaultParameters(state.section, state.target, null);
  }
  renderWorkFull();
  invalidatePlanAndValidate({ delay: 0, focus: false });
  if (els.addFiles) {
    try {
      els.addFiles.focus({ preventScroll: true });
    } catch {
      // Best effort focus.
    }
  }
}

function handleContinueEdit() {
  if (!state.completed || state.finishRequested || state.starting) {
    return;
  }
  state.snapshot = null;
  state.batchId = null;
  state.running = false;
  state.completed = false;
  state.finishRequested = false;
  state.cancelRequested.clear();
  state.openFailures = [];
  state.batchError = null;
  stopPolling();
  clearPlanTimer();
  renderWorkFull();
  invalidatePlanAndValidate({ delay: 0, focus: false });
}

async function requestGoHome() {
  if (state.page !== "work" || state.running || state.starting || state.finishRequested) {
    return;
  }
  if (state.sources.length > 0) {
    const accepted = await showConfirm({
      titleKeys: ["dialog.discardBatch.title", "dialog.discardBatchTitle"],
      messageKeys: ["dialog.discardBatch.message", "dialog.discardBatchMessage"],
      cancelKeys: ["dialog.cancel", "batch.cancel"],
      confirmKeys: ["dialog.discard", "dialog.confirm", "dialog.ok"],
    });
    if (!accepted) {
      return;
    }
  }
  leaveWorkToHome();
}

function leaveWorkToHome() {
  state.collectionEpoch += 1;
  stopPolling();
  clearPlanTimer();
  state.planRevision += 1;
  state.sources = [];
  state.overrides = {};
  state.expandedPaths.clear();
  state.snapshot = null;
  state.batchId = null;
  state.running = false;
  state.completed = false;
  state.finishRequested = false;
  state.starting = false;
  state.cancelRequested.clear();
  state.openFailures = [];
  state.batchError = null;
  showHomePage();
  const firstCard = document.querySelector(".home-card");
  if (firstCard && typeof firstCard.focus === "function") {
    firstCard.focus({ preventScroll: true });
  }
}

function normalizeAcceptedItems(rawAccepted, section) {
  const accepted = [];
  for (const entry of asArray(rawAccepted)) {
    let source;
    if (typeof entry === "string") {
      source = { path: entry };
    } else if (entry && typeof entry === "object") {
      source = entry;
    } else {
      continue;
    }
    const path = String(source.path ?? source.file ?? "");
    const idRaw = source.id ?? source.sourceId ?? source.source_id ?? path;
    const id = String(idRaw ?? "");
    if (!id) {
      continue;
    }
    const name = String(source.name ?? baseName(path));
    let bytes = source.bytes ?? source.size ?? null;
    if (typeof bytes === "string" && /^[0-9]+$/.test(bytes)) {
      bytes = Number(bytes);
    }
    if (typeof bytes !== "number" || !Number.isFinite(bytes)) {
      bytes = null;
    }
    accepted.push({
      id,
      name,
      path,
      bytes,
      rowKey: "",
    });
  }
  return accepted;
}

function normalizeRejectedItems(rawRejected) {
  const rejected = [];
  for (const entry of asArray(rawRejected)) {
    if (typeof entry === "string") {
      rejected.push({ name: baseName(entry), path: entry, reason: "UNSUPPORTED", detail: {} });
    } else if (entry && typeof entry === "object") {
      rejected.push(entry);
    }
  }
  return rejected;
}

async function performAddPaths(paths) {
  await bootPromise;
  if (!Array.isArray(paths) || paths.length === 0) {
    return { accepted: [], rejected: [] };
  }
  if (!state.booted) {
    return { accepted: [], rejected: [] };
  }
  if (state.page !== "work" || !state.section) {
    toastEntry(
      ["home.dropFirst", "home.chooseSectionFirst", "file.chooseSection"],
      {},
      "info",
      4000,
    );
    return { accepted: [], rejected: [] };
  }
  if (isEditingLocked()) {
    toastEntry(["batch.locked", "toast.runningLocked", "status.processing"], {}, "info", 3500);
    return { accepted: [], rejected: [] };
  }
  if (isDialogOpen()) {
    return { accepted: [], rejected: [] };
  }
  const section = state.section;
  const operation = section === "pdf" ? state.operation : null;
  const epoch = state.collectionEpoch;
  state.inspectBusy += 1;
  renderFooter();
  let response;
  try {
    response = await invoke("inspect", {
      section,
      operation,
      paths: paths.map((path) => String(path)),
    });
  } catch (error) {
    const code = extractErrorCode(error);
    if (code) {
      state.batchError = { code, detail: null };
      renderBatchBanner();
    } else {
      notifyConnectionIssue();
    }
    state.inspectBusy -= 1;
    renderFooter();
    return { accepted: [], rejected: [] };
  }
  plannerClearNeeded = true;
  state.inspectBusy -= 1;
  if (
    state.page !== "work" ||
    state.section !== section ||
    state.collectionEpoch !== epoch ||
    isEditingLocked()
  ) {
    renderFooter();
    return { accepted: [], rejected: [] };
  }
  const acceptedRaw = Array.isArray(response) ? response : response?.accepted;
  const rejectedRaw = Array.isArray(response) ? [] : response?.rejected;
  const accepted = normalizeAcceptedItems(acceptedRaw, section);
  const rejected = normalizeRejectedItems(rejectedRaw);

  const mergeAllowed = section === "pdf" && operation === "merge";
  for (const source of accepted) {
    if (!mergeAllowed && state.sources.some((existing) => existing.id === source.id)) {
      continue;
    }
    state.sourceSeq += 1;
    source.rowKey = `${source.id}#${state.sourceSeq}`;
    state.sources.push(source);
  }
  for (const item of rejected) {
    state.rejections.push(item);
  }
  if (accepted.length > 0) {
    state.batchError = null;
  }
  renderWorkHeader();
  renderParameters();
  renderRejectionNotice();
  renderFileList();
  invalidatePlanAndValidate({ delay: 0, focus: false });
  if (accepted.length > 0 && rejected.length > 0) {
    announceAny(["announce.filesAddedPartial", "announce.filesAdded"], {
      accepted: accepted.length,
      rejected: rejected.length,
      count: accepted.length,
    });
  } else if (accepted.length > 0) {
    announceAny(["announce.filesAdded", "file.received"], { count: accepted.length });
  } else if (rejected.length > 0) {
    announceAny(["announce.filesRejected", "file.rejected"], { count: rejected.length });
  }
  renderFooter();
  return { accepted, rejected };
}

export async function addPaths(paths) {
  const run = inspectChain.then(() => performAddPaths(paths));
  inspectChain = run.catch(() => {});
  return run;
}

function handleFilesDropped(event) {
  if (!state.booted) {
    return;
  }
  const payload = event && event.payload !== undefined ? event.payload : event;
  const paths = Array.isArray(payload) ? payload : payload?.paths;
  state.dragActive = false;
  renderDropOverlay();
  if (!Array.isArray(paths) || paths.length === 0) {
    return;
  }
  if (state.page !== "work" || !state.section) {
    toastEntry(
      ["home.dropFirst", "home.chooseSectionFirst", "file.chooseSection"],
      {},
      "info",
      4000,
    );
    return;
  }
  addPaths(paths);
}

function renderDropOverlay() {
  if (!els.dropOverlay) {
    return;
  }
  const allowed =
    state.dragActive &&
    state.page === "work" &&
    !isEditingLocked() &&
    !isDialogOpen() &&
    !state.picking;
  els.dropOverlay.hidden = !allowed;
  els.dropOverlay.textContent = allowed ? t("file.empty") : "";
}

function getTopDialogId() {
  if (state.dialogStack.length === 0) {
    return null;
  }
  return state.dialogStack[state.dialogStack.length - 1].id;
}

function isDialogOpen() {
  return state.dialogStack.length > 0;
}

function syncDialogVisibility() {
  if (!els.modalLayer) {
    return;
  }
  const top = getTopDialogId();
  const open = Boolean(top);
  els.modalLayer.hidden = !open;
  if (els.settingsDialog) {
    els.settingsDialog.hidden = top !== "settings-dialog";
  }
  if (els.confirmDialog) {
    els.confirmDialog.hidden = top !== "confirm-dialog";
  }
}

function pushDialog(id) {
  const focusBefore =
    document.activeElement && typeof document.activeElement.focus === "function"
      ? document.activeElement
      : null;
  state.dialogStack.push({ id, focusBefore });
  syncDialogVisibility();
}

function popDialog(expectedId) {
  if (state.dialogStack.length === 0) {
    return;
  }
  const top = state.dialogStack[state.dialogStack.length - 1];
  if (expectedId && top.id !== expectedId) {
    return;
  }
  state.dialogStack.pop();
  syncDialogVisibility();
  const target = top.focusBefore;
  if (
    target &&
    target.isConnected &&
    typeof target.focus === "function" &&
    !target.disabled &&
    !(target.closest && target.closest("[hidden]"))
  ) {
    try {
      target.focus({ preventScroll: true });
    } catch {
      // Best effort.
    }
  }
}

function openSettingsDialog() {
  if (!state.booted || getTopDialogId() === "settings-dialog" || state.confirm) {
    return;
  }
  renderSettingsControls();
  refreshSettingsNamingErrors(false);
  pushDialog("settings-dialog");
  syncDialogVisibility();
  renderDropOverlay();
  if (els.settingsLanguage && typeof els.settingsLanguage.focus === "function") {
    try {
      els.settingsLanguage.focus({ preventScroll: true });
    } catch {
      // Best effort.
    }
  }
}

function closeSettingsDialog() {
  if (getTopDialogId() !== "settings-dialog") {
    return;
  }
  popDialog("settings-dialog");
  renderDropOverlay();
  flushSettingsSave();
}

function renderConfirmDialog() {
  if (!els.confirmDialog || !els.confirmTitle || !els.confirmMessage || !els.confirmActions) {
    return;
  }
  const entry = state.confirm;
  if (!entry) {
    els.confirmActions.replaceChildren();
    return;
  }
  els.confirmTitle.textContent = tr(entry.titleKeys, entry.params);
  els.confirmMessage.textContent = tr(entry.messageKeys, entry.params);
  els.confirmActions.replaceChildren();
  const cancel = createElement("button", "button");
  cancel.type = "button";
  cancel.dataset.testid = "confirm-cancel";
  cancel.dataset.focusKey = "confirm-cancel";
  cancel.textContent = tr(entry.cancelKeys, entry.params, ["dialog.cancel", "batch.cancel"]);
  cancel.addEventListener("click", () => resolveConfirm(false));
  const confirm = createElement("button", "button primary");
  confirm.type = "button";
  confirm.dataset.testid = "confirm-ok";
  confirm.dataset.focusKey = "confirm-ok";
  confirm.textContent = tr(entry.confirmKeys, entry.params, ["dialog.confirm", "dialog.ok"]);
  confirm.addEventListener("click", () => resolveConfirm(true));
  els.confirmActions.append(cancel, confirm);
}

function showConfirm(definition) {
  if (state.confirm) {
    resolveConfirm(false);
  }
  return new Promise((resolve) => {
    state.confirm = {
      titleKeys: definition.titleKeys ?? ["dialog.confirm"],
      messageKeys: definition.messageKeys ?? [""],
      params: definition.params ?? {},
      cancelKeys: definition.cancelKeys ?? ["dialog.cancel", "batch.cancel"],
      confirmKeys: definition.confirmKeys ?? ["dialog.confirm", "dialog.ok"],
      resolve,
    };
    renderConfirmDialog();
    pushDialog("confirm-dialog");
    syncDialogVisibility();
    const cancelButton = els.confirmActions.querySelector('[data-testid="confirm-cancel"]');
    if (cancelButton && typeof cancelButton.focus === "function") {
      try {
        cancelButton.focus({ preventScroll: true });
      } catch {
        // Best effort.
      }
    }
  });
}

function resolveConfirm(value) {
  const entry = state.confirm;
  if (!entry) {
    return;
  }
  state.confirm = null;
  if (getTopDialogId() === "confirm-dialog") {
    popDialog("confirm-dialog");
  }
  renderConfirmDialog();
  entry.resolve(Boolean(value));
}

function getFocusable(root) {
  if (!root) {
    return [];
  }
  const selector =
    'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
  return [...root.querySelectorAll(selector)].filter((element) => {
    if (element.hidden) {
      return false;
    }
    if (element.closest && element.closest("[hidden]")) {
      return false;
    }
    if (typeof element.getClientRects === "function" && element.getClientRects().length === 0) {
      return false;
    }
    return true;
  });
}

function handleDocumentKeydown(event) {
  const top = getTopDialogId();
  if (!top) {
    return;
  }
  if (event.key === "Escape") {
    event.preventDefault();
    if (top === "confirm-dialog") {
      resolveConfirm(false);
    } else if (top === "settings-dialog") {
      closeSettingsDialog();
    }
    return;
  }
  if (event.key !== "Tab") {
    return;
  }
  const dialog = top === "confirm-dialog" ? els.confirmDialog : els.settingsDialog;
  const focusable = getFocusable(dialog);
  if (focusable.length === 0) {
    event.preventDefault();
    return;
  }
  const first = focusable[0];
  const last = focusable[focusable.length - 1];
  const active = document.activeElement;
  if (event.shiftKey) {
    if (active === first || !dialog.contains(active)) {
      event.preventDefault();
      last.focus();
    }
  } else if (active === last || !dialog.contains(active)) {
    event.preventDefault();
    first.focus();
  }
}

async function handleSettingsReset() {
  if (isSettingsLocked()) {
    return;
  }
  const accepted = await showConfirm({
    titleKeys: ["dialog.reset.title", "settings.resetConfirmTitle"],
    messageKeys: ["dialog.reset.message", "settings.resetConfirmMessage"],
    cancelKeys: ["dialog.cancel", "batch.cancel"],
    confirmKeys: ["dialog.reset.confirm", "settings.resetDefaults", "dialog.confirm"],
  });
  if (!accepted) {
    return;
  }
  await applyResetDefaults();
}

async function applyResetDefaults() {
  const previousLanguage = state.settings.language;
  state.settings = normalizeSettings(DEFAULT_SETTINGS);
  state.missingDirectory = false;
  if (state.page === "work") {
    if (state.section === "pdf") {
      const nextOperation = isOperationAllowed("pdf", state.settings.targets.pdf)
        ? state.settings.targets.pdf
        : getDefaultOperation("pdf");
      if (nextOperation && nextOperation !== state.operation) {
        state.operation = nextOperation;
        state.params = defaultParameters("pdf", "pdf", nextOperation);
        state.overrides = {};
        state.collectionEpoch += 1;
      }
      state.target = "pdf";
    } else if (state.section) {
      const nextTarget = isTargetAllowed(state.section, state.settings.targets[state.section])
        ? state.settings.targets[state.section]
        : getDefaultTarget(state.section);
      if (nextTarget && nextTarget !== state.target) {
        const changed = applyTargetChange(
          {
            section: state.section,
            target: state.target,
            operation: state.operation,
            params: state.params,
            overrides: state.overrides,
          },
          nextTarget,
        );
        state.target = changed.target;
        state.params = changed.params;
      }
    }
  }
  markSettingsDirty(true);
  if (previousLanguage !== state.settings.language) {
    setLanguage(state.settings.language);
  } else {
    renderTopbar();
    if (state.page === "work") {
      renderWorkFull();
      invalidatePlanAndValidate({ delay: 0, focus: false });
    }
    renderSettingsControls();
  }
  if (state.page === "work") {
    invalidatePlanAndValidate({ delay: 0, focus: false });
  }
  refreshSettingsNamingErrors(false);
  if (els.settingsReset && typeof els.settingsReset.focus === "function") {
    try {
      els.settingsReset.focus({ preventScroll: true });
    } catch {
      // Best effort.
    }
  }
}

async function handleCloseRequested() {
  if (closeHandling) {
    return;
  }
  closeHandling = true;
  try {
    if (state.startPromise) {
      try {
        await state.startPromise;
      } catch {
        // Start failure is already rendered.
      }
    }
    if (state.finishRequested) {
      return;
    }
    if (state.running) {
      const finish = await showConfirm({
        titleKeys: ["dialog.closeRunning.title", "dialog.close.title", "batch.closeTitle"],
        messageKeys: ["dialog.closeRunning.message", "dialog.close.message"],
        cancelKeys: ["dialog.continueProcessing", "dialog.continue", "dialog.cancel"],
        confirmKeys: ["dialog.exitAfterCompletion", "dialog.exitAfter", "dialog.finishThenExit"],
      });
      if (!finish) {
        return;
      }
      state.finishRequested = true;
      renderTopbar();
      renderFooter();
      try {
        await invoke("finish_then_exit");
      } catch (error) {
        state.finishRequested = false;
        notifyErrorCode(extractErrorCode(error));
        renderTopbar();
        renderHeaderAndLocks();
      }
      return;
    }
    await flushSettingsSave();
    try {
      await invoke("finish_then_exit");
    } catch (error) {
      notifyErrorCode(extractErrorCode(error));
    }
  } finally {
    closeHandling = false;
  }
}

function onDragEnter() {
  if (
    state.page !== "work" ||
    isEditingLocked() ||
    isDialogOpen() ||
    state.picking
  ) {
    state.dragActive = false;
  } else {
    state.dragActive = true;
  }
  renderDropOverlay();
}

function onDragLeave() {
  state.dragActive = false;
  renderDropOverlay();
}

async function registerTauriEvents() {
  await listenEvent("files-dropped", handleFilesDropped);
  await listenEvent("tauri://drag-enter", onDragEnter);
  await listenEvent("tauri://drag-over", onDragEnter);
  await listenEvent("tauri://drag-leave", onDragLeave);
  await listenEvent("drag-hover", onDragEnter);
  await listenEvent("drag-leave", onDragLeave);
  await listenEvent("close-requested", handleCloseRequested);
  await listenEvent("close-request", handleCloseRequested);
}

async function boot() {
  cacheDom();
  setupDynamicDom();
  bindStaticEvents();
  setPageVisibility();
  renderToasts();
  renderSettingsSaveState();
  try {
    const response = await invoke("bootstrap");
    const source = response && typeof response === "object" ? response : {};
    const rawSettings = source.settings ?? source.config ?? {};
    state.settings = normalizeSettings(rawSettings);
    state.missingDirectory = calculateMissingDirectory(source, rawSettings);
    const localeSource =
      source.locales ??
      source.languagePacks ??
      source.language_packs ??
      source.packs ??
      {};
    const packs = normalizeLocales(localeSource);
    initI18n({
      packs,
      language: state.settings.language,
    });
    setCapabilities(
      source.capabilities ??
        source.capabilityTable ??
        source.capability_table ??
        source.capability ??
        source.sections ??
        {},
    );
    state.booted = true;
    bindLanguageListener();
    renderTopbar();
    renderHomeExtensions();
    showHomePage();
    renderSettingsControls();
    renderSettingsSaveState();
    await registerTauriEvents();
  } catch {
    initI18n({ packs: {}, language: "zh-CN" });
    state.booted = false;
    renderTopbar();
    setPageVisibility();
  }
}

bootPromise = boot();
