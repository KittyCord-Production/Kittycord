import { addGifPickerButton, updateGifPickerButton } from "@api/GifPicker";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { getLegacyUserSetting } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { readPublicKlipyGifs } from "./klipyWeb";

const providerOptions = [
    { label: "Tenor", value: "tenor" },
    { label: "Giphy", value: "giphy" },
    { label: "Klipy", value: "klipy" },
] as const;

type Provider = typeof providerOptions[number]["value"];

interface GifItem {
    id: string;
    provider: Provider;
    title: string;
    url: string;
    preview?: string;
    width: number;
    height: number;
}

interface TrendingCategory {
    name: string;
    src: string;
}

// Public client keys matching upstream Equicord's tenor.ts & giphy.ts
const TENOR_KEY = "3Z0688EVWYKH";
const GIPHY_KEY = "Gc7131jiJuvI7IdN0HZ1D7nh0ow5BU6g";
const MAX_PAGE_SIZE = 50;
const KLIPY_PREVIEW_FORMAT = "tinywebp";
const KLIPY_PAGE_SIZE = 20;
const klipyRetryAt = new Map<string, number>();

class KlipyRateLimited extends Error {
    constructor() {
        super("Klipy is rate limited");
    }
}

async function getKlipy<T>(url: string, query: Record<string, string | number>): Promise<T> {
    if (Date.now() < Math.max(klipyRetryAt.get(url) ?? 0, klipyRetryAt.get("*") ?? 0)) {
        throw new KlipyRateLimited();
    }

    try {
        const { body } = await RestAPI.get<T>({ url, query });
        return body;
    } catch (error) {
        const response = error as { status?: number; body?: { retry_after?: number; global?: boolean }; headers?: Record<string, string> };
        if (response?.status !== 429) throw error;

        const retryAfter = Number(response.body?.retry_after ?? response.headers?.["retry-after"]);
        const seconds = Number.isFinite(retryAfter) && retryAfter > 0 ? retryAfter : 30;
        const bucket = response.body?.global ? "*" : url;
        klipyRetryAt.set(bucket, Math.max(klipyRetryAt.get(bucket) ?? 0, Date.now() + seconds * 1000));
        throw new KlipyRateLimited();
    }
}
const providerFailures = new Set<string>();

function reportProviderFailure(provider: Provider, error: unknown): void {
    const message = error instanceof Error ? error.message : String(error);
    const reason = message.replace(/https?:\/\/\S+/g, "[URL]");
    const key = provider + ": " + reason;
    if (providerFailures.has(key)) return;
    providerFailures.add(key);
    log.warn(key);
}

function getLocale(): string {
    return String(getLegacyUserSetting("locale", "en-US") || "en-US");
}

function getTenorLocale(): string {
    return getLocale().replace("-", "_").toLowerCase();
}

function getGiphyLang(): string {
    const locale = getLocale().toLowerCase();
    if (locale.startsWith("zh")) {
        return locale.includes("tw") || locale.includes("hant") ? "zh-TW" : "zh-CN";
    }
    return locale.split("-")[0] || "en";
}

function selectedProviders(): Provider[] {
    const saved = Storage.get<Provider | Provider[]>("provider", ["tenor"]);
    const configured = Array.isArray(saved) ? saved : [saved];
    const valid = new Set<string>(providerOptions.map(o => o.value));
    const ordered: Provider[] = [];
    for (const p of configured) {
        if (typeof p === "string" && valid.has(p) && !ordered.includes(p as Provider)) {
            ordered.push(p as Provider);
        }
    }
    return ordered.length ? ordered : ["tenor"];
}

function primaryProvider(): Provider {
    return selectedProviders().find(p => p !== "klipy") ?? "klipy";
}

let active = false;

