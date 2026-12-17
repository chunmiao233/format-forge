import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import crypto from "node:crypto";
import net from "node:net";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import playwright from "playwright-core";

const { chromium } = playwright;

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const GUI_DIR = path.resolve(SCRIPT_DIR, "..");

const START_SPEC = {
  ids: ["start", "start-button", "batch-start", "btn-start", "run-start", "start-task"],
  tokens: ["start"],
  texts: ["开始处理", "Start", "Start processing"],
  includes: ["开始处理", "Start processing"],
};

const HOME_SPEC = {
  ids: ["home", "home-button", "nav-home", "back-home", "top-home", "btn-home"],
  tokens: ["home"],
  texts: ["返回首页", "首页", "Home", "Back to home"],
  includes: ["返回首页", "Back to home"],
};

const NEW_BATCH_SPEC = {
  ids: ["new-batch", "new-batch-button", "batch-new", "again", "start-new"],
  tokens: ["new-batch", "batch-new", "newbatch", "again"],
  texts: ["新一批", "New batch"],
  includes: ["新一批", "New batch"],
};

const SECTION_SPECS = {
  image: {
    ids: ["home-image", "section-image", "entry-image", "image-entry", "image"],
    tokens: ["home-image", "section-image", "entry-image", "image-entry", "image"],
    texts: ["图片转换", "Image conversion"],
    includes: ["图片转换", "Image conversion"],
  },
  audio: {
    ids: ["home-audio", "section-audio", "entry-audio", "audio-entry", "audio"],
    tokens: ["home-audio", "section-audio", "entry-audio", "audio-entry", "audio"],
    texts: ["音频转换", "Audio conversion"],
    includes: ["音频转换", "Audio conversion"],
  },
  video: {
    ids: ["home-video", "section-video", "entry-video", "video-entry", "video"],
    tokens: ["home-video", "section-video", "entry-video", "video-entry", "video"],
    texts: ["视频转换", "Video conversion"],
    includes: ["视频转换", "Video conversion"],
  },
  pdf: {
    ids: ["home-pdf", "section-pdf", "entry-pdf", "pdf-entry", "pdf"],
    tokens: ["home-pdf", "section-pdf", "entry-pdf", "pdf-entry", "pdf"],
    texts: ["PDF 工具", "PDF tools"],
    includes: ["PDF 工具", "PDF tools"],
  },
};

const PDF_OPERATION_LABELS = {
  merge: ["合并", "Merge"],
  split: ["拆分", "Split"],
  rotate: ["旋转", "Rotate"],
  extract: ["提取", "Extract"],
  compress: ["压缩", "Compress"],
};

const state = {
  root: null,
  tempRoot: null,
  webviewData: null,
  screenshotDir: null,
  appCwd: null,
  engine: null,
  appPath: null,
  appPid: null,
  port: null,
  attach: false,
  round: "smoke",
  browser: null,
  page: null,
  child: null,
  childError: null,
  appExited: false,
  exitStatus: null,
  closedNormally: false,
  currentStep: "initialization",
  steps: [],
  screenshots: [],
  sourceHashes: new Map(),
  splitHashes: new Map(),
  engineWatch: {
    seen: false,
    name: null,
    maxCount: 0,
  },
};

let markerCounter = 0;

function parseCli(argv) {
  const result = { _: [] };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (!token.startsWith("--")) {
      result._.push(token);
      continue;
    }
    const eq = token.indexOf("=");
    if (eq > 2) {
      result[token.slice(2, eq)] = token.slice(eq + 1);
      continue;
    }
    const key = token.slice(2);
    const next = argv[i + 1];
    if (next && !next.startsWith("--")) {
      result[key] = next;
      i += 1;
    } else {
      result[key] = true;
    }
  }
  return result;
}

const cli = parseCli(process.argv.slice(2));

function stringValue(value) {
  return typeof value === "string" && value.length > 0 ? value : null;
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

function ensureDirectory(dir) {
  fs.mkdirSync(dir, { recursive: true });
}

function lstatMaybe(target) {
  try {
    return fs.lstatSync(target);
  } catch (error) {
    if (error && error.code === "ENOENT") {
      return null;
    }
    throw error;
  }
}

function isRegularFile(target) {
  const stat = lstatMaybe(target);
  return Boolean(stat && stat.isFile() && !stat.isSymbolicLink());
}

function isNonEmptyRegularFile(target) {
  const stat = lstatMaybe(target);
  return Boolean(stat && stat.isFile() && !stat.isSymbolicLink() && stat.size > 0);
}

function isRealDirectory(target) {
  const stat = lstatMaybe(target);
  return Boolean(stat && stat.isDirectory() && !stat.isSymbolicLink());
}

function assertRegularFile(target, label) {
  assert(isNonEmptyRegularFile(target), `${label || target} is not a non-empty regular file`);
}

function assertRealDirectory(target, label) {
  assert(isRealDirectory(target), `${label || target} is not a real directory`);
}

function assertDirectoryEntriesExact(dir, expectedNames) {
  assertRealDirectory(dir, `directory ${dir}`);
  const actual = fs.readdirSync(dir).sort();
  const expected = [...expectedNames].sort();
  assert(
    JSON.stringify(actual) === JSON.stringify(expected),
    `Unexpected entries in ${dir}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`,
  );
}

function sha256File(target) {
  const hash = crypto.createHash("sha256");
  hash.update(fs.readFileSync(target));
  return hash.digest("hex");
}

function comparablePath(value) {
  return path.resolve(String(value)).replace(/\\/g, "/").toLowerCase();
}

function normalizeDisplayText(value) {
  return String(value ?? "")
    .replace(/\\/g, "/")
    .replace(/\s+/g, " ")
    .toLowerCase();
}

function sanitizeForReport(value) {
  let output = String(value ?? "");
  const replacements = [
    [state.root, "<ROOT>"],
    [state.tempRoot, "<TEMP>"],
    [state.screenshotDir, "<SCREENSHOTS>"],
    [state.webviewData, "<WEBVIEW_DATA>"],
    [state.appCwd, "<APP_CWD>"],
    [state.engine, "<ENGINE>"],
    [state.appPath, "<APP>"],
    [os.homedir(), "<HOME>"],
  ];
  for (const [from, to] of replacements) {
    if (!from) {
      continue;
    }
    const escaped = from.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    output = output.replace(new RegExp(escaped, "gi"), to);
  }
  return output;
}

function recordStep(name, details = {}) {
  state.steps.push({ name, status: "passed", ...details });
  console.log(`[smoke:${state.round}] PASS ${name}`);
}

function listEngineDirs(tempRoot) {
  if (!tempRoot || !fs.existsSync(tempRoot)) {
    return [];
  }
  const entries = fs.readdirSync(tempRoot, { withFileTypes: true });
  return entries
    .filter((entry) => entry.isDirectory() && entry.name.startsWith("format-forge-ffmpeg-"))
    .map((entry) => path.join(tempRoot, entry.name))
    .sort();
}

function assertNoOutputTemps() {
  const targets = [state.root];
  const splitDirectory = path.join(state.root, "book.pages");
  if (fs.existsSync(splitDirectory)) {
    targets.push(splitDirectory);
  }
  for (const dir of targets) {
    if (!fs.existsSync(dir)) {
      continue;
    }
    const entries = fs.readdirSync(dir, { withFileTypes: true });
    for (const entry of entries) {
      if (entry.name.startsWith(".format-forge-") || entry.name.startsWith("format-forge-")) {
        throw new Error(`Temporary artifact remains in ${dir}: ${entry.name}`);
      }
    }
  }
}

function copyFixtureIfNeeded(source, destination) {
  assertRegularFile(source, `fixture ${source}`);
  const existing = lstatMaybe(destination);
  if (!existing) {
    fs.copyFileSync(source, destination);
  } else {
    assert(
      existing.isFile() && !existing.isSymbolicLink(),
      `fixture destination is not a regular file: ${destination}`,
    );
    const sourceBytes = fs.readFileSync(source);
    const destinationBytes = fs.readFileSync(destination);
    assert(sourceBytes.equals(destinationBytes), `fixture differs from repository copy: ${destination}`);
  }
  assertRegularFile(destination, `fixture ${destination}`);
}

function runEngine(enginePath, args, label) {
  const result = spawnSync(enginePath, args, {
    encoding: "utf8",
    timeout: 180000,
    windowsHide: true,
    maxBuffer: 64 * 1024 * 1024,
  });
  if (result.error) {
    throw new Error(`${label}: could not start media engine: ${result.error.message}`);
  }
  if (result.status !== 0) {
    const stderr = String(result.stderr || "").trim().slice(-2000);
    throw new Error(`${label}: media engine exited with status ${result.status}: ${stderr}`);
  }
  return {
    stdout: String(result.stdout || ""),
    stderr: String(result.stderr || ""),
  };
}

function runPowerShell(command, extraEnv = {}, timeout = 30000) {
  const env = { ...process.env, ...extraEnv };
  return spawnSync(
    "powershell.exe",
    ["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", command],
    {
      encoding: "utf8",
      timeout,
      windowsHide: true,
      env,
      maxBuffer: 16 * 1024 * 1024,
    },
  );
}

function findPidByExecutable(exePath) {
  const command = [
    "$ErrorActionPreference='SilentlyContinue'",
    "$target=$env:FORGE_SMOKE_APP_EXE",
    "$p=@(Get-Process | Where-Object { try { $_.Path -and [string]::Equals($_.Path,$target,[System.StringComparison]::OrdinalIgnoreCase) } catch { $false } } | Select-Object -First 1)",
    "if($p.Count -gt 0){ [Console]::Out.Write([string]$p[0].Id); exit 0 }",
    "exit 1",
  ].join("; ");
  const result = runPowerShell(command, { FORGE_SMOKE_APP_EXE: path.resolve(exePath) });
  if (result.error) {
    throw new Error(`failed to inspect running app process: ${result.error.message}`);
  }
  if (result.status === 0) {
    const text = String(result.stdout || "").trim();
    if (/^\d+$/.test(text)) {
      return Number(text);
    }
  }
  return null;
}

async function waitForPidByExecutable(exePath, timeout = 5000) {
  const deadline = Date.now() + timeout;
  let last = null;
  while (Date.now() < deadline) {
    last = findPidByExecutable(exePath);
    if (last) {
      return last;
    }
    await delay(250);
  }
  throw new Error(`Could not find running application process for ${exePath}`);
}

function isPidAlive(pid) {
  if (!pid) {
    return false;
  }
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return Boolean(error && error.code !== "ESRCH");
  }
}

