/**
 * Desktop: the Claude Code choice follows the engines listing and fails
 * closed. A listing that has not answered, or has failed, never makes it
 * selectable; one that answers "not ready" retires a stored choice.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook, waitFor } from '@testing-library/react'
import { createElement, type ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { ENGINE_CHOICE_KEY, useEngineChoice } from './useEngineChoice'

const getEngines = vi.fn()

vi.mock('@/api/agentEngines', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/api/agentEngines')>()),
  getEngines: () => getEngines(),
}))

function listing(overrides: Record<string, unknown> = {}) {
  return {
    engines: [
      {
        kind: 'claude_code',
        available: true,
        enabled: true,
        reason: null,
        unavailable_reason: null,
        sign_in_method: 'subscription',
        ...overrides,
      },
    ],
    refreshing: false,
    run_as: null,
    command_shell: 'sh',
  }
}

function wrapper({ children }: { children: ReactNode }) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return createElement(QueryClientProvider, { client }, children)
}

beforeEach(() => {
  getEngines.mockReset()
  window.localStorage.clear()
})

describe('useEngineChoice', () => {
  it('is null while the listing has not answered, and keeps the stored choice', async () => {
    window.localStorage.setItem(ENGINE_CHOICE_KEY, 'claude_code')
    getEngines.mockReturnValue(new Promise(() => {}))
    const { result } = renderHook(() => useEngineChoice(), { wrapper })

    expect(result.current[0]).toBeNull()
    expect(result.current[2]).toBeNull()
    expect(window.localStorage.getItem(ENGINE_CHOICE_KEY)).toBe('claude_code')
  })

  it('is null when the listing fails, and keeps the stored choice', async () => {
    window.localStorage.setItem(ENGINE_CHOICE_KEY, 'claude_code')
    getEngines.mockRejectedValue(new Error('offline'))
    const { result } = renderHook(() => useEngineChoice(), { wrapper })

    await waitFor(() => expect(getEngines).toHaveBeenCalled())
    expect(result.current[0]).toBeNull()
    expect(result.current[2]).toBeNull()
    expect(window.localStorage.getItem(ENGINE_CHOICE_KEY)).toBe('claude_code')
  })

  it('uses a stored choice once the listing says it is ready', async () => {
    window.localStorage.setItem(ENGINE_CHOICE_KEY, 'claude_code')
    getEngines.mockResolvedValue(listing())
    const { result } = renderHook(() => useEngineChoice(), { wrapper })

    await waitFor(() => expect(result.current[0]).toBe('claude_code'))
    expect(result.current[2]?.ready).toBe(true)
  })

  it('falls back to null and forgets the choice when the row is not enabled', async () => {
    window.localStorage.setItem(ENGINE_CHOICE_KEY, 'claude_code')
    getEngines.mockResolvedValue(
      listing({ enabled: false, reason: 'Claude Code is not signed in.' })
    )
    const { result } = renderHook(() => useEngineChoice(), { wrapper })

    await waitFor(() => expect(window.localStorage.getItem(ENGINE_CHOICE_KEY)).toBeNull())
    expect(result.current[0]).toBeNull()
    expect(result.current[2]).toMatchObject({
      ready: false,
      reason: 'Claude Code is not signed in.',
    })
  })

  it('remembers a choice made here and follows another tab', async () => {
    getEngines.mockResolvedValue(listing())
    const { result } = renderHook(() => useEngineChoice(), { wrapper })
    await waitFor(() => expect(result.current[2]?.ready).toBe(true))

    act(() => result.current[1]('claude_code'))
    expect(result.current[0]).toBe('claude_code')
    expect(window.localStorage.getItem(ENGINE_CHOICE_KEY)).toBe('claude_code')

    act(() => {
      window.localStorage.removeItem(ENGINE_CHOICE_KEY)
      window.dispatchEvent(new StorageEvent('storage', { key: ENGINE_CHOICE_KEY }))
    })
    expect(result.current[0]).toBeNull()
  })
})
