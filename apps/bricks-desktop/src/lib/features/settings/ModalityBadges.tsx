// Compact colored input/output modality icon badges modeled after OpenRouter's
// modality strip (`audio-lines`, `file`, `image`, `type`, `video` -> outputs).
import {
  ArrowRightIcon,
  AudioLinesIcon,
  FileIcon,
  ImageIcon,
  TypeIcon,
  VideoIcon,
  type LucideIcon,
} from 'lucide-react'
import { useLanguage } from '$lib/i18n/i18n'
import { cn } from '$lib/utils'
import { MODALITY_LABELS } from './format'

export type CanonicalModality = 'audio' | 'document' | 'image' | 'text' | 'video'

const MODALITY_ORDER: readonly CanonicalModality[] = [
  'text',
  'image',
  'video',
  'audio',
  'document',
]

interface ModalitySpec {
  icon: LucideIcon
  className: string
  labelKey: CanonicalModality
}

const MODALITY_SPECS: Record<CanonicalModality, ModalitySpec> = {
  audio: {
    icon: AudioLinesIcon,
    className: 'bg-purple-500/15 text-purple-600 dark:bg-purple-500/20 dark:text-purple-400',
    labelKey: 'audio',
  },
  document: {
    icon: FileIcon,
    className: 'bg-amber-500/15 text-amber-600 dark:bg-amber-500/20 dark:text-amber-400',
    labelKey: 'document',
  },
  image: {
    icon: ImageIcon,
    className: 'bg-emerald-500/15 text-emerald-600 dark:bg-emerald-500/20 dark:text-emerald-400',
    labelKey: 'image',
  },
  text: {
    icon: TypeIcon,
    className: 'bg-blue-500/15 text-blue-600 dark:bg-blue-500/20 dark:text-blue-400',
    labelKey: 'text',
  },
  video: {
    icon: VideoIcon,
    className: 'bg-orange-500/15 text-orange-600 dark:bg-orange-500/20 dark:text-orange-400',
    labelKey: 'video',
  },
}

function normalizeModality(raw: string): CanonicalModality | null {
  const value = raw.trim().toLowerCase()
  if (value === 'audio') return 'audio'
  if (value === 'document' || value === 'pdf' || value === 'file') return 'document'
  if (value === 'image') return 'image'
  if (value === 'text') return 'text'
  if (value === 'video') return 'video'
  return null
}

function sortUniqueModalities(values: readonly string[] | undefined): CanonicalModality[] {
  if (!values || values.length === 0) return []
  const seen = new Set<CanonicalModality>()
  for (const raw of values) {
    const normalized = normalizeModality(raw)
    if (normalized) seen.add(normalized)
  }
  return MODALITY_ORDER.filter((m) => seen.has(m))
}

export interface ModalityBadgesProps {
  input: readonly string[]
  output?: readonly string[]
  className?: string
}

function ModalityIconChip({
  modality,
  direction,
}: {
  modality: CanonicalModality
  direction: 'input' | 'output'
}) {
  const spec = MODALITY_SPECS[modality]
  const Icon = spec.icon
  const label = MODALITY_LABELS[spec.labelKey] ?? modality
  return (
    <span
      data-modality={modality}
      data-direction={direction}
      title={label}
      aria-label={label}
      className={cn(
        'inline-flex size-5 shrink-0 items-center justify-center rounded-[5px]',
        spec.className,
      )}
    >
      <Icon className="size-3" aria-hidden="true" />
    </span>
  )
}

export function ModalityBadges({ input, output, className }: ModalityBadgesProps) {
  useLanguage()
  const inputs = sortUniqueModalities(input)
  const outputs = sortUniqueModalities(output)
  if (inputs.length === 0 && outputs.length === 0) return null

  return (
    <span
      data-slot="modality-badges"
      className={cn('inline-flex shrink-0 items-center gap-1', className)}
    >
      {inputs.map((modality) => (
        <ModalityIconChip key={`in-${modality}`} modality={modality} direction="input" />
      ))}
      {inputs.length > 0 && outputs.length > 0 && (
        <ArrowRightIcon className="size-3 shrink-0 text-muted-foreground" aria-hidden="true" />
      )}
      {outputs.map((modality) => (
        <ModalityIconChip key={`out-${modality}`} modality={modality} direction="output" />
      ))}
    </span>
  )
}

export default ModalityBadges
