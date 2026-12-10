/**
 * Where the floating agent chat shows, what it remembers in this browser, and
 * the line that says which model answers.
 *
 * The visibility rule has one wrong version that costs a trader their page: a
 * launcher shown before a broker login makes agent calls that answer 401, and
 * a 401 sends the browser to the login page.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { EngineReadiness } from '@/lib/agent/engines'
import { claudeSnapshot, engineModelRow, modelRow } from '@/test/engineFixtures'
import {
  detectedEngineReason,
  modelLine,
  readConversation,
  readOpen,
  showsFloatingAgent,
  writeConversation,
  writeOpen,
} from './floatingChat'

const withBroker = { broker: 'zerodha' }

beforeEach(() => {
  localStorage.clear()
})

afterEach(() => {
  vi.restoreAllMocks()
})

describe('showsFloatingAgent', () => {
  it('hides before a broker login', () => {
    expect(showsFloatingAgent('/dashboard', { broker: null }, false)).toBe(false)
    expect(showsFloatingAgent('/dashboard', {}, false)).toBe(false)
    expect(showsFloatingAgent('/dashboard', null, false)).toBe(false)
    expect(showsFloatingAgent('/profile', { broker: null }, true)).toBe(false)
  })

  it('hides while not authenticated even when a broker is remembered', () => {
    expect(showsFloatingAgent('/dashboard', withBroker, false)).toBe(false)
  })

  it.each([
    '/agent',
    '/agent/',
    '/agent/c/3',
    '/agent/config',
    '/agent/config/engines',
    '/trading',
    '/trading/',
  ])('hides on %s, which carries a chat of its own', (path) => {
    expect(showsFloatingAgent(path, withBroker, true)).toBe(false)
  })

  it.each([
    '/dashboard',
    '/orderbook',
    '/positions',
    '/tools',
    '/agents',
    '/tradingview',
  ])('shows on %s once a broker is logged in', (path) => {
    expect(showsFloatingAgent(path, withBroker, true)).toBe(true)
  })
})

describe('the open flag', () => {
  it('starts closed in a fresh browser', () => {
    expect(readOpen()).toBe(false)
  })

  it('remembers open and closed under its own key', () => {
    writeOpen(true)
    expect(localStorage.getItem('oa-agent-float-open')).toBe('1')
    expect(readOpen()).toBe(true)

    writeOpen(false)
    expect(localStorage.getItem('oa-agent-float-open')).toBe('0')
    expect(readOpen()).toBe(false)
  })

  it('reads anything but 1 as closed', () => {
    localStorage.setItem('oa-agent-float-open', 'true')
    expect(readOpen()).toBe(false)
  })
})

describe('the remembered conversation', () => {
  it('keeps one conversation per trader', () => {
    writeConversation('trader', 7)
    writeConversation('other', 12)

    expect(localStorage.getItem('oa-agent-float-conversation:trader')).toBe('7')
    expect(localStorage.getItem('oa-agent-float-conversation:other')).toBe('12')
    expect(readConversation('trader')).toBe(7)
    expect(readConversation('other')).toBe(12)
    expect(readConversation('nobody')).toBeNull()
  })

  it('forgets the conversation when written as null', () => {
    writeConversation('trader', 7)
    writeConversation('trader', null)

    expect(localStorage.getItem('oa-agent-float-conversation:trader')).toBeNull()
    expect(readConversation('trader')).toBeNull()
  })

  it.each(['abc', '0', '-3', '2.5', ''])('reads a stored %j as no conversation', (raw) => {
    localStorage.setItem('oa-agent-float-conversation:trader', raw)
    expect(readConversation('trader')).toBeNull()
  })
})

describe('blocked storage', () => {
  beforeEach(() => {
    const blocked = () => {
      throw new DOMException('The operation is insecure.', 'SecurityError')
    }
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(blocked)
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(blocked)
    vi.spyOn(Storage.prototype, 'removeItem').mockImplementation(blocked)
  })

  it('reads as closed and no conversation instead of throwing', () => {
    expect(readOpen()).toBe(false)
    expect(readConversation('trader')).toBeNull()
  })

  it('writes nothing and throws nothing', () => {
    expect(() => writeOpen(true)).not.toThrow()
    expect(() => writeConversation('trader', 7)).not.toThrow()
    expect(() => writeConversation('trader', null)).not.toThrow()
  })
})

describe('modelLine', () => {
  const claudeRow = engineModelRow('claude_code', 'Claude Code', { id: 2 })

  function readiness(snapshot = claudeSnapshot()): EngineReadiness {
    return { engines: new Map([[snapshot.kind, snapshot]]) }
  }

  it('names the engine, its version and where it was found', () => {
    const ready = readiness(claudeSnapshot({ version: '2.1.341', path: '/usr/local/bin/claude' }))
    expect(modelLine(claudeRow, ready)).toBe(
      'Claude Code 2.1.341, detected at /usr/local/bin/claude'
    )
  })

  it('names the engine alone when its version is not known', () => {
    const ready = readiness(claudeSnapshot({ version: null, path: '/usr/local/bin/claude' }))
    expect(modelLine(claudeRow, ready)).toBe('Claude Code')
  })

  it('names the engine alone when it was not found on disk', () => {
    const ready = readiness(claudeSnapshot({ version: '2.1.341', path: null }))
    expect(modelLine(claudeRow, ready)).toBe('Claude Code')
  })

  it('names an API model by its display name', () => {
    expect(modelLine(modelRow({ display_name: 'GPT-6.1 Sol' }), null)).toBe('GPT-6.1 Sol')
  })

  it('falls back to the model name when the display name is empty', () => {
    expect(modelLine(modelRow({ display_name: '', model_name: 'gpt-6.1-sol' }), null)).toBe(
      'gpt-6.1-sol'
    )
  })

  it('says no model is picked when there is none', () => {
    expect(modelLine(null, null)).toBe('No model picked')
  })
})

describe('detectedEngineReason', () => {
  it('says nothing when no engine was found', () => {
    expect(detectedEngineReason(undefined)).toBeUndefined()
    expect(detectedEngineReason([claudeSnapshot({ installed: false, path: null })])).toBeUndefined()
  })

  it('points a found, untested engine at its safety test', () => {
    expect(
      detectedEngineReason([claudeSnapshot({ version: '2.1.341', path: '/opt/node22/bin/claude' })])
    ).toBe(
      'Claude Code 2.1.341 was found at /opt/node22/bin/claude. Run its one-time safety test in Engines, then pick it here.'
    )
  })

  it('asks a found engine that is signed out to sign in first', () => {
    expect(
      detectedEngineReason([
        claudeSnapshot({ version: '2.1.341', path: '/opt/node22/bin/claude', signed_in: false }),
      ])
    ).toBe(
      'Claude Code 2.1.341 was found at /opt/node22/bin/claude, but it is not signed in. Sign in to it from Engines, then pick it here.'
    )
  })

  it('says nothing for an engine that already passed its test', () => {
    expect(detectedEngineReason([claudeSnapshot({ confinement: 'confined' })])).toBeUndefined()
  })

  it('skips an engine that cannot run on this server', () => {
    expect(detectedEngineReason([claudeSnapshot({ available: false })])).toBeUndefined()
  })
})
