// Translation packs are supplied by bootstrap. Static DOM uses data-i18n,
// data-i18n-attr and data-i18n-<attribute>; all rendered text is written with
// textContent or setAttribute, never as HTML.

const DEFAULT_LANGUAGE = "zh-CN";

export const LANGUAGES = Object.freeze(["zh-CN", "en-US"]);

const LOCALIZED_ATTRIBUTES = [
  "aria-label",
  "aria-valuetext",
  "title",
  "placeholder",
  "alt",
  "label",
];

const PLACEHOLDER_PATTERN = /\{([A-Za-z0-9_]+)\}/g;

let packs = Object.create(null);
let currentLanguage = DEFAULT_LANGUAGE;
let announcer = null;
let lastAnnouncement = null;
let pendingAnnouncement = null;
let domReadyBound = false;

const languageListeners = new Set();

export function isSupportedLanguage(value) {
  return LANGUAGES.includes(value);
}

function interpolate(template, params) {
  if (params === null || typeof params !== "object") {
    return template;
  }
  return template.replace(PLACEHOLDER_PATTERN, (match, name) => {
    if (!Object.prototype.hasOwnProperty.call(params, name)) {
      return match;
    }
    const value = params[name];
    if (value === undefined || value === null) {
      return match;
    }
    return String(value);
  });
}

export function t(key, params) {
  const active = packs[currentLanguage];
  const fallback = packs[DEFAULT_LANGUAGE];
  let template;
  if (active && Object.prototype.hasOwnProperty.call(active, key)) {
    template = active[key];
  } else if (fallback && Object.prototype.hasOwnProperty.call(fallback, key)) {
    template = fallback[key];
  }
  if (typeof template !== "string") {
    return String(key);
  }
  return interpolate(template, params);
}

function normalizePack(pack) {
  const result = Object.create(null);
  if (pack === null || typeof pack !== "object") {
    return result;
  }
  for (const [key, value] of Object.entries(pack)) {
    if (typeof value === "string") {
      result[key] = value;
    }
  }
  return result;
}

export function initI18n(options = {}) {
  const source = options.packs ?? options.locales ?? {};
  const nextPacks = Object.create(null);
  for (const code of LANGUAGES) {
    nextPacks[code] = normalizePack(source[code]);
  }
  packs = nextPacks;
  const requested = options.language ?? options.settings?.language;
  currentLanguage = isSupportedLanguage(requested) ? requested : DEFAULT_LANGUAGE;
  prepareDocument();
  return currentLanguage;
}

export function getLanguage() {
  return currentLanguage;
}

export function onLanguageChange(listener) {
  if (typeof listener !== "function") {
    return () => {};
  }
  languageListeners.add(listener);
  return () => {
    languageListeners.delete(listener);
  };
}

function syncDocumentLanguage() {
  if (typeof document === "undefined") {
    return;
  }
  const root = document.documentElement;
  if (root) {
    root.lang = currentLanguage;
  }
  const title = t("app.title");
  if (document.title !== title) {
    document.title = title;
  }
}

function ensureAnnouncer() {
  if (typeof document === "undefined" || !document.body) {
    return null;
  }
  if (!announcer || !announcer.isConnected) {
    announcer = document.getElementById("i18n-announcer");
  }
  if (!announcer) {
    announcer = document.createElement("div");
    announcer.id = "i18n-announcer";
    document.body.append(announcer);
  }
  if (!announcer.classList.contains("sr-only")) {
    announcer.classList.add("sr-only");
  }
  announcer.setAttribute("role", "status");
  announcer.setAttribute("aria-live", "polite");
  announcer.setAttribute("aria-atomic", "true");
  if (!announcer.hasAttribute("data-i18n-attr")) {
    announcer.setAttribute("data-i18n-attr", "aria-label:a11y.announce");
  }
  return announcer;
}

function collectElements(root, selector) {
  const elements = [];
  if (typeof root.matches === "function" && root.matches(selector)) {
    elements.push(root);
  }
  if (typeof root.querySelectorAll === "function") {
    for (const element of root.querySelectorAll(selector)) {
      elements.push(element);
    }
  }
  return elements;
}

