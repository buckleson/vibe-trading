/**
 * The floating agent chat window.
 *
 * It is the `chat` surface, so engines answer here as they do on `/agent`, a
 * turn keeps running when the window is closed, and an approval waiting on a
 * conversation shows up again when it is reopened. The thread, the approval
 * cards and the box are the components `/agent` and the chart panel render.
 */

import { useQuery } from '@tanstack/react-query'
import { AlertCircle, ExternalLink, SquarePen, X } from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'
import { Link, useNavigate } from 'react-router'
import {
  agentQueryKeys,
  getConversation,
  getSettings,
  listModels,
  type ReasoningEffort,
  setConversationModel,
} from '@/api/agent'
import { AgentSetupGate, useAgentConfigured } from '@/components/agent/AgentSetupGate'
import { Composer, type ComposerTurn } from '@/components/agent/Composer'
import { Message } from '@/components/agent/Message'
import { ModelPicker } from '@/components/agent/ModelPicker'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import {
  conversationPin,
  engineKindOf,
  useEngineReadiness,
  useEngineSetupReason,
} from '@/lib/agent/engines'
import {
  detectedEngineReason,
  modelLine,
  readConversation,
  writeConversation,
} from '@/lib/agent/floatingChat'
import { hydrateMessages } from '@/lib/agent/hydrate'
import { useAgentStream } from '@/lib/agent/useAgentStream'
import { useModelChoice } from '@/lib/agent/useModelChoice'
import { useThreadEngine } from '@/lib/agent/useThreadEngine'
import { usePinNewestQuestion } from '@/lib/agent/useThreadScroll'
import { cn } from '@/lib/utils'
import { useAuthStore } from '@/stores/authStore'
import { useThemeStore } from '@/stores/themeStore'

export interface FloatingAgentWindowProps {
  onClose: () => void
}

