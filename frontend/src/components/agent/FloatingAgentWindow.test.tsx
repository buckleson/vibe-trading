/**
 * The floating agent chat window.
 *
 * It reuses the `/agent` page's chat surface rather than adding one: every turn
 * goes out on `surface: 'chat'`, engines are offered, and the conversation it
 * continues is the trader's own, remembered per user in this browser. What is
 * pinned here is what only this window does: which conversation it picks back
 * up, what it forgets, the header lines, and that an order waits for a click.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactElement } from 'react'
import { MemoryRouter, Route, Routes } from 'react-router'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentModel, ChatMessage, Conversation } from '@/api/agent'
import type { AgentFrame, AgentStreamRequest } from '@/lib/agent/stream'
import { useAuthStore } from '@/stores/authStore'
import { useThemeStore } from '@/stores/themeStore'
import { claudeSnapshot, engineModelRow, listing, modelRow } from '@/test/engineFixtures'
import { FloatingAgentWindow } from './FloatingAgentWindow'

/** Every stream the window opens, so the path and the body can be inspected. */
const streams: { path: string; body: Record<string, unknown> }[] = []

/** Frames the next stream delivers, in order. */
let replies: AgentFrame[] = []

vi.mock('@/lib/agent/stream', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/lib/agent/stream')>()),
  streamAgentFrames: async (request: AgentStreamRequest) => {
    streams.push({ path: request.path, body: request.body as Record<string, unknown> })
    for (const frame of replies) request.onFrame(frame)
  },
}))

vi.mock('@/api/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/api/client')>()),
  fetchCSRFToken: async () => 'test-csrf-token',
}))

let configured = true
let defaultModelId: number | null = 1
let tradingOn = false
let models: AgentModel[] = []

/** What getConversation answers for a stored conversation; null makes it fail as missing. */
let stored: { conversation: Conversation; messages: ChatMessage[] } | null = null
const opened: number[] = []
const modelChanges: Array<[number, number | null]> = []
let modelChangeRefused = false

vi.mock('@/api/agent', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/api/agent')>()),
  getStatus: async () => ({ configured, default_model_id: defaultModelId, model_count: 1 }),
  listModels: async () => models,
  listCatalogModels: async () => ({ available: false, provider: null, data: [] }),
  getSettings: async () => ({
    data: { trading_enabled: tradingOn, show_usage: true },
    defaults: { trading_enabled: false },
  }),
  getVoiceConfig: async () => ({ data: {} }),
  getConversation: async (id: number) => {
    opened.push(id)
    if (!stored || stored.conversation.id !== id) {
      throw new Error('Request failed with status code 404')
    }
    return stored
  },
  setConversationModel: async (id: number, modelId: number | null) => {
    modelChanges.push([id, modelId])
    if (modelChangeRefused) throw new Error('Request failed with status code 409')
    return { ...conversationRow(id), model_id: modelId }
  },
}))

let engines = listing([
  claudeSnapshot({
    enabled: true,
    confinement: 'confined',
    version: '2.1.341',
    path: '/usr/local/bin/claude',
  }),
])

vi.mock('@/api/agentEngines', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/api/agentEngines')>()),
  getEngines: async () => engines,
}))

vi.mock('@/components/agent/VoiceButton', () => ({ VoiceButton: () => null }))

const apiDefault = () => modelRow({ id: 1, is_default: true })
const claudeRow = () => engineModelRow('claude_code', 'Claude Code', { id: 2 })

function conversationRow(id: number, extra: Partial<Conversation> = {}): Conversation {
  return {
    id,
    user_id: 'trader',
    title: 'Nifty outlook',
    surface: 'chat',
    agno_session_id: null,
    engine_kind: null,
    bot_id: null,
    model_id: null,
    created_at: '2026-12-09T09:00:00+00:00',
    updated_at: '2026-12-09T09:05:00+00:00',
    ...extra,
  }
}