function normalizeGif(
    provider: Provider, id: unknown, title: unknown, url: unknown,
    src: unknown, width: unknown, height: unknown,
): GifItem[] {
    if (typeof url !== "string" || !/^https:\/\/[^\s<>]+$/.test(url)) return [];
    const name = typeof title === "string" && title.trim() ? title.trim() : "GIF";
    const source = providerOptions.find(o => o.value === provider)?.label ?? provider;
    const safeId = typeof id === "string" || typeof id === "number" ? String(id) : url;
    const preview = typeof src === "string" && /^https:\/\/[^\s<>]+$/.test(src) ? src : undefined;
    const w = Number(width);
    const h = Number(height);
    return [{
        id: provider + ":" + safeId, provider, title: name + " · " + source, url, preview,
        width: w > 0 && Number.isFinite(w) ? w : 1,
        height: h > 0 && Number.isFinite(h) ? h : 1,
    }];
}

async function fetchTenorPaginated(path: string, limit: number, extra: Record<string, string> = {}): Promise<GifItem[]> {
    const pageSize = Math.min(limit, MAX_PAGE_SIZE);
    const items: GifItem[] = [];
    const seen = new Set<string>();
    let pos = "";

    while (items.length < limit) {
        const params = new URLSearchParams({
            key: TENOR_KEY,
            locale: getTenorLocale(),
            limit: String(Math.min(limit - items.length, pageSize)),
            ...extra,
            ...(pos ? { pos } : {}),
        });
        const data = await (async () => {
            const res = await fetch(`https://api.tenor.com/v1${path}?${params}`);
            if (!res.ok) throw new Error(`Tenor request failed (${res.status})`);
            return res.json<{
                next?: string;
                results?: {
                    id?: string;
                    title?: string;
                    h1_title?: string;
                    itemurl?: string;
                    media?: Array<Record<string, { url?: string; dims?: [number, number]; }>>;
                }[];
            }>();
        })().catch(error => {
            if (!items.length) throw error;
            reportProviderFailure("tenor", error);
            return undefined;
        });
        if (!data) break;
        const page = Array.isArray(data.results) ? data.results : [];
        if (!page.length) break;

        const prevLen = items.length;
        for (const item of page) {
            const idKey = String(item.id ?? item.itemurl ?? "");
            if (!idKey || seen.has(idKey)) continue;
            seen.add(idKey);
            const media = item.media?.[0];
            const preview = media?.tinygif?.url ? media.tinygif : media?.gif;
            items.push(
                ...normalizeGif(
                    "tenor",
                    item.id,
                    item.title || item.h1_title,
                    item.itemurl,
                    preview?.url,
                    preview?.dims?.[0],
                    preview?.dims?.[1],
                ),
            );
            if (items.length >= limit) break;
        }
        if (items.length === prevLen) break;
        if (!data.next || data.next === pos) break;
        pos = data.next;
    }

    return items;
}

async function fetchGiphyPaginated(path: string, limit: number, extra: Record<string, string> = {}): Promise<GifItem[]> {
    const pageCount = Math.ceil(limit / MAX_PAGE_SIZE);
    const pages = await Promise.allSettled(
        Array.from({ length: pageCount }, async (_, i) => {
            const offset = i * MAX_PAGE_SIZE;
            const params = new URLSearchParams({
                api_key: GIPHY_KEY,
                lang: getGiphyLang(),
                limit: String(Math.min(MAX_PAGE_SIZE, limit - offset)),
                offset: String(offset),
                ...extra,
            });
            const res = await fetch(`https://api.giphy.com/v1${path}?${params}`);
            if (!res.ok) throw new Error(`Giphy request failed (${res.status})`);
            const data = await res.json<{
                data?: {
                    id?: string;
                    title?: string;
                    url?: string;
                    images?: Record<string, { url?: string; width?: string; height?: string; }>;
                }[];
            }>();
            return Array.isArray(data.data) ? data.data : [];
        }),
    );

    const first = pages[0];
    if (pages.every(page => page.status === "rejected") && first?.status === "rejected") throw first.reason;

    const unique = new Map<string, GifItem>();
    for (const item of pages.flatMap(page => page.status === "fulfilled" ? page.value : [])) {
        const preview = item.images?.fixed_height?.url ? item.images.fixed_height : item.images?.original;
        for (const normalized of normalizeGif("giphy", item.id, item.title, item.url, preview?.url, preview?.width, preview?.height)) {
            if (!unique.has(normalized.id)) unique.set(normalized.id, normalized);
        }
    }
    return [...unique.values()].slice(0, limit);
}

