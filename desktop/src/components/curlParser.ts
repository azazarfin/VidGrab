/** Instant client-side parser for DevTools `Copy as cURL` and `Copy as fetch` snippets. */

const FORBIDDEN_HEADERS = new Set([
  'host', 'content-length', 'transfer-encoding', 'connection', 'keep-alive',
  'upgrade', 'te', 'trailer', 'cookie', 'range', 'proxy-authorization', 'proxy-connection',
]);

export interface ParsedSnippet {
  url: string;
  bearerToken: string;
  referer: string;
  origin: string;
  userAgent: string;
  customHeaders: Array<{ name: string; value: string }>;
}

function shellSplit(input: string): string[] {
  const cleaned = input.replace(/\\\r?\n/g, ' ');
  const tokens: string[] = [];
  let cur = '';
  let inSingle = false;
  let inDouble = false;
  let escaped = false;
  let hasToken = false;

  for (let i = 0; i < cleaned.length; i++) {
    const ch = cleaned[i];
    if (escaped) {
      cur += ch;
      escaped = false;
      hasToken = true;
      continue;
    }
    if (!inSingle && ch === '\\') {
      escaped = true;
      continue;
    }
    if (!inDouble && ch === "'") {
      inSingle = !inSingle;
      hasToken = true;
      continue;
    }
    if (!inSingle && ch === '"') {
      inDouble = !inDouble;
      hasToken = true;
      continue;
    }
    if (!inSingle && !inDouble && /\s/.test(ch)) {
      if (hasToken) {
        tokens.push(cur);
        cur = '';
        hasToken = false;
      }
      continue;
    }
    cur += ch;
    hasToken = true;
  }
  if (hasToken) tokens.push(cur);
  return tokens;
}

function isAllowedHeader(name: string): boolean {
  const lower = name.toLowerCase();
  if (!name || name.length > 64 || !/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(name)) return false;
  return !FORBIDDEN_HEADERS.has(lower) && !lower.startsWith('sec-fetch-') && !lower.startsWith('sec-ch-');
}

function classifyHeader(
  rawName: string,
  rawValue: string,
  out: ParsedSnippet,
) {
  const name = rawName.trim();
  const value = rawValue.trim();
  if (!name || !value || /[\u0000-\u001f\u007f]/.test(value)) return;
  const lower = name.toLowerCase();
  if (lower === 'authorization') {
    const bearer = value.match(/^bearer\s+(.+)$/i);
    if (bearer) {
      out.bearerToken = bearer[1].trim();
    } else {
      out.customHeaders.push({ name: 'Authorization', value });
    }
  } else if (lower === 'referer' || lower === 'referrer') {
    out.referer = value;
  } else if (lower === 'origin') {
    out.origin = value;
  } else if (lower === 'user-agent') {
    out.userAgent = value;
  } else if (isAllowedHeader(name)) {
    out.customHeaders.push({ name, value });
  }
}

export function parseCurlOrFetch(raw: string): ParsedSnippet | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;

  const result: ParsedSnippet = {
    url: '',
    bearerToken: '',
    referer: '',
    origin: '',
    userAgent: '',
    customHeaders: [],
  };

  // 1. `curl ...` snippet (POSIX or Windows cmd)
  if (/^curl(?:\.exe)?\s+/i.test(trimmed)) {
    const tokens = shellSplit(trimmed);
    for (let i = 1; i < tokens.length; i++) {
      const tok = tokens[i];
      if ((tok === '-H' || tok === '--header') && tokens[i + 1]) {
        const pair = tokens[i + 1];
        const colon = pair.indexOf(':');
        if (colon > 0) {
          classifyHeader(pair.slice(0, colon), pair.slice(colon + 1), result);
        }
        i += 1;
      } else if ((tok === '-e' || tok === '--referer') && tokens[i + 1]) {
        result.referer = tokens[i + 1];
        i += 1;
      } else if ((tok === '-A' || tok === '--user-agent') && tokens[i + 1]) {
        result.userAgent = tokens[i + 1];
        i += 1;
      } else if (tok === '--url' && tokens[i + 1]) {
        result.url = tokens[i + 1];
        i += 1;
      } else if (['-X', '--request', '-b', '--cookie', '-d', '--data', '--data-raw', '--data-binary'].includes(tok)) {
        i += 1;
      } else if (!result.url && /^https?:\/\//i.test(tok)) {
        result.url = tok;
      }
    }
    return result.url ? result : null;
  }

  // 2. Chrome/Firefox DevTools `fetch("https://...", { headers: { ... } })`
  const fetchMatch = trimmed.match(/^fetch\s*\(\s*["'`](https?:\/\/[^"'`]+)["'`]\s*(?:,\s*(\{[\s\S]*\}))?\s*\)/i);
  if (fetchMatch) {
    result.url = fetchMatch[1];
    const body = fetchMatch[2] || '';
    const refMatch = body.match(/["']?referrer["']?\s*:\s*["']([^"']+)["']/i);
    if (refMatch) result.referer = refMatch[1];
    const headersBlock = body.match(/["']?headers["']?\s*:\s*\{([\s\S]*?)\}/i);
    if (headersBlock) {
      const pairRe = /["']([^"']+)["']\s*:\s*["']([^"']*)["']/g;
      let m: RegExpExecArray | null;
      while ((m = pairRe.exec(headersBlock[1])) !== null) {
        classifyHeader(m[1], m[2], result);
      }
    }
    return result;
  }

  return null;
}

/** Suggest a parent-domain wildcard like `*.example.com` for CDN manifest -> segment auth scoping. */
export function suggestParentDomainPattern(rawUrl: string): string | null {
  try {
    const host = new URL(rawUrl).hostname.toLowerCase();
    const parts = host.split('.').filter(Boolean);
    if (parts.length < 2 || /^\d+\.\d+\.\d+\.\d+$/.test(host) || host === 'localhost') {
      return null;
    }
    const base = parts.slice(-2).join('.');
    return `*.${base}`;
  } catch {
    return null;
  }
}