function turns(conversationId: number): ChatMessage[] {
  return [
    {
      id: 301,
      conversation_id: conversationId,
      role: 'user',
      content: 'What moves Nifty this week?',
      tools: [],
      notices: [],
      created_at: '2026-12-09T09:00:00+00:00',
    },
    {
      id: 302,
      conversation_id: conversationId,
      role: 'assistant',
      content: 'The RBI policy on Friday.',
      tools: [],
      notices: [],
      created_at: '2026-12-09T09:00:05+00:00',
    },
  ] as ChatMessage[]
}

function answer(conversationId: number, text: string): AgentFrame[] {
  return [
    { type: 'start', run_id: 'run-1', session_id: 'session-1', conversation_id: conversationId },
    { type: 'token', delta: text },
    { type: 'done', reason: 'stop' },
  ] as AgentFrame[]
}

function wrap(node: ReactElement) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={['/dashboard']}>
        <Routes>
          <Route path="/dashboard" element={node} />
          <Route path="/agent/*" element={<div>Agent page</div>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>
  )
}

function open(onClose = vi.fn()) {
  wrap(<FloatingAgentWindow onClose={onClose} />)
  return onClose
}

function box(): HTMLTextAreaElement {
  return screen.getByLabelText('Message the agent') as HTMLTextAreaElement
}

function fullPageLink() {
  return screen.getByRole('link', { name: /Open full page/ })
}

const CONVERSATION_KEY = 'oa-agent-float-conversation:trader'

beforeEach(() => {
  streams.length = 0
  replies = answer(9, 'Hello.')
  configured = true
  defaultModelId = 1
  tradingOn = false
  models = [apiDefault(), claudeRow()]
  stored = null
  opened.length = 0
  modelChanges.length = 0
  modelChangeRefused = false
  engines = listing([
    claudeSnapshot({
      enabled: true,
      confinement: 'confined',
      version: '2.1.341',
      path: '/usr/local/bin/claude',
    }),
  ])
  localStorage.clear()
  useAuthStore.setState({
    user: { username: 'trader', broker: 'zerodha', isLoggedIn: true, loginTime: null },
    isAuthenticated: true,
  })
  useThemeStore.setState({ appMode: 'live' })
})

afterEach(() => {
  vi.restoreAllMocks()
  useAuthStore.setState({ user: null, isAuthenticated: false })
  useThemeStore.setState({ appMode: 'live' })
})

describe('FloatingAgentWindow frame', () => {
  it('is a dialog named Agent chat', async () => {
    open()
    expect(await screen.findByRole('dialog', { name: 'Agent chat' })).toBeInTheDocument()
  })

  it('closes on its close button', async () => {
    const onClose = open()
    const dialog = await screen.findByRole('dialog', { name: 'Agent chat' })

    await userEvent.click(within(dialog).getByRole('button', { name: /^close/i }))
    expect(onClose).toHaveBeenCalledTimes(1)
  })

  it('closes on Escape', async () => {
    const onClose = open()
    await screen.findByRole('dialog', { name: 'Agent chat' })

    await userEvent.keyboard('{Escape}')
    expect(onClose).toHaveBeenCalled()
  })

  it('shows Live while the platform is live', async () => {
    open()
    const badge = await screen.findByTitle('Switch Live or Sandbox in the top bar')
    expect(badge).toHaveTextContent('Live')
  })

  it('shows Sandbox while the platform is in analyzer mode', async () => {
    useThemeStore.setState({ appMode: 'analyzer' })
    open()
    const badge = await screen.findByTitle('Switch Live or Sandbox in the top bar')
    expect(badge).toHaveTextContent('Sandbox')
    expect(badge).not.toHaveTextContent('Live')
  })

  it('opens the agent page when no conversation has started', async () => {
    open()
    await screen.findByRole('dialog', { name: 'Agent chat' })
    expect(fullPageLink()).toHaveAttribute('href', '/agent')
  })
})

