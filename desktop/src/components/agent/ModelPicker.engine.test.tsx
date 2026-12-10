/**
 * Desktop: Claude Code as a row in the model menu. It is selectable only when
 * the listing says it is ready, shows the reason when it is not, and choosing
 * a model puts the engine away again.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { axe, toHaveNoViolations } from 'jest-axe'
import type { ReactElement } from 'react'
import { describe, expect, it, vi } from 'vitest'
import type { AgentModel } from '@/api/agent'
import type { ClaudeCodeRow } from '@/api/agentEngines'
import { render, screen, userEvent, within } from '@/test/test-utils'
import { ModelPicker } from './ModelPicker'

expect.extend(toHaveNoViolations)

function model(overrides: Partial<AgentModel> = {}): AgentModel {
  return {
    id: 1,
    provider_kind: 'openai',
    model_name: 'gpt-4o',
    display_name: 'GPT-4o',
    base_url: null,
    enabled: true,
    is_default: true,
    supports_reasoning: false,
    default_reasoning_effort: 'off',
    supports_vision: false,
    tools_unreliable: false,
    last_tested_at: null,
    last_test_ok: true,
    last_test_error: null,
    has_api_key: true,
    api_key_fingerprint: null,
    api_key_source: 'provider:openai',
    created_at: '',
    updated_at: '',
    ...overrides,
  }
}

vi.mock('@/api/agent', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/api/agent')>()),
  listModels: async () => [model(), model({ id: 2, display_name: 'GPT-5', is_default: false })],
}))

const READY: ClaudeCodeRow = {
  ready: true,
  reason: null,
  label: 'Claude Code (your subscription)',
  method: 'subscription',
}
const NOT_READY: ClaudeCodeRow = {
  ready: false,
  reason: 'Claude Code is not signed in. Run claude auth login in a terminal, then press Re-check.',
  label: 'Claude Code (your subscription)',
  method: null,
}

function renderPicker(node: ReactElement) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(<QueryClientProvider client={client}>{node}</QueryClientProvider>)
}

async function openMenu() {
  await userEvent.click(await screen.findByRole('button', { name: /Change either/ }))
}

describe('the Claude Code row in the model menu', () => {
  it('is disabled and says why when Claude Code is not ready', async () => {
    const onEngineChange = vi.fn()
    renderPicker(
      <ModelPicker
        value={null}
        onChange={vi.fn()}
        engine={null}
        onEngineChange={onEngineChange}
        engineRow={NOT_READY}
      />
    )
    await openMenu()

    const item = screen.getByRole('menuitemradio', { name: /Claude Code/ })
    expect(item).toHaveAttribute('aria-disabled', 'true')
    expect(within(item).getByText(NOT_READY.reason as string)).toBeInTheDocument()
    await userEvent.click(item)
    expect(onEngineChange).not.toHaveBeenCalled()
  })

  it('is enabled when ready, and choosing it sets the engine', async () => {
    const onEngineChange = vi.fn()
    renderPicker(
      <ModelPicker
        value={null}
        onChange={vi.fn()}
        engine={null}
        onEngineChange={onEngineChange}
        engineRow={READY}
      />
    )
    await openMenu()

    const item = screen.getByRole('menuitemradio', { name: 'Claude Code (your subscription)' })
    expect(item).not.toHaveAttribute('aria-disabled', 'true')
    await userEvent.click(item)
    expect(onEngineChange).toHaveBeenCalledWith('claude_code')
  })

  it('reads Claude Code on subscription on the trigger once chosen', async () => {
    renderPicker(
      <ModelPicker
        value={null}
        onChange={vi.fn()}
        engine="claude_code"
        onEngineChange={vi.fn()}
        engineRow={READY}
        onEffortChange={vi.fn()}
      />
    )

    const trigger = await screen.findByRole('button', { name: /Change either/ })
    expect(trigger).toHaveTextContent('Claude Code')
    expect(trigger).toHaveTextContent('on subscription')
  })

  it('does not treat a stale choice as the engine while the row is not ready', async () => {
    renderPicker(
      <ModelPicker
        value={null}
        onChange={vi.fn()}
        engine="claude_code"
        onEngineChange={vi.fn()}
        engineRow={NOT_READY}
      />
    )

    const trigger = await screen.findByRole('button', { name: /Change either/ })
    expect(trigger).toHaveTextContent('GPT-4o')
    expect(trigger).not.toHaveTextContent('Claude Code')
  })

  it('clears the engine when a model is chosen', async () => {
    const onChange = vi.fn()
    const onEngineChange = vi.fn()
    renderPicker(
      <ModelPicker
        value={null}
        onChange={onChange}
        engine="claude_code"
        onEngineChange={onEngineChange}
        engineRow={READY}
      />
    )
    await openMenu()
    await userEvent.click(screen.getByRole('menuitemradio', { name: /GPT-5/ }))

    expect(onChange).toHaveBeenCalledWith(2)
    expect(onEngineChange).toHaveBeenCalledWith(null)
  })

  it('has no such row without the props', async () => {
    renderPicker(<ModelPicker value={null} onChange={vi.fn()} />)
    await openMenu()

    expect(screen.queryByText(/Claude Code/)).not.toBeInTheDocument()
  })

  it('has no accessibility violations with the row open', async () => {
    const view = renderPicker(
      <ModelPicker
        value={null}
        onChange={vi.fn()}
        engine={null}
        onEngineChange={vi.fn()}
        engineRow={NOT_READY}
      />
    )
    await openMenu()

    expect(await axe(view.container)).toHaveNoViolations()
  })
})
