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
// stdio MCP server. The owner's API key is read from the /apikey page the way a
// trader reads it (Show API key), never from the database. Secrets are
// redacted from everything written, and no screenshot shows the revealed key.
//
// Intended behaviour with no broker logged in (what this script expects):
// - /broker, /apikey, /profile, /devices and the public /download render at
//   their own path; every other signed-in page sends the owner to /broker.
// - A valid API key is refused by broker-backed /api/v1 endpoints with 403 and
//   the "no broker is connected" sentence; an unknown key is called invalid.
// - /api/v1/brokerstatus answers logged_in false.
// - No page reachable shows "OpenAlgo" in its visible text.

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

const NO_BROKER = /^Your API key is valid, but no broker is connected\./
const INVALID_KEY = /^Invalid API key\. Copy the key again from the API Key page in HyperTrade/
function noBroker(r) {
  return r.status === 403 && r.json?.status === 'error' && NO_BROKER.test(r.json?.message || '')
}
// Pages a signed-in owner may open before the first broker login, plus the
// public /download. Every other page is expected to send the owner to /broker.
const PRE_BROKER_PAGES = new Set(['/broker', '/apikey', '/profile', '/devices', '/download'])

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
      afterLogin === '/broker',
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
      '1e. Dashboard before broker login',
      'No broker session: /dashboard redirects to broker login (/broker) as designed; "HyperTrade" visible, "OpenAlgo" absent',
      `requested /dashboard, landed on ${landed}${landed === '/broker' ? ' (redirects to broker login as designed)' : ''}; HyperTrade visible: ${b.hasHyper}; OpenAlgo text: ${b.openalgoHits.length ? JSON.stringify(b.openalgoHits) : 'none'}; console errors: ${consoleErrors.length}`,
      landed === '/broker' && b.hasHyper && b.openalgoHits.length === 0,
      ev,
    )
  }

  // ---- 2. API key, from the /apikey page as a trader reads it ----
  let apiKey = ''
  {
    consoleErrors = []
    await page.goto(`${BASE}/apikey`)
    await settle(page)
    const landed = new URL(page.url()).pathname
    // Screenshot while the key is still masked.
    const ev = [await shot(page, '05-apikey-page')]
    const b = brandCheck(await visibleText(page))
    let shown = ''
    let note = ''
    try {
      await page.getByRole('button', { name: 'Show API key' }).click({ timeout: 10000 })
      await page.waitForTimeout(300)
      shown = ((await page.locator('code').first().innerText()) || '').trim()
    } catch (e) {
      note = `could not reveal the key: ${String(e).slice(0, 160)}`
    }
    const revealed = shown && !shown.includes('\u2022') && /^[A-Za-z0-9_-]{16,}$/.test(shown)
    if (revealed) {
      apiKey = shown
      secrets.add(apiKey)
    }
    record(
      '2. Get the API key from the /apikey page (no broker login)',
      'Signed-in owner opens /apikey before any broker login, clicks Show API key and reads the full key; "OpenAlgo" absent',
      `landed on ${landed}; key revealed in the UI: ${revealed ? `yes (${apiKey.slice(0, 4)}...[redacted])` : `no${note ? `, ${note}` : `, shown text ${JSON.stringify(shown.slice(0, 20))}`}`}; HyperTrade visible: ${b.hasHyper}; OpenAlgo text: ${b.openalgoHits.length ? JSON.stringify(b.openalgoHits) : 'none'}; console errors: ${consoleErrors.length}`,
      landed === '/apikey' && Boolean(revealed) && b.hasHyper && b.openalgoHits.length === 0,
      ev,
    )
  }
  if (!apiKey) {
    record('3-5. REST and MCP', 'API key available', 'No API key from the UI; REST and MCP steps skipped', false)
    await finish(browser)
    return
  }

  // ---- 3. REST with no broker session ----
  let restMode = null
  const noBrokerExpect = '403 with "Your API key is valid, but no broker is connected..." (no "openalgo", not "Invalid API key")'
  const restShow = (r) => `HTTP ${r.status} ${r.text}`
  {
    const r = await api('ping', { apikey: apiKey })
    record('3a. POST /api/v1/ping (valid key, no broker)', noBrokerExpect, restShow(r), noBroker(r) && !/openalgo/i.test(r.text))
  }
  {
    const r = await api('ping', { apikey: 'e2e-not-a-real-key-0000000000000000' })
    record(
      '3b. POST /api/v1/ping (unknown key)',
      '403 with "Invalid API key. Copy the key again from the API Key page in HyperTrade..."',
      restShow(r),
      r.status === 403 && INVALID_KEY.test(r.json?.message || '') && !/openalgo/i.test(r.text),
    )
  }
  {
    const r = await api('brokerstatus', { apikey: apiKey })
    restMode = r.json?.data?.mode
    record('3c. POST /api/v1/brokerstatus', '200, data.logged_in false, data.broker null (no broker session)', restShow(r), r.status === 200 && r.json?.data?.logged_in === false && r.json?.data?.broker == null)
  }
  {
    const t = await api('analyzer/toggle', { apikey: apiKey, mode: true })
    const s = await api('analyzer', { apikey: apiKey })
    const toggled = t.status === 200 && s.json?.data?.mode === 'analyze'
    record(
      '3d. Sandbox on: POST /api/v1/analyzer/toggle {mode:true}, then /api/v1/analyzer',
      `Sandbox switched on, or ${noBrokerExpect} on both`,
      `toggle: ${restShow(t)}; status: ${restShow(s)}`,
      toggled || (noBroker(t) && noBroker(s)),
    )
    const b = await api('brokerstatus', { apikey: apiKey })
    const want = toggled ? 'analyze' : restMode
    restMode = b.json?.data?.mode
    record('3e. brokerstatus mode after the toggle', `data.mode "${want}" (${toggled ? 'toggle accepted' : 'toggle refused, mode unchanged'}), logged_in false`, restShow(b), b.json?.data?.mode === want && b.json?.data?.logged_in === false)
  }

  // ---- 4. placeorder with no broker ----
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
    record(
      '4. POST /api/v1/placeorder (no broker session)',
      `Order accepted into Sandbox, or ${noBrokerExpect}; never a 5xx`,
      restShow(r),
      (r.status === 200 && r.json?.status === 'success') || (noBroker(r) && !/openalgo/i.test(r.text)),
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
      record('5b. MCP broker_login_status', `logged_in false, mode equal to what REST reported in 3e (${restMode}), no token or key`, `${st ? st.text.replace(/\s+/g, ' ') : 'not called'}`, stj?.data?.logged_in === false && stj?.data?.mode === restMode && !/token|secret/i.test(JSON.stringify(stj?.data || {})))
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
  const pages = ['/dashboard', '/broker', '/apikey', '/profile', '/devices', '/tools', '/python', '/flow', '/strategy', '/analyzer', '/trading', '/download']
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
    const text = await visibleText(page)
    const b = brandCheck(text)
    const errs = [...new Set(consoleErrors)]
    const own = PRE_BROKER_PAGES.has(p)
    const problems = []
    if (navError) problems.push(`navigation error: ${navError}`)
    if (own && landed !== p) problems.push(`redirected to ${landed}, expected to render at ${p}`)
    if (!own && landed !== '/broker') problems.push(`landed on ${landed}, expected the broker login redirect to /broker`)
    if (!b.hasHyper) problems.push('HyperTrade not visible')
    if (b.openalgoHits.length) problems.push(`OpenAlgo text: ${JSON.stringify(b.openalgoHits)}`)
    if (errs.length) problems.push(`console errors (${errs.length}): ${JSON.stringify(errs.slice(0, 3))}`)
    const ok = own ? `rendered at ${landed}, clean` : `redirects to broker login as designed (landed on ${landed}), clean`
    const expected = own
      ? 'renders at its own path before any broker login; HyperTrade visible; no OpenAlgo text; no console errors'
      : 'no broker session: redirects to broker login (/broker) as designed; HyperTrade visible; no OpenAlgo text; no console errors'
    record(`6. Page ${p}`, expected, problems.length ? problems.join('; ') : ok, problems.length === 0, ev)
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
  // Keep the hand-written notes section of the previous file, if any.
  const outFile = path.join(OUT_DIR, 'e2e-results.md')
  const NOTES = '## Notes on this run (written by hand'
  const prev = fs.existsSync(outFile) ? fs.readFileSync(outFile, 'utf8') : ''
  if (prev.includes(NOTES)) lines.push(prev.slice(prev.indexOf(NOTES)).trimEnd(), '')
  fs.writeFileSync(outFile, redact(lines.join('\n')))
  console.log(`\n${pass}/${results.length} passed; wrote ${path.join(OUT_DIR, 'e2e-results.md')}`)
}

main().catch((e) => {
  console.error(e)
  process.exit(1)
})
