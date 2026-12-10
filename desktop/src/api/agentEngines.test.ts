/**
 * Desktop: reading the Engines listing. The wire shape is the web's
 * (`frontend/src/api/agentEngines.ts`); these pin the normalisation the web
 * applies, so a value the server did not send never reads as a gate opened.
 */

import { beforeEach, describe, expect, it, vi } from 'vitest'

const get = vi.fn()
const post = vi.fn()
vi.mock('./client', () => ({
  webClient: {
    get: (...a: unknown[]) => get(...a),
    post: (...a: unknown[]) => post(...a),
  },
}))

const { getEngines, refreshEngines } = await import('./agentEngines')

beforeEach(() => vi.clearAllMocks())

function row(extra: Record<string, unknown> = {}) {
  return {
    kind: 'claude_code',
    title: 'Claude Code',
    available: true,
    unavailable_reason: null,
    installed: true,
    path: '/home/trader/.local/bin/claude',
    candidates: ['/home/trader/.local/bin/claude'],
    cli_path: null,
    version: '2.1.300',
    needs_update: false,
    signed_in: true,
    account: 'trader@example.com',
    sign_in_method: 'subscription',
    confinement: 'untested',
    changed_since_test: false,
    confinement_reason: null,
    loads_personal_instructions: false,
    reason: null,
    install_command: 'npm install -g @anthropic-ai/claude-code',
    sign_in_kind: 'terminal',
    sign_in_command: '/home/trader/.local/bin/claude auth login',
    can_sign_out: false,
    link_hosts: [],
    docs_url: 'https://claude.com/claude-code',
    models: null,
    models_note: null,
    checked_at: 1_765_000_000,
    enabled: false,
    ...extra,
  }
}

function listing(extra: Record<string, unknown> = {}) {
  return {
    data: {
      status: 'success',
      data: { engines: [row()], refreshing: false, run_as: null, command_shell: 'sh', ...extra },
    },
  }
}

describe('getEngines', () => {
  it('reads the listing from the web route', async () => {
    get.mockResolvedValueOnce(listing())
    const read = await getEngines()
    expect(get).toHaveBeenCalledWith('/agent/api/engines')
    expect(read.engines).toHaveLength(1)
    expect(read.engines[0].kind).toBe('claude_code')
    expect(read.engines[0].path).toBe('/home/trader/.local/bin/claude')
    expect(read.command_shell).toBe('sh')
    expect(read.run_as).toBeNull()
  })

  it('keeps powershell and falls back to sh for anything else', async () => {
    get.mockResolvedValueOnce(listing({ command_shell: 'powershell' }))
    expect((await getEngines()).command_shell).toBe('powershell')
    for (const shell of [undefined, null, 'bash', 'PowerShell', 'cmd', 1]) {
      get.mockResolvedValueOnce(listing({ command_shell: shell }))
      expect((await getEngines()).command_shell).toBe('sh')
    }
  })

  it('reads refreshing as true only when the server sent true', async () => {
    get.mockResolvedValueOnce(listing({ refreshing: true }))
    expect((await getEngines()).refreshing).toBe(true)
    for (const value of [false, undefined, null, 'true', 1, {}]) {
      get.mockResolvedValueOnce(listing({ refreshing: value }))
      expect((await getEngines()).refreshing).toBe(false)
    }
  })

  it('reads the per-engine flags as true only when strictly true', async () => {
    get.mockResolvedValueOnce(
      listing({
        engines: [
          row({
            enabled: 'yes',
            changed_since_test: 1,
            loads_personal_instructions: undefined,
            confinement_reason: '   ',
          }),
        ],
      })
    )
    const [engine] = (await getEngines()).engines
    expect(engine.enabled).toBe(false)
    expect(engine.changed_since_test).toBe(false)
    expect(engine.loads_personal_instructions).toBe(false)
    expect(engine.confinement_reason).toBeNull()
  })

  it('passes signed_in null through, never as signed out', async () => {
    get.mockResolvedValueOnce(
      listing({ engines: [row({ signed_in: null, sign_in_method: null })] })
    )
    const [engine] = (await getEngines()).engines
    expect(engine.signed_in).toBeNull()
    expect(engine.signed_in).not.toBe(false)
  })

  it('reads a missing run_as as null', async () => {
    get.mockResolvedValueOnce(listing({ run_as: undefined }))
    expect((await getEngines()).run_as).toBeNull()
  })

  it('fails when the request fails instead of answering no engines', async () => {
    get.mockRejectedValueOnce(new Error('Network Error'))
    await expect(getEngines()).rejects.toThrow()
  })
})

