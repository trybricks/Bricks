// The plan while the model works: its steps in a card, the current one moving. It folds beside the
// line of the work once the model rests (WorkPlanPopover).
import { Dotm3x3_20 } from '$lib/components/ui/dotm-3x3-20'
import { t, useLanguage } from '$lib/i18n/i18n'
import type { PlanState } from '$lib/ipc/engine'
import { cn } from '$lib/utils'
import { PLAN_STATUS_LABEL, PlanStepIcon } from './WorkPlanPopover'

export function PlanCard({ plan }: { plan: PlanState }) {
  useLanguage()
  return (
    <section
      data-slot="plan-card"
      aria-label={t('conversation.plan')}
      className="my-1.5 [[data-step-text]+&]:mt-0 rounded-xl border border-border bg-card px-3 py-2 text-ui text-card-foreground"
    >
      <ul className="flex flex-col gap-1.5">
        {plan.todos.map((step, index) => (
          <li
            key={index}
            data-status={step.status}
            className={cn(
              'flex min-w-0 items-start gap-2.5',
              (step.status === 'completed' || step.status === 'skipped') && 'text-muted-foreground',
              step.status === 'failed' && 'text-destructive',
            )}
          >
            <span className="flex h-lh shrink-0 items-center [&_svg]:size-4 [&_svg]:shrink-0">
              {step.status === 'in_progress' ? (
                <span className="flex size-4 items-center justify-center">
                  <Dotm3x3_20 dotSize={3} cellPadding={1} ariaLabel="" />
                </span>
              ) : (
                <PlanStepIcon status={step.status} />
              )}
            </span>
            <span className={cn('min-w-0 break-words', step.status === 'skipped' && 'line-through')}>
              <span className="sr-only">{`${PLAN_STATUS_LABEL[step.status]}: `}</span>
              {step.content}
            </span>
          </li>
        ))}
      </ul>
    </section>
  )
}

export default PlanCard
