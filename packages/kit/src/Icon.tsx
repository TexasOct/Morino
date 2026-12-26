import { colorScheme, Image } from "nsh";
import { KitIcons, type IconName } from "morino-ui-kit/native";

export type { IconName };

export interface IconProps {
  name: IconName;
  size?: number;
  class?: string;
  tintColor?: string;
}

const uriCache = new Map<string, string>();
const brandMarkCache = new Map<boolean, string>();
const fileIconCache = new Map<string, string>();
const folderIconCache = new Map<string, string>();

function brandLogoSource(dark: boolean): string {
  const cached = brandMarkCache.get(dark);
  if (cached !== undefined) return cached;
  const markup = KitIcons.brandMark(dark);
  const uri = markup ? `data:image/svg+xml;utf8,${encodeURIComponent(markup)}` : "";
  brandMarkCache.set(dark, uri);
  return uri;
}

function fileIconSource(name: string, dark: boolean): string {
  const key = `${dark ? "d" : "l"}:${name}`;
  const cached = fileIconCache.get(key);
  if (cached !== undefined) return cached;
  const markup = KitIcons.fileIcon(name, dark);
  const uri = markup ? `data:image/svg+xml;utf8,${encodeURIComponent(markup)}` : "";
  fileIconCache.set(key, uri);
  return uri;
}

function folderIconSource(name: string, expanded: boolean, dark: boolean): string {
  const key = `${dark ? "d" : "l"}:${expanded ? "1" : "0"}:${name}`;
  const cached = folderIconCache.get(key);
  if (cached !== undefined) return cached;
  const markup = KitIcons.folderIcon(name, expanded, dark);
  const uri = markup ? `data:image/svg+xml;utf8,${encodeURIComponent(markup)}` : "";
  folderIconCache.set(key, uri);
  return uri;
}

/** Catppuccin file icon exported from Rust `morino-ui-kit` with reactive light/dark theme. */
export function FileIcon(props: { name: string; size?: number; class?: string }) {
  const s = () => props.size ?? 14;
  return (
    <Image
      src={fileIconSource(props.name, colorScheme() === "dark")}
      class={`flex-none overflow-hidden ${props.class ?? ""}`}
      style={{ width: s(), height: s() }}
    />
  );
}

/** Catppuccin folder icon exported from Rust `morino-ui-kit` with reactive open/closed & theme. */
export function FolderIcon(props: {
  name: string;
  expanded: boolean;
  size?: number;
  class?: string;
}) {
  const s = () => props.size ?? 14;
  return (
    <Image
      src={folderIconSource(props.name, props.expanded, colorScheme() === "dark")}
      class={`flex-none overflow-hidden ${props.class ?? ""}`}
      style={{ width: s(), height: s() }}
    />
  );
}

/** Adaptive light/dark Morino equilateral triad brand mark exported from Rust `morino-ui-kit`. */
export function BrandLogo(props: { size?: number; class?: string; testID?: string }) {
  const s = () => props.size ?? 26;
  return (
    <Image
      testID={props.testID}
      src={brandLogoSource(colorScheme() === "dark")}
      class={props.class}
      style={{
        width: s(),
        height: s(),
      }}
    />
  );
}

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
