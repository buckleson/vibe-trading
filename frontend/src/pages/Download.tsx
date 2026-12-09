import { Apple, Download as DownloadIcon, ExternalLink, Monitor } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@/components/ui/table'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'

type Platform = 'windows' | 'mac' | 'linux'

interface DownloadItem {
  platform: string
  url: string
  label: string
}

interface ExplainerSection {
  title: string
  items: ReactNode[]
}

interface Product {
  id: string
  name: string
  version: string
  license: string
  description: ReactNode
  releaseUrl: string
  checksumsUrl?: string
  /** Installers per operating system, shown as tabs. */
  downloads?: Record<Platform, DownloadItem[]>
  /** A single download that is not tied to one operating system. */
  files?: DownloadItem[]
  sections: ExplainerSection[]
  requirements?: ReactNode[]
  installSteps?: ReactNode[]
  notes?: ReactNode[]
}

function Code({ children }: { children: ReactNode }) {
  return (
    <code className="rounded bg-muted px-1 py-0.5 font-mono text-xs text-foreground">
      {children}
    </code>
  )
}

function ExternalTextLink({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      className="text-primary underline-offset-4 hover:underline"
    >
      {children}
    </a>
  )
}

const DESKTOP_VERSION = '1.0.12'
const desktopBase = `https://github.com/buckleson/vibe-trading/releases/download/v${DESKTOP_VERSION}`
const desktopFile = (suffix: string) =>
  `${desktopBase}/HyperTrade_${DESKTOP_VERSION}_${suffix}`

const products: Product[] = [
  {
    id: 'hypertrade-desktop',
    name: 'HyperTrade Desktop',
    version: DESKTOP_VERSION,
    license: 'AGPL-3.0',
    description:
      'HyperTrade on your own computer. Install, sign in, connect your broker and trade. There is no server to set up, no Python to install and no .env file: every setting and credential is entered inside the app.',
    releaseUrl: `https://github.com/buckleson/vibe-trading/releases/tag/v${DESKTOP_VERSION}`,
    checksumsUrl: `${desktopBase}/SHA256SUMS.txt`,
    downloads: {
      windows: [
        {
          platform: 'Windows 10 / 11 (x64)',
          url: desktopFile('x64-setup.exe'),
          label: 'Download EXE',
        },
      ],
      mac: [
        {
          platform: 'macOS Apple Silicon (M1 and later)',
          url: desktopFile('aarch64.dmg'),
          label: 'Download DMG',
        },
        {
          platform: 'macOS Intel',
          url: desktopFile('x64.dmg'),
          label: 'Download DMG',
        },
      ],
      linux: [
        {
          platform: 'Ubuntu / Debian x64',
          url: desktopFile('amd64.deb'),
          label: 'Download DEB',
        },
        {
          platform: 'AppImage x64',
          url: desktopFile('amd64.AppImage'),
          label: 'Download AppImage',
        },
        {
          platform: 'Ubuntu / Debian ARM64',
          url: desktopFile('arm64.deb'),
          label: 'Download DEB',
        },
        {
          platform: 'AppImage ARM64',
          url: desktopFile('aarch64.AppImage'),
          label: 'Download AppImage',
        },
      ],
    },
    sections: [
      {
        title: 'Works like HyperTrade web',
        items: [
          'The same screens, REST API and market data WebSocket, on the same addresses (127.0.0.1:5000 and 8765).',
          'Connects to all 38 brokers of HyperTrade web, Delta Exchange for crypto among them.',
          'TradingView, Amibroker, Excel, the Python SDK and MCP clients connect to it unchanged.',
        ],
      },
      {
        title: 'Built in',
        items: [
          'Strategy module with stop, target and trailing stop rules.',
          'Flow, the no-code workflow builder, new in 1.0.5.',
          'Charting terminal and scalping terminal.',
          'Options tools: option chain, Greeks, OI tracker, strategy builder and more.',
          'Sandbox mode (analyzer mode) for trying a strategy without real orders.',
        ],
      },
      {
        title: 'Safety',
        items: [
          'Broker credentials and keys are stored encrypted, with a key locked by your HyperTrade password.',
          'Updates are signed and checked before they install.',
          'Free and open source.',
        ],
      },
    ],
    notes: [
      'The installers are not code-signed yet, so Windows and macOS show a warning the first time the app is opened.',
      <>
        On an Apple Silicon Mac, if macOS says the app &quot;is damaged and can&apos;t be
        opened&quot;, the file is not damaged: the app is not yet notarized by Apple. Do not move it
        to the Trash. In Terminal, run{' '}
        <Code>xattr -dr com.apple.quarantine &quot;/Applications/HyperTrade.app&quot;</Code>{' '}
        and open the app again.{' '}
        <ExternalTextLink href="https://github.com/buckleson/vibe-trading">
          Step by step guide
        </ExternalTextLink>
        .
      </>,
      'Python Strategies stay on HyperTrade web.',
      'Already installed? HyperTrade Desktop offers new versions as an in-app update.',
    ],
  },
]

const platformOrder: Platform[] = ['windows', 'mac', 'linux']

function detectPlatform(): Platform {
  if (typeof navigator === 'undefined') return 'windows'
  const ua = navigator.userAgent.toLowerCase()
  if (ua.includes('mac')) return 'mac'
  if (ua.includes('linux') && !ua.includes('android')) return 'linux'
  return 'windows'
}