describe('FloatingAgentWindow turns', () => {
  it('sends every turn on the chat surface', async () => {
    open()
    await userEvent.type(await screen.findByLabelText('Message the agent'), 'hello{Enter}')

    await waitFor(() => expect(streams).toHaveLength(1))
    expect(streams[0].path).toBe('/chat/stream')
    expect(streams[0].body.surface).toBe('chat')
    expect(await screen.findByText('Hello.')).toBeInTheDocument()
  })

  it('asks for no order tools while trading is off in the agent settings', async () => {
    open()
    expect(
      await screen.findByText('Trading is off in the agent settings, so it places no orders.')
    ).toBeInTheDocument()
    await userEvent.type(box(), 'buy 1 RELIANCE{Enter}')

    await waitFor(() => expect(streams).toHaveLength(1))
    expect(streams[0].body.trading_enabled).toBe(false)
  })

  it('asks for order tools while trading is on in the agent settings', async () => {
    tradingOn = true
    open()
    expect(
      await screen.findByText(
        'Orders you ask for wait for your approval here before they are placed.'
      )
    ).toBeInTheDocument()
    await userEvent.type(box(), 'buy 1 RELIANCE{Enter}')

    await waitFor(() => expect(streams).toHaveLength(1))
    expect(streams[0].body.trading_enabled).toBe(true)
  })

  it('remembers the conversation a first turn opens, for this trader', async () => {
    open()
    await userEvent.type(await screen.findByLabelText('Message the agent'), 'hello{Enter}')

    await waitFor(() => expect(localStorage.getItem(CONVERSATION_KEY)).toBe('9'))
    expect(fullPageLink()).toHaveAttribute('href', '/agent/c/9')
  })

  it('shows Approve on an order and resumes the run only on the click', async () => {
    tradingOn = true
    replies = [
      { type: 'start', run_id: 'run-1', session_id: 'session-1', conversation_id: 9 },
      {
        type: 'confirm',
        run_id: 'run-1',
        session_id: 'session-1',
        requirements: [
          {
            id: 'req-1',
            tool_call_id: 'call-1',
            tool_name: 'place_order',
            args: { symbol: 'RELIANCE', exchange: 'NSE', action: 'BUY', quantity: 1 },
            kind: 'confirmation',
          },
        ],
      },
    ] as AgentFrame[]
    open()
    await screen.findByText(/wait for your approval/)
    await userEvent.type(box(), 'buy 1 share of RELIANCE{Enter}')

    const approve = await screen.findByRole('button', { name: 'Approve' })
    expect(approve).toBeEnabled()
    expect(streams.map((stream) => stream.path)).toEqual(['/chat/stream'])

    replies = [{ type: 'done', reason: 'stop' }] as AgentFrame[]
    await userEvent.click(approve)

    await waitFor(() =>
      expect(streams.map((stream) => stream.path)).toEqual(['/chat/stream', '/chat/confirm'])
    )
  })
})

describe('FloatingAgentWindow model', () => {
  it('offers engines in the picker, because it runs on the chat surface', async () => {
    open()
    await userEvent.click(await screen.findByRole('button', { name: /^Model GPT-6\.1 Sol/ }))

    const rail = await screen.findByRole('group', { name: 'Providers' })
    expect(
      await within(rail).findByRole('menuitemradio', { name: 'Claude Code' })
    ).toBeInTheDocument()
  })

  it('names the engine, its version and where it was found in the header', async () => {
    localStorage.setItem('oa-agent-model', '2')
    open()

    expect(
      await screen.findByText('Claude Code 2.1.341, detected at /usr/local/bin/claude')
    ).toBeInTheDocument()
  })

  it('names the default API model in the header when nothing was picked', async () => {
    open()
    await screen.findByRole('button', { name: /^Model GPT-6\.1 Sol/ })

    const dialog = screen.getByRole('dialog', { name: 'Agent chat' })
    expect(within(dialog).getAllByText('GPT-6.1 Sol').length).toBeGreaterThan(0)
  })

  it('sends the picked engine with the turn', async () => {
    localStorage.setItem('oa-agent-model', '2')
    open()
    await screen.findByText('Claude Code 2.1.341, detected at /usr/local/bin/claude')
    await userEvent.type(box(), 'hello{Enter}')

    await waitFor(() => expect(streams).toHaveLength(1))
    expect(streams[0].body.model_id).toBe(2)
  })
})

