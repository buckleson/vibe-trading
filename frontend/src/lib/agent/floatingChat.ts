/**
 * Pure helpers for the floating agent chat: where it shows, what it remembers
 * in this browser, and the one line that says which model answers.
 */

import type { AgentModel } from '@/api/agent'
import type { EngineSnapshot } from '@/api/agentEngines'
import { type EngineReadiness, engineKindOf, isEngineModel } from '@/lib/agent/engines'

const OPEN_KEY = 'oa-agent-float-open'
const CONVERSATION_KEY = 'oa-agent-float-conversation'

/**
 * Whether the floating chat shows on this page.
 *
 * A trader with no broker login sees nothing, because the agent's own calls
 * would be refused and send them to the login page. The agent's own pages and
 * the chart terminal carry a chat of their own.
 */
export function showsFloatingAgent(
  pathname: string,
  user: { broker?: string | null } | null | undefined,
  isAuthenticated: boolean
): boolean {
  if (!isAuthenticated || !user?.broker) return false
  const onOwnSurface = (prefix: string) => pathname === prefix || pathname.startsWith(`${prefix}/`)
  return !onOwnSurface('/agent') && !onOwnSurface('/trading')
}

export function readOpen(): boolean {
  try {
    return window.localStorage.getItem(OPEN_KEY) === '1'
  } catch {
    return false
  }
}

export function writeOpen(open: boolean): void {
  try {
    window.localStorage.setItem(OPEN_KEY, open ? '1' : '0')
  } catch {
    // Not remembered; the window still opens and closes on this page.
  }
}

/** The conversation this trader last had open in the floating chat, or null. */
export function readConversation(username: string): number | null {
  try {
    const raw = window.localStorage.getItem(`${CONVERSATION_KEY}:${username}`)
    if (!raw) return null
    const id = Number(raw)
    return Number.isInteger(id) && id > 0 ? id : null
  } catch {
    return null
  }
}

export function writeConversation(username: string, id: number | null): void {
  try {
    const key = `${CONVERSATION_KEY}:${username}`
    if (id === null) window.localStorage.removeItem(key)
    else window.localStorage.setItem(key, String(id))
  } catch {
    // Not remembered; the conversation still continues on this page.
  }
}

type ModelLineRow = Pick<AgentModel, 'provider_kind' | 'model_name' | 'display_name'>

/** Which model answers, in words: the engine and where it was found, or the model's name. */
export function modelLine(
  row: ModelLineRow | null | undefined,
  readiness: EngineReadiness
): string {
  if (!row) return 'No model picked'
  if (!isEngineModel(row)) return row.display_name || row.model_name
  const kind = engineKindOf(row)
  const engine = kind === null ? undefined : readiness?.engines.get(kind)
  if (!engine) return row.display_name || row.model_name
  if (!engine.version || !engine.path) return engine.title
  return `${engine.title} ${engine.version}, detected at ${engine.path}`
}

/**
 * What to say when nothing answers yet but a CLI was found on this computer.
 * Without it a trader with Claude Code installed is told to add an API key,
 * which sends them the wrong way: the engine needs only its one-time safety test.
 */
export function detectedEngineReason(
  engines: readonly EngineSnapshot[] | undefined
): string | undefined {
  const found = engines?.find((engine) => engine.available && engine.installed && engine.path)
  if (!found) return undefined
  const name = found.version ? `${found.title} ${found.version}` : found.title
  if (found.signed_in === false) {
    return `${name} was found at ${found.path}, but it is not signed in. Sign in to it from Engines, then pick it here.`
  }
  if (found.confinement !== 'confined') {
    return `${name} was found at ${found.path}. Run its one-time safety test in Engines, then pick it here.`
  }
  return undefined
}
