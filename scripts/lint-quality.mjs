#!/usr/bin/env node
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { pathToFileURL } from 'node:url';

const MAX_LINES = 1500;
const SECRET_PATTERNS = [
  { name: 'Anthropic API key', re: /\bsk-ant-(?!o[ar]t01-)[a-zA-Z0-9_-]{10,}/ },
  { name: 'Google API key', re: /\bAIza[0-9A-Za-z_-]{20,}/ },
  { name: 'GitHub token', re: /\bgh[po]_[0-9A-Za-z]{20,}/ },
  { name: 'Private key header', re: /-----BEGIN (RSA |EC |OPENSSH )?PRIVATE KEY-----/ },
];

export function scanSourceText(relPath, content) {
  const norm = relPath.replaceAll('\\', '/');
  const findings = [];
  const lines = content.split(/\r?\n/);

  const isTestFile = norm.includes('/tests/') || norm.startsWith('scripts/test/');
  if (!isTestFile && lines.length > MAX_LINES) {
    findings.push(`${norm}: exceeds ${MAX_LINES} lines (${lines.length}); split into smaller modules`);
  }

  const isRustProd = norm.startsWith('crates/') && norm.includes('/src/') && norm.endsWith('.rs');
  let inCfgTest = false;

  for (let idx = 0; idx < lines.length; idx++) {
    const line = lines[idx];
    const lineNo = idx + 1;
    const trimmed = line.trim();

    if (trimmed.startsWith('#[cfg(test)]')) {
      inCfgTest = true;
    }

    for (const s of SECRET_PATTERNS) {
      if (s.re.test(line)) {
        findings.push(`${norm}:${lineNo}: possible leaked secret (${s.name})`);
      }
    }

    if (isRustProd && !inCfgTest && !trimmed.startsWith('//')) {
      if (/\bdbg!\s*\(/.test(line)) {
        findings.push(`${norm}:${lineNo}: debug macro dbg!() is not allowed in production code`);
      }
      if (/\btodo!\s*\(/.test(line)) {
        findings.push(`${norm}:${lineNo}: todo!() is not allowed in production code`);
      }
      if (/\bunimplemented!\s*\(/.test(line)) {
        findings.push(`${norm}:${lineNo}: unimplemented!() is not allowed in production code`);
      }
      if (/\.unwrap\s*\(\s*\)/.test(line)) {
        findings.push(`${norm}:${lineNo}: .unwrap() is not allowed in production code; propagate errors cleanly`);
      }
    }
  }

  return findings;
}

function walk(dir, root, out) {
  for (const entry of readdirSync(dir)) {
    if (['target', 'node_modules', '.git', '.tear-failures'].includes(entry)) continue;
    const full = join(dir, entry);
    const st = statSync(full);
    if (st.isDirectory()) {
      walk(full, root, out);
    } else if (/\.(rs|mjs|js|ts)$/.test(entry)) {
      const rel = relative(root, full).replaceAll('\\', '/');
      if (rel.startsWith('scripts/test/') || rel.startsWith('tear/')) continue;
      if (rel === 'scripts/lint-quality.mjs') continue;
      const text = readFileSync(full, 'utf8');
      out.push(...scanSourceText(rel, text));
    }
  }
}

export function scanDirectory(rootDir) {
  const findings = [];
  walk(rootDir, rootDir, findings);
  return findings;
}

function main() {
  const root = process.argv[2] || process.cwd();
  const findings = scanDirectory(root);
  if (findings.length) {
    for (const f of findings) console.error(`[quality-lint] ${f}`);
    process.exit(1);
  }
  console.log('[quality-lint] OK');
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  main();
}
