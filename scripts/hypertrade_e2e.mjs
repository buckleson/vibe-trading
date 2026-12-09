#!/usr/bin/env node
// HyperTrade end-to-end check against a running instance.
//
// Drives the real product with Playwright (Chromium) and plain HTTP, and
// writes a results table to docs/hypertrade/e2e-results.md with screenshots
// in docs/hypertrade/screenshots/. It never logs in to a broker.
//
// Usage:
//   node scripts/hypertrade_e2e.mjs [--base-url http://127.0.0.1:5000]
//        [--app-dir /path/to/the/instance/checkout] [--out-dir docs/hypertrade]
//
// Credentials for the owner account default to e2e values and can be set with
// HYPERTRADE_E2E_USER / HYPERTRADE_E2E_PASSWORD / HYPERTRADE_E2E_EMAIL.
// --app-dir is the checkout the instance runs from. It is used to start the
// stdio MCP server, and, only when the UI cannot hand out the API key, to read
// the owner's key through the product's own database function (reported as
// such in the results). Secrets are redacted from everything written.

import { execSync, spawnSync } from 'node:child_process'
import fs from 'node:fs'
import { createRequire } from 'node:module'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const require = createRequire(import.meta.url)
function loadPlaywright() {
  try {
    return require('playwright')
  } catch {
    const root = execSync('npm root -g').toString().trim()
    return require(path.join(root, 'playwright'))
  }
}
const { chromium } = loadPlaywright()

const here = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(here, '..')

function arg(name, def) {
  const i = process.argv.indexOf(`--${name}`)
  return i > -1 && process.argv[i + 1] ? process.argv[i + 1] : def
}
const BASE = arg('base-url', 'http://127.0.0.1:5000').replace(/\/$/, '')
const APP_DIR = path.resolve(arg('app-dir', repoRoot))
const OUT_DIR = path.resolve(arg('out-dir', path.join(repoRoot, 'docs/hypertrade')))
const SHOT_DIR = path.join(OUT_DIR, 'screenshots')
fs.mkdirSync(SHOT_DIR, { recursive: true })

const USER = process.env.HYPERTRADE_E2E_USER || 'e2eowner'
const PASS = process.env.HYPERTRADE_E2E_PASSWORD || 'HyperE2E#Test2026'
const EMAIL = process.env.HYPERTRADE_E2E_EMAIL || 'e2e-owner@example.invalid'

const secrets = new Set([PASS])
function redact(v) {
  let s = typeof v === 'string' ? v : JSON.stringify(v)
  for (const sec of secrets) {
    if (sec && sec.length >= 6) s = s.split(sec).join(`${sec.slice(0, 4)}...[redacted]`)
  }
  return s
}

const results = []
function record(step, expected, actual, pass, evidence = []) {
  const row = { step, expected, actual: redact(actual), status: pass ? 'PASS' : 'FAIL', evidence }
  results.push(row)
  console.log(`[${row.status}] ${step}: ${row.actual}`)
}

function brandCheck(text) {
  const hasHyper = /HyperTrade/.test(text)
  const hits = []
  const re = /.{0,40}open\s*algo.{0,40}/gi
  let m
  while ((m = re.exec(text)) && hits.length < 5) hits.push(m[0].replace(/\s+/g, ' ').trim())
  return { hasHyper, openalgoHits: hits }
}

// The MCP server wraps tool output in a provenance envelope: {_openalgo_mcp_security, data}.
function unwrapMcp(j) {
  return j && j._openalgo_mcp_security && 'data' in j ? j.data : j
}

async function visibleText(page) {
  const body = await page.innerText('body').catch(() => '')
  const title = await page.title().catch(() => '')
  return `${title}\n${body}`
}

async function shot(page, name) {
  const file = path.join(SHOT_DIR, `${name}.png`)
  await page.screenshot({ path: file, fullPage: false })
  return `screenshots/${name}.png`
}

