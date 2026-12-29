import { create } from "zustand";
import { SupportedLocale, TranslationSchema } from "./types";
import { ru } from "./locales/ru";
import { en } from "./locales/en";

const translations: Record<SupportedLocale, () => Promise<TranslationSchema>> = {
  ru: async () => ru,
  en: async () => en,
  "zh-CN": async () => (await import("./locales/zh-CN")).zhCN,
  es: async () => (await import("./locales/es")).es,
  fr: async () => (await import("./locales/fr")).fr,
  "pt-BR": async () => (await import("./locales/pt-BR")).ptBR,
  ja: async () => (await import("./locales/ja")).ja,
  ko: async () => (await import("./locales/ko")).ko,
  de: async () => (await import("./locales/de")).de,
  bn: async () => (await import("./locales/bn")).bn,
};

interface I18nState {
  locale: SupportedLocale;
  setLocale: (locale: SupportedLocale) => Promise<void>;
  t: TranslationSchema;
}

const STORAGE_KEY = "diskspace_locale";
const LEGACY_STORAGE_KEY = "freemydisk_locale";

export const getDefaultLocale = (): SupportedLocale => {
  // Keep legacy English-string component tests deterministic unless they pick a locale explicitly.
  const meta = import.meta as unknown as { env?: { MODE?: string } };
  if (typeof import.meta !== "undefined" && meta.env?.MODE === "test") {
    return "en";
  }
  return "ru";
};

const getSavedLocale = (): SupportedLocale => {
  try {
    const saved = (localStorage.getItem(STORAGE_KEY) ||
      localStorage.getItem(LEGACY_STORAGE_KEY)) as SupportedLocale | null;
    if (saved && Object.hasOwn(translations, saved)) {
      return saved;
    }
  } catch {
    // ignore
  }
  return getDefaultLocale();
};

const saved = getSavedLocale();
const initial = saved === "en" || saved === "ru" ? saved : getDefaultLocale();
let request = 0;

export const useI18nStore = create<I18nState>((set) => ({
  locale: initial,
  t: initial === "en" ? en : ru,
  setLocale: async (locale) => {
    const id = ++request;
    let t: TranslationSchema;
    try {
      t = await translations[locale]();
    } catch (error) {
      console.error("Failed to load language", locale, error);
      return;
    }
    if (request !== id) return;
    try {
      localStorage.setItem(STORAGE_KEY, locale);
    } catch {
      // ignore
    }
    set({ locale, t });
  },
}));

export const localeReady = initial === saved ? Promise.resolve() : useI18nStore.getState().setLocale(saved);

export * from "./types";
export * from "./ru-catalog";
