import { Image } from "nsh";
import { KitIcons, type IconName } from "morino-ui-kit/native";

export type { IconName };

export interface IconProps {
  name: IconName;
  size?: number;
  class?: string;
  tintColor?: string;
}

const uriCache = new Map<string, string>();

/** Normalizes an arbitrary string key to a valid Rust-registered `IconName`. */
export function asIconName(name: string | undefined): IconName {
  if (!name) return "stack";
  if (KitIcons.has(name)) {
    return name as IconName;
  }
  return "stack";
}

function iconSource(name: IconName): string {
  const cached = uriCache.get(name);
  if (cached !== undefined) return cached;
  const markup = KitIcons.markup(name) ?? KitIcons.markup("layers");
  const uri = markup ? `data:image/svg+xml;utf8,${encodeURIComponent(markup)}` : "";
  uriCache.set(name, uri);
  return uri;
}

/** Shared Tabler outline icon rendered directly from Rust `morino-ui-kit/native`. */
export function Icon(props: IconProps) {
  const s = () => props.size ?? 16;
  return (
    <Image
      src={iconSource(props.name)}
      class={props.class}
      style={{
        width: s(),
        height: s(),
        tintColor: props.tintColor,
      }}
    />
  );
}
