import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const LINE_LIMIT = 18250;

// Per-category caps from SPEC 7.3 (supervision ruling 21): categories are
// not interchangeable; exceeding any single cap fails the check.
const CATEGORY_LIMITS = [
  ['界面 HTML/CSS/JS', 9000, (p) => p.startsWith('gui/web/')],
  ['两份词典', 650, (p) => p.startsWith('gui/locales/')],
  [
    'Rust 入口及原生交互与设置',
    2200,
    (p) => [
      'gui/src-tauri/src/main.rs',
      'gui/src-tauri/src/native.rs',
      'gui/src-tauri/src/settings.rs',
    ].includes(p),
  ],
  [
    '计划和调度',
    4500,
    (p) => ['gui/src-tauri/src/plan.rs', 'gui/src-tauri/src/queue.rs'].includes(p),
  ],
  ['引擎与进度取消', 1300, (p) => p === 'gui/src-tauri/src/media.rs'],
  ['其他', 600, () => true],
];

function categoryOf(relPath) {
  for (const [name, limit, matches] of CATEGORY_LIMITS) {
    if (matches(relPath)) {
      return { name, limit };
    }
  }
  return { name: '其他', limit: 600 };
}

const SOURCE_EXTENSIONS = new Set([
  '.rs',
  '.html',
  '.css',
  '.js',
  '.mjs',
  '.ts',
  '.tsx',
  '.jsx',
  '.svg',
]);

const SOURCE_EXTENSION_LIST = [...SOURCE_EXTENSIONS];

const EXCLUDED_PREFIXES = [
  'gui/tests/',
  'gui/src-tauri/tests/',
  'gui/ci/',
  'gui/target/',
  'gui/src-tauri/target/',
  'gui/src-tauri/gen/',
  'gui/dist/',
  'gui/build/',
  'gui/coverage/',
  'gui/.cache/',
];