function closeMainWindow(pid) {
  const command = [
    "$ErrorActionPreference='Stop'",
    "$p=Get-Process -Id ([int]$env:FORGE_SMOKE_PID)",
    "if(-not $p.CloseMainWindow()){ exit 2 }",
  ].join("; ");
  return runPowerShell(command, { FORGE_SMOKE_PID: String(pid) }, 15000);
}

function forceKillProcessTree(pid) {
  if (!pid) {
    return;
  }
  spawnSync("taskkill.exe", ["/PID", String(pid), "/T", "/F"], {
    encoding: "utf8",
    timeout: 15000,
    windowsHide: true,
  });
}

function queryProcessesUnderTemp(tempRoot) {
  const command = [
    "$prefix=$env:FORGE_SMOKE_TEMP_PREFIX",
    "$hits=@(Get-Process -ErrorAction SilentlyContinue | Where-Object { try { $p=$_.Path; $p -and $p.StartsWith($prefix,[System.StringComparison]::OrdinalIgnoreCase) } catch { $false } })",
    "[Console]::Out.Write([string]$hits.Count)",
    "if($hits.Count -eq 0){ exit 0 } else { exit 3 }",
  ].join("; ");
  const result = runPowerShell(command, { FORGE_SMOKE_TEMP_PREFIX: tempRoot }, 30000);
  if (result.error) {
    throw new Error(`failed to inspect temporary engine processes: ${result.error.message}`);
  }
  const countText = String(result.stdout || "").trim();
  const count = /^\d+$/.test(countText) ? Number(countText) : -1;
  if (result.status === 0) {
    return count >= 0 ? count : 0;
  }
  if (result.status === 3) {
    return count >= 0 ? count : 1;
  }
  throw new Error(
    `failed to inspect temporary engine processes: status ${result.status}: ${String(result.stderr || "").trim()}`,
  );
}

async function getFreePort() {
  return await new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = address && typeof address === "object" ? address.port : 0;
      server.close((error) => {
        if (error) {
          reject(error);
        } else {
          resolve(port);
        }
      });
    });
  });
}

function buildAppEnv(port, tempRoot, webviewData, enginePath) {
  const env = { ...process.env };
  const rawPathKey = Object.keys(env).find((key) => key.toLowerCase() === "path");
  const rawPath = rawPathKey ? String(env[rawPathKey] || "") : "";
  const engineDirectory = path.dirname(path.resolve(enginePath)).toLowerCase();

  const filteredPath = rawPath
    .split(path.delimiter)
    .filter(Boolean)
    .filter((entry) => {
      const cleaned = entry.trim().replace(/^"|"$/g, "");
      if (!cleaned) {
        return false;
      }
      let resolved;
      try {
        resolved = path.resolve(cleaned);
      } catch {
        return false;
      }
      if (resolved.toLowerCase() === engineDirectory) {
        return false;
      }
      for (const executable of ["ffmpeg.exe", "ffprobe.exe", "format-forge.exe"]) {
        try {
          if (fs.existsSync(path.join(resolved, executable))) {
            return false;
          }
        } catch {
          // Ignore inaccessible PATH entries.
        }
      }
      return true;
    });

  for (const key of Object.keys(env)) {
    const lower = key.toLowerCase();
    if (
      lower === "path" ||
      lower === "temp" ||
      lower === "tmp" ||
      lower === "tmpdir" ||
      lower === "webview2_additional_browser_arguments" ||
      lower === "webview2_user_data_folder"
    ) {
      delete env[key];
    }
  }

  env.Path = filteredPath.join(path.delimiter);
  env.TEMP = tempRoot;
  env.TMP = tempRoot;
  env.TMPDIR = tempRoot;
  env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS =
    `--remote-debugging-port=${port} --remote-debugging-address=127.0.0.1`;
  env.WEBVIEW2_USER_DATA_FOLDER = webviewData;
  return env;
}

async function launchApplication(exePath, env, cwd) {
  assertRegularFile(exePath, "application executable");
  const child = spawn(exePath, [], {
    cwd,
    env,
    stdio: "ignore",
    windowsHide: false,
  });
  state.child = child;
  state.appPid = child.pid;
  state.appExited = false;
  state.exitStatus = null;
  state.childError = null;

  child.on("error", (error) => {
    state.childError = error;
  });
  child.once("exit", (code, signal) => {
    state.appExited = true;
    state.exitStatus = { code, signal };
  });

  await new Promise((resolve, reject) => {
    const onSpawn = () => {
      child.removeListener("error", onError);
      resolve();
    };
    const onError = (error) => {
      child.removeListener("spawn", onSpawn);
      reject(new Error(`Could not start application: ${error.message}`));
    };
    child.once("spawn", onSpawn);
    child.once("error", onError);
  });
}

function ensureAppAlive() {
  if (state.childError) {
    throw new Error(`Application process error: ${state.childError.message}`);
  }
  if (state.appExited) {
    const detail = state.exitStatus
      ? `code=${String(state.exitStatus.code)}, signal=${String(state.exitStatus.signal)}`
      : "unknown status";
    throw new Error(`Application exited before smoke completed (${detail})`);
  }
  if (state.page && state.page.isClosed()) {
    throw new Error("Application page closed before smoke completed");
  }
}

async function waitForCdpEndpoint(port, timeout = 30000) {
  const deadline = Date.now() + timeout;
  let lastError = null;
  while (Date.now() < deadline) {
    ensureAppAlive();
    try {
      const response = await fetch(`http://127.0.0.1:${port}/json/version`, {
        signal: AbortSignal.timeout(1200),
      });
      if (response.ok) {
        return;
      }
      lastError = new Error(`CDP endpoint returned HTTP ${response.status}`);
    } catch (error) {
      lastError = error;
    }
    await delay(250);
  }
  throw new Error(`Timed out waiting for CDP endpoint on port ${port}: ${lastError?.message || "unknown error"}`);
}

async function connectToBrowser(port, timeout = 30000) {
  const deadline = Date.now() + timeout;
  let lastError = null;
  while (Date.now() < deadline) {
    ensureAppAlive();
    try {
      return await chromium.connectOverCDP(`http://127.0.0.1:${port}`, { timeout: 5000 });
    } catch (error) {
      lastError = error;
      await delay(300);
    }
  }
  throw new Error(`Could not connect to WebView2 CDP on 127.0.0.1:${port}: ${lastError?.message || "unknown error"}`);
}

async function findMainPage(browser, timeout = 30000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    ensureAppAlive();
    const pages = browser.contexts().flatMap((context) => context.pages());
    for (const page of pages) {
      if (page.isClosed()) {
        continue;
      }
      try {
        const title = await page.title();
        if (title === "format-forge") {
          return page;
        }
      } catch {
        // Page may still be navigating.
      }
    }
    await delay(200);
  }
  throw new Error("Timed out waiting for the format-forge WebView page");
}

async function installProbe(page) {
  return await page.evaluate(() => {
    if (!window.__forgeSmoke) {
      window.__forgeSmoke = {
        installed: false,
        lastSnapshot: null,
        lastStart: null,
      };
    }
    const holder = window.__forgeSmoke;

    const tryWrap = (object, key) => {
      if (!object || typeof object[key] !== "function") {
        return false;
      }
      if (object[key].__forgeSmokeWrapped) {
        return true;
      }
      const original = object[key];
      const wrapped = async function wrappedInvoke(...args) {
        const result = await original.apply(this, args);
        try {
          const command = String(args[0] ?? "");
          if (command === "snapshot") {
            holder.lastSnapshot = result;
          } else if (command === "start") {
            holder.lastStart = result;
          }
        } catch {
          // Observation must never alter command behavior.
        }
        return result;
      };
      try {
        wrapped.__forgeSmokeWrapped = true;
        object[key] = wrapped;
        return object[key] === wrapped || object[key]?.__forgeSmokeWrapped === true;
      } catch {
        return false;
      }
    };

    let wrapped = false;
    if (window.__TAURI_INTERNALS__) {
      wrapped = tryWrap(window.__TAURI_INTERNALS__, "invoke") || wrapped;
    }
    if (window.__TAURI__ && window.__TAURI__.core) {
      wrapped = tryWrap(window.__TAURI__.core, "invoke") || wrapped;
    }
    holder.installed = wrapped;
    return {
      wrapped,
      hasCore: Boolean(window.__TAURI__ && window.__TAURI__.core),
      hasInternals: Boolean(window.__TAURI_INTERNALS__),
    };
  });
}