describe('FloatingAgentWindow setup', () => {
  it('names a Claude Code found on this computer and its safety test', async () => {
    configured = false
    models = []
    engines = listing([
      claudeSnapshot({
        version: '2.1.341',
        path: '/opt/node22/bin/claude',
        confinement: 'untested',
      }),
    ])
    open()

    expect(
      await screen.findByText(
        'Claude Code 2.1.341 was found at /opt/node22/bin/claude. Run its one-time safety test in Engines, then pick it here.'
      )
    ).toBeInTheDocument()
  })

  it('sends the trader to the engine settings when nothing is configured', async () => {
    configured = false
    open()

    expect(await screen.findByText('Set up your agent')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: /Configure the agent/ })).toHaveAttribute(
      'href',
      '/agent/config/engines'
    )
    expect(screen.queryByLabelText('Message the agent')).toBeNull()
    expect(streams).toHaveLength(0)
  })

  it('asks for a pick when no model is the default and none was picked', async () => {
    defaultModelId = null
    models = [claudeRow()]
    open()

    expect(await screen.findByText('Pick an engine or a model above to start.')).toBeInTheDocument()
    expect(screen.queryByLabelText('Message the agent')).toBeNull()
  })

  it('shows the composer once an engine is picked with no default model', async () => {
    defaultModelId = null
    models = [claudeRow()]
    localStorage.setItem('oa-agent-model', '2')
    open()

    expect(await screen.findByLabelText('Message the agent')).toBeInTheDocument()
    expect(screen.queryByText('Pick an engine or a model above to start.')).toBeNull()
  })
})

