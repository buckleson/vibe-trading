/**
 * Desktop: Claude Code turns in the chat stream. A request the engine parks
 * becomes the existing approval card while the stream keeps running, and the
 * answer goes to the request route, never to `/chat/confirm`.
 */

import { act, renderHook, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentFrame, AgentStreamRequest, EngineRequestFrame } from './stream'
import { useAgentStream } from './useAgentStream'

type Step = AgentFrame | (() => Promise<void>)

let replies: Step[] = []
const requests: Array<{ path: string; body: Record<string, unknown> }> = []
const answer = vi.fn()

vi.mock('./stream', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./stream')>()),
  streamAgentFrames: async ({ path, body, onFrame }: AgentStreamRequest) => {
    requests.push({ path, body: body as Record<string, unknown> })
    for (const step of replies) {
      if (typeof step === 'function') await step()
      else onFrame(step)
    }
  },
}))

vi.mock('@/api/agentEngines', () => ({
  answerEngineRequest: (...args: unknown[]) => answer(...args),
}))

const START: AgentFrame = {
  type: 'start',
  run_id: 'run-1',
  session_id: 'session-1',
  conversation_id: 7,
}

function request(extra: Partial<EngineRequestFrame> = {}): EngineRequestFrame {
  return {
    type: 'engine_request',
    run_id: 'run-1',
    request_id: 'rq_1',
    kind: 'order',
    tool: 'place_order',
    server: null,
    args: { symbol: 'SBIN', quantity: 1 },
    summary: '',
    missing: [],
    expires_at: 1_800_000_300,
    paper: true,
    answered_by: null,
    ...extra,
  }
}

/** Holds the stream open until `release` is called. */
function hold() {
  let release = () => {}
  const wait = () =>
    new Promise<void>((resolve) => {
      release = resolve
    })
  return { wait, release: () => release() }
}

function pendingOf(result: { current: ReturnType<typeof useAgentStream> }) {
  return result.current.messages.find((message) => message.role === 'assistant')?.pending ?? null
}

beforeEach(() => {
  replies = []
  requests.length = 0
  answer.mockReset()
  answer.mockResolvedValue(undefined)
})

describe('the chat body for Claude Code', () => {
  it('names the engine and no model on a chat turn', async () => {
    replies = [START, { type: 'done', reason: 'stop' }]
    const { result } = renderHook(() =>
      useAgentStream({ surface: 'chat', modelId: 4, engine: 'claude_code' })
    )
    await act(async () => {
      await result.current.send('hi')
    })

    expect(requests[0].body.engine).toBe('claude_code')
    expect(requests[0].body).not.toHaveProperty('model_id')
  })

  it('sends no engine for a spoken turn, which runs on the model', async () => {
    replies = [START, { type: 'done', reason: 'stop' }]
    const { result } = renderHook(() =>
      useAgentStream({ surface: 'chat', modelId: 4, engine: 'claude_code' })
    )
    await act(async () => {
      await result.current.send('hi', { surface: 'voice' })
    })

    expect(requests[0].body).not.toHaveProperty('engine')
    expect(requests[0].body.model_id).toBe(4)
  })

  it('sends the model and no engine when none is chosen', async () => {
    replies = [START, { type: 'done', reason: 'stop' }]
    const { result } = renderHook(() => useAgentStream({ surface: 'chat', modelId: 4 }))
    await act(async () => {
      await result.current.send('hi')
    })

    expect(requests[0].body).not.toHaveProperty('engine')
    expect(requests[0].body.model_id).toBe(4)
  })
})