async function inspectControls(page, specs, markerPrefix = null) {
  return await page.evaluate(
    ({ specs: inputSpecs, markerPrefix: prefix }) => {
      const normText = (value) => String(value ?? "").replace(/\s+/g, " ").trim().toLowerCase();
      const normId = (value) => String(value ?? "").toLowerCase().replace(/[^a-z0-9]/g, "");
      const normValue = (value) => normText(value).replace(/^\./, "");

      const isVisible = (element) => {
        if (!element || !(element instanceof Element)) {
          return false;
        }
        const style = window.getComputedStyle(element);
        if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") {
          return false;
        }
        const rect = element.getBoundingClientRect();
        return rect.width > 1 && rect.height > 1;
      };

      const selector = [
        "button",
        '[role="button"]',
        '[role="tab"]',
        '[role="radio"]',
        '[role="option"]',
        '[role="menuitem"]',
        "a",
        "label",
        'input[type="radio"]',
        'input[type="checkbox"]',
        "[data-testid]",
      ].join(",");
      const nodes = Array.from(document.querySelectorAll(selector)).filter(isVisible);

      return inputSpecs.map((spec, specIndex) => {
        const ids = (spec.ids || []).map((item) => String(item).toLowerCase());
        const idNorms = ids.map(normId).filter(Boolean);
        const tokens = (spec.tokens || []).map(normId).filter(Boolean);
        const texts = (spec.texts || []).map(normText).filter(Boolean);
        const includes = (spec.includes || []).map(normText).filter(Boolean);
        const values = (spec.values || []).map(normValue).filter(Boolean);

        let best = null;
        for (const element of nodes) {
          const testId = String(element.getAttribute("data-testid") || "").toLowerCase();
          const rawId = String(element.id || "").toLowerCase();
          const testIdNorm = normId(testId);
          const idNorm = normId(rawId);
          let score = 0;

          if (
            ids.includes(testId) ||
            ids.includes(rawId) ||
            (testIdNorm && idNorms.includes(testIdNorm)) ||
            (idNorm && idNorms.includes(idNorm))
          ) {
            score = 100;
          } else if (
            tokens.some(
              (token) =>
                (testIdNorm && testIdNorm.includes(token)) || (idNorm && idNorm.includes(token)),
            )
          ) {
            score = 60;
          }

          const ownTexts = [
            normText(element.innerText),
            normText(element.getAttribute("aria-label")),
            normText(element.getAttribute("title")),
          ].filter(Boolean);

          if (texts.some((text) => ownTexts.includes(text))) {
            score = Math.max(score, 90);
          }
          if (includes.some((text) => ownTexts.some((candidate) => candidate.includes(text)))) {
            score = Math.max(score, 50);
          }

          const rawValues = [
            element.value,
            element.getAttribute("value"),
            element.getAttribute("data-value"),
            element.getAttribute("data-target"),
            element.getAttribute("data-operation"),
            element.getAttribute("data-section"),
          ].filter((value) => value !== null && value !== undefined && String(value) !== "");

          if (values.some((wanted) => rawValues.some((raw) => normValue(raw) === wanted))) {
            score = Math.max(score, 80);
          }

          if (score <= 0) {
            continue;
          }

          const textLength = normText(element.innerText).length;
          if (
            !best ||
            score > best.score ||
            (score === best.score && textLength < best.textLength)
          ) {
            best = { element, score, textLength };
          }
        }

        if (!best) {
          return { found: false };
        }

        const element = best.element;
        const control = element.tagName === "LABEL" && element.control ? element.control : element;
        const disabled =
          Boolean(control && control.disabled) ||
          element.getAttribute("aria-disabled") === "true" ||
          Boolean(element.closest("button") && element.closest("button").disabled);

        if (prefix) {
          element.setAttribute("data-forge-smoke-marker", `${prefix}-${specIndex}`);
        }

        return {
          found: true,
          disabled,
          tag: element.tagName,
          testid: element.getAttribute("data-testid") || "",
          text: normText(element.innerText).slice(0, 160),
        };
      });
    },
    { specs, markerPrefix },
  );
}

async function pollUntil(fn, options = {}) {
  const {
    timeout = 10000,
    interval = 100,
    label = "condition",
    checkApp = true,
  } = options;
  const deadline = Date.now() + timeout;
  let lastError = null;
  while (Date.now() < deadline) {
    if (checkApp) {
      ensureAppAlive();
    }
    try {
      const result = await fn();
      if (result) {
        return result;
      }
    } catch (error) {
      lastError = error;
    }
    await delay(interval);
  }
  const suffix = lastError ? `: ${lastError.message}` : "";
  throw new Error(`Timed out waiting for ${label}${suffix}`);
}

async function clickControl(page, spec, options = {}) {
  const {
    timeout = 10000,
    requireEnabled = true,
    description = "control",
  } = options;
  const deadline = Date.now() + timeout;
  let lastInfo = null;

  while (Date.now() < deadline) {
    ensureAppAlive();
    const marker = `click${++markerCounter}`;
    let info;
    try {
      [info] = await inspectControls(page, [spec], marker);
      lastInfo = info;
      if (info && info.found && (!requireEnabled || !info.disabled)) {
        const locator = page.locator(`[data-forge-smoke-marker="${marker}-0"]`).first();
        await locator.click({
          timeout: Math.max(500, Math.min(4000, deadline - Date.now())),
        });
        return info;
      }
    } catch (error) {
      if (Date.now() >= deadline) {
        throw error;
      }
    } finally {
      await page
        .evaluate((selectorMarker) => {
          document
            .querySelectorAll(`[data-forge-smoke-marker="${selectorMarker}"]`)
            .forEach((element) => element.removeAttribute("data-forge-smoke-marker"));
        }, `${marker}-0`)
        .catch(() => {});
    }
    await delay(100);
  }

  const suffix = lastInfo && lastInfo.disabled ? " (disabled)" : "";
  throw new Error(`Timed out waiting for ${description}${suffix}`);
}

async function waitForControl(page, spec, options = {}) {
  const {
    timeout = 10000,
    enabled = false,
    visible = true,
    description = "control",
  } = options;
  const deadline = Date.now() + timeout;
  let lastInfo = null;
  while (Date.now() < deadline) {
    ensureAppAlive();
    const [info] = await inspectControls(page, [spec]);
    lastInfo = info;
    if (visible) {
      if (info.found && (!enabled || !info.disabled)) {
        return info;
      }
    } else if (!info.found) {
      return true;
    }
    await delay(100);
  }
  const stateText = visible
    ? lastInfo?.found
      ? lastInfo.disabled
        ? "found but disabled"
        : "found"
      : "not found"
    : lastInfo?.found
      ? "still visible"
      : "not visible";
  throw new Error(`Timed out waiting for ${description} (${stateText})`);
}

async function waitForHome(page, timeout = 30000) {
  await pollUntil(
    async () => {
      const infos = await inspectControls(page, [
        SECTION_SPECS.image,
        SECTION_SPECS.audio,
        SECTION_SPECS.video,
        SECTION_SPECS.pdf,
      ]);
      return infos.every((info) => info.found);
    },
    { timeout, label: "four home entries", checkApp: true },
  );
}

async function waitForWorkPage(page, timeout = 10000) {
  await waitForControl(page, START_SPEC, {
    timeout,
    visible: true,
    enabled: false,
    description: "work page start button",
  });
}

async function selectVisibleOption(page, options) {
  const { value, texts = [], description = "option" } = options;
  const marker = `select${++markerCounter}`;
  const result = await page.evaluate(
    ({ wantedValue, wantedTexts, markerValue }) => {
      const normText = (input) => String(input ?? "").replace(/\s+/g, " ").trim().toLowerCase();
      const normValue = (input) => normText(input).replace(/^\./, "");
      const isVisible = (element) => {
        if (!element || !(element instanceof Element)) {
          return false;
        }
        const style = window.getComputedStyle(element);
        if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") {
          return false;
        }
        const rect = element.getBoundingClientRect();
        return rect.width > 1 && rect.height > 1;
      };

      const wanted = normValue(wantedValue);
      const normalizedTexts = wantedTexts.map(normText).filter(Boolean);
      for (const select of document.querySelectorAll("select")) {
        if (!isVisible(select) || select.disabled) {
          continue;
        }
        for (const option of select.options) {
          if (option.disabled) {
            continue;
          }
          const optionValue = normValue(option.value);
          const optionText = normText(option.textContent);
          if (
            optionValue === wanted ||
            optionText === wanted ||
            normalizedTexts.includes(optionText)
          ) {
            select.setAttribute("data-forge-smoke-select", markerValue);
            return {
              found: true,
              optionValue: option.value,
              optionText: String(option.textContent || "").trim(),
            };
          }
        }
      }
      return { found: false };
    },
    { wantedValue: value, wantedTexts: texts, markerValue: marker },
  );

  if (!result.found) {
    return null;
  }

  try {
    const locator = page.locator(`[data-forge-smoke-select="${marker}"]`).first();
    await locator.selectOption(result.optionValue);
    return result;
  } catch {
    return null;
  } finally {
    await page
      .evaluate((markerValue) => {
        document
          .querySelectorAll(`[data-forge-smoke-select="${markerValue}"]`)
          .forEach((element) => element.removeAttribute("data-forge-smoke-select"));
      }, marker)
      .catch(() => {});
  }
}

