import {
  DARK_PALETTE_OPTIONS as sharedDarkPalettes,
  DEFAULT_THEME_PALETTES,
  PALETTE_CSS_VARIABLES,
  isDefaultPalette,
  paletteCssVariables,
  parseThemePalettes,
} from "./palette";
import type { DarkPalettePreference, ThemePalettes } from "./palette";

export const COLOR_THEME_OPTIONS = ["system", "dark", "light"] as const;
export const TEXT_SIZE_OPTIONS = ["compact", "comfortable", "large"] as const;
export const DARK_PALETTE_OPTIONS: readonly DarkPalettePreference[] = [
  ...sharedDarkPalettes,
  "limewire",
];

export type ColorThemePreference = (typeof COLOR_THEME_OPTIONS)[number];
export type ResolvedColorTheme = Exclude<ColorThemePreference, "system">;
export type TextSizePreference = (typeof TEXT_SIZE_OPTIONS)[number];
export type { DarkPalettePreference } from "./palette";

export interface AppearancePreference {
  colorTheme: ColorThemePreference;
  darkPalette: DarkPalettePreference;
  textSize: TextSizePreference;
  showSecurityWarnings: boolean;
  palettes: ThemePalettes;
}

export interface AppearanceStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export interface AppearanceStorageHost {
  readonly localStorage: AppearanceStorage;
}

export interface AppearanceStorageEvent {
  readonly key: string | null;
  readonly newValue: string | null;
  readonly storageArea: AppearanceStorage | null;
}

export interface AppearanceStorageEventTarget {
  addEventListener(
    type: "storage",
    listener: (event: AppearanceStorageEvent) => void,
  ): void;
  removeEventListener(
    type: "storage",
    listener: (event: AppearanceStorageEvent) => void,
  ): void;
}

export interface AppearanceRoot {
  setAttribute(name: string, value: string): void;
  style: Pick<CSSStyleDeclaration, "setProperty" | "removeProperty">;
}

export interface NativeDialogAppearance {
  colorScheme: ResolvedColorTheme | "system";
  textSize: TextSizePreference;
}

/** Capture the appearance visible when the operator opens a native dialog. */
export function readNativeDialogAppearance(
  root: Pick<Element, "getAttribute"> | undefined = typeof document ===
  "undefined"
    ? undefined
    : document.documentElement,
): NativeDialogAppearance {
  const theme = root?.getAttribute("data-theme");
  const textSize = root?.getAttribute("data-text-size");
  return {
    colorScheme: theme === "dark" || theme === "light" ? theme : "system",
    textSize: includes(TEXT_SIZE_OPTIONS, textSize) ? textSize : "comfortable",
  };
}

export const APPEARANCE_STORAGE_KEY = "colossus.desktop.appearance.v1";

export const DEFAULT_APPEARANCE: AppearancePreference = {
  colorTheme: "system",
  darkPalette: "colossus",
  textSize: "comfortable",
  showSecurityWarnings: false,
  palettes: DEFAULT_THEME_PALETTES,
};

function includes<const T extends readonly string[]>(
  options: T,
  value: unknown,
): value is T[number] {
  return typeof value === "string" && options.includes(value);
}

export function parseAppearancePreference(
  serialized: string | null,
): AppearancePreference {
  if (serialized === null) {
    return DEFAULT_APPEARANCE;
  }
  try {
    const value = JSON.parse(serialized) as Record<string, unknown>;
    return {
      colorTheme: includes(COLOR_THEME_OPTIONS, value.colorTheme)
        ? value.colorTheme
        : DEFAULT_APPEARANCE.colorTheme,
      darkPalette: includes(DARK_PALETTE_OPTIONS, value.darkPalette)
        ? value.darkPalette
        : DEFAULT_APPEARANCE.darkPalette,
      textSize: includes(TEXT_SIZE_OPTIONS, value.textSize)
        ? value.textSize
        : DEFAULT_APPEARANCE.textSize,
      showSecurityWarnings: value.showSecurityWarnings === true,
      palettes: parseThemePalettes(value.palettes),
    };
  } catch {
    return DEFAULT_APPEARANCE;
  }
}

export function readAppearancePreference(
  storage: AppearanceStorage,
): AppearancePreference {
  try {
    return parseAppearancePreference(storage.getItem(APPEARANCE_STORAGE_KEY));
  } catch {
    return DEFAULT_APPEARANCE;
  }
}

export function appearanceStorage(
  host: AppearanceStorageHost,
): AppearanceStorage | null {
  try {
    return host.localStorage;
  } catch {
    return null;
  }
}

export function readHostAppearancePreference(
  host: AppearanceStorageHost,
): AppearancePreference {
  const storage = appearanceStorage(host);
  return storage === null
    ? DEFAULT_APPEARANCE
    : readAppearancePreference(storage);
}

export function storeAppearancePreference(
  storage: AppearanceStorage,
  preference: AppearancePreference,
) {
  try {
    storage.setItem(APPEARANCE_STORAGE_KEY, JSON.stringify(preference));
  } catch {
    // Appearance preferences are best-effort and must never block the app.
  }
}

export function storeHostAppearancePreference(
  host: AppearanceStorageHost,
  preference: AppearancePreference,
) {
  const storage = appearanceStorage(host);
  if (storage !== null) {
    storeAppearancePreference(storage, preference);
  }
}

export function subscribeToAppearancePreference(
  target: AppearanceStorageEventTarget,
  storage: AppearanceStorage,
  listener: (preference: AppearancePreference) => void,
) {
  const handleStorage = (event: AppearanceStorageEvent) => {
    if (
      (event.key !== APPEARANCE_STORAGE_KEY && event.key !== null) ||
      (event.storageArea !== null && event.storageArea !== storage)
    ) {
      return;
    }
    listener(parseAppearancePreference(event.newValue));
  };
  target.addEventListener("storage", handleStorage);
  return () => target.removeEventListener("storage", handleStorage);
}

export function resolveColorTheme(
  preference: ColorThemePreference,
  systemPrefersDark: boolean,
): ResolvedColorTheme {
  if (preference === "system") {
    return systemPrefersDark ? "dark" : "light";
  }
  return preference;
}

export function applyAppearance(
  root: AppearanceRoot,
  preference: AppearancePreference,
  systemPrefersDark: boolean,
) {
  const resolved = resolveColorTheme(preference.colorTheme, systemPrefersDark);
  root.setAttribute("data-theme", resolved);
  root.setAttribute("data-palette", preference.darkPalette);
  root.setAttribute("data-theme-preference", preference.colorTheme);
  root.setAttribute("data-text-size", preference.textSize);
  for (const name of PALETTE_CSS_VARIABLES) {
    root.style.removeProperty(name);
  }
  const palette = preference.palettes[resolved];
  if (
    !(resolved === "dark" && preference.darkPalette !== "colossus") &&
    !isDefaultPalette(resolved, palette)
  ) {
    for (const [name, value] of Object.entries(
      paletteCssVariables(resolved, palette),
    )) {
      root.style.setProperty(name, value);
    }
  }
  return resolved;
}
