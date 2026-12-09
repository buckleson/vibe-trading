import { cn } from '@/lib/utils'

/**
 * The HyperTrade logo: a plain text wordmark drawn with theme tokens. It is the
 * single place the product name renders as a logo, so real Buckleson / HyperOx
 * artwork is a one-file swap.
 */
export function Wordmark({ className }: { className?: string }) {
  return (
    <span className={cn('font-semibold tracking-tight text-foreground', className)}>
      HyperTrade
    </span>
  )
}