async function chooseTarget(page, value, timeout = 10000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    ensureAppAlive();
    const selected = await selectVisibleOption(page, {
      value,
      texts: [value, `.${value}`, value.toUpperCase()],
      description: `target ${value}`,
    });
    if (selected) {
      return selected;
    }
    try {
      return await clickControl(
        page,
        {
          ids: [
            `target-${value}`,
            `target-${value}-button`,
            `image-target-${value}`,
            `audio-target-${value}`,
            `video-target-${value}`,
          ],
          tokens: [`target-${value}`, `target${value}`],
          values: [value, `.${value}`],
          texts: [value, `.${value}`],
        },
        {
          timeout: Math.min(500, Math.max(150, deadline - Date.now())),
          description: `target ${value}`,
        },
      );
    } catch {
      await delay(100);
    }
  }
  throw new Error(`Timed out choosing target ${value}`);
}

async function choosePdfOperation(page, operation, timeout = 10000) {
  const labels = PDF_OPERATION_LABELS[operation];
  const selected = await selectVisibleOption(page, {
    value: operation,
    texts: labels,
    description: `PDF operation ${operation}`,
  });
  if (selected) {
    return selected;
  }
  return await clickControl(
    page,
    {
      ids: [
        `operation-${operation}`,
        `pdf-operation-${operation}`,
        `pdf-op-${operation}`,
        `op-${operation}`,
        `pdf-action-${operation}`,
        `pdf-${operation}`,
        operation,
      ],
      tokens: [
        `operation-${operation}`,
        `pdf-operation-${operation}`,
        `pdf-action-${operation}`,
        `op-${operation}`,
        `pdf-${operation}`,
      ],
      values: [operation],
      texts: labels,
    },
    { timeout, description: `PDF operation ${operation}` },
  );
}

async function fillSingleRename(page, value, timeout = 10000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    ensureAppAlive();
    const marker = `rename${++markerCounter}`;
    const found = await page.evaluate(
      ({ markerValue }) => {
        const isVisible = (element) => {
          if (!element || !(element instanceof Element)) {
            return false;
          }
          const style = window.getComputedStyle(element);
          if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") {
            return false;
          }
          const rect = element.getBoundingClientRect();
          return rect.width > 1 && rect.height > 1;
        };
        const normCompact = (input) => String(input ?? "").toLowerCase().replace(/[^a-z0-9]/g, "");
        const excludedTypes = new Set([
          "file",
          "checkbox",
          "radio",
          "number",
          "range",
          "hidden",
          "button",
          "submit",
          "reset",
          "color",
          "date",
          "datetime-local",
          "month",
          "time",
          "week",
        ]);

        let best = null;
        for (const element of document.querySelectorAll("input")) {
          if (!isVisible(element) || element.disabled) {
            continue;
          }
          const type = String(element.type || "text").toLowerCase();
          if (excludedTypes.has(type)) {
            continue;
          }
          const rawKey = [
            element.getAttribute("data-testid"),
            element.id,
            element.getAttribute("name"),
            element.getAttribute("placeholder"),
            element.getAttribute("aria-label"),
            element.getAttribute("title"),
          ]
            .filter(Boolean)
            .join(" ");
          const compact = normCompact(rawKey);
          let score = 0;

          if (
            /(prefix|suffix|quality|width|height|pages|ratelist|bitrate)/.test(compact) ||
            /前缀|后缀|质量|宽度|高度|页码|码率/.test(rawKey)
          ) {
            score = 0;
          } else {
            if (/(singlename|singlerename|nameoverride|overridename|rename)/.test(compact)) {
              score = 100;
            }
            if (/(itemname|outputname|targetname)/.test(compact)) {
              score = Math.max(score, 90);
            }
            if (/单改名|单项名称|默认主体|主体|恢复默认/.test(rawKey)) {
              score = Math.max(score, 85);
            }
            if (compact.includes("name")) score = Math.max(score, 70);
          }

          if (score <= 0) {
            continue;
          }
          const textLength = String(element.value || "").length;
          if (!best || score > best.score || (score === best.score && textLength < best.textLength)) {
            best = { element, score, textLength };
          }
        }

        if (!best) {
          return { found: false };
        }
        best.element.setAttribute("data-forge-smoke-fill", markerValue);
        return { found: true, value: best.element.value || "" };
      },
      { markerValue: marker },
    );

    if (found.found) {
      try {
        const locator = page.locator(`[data-forge-smoke-fill="${marker}"]`).first();
        await locator.fill(value);
        await page.evaluate(() => {
          if (document.activeElement && typeof document.activeElement.blur === "function") {
            document.activeElement.blur();
          }
        });
        return;
      } catch {
        // Retry if the row was replaced during plan refresh.
      } finally {
        await page
          .evaluate((markerValue) => {
            document
              .querySelectorAll(`[data-forge-smoke-fill="${markerValue}"]`)
              .forEach((element) => element.removeAttribute("data-forge-smoke-fill"));
          }, marker)
          .catch(() => {});
      }
    }
    await delay(100);
  }
  throw new Error("Timed out locating single-item rename input");
}

async function addPaths(page, paths) {
  const result = await page.evaluate(async (pathList) => {
    const module = await import("./app.js");
    return await module.addPaths(pathList);
  }, paths);

  assert(result && Array.isArray(result.accepted), "addPaths did not return an accepted array");
  assert(Array.isArray(result.rejected), "addPaths did not return a rejected array");
  if (result.rejected.length > 0) {
    throw new Error(`addPaths rejected input: ${JSON.stringify(result.rejected)}`);
  }
  assert(
    result.accepted.length === paths.length,
    `addPaths accepted ${result.accepted.length} of ${paths.length} files`,
  );

  for (let index = 0; index < paths.length; index += 1) {
    const inputPath = paths[index];
    const accepted = result.accepted[index];
    assert(
      accepted && typeof accepted.id === "string" && accepted.id.length > 0,
      `accepted entry ${index} has no id`,
    );
    assert(
      typeof accepted.name === "string" && accepted.name === path.basename(inputPath),
      `accepted entry ${index} has unexpected name`,
    );
    if (accepted.path !== undefined) {
      assert(
        comparablePath(accepted.path) === comparablePath(inputPath),
        `accepted entry ${index} has unexpected path`,
      );
    }
    if (accepted.bytes !== undefined) {
      const stat = fs.lstatSync(inputPath);
      assert(
        Number(accepted.bytes) === stat.size,
        `accepted entry ${index} has unexpected byte count`,
      );
    }
  }
  return result;
}

async function visibleTextContains(page, needles) {
  const text = await page.evaluate(() => {
    const isVisible = (element) => {
      if (!element || !(element instanceof Element)) {
        return false;
      }
      const style = window.getComputedStyle(element);
      if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") {
        return false;
      }
      const rect = element.getBoundingClientRect();
      return rect.width > 1 && rect.height > 1;
    };
    const parts = [document.body ? document.body.innerText : ""];
    for (const element of document.querySelectorAll("input, textarea, select")) {
      if (isVisible(element)) {
        parts.push(String(element.value || ""));
      }
    }
    for (const element of document.querySelectorAll("[title], [aria-label]")) {
      if (isVisible(element)) {
        parts.push(String(element.getAttribute("title") || ""));
        parts.push(String(element.getAttribute("aria-label") || ""));
      }
    }
    return parts.join("\n");
  });
  const normalized = normalizeDisplayText(text);
  return needles.every((needle) => normalized.includes(normalizeDisplayText(needle)));
}

async function waitStartAndPreview(page, needles, description) {
  await pollUntil(
    async () => {
      const [startInfo] = await inspectControls(page, [START_SPEC]);
      if (!startInfo.found || startInfo.disabled) {
        return false;
      }
      return await visibleTextContains(page, needles);
    },
    {
      timeout: 15000,
      interval: 120,
      label: `valid plan and output preview for ${description}`,
      checkApp: true,
    },
  );
}

async function clearProbe(page) {
  await page.evaluate(() => {
    if (window.__forgeSmoke) {
      window.__forgeSmoke.lastSnapshot = null;
      window.__forgeSmoke.lastStart = null;
    }
  });
}

async function getProbe(page) {
  return await page.evaluate(() => {
    const holder = window.__forgeSmoke;
    if (!holder) {
      return null;
    }
    return {
      installed: Boolean(holder.installed),
      lastStart: holder.lastStart ?? null,
      lastSnapshot: holder.lastSnapshot ?? null,
    };
  });
}

function maybeJson(value) {
  if (typeof value === "string") {
    try {
      return JSON.parse(value);
    } catch {
      return value;
    }
  }
  return value;
}

function firstNumber(object, keys) {
  if (!object || typeof object !== "object") {
    return undefined;
  }
  for (const key of keys) {
    const value = object[key];
    if (typeof value === "number" && Number.isFinite(value)) {
      return value;
    }
  }
  return undefined;
}

function normalizeState(value) {
  return String(value ?? "")
    .toLowerCase()
    .replace(/[^a-z]/g, "");
}

function classifyState(value) {
  const normalized = normalizeState(value);
  if (["success", "succeeded", "done", "completed", "complete"].includes(normalized)) {
    return "success";
  }
  if (["failed", "failure", "fail", "error"].includes(normalized)) {
    return "failed";
  }
  if (["skipped", "skip"].includes(normalized)) {
    return "skipped";
  }
  if (["cancelled", "canceled", "cancel"].includes(normalized)) {
    return "cancelled";
  }
  return "active";
}

