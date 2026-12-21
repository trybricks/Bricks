import { t, useLanguage } from '$lib/i18n/i18n'
import AgentProfilesView from '$lib/features/catalog/AgentProfilesView'

export function AgentProfilesSettings() {
  useLanguage()

  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-2.5">
        <p className="px-1 text-ui text-pretty text-muted-foreground">
          {t('settings.profilesDescription')}
        </p>
        <div className="overflow-hidden rounded-2xl border border-border bg-card/75 text-foreground shadow-xs">
          <AgentProfilesView args={{}} embedded />
        </div>
      </div>
    </div>
  )
}

export default AgentProfilesSettings