async function searchProvider(provider: Provider, term: string, limit = 20): Promise<GifItem[]> {
    if (provider === "klipy") {
        try {
            const body = await getKlipy<{ id?: string; title?: string; url?: string; gif_src?: string; src?: string; width?: number; height?: number; }[]>(
                term ? "/gifs/search" : "/gifs/trending-gifs",
                {
                    ...(term ? { q: term } : {}),
                    limit: Math.min(limit, KLIPY_PAGE_SIZE),
                    locale: getLocale(),
                    media_format: KLIPY_PREVIEW_FORMAT,
                },
            );
            return (Array.isArray(body) ? body : []).flatMap(item =>
                normalizeGif(provider, item.id, item.title, item.url,
                    item.src?.split(/[?#]/)[0].endsWith(".webp") ? item.src : item.gif_src ?? item.src,
                    item.width, item.height)
            ).slice(0, limit);
        } catch (error) {
            if (!(error instanceof KlipyRateLimited)) throw error;
            try {
                const page = await fetch(term ? "https://klipy.com/search/" + encodeURIComponent(term) : "https://klipy.com/gifs");
                if (!page.ok) throw new Error("Klipy public page failed (" + page.status + ")");
                return readPublicKlipyGifs(await page.text(), Math.min(limit, KLIPY_PAGE_SIZE)).flatMap(
                    ({ slug, title, url, preview }) =>
                        normalizeGif(provider, "web:" + slug, title, url, preview.url, preview.width, preview.height),
                );
            } catch (fallbackError) {
                reportProviderFailure(provider, fallbackError);
                throw error;
            }
        }
    }

    if (provider === "tenor") {
        return fetchTenorPaginated(term ? "/search" : "/trending", limit, term ? { q: term } : {});
    }

    return fetchGiphyPaginated(term ? "/gifs/search" : "/gifs/trending", limit, term ? { q: term } : {});
}

async function fetchCategoryPage(provider: Provider): Promise<{ categories: TrendingCategory[]; preview?: string; }> {
    try {
        if (provider === "tenor") {
            const params = new URLSearchParams({ key: TENOR_KEY, locale: getTenorLocale(), type: "featured" });
            const res = await fetch(`https://api.tenor.com/v1/categories?${params}`);
            if (!res.ok) return { categories: [] };
            const data = await res.json<{ tags?: { searchterm?: string; image?: string; }[]; }>();
            const categories = (data.tags ?? [])
                .filter((t): t is { searchterm: string; image: string; } => Boolean(t?.searchterm && t?.image))
                .map(t => ({ name: t.searchterm, src: t.image }));
            return { categories, preview: categories[0]?.src };
        }
        if (provider === "giphy") {
            const params = new URLSearchParams({ api_key: GIPHY_KEY, lang: getGiphyLang() });
            const res = await fetch(`https://api.giphy.com/v1/gifs/categories?${params}`);
            if (!res.ok) return { categories: [] };
            const data = await res.json<{ data?: { name?: string; gif?: { images?: { fixed_height?: { url?: string; }; }; }; }[]; }>();
            const categories = (data.data ?? [])
                .map(c => ({ name: c.name ?? "", src: c.gif?.images?.fixed_height?.url ?? "" }))
                .filter(c => Boolean(c.name && c.src));
            return { categories, preview: categories[0]?.src };
        }
        const body = await getKlipy<{ categories?: { name?: string; src?: string; }[]; gifs?: { src?: string; }[]; }>(
            "/gifs/trending",
            { locale: getLocale(), media_format: KLIPY_PREVIEW_FORMAT },
        );
        const categories = (body?.categories ?? [])
            .filter((c): c is { name: string; src: string; } => Boolean(c?.name && c?.src));
        return { categories, preview: body?.gifs?.[0]?.src };
    } catch (error) {
        reportProviderFailure(provider, error);
        return { categories: [] };
    }
}

async function fetchSuggestions(term: string, provider: Provider = primaryProvider()): Promise<string[]> {
    if (!term) return [];
    try {
        if (provider === "klipy") {
            const body = await getKlipy<string[]>("/gifs/suggest", { q: term, locale: getLocale(), limit: 5 });
            return Array.isArray(body) ? body.filter(item => typeof item === "string") : [];
        }
        if (provider === "tenor") {
            const params = new URLSearchParams({ key: TENOR_KEY, locale: getTenorLocale(), q: term, limit: "5" });
            const res = await fetch(`https://api.tenor.com/v1/search_suggestions?${params}`);
            if (!res.ok) return [];
            const data = await res.json<{ results?: string[]; }>();
            return Array.isArray(data.results) ? data.results.filter(s => typeof s === "string") : [];
        }
        const params = new URLSearchParams({ api_key: GIPHY_KEY, lang: getGiphyLang(), q: term, limit: "5" });
        const res = await fetch(`https://api.giphy.com/v1/gifs/search/tags?${params}`);
        if (!res.ok) return [];
        const data = await res.json<{ data?: { name?: string; }[]; }>();
        return (data.data ?? []).map(t => t.name ?? "").filter(Boolean);
    } catch {
        return [];
    }
}

function registerShare(item: GifItem, term: string) {
    const sep = item.id.indexOf(":");
    const provider = sep >= 0 ? item.id.slice(0, sep) : item.provider;
    const originalId = sep >= 0 ? item.id.slice(sep + 1) : item.id;
    if (provider === "tenor") {
        const params = new URLSearchParams({
            key: TENOR_KEY,
            locale: getTenorLocale(),
            id: originalId,
            q: term,
        });
        void fetch(`https://api.tenor.com/v1/registershare?${params}`).catch(() => {});
    } else if (provider === "klipy" && !originalId.startsWith("web:")) {
        void RestAPI.post({ url: "/gifs/select", body: { id: originalId, q: term } }).catch(() => {});
    }
}

function interleave(settled: PromiseSettledResult<GifItem[]>[], limit: number): GifItem[] {
    const pages = settled.flatMap(page => page.status === "fulfilled" ? [page.value] : []);
    const items: GifItem[] = [];
    const rows = Math.min(limit, Math.max(0, ...pages.map(page => page.length)));
    for (let index = 0; index < rows; index++) {
        for (const page of pages) {
            if (page[index]) items.push(page[index]);
        }
    }
    return items;
}

const PICKER_ID = "gif-provider-search";
type PickerMode = "home" | "loading" | "results" | "empty" | "error" | "rate-limited";
let pickerMode: PickerMode = "home";
let pickerQuery = "";
let pickerTrending = false;
let pickerItems: GifItem[] = [];
let pickerSuggestions: string[] = [];
let pickerTimer = 0;
let pickerRequest = 0;
const pickerCategories = new Map<string, Awaited<ReturnType<typeof fetchCategoryPage>>>();
let pickerCategoryPage: Awaited<ReturnType<typeof fetchCategoryPage>> = { categories: [] };

function publishPicker(): void {
    if (!active) return;
    updateGifPickerButton(PICKER_ID, {
        providers: selectedProviders(),
        query: pickerQuery,
        trending: pickerTrending,
        mode: pickerMode,
        request: pickerRequest,
        items: pickerItems,
        suggestions: pickerSuggestions,
        categories: pickerCategoryPage.categories,
        trendingPreview: pickerCategoryPage.preview ?? "",
    });
}

function queuePickerSearch(delay = 0): void {
    clearTimeout(pickerTimer);
    const request = ++pickerRequest;
    pickerMode = pickerQuery.trim() || pickerTrending ? "loading" : "home";
    pickerItems = [];
    pickerSuggestions = [];
    publishPicker();
    if (active) pickerTimer = setTimeout(() => void loadPicker(request), delay);
}

async function loadPicker(request: number): Promise<void> {
    if (!active || request !== pickerRequest) return;
    const term = pickerQuery.trim();
    const chosen = selectedProviders();
    const primary = primaryProvider();
    if (pickerMode === "home") {
        // Keep the selected provider's categories when available. If it is
        // offline, the other selected providers can still fill the home page.
        for (const provider of [primary, ...chosen.filter(provider => provider !== primary)]) {
            const key = provider + ":" + getLocale();
            const page = pickerCategories.get(key) ?? await fetchCategoryPage(provider);
            if (!active || request !== pickerRequest) return;
            if (!page.categories.length) continue;
            pickerCategories.set(key, page);
            pickerCategoryPage = page;
            publishPicker();
            return;
        }
        return;
    }

    const limit = pickerTrending ? 50 : 100;
    const settled = await Promise.allSettled(chosen.map(provider => searchProvider(provider, term, limit)));
    if (!active || request !== pickerRequest) return;
    for (const [index, page] of settled.entries()) {
        if (page.status === "rejected") reportProviderFailure(chosen[index], page.reason);
    }
    pickerItems = interleave(settled, limit);
    pickerMode = "empty";
    if (pickerItems.length) {
        pickerMode = "results";
    } else if (settled.every(page => page.status === "rejected")) {
        pickerMode = settled.some(page => page.reason instanceof KlipyRateLimited) ? "rate-limited" : "error";
    }
    publishPicker();

    if (term && pickerItems.length) {
        const items = await fetchSuggestions(term, primary);
        if (!active || request !== pickerRequest) return;
        pickerSuggestions = items;
        publishPicker();
    }
}

async function onPickerAction(event: Equicord.UiClickEvent): Promise<void> {
    const action = event.action ?? "";
    const chosen = selectedProviders();
    const provider = providerOptions.find(option => action === "provider:" + option.value)?.value;
    if (provider) {
        const next = chosen.includes(provider) ? chosen.filter(item => item !== provider) : [...chosen, provider];
        if (next.length) {
            Storage.set("provider", next);
            pickerCategoryPage = { categories: [] };
            queuePickerSearch();
        }
        return;
    }

    if (action === "open" || action === "home" || action === "trending" || action === "clear" || action === "query"
        || action.startsWith("category:") || action.startsWith("suggestion:")) {
        const term = ["open", "home", "trending", "clear"].includes(action) ? "" : event.value;
        if (typeof term !== "string") return;
        pickerQuery = term;
        pickerTrending = action === "trending";
        queuePickerSearch(action === "query" ? 250 : 0);
        return;
    }

    if (action !== "pick") return;
    const item = pickerItems.find(item => item.id === event.value);
    if (!item) return;
    const channelId = event.channelId;
    if (!channelId || channelId === "0") {
        showToast?.("Could not find the channel to send this GIF.", "critical");
        return;
    }
    const term = pickerQuery.trim();
    try {
        const res = await RestAPI.post({ url: "/channels/" + channelId + "/messages", body: { content: item.url } });
        if (!res.ok) throw new Error("GIF send failed");
        registerShare(item, term);
    } catch {
        showToast?.("Could not send GIF.", "critical");
    }
}

const settings = definePluginSettings({
    provider: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            const chosen = selectedProviders();
            return {
                type: "stack",
                gap: 8,
                children: providerOptions.map(option => ({
                    type: "switch" as const,
                    id: option.value,
                    label: option.label,
                    value: chosen.includes(option.value),
                    action: option.value,
                    disabled: chosen.length === 1 && chosen[0] === option.value,
                })),
            };
        },
        onAction(action: string, value?: string) {
            const option = providerOptions.find(p => p.value === action);
            if (!option) return;
            const next = selectedProviders().filter(p => p !== option.value);
            if (value === "true") next.push(option.value);
            if (!next.length) return;
            Storage.set("provider", next);
            pickerCategoryPage = { categories: [] };
            queuePickerSearch();
        },
    },
});

definePlugin({
    name: "GifProviderSwitcher",
    description: "Allows you to use Tenor or Giphy GIF search instead of Klipy",
    tags: ["Media", "Chat", "Emotes"],
    authors: [Devs.Lunascape, Devs.Ven],
    isVencord: true,
    settings,

    start() {
        active = true;
        addGifPickerButton(PICKER_ID, {
            label: "GifProviderSwitcher",
            onAction: onPickerAction,
        });
        publishPicker();
    },

    stop() {
        active = false;
        clearTimeout(pickerTimer);
        pickerRequest++;
        pickerQuery = "";
        pickerTrending = false;
        pickerMode = "home";
        pickerItems = [];
        pickerSuggestions = [];
        pickerCategories.clear();
        pickerCategoryPage = { categories: [] };
    },
});
