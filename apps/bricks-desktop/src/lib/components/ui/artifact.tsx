import * as React from "react"
import { XIcon, type LucideIcon } from "lucide-react"
import { Button } from "$lib/components/ui/button"
import { Tooltip, TooltipContent, TooltipTrigger } from "$lib/components/ui/tooltip"
import { t, useLanguage } from "$lib/i18n/i18n"
import { cn } from "$lib/utils"

function Artifact({
  className,
  variant = "default",
  ...props
}: React.ComponentProps<"div"> & {
  variant?: "default" | "code"
}) {
  return (
    <div
      data-slot="artifact"
      data-variant={variant}
      className={cn(
        "flex flex-col overflow-hidden rounded-lg border",
        variant === "code"
          ? "border-border bg-code-bg text-code-foreground"
          : "bg-background shadow-sm",
        className
      )}
      {...props}
    />
  )
}

function ArtifactHeader({
  className,
  size = "default",
  ...props
}: React.ComponentProps<"div"> & {
  size?: "default" | "sm"
}) {
  return (
    <div
      data-slot="artifact-header"
      data-size={size}
      className={cn(
        "flex items-center justify-between gap-2 border-b bg-muted/50",
        size === "sm" ? "px-2.5 py-1.5" : "px-4 py-3",
        className
      )}
      {...props}
    />
  )
}

function ArtifactTitle({ className, ...props }: React.ComponentProps<"p">) {
  return (
    <p
      data-slot="artifact-title"
      className={cn("m-0 truncate font-sans text-sm font-medium text-foreground", className)}
      {...props}
    />
  )
}

function ArtifactDescription({ className, ...props }: React.ComponentProps<"p">) {
  return (
    <p
      data-slot="artifact-description"
      className={cn("m-0 truncate font-sans text-sm text-muted-foreground", className)}
      {...props}
    />
  )
}

function ArtifactMeta({ className, ...props }: React.ComponentProps<"span">) {
  return (
    <span
      data-slot="artifact-meta"
      className={cn("shrink-0 text-xs text-muted-foreground/75 tabular-nums", className)}
      {...props}
    />
  )
}

function ArtifactActions({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="artifact-actions"
      className={cn("flex shrink-0 items-center gap-1", className)}
      {...props}
    />
  )
}

function ArtifactAction({
  tooltip,
  label,
  icon: Icon,
  children,
  size = "icon-sm",
  title,
  className,
  ...props
}: React.ComponentProps<typeof Button> & {
  tooltip?: string
  label?: string
  icon?: LucideIcon
}) {
  const button = (
    <Button
      data-slot="artifact-action"
      type="button"
      variant="ghost"
      size={size}
      aria-label={label || tooltip}
      title={tooltip ? undefined : title}
      className={cn("text-muted-foreground hover:text-foreground", className)}
      {...props}
    >
      {Icon ? <Icon aria-hidden="true" /> : children}
    </Button>
  )
  if (!tooltip) return button
  return (
    <Tooltip>
      <TooltipTrigger asChild>{button}</TooltipTrigger>
      <TooltipContent>{tooltip}</TooltipContent>
    </Tooltip>
  )
}

function ArtifactClose({ className, children, ...props }: React.ComponentProps<typeof Button>) {
  useLanguage()
  return (
    <Button
      data-slot="artifact-close"
      type="button"
      variant="ghost"
      size="icon-sm"
      aria-label={t("common.close")}
      className={cn("text-muted-foreground hover:text-foreground", className)}
      {...props}
    >
      {children ?? <XIcon aria-hidden="true" />}
    </Button>
  )
}

function ArtifactContent({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="artifact-content"
      className={cn("min-h-0 flex-1 overflow-auto p-4", className)}
      {...props}
    />
  )
}

export {
  Artifact,
  ArtifactAction,
  ArtifactActions,
  ArtifactClose,
  ArtifactContent,
  ArtifactDescription,
  ArtifactHeader,
  ArtifactMeta,
  ArtifactTitle,
}