function analyzeSnapshot(probe) {
  if (!probe) {
    return null;
  }
  const start = maybeJson(probe.lastStart);
  const rawSnapshot =
    probe.lastSnapshot ??
    (start && typeof start === "object" ? start.snapshot ?? start.initialSnapshot ?? null : null);
  const snapshot = maybeJson(rawSnapshot);
  if (!snapshot || typeof snapshot !== "object") {
    return null;
  }

  const startBatch =
    start && typeof start === "object"
      ? start.batchId ?? start.batch_id ?? start.snapshot?.batchId ?? start.snapshot?.batch_id
      : undefined;
  const batchId = snapshot.batchId ?? snapshot.batch_id;
  if (
    startBatch !== undefined &&
    batchId !== undefined &&
    String(startBatch) !== String(batchId)
  ) {
    return { valid: false, mismatch: true };
  }

  const items = Array.isArray(snapshot.items)
    ? snapshot.items
    : Array.isArray(snapshot.tasks)
      ? snapshot.tasks
      : Array.isArray(snapshot.entries)
        ? snapshot.entries
        : [];

  let stateSuccess = 0;
  let stateFailed = 0;
  let stateSkipped = 0;
  let stateCancelled = 0;
  let reason = null;
  const outputs = [];

  for (const item of items) {
    if (!item || typeof item !== "object") {
      continue;
    }
    const category = classifyState(item.state ?? item.status ?? item.taskState);
    if (category === "success") {
      stateSuccess += 1;
    } else if (category === "failed") {
      stateFailed += 1;
    } else if (category === "skipped") {
      stateSkipped += 1;
    } else if (category === "cancelled") {
      stateCancelled += 1;
    }
    if (!reason) {
      const candidate = item.reason ?? item.reasonCode ?? item.error ?? null;
      if (candidate) {
        reason = candidate;
      }
    }
    if (item.output) {
      outputs.push(String(item.output));
    }
  }

  const counts =
    snapshot.counts && typeof snapshot.counts === "object"
      ? snapshot.counts
      : snapshot.summary && typeof snapshot.summary === "object"
        ? snapshot.summary
        : snapshot;

  const totalField = firstNumber(counts, ["total", "taskCount", "task_count"]);
  const successField = firstNumber(counts, ["success", "succeeded", "done", "completed"]);
  const failedField = firstNumber(counts, ["failed", "failures", "error"]);
  const skippedField = firstNumber(counts, ["skipped", "skip"]);
  const cancelledField = firstNumber(counts, ["cancelled", "canceled", "cancel"]);
  const unfinishedField = firstNumber(counts, ["unfinished", "remaining", "activeRemaining"]);

  const total =
    totalField !== undefined
      ? totalField
      : items.length > 0
        ? items.length
        : undefined;
  const success = successField !== undefined ? successField : stateSuccess;
  const failed = failedField !== undefined ? failedField : stateFailed;
  const skipped = skippedField !== undefined ? skippedField : stateSkipped;
  const cancelled = cancelledField !== undefined ? cancelledField : stateCancelled;

  let unfinished = unfinishedField;
  if (unfinished === undefined && total !== undefined) {
    unfinished = Math.max(0, total - (success + failed + skipped + cancelled));
  }

  const terminal = Boolean(total !== undefined && total > 0 && unfinished === 0);
  let reasonText = null;
  if (reason !== null && reason !== undefined) {
    if (typeof reason === "object") {
      reasonText = JSON.stringify(reason);
    } else {
      reasonText = String(reason);
    }
  }

  return {
    valid: true,
    batchId: batchId === undefined ? null : String(batchId),
    total: total ?? null,
    success,
    failed,
    skipped,
    cancelled,
    unfinished: unfinished ?? null,
    terminal,
    reason: reasonText,
    outputs,
  };
}

function assertSnapshotSuccess(analysis, expectedCount) {
  assert(analysis && analysis.valid, "No valid final snapshot available");
  if (analysis.failed > 0) {
    throw new Error(
      `Batch failed: ${analysis.failed} failed${analysis.reason ? ` (${analysis.reason})` : ""}`,
    );
  }
  if (analysis.skipped > 0) {
    throw new Error(`Batch contained ${analysis.skipped} skipped task(s)`);
  }
  if (analysis.cancelled > 0) {
    throw new Error(`Batch contained ${analysis.cancelled} cancelled task(s)`);
  }
  assert(analysis.terminal, `Batch snapshot is not terminal: ${JSON.stringify(analysis)}`);
  assert(
    analysis.total === expectedCount,
    `Batch total mismatch: expected ${expectedCount}, got ${analysis.total}`,
  );
  assert(
    analysis.success === expectedCount,
    `Batch success count mismatch: expected ${expectedCount}, got ${analysis.success}`,
  );
}

async function verifyDomTerminal(page, expectedCount) {
  const dom = await page.evaluate(() => {
    const isVisible = (element) => {
      if (!element || !(element instanceof Element)) {
        return false;
      }
      const style = window.getComputedStyle(element);
      if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") {
        return false;
      }
      const rect = element.getBoundingClientRect();
      return rect.width > 1 && rect.height > 1;
    };
    const stateValues = [];
    for (const element of document.querySelectorAll(
      "[data-state], [data-status], [data-task-state]",
    )) {
      if (!isVisible(element)) {
        continue;
      }
      for (const attribute of ["data-state", "data-status", "data-task-state"]) {
        const value = element.getAttribute(attribute);
        if (value) {
          stateValues.push(value);
        }
      }
    }
    for (const element of document.querySelectorAll('[data-testid*="status"]')) {
      if (isVisible(element) && element.children.length === 0) {
        const text = String(element.innerText || "").trim();
        if (text) {
          stateValues.push(text);
        }
      }
    }
    return {
      stateValues,
      bodyText: document.body ? document.body.innerText : "",
    };
  });

  let success = 0;
  let failed = 0;
  let skipped = 0;
  let cancelled = 0;
  for (const value of dom.stateValues) {
    const category = classifyState(value);
    if (category === "success") {
      success += 1;
    } else if (category === "failed") {
      failed += 1;
    } else if (category === "skipped") {
      skipped += 1;
    } else if (category === "cancelled") {
      cancelled += 1;
    }
  }

  if (failed > 0 || skipped > 0 || cancelled > 0) {
    throw new Error(
      `DOM terminal states contain failure/skip/cancel: failed=${failed}, skipped=${skipped}, cancelled=${cancelled}`,
    );
  }
  if (success >= expectedCount) {
    return { source: "dom-state", success };
  }

  const lines = dom.bodyText
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
  const badLinePattern = /^(失败|已跳过|跳过|已取消|failed|skipped|cancelled|canceled)(?:\s|:|：|$)/i;
  const zeroPattern = /(?:^|\D)0(?:\D|$)/;
  const badLines = lines.filter(
    (line) => badLinePattern.test(line) && !zeroPattern.test(line),
  );
  if (badLines.length > 0) {
    throw new Error(`DOM shows non-zero failure/skip/cancel status: ${badLines[0]}`);
  }

  const successPattern = /(成功|已完成|success|completed|done)/i;
  assert(successPattern.test(dom.bodyText), "DOM does not show a success indication");
  return { source: "dom-text", success: expectedCount };
}

function sampleEngineForMode(mode, phase = "running") {
  const dirs = listEngineDirs(state.tempRoot);
  const count = dirs.length;
  state.engineWatch.maxCount = Math.max(state.engineWatch.maxCount, count);

  if (mode === "forbid") {
    if (count > 0) {
      throw new Error(`Unexpected media engine directory during ${phase}: ${dirs[0]}`);
    }
    return dirs;
  }

  if (mode === "require") {
    if (count > 1) {
      throw new Error(`Multiple media engine directories appeared during ${phase}: ${JSON.stringify(dirs)}`);
    }
    if (count === 1) {
      const name = path.basename(dirs[0]);
      if (!state.engineWatch.seen) {
        state.engineWatch.seen = true;
        state.engineWatch.name = name;
      } else if (state.engineWatch.name !== name) {
        throw new Error(
          `Media engine directory changed from ${state.engineWatch.name} to ${name}`,
        );
      }
    }
    return dirs;
  }

  if (mode === "same") {
    assert(
      state.engineWatch.seen,
      "Media engine directory was expected to be initialized before this batch",
    );
    if (count !== 1) {
      throw new Error(`Expected one persistent media engine directory, got ${count}`);
    }
    const name = path.basename(dirs[0]);
    if (name !== state.engineWatch.name) {
      throw new Error(
        `Media engine directory changed from ${state.engineWatch.name} to ${name}`,
      );
    }
    return dirs;
  }

  throw new Error(`Unknown engine watch mode: ${mode}`);
}

function finishEngineMode(mode, phase = "completion") {
  const dirs = sampleEngineForMode(mode, phase);
  if (mode === "require" || mode === "same") {
    assert(state.engineWatch.seen, "Media engine directory was never observed");
    assert(
      dirs.length === 1 && path.basename(dirs[0]) === state.engineWatch.name,
      `Media engine directory missing at batch completion: ${JSON.stringify(dirs)}`,
    );
  }
}

