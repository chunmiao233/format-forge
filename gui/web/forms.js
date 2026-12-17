import { onLanguageChange, t } from "./i18n.js";

export const U64_MAX_TEXT = "18446744073709551615";

const U64_MAX = BigInt(U64_MAX_TEXT);
const U64_MAX_DIGITS = U64_MAX_TEXT.length;
const MAX_SAFE_BIG = BigInt(Number.MAX_SAFE_INTEGER);
const DECIMAL_RE = /^[0-9]+$/;
const FORBIDDEN_NAME_RE = /[\u0000-\u001f\u007f-\u009f<>:"/\\|?*]/;
const SECTION_ORDER = ["image", "audio", "video", "pdf"];
const PDF_OPERATION_NAMES = new Set(["merge", "split", "rotate", "extract", "compress"]);
const BITRATE_TARGETS = new Set(["mp3", "ogg", "m4a", "aac", "opus"]);
const QUALITY_TARGETS = new Set(["jpg", "avif"]);
const RESERVED_NAMES = new Set(["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]);
for (let index = 1; index <= 9; index += 1) {
  RESERVED_NAMES.add(`COM${index}`);
  RESERVED_NAMES.add(`LPT${index}`);
}

export const BITRATE_OPTIONS = Object.freeze([64, 96, 128, 160, 192, 256, 320]);
export const QUALITY_DEFAULTS = Object.freeze({ jpg: 85, avif: 70 });
export const LIMITS = Object.freeze({
  mib: 1048576,
  imageBytes: 64 * 1048576,
  imageSide: 16384,
  imagePixels: 40000000,
  pdfBytes: 128 * 1048576,
  pdfMergeBytes: 256 * 1048576,
  pdfPages: 1000,
  pdfSplitPages: 200,
  pdfMergeMin: 2,
  pdfMergeMax: 64,
  nameUtf16: 255,
});

let capabilitySections = Object.create(null);

function makeError(code, field = null, params = {}, reasonCode = null) {
  const error = { code, field, params };
  if (reasonCode) {
    error.reasonCode = reasonCode;
  }
  return error;
}

function withField(error, field) {
  if (!field || error.field === field) {
    return error;
  }
  return { ...error, field };
}

export function asciiLowerCase(value) {
  if (typeof value !== "string") {
    return "";
  }
  return value.replace(/[A-Z]/g, (character) => String.fromCharCode(character.charCodeAt(0) + 32));
}

function uniqueStrings(values) {
  const seen = new Set();
  const result = [];
  for (const value of values) {
    if (!value || seen.has(value)) {
      continue;
    }
    seen.add(value);
    result.push(value);
  }
  return result;
}

function toTextList(value) {
  if (Array.isArray(value)) {
    return value;
  }
  if (value === undefined || value === null) {
    return [];
  }
  return [value];
}

function firstValue(object, keys) {
  if (!object || typeof object !== "object") {
    return undefined;
  }
  for (const key of keys) {
    if (object[key] !== undefined && object[key] !== null) {
      return object[key];
    }
  }
  return undefined;
}

function normalizeExtensionList(value) {
  return uniqueStrings(
    toTextList(value)
      .map((item) => asciiLowerCase(String(item)).replace(/^\./, ""))
      .filter(Boolean),
  );
}

function normalizeSection(id, rawEntry) {
  const entry = rawEntry && typeof rawEntry === "object" ? rawEntry : {};
  const accepts = normalizeExtensionList(
    firstValue(entry, ["accepts", "accepted", "acceptedExtensions", "accepted_extensions", "extensions"]),
  );
  const rawTargets = normalizeExtensionList(
    firstValue(entry, ["targets", "outputs", "availableTargets", "available_targets"]),
  );
  if (id === "pdf") {
    let operations = uniqueStrings(
      toTextList(firstValue(entry, ["operations", "actions", "pdfOperations", "pdf_operations"]))
        .map((item) => asciiLowerCase(String(item)))
        .filter(Boolean),
    );
    if (operations.length === 0) {
      operations = uniqueStrings(rawTargets.filter((item) => PDF_OPERATION_NAMES.has(item)));
    }
    const preferredDefault = asciiLowerCase(
      String(
        firstValue(entry, ["defaultOperation", "default_operation", "defaultAction", "default_action"]) ??
          firstValue(entry, ["defaultTarget", "default_target", "default"]) ??
          "",
      ),
    );
    const defaultOperation = operations.includes(preferredDefault) ? preferredDefault : (operations[0] ?? null);
    return Object.freeze({
      id,
      accepts: Object.freeze(accepts),
      targets: Object.freeze(["pdf"]),
      defaultTarget: "pdf",
      operations: Object.freeze(operations),
      defaultOperation,
    });
  }
  const preferredDefault = asciiLowerCase(
    String(firstValue(entry, ["defaultTarget", "default_target", "default"]) ?? ""),
  );
  const defaultTarget = rawTargets.includes(preferredDefault) ? preferredDefault : (rawTargets[0] ?? null);
  return Object.freeze({
    id,
    accepts: Object.freeze(accepts),
    targets: Object.freeze(rawTargets),
    defaultTarget,
    operations: Object.freeze([]),
    defaultOperation: null,
  });
}

export function setCapabilities(raw) {
  const source =
    raw && typeof raw === "object"
      ? raw.sections ?? raw.capabilities?.sections ?? raw.capabilities ?? raw
      : {};
  const next = Object.create(null);
  if (Array.isArray(source)) {
    for (const entry of source) {
      const id = asciiLowerCase(String(entry?.id ?? entry?.section ?? entry?.name ?? ""));
      if (SECTION_ORDER.includes(id)) {
        next[id] = normalizeSection(id, entry);
      }
    }
  } else if (source && typeof source === "object") {
    for (const id of SECTION_ORDER) {
      if (Object.prototype.hasOwnProperty.call(source, id)) {
        next[id] = normalizeSection(id, source[id]);
      }
    }
  }
  capabilitySections = next;
  return getCapabilities();
}

export function getCapabilities() {
  return Object.freeze({ sections: Object.freeze({ ...capabilitySections }) });
}

export function sectionIds() {
  return SECTION_ORDER.filter((id) => Boolean(capabilitySections[id]));
}

export function getSectionCapability(section) {
  return capabilitySections[asciiLowerCase(section)] ?? null;
}

export function getAllowedTargets(section) {
  const capability = getSectionCapability(section);
  return capability ? [...capability.targets] : [];
}

export function getAcceptedExtensions(section) {
  const capability = getSectionCapability(section);
  return capability ? [...capability.accepts] : [];
}

export function getDefaultTarget(section) {
  return getSectionCapability(section)?.defaultTarget ?? null;
}

export function getDefaultOperation(section) {
  return getSectionCapability(section)?.defaultOperation ?? null;
}

export function isTargetAllowed(section, target) {
  const capability = getSectionCapability(section);
  return Boolean(capability && capability.targets.includes(asciiLowerCase(target)));
}

export function isOperationAllowed(section, operation) {
  if (asciiLowerCase(section) !== "pdf") {
    return false;
  }
  const capability = capabilitySections.pdf;
  return Boolean(capability && capability.operations.includes(asciiLowerCase(operation)));
}

export function getLastExtension(name) {
  const text = typeof name === "string" ? name : "";
  const slash = Math.max(text.lastIndexOf("/"), text.lastIndexOf("\\"));
  const base = text.slice(slash + 1);
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) {
    return "";
  }
  return asciiLowerCase(base.slice(dot + 1));
}

export function stripLastExtension(name) {
  const text = typeof name === "string" ? name : "";
  const extension = getLastExtension(text);
  if (!extension) {
    return text;
  }
  return text.slice(0, text.length - extension.length - 1);
}

export function canonicalFormat(extension) {
  const value = asciiLowerCase(extension);
  if (value === "jpeg") {
    return "jpg";
  }
  if (value === "tif") {
    return "tiff";
  }
  return value;
}

export function isExtensionAccepted(section, nameOrPath) {
  const extension = getLastExtension(nameOrPath);
  const capability = getSectionCapability(section);
  return Boolean(extension && capability && capability.accepts.includes(extension));
}

function toBound(value, fallback) {
  if (typeof value === "bigint") {
    return value;
  }
  if (typeof value === "number" && Number.isSafeInteger(value) && value >= 0) {
    return BigInt(value);
  }
  if (typeof value === "string" && DECIMAL_RE.test(value)) {
    return BigInt(value);
  }
  return fallback;
}

export function parseAsciiDecimal(raw, options = {}) {
  const field = options.field ?? null;
  const min = toBound(options.min, 0n);
  const max = toBound(options.max, U64_MAX);
  if (raw === undefined || raw === null || raw === "") {
    return { ok: false, error: makeError("numberRequired", field, {}, "ARGS") };
  }
  if (typeof raw !== "string") {
    return { ok: false, error: makeError("numberFormat", field, {}, "ARGS") };
  }
  if (!DECIMAL_RE.test(raw)) {
    return { ok: false, error: makeError("numberFormat", field, {}, "ARGS") };
  }
  const normalized = raw.replace(/^0+/, "") || "0";
  if (
    normalized.length > U64_MAX_DIGITS ||
    (normalized.length === U64_MAX_DIGITS && normalized > U64_MAX_TEXT)
  ) {
    return { ok: false, error: makeError("numberOverflow", field, {}, "ARGS") };
  }
  const bigint = BigInt(normalized);
  if (bigint < min) {
    return {
      ok: false,
      error: makeError("numberBelow", field, { min: String(min) }, "ARGS"),
    };
  }
  if (bigint > max) {
    return {
      ok: false,
      error: makeError("numberAbove", field, { max: String(max) }, "ARGS"),
    };
  }
  const value = bigint <= MAX_SAFE_BIG ? Number(bigint) : bigint.toString();
  return { ok: true, bigint, value };
}

export function parsePageList(raw) {
  if (raw === undefined || raw === null || raw === "") {
    return { ok: false, error: makeError("pagesRequired", null, {}, "ARGS") };
  }
  if (typeof raw !== "string") {
    return { ok: false, error: makeError("pagesSyntax", null, {}, "ARGS") };
  }
  const segments = raw.split(",");
  const ranges = [];
  const seen = new Set();
  let maxPage = 0n;

  const readEndpoint = (text, segmentNumber) => {
    const parsed = parseAsciiDecimal(text, { min: 1n, max: U64_MAX });
    if (parsed.ok) {
      return { ok: true, value: parsed.bigint };
    }
    if (parsed.error.code === "numberBelow") {
      return {
        ok: false,
        error: makeError("pagesZero", null, { segment: segmentNumber }, "ARGS"),
      };
    }
    if (parsed.error.code === "numberOverflow") {
      return {
        ok: false,
        error: makeError("pagesOverflow", null, { segment: segmentNumber }, "ARGS"),
      };
    }
    return {
      ok: false,
      error: makeError("pagesSyntax", null, { segment: segmentNumber }, "ARGS"),
    };
  };

  for (let index = 0; index < segments.length; index += 1) {
    const segment = segments[index];
    const segmentNumber = index + 1;
    if (segment === "") {
      return {
        ok: false,
        error: makeError("pagesEmptySegment", null, { segment: segmentNumber }, "ARGS"),
      };
    }
    const pieces = segment.split("-");
    if (pieces.length > 2 || (pieces.length === 2 && (pieces[0] === "" || pieces[1] === ""))) {
      return {
        ok: false,
        error: makeError("pagesSyntax", null, { segment: segmentNumber }, "ARGS"),
      };
    }
    const startResult = readEndpoint(pieces[0], segmentNumber);
    if (!startResult.ok) {
      return startResult;
    }
    let endResult = startResult;
    if (pieces.length === 2) {
      endResult = readEndpoint(pieces[1], segmentNumber);
      if (!endResult.ok) {
        return endResult;
      }
    }
    if (startResult.value > endResult.value) {
      return {
        ok: false,
        error: makeError(
          "pagesReversed",
          null,
          { segment: segmentNumber, start: startResult.value.toString(), end: endResult.value.toString() },
          "ARGS",
        ),
      };
    }
    const key = `${startResult.value.toString()}:${endResult.value.toString()}`;
    if (seen.has(key)) {
      return {
        ok: false,
        error: makeError("pagesDuplicate", null, { segment: segmentNumber }, "ARGS"),
      };
    }
    seen.add(key);
    ranges.push({ start: startResult.value, end: endResult.value });
    if (endResult.value > maxPage) {
      maxPage = endResult.value;
    }
  }

  const sorted = [...ranges].sort((left, right) => {
    if (left.start < right.start) {
      return -1;
    }
    if (left.start > right.start) {
      return 1;
    }
    if (left.end < right.end) {
      return -1;
    }
    if (left.end > right.end) {
      return 1;
    }
    return 0;
  });
  let reachedEnd = null;
  for (const range of sorted) {
    if (reachedEnd !== null && range.start <= reachedEnd) {
      return { ok: false, error: makeError("pagesOverlap", null, {}, "ARGS") };
    }
    if (reachedEnd === null || range.end > reachedEnd) {
      reachedEnd = range.end;
    }
  }
  return { ok: true, ranges, maxPage };
}

export function validatePageRange(parsedOrRaw, pageCount, field = null) {
  const parsed = typeof parsedOrRaw === "string" ? parsePageList(parsedOrRaw) : parsedOrRaw;
  if (!parsed || parsed.ok !== true) {
    const error = parsed?.error ?? makeError("pagesRequired", field, {}, "ARGS");
    return withField(error, field);
  }
  if (!Number.isInteger(pageCount) || pageCount < 0) {
    return null;
  }
  if (parsed.maxPage > BigInt(pageCount)) {
    return makeError("pagesRange", field, { count: pageCount }, "PAGE_RANGE");
  }
  return null;
}

export function validateNameComponent(value, field = null) {
  if (typeof value !== "string") {
    return makeError("valueType", field, {}, "ARGS");
  }
  if (value.length === 0) {
    return makeError("nameEmpty", field, {}, "ARGS");
  }
  if (FORBIDDEN_NAME_RE.test(value)) {
    return makeError("nameInvalidChar", field, {}, "ARGS");
  }
  if (value.trim().length === 0) {
    return makeError("nameBlank", field, {}, "ARGS");
  }
  if (value === "." || value === "..") {
    return makeError("nameDots", field, {}, "ARGS");
  }
  if (value.endsWith(".") || value.endsWith(" ")) {
    return makeError("nameTrailing", field, {}, "ARGS");
  }
  const base = (value.split(".")[0] ?? "").toUpperCase();
  if (RESERVED_NAMES.has(base)) {
    return makeError("nameReserved", field, {}, "ARGS");
  }
  if (value.length > LIMITS.nameUtf16) {
    return makeError("nameTooLong", field, { limit: LIMITS.nameUtf16 }, "ARGS");
  }
  return null;
}

export function validateNamingRules(prefix = "", suffix = "", fields = {}) {
  const errors = [];
  const entries = [
    [prefix, fields.prefix ?? "naming-prefix"],
    [suffix, fields.suffix ?? "naming-suffix"],
  ];
  for (const [value, field] of entries) {
    if (typeof value !== "string") {
      errors.push(makeError("valueType", field, {}, "ARGS"));
    } else if (FORBIDDEN_NAME_RE.test(value)) {
      errors.push(makeError("nameInvalidChar", field, {}, "ARGS"));
    }
  }
  return { ok: errors.length === 0, errors };
}

export function defaultOutputStem(sourceName, options = {}) {
  const base = stripLastExtension(sourceName);
  if (options.section === "pdf") {
    return options.operation === "split" ? base : `${base}-1`;
  }
  const sourceExtension = getLastExtension(sourceName);
  const target = asciiLowerCase(options.target ?? "");
  if (
    sourceExtension &&
    target &&
    canonicalFormat(sourceExtension) === canonicalFormat(target)
  ) {
    return `${base}-1`;
  }
  return base;
}

export function composeOutputName(options = {}) {
  const prefix = typeof options.prefix === "string" ? options.prefix : "";
  const suffix = typeof options.suffix === "string" ? options.suffix : "";
  const hasOverride = options.override !== undefined && options.override !== null;
  const selected = hasOverride
    ? String(options.override)
    : typeof options.stem === "string"
      ? options.stem
      : "";
  const body = `${prefix}${selected}${suffix}`;
  if (options.split) {
    return `${body}.pages`;
  }
  const target = typeof options.target === "string" ? asciiLowerCase(options.target) : "";
  return `${body}.${target}`;
}

export function validateNaming(options = {}) {
  const fields = options.fields ?? {};
  const prefix = options.prefix ?? "";
  const suffix = options.suffix ?? "";
  const prefixField = fields.prefix ?? "naming-prefix";
  const suffixField = fields.suffix ?? "naming-suffix";
  const overrideField = fields.override ?? "naming-override";
  const split = Boolean(options.split ?? (options.section === "pdf" && options.operation === "split"));
  const hasOverride = options.override !== undefined && options.override !== null;
  const selected = hasOverride ? options.override : options.stem;
  const stemField = hasOverride ? overrideField : (fields.stem ?? null);
  const ruleResult = validateNamingRules(prefix, suffix, {
    prefix: prefixField,
    suffix: suffixField,
  });
  const errors = [...ruleResult.errors];
  const stemError = validateNameComponent(selected, stemField);
  if (stemError) {
    errors.push(stemError);
  }
  const component = composeOutputName({
    prefix,
    suffix,
    stem: options.stem,
    override: options.override,
    target: options.target,
    split,
  });
  if (errors.length === 0) {
    if (!split && (typeof options.target !== "string" || options.target.length === 0)) {
      errors.push(makeError("targetInvalid", null, {}, "ARGS"));
    } else {
      const finalField = fields.final ?? (hasOverride ? overrideField : fields.stem ?? null);
      const finalError = validateNameComponent(component, finalField);
      if (finalError) {
        errors.push(finalError);
      }
    }
  }
  return {
    ok: errors.length === 0,
    component,
    defaultStem: typeof options.stem === "string" ? options.stem : "",
    errors,
  };
}

export function buildOutputName(options = {}) {
  const split = Boolean(options.split ?? (options.section === "pdf" && options.operation === "split"));
  const stem =
    options.stem !== undefined && options.stem !== null
      ? options.stem
      : defaultOutputStem(options.sourceName ?? "", options);
  const result = validateNaming({ ...options, stem, split });
  return { ...result, defaultStem: stem };
}

export function getParameterDefinitions(section, target, operation) {
  if (!isTargetAllowed(section, target)) {
    return [];
  }
  const normalizedSection = asciiLowerCase(section);
  if (normalizedSection === "image") {
    const definitions = [
      {
        name: "resizeEnabled",
        field: "param-resize-enabled",
        type: "checkbox",
        labelKey: "image.resize",
        defaultValue: false,
        required: false,
      },
      {
        name: "width",
        field: "param-resize-width",
        type: "text",
        numeric: true,
        labelKey: "image.width",
        defaultValue: "",
        required: true,
        showWhen: { name: "resizeEnabled", truthy: true },
      },
      {
        name: "height",
        field: "param-resize-height",
        type: "text",
        numeric: true,
        labelKey: "image.height",
        defaultValue: "",
        required: true,
        showWhen: { name: "resizeEnabled", truthy: true },
      },
    ];
    if (QUALITY_TARGETS.has(asciiLowerCase(target))) {
      definitions.push({
        name: "quality",
        field: "param-quality",
        type: "text",
        numeric: true,
        labelKey: "image.quality",
        defaultValue: String(QUALITY_DEFAULTS[asciiLowerCase(target)]),
        required: true,
      });
    }
    return definitions;
  }
  if (normalizedSection === "audio") {
    if (!BITRATE_TARGETS.has(asciiLowerCase(target))) {
      return [];
    }
    return [
      {
        name: "bitrate",
        field: "param-bitrate",
        type: "select",
        labelKey: "audio.bitrate",
        defaultValue: "128",
        required: true,
        options: BITRATE_OPTIONS.map((value) => ({ value: String(value), label: String(value) })),
      },
    ];
  }
  if (normalizedSection === "video") {
    return [
      {
        name: "mute",
        field: "param-mute",
        type: "checkbox",
        labelKey: "video.mute",
        defaultValue: false,
        required: false,
      },
    ];
  }
  if (normalizedSection === "pdf" && isOperationAllowed("pdf", operation)) {
    if (operation === "rotate") {
      return [
        {
          name: "angle",
          field: "param-rotate-angle",
          type: "select",
          labelKey: "pdf.rotate.angle",
          defaultValue: "90",
          required: true,
          options: [
            { value: "90", label: "90°" },
            { value: "180", label: "180°" },
            { value: "270", label: "270°" },
          ],
        },
        {
          name: "rotateScope",
          field: "param-rotate-scope",
          type: "select",
          labelKey: "pdf.rotate.scope",
          defaultValue: "all",
          required: true,
          options: [
            { value: "all", labelKey: "pdf.rotate.all" },
            { value: "custom", labelKey: "pdf.rotate.selected" },
          ],
        },
        {
          name: "rotatePages",
          field: "param-rotate-pages",
          type: "text",
          labelKey: "pdf.rotate.pages",
          placeholderKey: "pdf.pagesExample",
          defaultValue: "",
          required: true,
          clearWhenHidden: true,
          showWhen: { name: "rotateScope", equals: "custom" },
        },
      ];
    }
    if (operation === "extract") {
      return [
        {
          name: "extractPages",
          field: "param-extract-pages",
          type: "text",
          labelKey: "pdf.extract.pages",
          placeholderKey: "pdf.pagesExample",
          defaultValue: "",
          required: true,
        },
      ];
    }
  }
  return [];
}

export function defaultParameters(section, target, operation) {
  const normalizedSection = asciiLowerCase(section);
  const normalizedTarget = asciiLowerCase(target);
  if (normalizedSection === "image") {
    const quality = QUALITY_TARGETS.has(normalizedTarget)
      ? String(QUALITY_DEFAULTS[normalizedTarget])
      : null;
    return { resizeEnabled: false, width: "", height: "", quality };
  }
  if (normalizedSection === "audio") {
    return { bitrate: BITRATE_TARGETS.has(normalizedTarget) ? "128" : null };
  }
  if (normalizedSection === "video") {
    return { mute: false };
  }
  if (normalizedSection === "pdf") {
    const selectedOperation = operation ?? getDefaultOperation("pdf");
    if (selectedOperation === "rotate") {
      return { angle: "90", rotateScope: "all", rotatePages: "" };
    }
    if (selectedOperation === "extract") {
      return { extractPages: "" };
    }
    return {};
  }
  return {};
}

export function applyTargetChange(state, target) {
  if (!state || typeof state !== "object") {
    return state;
  }
  const nextTarget = asciiLowerCase(target);
  if (!isTargetAllowed(state.section, nextTarget) || nextTarget === state.target) {
    return state;
  }
  const oldParams = state.params && typeof state.params === "object" ? state.params : {};
  const nextParams = defaultParameters(state.section, nextTarget, state.operation);
  if (state.section === "image") {
    nextParams.resizeEnabled =
      typeof oldParams.resizeEnabled === "boolean" ? oldParams.resizeEnabled : false;
    nextParams.width = typeof oldParams.width === "string" ? oldParams.width : "";
    nextParams.height = typeof oldParams.height === "string" ? oldParams.height : "";
  }
  return { ...state, target: nextTarget, params: nextParams };
}

export function applyOperationChange(state, operation) {
  if (!state || state.section !== "pdf" || !isOperationAllowed("pdf", operation)) {
    return state;
  }
  const nextOperation = asciiLowerCase(operation);
  if (nextOperation === state.operation) {
    return state;
  }
  const next = {
    ...state,
    operation: nextOperation,
    params: defaultParameters("pdf", "pdf", nextOperation),
  };
  if (Object.prototype.hasOwnProperty.call(state, "overrides")) {
    next.overrides = Array.isArray(state.overrides) ? [] : {};
  }
  return next;
}

function parseBoundedField(raw, min, max, field) {
  const parsed = parseAsciiDecimal(raw, {
    min: BigInt(min),
    max: BigInt(max),
    field,
  });
  return parsed.ok ? { ok: true, value: Number(parsed.bigint) } : parsed;
}

export function validateParameterState(section, target, operation, params = {}) {
  const errors = [];
  const normalizedSection = asciiLowerCase(section);
  const capability = getSectionCapability(normalizedSection);
  const actualTarget = normalizedSection === "pdf" ? "pdf" : asciiLowerCase(target);
  if (!capability) {
    return {
      ok: false,
      value: null,
      errors: [makeError("targetInvalid", null, {}, "ARGS")],
    };
  }
  if (!isTargetAllowed(normalizedSection, actualTarget)) {
    errors.push(makeError("targetInvalid", null, {}, "ARGS"));
  }
  let normalizedOperation = null;
  if (normalizedSection === "pdf") {
    normalizedOperation = asciiLowerCase(operation ?? capability.defaultOperation ?? "");
    if (!isOperationAllowed("pdf", normalizedOperation)) {
      errors.push(makeError("operationInvalid", null, {}, "ARGS"));
    }
  }
  const source = params && typeof params === "object" ? params : {};
  let value = null;

  if (normalizedSection === "image" && errors.length === 0) {
    const enabledRaw = source.resizeEnabled ?? false;
    if (typeof enabledRaw !== "boolean") {
      errors.push(makeError("parameterBoolean", "param-resize-enabled", {}, "ARGS"));
    }
    const enabled = enabledRaw === true;
    let resize = null;
    if (enabled) {
      const widthResult = parseBoundedField(
        source.width ?? "",
        1,
        LIMITS.imageSide,
        "param-resize-width",
      );
      const heightResult = parseBoundedField(
        source.height ?? "",
        1,
        LIMITS.imageSide,
        "param-resize-height",
      );
      if (!widthResult.ok) {
        errors.push(widthResult.error);
      }
      if (!heightResult.ok) {
        errors.push(heightResult.error);
      }
      if (widthResult.ok && heightResult.ok) {
        resize = { width: widthResult.value, height: heightResult.value };
      }
    }
    let quality = null;
    if (QUALITY_TARGETS.has(actualTarget)) {
      const qualityResult = parseBoundedField(
        source.quality ?? String(QUALITY_DEFAULTS[actualTarget]),
        1,
        100,
        "param-quality",
      );
      if (!qualityResult.ok) {
        errors.push(qualityResult.error);
      } else {
        quality = qualityResult.value;
      }
    }
    value = { resize, quality };
  } else if (normalizedSection === "audio" && errors.length === 0) {
    let bitrate = null;
    if (BITRATE_TARGETS.has(actualTarget)) {
      const rawBitrate = source.bitrate ?? "128";
      const bitrateText =
        typeof rawBitrate === "number" && Number.isInteger(rawBitrate)
          ? String(rawBitrate)
          : rawBitrate;
      const bitrateResult = parseAsciiDecimal(bitrateText, {
        min: 64n,
        max: 320n,
        field: "param-bitrate",
      });
      if (!bitrateResult.ok) {
        errors.push(bitrateResult.error);
      } else if (!BITRATE_OPTIONS.includes(Number(bitrateResult.bigint))) {
        errors.push(
          makeError("parameterOption", "param-bitrate", { value: String(rawBitrate) }, "ARGS"),
        );
      } else {
        bitrate = Number(bitrateResult.bigint);
      }
    }
    value = { bitrate };
  } else if (normalizedSection === "video" && errors.length === 0) {
    const muteRaw = source.mute ?? false;
    if (typeof muteRaw !== "boolean") {
      errors.push(makeError("parameterBoolean", "param-mute", {}, "ARGS"));
    }
    value = { mute: muteRaw === true };
  } else if (normalizedSection === "pdf" && errors.length === 0) {
    if (normalizedOperation === "rotate") {
      const rawAngle = source.angle ?? "90";
      const angleText = typeof rawAngle === "number" ? String(rawAngle) : rawAngle;
      const angleAllowed = ["90", "180", "270"].includes(angleText);
      if (!angleAllowed) {
        errors.push(
          makeError("parameterOption", "param-rotate-angle", { value: String(rawAngle) }, "ARGS"),
        );
      }
      const scope = source.rotateScope ?? "all";
      if (scope !== "all" && scope !== "custom") {
        errors.push(
          makeError("parameterOption", "param-rotate-scope", { value: String(scope) }, "ARGS"),
        );
      }
      let pages = null;
      if (scope === "custom") {
        const pageText = source.rotatePages ?? "";
        const parsed = parsePageList(pageText);
        if (!parsed.ok) {
          errors.push(withField(parsed.error, "param-rotate-pages"));
        } else {
          pages = pageText;
        }
      }
      value = {
        angle: angleAllowed ? Number(angleText) : null,
        pages,
      };
    } else if (normalizedOperation === "extract") {
      const pageText = source.extractPages ?? "";
      const parsed = parsePageList(pageText);
      if (!parsed.ok) {
        errors.push(withField(parsed.error, "param-extract-pages"));
      }
      value = { pages: parsed.ok ? pageText : null };
    } else {
      value = {};
    }
  }

  const ok = errors.length === 0;
  return { ok, value: ok ? value : null, errors };
}

function isDefinitionVisible(definition, values) {
  if (!definition.showWhen) {
    return true;
  }
  const current = values[definition.showWhen.name];
  if (Object.prototype.hasOwnProperty.call(definition.showWhen, "equals")) {
    return current === definition.showWhen.equals;
  }
  if (Object.prototype.hasOwnProperty.call(definition.showWhen, "truthy")) {
    return Boolean(current) === definition.showWhen.truthy;
  }
  return true;
}

function readControlEntry(entry) {
  if (entry.definition.type === "checkbox") {
    return Boolean(entry.control.checked);
  }
  return entry.control.value;
}

export function renderParameterControls(
  container,
  section,
  target,
  operation,
  params = {},
  options = {},
) {
  const document = container.ownerDocument;
  const translate = typeof options.translate === "function" ? options.translate : t;
  const definitions = getParameterDefinitions(section, target, operation);
  const values = { ...(params ?? {}) };
  const entries = [];
  const labelKeys = options.labelKeys ?? {};
  container.replaceChildren();

  function sync() {
    for (const entry of entries) {
      const visible = isDefinitionVisible(entry.definition, values);
      entry.wrapper.hidden = !visible;
      entry.control.disabled = !visible;
      if (!visible && entry.definition.clearWhenHidden) {
        values[entry.definition.name] = "";
        entry.control.value = "";
      }
    }
  }

  for (const originalDefinition of definitions) {
    const definition = { ...originalDefinition };
    if (Object.prototype.hasOwnProperty.call(labelKeys, definition.name)) {
      definition.labelKey = labelKeys[definition.name];
    }
    if (values[definition.name] === undefined || values[definition.name] === null) {
      values[definition.name] =
        definition.defaultValue !== undefined
          ? definition.defaultValue
          : definition.type === "checkbox"
            ? false
            : "";
    }
    const wrapper = document.createElement("div");
    wrapper.className = "field";
    wrapper.dataset.controlWrapper = definition.name;
    const label = document.createElement("label");
    label.className = "field-label";
    label.setAttribute("data-i18n", definition.labelKey);
    label.textContent = translate(definition.labelKey);
    label.htmlFor = definition.field;
    wrapper.append(label);
    let control;
    if (definition.type === "checkbox") {
      control = document.createElement("input");
      control.type = "checkbox";
      control.checked = Boolean(values[definition.name]);
      values[definition.name] = control.checked;
    } else if (definition.type === "select") {
      control = document.createElement("select");
      for (const optionDefinition of definition.options ?? []) {
        const option = document.createElement("option");
        option.value = String(optionDefinition.value);
        if (optionDefinition.labelKey) {
          option.setAttribute("data-i18n", optionDefinition.labelKey);
          option.textContent = translate(optionDefinition.labelKey);
        } else {
          option.textContent = String(optionDefinition.label ?? optionDefinition.value);
        }
        control.append(option);
      }
      const desired = String(values[definition.name] ?? definition.defaultValue ?? "");
      control.value = desired;
      if (control.selectedIndex < 0 && control.options.length > 0) {
        control.selectedIndex = 0;
      }
      values[definition.name] = control.value;
    } else {
      control = document.createElement("input");
      control.type = "text";
      control.autocomplete = "off";
      control.spellcheck = false;
      if (definition.numeric) {
        control.inputMode = "numeric";
        control.setAttribute("pattern", "[0-9]*");
      }
      if (definition.placeholderKey) {
        control.setAttribute("data-i18n-placeholder", definition.placeholderKey);
        control.placeholder = translate(definition.placeholderKey);
      }
      control.value = String(values[definition.name] ?? definition.defaultValue ?? "");
      values[definition.name] = control.value;
    }
    control.id = definition.field;
    control.dataset.field = definition.field;
    if (definition.required) {
      control.setAttribute("aria-required", "true");
    }
    wrapper.append(control);
    container.append(wrapper);
    const entry = { definition, wrapper, control };
    entries.push(entry);
    const eventName = definition.type === "text" ? "input" : "change";
    control.addEventListener(eventName, (event) => {
      values[definition.name] = readControlEntry(entry);
      sync();
      if (typeof options.onChange === "function") {
        options.onChange({
          name: definition.name,
          value: values[definition.name],
          values: { ...values },
          event,
        });
      }
    });
  }
  sync();
  return definitions;
}

export function readParameterControls(container, definitions) {
  const wrappers = new Map();
  for (const wrapper of container.querySelectorAll("[data-control-wrapper]")) {
    wrappers.set(wrapper.dataset.controlWrapper, wrapper);
  }
  const values = {};
  for (const definition of definitions) {
    const wrapper = wrappers.get(definition.name);
    if (!wrapper || wrapper.hidden) {
      continue;
    }
    const control = wrapper.querySelector("input, select");
    if (!control || control.disabled) {
      continue;
    }
    values[definition.name] = definition.type === "checkbox" ? control.checked : control.value;
  }
  return values;
}

export function computeTargetDimensions(width, height, resize) {
  if (
    !Number.isSafeInteger(width) ||
    !Number.isSafeInteger(height) ||
    width <= 0 ||
    height <= 0 ||
    !resize ||
    !Number.isSafeInteger(resize.width) ||
    !Number.isSafeInteger(resize.height) ||
    resize.width <= 0 ||
    resize.height <= 0
  ) {
    return { width, height };
  }
  const maxWidth = resize.width;
  const maxHeight = resize.height;
  const widthLimited = width > maxWidth;
  const heightLimited = height > maxHeight;
  if (!widthLimited && !heightLimited) {
    return { width, height };
  }
  let numerator;
  let denominator;
  if (widthLimited && heightLimited) {
    if (maxWidth * height <= maxHeight * width) {
      numerator = maxWidth;
      denominator = width;
    } else {
      numerator = maxHeight;
      denominator = height;
    }
  } else if (widthLimited) {
    numerator = maxWidth;
    denominator = width;
  } else {
    numerator = maxHeight;
    denominator = height;
  }
  const scaleSide = (side) => {
    const rounded = Math.floor((2 * side * numerator + denominator) / (2 * denominator));
    return Math.max(1, rounded);
  };
  return { width: scaleSide(width), height: scaleSide(height) };
}

function limitError(code, field, scenario, params, rowId = null) {
  const error = makeError(code, field, { scenario, ...params }, "LIMIT");
  if (rowId !== null && rowId !== undefined) {
    error.rowId = rowId;
  }
  return error;
}

export function checkImageLimits(config = {}, options = {}) {
  const field = options.field ?? null;
  const rowId = options.rowId ?? config.id ?? null;
  const { bytes, width, height, resize = null } = config;
  if (typeof bytes === "number" && Number.isFinite(bytes) && bytes > LIMITS.imageBytes) {
    return limitError(
      "limitImageBytes",
      field,
      "image",
      { actual: bytes, limit: LIMITS.imageBytes },
      rowId,
    );
  }
  let outWidth = null;
  let outHeight = null;
  if (
    Number.isInteger(width) &&
    width > 0 &&
    Number.isInteger(height) &&
    height > 0
  ) {
    if (width > LIMITS.imageSide) {
      return limitError(
        "limitImageSide",
        field,
        "image",
        { actual: width, limit: LIMITS.imageSide, scope: "input", dimension: "width" },
        rowId,
      );
    }
    if (height > LIMITS.imageSide) {
      return limitError(
        "limitImageSide",
        field,
        "image",
        { actual: height, limit: LIMITS.imageSide, scope: "input", dimension: "height" },
        rowId,
      );
    }
    const inputPixels = width * height;
    if (inputPixels > LIMITS.imagePixels) {
      return limitError(
        "limitImagePixels",
        field,
        "image",
        { actual: inputPixels, limit: LIMITS.imagePixels, scope: "input" },
        rowId,
      );
    }
    const output = computeTargetDimensions(width, height, resize);
    outWidth = output.width;
    outHeight = output.height;
    if (outWidth > LIMITS.imageSide) {
      return limitError(
        "limitImageSide",
        field,
        "image",
        { actual: outWidth, limit: LIMITS.imageSide, scope: "output", dimension: "width" },
        rowId,
      );
    }
    if (outHeight > LIMITS.imageSide) {
      return limitError(
        "limitImageSide",
        field,
        "image",
        { actual: outHeight, limit: LIMITS.imageSide, scope: "output", dimension: "height" },
        rowId,
      );
    }
    const outputPixels = outWidth * outHeight;
    if (outputPixels > LIMITS.imagePixels) {
      return limitError(
        "limitImagePixels",
        field,
        "image",
        { actual: outputPixels, limit: LIMITS.imagePixels, scope: "output" },
        rowId,
      );
    }
  }
  return { ok: true, outWidth, outHeight };
}

function pdfScenario(operation) {
  if (operation === "merge") {
    return "pdf.merge";
  }
  if (operation === "split") {
    return "pdf.split";
  }
  return "pdf.other";
}

export function checkPdfItemLimits(item = {}, options = {}) {
  const operation = options.operation ?? item.operation ?? "compress";
  const field = options.field ?? null;
  const rowId = options.rowId ?? item.id ?? null;
  const scenario = pdfScenario(operation);
  if (
    typeof item.bytes === "number" &&
    Number.isFinite(item.bytes) &&
    item.bytes > LIMITS.pdfBytes
  ) {
    return limitError(
      "limitPdfBytes",
      field,
      scenario,
      { actual: item.bytes, limit: LIMITS.pdfBytes },
      rowId,
    );
  }
  const pageLimit = operation === "split" ? LIMITS.pdfSplitPages : LIMITS.pdfPages;
  if (Number.isInteger(item.pages) && item.pages > pageLimit) {
    return limitError(
      "limitPdfPages",
      field,
      scenario,
      { actual: item.pages, limit: pageLimit },
      rowId,
    );
  }
  return { ok: true };
}

export function checkPdfBatchLimits(config = {}) {
  const operation = config.operation ?? "compress";
  const sources = Array.isArray(config.sources) ? config.sources : [];
  const errors = [];
  if (operation === "merge") {
    if (sources.length < LIMITS.pdfMergeMin || sources.length > LIMITS.pdfMergeMax) {
      errors.push(
        limitError("limitPdfMergeCount", null, "pdf.merge", {
          actual: sources.length,
          min: LIMITS.pdfMergeMin,
          max: LIMITS.pdfMergeMax,
        }),
      );
    }
  } else if (sources.length === 0) {
    errors.push(makeError("batchEmpty", null, {}, "ARGS"));
  }
  let totalBytes = 0;
  let bytesKnown = true;
  let totalPages = 0;
  let pagesKnown = true;
  for (const source of sources) {
    const rowId = source?.id ?? null;
    const bytes = source?.bytes;
    const pages = source?.pages;
    let itemFailed = false;
    if (typeof bytes === "number" && Number.isFinite(bytes)) {
      totalBytes += bytes;
      if (bytes > LIMITS.pdfBytes) {
        errors.push(
          limitError(
            "limitPdfBytes",
            null,
            pdfScenario(operation),
            { actual: bytes, limit: LIMITS.pdfBytes },
            rowId,
          ),
        );
        itemFailed = true;
      }
    } else {
      bytesKnown = false;
    }
    if (Number.isInteger(pages) && pages >= 0) {
      totalPages += pages;
    } else {
      pagesKnown = false;
    }
    if (!itemFailed && operation !== "merge") {
      const pageLimit = operation === "split" ? LIMITS.pdfSplitPages : LIMITS.pdfPages;
      if (Number.isInteger(pages) && pages > pageLimit) {
        errors.push(
          limitError(
            "limitPdfPages",
            null,
            pdfScenario(operation),
            { actual: pages, limit: pageLimit },
            rowId,
          ),
        );
      }
    }
  }
  if (operation === "merge") {
    if (bytesKnown && totalBytes > LIMITS.pdfMergeBytes) {
      errors.push(
        limitError("limitPdfMergeBytes", null, "pdf.merge", {
          actual: totalBytes,
          limit: LIMITS.pdfMergeBytes,
        }),
      );
    }
    if (pagesKnown && totalPages > LIMITS.pdfPages) {
      errors.push(
        limitError("limitPdfMergePages", null, "pdf.merge", {
          actual: totalPages,
          limit: LIMITS.pdfPages,
        }),
      );
    }
  }
  return { ok: errors.length === 0, errors };
}

export function formatValidationError(error, translate = t) {
  if (!error) {
    return "";
  }
  const key = error.messageKey ?? `validation.${error.code}`;
  return translate(key, error.params ?? {});
}

function matching(root, selector) {
  const result = [];
  if (!root) {
    return result;
  }
  if (typeof root.matches === "function" && root.matches(selector)) {
    result.push(root);
  }
  if (typeof root.querySelectorAll === "function") {
    for (const element of root.querySelectorAll(selector)) {
      result.push(element);
    }
  }
  return result;
}

function findFieldNode(root, field) {
  if (!field) {
    return null;
  }
  const document = root.nodeType === 9 ? root : root.ownerDocument;
  if (document && typeof document.getElementById === "function") {
    const byId = document.getElementById(field);
    if (byId && (typeof root.contains !== "function" || root.contains(byId))) {
      return byId;
    }
  }
  for (const element of matching(root, "[data-field]")) {
    if (element.getAttribute("data-field") === field) {
      return element;
    }
  }
  return null;
}

function findErrorNode(root, field) {
  for (const element of matching(root, "[data-error-for]")) {
    if (element.getAttribute("data-error-for") === field) {
      return element;
    }
  }
  return null;
}

function uniqueErrorId(document, field) {
  const base = `${String(field).replace(/[^A-Za-z0-9_-]/g, "-")}-error`;
  let id = base;
  let suffix = 2;
  while (document.getElementById(id)) {
    id = `${base}-${suffix}`;
    suffix += 1;
  }
  return id;
}

function getOrCreateErrorNode(root, field, control) {
  const document = root.nodeType === 9 ? root : root.ownerDocument;
  let errorNode = findErrorNode(root, field);
  if (!errorNode) {
    errorNode = document.createElement("div");
    errorNode.className = "field-error";
    errorNode.id = uniqueErrorId(document, field);
    errorNode.setAttribute("data-error-for", field);
    errorNode.setAttribute("data-form-error", "true");
    const anchor = typeof control.closest === "function" ? control.closest(".field") ?? control : control;
    if (anchor.parentNode) {
      anchor.parentNode.insertBefore(errorNode, anchor.nextSibling);
    } else if (typeof root.append === "function") {
      root.append(errorNode);
    }
  }
  if (!errorNode.id) {
    errorNode.id = uniqueErrorId(document, field);
  }
  errorNode.setAttribute("data-form-error-managed", "true");
  return errorNode;
}

function addToken(element, attribute, token) {
  if (!element || typeof element.getAttribute !== "function") {
    return;
  }
  const tokens = new Set(
    (element.getAttribute(attribute) ?? "")
      .split(/\s+/)
      .filter(Boolean),
  );
  tokens.add(token);
  element.setAttribute(attribute, [...tokens].join(" "));
}

function removeTokens(element, attribute, tokensToRemove) {
  if (!element || typeof element.getAttribute !== "function") {
    return;
  }
  const current = (element.getAttribute(attribute) ?? "").split(/\s+/).filter(Boolean);
  const next = current.filter((token) => !tokensToRemove.has(token));
  if (next.length > 0) {
    element.setAttribute(attribute, next.join(" "));
  } else {
    element.removeAttribute(attribute);
  }
}

function markControlInvalid(control, errorId) {
  if (!control) {
    return;
  }
  control.setAttribute("aria-invalid", "true");
  addToken(control, "aria-describedby", errorId);
  addToken(control, "aria-errormessage", errorId);
}

function isFocusable(control) {
  return Boolean(
    control &&
      typeof control.focus === "function" &&
      !control.disabled &&
      !control.hidden &&
      !(typeof control.closest === "function" && control.closest("[hidden]")),
  );
}

export function clearFormErrors(root = typeof document === "undefined" ? null : document) {
  if (!root) {
    return;
  }
  const managed = matching(
    root,
    "[data-form-error-managed], [data-form-error], [data-form-batch-error]",
  );
  const generatedIds = new Set();
  for (const node of managed) {
    if (node.id) {
      generatedIds.add(node.id);
    }
  }
  if (generatedIds.size > 0) {
    for (const element of matching(root, "[aria-describedby], [aria-errormessage]")) {
      removeTokens(element, "aria-describedby", generatedIds);
      removeTokens(element, "aria-errormessage", generatedIds);
    }
  }
  for (const element of matching(root, "[aria-invalid]")) {
    element.removeAttribute("aria-invalid");
  }
  for (const node of managed) {
    if (
      node.hasAttribute("data-form-error") ||
      node.hasAttribute("data-form-batch-error")
    ) {
      node.remove();
    } else {
      node.textContent = "";
      node.removeAttribute("data-form-error-managed");
      delete node.__forgeError;
      delete node.__forgeFormatter;
    }
  }
}

export function showFormErrors(errors = [], options = {}) {
  const root = options.root ?? (typeof document === "undefined" ? null : document);
  if (!root) {
    return null;
  }
  const document = root.nodeType === 9 ? root : root.ownerDocument;
  const formatError =
    typeof options.formatError === "function" ? options.formatError : formatValidationError;
  clearFormErrors(root);
  const summary =
    options.summary ??
    (typeof root.querySelector === "function" ? root.querySelector("[data-batch-errors]") : null);
  const placedControls = [];
  const batchErrors = [];
  const seenFields = new Set();
  let firstError = null;

  for (const error of Array.isArray(errors) ? errors : []) {
    if (!error) {
      continue;
    }
    if (firstError === null) {
      firstError = error;
    }
    const field = error.field;
    if (!field) {
      batchErrors.push(error);
      continue;
    }
    if (seenFields.has(field)) {
      continue;
    }
    const control = findFieldNode(root, field);
    if (!control) {
      batchErrors.push(error);
      continue;
    }
    seenFields.add(field);
    const errorNode = getOrCreateErrorNode(root, field, control);
    errorNode.textContent = String(formatError(error) ?? "");
    errorNode.__forgeError = error;
    errorNode.__forgeFormatter = formatError;
    markControlInvalid(control, errorNode.id);
    placedControls.push(control);
  }

  if (summary && batchErrors.length > 0) {
    const listLike = summary.tagName === "UL" || summary.tagName === "OL";
    for (const error of batchErrors) {
      const node = document.createElement(listLike ? "li" : "div");
      node.className = "batch-error";
      node.setAttribute("data-form-batch-error", "true");
      node.setAttribute("data-form-error-managed", "true");
      node.textContent = String(formatError(error) ?? "");
      node.__forgeError = error;
      node.__forgeFormatter = formatError;
      summary.append(node);
    }
  }

  if (options.focus !== false) {
    for (const control of placedControls) {
      if (isFocusable(control)) {
        control.focus();
        break;
      }
    }
  }
  return firstError;
}

onLanguageChange(() => {
  if (typeof document === "undefined") {
    return;
  }
  for (const node of matching(
    document,
    "[data-form-error-managed], [data-form-batch-error]",
  )) {
    if (node.__forgeError && typeof node.__forgeFormatter === "function") {
      node.textContent = String(node.__forgeFormatter(node.__forgeError) ?? "");
    }
  }
});
