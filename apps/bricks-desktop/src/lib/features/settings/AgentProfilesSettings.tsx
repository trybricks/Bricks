import { t, useLanguage } from '$lib/i18n/i18n'
import AgentProfilesView from '$lib/features/catalog/AgentProfilesView'

export function AgentProfilesSettings() {
  useLanguage()

  return (
    <div className="flex flex-col gap-4">
      <p className="text-ui text-muted-foreground">{t('settings.profilesDescription')}</p>
      <div className="overflow-hidden rounded-xl border border-border-subtle">
        <AgentProfilesView args={{}} embedded />
      </div>
    </div>
  )
}

export default AgentProfilesSettings
