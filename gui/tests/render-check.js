const ERROR_CODES = Object.freeze([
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

const SKIPPED_CODES = new Set(["SPECIAL", "UNSUPPORTED", "EXISTS"]);
const LANGUAGES = Object.freeze(["zh-CN", "en-US"]);
const LIMIT_CATEGORIES = Object.freeze([
  "image",
  "pdf.merge",
  "pdf.split",
  "pdf.other",
]);

const LIMIT_KEY_CANDIDATES = Object.freeze({
  image: [
    "limits.image",
    "error.LIMIT.limits.image",
    "limit.image",
    "limits.image.full",
  ],
  "pdf.merge": [
    "limits.pdf.merge",
    "error.LIMIT.limits.pdf.merge",
    "limit.pdf.merge",
    "limits.pdfMerge",
  ],
  "pdf.split": [
    "limits.pdf.split",
    "error.LIMIT.limits.pdf.split",
    "limit.pdf.split",
    "limits.pdfSplit",
  ],
  "pdf.other": [
    "limits.pdf.other",
    "error.LIMIT.limits.pdf.other",
    "limit.pdf.other",
    "limits.pdfOther",
  ],
});

const KEY_PREFIXES = new Set([
  "announce",
  "audio",
  "batch",
  "cancel",
  "dialog",
  "engine",
  "error",
  "export",
  "file",
  "home",
  "image",
  "limits",
  "media",
  "naming",
  "open",
  "parameters",
  "pdf",
  "preview",
  "progress",
  "settings",
  "status",
  "target",
  "toast",
  "video",
]);

const IMAGE_EXTENSIONS = [
  "png",
  "jpg",
  "jpeg",
  "webp",
  "gif",
  "bmp",
  "tiff",
  "tif",
  "avif",
];

const IMAGE_TARGETS = ["png", "jpg", "webp", "gif", "bmp", "tiff", "avif"];

const AUDIO_EXTENSIONS = [
  "mp3",
  "wav",
  "flac",
  "ogg",
  "m4a",
  "aac",
  "opus",
];

const AUDIO_TARGETS = ["mp3", "wav", "flac", "ogg", "m4a", "aac", "opus"];

const VIDEO_EXTENSIONS = ["mp4", "mkv", "webm", "mov", "avi"];
const VIDEO_TARGETS = ["mp4", "mkv", "webm", "mov", "avi"];
const PDF_OPERATIONS = ["merge", "split", "rotate", "extract", "compress"];

const EXPECTED_RECORD_COUNT = 46;

const harness = {
  packs: null,
  capabilitiesPayload: null,
  inspectEntries: new Map(),
  nextBatchItems: [],
  batchSequence: 0,
};

let currentLanguage = "zh-CN";
let records = [];

function delay(milliseconds) {
  return new Promise((resolve) => {
    window.setTimeout(resolve, milliseconds);
  });
}

function waitFor(predicate, label, timeout = 8000) {
  const started = performance.now();
  return new Promise((resolve, reject) => {
    const tick = () => {
      let value;
      try {
        value = predicate();
      } catch (error) {
        reject(error);
        return;
      }
      if (value) {
        resolve(value);
        return;
      }
      if (performance.now() - started >= timeout) {
        reject(new Error(`Timed out waiting for ${label}.`));
        return;
      }
      window.setTimeout(tick, 20);
    };
    tick();
  });
}

async function settle() {
  await delay(0);
  await new Promise((resolve) => {
    window.requestAnimationFrame(() => {
      window.requestAnimationFrame(() => resolve());
    });
  });
  await delay(20);
}

function normalizeWhitespace(value) {
  return String(value ?? "")
    .replace(/\s+/g, " ")
    .trim();
}

function textOf(element) {
  return normalizeWhitespace(element ? element.textContent : "");
}

function baseName(path) {
  const text = String(path ?? "").replace(/[\\/]+$/g, "");
  const index = Math.max(text.lastIndexOf("\\"), text.lastIndexOf("/"));
  return index >= 0 ? text.slice(index + 1) : text;
}

function escapeRegExp(value) {
  return String(value).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function describeUrl(url) {
  return typeof url === "string" ? url : url.href;
}

async function fetchText(url) {
  const response = await fetch(url, { cache: "no-store" });
  if (!response.ok) {
    throw new Error(`HTTP ${response.status} while loading ${describeUrl(url)}.`);
  }
  return response.text();
}

async function fetchJson(url) {
  const response = await fetch(url, { cache: "no-store" });
  if (!response.ok) {
    throw new Error(`HTTP ${response.status} while loading ${describeUrl(url)}.`);
  }
  return response.json();
}

function cloneJson(value) {
  return JSON.parse(JSON.stringify(value));
}

function normalizeExtensionList(list) {
  if (!Array.isArray(list)) {
    return [];
  }
  return list.map((entry) =>
    String(entry ?? "")
      .replace(/^\./, "")
      .toLowerCase(),
  );
}

function hasExtension(list, extension) {
  return normalizeExtensionList(list).includes(String(extension).toLowerCase());
}

function makeCapabilityEntry(section, extensions, targets, defaults) {
  const defaultTarget = defaults.target;
  const defaultOperation = defaults.operation;
  const entry = {
    id: section,
    section,
    name: section,
    key: section,
    extensions: [...extensions],
    acceptedExtensions: [...extensions],
    accepted_extensions: [...extensions],
    accepted: [...extensions],
    inputs: [...extensions],
    inputExtensions: [...extensions],
    input_extensions: [...extensions],
    allowedExtensions: [...extensions],
    allowed_extensions: [...extensions],
    allowed: [...extensions],
    accept: [...extensions],
    formats: [...extensions],
    targets: [...targets],
    outputs: [...targets],
    outputFormats: [...targets],
    output_formats: [...targets],
    allowedTargets: [...targets],
    allowed_targets: [...targets],
    targetOptions: [...targets],
    defaultTarget,
    default_target: defaultTarget,
    defaultOutput: defaultTarget,
    default_output: defaultTarget,
    targetDefault: defaultTarget,
    target_default: defaultTarget,
    default: defaultTarget,
    defaults: {
      target: defaultTarget,
    },
  };
  if (defaultOperation) {
    entry.operations = [...PDF_OPERATIONS];
    entry.pdfOperations = [...PDF_OPERATIONS];
    entry.pdf_operations = [...PDF_OPERATIONS];
    entry.allowedOperations = [...PDF_OPERATIONS];
    entry.allowed_operations = [...PDF_OPERATIONS];
    entry.actions = [...PDF_OPERATIONS];
    entry.defaultOperation = defaultOperation;
    entry.default_operation = defaultOperation;
    entry.defaultAction = defaultOperation;
    entry.default_action = defaultOperation;
    entry.operationDefault = defaultOperation;
    entry.operation_default = defaultOperation;
    entry.defaults.operation = defaultOperation;
  }
  return entry;
}

function buildSectionMap() {
  return {
    image: makeCapabilityEntry("image", IMAGE_EXTENSIONS, IMAGE_TARGETS, {
      target: "jpg",
    }),
    audio: makeCapabilityEntry("audio", AUDIO_EXTENSIONS, AUDIO_TARGETS, {
      target: "mp3",
    }),
    video: makeCapabilityEntry("video", VIDEO_EXTENSIONS, VIDEO_TARGETS, {
      target: "mp4",
    }),
    pdf: makeCapabilityEntry("pdf", ["pdf"], ["pdf"], {
      target: "pdf",
      operation: "merge",
    }),
  };
}

function buildCapabilityCandidates() {
  const sectionMap = buildSectionMap();
  const entries = Object.values(sectionMap);
  return [
    sectionMap,
    entries,
    { sections: sectionMap },
    { sections: entries },
    { capabilities: sectionMap },
    { capabilities: entries },
    { capabilityTable: sectionMap },
    { capabilityTable: entries },
    { entries },
    { items: entries },
    { list: entries },
  ];
}

function capabilitiesLookValid(forms) {
  const sections = ["image", "audio", "video", "pdf"];
  for (const section of sections) {
    if (!forms.getSectionCapability(section)) {
      return false;
    }
  }
  const imageExtensions = forms.getAcceptedExtensions("image");
  const pdfExtensions = forms.getAcceptedExtensions("pdf");
  if (!hasExtension(imageExtensions, "png")) {
    return false;
  }
  if (!hasExtension(imageExtensions, "jpeg")) {
    return false;
  }
  if (!hasExtension(pdfExtensions, "pdf")) {
    return false;
  }
  if (
    String(forms.getDefaultTarget("image") ?? "").toLowerCase() !== "jpg"
  ) {
    return false;
  }
  if (
    String(forms.getDefaultOperation("pdf") ?? "").toLowerCase() !== "merge"
  ) {
    return false;
  }
  const imageCapability = forms.getSectionCapability("image");
  if (
    !imageCapability ||
    !Array.isArray(imageCapability.targets) ||
    imageCapability.targets.length !== IMAGE_TARGETS.length
  ) {
    return false;
  }
  const pdfCapability = forms.getSectionCapability("pdf");
  if (
    !pdfCapability ||
    !Array.isArray(pdfCapability.operations) ||
    pdfCapability.operations.length !== PDF_OPERATIONS.length
  ) {
    return false;
  }
  return true;
}

async function prepareDocument() {
  if (document.readyState === "loading") {
    await new Promise((resolve) => {
      document.addEventListener("DOMContentLoaded", resolve, { once: true });
    });
  }
  const indexUrl = new URL("../web/index.html", import.meta.url);
  const html = await fetchText(indexUrl);
  const parsed = new DOMParser().parseFromString(html, "text/html");
  for (const script of parsed.querySelectorAll("script")) {
    script.remove();
  }
  const bodyAttributes = [...parsed.body.attributes].map((attribute) => [
    attribute.name,
    attribute.value,
  ]);
  for (const attribute of [...document.body.attributes]) {
    document.body.removeAttribute(attribute.name);
  }
  for (const [name, value] of bodyAttributes) {
    document.body.setAttribute(name, value);
  }
  document.body.innerHTML = parsed.body.innerHTML;
  document.title = "format-forge render check";

  const stylesheetUrl = new URL("../web/style.css", import.meta.url).href;
  const existing = document.querySelector(`link[rel="stylesheet"][href="${stylesheetUrl}"]`);
  if (!existing) {
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.href = stylesheetUrl;
    document.head.append(link);
  }
}

async function resolveCapabilities(forms) {
  let lastError = null;
  const candidates = buildCapabilityCandidates();
  for (const candidate of candidates) {
    const payload = cloneJson(candidate);
    try {
      forms.setCapabilities(payload);
      if (capabilitiesLookValid(forms)) {
        return payload;
      }
    } catch (error) {
      lastError = error;
    }
  }
  const suffix = lastError ? ` Last error: ${lastError.message}` : "";
  throw new Error(`Could not establish the capability table for render-check.${suffix}`);
}

function buildInitialSettings() {
  return {
    schema: 1,
    language: "zh-CN",
    targets: {
      image: "jpg",
      audio: "mp3",
      video: "mp4",
      pdf: "merge",
    },
    export: {
      mode: "source",
      directory: null,
    },
    naming: {
      prefix: "",
      suffix: "",
    },
  };
}

function planOutputPath(section, operation, id, target) {
  const safeId = String(id).replace(/[^A-Za-z0-9_-]/g, "_");
  if (section === "pdf" && operation === "split") {
    return `C:\\forge-render-check\\out\\${safeId}.pages`;
  }
  if (section === "pdf") {
    return `C:\\forge-render-check\\out\\${safeId}.pdf`;
  }
  const normalizedTarget = String(target || "bin").toLowerCase();
  return `C:\\forge-render-check\\out\\${safeId}.${normalizedTarget}`;
}

async function invokeStub(command, args) {
  const params = args && typeof args === "object" ? args : {};

  switch (command) {
    case "bootstrap":
      return {
        settings: buildInitialSettings(),
        locales: harness.packs,
        capabilities: harness.capabilitiesPayload,
        missingDirectory: false,
      };

    case "save_settings":
      return true;

    case "pick_files":
      return [];

    case "pick_directory":
      return null;

    case "inspect": {
      const paths = Array.isArray(params.paths) ? params.paths : [];
      const accepted = [];
      for (const rawPath of paths) {
        const path = String(rawPath);
        const entry = harness.inspectEntries.get(path);
        if (!entry) {
          throw new Error(`No inspect fixture registered for ${path}.`);
        }
        accepted.push({
          id: entry.id,
          name: entry.name,
          path: entry.path,
          bytes: entry.bytes,
        });
      }
      return { accepted, rejected: [] };
    }

    case "plan": {
      const revision = params.revision;
      const section = String(params.section ?? "");
      const operation = params.operation === null ? null : String(params.operation ?? "");
      const sourceIds = Array.isArray(params.sourceIds)
        ? params.sourceIds.map((id) => String(id))
        : [];
      const target = String(params.target ?? "").toLowerCase();

      if (section === "pdf" && operation === "merge") {
        return {
          revision,
          items: [],
          mergeOutput: "C:\\forge-render-check\\out\\merged.pdf",
          blockingErrors: [],
        };
      }

      return {
        revision,
        items: sourceIds.map((id) => ({
          id,
          output: planOutputPath(section, operation, id, target),
        })),
        blockingErrors: [],
      };
    }

    case "start": {
      harness.batchSequence += 1;
      const batchId = `render-check-${harness.batchSequence}`;
      const items = harness.nextBatchItems.map((item) => ({
        id: String(item.id),
        state: String(item.state),
        reason: item.reason ?? null,
        detail: item.detail ?? null,
        processedUs: null,
        durationUs: null,
        output: null,
      }));
      return {
        batchId,
        snapshot: {
          batchId,
          revision: 1,
          items,
        },
      };
    }

    case "snapshot": {
      const batchId = params.batchId ?? null;
      return {
        batchId,
        revision: 1,
        unchanged: true,
      };
    }

    case "cancel":
      return {};

    case "open_results":
      return { failed: [] };

    case "finish_then_exit":
      return true;

    default:
      return null;
  }
}

function installTauriStub() {
  window.__TAURI__ = {
    core: {
      invoke: (command, args) => Promise.resolve(invokeStub(command, args)),
    },
  };
}

function findFileRow(rowId) {
  const wanted = String(rowId);
  for (const row of document.querySelectorAll("#file-list .file-row")) {
    if (row.dataset.rowId === wanted) {
      return row;
    }
  }
  return null;
}

function addCollectedValue(target, seen, kind, value) {
  const text = normalizeWhitespace(value);
  if (!text) {
    return;
  }
  const key = `${kind}\u0000${text}`;
  if (seen.has(key)) {
    return;
  }
  seen.add(key);
  target.push({ kind, value: text });
}

function readRowDiagnostic(row) {
  const statusCell = row ? row.querySelector(".status-cell") : null;
  if (!statusCell) {
    return {
      statusCellMissing: true,
      statusText: "",
      reason: "",
      action: "",
      values: [],
      hasTooltip: false,
      hasAccessibleName: false,
    };
  }

  const statusText = textOf(statusCell.querySelector(".status-text"));
  const helps = [...statusCell.querySelectorAll(".field-help")].map((node) =>
    normalizeWhitespace(node.textContent),
  );
  const values = [];
  const seen = new Set();

  for (const element of row.querySelectorAll("[title]")) {
    addCollectedValue(values, seen, "title", element.getAttribute("title"));
  }

  for (const element of row.querySelectorAll("[aria-label]")) {
    addCollectedValue(values, seen, "aria-label", element.getAttribute("aria-label"));
  }

  for (const element of row.querySelectorAll("[aria-valuetext]")) {
    addCollectedValue(
      values,
      seen,
      "aria-valuetext",
      element.getAttribute("aria-valuetext"),
    );
  }

  for (const element of row.querySelectorAll("button")) {
    const name = element.getAttribute("aria-label") || element.textContent;
    addCollectedValue(values, seen, "button-name", name);
  }

  for (const element of row.querySelectorAll("input, select, textarea")) {
    let name = element.getAttribute("aria-label") || "";
    if (!name && element.labels && element.labels.length > 0) {
      name = [...element.labels]
        .map((label) => normalizeWhitespace(label.textContent))
        .filter(Boolean)
        .join(" ");
    }
    if (!name) {
      const placeholder = element.getAttribute("placeholder");
      if (placeholder) {
        name = placeholder;
      }
    }
    addCollectedValue(values, seen, "control-name", name);
  }

  for (const element of row.querySelectorAll("progress")) {
    addCollectedValue(
      values,
      seen,
      "progress-name",
      element.getAttribute("aria-label"),
    );
    addCollectedValue(
      values,
      seen,
      "progress-value",
      element.getAttribute("aria-valuetext"),
    );
  }

  const hasTooltip = values.some((entry) => entry.kind === "title");
  const hasAccessibleName = values.some((entry) =>
    ["aria-label", "button-name", "control-name", "progress-name"].includes(entry.kind),
  );

  return {
    statusCellMissing: false,
    statusText,
    reason: helps[0] ?? "",
    action: helps[1] ?? "",
    values,
    hasTooltip,
    hasAccessibleName,
  };
}

function hasUnresolvedPlaceholder(text) {
  return /\{[A-Za-z_][A-Za-z0-9_]*\}/.test(text);
}

function looksLikeTranslationKey(text) {
  if (!/^[a-z][A-Za-z0-9_-]*(?:\.[A-Za-z0-9_-]+)+$/.test(text)) {
    return false;
  }
  const prefix = text.split(".")[0];
  return KEY_PREFIXES.has(prefix);
}

function containsStandaloneCode(text, code) {
  if (!text || !code) {
    return false;
  }
  const expression = new RegExp(
    `(^|[^A-Za-z0-9_])${escapeRegExp(code)}($|[^A-Za-z0-9_])`,
  );
  return expression.test(text);
}

function checkGenericRenderedValue(value, label, errors) {
  if (!value) {
    return;
  }
  if (hasUnresolvedPlaceholder(value)) {
    errors.push(`${label} contains an unresolved placeholder.`);
  }
  if (looksLikeTranslationKey(value)) {
    errors.push(`${label} still looks like a translation key: ${value}`);
  }
  if (
    value === "undefined" ||
    value === "null" ||
    value === "[object Object]"
  ) {
    errors.push(`${label} contains a raw JavaScript placeholder value.`);
  }
}

function checkDiagnosticValue(value, label, code, errors) {
  if (!value) {
    errors.push(`${label} is empty.`);
    return;
  }
  checkGenericRenderedValue(value, label, errors);
  if (containsStandaloneCode(value, code)) {
    errors.push(`${label} exposes the raw diagnostic code ${code}.`);
  }
}

function requireLocaleString(pack, key, errors) {
  const value = pack ? pack[key] : undefined;
  if (typeof value !== "string" || normalizeWhitespace(value).length === 0) {
    errors.push(`Missing or empty locale key ${key}.`);
    return null;
  }
  return value;
}

function selectLimitText(pack, category, errors) {
  const candidates = LIMIT_KEY_CANDIDATES[category];
  if (!candidates) {
    errors.push(`Unknown LIMIT category ${category}.`);
    return null;
  }
  for (const key of candidates) {
    const value = pack ? pack[key] : undefined;
    if (typeof value === "string" && normalizeWhitespace(value).length > 0) {
      return value;
    }
  }
  errors.push(`No localized LIMIT detail key exists for ${category}.`);
  return null;
}

function expectedDiagnostic(pack, code, category, errors) {
  let reason = null;
  const reasonTemplate = requireLocaleString(pack, `error.${code}.reason`, errors);
  if (reasonTemplate !== null) {
    if (code === "LIMIT") {
      const limits = selectLimitText(pack, category, errors);
      if (!reasonTemplate.includes("{limits}")) {
        errors.push(`Locale key error.LIMIT.reason does not contain {limits}.`);
      }
      if (limits !== null) {
        reason = reasonTemplate.split("{limits}").join(limits);
      }
    } else {
      reason = reasonTemplate;
    }
  }

  const action = requireLocaleString(pack, `error.${code}.action`, errors);

  if (reason !== null && hasUnresolvedPlaceholder(reason)) {
    errors.push("Expected LIMIT reason still contains an unresolved placeholder.");
  }
  if (action !== null && hasUnresolvedPlaceholder(action)) {
    errors.push("Expected action contains an unresolved placeholder.");
  }

  return { reason, action };
}

function evaluateDescriptor(descriptor, language) {
  const errors = [];
  const pack = harness.packs[language];
  const row = findFileRow(descriptor.rowId);

  if (!row) {
    errors.push(`Row ${descriptor.rowId} was not rendered.`);
  }

  const actual = row
    ? readRowDiagnostic(row)
    : {
        statusCellMissing: true,
        statusText: "",
        reason: "",
        action: "",
        values: [],
        hasTooltip: false,
        hasAccessibleName: false,
      };

  if (actual.statusCellMissing) {
    errors.push(`Status cell for row ${descriptor.rowId} was not rendered.`);
  }

  const expected = expectedDiagnostic(
    pack,
    descriptor.code,
    descriptor.limitCategory,
    errors,
  );

  const statusKey =
    descriptor.state === "skipped" ? "status.skipped" : "status.failed";
  const expectedStatus = requireLocaleString(pack, statusKey, errors);

  if (expectedStatus !== null) {
    if (
      normalizeWhitespace(actual.statusText) !==
      normalizeWhitespace(expectedStatus)
    ) {
      errors.push(
        `Status mismatch: expected "${normalizeWhitespace(expectedStatus)}", got "${actual.statusText}".`,
      );
    }
  }

  if (expected.reason !== null) {
    if (
      normalizeWhitespace(actual.reason) !==
      normalizeWhitespace(expected.reason)
    ) {
      errors.push(
        `Reason mismatch: expected "${normalizeWhitespace(expected.reason)}", got "${actual.reason}".`,
      );
    }
  }

  if (expected.action !== null) {
    if (
      normalizeWhitespace(actual.action) !==
      normalizeWhitespace(expected.action)
    ) {
      errors.push(
        `Action mismatch: expected "${normalizeWhitespace(expected.action)}", got "${actual.action}".`,
      );
    }
  }

  checkDiagnosticValue(actual.reason, "Reason", descriptor.code, errors);
  checkDiagnosticValue(actual.action, "Action", descriptor.code, errors);
  checkDiagnosticValue(actual.statusText, "Status", descriptor.code, errors);

  if (actual.values.length === 0) {
    errors.push("No tooltip or accessible-name text was collected for this row.");
  }
  if (!actual.hasTooltip) {
    errors.push("No title tooltip was rendered for this row.");
  }
  if (!actual.hasAccessibleName) {
    errors.push("No accessible name was rendered for this row.");
  }

  for (const entry of actual.values) {
    checkGenericRenderedValue(
      entry.value,
      `${entry.kind} text`,
      errors,
    );
  }

  if (document.documentElement.lang !== language) {
    errors.push(
      `document.lang mismatch: expected ${language}, got ${document.documentElement.lang}.`,
    );
  }

  const renderedTooltipNames = actual.values.map(
    (entry) => `${entry.kind}: ${entry.value}`,
  );

  return {
    language,
    label: descriptor.label,
    code: descriptor.code,
    limitCategory: descriptor.limitCategory ?? null,
    passed: errors.length === 0,
    status: actual.statusText,
    reason: actual.reason,
    action: actual.action,
    tooltipAndAccessibleNames: renderedTooltipNames,
    errors,
  };
}

function makeSourceSpec(id, extension, bytes = 1024) {
  const fileName = `${id}.${extension}`;
  return {
    id,
    name: fileName,
    path: `C:\\forge-render-check\\input\\${fileName}`,
    bytes,
  };
}

function setInspectFixtures(sourceSpecs) {
  harness.inspectEntries = new Map();
  for (const spec of sourceSpecs) {
    harness.inspectEntries.set(spec.path, spec);
  }
}

async function addSources(appApi, sourceSpecs) {
  setInspectFixtures(sourceSpecs);
  await appApi.addPaths(sourceSpecs.map((spec) => spec.path));
  await waitFor(
    () =>
      document.querySelectorAll("#file-list .file-row").length >= sourceSpecs.length,
    "accepted source rows",
  );
  const rejection = document.getElementById("rejection-notice");
  if (rejection && !rejection.hidden && textOf(rejection)) {
    throw new Error(`Sources were rejected during render-check setup: ${textOf(rejection)}`);
  }
}

function waitForStartEnabled() {
  return waitFor(() => {
    const button = document.getElementById("start-button");
    return button && !button.disabled ? button : null;
  }, "Start button to become enabled").catch((error) => {
    const banner = document.getElementById("batch-banner");
    const invalid = [...document.querySelectorAll('[aria-invalid="true"]')]
      .map((element) => element.id || element.tagName)
      .join(", ");
    throw new Error(
      `${error.message} Banner: "${textOf(banner)}". Invalid fields: "${invalid}".`,
    );
  });
}

async function startBatch(snapshotItems) {
  harness.nextBatchItems = snapshotItems.map((item) => ({ ...item }));
  const startButton = await waitForStartEnabled();
  startButton.click();
  await waitFor(() => {
    const newBatch = document.getElementById("new-batch-button");
    return newBatch && !newBatch.hidden ? newBatch : null;
  }, "batch completion").catch((error) => {
    const banner = document.getElementById("batch-banner");
    const rows = document.querySelectorAll("#file-list .file-row").length;
    throw new Error(
      `${error.message} Rows: ${rows}. Banner: "${textOf(banner)}".`,
    );
  });
  await settle();
}

async function resetBatch() {
  const newBatch = document.getElementById("new-batch-button");
  if (!newBatch || newBatch.hidden) {
    throw new Error("New-batch button is unavailable after batch completion.");
  }
  newBatch.click();
  await waitFor(() => {
    const button = document.getElementById("new-batch-button");
    const rowCount = document.querySelectorAll("#file-list .file-row").length;
    return button && button.hidden && rowCount === 0;
  }, "new-batch reset");
  await settle();
}

async function goHomePage() {
  const home = document.getElementById("home-page");
  if (!home) {
    throw new Error("Home page element is missing.");
  }
  if (!home.hidden) {
    return;
  }
  const navHome = document.getElementById("nav-home");
  if (!navHome || navHome.disabled) {
    throw new Error("Cannot navigate back to the home page.");
  }
  navHome.click();
  await delay(40);
  const confirmDialog = document.getElementById("confirm-dialog");
  if (confirmDialog && !confirmDialog.hidden) {
    const ok = confirmDialog.querySelector('[data-testid="confirm-ok"]');
    if (!ok) {
      throw new Error("A confirmation dialog blocked home navigation.");
    }
    ok.click();
  }
  await waitFor(() => !home.hidden, "home page");
  await settle();
}

async function enterSection(section) {
  await goHomePage();
  const card = document.querySelector(
    `.home-card[data-section="${section}"]`,
  );
  if (!card) {
    throw new Error(`Home entry for section ${section} is missing.`);
  }
  card.click();
  await waitFor(() => {
    const page = document.getElementById("work-page");
    return page && !page.hidden ? page : null;
  }, `work page for ${section}`);
  await settle();
}

async function selectPdfOperation(operation) {
  const selector = `input[name="pdf-operation"][value="${operation}"]`;
  let input = document.querySelector(selector);
  if (!input) {
    throw new Error(`PDF operation control ${operation} is missing.`);
  }
  if (!input.checked) {
    input.click();
  }
  await waitFor(() => {
    const selected = document.querySelector(selector);
    return selected && selected.checked ? selected : null;
  }, `PDF operation ${operation}`);
  await settle();
}

async function switchLanguage(language) {
  if (currentLanguage === language) {
    return;
  }
  if (!LANGUAGES.includes(language)) {
    throw new Error(`Unsupported language ${language}.`);
  }
  const openSettings = document.getElementById("open-settings");
  const settingsDialog = document.getElementById("settings-dialog");
  const closeSettings = document.getElementById("settings-close");
  if (!openSettings || !settingsDialog || !closeSettings) {
    throw new Error("Settings dialog controls are missing.");
  }

  openSettings.click();
  await waitFor(() => !settingsDialog.hidden, "settings dialog");
  const select = document.getElementById("settings-language");
  if (!select) {
    throw new Error("Language selector is missing.");
  }
  select.value = language;
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await waitFor(
    () => document.documentElement.lang === language,
    `document language ${language}`,
  );
  await settle();
  closeSettings.click();
  await waitFor(() => settingsDialog.hidden, "settings dialog close");
  await settle();
  currentLanguage = language;
}

async function executeScenario(appApi, descriptors, sourceSpecs, snapshotItems) {
  await addSources(appApi, sourceSpecs);
  await startBatch(snapshotItems);

  for (const language of LANGUAGES) {
    await switchLanguage(language);
    await settle();
    for (const descriptor of descriptors) {
      records.push(evaluateDescriptor(descriptor, language));
    }
  }

  await switchLanguage("zh-CN");
  await settle();
}

function imageCodeSourcesAndItems() {
  const specs = ERROR_CODES.map((code) =>
    makeSourceSpec(`code-${code}`, "png", 1024),
  );
  const items = ERROR_CODES.map((code) => ({
    id: `code-${code}`,
    state: SKIPPED_CODES.has(code) ? "skipped" : "failed",
    reason: code,
    detail: null,
  }));
  const descriptors = ERROR_CODES.map((code) => ({
    code,
    rowId: `code-${code}`,
    state: SKIPPED_CODES.has(code) ? "skipped" : "failed",
    limitCategory: code === "LIMIT" ? "image" : null,
    label: `image / ${code}`,
  }));
  return { specs, items, descriptors };
}

async function runImageMatrix(appApi) {
  const { specs, items, descriptors } = imageCodeSourcesAndItems();
  await executeScenario(appApi, descriptors, specs, items);
  await resetBatch();
  await goHomePage();
}

async function runPdfMergeLimit(appApi) {
  const sources = [
    makeSourceSpec("merge-src-a", "pdf", 2048),
    makeSourceSpec("merge-src-b", "pdf", 2048),
  ];
  const items = [
    {
      id: "merge",
      state: "failed",
      reason: "LIMIT",
      detail: null,
    },
  ];
  const descriptors = [
    {
      code: "LIMIT",
      rowId: "merge",
      state: "failed",
      limitCategory: "pdf.merge",
      label: "pdf merge / LIMIT",
    },
  ];
  await executeScenario(appApi, descriptors, sources, items);
}

async function runPdfSplitLimit(appApi) {
  const sourceId = "limit-split-src";
  const sources = [makeSourceSpec(sourceId, "pdf", 2048)];
  const items = [
    {
      id: sourceId,
      state: "failed",
      reason: "LIMIT",
      detail: null,
    },
  ];
  const descriptors = [
    {
      code: "LIMIT",
      rowId: sourceId,
      state: "failed",
      limitCategory: "pdf.split",
      label: "pdf split / LIMIT",
    },
  ];
  await executeScenario(appApi, descriptors, sources, items);
}

async function runPdfOtherLimit(appApi) {
  const sourceId = "limit-other-src";
  const sources = [makeSourceSpec(sourceId, "pdf", 2048)];
  const items = [
    {
      id: sourceId,
      state: "failed",
      reason: "LIMIT",
      detail: null,
    },
  ];
  const descriptors = [
    {
      code: "LIMIT",
      rowId: sourceId,
      state: "failed",
      limitCategory: "pdf.other",
      label: "pdf rotate / LIMIT",
    },
  ];
  await executeScenario(appApi, descriptors, sources, items);
}

function addCoverageFailures(allRecords) {
  const additions = [];
  for (const language of LANGUAGES) {
    for (const code of ERROR_CODES) {
      const exists = allRecords.some(
        (record) => record.language === language && record.code === code,
      );
      if (!exists) {
        additions.push({
          language,
          label: `coverage / ${code}`,
          code,
          limitCategory: code === "LIMIT" ? null : null,
          passed: false,
          status: "",
          reason: "",
          action: "",
          tooltipAndAccessibleNames: [],
          errors: [`No render-check record exists for ${language} ${code}.`],
        });
      }
    }
    for (const category of LIMIT_CATEGORIES) {
      const exists = allRecords.some(
        (record) =>
          record.language === language &&
          record.code === "LIMIT" &&
          record.limitCategory === category,
      );
      if (!exists) {
        additions.push({
          language,
          label: `coverage / LIMIT ${category}`,
          code: "LIMIT",
          limitCategory: category,
          passed: false,
          status: "",
          reason: "",
          action: "",
          tooltipAndAccessibleNames: [],
          errors: [
            `No LIMIT detail record exists for ${language} category ${category}.`,
          ],
        });
      }
    }
  }
  return [...allRecords, ...additions];
}

function finalizeResult(allRecords) {
  const completeRecords = addCoverageFailures(allRecords);
  const failed = completeRecords.filter((record) => !record.passed).length;
  const passed =
    failed === 0 &&
    completeRecords.length === EXPECTED_RECORD_COUNT &&
    allRecords.length === EXPECTED_RECORD_COUNT;

  const result = {
    passed,
    total: completeRecords.length,
    expected: EXPECTED_RECORD_COUNT,
    failed,
    records: completeRecords,
  };
  window.__RENDER_CHECK_RESULT__ = result;
  document.documentElement.dataset.renderCheck = passed ? "passed" : "failed";
  return result;
}

function installReportStyles() {
  if (document.getElementById("render-check-report-style")) {
    return;
  }
  const style = document.createElement("style");
  style.id = "render-check-report-style";
  style.textContent = `
    body.render-check-report {
      margin: 0;
      padding: 24px;
      background: #f4f6f8;
      color: #17212b;
      font-family: "Segoe UI", Arial, sans-serif;
      line-height: 1.45;
    }
    #render-check-report {
      max-width: 1280px;
      margin: 0 auto;
    }
    #render-check-report h1 {
      margin: 0 0 8px;
      font-size: 26px;
    }
    #render-check-report h2 {
      margin: 28px 0 10px;
      font-size: 20px;
    }
    .rc-summary {
      padding: 12px 16px;
      border-radius: 8px;
      border: 1px solid #a9b4c0;
      background: #ffffff;
      font-weight: 700;
    }
    .rc-summary.pass {
      border-color: #2c7a4b;
      background: #eaf7ef;
      color: #185c35;
    }
    .rc-summary.fail {
      border-color: #b63a3a;
      background: #fdeeee;
      color: #8a1f1f;
    }
    .rc-record {
      margin: 12px 0;
      padding: 14px 16px;
      background: #ffffff;
      border: 1px solid #c8d0d8;
      border-left-width: 6px;
      border-radius: 8px;
    }
    .rc-record.pass {
      border-left-color: #2c7a4b;
    }
    .rc-record.fail {
      border-left-color: #c0392b;
    }
    .rc-heading {
      display: flex;
      gap: 10px;
      align-items: baseline;
      margin-bottom: 8px;
      font-size: 16px;
    }
    .rc-badge {
      display: inline-block;
      min-width: 46px;
      padding: 2px 8px;
      border-radius: 999px;
      color: #ffffff;
      font-size: 12px;
      font-weight: 700;
      text-align: center;
    }
    .rc-badge.pass {
      background: #2c7a4b;
    }
    .rc-badge.fail {
      background: #c0392b;
    }
    .rc-line {
      margin: 4px 0;
      overflow-wrap: anywhere;
    }
    .rc-label {
      font-weight: 700;
    }
    .rc-record ul {
      margin: 6px 0 0 20px;
      padding: 0;
    }
    .rc-record li {
      margin: 3px 0;
      overflow-wrap: anywhere;
    }
    .rc-errors {
      color: #9d1f1f;
    }
    .rc-path {
      color: #36414c;
      font-family: Consolas, "Courier New", monospace;
      font-size: 13px;
      overflow-wrap: anywhere;
    }
    .rc-fatal {
      white-space: pre-wrap;
      overflow-wrap: anywhere;
      padding: 16px;
      background: #2b1717;
      color: #ffdede;
      border-radius: 8px;
      font-family: Consolas, "Courier New", monospace;
    }
  `;
  document.head.append(style);
}

function hideApplicationForReport() {
  const app = document.getElementById("app");
  if (app) {
    app.hidden = true;
  }
  const modal = document.getElementById("modal-layer");
  if (modal) {
    modal.hidden = true;
  }
}

function ensureReportRoot() {
  installReportStyles();
  document.body.classList.add("render-check-report");
  hideApplicationForReport();
  let root = document.getElementById("render-check-report");
  if (!root) {
    root = document.createElement("main");
    root.id = "render-check-report";
    document.body.append(root);
  }
  root.replaceChildren();
  return root;
}

function makeElement(tagName, className, text) {
  const element = document.createElement(tagName);
  if (className) {
    element.className = className;
  }
  if (text !== undefined) {
    element.textContent = text;
  }
  return element;
}

function appendList(parent, heading, items) {
  if (!Array.isArray(items) || items.length === 0) {
    return;
  }
  parent.append(makeElement("p", "rc-label", heading));
  const list = document.createElement("ul");
  for (const item of items) {
    list.append(makeElement("li", "rc-path", String(item)));
  }
  parent.append(list);
}

function renderReport(result) {
  const root = ensureReportRoot();

  root.append(makeElement("h1", "", "format-forge render check"));
  const summary = makeElement(
    "p",
    `rc-summary ${result.passed ? "pass" : "fail"}`,
    result.passed
      ? `PASS — ${result.total} checks completed in both languages.`
      : `FAIL — ${result.failed} failed check(s), ${result.total} total, expected ${result.expected}.`,
  );
  summary.setAttribute("role", "status");
  root.append(summary);

  const grouped = new Map();
  for (const record of result.records ?? []) {
    if (!grouped.has(record.language)) {
      grouped.set(record.language, []);
    }
    grouped.get(record.language).push(record);
  }

  for (const [language, languageRecords] of grouped.entries()) {
    root.append(makeElement("h2", "", `Language: ${language}`));
    for (const record of languageRecords) {
      const article = makeElement(
        "article",
        `rc-record ${record.passed ? "pass" : "fail"}`,
      );
      article.dataset.language = record.language;
      article.dataset.code = record.code;
      article.dataset.label = record.label;

      const heading = makeElement("div", "rc-heading");
      heading.append(
        makeElement("span", `rc-badge ${record.passed ? "pass" : "fail"}`, record.passed ? "PASS" : "FAIL"),
        makeElement("strong", "", record.label),
        makeElement("span", "", `[${record.language}]`),
      );
      article.append(heading);

      article.append(
        makeElement(
          "p",
          "rc-line",
          `Status: ${record.status || "—"}`,
        ),
      );
      article.append(
        makeElement(
          "p",
          "rc-line",
          `Reason: ${record.reason || "—"}`,
        ),
      );
      article.append(
        makeElement(
          "p",
          "rc-line",
          `Action: ${record.action || "—"}`,
        ),
      );

      appendList(
        article,
        "Tooltips and accessible names:",
        record.tooltipAndAccessibleNames,
      );

      if (record.errors && record.errors.length > 0) {
        const errorList = makeElement("ul", "rc-errors");
        for (const error of record.errors) {
          errorList.append(makeElement("li", "", error));
        }
        article.append(
          makeElement("p", "rc-label rc-errors", "Errors:"),
          errorList,
        );
      }

      root.append(article);
    }
  }
}

function renderFatal(error) {
  const message =
    error && typeof error === "object" && "stack" in error && error.stack
      ? String(error.stack)
      : String(error);
  const result = {
    passed: false,
    total: 0,
    expected: EXPECTED_RECORD_COUNT,
    failed: 1,
    fatal: message,
    records: [],
  };
  window.__RENDER_CHECK_RESULT__ = result;
  document.documentElement.dataset.renderCheck = "failed";

  try {
    const root = ensureReportRoot();
    root.append(makeElement("h1", "", "format-forge render check"));
    const summary = makeElement(
      "p",
      "rc-summary fail",
      "FAIL — the render-check harness could not complete.",
    );
    summary.setAttribute("role", "alert");
    root.append(summary);
    root.append(makeElement("pre", "rc-fatal", message));
  } catch (renderError) {
    const fallback = document.createElement("pre");
    fallback.textContent = `${message}\n\nReport rendering failed: ${String(renderError)}`;
    document.body.append(fallback);
  }

  console.error(error);
  return result;
}

async function main() {
  await prepareDocument();

  const localesUrl = new URL("../locales/", import.meta.url);
  const [zhCN, enUS] = await Promise.all([
    fetchJson(new URL("zh-CN.json", localesUrl)),
    fetchJson(new URL("en-US.json", localesUrl)),
  ]);
  harness.packs = {
    "zh-CN": zhCN,
    "en-US": enUS,
  };

  const formsUrl = new URL("../web/forms.js", import.meta.url).href;
  const forms = await import(formsUrl);
  harness.capabilitiesPayload = await resolveCapabilities(forms);

  installTauriStub();

  const appUrl = new URL("../web/app.js", import.meta.url).href;
  const appApi = await import(appUrl);

  await waitFor(() => {
    const home = document.getElementById("home-page");
    const card = document.querySelector(".home-card[data-section='image']");
    const settings = document.getElementById("open-settings");
    return home && !home.hidden && card && settings && !settings.disabled;
  }, "application boot");
  await settle();

  currentLanguage = "zh-CN";

  await enterSection("image");
  await runImageMatrix(appApi);

  await enterSection("pdf");
  await selectPdfOperation("merge");
  await runPdfMergeLimit(appApi);
  await resetBatch();

  await selectPdfOperation("split");
  await runPdfSplitLimit(appApi);
  await resetBatch();

  await selectPdfOperation("rotate");
  await runPdfOtherLimit(appApi);
  await resetBatch();

  await goHomePage();

  const result = finalizeResult(records);
  renderReport(result);
  return result;
}

const runPromise = main().catch((error) => renderFatal(error));
window.__RENDER_CHECK_PROMISE__ = runPromise;
