/**
 * Desktop: the Engines section of Agent settings (detection only). A sign-in
 * the program could not report is never shown as signed out, and a failed
 * read is said in place rather than shown as no engines.
 */

import { screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { EngineSnapshot, EnginesListing } from '@/api/agentEngines'
import { checkA11y } from '@/test/a11y-utils'
import { renderWithQuery } from '@/test/queryRender'

const mocks = vi.hoisted(() => ({
  getEngines: vi.fn(),
  refreshEngines: vi.fn(),
  toastSuccess: vi.fn(),
  toastError: vi.fn(),
}))

vi.mock('@/api/agentEngines', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/api/agentEngines')>()
  return {
    ...actual,
    getEngines: mocks.getEngines,
    refreshEngines: mocks.refreshEngines,
  }
})
vi.mock('@/utils/toast', () => ({
  showToast: { success: mocks.toastSuccess, error: mocks.toastError },
}))

const { AgentEnginesPanel } = await import('./AgentEnginesPanel')

const CHAT_SENTENCE =
  "Choose Claude Code in a chat's model menu. Every order it asks for waits for your approval, and goes where the Sandbox switch was when your message was sent."
const UNKNOWN = 'HyperTrade could not tell whether Claude Code is signed in'
const PATH = '/home/trader/.local/bin/claude'
const SIGN_IN = "'/home/trader/my bin/claude' auth login"
const INSTALL = 'npm install -g @anthropic-ai/claude-code'
const DOCS = 'https://claude.com/claude-code'

function engine(extra: Partial<EngineSnapshot> = {}): EngineSnapshot {
  return {
    kind: 'claude_code',
    title: 'Claude Code',
    available: true,
    unavailable_reason: null,
    installed: true,
    path: PATH,
    candidates: [PATH],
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
    install_command: INSTALL,
    sign_in_kind: 'terminal',
    sign_in_command: SIGN_IN,
    can_sign_out: false,
    link_hosts: [],
    docs_url: DOCS,
    models: null,
    models_note: null,
    checked_at: 1_765_000_000,
    enabled: false,
    ...extra,
  }
}

function listing(row: EngineSnapshot, extra: Partial<EnginesListing> = {}): EnginesListing {
  return { engines: [row], refreshing: false, run_as: null, command_shell: 'sh', ...extra }
}

beforeEach(() => {
  vi.clearAllMocks()
  mocks.refreshEngines.mockResolvedValue(undefined)
})