async function executeBatch(page, options) {
  const {
    name,
    expectedFiles,
    expectedCount = 1,
    engineMode = "forbid",
    timeout = 120000,
  } = options;

  sampleEngineForMode(engineMode, `${name} pre-start`);
  await clearProbe(page);
  await clickControl(page, START_SPEC, {
    timeout: 5000,
    description: `${name} start button`,
  });

  const deadline = Date.now() + timeout;
  let completed = false;
  let domVerified = false;
  let iterations = 0;

  while (Date.now() < deadline) {
    ensureAppAlive();
    sampleEngineForMode(engineMode, name);
    iterations += 1;

    const probe = await getProbe(page);
    const analysis = analyzeSnapshot(probe);
    if (analysis && analysis.valid) {
      if (analysis.failed > 0 || analysis.skipped > 0 || analysis.cancelled > 0) {
        throw new Error(
          `Batch ${name} ended unsuccessfully: ${JSON.stringify({
            failed: analysis.failed,
            skipped: analysis.skipped,
            cancelled: analysis.cancelled,
            reason: analysis.reason,
          })}`,
        );
      }
      if (analysis.terminal) {
        if (
          analysis.total !== expectedCount ||
          analysis.success !== expectedCount ||
          analysis.failed !== 0 ||
          analysis.skipped !== 0 ||
          analysis.cancelled !== 0
        ) {
          throw new Error(`Batch ${name} counts are incorrect: ${JSON.stringify(analysis)}`);
        }
        completed = true;
        break;
      }
    }

    if (iterations % 3 === 0) {
      const [newBatch] = await inspectControls(page, [NEW_BATCH_SPEC]);
      if (newBatch.found && expectedFiles.every(isNonEmptyRegularFile)) {
        await delay(400);
        const delayedProbe = await getProbe(page);
        const delayedAnalysis = analyzeSnapshot(delayedProbe);
        if (delayedAnalysis && delayedAnalysis.valid && delayedAnalysis.total !== null) {
          assertSnapshotSuccess(delayedAnalysis, expectedCount);
          completed = true;
          break;
        }
        await verifyDomTerminal(page, expectedCount);
        domVerified = true;
        completed = true;
        break;
      }
    }

    await delay(100);
  }

  if (!completed) {
    throw new Error(`Timed out after ${timeout} ms waiting for batch ${name}`);
  }

  await pollUntil(
    () => expectedFiles.every(isNonEmptyRegularFile),
    {
      timeout: 5000,
      interval: 100,
      label: `outputs for ${name}`,
      checkApp: true,
    },
  );
  await waitForControl(page, NEW_BATCH_SPEC, {
    timeout: 7000,
    description: `${name} completion actions`,
  });

  let finalAnalysis = null;
  const finalDeadline = Date.now() + 1500;
  while (Date.now() < finalDeadline) {
    const probe = await getProbe(page);
    const analysis = analyzeSnapshot(probe);
    if (analysis && analysis.valid && analysis.total !== null) {
      finalAnalysis = analysis;
      if (analysis.terminal) {
        break;
      }
    }
    await delay(150);
  }

  if (finalAnalysis && finalAnalysis.valid && finalAnalysis.terminal) {
    assertSnapshotSuccess(finalAnalysis, expectedCount);
  } else if (!domVerified) {
    await verifyDomTerminal(page, expectedCount);
  }

  finishEngineMode(engineMode, `${name} completion`);
  assertNoOutputTemps();

  return finalAnalysis;
}

async function takeScreenshot(page, name) {
  const filename = `${state.round}-${name}.png`;
  const target = path.join(state.screenshotDir, filename);
  await page.screenshot({
    path: target,
    fullPage: true,
    animations: "disabled",
    timeout: 10000,
  });
  state.screenshots.push(filename);
  return target;
}

async function enterSection(page, section) {
  await clickControl(page, SECTION_SPECS[section], {
    timeout: 10000,
    description: `${section} home entry`,
  });
  await waitForWorkPage(page, 10000);
}

async function returnHome(page) {
  await clickControl(page, HOME_SPEC, {
    timeout: 5000,
    description: "return home button",
  });
  await waitForHome(page, 15000);
}

async function clearCompletedBatch(page) {
  await clickControl(page, NEW_BATCH_SPEC, {
    timeout: 7000,
    description: "new batch button",
  });
  await waitForControl(page, NEW_BATCH_SPEC, {
    timeout: 7000,
    visible: false,
    description: "new batch button to close results",
  });
}

function assertJpegDimensions(target, expectedWidth, expectedHeight) {
  const bytes = fs.readFileSync(target);
  assert(
    bytes.length >= 4 && bytes[0] === 0xff && bytes[1] === 0xd8,
    `Not a JPEG file: ${target}`,
  );
  let index = 2;
  while (index + 3 < bytes.length) {
    if (bytes[index] !== 0xff) {
      index += 1;
      continue;
    }
    while (index < bytes.length && bytes[index] === 0xff) {
      index += 1;
    }
    if (index >= bytes.length) {
      break;
    }
    const marker = bytes[index];
    index += 1;
    if (marker === 0xd9 || marker === 0xda) {
      break;
    }
    if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd7)) {
      continue;
    }
    if (index + 2 > bytes.length) {
      break;
    }
    const segmentLength = bytes.readUInt16BE(index);
    if (segmentLength < 2 || index + segmentLength > bytes.length) {
      break;
    }
    const isSof =
      (marker >= 0xc0 && marker <= 0xc3) ||
      (marker >= 0xc5 && marker <= 0xc7) ||
      (marker >= 0xc9 && marker <= 0xcb) ||
      (marker >= 0xcd && marker <= 0xcf);
    if (isSof) {
      if (segmentLength < 7) {
        break;
      }
      const height = bytes.readUInt16BE(index + 3);
      const width = bytes.readUInt16BE(index + 5);
      assert(
        width === expectedWidth && height === expectedHeight,
        `Unexpected JPEG dimensions for ${target}: expected ${expectedWidth}x${expectedHeight}, got ${width}x${height}`,
      );
      return;
    }
    index += segmentLength;
  }
  throw new Error(`Could not locate JPEG SOF dimensions in ${target}`);
}

function readEbmlDocType(target) {
  const bytes = fs.readFileSync(target);
  const limit = Math.min(bytes.length, 4096);
  for (let index = 0; index < limit - 2; index += 1) {
    if (bytes[index] !== 0x42 || bytes[index + 1] !== 0x82) {
      continue;
    }
    const start = index + 2;
    if (start >= bytes.length) {
      continue;
    }
    const first = bytes[start];
    let mask = 0x80;
    let length = 1;
    while (length <= 8 && (first & mask) === 0) {
      mask >>= 1;
      length += 1;
    }
    if (length > 8 || start + length > limit) {
      continue;
    }
    let size = first & (mask - 1);
    for (let offset = 1; offset < length; offset += 1) {
      size = (size << 8) | bytes[start + offset];
    }
    if (size <= 0 || size > 64 || start + length + size > bytes.length) {
      continue;
    }
    const value = bytes
      .subarray(start + length, start + length + size)
      .toString("ascii")
      .replace(/\0+$/g, "");
    if (value === "webm" || value === "matroska") {
      return value;
    }
  }
  return null;
}

async function closeAppNormally() {
  const pid = state.appPid;
  assert(pid, "No application PID is available for normal close");

  const childGone = () => !state.child || state.appExited;
  if (childGone() && !isPidAlive(pid)) {
    throw new Error("Application exited before normal close was requested");
  }

  let attempt = 0;
  while (attempt < 4) {
    if (childGone() || (!state.child && !isPidAlive(pid))) {
      break;
    }
    const result = closeMainWindow(pid);
    if (result.error) {
      throw new Error(`Failed to request normal window close: ${result.error.message}`);
    }
    if (result.status === 0) {
      break;
    }
    if (childGone() || (!state.child && !isPidAlive(pid))) {
      break;
    }
    attempt += 1;
    await delay(350);
  }

  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    const launchedGone = state.child ? state.appExited : true;
    const externalGone = state.child ? true : !isPidAlive(pid);
    if (launchedGone && externalGone) {
      break;
    }
    await delay(100);
  }

  if (state.child && !state.appExited) {
    throw new Error("Application did not exit within 15 seconds after normal window close");
  }
  if (!state.child && isPidAlive(pid)) {
    throw new Error("Application process did not exit within 15 seconds after normal window close");
  }

  const cleanupDeadline = Date.now() + 5000;
  while (Date.now() < cleanupDeadline && listEngineDirs(state.tempRoot).length > 0) {
    await delay(150);
  }
  const remaining = listEngineDirs(state.tempRoot);
  assert(
    remaining.length === 0,
    `Media engine temporary directory remains after normal exit: ${remaining.join(", ")}`,
  );

  await delay(200);
  const processCount = queryProcessesUnderTemp(state.tempRoot);
  assert(
    processCount === 0,
    `${processCount} process(es) still run from the application temporary directory after exit`,
  );
}

