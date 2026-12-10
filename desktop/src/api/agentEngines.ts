/**
 * Wire contract for the engine routes under `/agent/api/engines`.
 *
 * Desktop: the types below are carried over from the web's
 * `frontend/src/api/agentEngines.ts` word for word, and the two routes this
 * release serves send the web's shape, so the web's panel can replace the
 * desktop's by diff. Only the detection half exists here: `getEngines` and
 * `refreshEngines`. The remaining routes (settings, models, sign-in, sign-out
 * and the safety test) arrive with the web's Agent engines in 1.0.13.
 *
 * | Call           | Route                                   | Body | `data`               |
 * | -------------- | --------------------------------------- | ---- | -------------------- |
 * | getEngines     | GET    /agent/api/engines               |      | EnginesListing       |
 * | refreshEngines | POST   /agent/api/engines/refresh (202) | `{}` | `{refreshing: true}` |
 *
 * Both are session authenticated and CSRF checked, and answer the agent
 * envelope: `{status: 'success', data}` on success, `{status: 'error',
 * message}` on failure, where `message` is a sentence written for the trader.
 *
 * Security invariants of this contract:
 *
 * - No field carries a token, a credential, or anything read from a CLI's own
 *   files. Sign-in state is the CLI's own answer to its status command.
 * - Every command string is text for the operator to run in their own
 *   terminal. HyperTrade never installs or wraps a CLI.
 */

import { AGENT_API_BASE } from '@/lib/agent/stream'
import { agentQueryKeys } from './agent'
import { webClient } from './client'

/** The engines this release serves. */
export type EngineKind = 'claude_code' | 'codex' | 'grok'

/**
 * How the operator signs an engine's CLI in.
 *
 * - `terminal`: OpenAlgo shows the command; the operator runs it. Claude Code
 *   is always this kind.
 * - `device`: OpenAlgo starts the vendor CLI's own device login and shows only
 *   the vendor's link and code.
 * - `acp_browser`, `pasted_code`, `none`: later engines.
 */
export type EngineSignInKind = 'terminal' | 'device' | 'acp_browser' | 'pasted_code' | 'none'

/** Whether the exact installed program passed the confinement Test. */
export type EngineConfinement = 'untested' | 'confined' | 'cannot_confine'

/**
 * How the CLI says it is signed in. `api_key` means what it runs is billed to
 * that API account, never to a subscription.
 */
export type EngineSignInMethod = 'subscription' | 'api_key'

/**
 * The shell every shown command is written for: PowerShell on Windows (the
 * call operator form), a POSIX shell elsewhere.
 */
export type EngineCommandShell = 'powershell' | 'sh'

/** The account the server process runs as, when that is not the person at the keyboard. */
export interface EngineRunAs {
  user: string
  home: string
}

/** One model an engine can run. */
export interface EngineModel {
  /** What the engine's program takes as its model. */
  id: string
  /** Plain-text name, shown as is. */
  label: string
}

/**
 * Who listed an engine's models.
 *
 * - `cli`: the program itself, for the account it is signed in to (Codex).
 * - `openalgo`: OpenAlgo's own list, for a program that cannot list its
 *   models (Claude Code, Grok Build). The account's plan decides which of
 *   them it can use.
 */
export type EngineModelSource = 'cli' | 'openalgo'

export interface EngineModelList {
  source: EngineModelSource
  /** The model the program uses when none is chosen, when it said which; one of `options`. */
  default: string | null
  options: EngineModel[]
}

