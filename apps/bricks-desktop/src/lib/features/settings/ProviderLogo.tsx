// Brand mark of a provider or creator lab: local SVG assets from models.dev / opencode,
// adapted for Dark and Light themes, with a Lucide icon fallback when absent.
import { PackageIcon } from 'lucide-react'
import { useTheme } from '$lib/theme/theme'
import { cn } from '$lib/utils'
import alibaba from '../../../assets/provider-icons/alibaba.svg'
import amazonBedrock from '../../../assets/provider-icons/amazon-bedrock.svg'
import anthropic from '../../../assets/provider-icons/anthropic.svg'
import deepseek from '../../../assets/provider-icons/deepseek.svg'
import google from '../../../assets/provider-icons/google.svg'
import meta from '../../../assets/provider-icons/meta.svg'
import minimax from '../../../assets/provider-icons/minimax.svg'
import mistral from '../../../assets/provider-icons/mistral.svg'
import moonshotai from '../../../assets/provider-icons/moonshotai.svg'
import nvidia from '../../../assets/provider-icons/nvidia.svg'
import ollamaCloud from '../../../assets/provider-icons/ollama-cloud.svg'
import openai from '../../../assets/provider-icons/openai.svg'
import opencodeDark from '../../../assets/provider-icons/opencode-dark.svg'
import opencodeLight from '../../../assets/provider-icons/opencode-light.svg'
import openrouter from '../../../assets/provider-icons/openrouter.svg'
import stepfun from '../../../assets/provider-icons/stepfun.svg'
import xai from '../../../assets/provider-icons/xai.svg'
import xiaomi from '../../../assets/provider-icons/xiaomi.svg'
import zai from '../../../assets/provider-icons/zai.svg'

const DUAL_LOGOS: Record<string, { light: string; dark: string }> = {
  opencode: { light: opencodeLight, dark: opencodeDark },
}

const MONOCHROME_LOGOS: Record<string, string> = {
  openai,
  anthropic,
  deepseek,
  zai,
  minimax,
  moonshotai,
  alibaba,
  mistral,
  openrouter,
  'ollama-cloud': ollamaCloud,
  google,
  meta,
  xai,
  'amazon-bedrock': amazonBedrock,
  nvidia,
  xiaomi,
  stepfun,
}

export interface ProviderLogoProps {
  logo: string | null | undefined
  className?: string
}

export function ProviderLogo({ logo, className = 'size-5' }: ProviderLogoProps) {
  const { resolved } = useTheme()
  const dual = logo ? DUAL_LOGOS[logo] : undefined
  if (dual) {
    const src = resolved === 'dark' ? dual.dark : dual.light
    return (
      <img
        src={src}
        alt=""
        aria-hidden="true"
        data-provider-logo={logo ?? undefined}
        className={cn('shrink-0 rounded-[4px] object-contain', className)}
      />
    )
  }

  const mono = logo ? MONOCHROME_LOGOS[logo] : undefined
  if (mono) {
    return (
      <span
        aria-hidden="true"
        data-provider-logo={logo ?? undefined}
        className={cn('inline-block shrink-0 bg-current text-foreground', className)}
        style={{
          maskImage: `url("${mono}")`,
          WebkitMaskImage: `url("${mono}")`,
          maskRepeat: 'no-repeat',
          maskPosition: 'center',
          maskSize: 'contain',
        }}
      />
    )
  }

  return (
    <PackageIcon
      aria-hidden="true"
      data-provider-logo="fallback"
      className={cn('shrink-0 text-muted-foreground', className)}
    />
  )
}

export default ProviderLogo