async function verifyFinalState(page) {
  for (const [file, expectedHash] of state.sourceHashes.entries()) {
    assertRegularFile(file, `source ${file}`);
    const actualHash = sha256File(file);
    assert(
      actualHash === expectedHash,
      `Source file changed during smoke: ${file} (expected ${expectedHash}, got ${actualHash})`,
    );
  }

  for (const [file, expectedHash] of state.splitHashes.entries()) {
    assertRegularFile(file, `split source ${file}`);
    const actualHash = sha256File(file);
    assert(
      actualHash === expectedHash,
      `Split page changed during merge: ${file} (expected ${expectedHash}, got ${actualHash})`,
    );
  }

  const splitDirectory = path.join(state.root, "book.pages");
  assertDirectoryEntriesExact(splitDirectory, [
    "page-0001.pdf",
    "page-0002.pdf",
    "joined.pdf",
  ]);

  const photoJpg = path.join(state.root, "photo.jpg");
  const toneMp3 = path.join(state.root, "tone.mp3");
  const clipWebm = path.join(state.root, "clip.webm");
  const joinedPdf = path.join(splitDirectory, "joined.pdf");

  for (const [file, label] of [
    [photoJpg, "photo.jpg"],
    [toneMp3, "tone.mp3"],
    [clipWebm, "clip.webm"],
    [joinedPdf, "joined.pdf"],
  ]) {
    assertRegularFile(file, label);
  }

  assertJpegDimensions(photoJpg, 64, 48);
  assertNoOutputTemps();
  assert(
    listEngineDirs(state.tempRoot).length === 0,
    "Media engine directory remains after application exit",
  );
  assert(
    state.engineWatch.seen && state.engineWatch.name,
    "Media engine directory was never observed for audio/video",
  );

  const mp3Decode = runEngine(
    state.engine,
    [
      "-nostdin",
      "-v",
      "error",
      "-xerror",
      "-abort_on",
      "empty_output",
      "-f",
      "mp3",
      "-i",
      toneMp3,
      "-map",
      "0:a:0",
      "-f",
      "null",
      "-",
    ],
    "MP3 decode verification",
  );
  assert(mp3Decode.stdout === "" || typeof mp3Decode.stdout === "string", "Unexpected MP3 verification output");

  const mp3Info = runEngine(
    state.engine,
    [
      "-nostdin",
      "-hide_banner",
      "-nostats",
      "-v",
      "info",
      "-xerror",
      "-abort_on",
      "empty_output",
      "-f",
      "mp3",
      "-i",
      toneMp3,
      "-map",
      "0:a:0",
      "-f",
      "null",
      "-",
    ],
    "MP3 stream info verification",
  );
  assert(
    /Audio:\s*mp3\b/i.test(mp3Info.stderr),
    "MP3 output stream is not reported as MP3",
  );
  assert(/48000\s*Hz/i.test(mp3Info.stderr), "MP3 output is not 48000 Hz");
  assert(
    /\bstereo\b/i.test(mp3Info.stderr) || /\b2\s+channels\b/i.test(mp3Info.stderr),
    "MP3 output is not stereo",
  );

  const webmDecode = runEngine(
    state.engine,
    [
      "-nostdin",
      "-v",
      "error",
      "-xerror",
      "-abort_on",
      "empty_output+empty_output_stream",
      "-f",
      "matroska",
      "-i",
      clipWebm,
      "-map",
      "0:V:0",
      "-map",
      "0:a:0",
      "-f",
      "null",
      "-",
    ],
    "WebM decode verification",
  );
  assert(webmDecode.stdout === "" || typeof webmDecode.stdout === "string", "Unexpected WebM verification output");

  const webmInfo = runEngine(
    state.engine,
    [
      "-nostdin",
      "-hide_banner",
      "-nostats",
      "-v",
      "info",
      "-xerror",
      "-abort_on",
      "empty_output+empty_output_stream",
      "-f",
      "matroska",
      "-i",
      clipWebm,
      "-map",
      "0:V:0",
      "-map",
      "0:a:0",
      "-f",
      "null",
      "-",
    ],
    "WebM stream info verification",
  );
  assert(/Video:\s*vp9\b/i.test(webmInfo.stderr), "WebM video stream is not VP9");
  assert(/Audio:\s*opus\b/i.test(webmInfo.stderr), "WebM audio stream is not Opus");

  const docType = readEbmlDocType(clipWebm);
  assert(docType === "webm", `WebM EBML DocType is not webm: ${String(docType)}`);

  recordStep("final file, hash, stream and temporary-state verification", {
    engineDirectory: state.engineWatch.name,
    jpeg: "64x48",
    mp3: "MP3 48000 Hz stereo",
    webm: "EBML webm; VP9 + Opus",
  });
}

function prepareConfiguration() {
  const rootValue =
    stringValue(cli.root) ||
    stringValue(cli.work) ||
    stringValue(process.env.FORGE_SMOKE_ROOT) ||
    stringValue(process.env.FORGE_SMOKE_WORK);
  assert(rootValue, "FORGE_SMOKE_ROOT (or --root) is required");

  const engineValue =
    stringValue(cli.engine) ||
    stringValue(process.env.FORGE_SMOKE_ENGINE) ||
    stringValue(process.env.FORGE_SMOKE_FFMPEG);
  assert(engineValue, "FORGE_SMOKE_ENGINE (or --engine) is required");

  const appValue =
    stringValue(cli.app) ||
    stringValue(process.env.FORGE_SMOKE_APP) ||
    stringValue(process.env.FORGE_SMOKE_APP_PATH) ||
    stringValue(process.env.FORGE_SMOKE_APP_EXE);

  const attach =
    Boolean(cli.attach) ||
    Boolean(cli["connect-only"]) ||
    process.env.FORGE_SMOKE_ATTACH === "1" ||
    process.env.FORGE_SMOKE_CONNECT_ONLY === "1";

  const portRaw =
    stringValue(cli.port) ||
    stringValue(process.env.FORGE_SMOKE_CDP_PORT) ||
    stringValue(process.env.FORGE_SMOKE_PORT);
  let port = null;
  if (portRaw) {
    const parsed = Number(portRaw);
    assert(Number.isInteger(parsed) && parsed > 0 && parsed <= 65535, `Invalid CDP port: ${portRaw}`);
    port = parsed;
  }

  const pidRaw =
    stringValue(cli.pid) ||
    stringValue(process.env.FORGE_SMOKE_APP_PID);
  let pid = null;
  if (pidRaw) {
    const parsed = Number(pidRaw);
    assert(Number.isInteger(parsed) && parsed > 0, `Invalid application PID: ${pidRaw}`);
    pid = parsed;
  }

  if (!attach) {
    assert(appValue, "App executable is required unless attach mode is used");
  }
  if (attach) {
    assert(port, "CDP port is required in attach mode");
  }
  if (!pid) {
    assert(appValue || attach, "Application executable or PID is required");
  }

  const roundRaw =
    stringValue(cli.round) ||
    stringValue(process.env.FORGE_SMOKE_ROUND) ||
    "smoke";
  const round = roundRaw.replace(/[^A-Za-z0-9_-]/g, "-") || "smoke";

  const root = path.resolve(rootValue);
  const tempRoot = path.resolve(
    stringValue(cli.temp) ||
      stringValue(process.env.FORGE_SMOKE_TEMP) ||
      stringValue(process.env.FORGE_SMOKE_TEMP_DIR) ||
      path.join(root, "tmp"),
  );
  const webviewData = path.resolve(
    stringValue(cli["webview-data"]) ||
      stringValue(process.env.FORGE_SMOKE_WEBVIEW_DATA) ||
      path.join(root, "webview2-data"),
  );
  const screenshotDir = path.resolve(
    stringValue(cli.screenshots) ||
      stringValue(process.env.FORGE_SMOKE_SCREENSHOTS) ||
      path.join(root, "screenshots"),
  );
  const appCwd = path.resolve(
    stringValue(cli["app-cwd"]) ||
      stringValue(process.env.FORGE_SMOKE_APP_CWD) ||
      path.join(root, "app-cwd"),
  );

  state.root = root;
  state.tempRoot = tempRoot;
  state.webviewData = webviewData;
  state.screenshotDir = screenshotDir;
  state.appCwd = appCwd;
  state.engine = path.resolve(engineValue);
  state.appPath = appValue ? path.resolve(appValue) : null;
  state.appPid = pid;
  state.port = port;
  state.attach = attach;
  state.round = round;
}

function prepareFilesAndSamples() {
  assertRegularFile(state.engine, "media engine");
  ensureDirectory(state.root);
  ensureDirectory(state.tempRoot);
  ensureDirectory(state.webviewData);
  ensureDirectory(state.screenshotDir);
  ensureDirectory(state.appCwd);

  assert(
    fs.readdirSync(state.appCwd).length === 0,
    `Application working directory must start empty: ${state.appCwd}`,
  );
  assert(
    listEngineDirs(state.tempRoot).length === 0,
    "Media engine temporary directory already exists before application launch",
  );

  const photoPng = path.join(state.root, "photo.png");
  const bookPdf = path.join(state.root, "book.pdf");
  const toneWav = path.join(state.root, "tone.wav");
  const clipMp4 = path.join(state.root, "clip.mp4");

  copyFixtureIfNeeded(path.join(GUI_DIR, "tests", "fixtures", "photo.png"), photoPng);
  copyFixtureIfNeeded(path.join(GUI_DIR, "tests", "fixtures", "book.pdf"), bookPdf);

  if (!lstatMaybe(toneWav)) {
    runEngine(
      state.engine,
      [
        "-nostdin",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=3",
        "-c:a",
        "pcm_s16le",
        toneWav,
      ],
      "tone.wav sample generation",
    );
  } else {
    assertRegularFile(toneWav, "tone.wav");
  }

  if (!lstatMaybe(clipMp4)) {
    runEngine(
      state.engine,
      [
        "-nostdin",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x240:rate=24:duration=3",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=880:duration=3",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        clipMp4,
      ],
      "clip.mp4 sample generation",
    );
  } else {
    assertRegularFile(clipMp4, "clip.mp4");
  }

  assertRegularFile(toneWav, "tone.wav");
  assertRegularFile(clipMp4, "clip.mp4");

  const expectedAbsent = [
    path.join(state.root, "photo.jpg"),
    path.join(state.root, "tone.mp3"),
    path.join(state.root, "clip.webm"),
    path.join(state.root, "book.pages"),
  ];
  for (const target of expectedAbsent) {
    assert(!lstatMaybe(target), `Output path already exists before smoke: ${target}`);
  }
  assertNoOutputTemps();

  state.sourceHashes = new Map([
    [photoPng, sha256File(photoPng)],
    [bookPdf, sha256File(bookPdf)],
    [toneWav, sha256File(toneWav)],
    [clipMp4, sha256File(clipMp4)],
  ]);
}