const RELATIVE_SPECIFIER_RE = /(['"`])((?:\.\.?\/)[^'"`\r\n]+)\1/g;

function runGit(args) {
  return execFileSync('git', args, {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  });
}

function trimTrailingNewline(value) {
  return value.replace(/\r?\n$/, '');
}

function findRepoRoot(scriptGuiDir) {
  const starts = [process.cwd(), scriptGuiDir];
  for (const start of starts) {
    try {
      const root = trimTrailingNewline(
        runGit(['-C', start, 'rev-parse', '--show-toplevel']),
      );
      if (fs.existsSync(path.join(root, 'gui'))) {
        return root;
      }
    } catch {
      // Try the next starting directory.
    }
  }
  throw new Error('Unable to locate the git repository root containing gui/.');
}

function isSourceFile(relPath) {
  if (!relPath.startsWith('gui/')) {
    return false;
  }
  const extension = path.posix.extname(relPath).toLowerCase();
  if (extension === '.json') {
    return path.posix.dirname(relPath) === 'gui/locales';
  }
  return SOURCE_EXTENSIONS.has(extension);
}

function isExcluded(relPath) {
  if (EXCLUDED_PREFIXES.some((prefix) => relPath.startsWith(prefix))) {
    return true;
  }
  const segments = relPath.split('/');
  return segments.includes('node_modules') || segments.includes('vendor');
}

function shouldScanForImports(relPath) {
  return path.posix.extname(relPath).toLowerCase() !== '.json';
}

function countPhysicalLines(buffer) {
  if (buffer.length === 0) {
    return 0;
  }
  let lineCount = 0;
  for (let index = 0; index < buffer.length; index += 1) {
    if (buffer[index] === 0x0a) {
      lineCount += 1;
    }
  }
  if (buffer[buffer.length - 1] !== 0x0a) {
    lineCount += 1;
  }
  return lineCount;
}

function main() {
  const scriptDir = path.dirname(fileURLToPath(import.meta.url));
  const scriptGuiDir = path.resolve(scriptDir, '..');
  const repoRoot = findRepoRoot(scriptGuiDir);

  const trackedOutput = runGit(['-C', repoRoot, 'ls-files', '-z', '--', 'gui']);
  const trackedPaths = trackedOutput
    .split('\0')
    .filter((value) => value.length > 0)
    .map((value) => value.replace(/\\/g, '/'));

  const allSourcePaths = [...new Set(trackedPaths.filter(isSourceFile))].sort();
  const trackedSourceSet = new Set(allSourcePaths);
  const countedPaths = new Set(
    allSourcePaths.filter((relPath) => !isExcluded(relPath)),
  );

  function readText(relPath) {
    return fs.readFileSync(path.join(repoRoot, relPath), 'utf8');
  }

  function resolveRelativeSource(fromPath, rawSpecifier) {
    if (rawSpecifier.includes('${')) {
      return null;
    }

    const queryIndex = rawSpecifier.search(/[?#]/);
    const specifier = queryIndex === -1
      ? rawSpecifier
      : rawSpecifier.slice(0, queryIndex);

    if (!specifier.startsWith('./') && !specifier.startsWith('../')) {
      return null;
    }

    let base = path.posix.normalize(
      path.posix.join(path.posix.dirname(fromPath), specifier),
    );
    if (base.length > 1) {
      base = base.replace(/\/+$/, '');
    }
    if (
      base === '..'
      || base.startsWith('../')
      || path.posix.isAbsolute(base)
    ) {
      return null;
    }

    const candidates = [];
    if (path.posix.extname(base) !== '') {
      candidates.push(base);
    } else {
      for (const extension of SOURCE_EXTENSION_LIST) {
        candidates.push(`${base}${extension}`);
      }
      candidates.push(`${base}.json`);
      for (const extension of SOURCE_EXTENSION_LIST) {
        candidates.push(path.posix.join(base, `index${extension}`));
      }
    }

    for (const candidate of candidates) {
      if (trackedSourceSet.has(candidate)) {
        return candidate;
      }
    }
    return null;
  }

  const importQueue = [...countedPaths].filter(shouldScanForImports);
  const scannedPaths = new Set();

  while (importQueue.length > 0) {
    const fromPath = importQueue.pop();
    if (scannedPaths.has(fromPath)) {
      continue;
    }
    scannedPaths.add(fromPath);

    if (!shouldScanForImports(fromPath)) {
      continue;
    }

    const text = readText(fromPath);
    RELATIVE_SPECIFIER_RE.lastIndex = 0;
    let match = RELATIVE_SPECIFIER_RE.exec(text);
    while (match !== null) {
      const target = resolveRelativeSource(fromPath, match[2]);
      if (target !== null && !countedPaths.has(target)) {
        countedPaths.add(target);
        if (shouldScanForImports(target)) {
          importQueue.push(target);
        }
      }
      match = RELATIVE_SPECIFIER_RE.exec(text);
    }
  }

  if (countedPaths.size === 0) {
    throw new Error('No tracked source files found under gui/.');
  }

  let totalLines = 0;
  const categoryTotals = new Map();
  for (const relPath of [...countedPaths].sort()) {
    const buffer = fs.readFileSync(path.join(repoRoot, relPath));
    const lineCount = countPhysicalLines(buffer);
    totalLines += lineCount;
    console.log(`${relPath}\t${lineCount}`);
    const { name } = categoryOf(relPath);
    categoryTotals.set(name, (categoryTotals.get(name) ?? 0) + lineCount);
  }

  console.log(`TOTAL\t${totalLines} / ${LINE_LIMIT}`);

  let ok = true;
  if (totalLines > LINE_LIMIT) {
    console.error(
      `FAIL: ${totalLines} tracked source lines exceed the ${LINE_LIMIT}-line limit by ${totalLines - LINE_LIMIT}.`,
    );
    ok = false;
  }

  for (const [name, limit] of CATEGORY_LIMITS) {
    const subtotal = categoryTotals.get(name) ?? 0;
    console.log(`CATEGORY\t${name}\t${subtotal} / ${limit}`);
    if (subtotal > limit) {
      console.error(
        `FAIL: category ${name} has ${subtotal} lines, exceeding its ${limit}-line cap by ${subtotal - limit}.`,
      );
      ok = false;
    }
  }

  if (!ok) {
    return false;
  }

  console.log(`OK: ${totalLines} tracked source lines within the ${LINE_LIMIT}-line limit and all category caps.`);
  return true;
}

try {
  if (!main()) {
    process.exitCode = 1;
  }
} catch (error) {
  const message = error instanceof Error ? error.message : String(error);
  console.error(`format-forge line check failed: ${message}`);
  process.exitCode = 1;
}