describe('AgentEnginesPanel', () => {
  it('shows the heading, title, version, path and a subscription sign-in', async () => {
    mocks.getEngines.mockResolvedValue(listing(engine()))
    renderWithQuery(<AgentEnginesPanel />)
    expect(screen.getByRole('heading', { name: 'Engines' })).toBeInTheDocument()
    expect(await screen.findByText('Signed in (subscription)')).toBeInTheDocument()
    expect(screen.getByText('Claude Code')).toBeInTheDocument()
    expect(screen.getByText('2.1.300')).toBeInTheDocument()
    expect(screen.getByText(PATH)).toBeInTheDocument()
    expect(screen.queryByText('Not signed in')).not.toBeInTheDocument()
    expect(screen.queryByText(SIGN_IN)).not.toBeInTheDocument()
  })

  it('says an API key sign-in as such', async () => {
    mocks.getEngines.mockResolvedValue(listing(engine({ sign_in_method: 'api_key' })))
    renderWithQuery(<AgentEnginesPanel />)
    expect(await screen.findByText('Signed in with an API key')).toBeInTheDocument()
    expect(screen.queryByText('Signed in (subscription)')).not.toBeInTheDocument()
  })

  it('shows the sign-in command when signed out, and Copy writes exactly it', async () => {
    mocks.getEngines.mockResolvedValue(
      listing(engine({ signed_in: false, sign_in_method: null, account: null }))
    )
    const user = userEvent.setup()
    const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue(undefined)
    renderWithQuery(<AgentEnginesPanel />)
    expect(await screen.findByText('Not signed in')).toBeInTheDocument()
    expect(screen.getByText(SIGN_IN)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Copy' }))
    expect(writeText).toHaveBeenCalledTimes(1)
    expect(writeText).toHaveBeenCalledWith(SIGN_IN)
    await waitFor(() => expect(mocks.toastSuccess).toHaveBeenCalledWith('Copied to clipboard'))
  })

  it('says a failed copy with the manual-copy sentence', async () => {
    mocks.getEngines.mockResolvedValue(listing(engine({ signed_in: false, sign_in_method: null })))
    const user = userEvent.setup()
    vi.spyOn(navigator.clipboard, 'writeText').mockRejectedValue(new Error('denied'))
    renderWithQuery(<AgentEnginesPanel />)
    await user.click(await screen.findByRole('button', { name: 'Copy' }))
    await waitFor(() =>
      expect(mocks.toastError).toHaveBeenCalledWith(
        'Copy failed. Select the text and copy it manually.'
      )
    )
    expect(mocks.toastSuccess).not.toHaveBeenCalled()
  })

  it('shows an unknown sign-in with its reason and never as signed out', async () => {
    const reason =
      'Claude Code took longer than 8 seconds to report its sign-in. The machine may be busy; check again.'
    mocks.getEngines.mockResolvedValue(
      listing(engine({ signed_in: null, sign_in_method: null, account: null, reason }))
    )
    renderWithQuery(<AgentEnginesPanel />)
    expect(await screen.findByText(UNKNOWN)).toBeInTheDocument()
    expect(screen.getByText(reason)).toBeInTheDocument()
    expect(screen.queryByText('Not signed in')).not.toBeInTheDocument()
    expect(screen.queryByText(/^Signed in/)).not.toBeInTheDocument()
    // The sign-in command is the signed-out remedy; an unknown answer is not signed out.
    expect(screen.queryByText(SIGN_IN)).not.toBeInTheDocument()
  })

  it('shows the install command and the docs link when not installed', async () => {
    mocks.getEngines.mockResolvedValue(
      listing(
        engine({
          installed: false,
          path: null,
          candidates: [],
          version: null,
          signed_in: null,
          sign_in_method: null,
          sign_in_command: null,
          account: null,
        })
      )
    )
    renderWithQuery(<AgentEnginesPanel />)
    expect(await screen.findByText(INSTALL)).toBeInTheDocument()
    const link = screen.getByRole('link')
    expect(link).toHaveAttribute('href', DOCS)
    expect(screen.queryByText(UNKNOWN)).not.toBeInTheDocument()
    expect(screen.queryByText('Not signed in')).not.toBeInTheDocument()
    expect(screen.queryByText(CHAT_SENTENCE)).not.toBeInTheDocument()
  })

  it('copies the install command', async () => {
    mocks.getEngines.mockResolvedValue(
      listing(engine({ installed: false, path: null, version: null, signed_in: null }))
    )
    const user = userEvent.setup()
    const writeText = vi.spyOn(navigator.clipboard, 'writeText').mockResolvedValue(undefined)
    renderWithQuery(<AgentEnginesPanel />)
    await user.click(await screen.findByRole('button', { name: 'Copy' }))
    expect(writeText).toHaveBeenCalledWith(INSTALL)
  })

  it('shows the floor sentence for an outdated copy', async () => {
    const reason =
      'Claude Code 2.1.200 is older than 2.1.299, the version HyperTrade needs. Update Claude Code on the machine running HyperTrade.'
    mocks.getEngines.mockResolvedValue(
      listing(engine({ version: '2.1.200', needs_update: true, reason }))
    )
    renderWithQuery(<AgentEnginesPanel />)
    expect(await screen.findByText(reason)).toBeInTheDocument()
    expect(screen.getByText('2.1.200')).toBeInTheDocument()
  })

  it('shows the later-update sentence whenever Claude Code is installed', async () => {
    for (const signed_in of [true, false, null] as const) {
      mocks.getEngines.mockResolvedValue(listing(engine({ signed_in })))
      const { unmount } = renderWithQuery(<AgentEnginesPanel />)
      expect(await screen.findByText(CHAT_SENTENCE)).toBeInTheDocument()
      unmount()
    }
  })

  it('Re-check posts a refresh, reads Checking and is disabled while it runs', async () => {
    mocks.getEngines.mockResolvedValue(listing(engine()))
    let finish: () => void = () => undefined
    mocks.refreshEngines.mockImplementation(
      () =>
        new Promise<void>((resolve) => {
          finish = resolve
        })
    )
    const user = userEvent.setup()
    renderWithQuery(<AgentEnginesPanel />)
    await screen.findByText('Signed in (subscription)')
    expect(mocks.getEngines).toHaveBeenCalledTimes(1)
    await user.click(screen.getByRole('button', { name: 'Re-check' }))
    expect(mocks.refreshEngines).toHaveBeenCalledTimes(1)
    const busy = await screen.findByRole('button', { name: 'Checking' })
    expect(busy).toBeDisabled()
    await user.click(busy)
    expect(mocks.refreshEngines).toHaveBeenCalledTimes(1)
    finish()
    await waitFor(() => expect(mocks.getEngines).toHaveBeenCalledTimes(2))
    expect(await screen.findByRole('button', { name: 'Re-check' })).toBeEnabled()
  })

  it('polls while the server reports refreshing, and is disabled meanwhile', async () => {
    mocks.getEngines
      .mockResolvedValueOnce(listing(engine({ signed_in: null }), { refreshing: true }))
      .mockResolvedValue(listing(engine()))
    renderWithQuery(<AgentEnginesPanel />)
    expect(await screen.findByRole('button', { name: 'Checking' })).toBeDisabled()
    await waitFor(() => expect(mocks.getEngines).toHaveBeenCalledTimes(2), { timeout: 4000 })
    expect(await screen.findByRole('button', { name: 'Re-check' })).toBeEnabled()
    expect(screen.getByText('Signed in (subscription)')).toBeInTheDocument()
  })

  it('stops polling once refreshing is false', async () => {
    mocks.getEngines.mockResolvedValue(listing(engine()))
    renderWithQuery(<AgentEnginesPanel />)
    await screen.findByText('Signed in (subscription)')
    await new Promise((resolve) => setTimeout(resolve, 2500))
    expect(mocks.getEngines).toHaveBeenCalledTimes(1)
  })

  it('says a failed refresh with a toast', async () => {
    mocks.getEngines.mockResolvedValue(listing(engine()))
    mocks.refreshEngines.mockRejectedValue({
      response: { status: 403, data: { message: 'Your session ended. Sign in again.' } },
    })
    const user = userEvent.setup()
    renderWithQuery(<AgentEnginesPanel />)
    await user.click(await screen.findByRole('button', { name: 'Re-check' }))
    await waitFor(() =>
      expect(mocks.toastError).toHaveBeenCalledWith('Your session ended. Sign in again.')
    )
  })

  it('says a load error in place, never as an empty list', async () => {
    mocks.getEngines.mockRejectedValue(new Error('Network Error'))
    renderWithQuery(<AgentEnginesPanel />)
    const alert = await screen.findByRole('alert')
    expect(within(alert).getByText(/could not read the list of engines/)).toBeInTheDocument()
    expect(alert.textContent).not.toContain('Network Error')
    expect(screen.queryByText('Claude Code')).not.toBeInTheDocument()
    expect(screen.queryByText('Not signed in')).not.toBeInTheDocument()
  })

  it("shows the server's sentence for a load error when it sent one", async () => {
    mocks.getEngines.mockRejectedValue({
      response: { status: 401, data: { message: 'Sign in to HyperTrade again.' } },
    })
    renderWithQuery(<AgentEnginesPanel />)
    const alert = await screen.findByRole('alert')
    expect(within(alert).getByText('Sign in to HyperTrade again.')).toBeInTheDocument()
  })

  it('has no accessibility violations', async () => {
    mocks.getEngines.mockResolvedValue(listing(engine({ signed_in: false, sign_in_method: null })))
    const { container } = renderWithQuery(<AgentEnginesPanel />)
    await screen.findByText('Not signed in')
    await checkA11y(container)
  })

  it('has no accessibility violations when not installed', async () => {
    mocks.getEngines.mockResolvedValue(
      listing(engine({ installed: false, path: null, version: null, signed_in: null }))
    )
    const { container } = renderWithQuery(<AgentEnginesPanel />)
    await screen.findByText(INSTALL)
    await checkA11y(container)
  })
})