async function executeOperations(page) {
  const photoPng = path.join(state.root, "photo.png");
  const photoJpg = path.join(state.root, "photo.jpg");
  const bookPdf = path.join(state.root, "book.pdf");
  const splitDirectory = path.join(state.root, "book.pages");
  const page1 = path.join(splitDirectory, "page-0001.pdf");
  const page2 = path.join(splitDirectory, "page-0002.pdf");
  const joinedPdf = path.join(splitDirectory, "joined.pdf");
  const toneWav = path.join(state.root, "tone.wav");
  const toneMp3 = path.join(state.root, "tone.mp3");
  const clipMp4 = path.join(state.root, "clip.mp4");
  const clipWebm = path.join(state.root, "clip.webm");

  await waitForHome(page, 30000);
  await page.bringToFront().catch(() => {});
  await installProbe(page);
  sampleEngineForMode("forbid", "initial application state");
  await takeScreenshot(page, "01-home");

  state.currentStep = "image conversion";
  await enterSection(page, "image");
  await addPaths(page, [photoPng]);
  await chooseTarget(page, "jpg");
  await waitStartAndPreview(page, [photoJpg], "image photo.png → jpg");
  await takeScreenshot(page, "02-image-ready");
  await executeBatch(page, {
    name: "image",
    expectedFiles: [photoJpg],
    expectedCount: 1,
    engineMode: "forbid",
  });
  assertRegularFile(photoJpg, "photo.jpg");
  assertJpegDimensions(photoJpg, 64, 48);
  await takeScreenshot(page, "03-image-success");
  recordStep("image photo.png → jpg");

  await clearCompletedBatch(page);
  await returnHome(page);

  state.currentStep = "PDF split";
  await enterSection(page, "pdf");
  await choosePdfOperation(page, "split");
  await addPaths(page, [bookPdf]);
  await waitStartAndPreview(page, [splitDirectory, "page-0001.pdf"], "PDF split");
  await takeScreenshot(page, "04-pdf-split-ready");
  await executeBatch(page, {
    name: "PDF split",
    expectedFiles: [page1, page2],
    expectedCount: 1,
    engineMode: "forbid",
  });
  assertDirectoryEntriesExact(splitDirectory, ["page-0001.pdf", "page-0002.pdf"]);
  assertRegularFile(page1, "book.pages/page-0001.pdf");
  assertRegularFile(page2, "book.pages/page-0002.pdf");
  state.splitHashes = new Map([
    [page1, sha256File(page1)],
    [page2, sha256File(page2)],
  ]);
  await takeScreenshot(page, "05-pdf-split-success");
  recordStep("PDF split book.pdf");

  await clearCompletedBatch(page);

  state.currentStep = "PDF merge";
  await choosePdfOperation(page, "merge");
  await addPaths(page, [page2, page1]);
  await fillSingleRename(page, "joined");
  await waitStartAndPreview(page, [joinedPdf, "joined.pdf"], "PDF merge");
  await takeScreenshot(page, "06-pdf-merge-ready");
  await executeBatch(page, {
    name: "PDF merge",
    expectedFiles: [joinedPdf],
    expectedCount: 1,
    engineMode: "forbid",
  });
  assertDirectoryEntriesExact(splitDirectory, [
    "page-0001.pdf",
    "page-0002.pdf",
    "joined.pdf",
  ]);
  assertRegularFile(joinedPdf, "book.pages/joined.pdf");
  for (const [file, expectedHash] of state.splitHashes.entries()) {
    assert(
      sha256File(file) === expectedHash,
      `Split page changed during merge: ${file}`,
    );
  }
  await takeScreenshot(page, "07-pdf-merge-success");
  recordStep("PDF merge page-0002.pdf + page-0001.pdf → joined.pdf");

  await clearCompletedBatch(page);
  await returnHome(page);

  state.currentStep = "audio conversion";
  await enterSection(page, "audio");
  await addPaths(page, [toneWav]);
  await chooseTarget(page, "mp3");
  await waitStartAndPreview(page, [toneMp3], "audio tone.wav → mp3");
  await takeScreenshot(page, "08-audio-ready");
  await executeBatch(page, {
    name: "audio",
    expectedFiles: [toneMp3],
    expectedCount: 1,
    engineMode: "require",
  });
  assertRegularFile(toneMp3, "tone.mp3");
  assert(state.engineWatch.seen, "Media engine was not initialized for audio conversion");
  await takeScreenshot(page, "09-audio-success");
  recordStep("audio tone.wav → mp3", { engineDirectory: state.engineWatch.name });

  await clearCompletedBatch(page);
  await returnHome(page);

  state.currentStep = "video conversion";
  await enterSection(page, "video");
  await addPaths(page, [clipMp4]);
  await chooseTarget(page, "webm");
  await waitStartAndPreview(page, [clipWebm], "video clip.mp4 → webm");
  await takeScreenshot(page, "10-video-ready");
  await executeBatch(page, {
    name: "video",
    expectedFiles: [clipWebm],
    expectedCount: 1,
    engineMode: "same",
  });
  assertRegularFile(clipWebm, "clip.webm");
  await takeScreenshot(page, "11-video-success");
  recordStep("video clip.mp4 → webm", { engineDirectory: state.engineWatch.name });

  assertNoOutputTemps();
}

async function run() {
  prepareConfiguration();
  prepareFilesAndSamples();

  if (!state.attach) {
    if (!state.port) {
      state.port = await getFreePort();
    }
    const env = buildAppEnv(state.port, state.tempRoot, state.webviewData, state.engine);
    await launchApplication(state.appPath, env, state.appCwd);
  }

  await waitForCdpEndpoint(state.port, 30000);
  state.browser = await connectToBrowser(state.port, 30000);
  state.page = await findMainPage(state.browser, 30000);

  if (state.attach && !state.appPid) {
    assert(state.appPath, "Attach mode requires FORGE_SMOKE_APP or FORGE_SMOKE_APP_PID for normal close");
    state.appPid = await waitForPidByExecutable(state.appPath, 5000);
  }

  await executeOperations(state.page);

  state.currentStep = "normal window close and cleanup";
  await closeAppNormally();
  state.closedNormally = true;
  recordStep("normal window close and temporary cleanup", {
    engineDirectoryRemoved: state.engineWatch.name,
  });

  state.currentStep = "final verification";
  await verifyFinalState(state.page);
}

async function closeBrowserQuietly() {
  if (!state.browser) {
    return;
  }
  const browser = state.browser;
  state.browser = null;
  try {
    await Promise.race([browser.close(), delay(3000)]);
  } catch {
    // The app exit may already have disconnected CDP.
  }
}

async function writeReport(passed, failure) {
  if (!state.screenshotDir) {
    return;
  }
  try {
    ensureDirectory(state.screenshotDir);
    const report = {
      round: state.round,
      passed,
      exitStatus: passed ? 0 : 1,
      timestamp: new Date().toISOString(),
      failedStep: passed ? null : state.currentStep,
      error: failure ? sanitizeForReport(failure.message || String(failure)) : null,
      screenshots: [...state.screenshots],
      engineWatch: {
        seen: state.engineWatch.seen,
        name: state.engineWatch.name,
        maxCount: state.engineWatch.maxCount,
      },
      steps: state.steps.map((step) => ({
        ...step,
        detail: step.detail === undefined ? undefined : sanitizeForReport(JSON.stringify(step.detail)),
      })),
    };
    const reportPath = path.join(state.screenshotDir, `smoke-report-${state.round}.json`);
    fs.writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`, "utf8");
    console.log(`[smoke:${state.round}] report ${reportPath}`);
  } catch (error) {
    console.error(`[smoke:${state.round}] could not write report: ${error.message}`);
  }
}

let failure = null;
try {
  await run();
} catch (error) {
  failure = error instanceof Error ? error : new Error(String(error));
  console.error(
    `[smoke:${state.round}] FAIL at ${state.currentStep}: ${sanitizeForReport(failure.message)}`,
  );
  if (state.page && !state.page.isClosed() && state.screenshotDir) {
    try {
      ensureDirectory(state.screenshotDir);
      const safeStep = String(state.currentStep || "failure").replace(/[^A-Za-z0-9_-]/g, "-");
      const failureShot = path.join(
        state.screenshotDir,
        `${state.round}-failure-${safeStep}.png`,
      );
      await state.page.screenshot({
        path: failureShot,
        fullPage: true,
        animations: "disabled",
        timeout: 5000,
      });
      state.screenshots.push(path.basename(failureShot));
    } catch {
      // Best-effort diagnostic screenshot only.
    }
  }
} finally {
  const alive = state.child
    ? !state.appExited
    : state.appPid
      ? isPidAlive(state.appPid)
      : false;
  if (!state.closedNormally && state.appPid && alive) {
    try {
      forceKillProcessTree(state.appPid);
    } catch {
      // Best-effort cleanup after failure.
    }
  }
  await closeBrowserQuietly();
  await writeReport(!failure, failure);
}

if (failure) {
  process.exitCode = 1;
}
