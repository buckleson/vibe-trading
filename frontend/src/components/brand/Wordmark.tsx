import { cn } from '@/lib/utils'

interface WordmarkProps {
  className?: string
  /** Show the "by Buckleson / HyperOx" byline under the name. */
  byline?: boolean
}

/**
 * The one place the HyperTrade brand is drawn. It is plain text styled with the
 * theme tokens; when real logo files arrive, swap this component's body and
 * every screen follows.
 */
export function Wordmark({ className, byline = false }: WordmarkProps) {
  return (
    <span className={cn('inline-flex flex-col leading-tight', className)}>
      <span className="font-semibold tracking-tight text-foreground">HyperTrade</span>
      {byline && (
        <span className="text-[0.6em] font-normal text-muted-foreground">
          by Buckleson / HyperOx
        </span>
      )}
    </span>
  )
}

export default Wordmark
