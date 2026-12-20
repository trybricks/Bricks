import { SquishSwitch, type SquishSwitchProps } from "$lib/components/react-bits/SquishSwitch"

function Switch({
  className,
  size = "default",
  ...props
}: SquishSwitchProps) {
  return <SquishSwitch size={size} className={className} {...props} />
}

export { Switch }
