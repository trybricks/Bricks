// Curated models.dev catalog state shared between Settings and the Composer model picker.
import { catalogRefresh, catalogState, type CatalogModelView, type CatalogProviderView, type CatalogStateView } from '$lib/ipc/client'
import type { ModelChoice } from '$lib/ipc/engine'
import { ObservableStore } from './observable'

const AGGREGATOR_LOGOS = new Set(['opencode', 'openrouter', 'ollama-cloud'])

export function inferLabFromModelId(
  modelId: string,
  fallbackProviderLogo: string | null | undefined,
): { lab: string | null; logo: string | null } {
  const id = modelId.toLowerCase()
  if (id.includes('claude') || id.startsWith('anthropic/')) return { lab: 'Anthropic', logo: 'anthropic' }
  if (id.includes('gpt-') || id.startsWith('openai/')) return { lab: 'OpenAI', logo: 'openai' }
  if (id.includes('deepseek')) return { lab: 'DeepSeek', logo: 'deepseek' }
  if (id.includes('glm') || id.startsWith('z-ai/') || id.startsWith('zai-') || id.startsWith('zhipu/')) {
    return { lab: 'Z.AI', logo: 'zai' }
  }
  if (id.includes('minimax')) return { lab: 'MiniMax', logo: 'minimax' }
  if (id.includes('kimi') || id.includes('moonshot')) return { lab: 'Moonshot AI', logo: 'moonshotai' }
  if (id.includes('qwen') || id.startsWith('alibaba/')) return { lab: 'Alibaba', logo: 'alibaba' }
  if (id.includes('mistral') || id.includes('ministral') || id.includes('codestral')) {
    return { lab: 'Mistral', logo: 'mistral' }
  }
  if (id.includes('gemini') || id.startsWith('google/')) return { lab: 'Google', logo: 'google' }
  if (id.includes('grok') || id.startsWith('x-ai/')) return { lab: 'xAI', logo: 'xai' }
  if (id.includes('muse-') || id.startsWith('meta/') || id.includes('llama')) {
    return { lab: 'Meta', logo: 'meta' }
  }
  if (id.includes('nemotron') || id.startsWith('nvidia/')) return { lab: 'NVIDIA', logo: 'nvidia' }
  if (id.includes('mimo') || id.startsWith('xiaomi/')) return { lab: 'Xiaomi', logo: 'xiaomi' }
  if (id.includes('ergo') || id.startsWith('amazon/')) return { lab: 'Amazon', logo: 'amazon-bedrock' }
  if (id.includes('step-') || id.startsWith('stepfun/')) return { lab: 'StepFun', logo: 'stepfun' }
  return { lab: null, logo: fallbackProviderLogo ?? null }
}

export function inferProviderLogoFromName(providerName: string): string | null {
  const s = providerName.toLowerCase()
  if (s.includes('opencode')) return 'opencode'
  if (s.includes('ollama')) return 'ollama-cloud'
  if (s.includes('openrouter')) return 'openrouter'
  if (s.includes('openai')) return 'openai'
  if (s.includes('anthropic')) return 'anthropic'
  if (s.includes('deepseek')) return 'deepseek'
  if (s.includes('z.ai') || s === 'zai') return 'zai'
  if (s.includes('minimax')) return 'minimax'
  if (s.includes('moonshot')) return 'moonshotai'
  if (s.includes('alibaba') || s.includes('qwen')) return 'alibaba'
  if (s.includes('mistral')) return 'mistral'
  return null
}

class CatalogStore extends ObservableStore {
  state: CatalogStateView | null = null
  refreshing = false
  error: string | null = null
  private loadedOnce = false

  async ensureLoaded(): Promise<CatalogStateView | null> {
    if (this.state || this.loadedOnce) return this.state
    this.loadedOnce = true
    try {
      this.state = await catalogState()
      this.error = this.state.last_error ?? null
      this.emit()
    } catch {
      // Non-Tauri unit tests or early boot before IPC readiness fall back cleanly.
    }
    return this.state
  }

  async reload(): Promise<CatalogStateView | null> {
    try {
      this.state = await catalogState()
      this.error = this.state.last_error ?? null
      this.emit()
    } catch (err) {
      this.error = err instanceof Error ? err.message : String(err)
      this.emit()
    }
    return this.state
  }

  async refresh(): Promise<CatalogStateView | null> {
    if (this.refreshing) return this.state
    this.refreshing = true
    this.error = null
    this.emit()
    try {
      this.state = await catalogRefresh()
      this.error = this.state.last_error ?? null
    } catch (err) {
      this.error = err instanceof Error ? err.message : String(err)
      // Keep the last valid state intact; reload state view so last_error is reflected if available.
      try {
        this.state = await catalogState()
      } catch {
        // Ignore secondary read failure.
      }
    } finally {
      this.refreshing = false
      this.emit()
    }
    return this.state
  }

  /** Resolves creator lab metadata, serving provider logo, and aggregator badge info for a ModelChoice. */
  resolveChoicePresentation(
    choice: ModelChoice,
    catalogProviders?: CatalogProviderView[],
  ): {
    lab: string | null
    labLogo: string | null
    providerLogo: string | null
    displayLogo: string | null
    isAggregator: boolean
  } {
    const providers = catalogProviders ?? this.state?.providers ?? []
    const providerId = choice.selection.split('/', 1)[0] ?? ''
    const modelId = choice.selection.slice(providerId.length + 1)

    const matchedProvider =
      providers.find((p) => p.id === providerId || p.name === choice.provider) ??
      providers.find((p) => p.logo === inferProviderLogoFromName(choice.provider))
    const providerLogo = matchedProvider?.logo ?? inferProviderLogoFromName(choice.provider)
    const isAggregator =
      (providerLogo !== null && AGGREGATOR_LOGOS.has(providerLogo)) ||
      matchedProvider?.id === 'alibaba' ||
      matchedProvider?.id === 'mistral'

    const matchedModel = findCatalogModelByIds(matchedProvider?.models, [modelId], choice.name)
    if (matchedModel) {
      const labLogo = matchedModel.lab_logo ?? providerLogo
      return {
        lab: matchedModel.lab ?? null,
        labLogo,
        providerLogo,
        displayLogo: providerLogo ?? labLogo,
        isAggregator:
          isAggregator ||
          (matchedModel.lab_logo !== null &&
            providerLogo !== null &&
            matchedModel.lab_logo !== providerLogo),
      }
    }

    const inferred = inferLabFromModelId(modelId || choice.name, providerLogo)
    const labLogo = inferred.logo ?? providerLogo
    return {
      lab: inferred.lab,
      labLogo,
      providerLogo,
      displayLogo: providerLogo ?? labLogo,
      isAggregator:
        isAggregator ||
        (inferred.logo !== null && providerLogo !== null && inferred.logo !== providerLogo),
    }
  }
}

export function findCatalogModelByIds(
  models: CatalogModelView[] | undefined,
  candidateIds: string[],
  fallbackName?: string,
): CatalogModelView | null {
  if (!models || models.length === 0) return null
  for (const id of candidateIds) {
    if (!id) continue
    const exact = models.find((m) => m.id === id)
    if (exact) return exact
  }
  if (fallbackName) {
    const byName = models.find((m) => m.name === fallbackName)
    if (byName) return byName
  }
  return null
}

export const catalogStore = new CatalogStore()