function readParams(element) {
  const raw = element.getAttribute("data-i18n-params");
  if (!raw) {
    return null;
  }
  try {
    const value = JSON.parse(raw);
    if (value !== null && typeof value === "object" && !Array.isArray(value)) {
      return value;
    }
  } catch {
    return null;
  }
  return null;
}

function isButtonInput(element) {
  if (element.tagName !== "INPUT") {
    return false;
  }
  const type = (element.getAttribute("type") || "").toLowerCase();
  return type === "button" || type === "submit" || type === "reset";
}

function setLocalizedAttribute(element, attribute, message) {
  if (element.getAttribute(attribute) !== message) {
    element.setAttribute(attribute, message);
  }
}

export function applyTranslations(root = typeof document === "undefined" ? null : document) {
  if (!root) {
    return;
  }
  for (const element of collectElements(root, "[data-i18n]")) {
    const key = element.getAttribute("data-i18n");
    if (!key) {
      continue;
    }
    const message = t(key, readParams(element));
    if (isButtonInput(element)) {
      if (element.value !== message) {
        element.value = message;
      }
    } else if (element.textContent !== message) {
      element.textContent = message;
    }
  }
  for (const element of collectElements(root, "[data-i18n-attr]")) {
    const mapping = element.getAttribute("data-i18n-attr");
    if (!mapping) {
      continue;
    }
    const params = readParams(element);
    for (const part of mapping.split(/[;,\n]/)) {
      const item = part.trim();
      if (!item) {
        continue;
      }
      const separator = item.indexOf(":");
      if (separator <= 0) {
        continue;
      }
      const attribute = item.slice(0, separator).trim();
      const key = item.slice(separator + 1).trim();
      if (!attribute || !key) {
        continue;
      }
      setLocalizedAttribute(element, attribute, t(key, params));
    }
  }
  for (const attribute of LOCALIZED_ATTRIBUTES) {
    const marker = `data-i18n-${attribute}`;
    for (const element of collectElements(root, `[${marker}]`)) {
      const key = element.getAttribute(marker);
      if (!key) {
        continue;
      }
      setLocalizedAttribute(element, attribute, t(key, readParams(element)));
    }
  }
}

export function announce(key, params) {
  const entry = { key, params };
  lastAnnouncement = entry;
  const node = ensureAnnouncer();
  if (!node) {
    pendingAnnouncement = entry;
    return;
  }
  pendingAnnouncement = null;
  const message = t(key, params);
  if (node.textContent !== message) {
    node.textContent = message;
  }
}

function retranslateAnnouncement() {
  if (!announcer || !announcer.isConnected || !lastAnnouncement) {
    return;
  }
  const message = t(lastAnnouncement.key, lastAnnouncement.params);
  if (announcer.textContent !== message) {
    announcer.textContent = message;
  }
}

function flushPendingAnnouncement() {
  if (!pendingAnnouncement) {
    return;
  }
  const pending = pendingAnnouncement;
  pendingAnnouncement = null;
  announce(pending.key, pending.params);
}

function prepareDocument() {
  if (typeof document === "undefined") {
    return;
  }
  syncDocumentLanguage();
  if (!document.body) {
    if (!domReadyBound) {
      domReadyBound = true;
      document.addEventListener("DOMContentLoaded", prepareDocument, { once: true });
    }
    return;
  }
  ensureAnnouncer();
  applyTranslations(document);
  flushPendingAnnouncement();
}

export function setLanguage(nextLanguage, options = {}) {
  if (!isSupportedLanguage(nextLanguage)) {
    return false;
  }
  const previous = currentLanguage;
  currentLanguage = nextLanguage;
  prepareDocument();
  if (previous === nextLanguage) {
    return false;
  }
  if (options?.announce === false) {
    retranslateAnnouncement();
  } else {
    announce("announce.languageChanged");
  }
  for (const listener of [...languageListeners]) {
    try {
      listener(currentLanguage, previous);
    } catch (error) {
      queueMicrotask(() => {
        throw error;
      });
    }
  }
  return true;
}
