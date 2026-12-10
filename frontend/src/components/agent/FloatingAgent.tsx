/**
 * The agent chat, one press away on every page that has no chat of its own.
 *
 * The closed launcher makes no request: before a broker login the agent's
 * calls are refused and the app would send the trader to the login page. The
 * window is a separate chunk that loads on the first open.
 */

import { Bot } from 'lucide-react'
import { lazy, Suspense, useCallback, useState } from 'react'
import { useLocation } from 'react-router'
import { Button } from '@/components/ui/button'
import { readOpen, showsFloatingAgent, writeOpen } from '@/lib/agent/floatingChat'
import { useAuthStore } from '@/stores/authStore'

const FloatingAgentWindow = lazy(() =>
  import('./FloatingAgentWindow').then((module) => ({ default: module.FloatingAgentWindow }))
)

export function FloatingAgent() {
  const { isAuthenticated, user } = useAuthStore()
  const { pathname } = useLocation()
  const [open, setOpen] = useState(readOpen)

  const setOpenAndRemember = useCallback((next: boolean) => {
    writeOpen(next)
    setOpen(next)
  }, [])

  if (!showsFloatingAgent(pathname, user, isAuthenticated)) return null

  if (open) {
    return (
      <Suspense fallback={null}>
        <FloatingAgentWindow onClose={() => setOpenAndRemember(false)} />
      </Suspense>
    )
  }

  return (
    <Button
      type="button"
      size="icon"
      className="fixed right-4 bottom-20 md:bottom-6 z-40 h-12 w-12 rounded-full shadow-lg"
      onClick={() => setOpenAndRemember(true)}
      aria-label="Open agent chat"
      aria-expanded={false}
    >
      <Bot className="h-5 w-5" aria-hidden />
    </Button>
  )
}