export function FloatingAgentWindow({ onClose }: FloatingAgentWindowProps) {
  const navigate = useNavigate()
  const username = useAuthStore((state) => state.user?.username ?? '')
  const appMode = useThemeStore((state) => state.appMode)
  const { configured, loading, defaultModelId } = useAgentConfigured()
  const threadRef = useRef<HTMLDivElement>(null)

  const [choice, setChoice] = useModelChoice()
  const [chatModel, setChatModel] = useState<number | null>(null)
  const [effort, setEffort] = useState<ReasoningEffort>('off')
  const [modelError, setModelError] = useState<string | null>(null)
  const modelId = chatModel ?? choice

  const settings = useQuery({
    queryKey: agentQueryKeys.settings(),
    queryFn: getSettings,
    staleTime: 30_000,
  })
  const tradingEnabled = settings.data?.data.trading_enabled ?? false
  const showUsage = settings.data?.data.show_usage ?? false

  const threadEngine = useThreadEngine(modelId)
  const {
    messages,
    running,
    error,
    conversationId,
    send,
    stop,
    rejoin,
    confirm,
    reset,
    setConversation,
  } = useAgentStream({
    surface: 'chat',
    modelId,
    reasoningEffort: effort === 'off' ? null : effort,
    tradingEnabled,
    onFrame: (frame) => {
      if (frame.type === 'start') threadEngine.noteTurnStarted()
    },
  })

  usePinNewestQuestion(threadRef, messages)

  const models = useQuery({
    queryKey: agentQueryKeys.models(),
    queryFn: listModels,
    staleTime: 60_000,
  }).data
  const pinnedKind = threadEngine.kind
  const shownRow =
    (pinnedKind
      ? models?.find((model) => model.enabled && engineKindOf(model) === pinnedKind)
      : undefined) ??
    (modelId === null ? undefined : models?.find((model) => model.id === modelId)) ??
    models?.find((model) => model.is_default) ??
    null
  const readiness = useEngineReadiness(shownRow !== null && engineKindOf(shownRow) !== null)
  const line = modelLine(shownRow, readiness)

  const engineReason = useEngineSetupReason(!loading && !configured)
  const foundEngines = useEngineReadiness(!loading && !configured)
  const setupReason =
    engineReason ??
    detectedEngineReason(foundEngines ? [...foundEngines.engines.values()] : undefined)

  // The conversation is remembered per trader, so a reload or a visit to
  // another page picks the same one up. Only a named conversation is written:
  // the window mounts with none, and writing that would erase the one the
  // restore below is about to read. New conversation clears it explicitly.
  useEffect(() => {
    if (conversationId !== null) writeConversation(username, conversationId)
  }, [username, conversationId])

  // Restores the remembered conversation once, and rejoins its answer when
  // the server is still writing one.
  const restored = useRef(false)
  useEffect(() => {
    if (restored.current) return
    restored.current = true
    const id = readConversation(username)
    if (id === null) return
    getConversation(id)
      .then((detail) => {
        setConversation(id, hydrateMessages(detail.messages))
        threadEngine.setKind(detail.conversation.engine_kind ?? null)
        setChatModel(detail.conversation.model_id ?? null)
        if (detail.conversation.running) void rejoin()
      })
      .catch(() => writeConversation(username, null))
  }, [username, setConversation, threadEngine.setKind, rejoin])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [onClose])

  const handleModelChange = useCallback(
    (next: number | null) => {
      setModelError(null)
      // An open conversation moves on the server first: showing a model the
      // server did not take would claim the next answer comes from it.
      if (conversationId === null) {
        setChoice(next)
        setChatModel(next)
        return
      }
      setConversationModel(conversationId, next)
        .then((row) => {
          setChoice(next)
          setChatModel(row.model_id)
        })
        .catch((cause: unknown) => setModelError(modelChangeMessage(cause)))
    },
    [conversationId, setChoice]
  )

  const handleNew = useCallback(() => {
    reset()
    setChatModel(null)
    threadEngine.setKind(null)
    writeConversation(username, null)
  }, [reset, threadEngine.setKind, username])

  const handleSend = useCallback(
    (text: string, turn: ComposerTurn) => void send(text, turn),
    [send]
  )
  const handleStop = useCallback(() => void stop(), [stop])
  const handleConfirm = useCallback(
    (decisions: Record<string, boolean>) => void confirm(decisions),
    [confirm]
  )

  const pickPrompt = configured && defaultModelId === null && modelId === null

  return (
    <div
      role="dialog"
      aria-label="Agent chat"
      className="fixed right-4 bottom-20 md:bottom-6 z-40 flex flex-col w-[420px] h-[620px] max-w-[calc(100vw-2rem)] max-h-[calc(100dvh-7rem)] rounded-xl border bg-background shadow-xl overflow-hidden"
    >
      <div className="shrink-0 space-y-1.5 border-b border-border px-3 py-2">
        <div className="flex items-center gap-2">
          <span className="min-w-0 flex-1 truncate text-[13px] font-medium">Agent</span>
          <Badge
            variant={appMode === 'live' ? 'default' : 'secondary'}
            className={cn(
              'h-6 px-2 text-[11px]',
              appMode === 'analyzer' && 'bg-purple-500 hover:bg-purple-600 text-white'
            )}
            title="Switch Live or Sandbox in the top bar"
          >
            {appMode === 'analyzer' ? 'Sandbox' : 'Live'}
          </Badge>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="h-8 w-8 shrink-0 text-muted-foreground hover:text-foreground"
            onClick={handleNew}
            disabled={running}
            aria-label="New conversation"
            title="New conversation"
          >
            <SquarePen className="h-4 w-4" aria-hidden />
          </Button>
          <Button
            asChild
            variant="ghost"
            size="icon"
            className="h-8 w-8 shrink-0 text-muted-foreground hover:text-foreground"
          >
            <Link
              to={conversationId === null ? '/agent' : `/agent/c/${conversationId}`}
              aria-label="Open full page"
              title="Open full page"
            >
              <ExternalLink className="h-4 w-4" aria-hidden />
            </Link>
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            className="h-8 w-8 shrink-0 text-muted-foreground hover:text-foreground"
            onClick={onClose}
            aria-label="Close agent chat"
            title="Close"
          >
            <X className="h-4 w-4" aria-hidden />
          </Button>
        </div>
        <div className="flex items-center gap-2">
          <span className="min-w-0 flex-1 truncate text-xs text-muted-foreground" title={line}>
            {line}
          </span>
          <ModelPicker
            variant="pill"
            value={modelId}
            onChange={handleModelChange}
            effort={effort}
            onEffortChange={setEffort}
            disabled={running}
            pin={conversationPin(threadEngine.kind, messages.length > 0)}
            onManage={() => navigate('/agent/config/models')}
          />
        </div>
      </div>

      {!loading && !configured ? (
        <AgentSetupGate compact to="/agent/config/engines" reason={setupReason} />
      ) : (
        <>
          <div
            ref={threadRef}
            className="relative min-h-0 flex-1 overflow-x-hidden overflow-y-auto"
          >
            {messages.length === 0 ? (
              <div className="flex h-full flex-col items-center justify-center gap-2 px-5 text-center">
                <p className="text-xs leading-relaxed text-muted-foreground">
                  {pickPrompt
                    ? 'Pick an engine or a model above to start.'
                    : tradingEnabled
                      ? 'Orders you ask for wait for your approval here before they are placed.'
                      : 'Trading is off in the agent settings, so it places no orders.'}
                </p>
              </div>
            ) : (
              <div className="space-y-5 px-3 py-3">
                {messages.map((message) => (
                  <Message
                    key={message.id}
                    message={message}
                    busy={running}
                    showUsage={showUsage}
                    onConfirm={handleConfirm}
                  />
                ))}
                <div className="h-[40vh]" aria-hidden />
              </div>
            )}
          </div>

          {!pickPrompt && (
            <div className="shrink-0 space-y-2 border-t border-border px-3 py-2.5">
              {modelError && (
                <Alert variant="destructive" className="py-2">
                  <AlertCircle className="h-4 w-4" aria-hidden />
                  <AlertDescription className="text-xs">{modelError}</AlertDescription>
                </Alert>
              )}
              {error && (
                <Alert variant="destructive" className="py-2">
                  <AlertCircle className="h-4 w-4" aria-hidden />
                  <AlertDescription className="text-xs">{error}</AlertDescription>
                </Alert>
              )}
              <Composer
                onSend={handleSend}
                onStop={handleStop}
                running={running}
                placeholder="Ask the agent"
                modelId={modelId}
                canOrder={tradingEnabled}
              />
            </div>
          )}
        </>
      )}
    </div>
  )
}

/** The server's own sentence, else a plain one: never a transport status code. */
function modelChangeMessage(cause: unknown): string {
  const message = (cause as { response?: { data?: { message?: unknown } } } | null)?.response?.data
    ?.message
  return typeof message === 'string' && message.trim()
    ? message
    : "Could not change this chat's model. The answer keeps its current model; try again."
}