describe('a request Claude Code parks', () => {
  async function parked(extra: Partial<EngineRequestFrame> = {}, tail: Step[] = []) {
    const gate = hold()
    replies = [START, request(extra), gate.wait, ...tail]
    const hook = renderHook(() => useAgentStream({ surface: 'chat', engine: 'claude_code' }))
    let sent: Promise<void> = Promise.resolve()
    act(() => {
      sent = hook.result.current.send('buy one SBIN')
    })
    await waitFor(() => expect(pendingOf(hook.result)).not.toBeNull())
    return {
      ...hook,
      gate,
      finish: () =>
        act(async () => {
          gate.release()
          await sent
        }),
    }
  }

  it('shows the existing card with its destination while still streaming', async () => {
    const { result, finish } = await parked()

    const pending = pendingOf(result)
    expect(pending?.runId).toBe('run-1')
    expect(pending?.requirements[0]).toMatchObject({
      id: 'rq_1',
      tool_name: 'place_order',
      kind: 'confirmation',
    })
    expect(pending?.live).toEqual({
      requestId: 'rq_1',
      expiresAt: 1_800_000_300,
      destination: 'sandbox',
    })
    expect(result.current.running).toBe(true)
    await finish()
  })

  it('names Live when the order does not go to Sandbox', async () => {
    const { result, finish } = await parked({ paper: false })

    expect(pendingOf(result)?.live?.destination).toBe('live')
    await finish()
  })

  it('posts the answer route and never the confirm route', async () => {
    const { result, finish } = await parked()

    await act(async () => {
      await result.current.confirm({ rq_1: true })
    })

    expect(answer).toHaveBeenCalledWith('run-1', 'rq_1', 'allow')
    expect(requests.map((item) => item.path)).toEqual(['/chat/stream'])
    expect(pendingOf(result)).toBeNull()
    await finish()
  })

  it('sends deny when the trader declines', async () => {
    const { result, finish } = await parked()

    await act(async () => {
      await result.current.confirm({ rq_1: false })
    })

    expect(answer).toHaveBeenCalledWith('run-1', 'rq_1', 'deny')
    await finish()
  })

  it.each([404, 409])('says the request is no longer waiting on a %i', async (status) => {
    answer.mockRejectedValue({ response: { status } })
    const { result, finish } = await parked()

    await act(async () => {
      await result.current.confirm({ rq_1: true })
    })

    expect(result.current.error).toBe('This request is no longer waiting.')
    expect(pendingOf(result)).toBeNull()
    await finish()
  })

  it('brings the card back when the answer could not be sent', async () => {
    answer.mockRejectedValue(new Error('offline'))
    const { result, finish } = await parked()

    await act(async () => {
      await result.current.confirm({ rq_1: true })
    })

    expect(result.current.error).toBe('HyperTrade could not send your answer. Try again.')
    await waitFor(() => expect(pendingOf(result)?.live?.requestId).toBe('rq_1'))
    await finish()
  })

  it('clears when the stream ends with no closing frame', async () => {
    const gate = hold()
    replies = [START, request(), gate.wait]
    const { result } = renderHook(() => useAgentStream({ engine: 'claude_code' }))
    let sent: Promise<void> = Promise.resolve()
    act(() => {
      sent = result.current.send('buy')
    })
    await waitFor(() => expect(pendingOf(result)).not.toBeNull())

    await act(async () => {
      gate.release()
      await sent
    })
    expect(pendingOf(result)).toBeNull()
  })

  it('is cleared by resolved, done and error frames', async () => {
    for (const frame of [
      {
        type: 'engine_request_resolved',
        run_id: 'run-1',
        request_id: 'rq_1',
        decision: 'deny',
        source: 'timeout',
      },
      { type: 'done', reason: 'stop' },
      { type: 'error', message: 'It stopped.', kind: 'internal' },
    ] as AgentFrame[]) {
      const gate = hold()
      replies = [START, request(), gate.wait, frame]
      const { result, unmount } = renderHook(() => useAgentStream({ engine: 'claude_code' }))
      let sent: Promise<void> = Promise.resolve()
      act(() => {
        sent = result.current.send('buy')
      })
      await waitFor(() => expect(pendingOf(result)?.live?.requestId).toBe('rq_1'))
      await act(async () => {
        gate.release()
        await sent
      })
      expect(pendingOf(result)).toBeNull()
      unmount()
    }
  })

  it('ignores a resolved frame for another request', async () => {
    const gate = hold()
    replies = [
      START,
      request(),
      {
        type: 'engine_request_resolved',
        run_id: 'run-1',
        request_id: 'rq_other',
        decision: 'allow',
        source: 'user',
      },
      gate.wait,
    ]
    const { result } = renderHook(() => useAgentStream({ engine: 'claude_code' }))
    let sent: Promise<void> = Promise.resolve()
    act(() => {
      sent = result.current.send('buy')
    })
    await waitFor(() => expect(pendingOf(result)?.live?.requestId).toBe('rq_1'))
    await act(async () => {
      gate.release()
      await sent
    })
  })
})