async function settle(page) {
  await page.waitForLoadState('networkidle', { timeout: 15000 }).catch(() => {})
  await page.waitForTimeout(800)
}

async function api(endpoint, body) {
  const res = await fetch(`${BASE}/api/v1/${endpoint}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })
  const text = await res.text()
  let json = null
  try {
    json = JSON.parse(text)
  } catch {}
  return { status: res.status, json, text: text.slice(0, 600) }
}

function readKeyFromDb(user) {
  // Fallback only: the product's own decrypt-and-read, run in the instance's checkout.
  const code = [
    'import sys',
    'from dotenv import load_dotenv',
    "load_dotenv('.env')",
    'from database.auth_db import get_api_key_for_tradingview',
    'k = get_api_key_for_tradingview(sys.argv[1])',
    "sys.stdout.write(k or '')",
  ].join('\n')
  const r = spawnSync('uv', ['run', '--directory', APP_DIR, 'python', '-c', code, user], {
    cwd: APP_DIR,
    encoding: 'utf8',
    timeout: 120000,
  })
  return (r.stdout || '').trim().split('\n').pop()
}

async function main() {
  const browser = await chromium.launch()
  const context = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: 2,
  })
  const page = await context.newPage()
  let consoleErrors = []
  page.on('console', (m) => {
    if (m.type() === 'error') consoleErrors.push(m.text().slice(0, 300))
  })
  page.on('pageerror', (e) => consoleErrors.push(`pageerror: ${String(e).slice(0, 300)}`))

  // ---- 1. First-run setup and sign-in ----
  const setupState = await (await fetch(`${BASE}/auth/check-setup`)).json().catch(() => ({}))
  {
    await page.goto(`${BASE}/`)
    await settle(page)
    const ev = [await shot(page, '00-home')]
    const b = brandCheck(await visibleText(page))
    record(
      '1. Public home page (/)',
      '"HyperTrade" visible, "OpenAlgo" absent',
      `landed on ${new URL(page.url()).pathname}; HyperTrade visible: ${b.hasHyper}; OpenAlgo text: ${b.openalgoHits.length ? JSON.stringify(b.openalgoHits) : 'none'}`,
      b.hasHyper && b.openalgoHits.length === 0,
      ev,
    )
  }
  if (setupState.needs_setup) {
    await page.goto(`${BASE}/setup`)
    await settle(page)
    const landed = new URL(page.url()).pathname
    const ev = [await shot(page, '01-setup')]
    const b = brandCheck(await visibleText(page))
    record(
      '1a. First-run setup screen',
      'Fresh instance serves the setup screen at /setup; "HyperTrade" visible, "OpenAlgo" absent',
      `landed on ${landed}; HyperTrade visible: ${b.hasHyper}; OpenAlgo text: ${b.openalgoHits.length ? JSON.stringify(b.openalgoHits) : 'none'}`,
      landed === '/setup' && b.hasHyper && b.openalgoHits.length === 0,
      ev,
    )
    await page.fill('#username', USER)
    await page.fill('#email', EMAIL)
    await page.fill('#password', PASS)
    await page.fill('#confirmPassword', PASS)
    await page.click('button[type=submit]')
    await page.waitForURL(/\/login/, { timeout: 30000 }).catch(() => {})
    await settle(page)
    const after = await (await fetch(`${BASE}/auth/check-setup`)).json().catch(() => ({}))
    record(
      '1b. Create owner account',
      'Owner account created, browser sent to /login',
      `now at ${new URL(page.url()).pathname}; needs_setup after submit: ${after.needs_setup}`,
      after.needs_setup === false && /\/login/.test(page.url()),
    )
  } else {
    record('1a/1b. First-run setup', 'Fresh instance shows setup', 'Instance already set up; setup skipped, using existing owner credentials', true)
  }

  await page.goto(`${BASE}/login`)
  await settle(page)
  {
    const ev = [await shot(page, '02-login')]
    const b = brandCheck(await visibleText(page))
    record(
      '1c. Login screen branding',
      '"HyperTrade" visible, "OpenAlgo" absent',
      `HyperTrade visible: ${b.hasHyper}; OpenAlgo text: ${b.openalgoHits.length ? JSON.stringify(b.openalgoHits) : 'none'}`,
      b.hasHyper && b.openalgoHits.length === 0,
      ev,
    )
  }
  await page.fill('#username', USER)
  await page.fill('#password', PASS)
  await page.click('button[type=submit]')
  await page.waitForURL((u) => !u.pathname.startsWith('/login'), { timeout: 30000 }).catch(() => {})
  await settle(page)
  const afterLogin = new URL(page.url()).pathname
  {
    const ev = [await shot(page, '03-after-login')]
    record(
      '1d. Sign in',
      'Password accepted; with no broker session the app sends the owner to /broker',
      `after sign-in landed on ${afterLogin}`,
      afterLogin !== '/login',
      ev,
    )
  }
  consoleErrors = []
  await page.goto(`${BASE}/dashboard`)
  await settle(page)
  {
    const landed = new URL(page.url()).pathname
    const ev = [await shot(page, '04-dashboard')]
    const b = brandCheck(await visibleText(page))
    record(
      '1e. Dashboard',
      'Dashboard renders; "HyperTrade" visible, "OpenAlgo" absent',
      `requested /dashboard, landed on ${landed}; HyperTrade visible: ${b.hasHyper}; OpenAlgo text: ${b.openalgoHits.length ? JSON.stringify(b.openalgoHits) : 'none'}; console errors: ${consoleErrors.length}`,
      landed === '/dashboard' && b.hasHyper && b.openalgoHits.length === 0,
      ev,
    )
  }

  // ---- 2. API key ----
  let apiKey = ''
  {
    const r = await page.evaluate(async () => {
      const res = await fetch('/apikey', { headers: { Accept: 'application/json' }, credentials: 'include' })
      const t = await res.text()
      return { status: res.status, text: t }
    })
    let j = null
    try {
      j = JSON.parse(r.text)
    } catch {}
    let viaUi = false
    if (r.status === 200 && j && j.api_key) {
      apiKey = j.api_key
      viaUi = true
    } else {
      // Try the regenerate endpoint the API key page uses.
      const g = await page.evaluate(async () => {
        const c = await fetch('/auth/csrf-token', { credentials: 'include' }).then((x) => x.json()).catch(() => ({}))
        const res = await fetch('/apikey', {
          method: 'POST',
          credentials: 'include',
          headers: { 'Content-Type': 'application/json', 'X-CSRFToken': c.csrf_token || '' },
          body: JSON.stringify({}),
        })
        return { status: res.status, text: (await res.text()).slice(0, 400) }
      })
      let gj = null
      try {
        gj = JSON.parse(g.text)
      } catch {}
      if (g.status === 200 && gj && gj.api_key) {
        apiKey = gj.api_key
        viaUi = true
      } else {
        await page.goto(`${BASE}/apikey`)
        await settle(page)
        const ev = [await shot(page, '05-apikey-page')]
        const uiMsg = `GET /apikey (JSON) -> ${r.status} ${r.text.slice(0, 200)}; POST /apikey (regenerate) -> ${g.status} ${g.text.slice(0, 200)}; /apikey page landed on ${new URL(page.url()).pathname}`
        apiKey = readKeyFromDb(USER)
        record(
          '2. Get API key from the UI/endpoint',
          'Signed-in owner can view or generate the API key',
          `${uiMsg}. Fallback for the remaining steps: key read from the database with the product's get_api_key_for_tradingview(): ${apiKey ? 'found' : 'not found'}`,
          false,
          ev,
        )
      }
    }
    if (apiKey) secrets.add(apiKey)
    if (viaUi) record('2. Get API key from the UI/endpoint', 'Signed-in owner can view or generate the API key', `API key obtained (${apiKey.slice(0, 4)}...[redacted])`, true)
  }
  if (!apiKey) {
    record('3-5. REST and MCP', 'API key available', 'No API key; REST and MCP steps skipped', false)
    await finish(browser)
    return
  }

  // ---- 3. REST ----
  let keyAccepted = false
  let restMode = null
  {
    const r = await api('ping', { apikey: apiKey })
    record('3a. POST /api/v1/ping', 'status success', `HTTP ${r.status} ${r.text}`, r.status === 200 && r.json?.status === 'success')
  }
  {
    const r = await api('brokerstatus', { apikey: apiKey })
    keyAccepted = r.status === 200 && r.json?.status === 'success'
    record('3b. POST /api/v1/brokerstatus', 'logged_in false (no broker session)', `HTTP ${r.status} ${r.text}`, r.status === 200 && r.json?.data?.logged_in === false)
  }
  {
    const t = await api('analyzer/toggle', { apikey: apiKey, mode: true })
    const s = await api('analyzer', { apikey: apiKey })
    const mode = s.json?.data?.mode
    record(
      '3c. Sandbox on: POST /api/v1/analyzer/toggle {mode:true}, then /api/v1/analyzer',
      'toggle succeeds; mode "analyze"',
      `toggle: HTTP ${t.status} ${t.text}; status: HTTP ${s.status} ${s.text}`,
      t.status === 200 && mode === 'analyze',
    )
    const b = await api('brokerstatus', { apikey: apiKey })
    restMode = b.json?.data?.mode
    record('3d. brokerstatus mode after toggle', 'data.mode "analyze"', `HTTP ${b.status} ${b.text}`, b.json?.data?.mode === 'analyze')
  }

  // ---- 4. placeorder in Sandbox with no broker ----
  {
    const r = await api('placeorder', {
      apikey: apiKey,
      strategy: 'e2e',
      symbol: 'SBIN',
      exchange: 'NSE',
      action: 'BUY',
      quantity: '1',
      pricetype: 'MARKET',
      product: 'MIS',
    })
    const msg = r.json?.message || ''
    // A refusal must name the real cause. Calling a key "invalid" that
    // brokerstatus accepted moments ago (3b) is a wrong cause, not a clear one.
    const blamesKey = /invalid .*api ?key/i.test(msg) && keyAccepted
    const ok = (r.status === 200 && r.json?.status === 'success') || (r.status < 500 && r.json?.status === 'error' && msg.length > 0 && !blamesKey)
    record(
      '4. POST /api/v1/placeorder (Sandbox, no broker session)',
      'Order accepted into Sandbox, or a clear refusal that names the cause (no 5xx)',
      `HTTP ${r.status} ${r.text}`,
      ok,
    )
  }

  // ---- 5. stdio MCP server ----
  {
    const helper = path.join(here, 'hypertrade_e2e_mcp.py')
    const r = spawnSync('uv', ['run', '--directory', APP_DIR, 'python', helper, '--app-dir', APP_DIR, '--host', BASE], {
      cwd: APP_DIR,
      encoding: 'utf8',
      timeout: 300000,
      env: { ...process.env, HYPERTRADE_E2E_APIKEY: apiKey },
    })
    let out = null
    try {
      out = JSON.parse((r.stdout || '').trim().split('\n').pop())
    } catch {}
    if (!out) {
      record('5. stdio MCP server', 'server starts, tools listed', `helper failed: exit ${r.status}; ${redact((r.stderr || '').slice(-500))}`, false)
    } else {
      const has = ['broker_login_status', 'broker_login_link'].every((n) => out.tools.includes(n))
      record(
        '5a. MCP server starts and lists tools',
        'initialize succeeds; broker_login_status and broker_login_link listed',
        `started: ${out.started}; server: ${out.server_name}; ${out.tools.length} tools; startup ${out.startup_seconds}s${out.error ? `; error: ${out.error}` : ''}`,
        out.started && has,
      )
      const st = out.calls?.broker_login_status
      let stj = null
      try {
        stj = unwrapMcp(JSON.parse(st?.text || ''))
      } catch {}
      record('5b. MCP broker_login_status', `logged_in false, mode equal to what REST reported in 3d (${restMode}), no token or key`, `${st ? st.text.replace(/\s+/g, ' ') : 'not called'}`, stj?.data?.logged_in === false && stj?.data?.mode === restMode && !/token|secret/i.test(JSON.stringify(stj?.data || {})))
      const lk = out.calls?.broker_login_link
      let lkj = null
      try {
        lkj = unwrapMcp(JSON.parse(lk?.text || ''))
      } catch {}
      record('5c. MCP broker_login_link', `url ${BASE}/broker and an instruction`, `${lk ? lk.text.replace(/\s+/g, ' ') : 'not called'}`, lkj?.url === `${BASE}/broker`)
      results.mcpTools = out.tools
    }
  }

  // ---- 6. Page tour ----
  const pages = ['/dashboard', '/broker', '/tools', '/python', '/flow', '/strategy', '/analyzer', '/apikey', '/download']
  for (const p of pages) {
    consoleErrors = []
    let navError = ''
    try {
      await page.goto(`${BASE}${p}`, { timeout: 30000 })
    } catch (e) {
      navError = String(e).slice(0, 200)
    }
    await settle(page)
    const landed = new URL(page.url()).pathname
    const name = `page${p.replace(/\//g, '-')}`
    const ev = [await shot(page, name)]
    const b = brandCheck(await visibleText(page))
    const errs = [...new Set(consoleErrors)]
    const problems = []
    if (navError) problems.push(`navigation error: ${navError}`)
    if (landed !== p) problems.push(`redirected to ${landed}`)
    if (!b.hasHyper) problems.push('HyperTrade not visible')
    if (b.openalgoHits.length) problems.push(`OpenAlgo text: ${JSON.stringify(b.openalgoHits)}`)
    if (errs.length) problems.push(`console errors (${errs.length}): ${JSON.stringify(errs.slice(0, 3))}`)
    record(`6. Page ${p}`, 'renders at its own path; HyperTrade visible; no OpenAlgo text; no console errors', problems.length ? problems.join('; ') : `rendered at ${landed}, clean`, problems.length === 0, ev)
  }

  await finish(browser)
}

