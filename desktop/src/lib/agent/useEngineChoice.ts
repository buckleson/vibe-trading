/**
 * Whether the next chat turn runs on Claude Code, remembered in this browser
 * beside the model choice (`useModelChoice`).
 *
 * Desktop: a Claude Code turn is a choice instead of a model, so it has its
 * own key. The choice only counts while the engines listing has answered and
 * says Claude Code is ready for chat: while the listing is loading or has
 * failed the chat runs on the API model, and a stored choice is kept (not
 * forgotten) until the listing answers. Once it answers that Claude Code is
 * not ready, the stored choice is dropped, so a turn never goes to an engine
 * that cannot answer.
 */

import { useQuery } from '@tanstack/react-query'
import { useCallback, useEffect, useState } from 'react'
import { type ClaudeCodeRow, claudeCodeRow, engineQueryKeys, getEngines } from '@/api/agentEngines'

export const ENGINE_CHOICE_KEY = 'oa-agent-engine'

export type EngineChoice = 'claude_code' | null

function readStored(): EngineChoice {
  try {
    return window.localStorage.getItem(ENGINE_CHOICE_KEY) === 'claude_code' ? 'claude_code' : null
  } catch {
    return null
  }
}

function writeStored(engine: EngineChoice): void {
  try {
    if (engine === null) window.localStorage.removeItem(ENGINE_CHOICE_KEY)
    else window.localStorage.setItem(ENGINE_CHOICE_KEY, engine)
  } catch {
    // Not remembered; the choice still applies to this page.
  }
}

/** The engine in force (null for an API model), its setter, and the row the picker shows (null until the listing answers). */
export function useEngineChoice(): [
  EngineChoice,
  (engine: EngineChoice) => void,
  ClaudeCodeRow | null,
] {
  const [chosen, setChosen] = useState<EngineChoice>(readStored)

  const { data } = useQuery({
    queryKey: engineQueryKeys.list(),
    queryFn: getEngines,
    staleTime: 30_000,
  })
  const row = data ? claudeCodeRow(data) : null

  // Only an answered listing can retire a stored choice.
  useEffect(() => {
    if (chosen === null || !data) return
    if (!row?.ready) {
      writeStored(null)
      setChosen(null)
    }
  }, [chosen, data, row?.ready])

  // Another tab, or the other page open beside this one, choosing.
  useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (event.key === ENGINE_CHOICE_KEY) setChosen(readStored())
    }
    window.addEventListener('storage', onStorage)
    return () => window.removeEventListener('storage', onStorage)
  }, [])

  const choose = useCallback((engine: EngineChoice) => {
    writeStored(engine)
    setChosen(engine)
  }, [])

  return [row?.ready ? chosen : null, choose, row]
}