/** One engine as discovery last saw it. */
export interface EngineSnapshot {
  kind: EngineKind
  /** Plain-text name, shown as is. */
  title: string
  /** False when the engine cannot run on this server at all (Grok Build on Windows, the Docker image). */
  available: boolean
  /** The sentence shown when `available` is false. */
  unavailable_reason: string | null
  /** A program was found, by the search or at `cli_path`. */
  installed: boolean
  /** Absolute path of the program a turn would run. */
  path: string | null
  /** Every copy the search found, in search order. */
  candidates: string[]
  /** The operator's path override, or null for the automatic search. */
  cli_path: string | null
  /** Null when the program was found but did not answer `--version` as this CLI. */
  version: string | null
  /** True when the installed version is below the engine's floor. */
  needs_update: boolean
  /** The CLI's own answer; null when it could not be asked or does not report. */
  signed_in: boolean | null
  /** The account the CLI reported, for display only. */
  account: string | null
  /** How the CLI is signed in, as it reported it; null unless `signed_in` is true. */
  sign_in_method: EngineSignInMethod | null
  /**
   * `confined` once the program passed the safety test. Turning the engine on,
   * and every turn, also check that the program has not changed since.
   */
  confinement: EngineConfinement
  /**
   * True when the program passed the safety test but is not the program
   * found now. `confinement` then reads `untested`, and the next turn is
   * refused as changed since its test. False when the server does not say.
   */
  changed_since_test: boolean
  /**
   * Why the engine cannot be confined: the sentence saved with
   * `cannot_confine` by a failed safety test or a reply that was stopped.
   * Null otherwise.
   */
  confinement_reason: string | null
  /**
   * True when the engine's launch cannot keep the operator's personal
   * instructions file out of its chats. False when the server does not say.
   */
  loads_personal_instructions: boolean
  /** A trader-facing sentence about whatever is not right, or null. */
  reason: string | null
  /** The vendor's install command, complete and copyable, or null when there is none. */
  install_command: string | null
  sign_in_kind: EngineSignInKind
  /**
   * The command to sign in from a terminal, complete and copyable: the
   * absolute resolved path, with the `sudo -u <user> env HOME=<home>` prefix
   * when the server runs as another user.
   */
  sign_in_command: string | null
  /** The sign-out route runs the CLI's own sign-out for this engine. */
  can_sign_out: boolean
  /**
   * Hosts the engine's sign-in link may point at. The page shows a link only
   * when it is https on one of these hosts or a subdomain of one.
   */
  link_hosts: string[]
  /** The vendor's install page. */
  docs_url: string | null
  /** The engine's models, or null when there is no list. */
  models: EngineModelList | null
  /** Why an installed engine has no list (signed out, no answer), or null. */
  models_note: string | null
  /** Unix seconds of the last probe; null before the first one finishes. */
  checked_at: number | null
  /** Turned on for chats (`ag_engine.enabled`); false when the engine has no row. */
  enabled: boolean
}

export interface EnginesListing {
  engines: EngineSnapshot[]
  /** A refresh is running; the page polls until it is false. */
  refreshing: boolean
  run_as: EngineRunAs | null
  command_shell: EngineCommandShell
}

const ENGINES_BASE = '/agent/api/engines'

function readSnapshot(engine: EngineSnapshot): EngineSnapshot {
  const confinementReason = engine.confinement_reason
  return {
    ...engine,
    enabled: engine.enabled === true,
    changed_since_test: engine.changed_since_test === true,
    confinement_reason:
      typeof confinementReason === 'string' && confinementReason.trim() ? confinementReason : null,
    loads_personal_instructions: engine.loads_personal_instructions === true,
  }
}

export async function getEngines(): Promise<EnginesListing> {
  const response = await webClient.get<{ data: EnginesListing }>(ENGINES_BASE)
  const listing = response.data?.data
  // Desktop: an answer without its listing is a failed read, never "no
  // engines", so the panel says it could not check instead of showing nothing.
  if (!listing || !Array.isArray(listing.engines)) {
    throw new Error('HyperTrade could not read which engines are installed. Try Re-check.')
  }
  return {
    engines: listing.engines.map(readSnapshot),
    refreshing: listing?.refreshing === true,
    run_as: listing?.run_as ?? null,
    command_shell: listing?.command_shell === 'powershell' ? 'powershell' : 'sh',
  }
}

export async function refreshEngines(): Promise<void> {
  await webClient.post(`${ENGINES_BASE}/refresh`, {})
}

export type EngineRequestDecision = 'allow' | 'deny'

/**
 * Answer a parked order or action from Claude Code. No stream opens: the
 * chat's own stream, still running, carries the outcome back as an
 * `engine_request_resolved` frame. A 404 or 409 means the request is no
 * longer waiting; the caller says so.
 */
export async function answerEngineRequest(
  runId: string,
  requestId: string,
  decision: EngineRequestDecision,
  note?: string
): Promise<void> {
  await webClient.post(
    `${AGENT_API_BASE}/chat/${encodeURIComponent(runId)}/requests/${encodeURIComponent(requestId)}`,
    note ? { decision, note } : { decision }
  )
}

/** Claude Code as the model menu shows it: selectable only when the listing says it is ready for chat. */
export interface ClaudeCodeRow {
  ready: boolean
  /** The sentence for why it cannot be chosen; null when it is ready. */
  reason: string | null
  label: string
  method: EngineSignInMethod | null
}

const NOT_READY = 'Claude Code is not ready for chat. Open Agent settings, Engines.'

/**
 * Null while the listing has not answered, or has no Claude Code row: nothing
 * is offered then, so a read that failed is never taken as "ready". `enabled`
 * on the listing means ready for chat; its `reason` says why not.
 */
export function claudeCodeRow(listing: EnginesListing | null | undefined): ClaudeCodeRow | null {
  const snapshot = listing?.engines.find((engine) => engine.kind === 'claude_code')
  if (!snapshot) return null
  const ready = snapshot.available && snapshot.enabled === true
  const method = snapshot.sign_in_method
  return {
    ready,
    reason: ready ? null : snapshot.reason || snapshot.unavailable_reason || NOT_READY,
    label: method === 'api_key' ? 'Claude Code (API key)' : 'Claude Code (your subscription)',
    method,
  }
}

export const engineQueryKeys = {
  list: () => [...agentQueryKeys.all, 'engines'] as const,
}