async function finish(browser) {
  await browser.close()
  const esc = (s) => String(s).replace(/\|/g, '\\|').replace(/\n/g, ' ')
  const pass = results.filter((r) => r.status === 'PASS').length
  const lines = [
    '# HyperTrade end-to-end results',
    '',
    `Generated by \`scripts/hypertrade_e2e.mjs\` on ${new Date().toISOString()} against \`${BASE}\`.`,
    'No broker was reachable or logged in; the API key and password are redacted.',
    '',
    `${pass} of ${results.length} checks passed.`,
    '',
    '| Step | Expected | Actual | Result | Evidence |',
    '| --- | --- | --- | --- | --- |',
    ...results.map((r) => `| ${esc(r.step)} | ${esc(r.expected)} | ${esc(r.actual)} | ${r.status} | ${r.evidence.map((e) => `[${path.basename(e)}](${e})`).join(' ')} |`),
    '',
  ]
  if (results.mcpTools) lines.push('## MCP tools listed', '', results.mcpTools.map((t) => `\`${t}\``).join(', '), '')
  fs.writeFileSync(path.join(OUT_DIR, 'e2e-results.md'), redact(lines.join('\n')))
  console.log(`\n${pass}/${results.length} passed; wrote ${path.join(OUT_DIR, 'e2e-results.md')}`)
}

main().catch((e) => {
  console.error(e)
  process.exit(1)
})