function PlatformLabel({ platform }: { platform: Platform }) {
  if (platform === 'mac') {
    return (
      <>
        <Apple className="h-4 w-4" />
        macOS
      </>
    )
  }
  if (platform === 'linux') {
    return (
      <>
        <svg className="h-4 w-4" fill="currentColor" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm0 18a8 8 0 1 1 0-16 8 8 0 0 1 0 16z" />
        </svg>
        Linux
      </>
    )
  }
  return (
    <>
      <Monitor className="h-4 w-4" />
      Windows
    </>
  )
}

function DownloadTable({ items, version }: { items: DownloadItem[]; version: string }) {
  return (
    <div className="rounded-md border">
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead>Platform</TableHead>
            <TableHead className="hidden sm:table-cell">Version</TableHead>
            <TableHead className="text-right">Download</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {items.map((item) => (
            <TableRow key={item.url}>
              <TableCell className="whitespace-normal font-medium">{item.platform}</TableCell>
              <TableCell className="hidden sm:table-cell">v{version}</TableCell>
              <TableCell className="w-px text-right">
                <Button size="sm" asChild>
                  <a href={item.url} target="_blank" rel="noopener noreferrer">
                    <DownloadIcon className="mr-2 h-4 w-4" />
                    {item.label}
                  </a>
                </Button>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </div>
  )
}

function ListBlock({
  title,
  items,
  ordered,
}: {
  title: string
  items: ReactNode[]
  ordered?: boolean
}) {
  const ListTag = ordered ? 'ol' : 'ul'
  return (
    <div className="space-y-2">
      <h3 className="text-sm font-semibold">{title}</h3>
      <ListTag
        className={`space-y-1.5 pl-5 text-sm text-muted-foreground ${ordered ? 'list-decimal' : 'list-disc'}`}
      >
        {items.map((item, index) => (
          // react-doctor-disable-next-line react-doctor/no-array-index-as-key -- the items are fixed text from the product definitions, never reordered or edited, and an ordered list's steps are identified by their position
          <li key={index}>{item}</li>
        ))}
      </ListTag>
    </div>
  )
}

function ProductDownloads({ product }: { product: Product }) {
  const [selectedPlatform, setSelectedPlatform] = useState<Platform>(detectPlatform)

  return (
    <Card id={product.id} className="scroll-mt-24">
      <CardHeader>
        <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
          <div className="space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <CardTitle className="text-2xl">{product.name}</CardTitle>
              <Badge variant="secondary">v{product.version}</Badge>
              <Badge variant="outline">{product.license}</Badge>
            </div>
            <CardDescription>{product.description}</CardDescription>
          </div>
          <Button variant="outline" size="sm" asChild className="shrink-0">
            <a href={product.releaseUrl} target="_blank" rel="noopener noreferrer">
              <ExternalLink className="mr-2 h-4 w-4" />
              Release notes
            </a>
          </Button>
        </div>
      </CardHeader>
      <CardContent className="space-y-6">
        <div className="grid gap-6 sm:grid-cols-2 lg:grid-cols-3">
          {product.sections.map((section) => (
            <ListBlock key={section.title} title={section.title} items={section.items} />
          ))}
        </div>

        {(product.requirements || product.installSteps) && (
          <div className="grid gap-6 sm:grid-cols-2">
            {product.requirements && (
              <ListBlock title="Requirements" items={product.requirements} />
            )}
            {product.installSteps && (
              <ListBlock title="How to install" items={product.installSteps} ordered />
            )}
          </div>
        )}

        {product.downloads && (
          <Tabs
            value={selectedPlatform}
            onValueChange={(value) => setSelectedPlatform(value as Platform)}
          >
            <TabsList className="mb-6 grid w-full grid-cols-3">
              {platformOrder.map((platform) => (
                <TabsTrigger key={platform} value={platform} className="flex items-center gap-2">
                  <PlatformLabel platform={platform} />
                </TabsTrigger>
              ))}
            </TabsList>

            {platformOrder.map((platform) => (
              <TabsContent key={platform} value={platform}>
                <DownloadTable
                  items={product.downloads?.[platform] ?? []}
                  version={product.version}
                />
              </TabsContent>
            ))}
          </Tabs>
        )}

        {product.files && <DownloadTable items={product.files} version={product.version} />}

        {product.notes && <ListBlock title="Good to know" items={product.notes} />}

        {product.checksumsUrl && (
          <p className="text-sm text-muted-foreground">
            To check a download, compare its checksum with{' '}
            <ExternalTextLink href={product.checksumsUrl}>SHA256SUMS.txt</ExternalTextLink>.
          </p>
        )}
      </CardContent>
    </Card>
  )
}

export default function Download() {
  return (
    <div className="container mx-auto max-w-4xl px-4 py-8">
      <h1 className="mb-3 text-center text-4xl font-bold">
        Download <span className="text-primary">HyperTrade</span>
      </h1>
      <p className="mx-auto mb-6 max-w-2xl text-center text-muted-foreground">
        HyperTrade Desktop runs the whole platform on your own computer.
      </p>

      <div className="space-y-8">
        <ProductDownloads product={products[0]} />
      </div>
    </div>
  )
}