describe('FloatingAgentWindow continuity', () => {
  it('continues the stored conversation and links it in full', async () => {
    stored = { conversation: conversationRow(7), messages: turns(7) }
    localStorage.setItem(CONVERSATION_KEY, '7')
    open()

    expect(await screen.findByText('The RBI policy on Friday.')).toBeInTheDocument()
    expect(opened).toEqual([7])
    expect(fullPageLink()).toHaveAttribute('href', '/agent/c/7')
    expect(streams).toHaveLength(0)
  })

  it('sends the next turn into the stored conversation', async () => {
    stored = { conversation: conversationRow(7), messages: turns(7) }
    localStorage.setItem(CONVERSATION_KEY, '7')
    replies = answer(7, 'Still Friday.')
    open()
    await screen.findByText('The RBI policy on Friday.')

    await userEvent.type(box(), 'and next week?{Enter}')
    await waitFor(() => expect(streams).toHaveLength(1))
    expect(streams[0].body.conversation_id).toBe(7)
  })

  it('does not open another trader’s conversation', async () => {
    stored = { conversation: conversationRow(7), messages: turns(7) }
    localStorage.setItem('oa-agent-float-conversation:other', '7')
    open()

    await screen.findByLabelText('Message the agent')
    expect(opened).toEqual([])
    expect(screen.queryByText('The RBI policy on Friday.')).toBeNull()
  })

  it('follows an answer still being written in the stored conversation', async () => {
    stored = { conversation: conversationRow(7, { running: true }), messages: turns(7) }
    localStorage.setItem(CONVERSATION_KEY, '7')
    replies = answer(7, 'Picked back up.')
    open()

    await waitFor(() =>
      expect(streams.map((stream) => stream.path)).toContain('/conversations/7/live')
    )
    expect(await screen.findByText('Picked back up.')).toBeInTheDocument()
  })

  it('does not rejoin a stored conversation that is not running', async () => {
    stored = { conversation: conversationRow(7, { running: false }), messages: turns(7) }
    localStorage.setItem(CONVERSATION_KEY, '7')
    open()

    await screen.findByText('The RBI policy on Friday.')
    expect(streams).toHaveLength(0)
  })

  it('forgets a stored conversation that no longer exists', async () => {
    stored = null
    localStorage.setItem(CONVERSATION_KEY, '7')
    open()

    await waitFor(() => expect(localStorage.getItem(CONVERSATION_KEY)).toBeNull())
    expect(opened).toEqual([7])
    expect(fullPageLink()).toHaveAttribute('href', '/agent')
  })

  it('keeps the engine the stored conversation is pinned to', async () => {
    stored = {
      conversation: conversationRow(7, { engine_kind: 'claude_code', model_id: 2 }),
      messages: turns(7),
    }
    localStorage.setItem(CONVERSATION_KEY, '7')
    open()

    expect(
      await screen.findByText('Claude Code 2.1.341, detected at /usr/local/bin/claude')
    ).toBeInTheDocument()
  })

  it('records a model picked inside a stored conversation on that conversation', async () => {
    stored = { conversation: conversationRow(7), messages: turns(7) }
    localStorage.setItem(CONVERSATION_KEY, '7')
    models = [apiDefault(), modelRow({ id: 3, model_name: 'gpt-6.2', display_name: 'GPT-6.2' })]
    open()
    await screen.findByText('The RBI policy on Friday.')

    await userEvent.click(screen.getByRole('button', { name: /^Model GPT-6\.1 Sol/ }))
    const rail = await screen.findByRole('group', { name: 'Providers' })
    await userEvent.click(within(rail).getByRole('menuitemradio', { name: 'OpenAI' }))
    await userEvent.click(await screen.findByRole('menuitemradio', { name: /^GPT-6\.2/ }))

    await waitFor(() => expect(modelChanges).toEqual([[7, 3]]))
    expect(localStorage.getItem('oa-agent-model')).toBe('3')
  })

  it('says so when the server refuses a model change and keeps the old model', async () => {
    modelChangeRefused = true
    stored = { conversation: conversationRow(7), messages: turns(7) }
    localStorage.setItem(CONVERSATION_KEY, '7')
    models = [apiDefault(), modelRow({ id: 3, model_name: 'gpt-6.2', display_name: 'GPT-6.2' })]
    open()
    await screen.findByText('The RBI policy on Friday.')

    await userEvent.click(screen.getByRole('button', { name: /^Model GPT-6\.1 Sol/ }))
    const rail = await screen.findByRole('group', { name: 'Providers' })
    await userEvent.click(within(rail).getByRole('menuitemradio', { name: 'OpenAI' }))
    await userEvent.click(await screen.findByRole('menuitemradio', { name: /^GPT-6\.2/ }))

    await waitFor(() => expect(modelChanges).toEqual([[7, 3]]))
    expect(await screen.findByText(/change this chat's model/i)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: /^Model GPT-6\.1 Sol/ })).toBeInTheDocument()
  })

  it('starts a new conversation and forgets the old one', async () => {
    stored = { conversation: conversationRow(7), messages: turns(7) }
    localStorage.setItem(CONVERSATION_KEY, '7')
    open()
    await screen.findByText('The RBI policy on Friday.')

    await userEvent.click(screen.getByRole('button', { name: 'New conversation' }))

    expect(screen.queryByText('The RBI policy on Friday.')).toBeNull()
    expect(localStorage.getItem(CONVERSATION_KEY)).toBeNull()
    expect(fullPageLink()).toHaveAttribute('href', '/agent')

    await userEvent.type(box(), 'fresh start{Enter}')
    await waitFor(() => expect(streams).toHaveLength(1))
    expect(streams[0].body.conversation_id).toBeNull()
  })
})