describe('refreshEngines', () => {
  it('posts an empty object to the refresh route', async () => {
    post.mockResolvedValueOnce({
      status: 202,
      data: { status: 'success', data: { refreshing: true } },
    })
    await refreshEngines()
    expect(post).toHaveBeenCalledWith('/agent/api/engines/refresh', {})
  })

  it('fails when the server refuses', async () => {
    post.mockRejectedValueOnce({ response: { status: 403, data: { message: 'Sign in again.' } } })
    await expect(refreshEngines()).rejects.toBeTruthy()
  })
})

describe('an answer without its listing', () => {
  it.each([
    ['no data', {}],
    ['data without engines', { data: { refreshing: false } }],
    ['engines that is not a list', { data: { engines: 'claude_code' } }],
  ])('rejects %s instead of reading no engines', async (_name, body) => {
    get.mockResolvedValue({ data: body })
    await expect(getEngines()).rejects.toThrow('could not read which engines are installed')
  })
})

describe('answerEngineRequest', () => {
  it('posts the decision to the request route', async () => {
    post.mockResolvedValue({ data: { status: 'success' } })
    const { answerEngineRequest } = await import('./agentEngines')

    await answerEngineRequest('run 1', 'rq_9', 'allow')
    await answerEngineRequest('run 1', 'rq_9', 'deny', 'too big')

    expect(post).toHaveBeenNthCalledWith(1, '/agent/api/chat/run%201/requests/rq_9', {
      decision: 'allow',
    })
    expect(post).toHaveBeenNthCalledWith(2, '/agent/api/chat/run%201/requests/rq_9', {
      decision: 'deny',
      note: 'too big',
    })
  })
})

describe('claudeCodeRow', () => {
  async function rowOf(extra: Record<string, unknown>) {
    get.mockResolvedValue(listing({ engines: [row(extra)] }))
    const { claudeCodeRow } = await import('./agentEngines')
    return claudeCodeRow(await getEngines())
  }

  it('labels a subscription and an API key', async () => {
    expect((await rowOf({ enabled: true }))?.label).toBe('Claude Code (your subscription)')
    expect((await rowOf({ enabled: true, sign_in_method: 'api_key' }))?.label).toBe(
      'Claude Code (API key)'
    )
  })

  it('is ready only when the listing enables it', async () => {
    expect(await rowOf({ enabled: true })).toMatchObject({ ready: true, reason: null })
    expect(await rowOf({ enabled: false, reason: 'Claude Code is not signed in.' })).toMatchObject({
      ready: false,
      reason: 'Claude Code is not signed in.',
    })
    expect((await rowOf({ enabled: undefined }))?.ready).toBe(false)
    expect(
      await rowOf({ enabled: true, available: false, unavailable_reason: 'No.' })
    ).toMatchObject({
      ready: false,
      reason: 'No.',
    })
  })

  it('is null with no listing or no Claude Code row', async () => {
    const { claudeCodeRow } = await import('./agentEngines')
    expect(claudeCodeRow(undefined)).toBeNull()
    expect(
      claudeCodeRow({ engines: [], refreshing: false, run_as: null, command_shell: 'sh' })
    ).toBeNull()
  })
})
