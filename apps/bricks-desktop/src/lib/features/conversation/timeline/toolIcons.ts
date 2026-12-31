// The icon of each tool, by its real name. A call's state is said in words only
// when it failed; the icon says what the call does. Pure: unit-tested
// (tests/unit/tool-icons.test.ts).
import {
  AppWindowIcon,
  BinocularsIcon,
  BookOpenCheckIcon,
  BracesIcon,
  ChartLineIcon,
  FileDiffIcon,
  FilePlus2Icon,
  GlobeIcon,
  ImageIcon,
  ListTodoIcon,
  MailIcon,
  MessageCircleQuestionIcon,
  PackageOpenIcon,
  PenIcon,
  PenLineIcon,
  PlugIcon,
  SearchIcon,
  SquareDashedMousePointerIcon,
  TerminalIcon,
  WrenchIcon,
  ZapIcon,
} from 'lucide-react'
import { BotIcon } from '$lib/components/icons'
import type { IconComponent } from '$lib/layout/types'

const COMPUTER_USE_PREFIX = 'mcp__computer-use__'

const COMPUTER_USE_ICONS: Record<string, IconComponent> = {
  apps: AppWindowIcon,
  computer: SquareDashedMousePointerIcon,
}

const BY_NAME: Record<string, IconComponent> = {
  Bash: TerminalIcon,
  bash: TerminalIcon,
  Shell: TerminalIcon,
  PowerShell: TerminalIcon,
  Read: BookOpenCheckIcon,
  Search: SearchIcon,
  CodeStats: ChartLineIcon,
  Write: PenIcon,
  Edit: PenLineIcon,
  MultiEdit: PenLineIcon,
  NotebookEdit: PenLineIcon,
  apply_patch: FileDiffIcon,
  DocBuild: FilePlus2Icon,
  ViewImage: ImageIcon,
  WebFetch: GlobeIcon,
  WebSearch: BinocularsIcon,
  TodoWrite: ListTodoIcon,
  Ask: MessageCircleQuestionIcon,
  Agent: BotIcon,
  Managent: BotIcon,
  Messagent: MailIcon,
  DeferredTools: PackageOpenIcon,
  LoadTools: PackageOpenIcon,
  Skill: ZapIcon,
  LSP: BracesIcon,
}

export function toolIcon(name: string): IconComponent {
  const known = BY_NAME[name]
  if (known) return known
  if (name.startsWith(COMPUTER_USE_PREFIX)) {
    const action = name.slice(COMPUTER_USE_PREFIX.length)
    if (action.startsWith('browser_')) return GlobeIcon
    return COMPUTER_USE_ICONS[action] ?? SquareDashedMousePointerIcon
  }
  if (name.startsWith('mcp__')) return PlugIcon
  return WrenchIcon
}
