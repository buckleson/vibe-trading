/**
 * The launcher for the floating agent chat.
 *
 * Two wrong versions look identical on screen and both cost the trader: a
 * launcher that asks the agent anything while closed (before a broker login a
 * 401 answers and the browser is sent to the login page), and one shown on a
 * page that already has a chat of its own. The window itself is tested in
 * FloatingAgentWindow.test.tsx; here it is a stand-in that only offers Close.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { useAuthStore } from '@/stores/authStore'
import { FloatingAgent } from './FloatingAgent'

/** Every agent API function called, by name. The closed launcher must leave this empty. */
const calls = vi.hoisted(() => ({ names: [] as string[] }))

function recordEveryFunction(module: Record<string, unknown>, prefix: string) {
  const out: Record<string, unknown> = {}
  for (const [name, value] of Object.entries(module)) {
    out[name] =
      typeof value === 'function'
        ? (...args: unknown[]) => {
            calls.names.push(`${prefix}.${name}`)
            return (value as (...a: unknown[]) => unknown)(...args)
          }
        : value
  }
  return out
}

vi.mock('@/api/agent', async (importOriginal) =>
  recordEveryFunction(await importOriginal<Record<string, unknown>>(), 'agent')
)
vi.mock('@/api/agentEngines', async (importOriginal) =>
  recordEveryFunction(await importOriginal<Record<string, unknown>>(), 'agentEngines')
)

vi.mock('./FloatingAgentWindow', () => {
  function FakeWindow({ onClose }: { onClose: () => void }) {
    return (
      <div role="dialog" aria-label="Agent chat">
        <button type="button" onClick={onClose}>
          Close the fake window
        </button>
      </div>
    )
  }
  return { FloatingAgentWindow: FakeWindow, default: FakeWindow }
})

function signIn(broker: string | null) {
  useAuthStore.setState({
    user: { username: 'trader', broker, isLoggedIn: broker !== null, loginTime: null },
    isAuthenticated: broker !== null,
  })
}

function renderAt(path: string) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[path]}>
        <FloatingAgent />
      </MemoryRouter>
    </QueryClientProvider>
  )
}

const launcherName = 'Open agent chat'

let fetchSpy: ReturnType<typeof vi.spyOn>

beforeEach(() => {
  localStorage.clear()
  calls.names.length = 0
  fetchSpy = vi.spyOn(globalThis, 'fetch')
})

afterEach(() => {
  vi.restoreAllMocks()
  useAuthStore.setState({ user: null, isAuthenticated: false })
})

describe('FloatingAgent visibility', () => {
  it('shows the launcher on the dashboard once a broker is logged in', () => {
    signIn('zerodha')
    renderAt('/dashboard')

    const launcher = screen.getByRole('button', { name: launcherName })
    expect(launcher).toHaveAttribute('aria-expanded', 'false')
  })

  it('shows nothing before a broker login', () => {
    signIn(null)
    renderAt('/profile')

    expect(screen.queryByRole('button', { name: launcherName })).toBeNull()
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('shows nothing to a visitor who is not signed in', () => {
    renderAt('/dashboard')

    expect(screen.queryByRole('button', { name: launcherName })).toBeNull()
  })

  it.each([
    '/agent',
    '/agent/c/3',
    '/agent/config/engines',
    '/trading',
  ])('shows nothing on %s, which has a chat of its own', (path) => {
    signIn('zerodha')
    renderAt(path)

    expect(screen.queryByRole('button', { name: launcherName })).toBeNull()
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('shows no window on an agent page even when it was left open', () => {
    localStorage.setItem('oa-agent-float-open', '1')
    signIn('zerodha')
    renderAt('/agent')

    expect(screen.queryByRole('dialog')).toBeNull()
  })
})

describe('FloatingAgent launcher', () => {
  it('makes no agent call while closed', async () => {
    signIn('zerodha')
    renderAt('/dashboard')
    // render() flushes every mount effect, and a query starts its fetch in one.
    await screen.findByRole('button', { name: launcherName })

    expect(calls.names).toEqual([])
    expect(fetchSpy).not.toHaveBeenCalled()
  })

  it('opens the window and remembers it was open', async () => {
    signIn('zerodha')
    renderAt('/dashboard')

    await userEvent.click(screen.getByRole('button', { name: launcherName }))

    expect(await screen.findByRole('dialog', { name: 'Agent chat' })).toBeInTheDocument()
    expect(localStorage.getItem('oa-agent-float-open')).toBe('1')
  })

  it('opens straight to the window on the next page when it was left open', async () => {
    localStorage.setItem('oa-agent-float-open', '1')
    signIn('zerodha')
    renderAt('/positions')

    expect(await screen.findByRole('dialog', { name: 'Agent chat' })).toBeInTheDocument()
  })

  it('goes back to the launcher when the window closes, and remembers it closed', async () => {
    localStorage.setItem('oa-agent-float-open', '1')
    signIn('zerodha')
    renderAt('/dashboard')

    await userEvent.click(await screen.findByRole('button', { name: 'Close the fake window' }))

    expect(screen.queryByRole('dialog')).toBeNull()
    expect(screen.getByRole('button', { name: launcherName })).toBeInTheDocument()
    expect(localStorage.getItem('oa-agent-float-open')).toBe('0')
  })

  it('still opens and closes when storage is blocked', async () => {
    // Signed in first: the auth store persists itself through the same storage.
    signIn('zerodha')
    const blocked = () => {
      throw new DOMException('The operation is insecure.', 'SecurityError')
    }
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(blocked)
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(blocked)
    renderAt('/dashboard')

    await userEvent.click(screen.getByRole('button', { name: launcherName }))
    await userEvent.click(await screen.findByRole('button', { name: 'Close the fake window' }))

    expect(screen.getByRole('button', { name: launcherName })).toBeInTheDocument()
  })
})
