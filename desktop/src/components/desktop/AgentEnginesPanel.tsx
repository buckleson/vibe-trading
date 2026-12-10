/**
 * Desktop: the Engines section of Agent settings, detection only.
 *
 * Shows whether Claude Code is installed, which version and where, and
 * whether it is signed in, from the web's own `GET /agent/api/engines`.
 * Chatting through an engine arrives with the web's Agent engines in 1.0.13,
 * where the web's EnginesPanel replaces this one.
 *
 * A sign-in the program could not report (`signed_in: null`) is said as such,
 * never as signed out: the page fails closed on a value it cannot read.
 */

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { agentErrorMessage } from '@/api/agent'
import {
  type EngineSnapshot,
  engineQueryKeys,
  getEngines,
  refreshEngines,
} from '@/api/agentEngines'
import { Alert, AlertDescription } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import { showToast } from '@/utils/toast'

const CHAT_SENTENCE =
  "Choose Claude Code in a chat's model menu. Every order it asks for waits for your approval, and goes where the Sandbox switch was when your message was sent."

const POLL_MS = 2000

async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text)
    showToast.success('Copied to clipboard')
  } catch {
    showToast.error('Copy failed. Select the text and copy it manually.')
  }
}

function signInStatus(engine: EngineSnapshot): string {
  if (engine.signed_in === true) {
    return engine.sign_in_method === 'api_key'
      ? 'Signed in with an API key'
      : 'Signed in (subscription)'
  }
  if (engine.signed_in === false) return 'Not signed in'
  return `HyperTrade could not tell whether ${engine.title} is signed in`
}

function CommandBox({ label, command }: { label: string; command: string }) {
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between">
        <span className="text-sm font-medium">{label}</span>
        <Button size="sm" variant="outline" onClick={() => copy(command)}>
          Copy
        </Button>
      </div>
      <pre className="overflow-x-auto rounded bg-muted p-2 font-mono text-xs">{command}</pre>
    </div>
  )
}

function EngineCard({ engine }: { engine: EngineSnapshot }) {
  return (
    <div className="space-y-3 rounded-lg border border-border p-4">
      <div className="flex flex-wrap items-baseline gap-2">
        <h3 className="text-sm font-semibold">{engine.title}</h3>
        {engine.installed && engine.version ? (
          <span className="text-sm text-muted-foreground">{engine.version}</span>
        ) : null}
      </div>

      {engine.installed ? (
        <>
          {engine.path ? (
            <code className="block break-all font-mono text-xs">{engine.path}</code>
          ) : null}
          <p className="text-sm">{signInStatus(engine)}</p>
          {engine.signed_in === null && engine.reason ? (
            <p className="text-sm text-muted-foreground">{engine.reason}</p>
          ) : null}
          {engine.needs_update && engine.reason ? (
            <p className="text-sm text-muted-foreground">{engine.reason}</p>
          ) : null}
          {engine.signed_in === false && engine.sign_in_command ? (
            <CommandBox label="Sign in from a terminal" command={engine.sign_in_command} />
          ) : null}
          <p className="text-sm text-muted-foreground">{CHAT_SENTENCE}</p>
        </>
      ) : (
        <>
          <p className="text-sm">{engine.title} was not found on this computer.</p>
          {engine.reason ? <p className="text-sm text-muted-foreground">{engine.reason}</p> : null}
          {engine.install_command ? (
            <CommandBox label="Install it from a terminal" command={engine.install_command} />
          ) : null}
          {engine.docs_url ? (
            <a
              className="text-sm underline"
              href={engine.docs_url}
              target="_blank"
              rel="noreferrer noopener"
            >
              {engine.title} install page
            </a>
          ) : null}
        </>
      )}
    </div>
  )
}

export function AgentEnginesPanel() {
  const queryClient = useQueryClient()
  const listing = useQuery({
    queryKey: engineQueryKeys.list(),
    queryFn: getEngines,
    refetchInterval: (query) => (query.state.data?.refreshing === true ? POLL_MS : false),
  })
  const recheck = useMutation({
    mutationFn: refreshEngines,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: engineQueryKeys.list() }),
    onError: (cause) =>
      showToast.error(agentErrorMessage(cause, 'Could not start the check. Try again.')),
  })
  const checking = recheck.isPending || listing.data?.refreshing === true

  return (
    <section className="space-y-4">
      <div className="flex items-center justify-between gap-3">
        <h2 className="text-lg font-semibold">Engines</h2>
        <Button size="sm" variant="outline" disabled={checking} onClick={() => recheck.mutate()}>
          {checking ? 'Checking' : 'Re-check'}
        </Button>
      </div>
      {listing.isPending ? <Skeleton className="h-24 w-full" /> : null}
      {listing.isError ? (
        <Alert variant="destructive">
          <AlertDescription>
            {agentErrorMessage(
              listing.error,
              'HyperTrade could not read the list of engines. Press Re-check to try again.'
            )}
          </AlertDescription>
        </Alert>
      ) : null}
      {listing.data?.engines.map((engine) => (
        <EngineCard key={engine.kind} engine={engine} />
      ))}
    </section>
  )
}
