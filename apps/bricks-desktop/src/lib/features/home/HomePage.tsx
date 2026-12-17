import { useEffect, useState, type ReactNode } from 'react';
import { LayersIcon, PlusIcon, RotateCcwIcon, SettingsIcon } from 'lucide-react';
import { Galaxy } from '$lib/components/react-bits/Galaxy';
import { Button } from '$lib/components/ui/button';
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from '$lib/components/ui/tooltip';
import { t, useLanguage } from '$lib/i18n/i18n';
import { useApp } from '$lib/state/app';
import { router } from '$lib/state/router';
import { useTheme } from '$lib/theme/theme';
import { cn } from '$lib/utils';

const REDUCED_MOTION_QUERY = '(prefers-reduced-motion: reduce)';

function readReducedMotion(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false;
  return window.matchMedia(REDUCED_MOTION_QUERY).matches;
}

interface HomeTileProps {
  label: string;
  tooltip: ReactNode;
  disabled?: boolean;
  onClick: () => void;
  children: ReactNode;
}

function HomeTile({ label, tooltip, disabled = false, onClick, children }: HomeTileProps) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        {/* Span wrapper keeps pointer hover active for the tooltip when the inner button is disabled. */}
        <span className="inline-flex rounded-2xl">
          <Button
            type="button"
            variant="outline"
            disabled={disabled}
            aria-label={label}
            onClick={onClick}
            className={cn(
              'size-24 sm:size-28 rounded-2xl p-0 backdrop-blur-md',
              'border border-black/10 bg-card/85 text-foreground',
              'dark:border-white/10 dark:bg-card/75 dark:text-foreground',
              disabled
                ? 'shadow-none opacity-40 disabled:opacity-40'
                : [
                    'tile-reflection shadow-tile',
                    'transition-all duration-200 motion-reduce:transition-none',
                    'hover:-translate-y-0.5 hover:border-black/20 hover:bg-card hover:shadow-tile-hover',
                    'dark:hover:border-white/22 dark:hover:bg-card/95',
                    'active:translate-y-0 motion-reduce:hover:translate-y-0',
                  ],
            )}
          >
            {children}
          </Button>
        </span>
      </TooltipTrigger>
      <TooltipContent side="bottom" sideOffset={14}>
        {tooltip}
      </TooltipContent>
    </Tooltip>
  );
}

export function HomePage() {
  useLanguage();
  const { resolved: resolvedTheme } = useTheme();
  const resumableSession = useApp((s) => s.resumableSession);
  const [prefersReducedMotion, setPrefersReducedMotion] = useState<boolean>(readReducedMotion);

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return undefined;
    const query = window.matchMedia(REDUCED_MOTION_QUERY);
    setPrefersReducedMotion(query.matches);
    const onChange = (event: MediaQueryListEvent) => {
      setPrefersReducedMotion(event.matches);
    };
    query.addEventListener('change', onChange);
    return () => {
      query.removeEventListener('change', onChange);
    };
  }, []);

  const canResume = resumableSession !== null;
  const resumeLabel = canResume ? t('home.tileResume') : t('home.tileResumeUnavailable');
  const resumeTooltip =
    canResume && resumableSession.title ? (
      <span className="flex max-w-56 flex-col items-center gap-0.5 text-center">
        <span className="font-medium">{t('home.tileResume')}</span>
        <span className="w-full truncate text-[11px] opacity-75">{resumableSession.title}</span>
      </span>
    ) : (
      resumeLabel
    );

  return (
    <main
      aria-label={t('home.landmark')}
      className="relative flex h-full w-full items-center justify-center overflow-hidden bg-background"
    >
      <div aria-hidden="true" className="pointer-events-none absolute inset-0">
        <Galaxy
          lightMode={resolvedTheme === 'light'}
          disableAnimation={prefersReducedMotion}
          saturation={0}
          speed={0.35}
          starSpeed={0.25}
          density={0.75}
          glowIntensity={0.25}
          twinkleIntensity={0.2}
          flareIntensity={0.2}
          layers={4}
          mouseInteraction={true}
          mouseRepulsion={false}
          clickWarp={false}
          intro={false}
          transparent={true}
          dpr={1.5}
          className="h-full w-full"
        />
      </div>

      <TooltipProvider delayDuration={250}>
        <nav
          aria-label={t('home.landmark')}
          className="relative z-10 flex flex-wrap items-center justify-center gap-5 px-6 sm:gap-7"
        >
          <HomeTile
            label={t('home.tileNew')}
            tooltip={t('home.tileNew')}
            onClick={() => void router.openNewSession()}
          >
            <PlusIcon className="size-7 sm:size-8" strokeWidth={1.65} aria-hidden="true" />
          </HomeTile>

          <HomeTile
            label={t('home.tileSessions')}
            tooltip={t('home.tileSessions')}
            onClick={() => router.openSessions()}
          >
            <LayersIcon className="size-7 sm:size-8" strokeWidth={1.65} aria-hidden="true" />
          </HomeTile>

          <HomeTile
            label={t('home.tileSettings')}
            tooltip={t('home.tileSettings')}
            onClick={() => router.openSettings()}
          >
            <SettingsIcon className="size-7 sm:size-8" strokeWidth={1.65} aria-hidden="true" />
          </HomeTile>

          <HomeTile
            label={resumeLabel}
            tooltip={resumeTooltip}
            disabled={!canResume}
            onClick={() => void router.resumeLastSession()}
          >
            <RotateCcwIcon className="size-7 sm:size-8" strokeWidth={1.65} aria-hidden="true" />
          </HomeTile>
        </nav>
      </TooltipProvider>
    </main>
  );
}

export default HomePage;
