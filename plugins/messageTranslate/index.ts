import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, MessageStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { confirmAction } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    targetLanguage: {
        type: OptionType.STRING,
        description: "Target language code for translations (e.g. en, es, fr, de, ja).",
        default: "en",
        onChange() {
            failed.clear();
            messageCache.clear();
            for (const remove of accessoryCleanups.values()) remove();
            accessoryCleanups.clear();
        },
    },
    excludedLanguages: {
        type: OptionType.STRING,
        description: "Language codes to exclude from translation (e.g. en, es, fr, de, ja).",
        default: "en",
        onChange() {
            failed.clear();
        },
    },
    confidenceRequirement: {
        type: OptionType.SLIDER,
        description: "Minimum confidence (0 to 1) required to show a translation.",
        markers: [0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1],
        default: 0.8,
        onChange() {
            failed.clear();
        },
    },
    autoTranslate: {
        type: OptionType.BOOLEAN,
        description: "Automatically translate messages as they appear.",
        default: true,
    },
    skipOwnMessages: {
        type: OptionType.BOOLEAN,
        description: "Do not translate your own messages.",
        default: true,
    },
    skipBotMessages: {
        type: OptionType.BOOLEAN,
        description: "Do not translate bot messages.",
        default: false,
    },
    ignoredGuilds: {
        type: OptionType.STRING,
        description: "Comma-separated list of server IDs to not translate in.",
        default: "",
    },
    ignoredChannels: {
        type: OptionType.STRING,
        description: "Comma-separated list of channel IDs to not translate in.",
        default: "",
    },
    ignoredUsers: {
        type: OptionType.STRING,
        description: "Comma-separated list of user IDs to not translate.",
        default: "",
    },
    showIndicator: {
        type: OptionType.BOOLEAN,
        description: "Append a small (translated) indicator to translated messages.",
        default: true,
        onChange() {
            refreshAllAccessories();
        },
    },
    showOriginal: {
        type: OptionType.SELECT,
        description: "Show the original and translated text.",
        options: [
            { label: "Don't show original.", value: "no-orig", default: true },
            { label: "Show original in subtext", value: "orig-in-subtext" },
            { label: "Show original message, translation in subtext", value: "trans-in-subtext" },
        ],
        onChange() {
            refreshAllAccessories();
        },
    },
});

interface TranslateResponse {
    src?: string;
    confidence?: number;
    sentences?: { trans?: string; }[];
}

interface CachedTranslation {
    original: string;
    translated: string;
    sourceLang: string;
}

const CHANNEL_OVERRIDES = "MessageTranslate_channelOverrides";
const MAX_CACHE = 200;

const messageCache = new Map<string, CachedTranslation>();
const inProgress = new Map<string, string>();
const failed = new Map<string, string>();
const accessoryCleanups = new Map<string, () => void>();
let running = false;

function refreshAllAccessories(): void {
    if (!running) return;
    for (const [messageId, entry] of messageCache.entries()) {
        if (accessoryCleanups.has(messageId)) {
            attachTranslationAccessory(messageId, entry);
        }
    }
}

function parseList(value: string): Set<string> {
    return new Set(
        String(value ?? "")
            .split(",")
            .map(s => s.trim().toLowerCase())
            .filter(Boolean),
    );
}

function getExcludedLanguages(): Set<string> {
    return parseList(settings.store.excludedLanguages);
}

function getIgnoredGuilds(): Set<string> {
    return parseList(settings.store.ignoredGuilds);
}

function getIgnoredChannels(): Set<string> {
    return parseList(settings.store.ignoredChannels);
}

function getIgnoredUsers(): Set<string> {
    return parseList(settings.store.ignoredUsers);
}

function isAutoTranslateEnabledForChannel(channelId: string | undefined): boolean {
    const overrides = Storage.get<Record<string, boolean>>(CHANNEL_OVERRIDES, {});
    if (channelId && typeof overrides[channelId] === "boolean") {
        return overrides[channelId];
    }
    return settings.store.autoTranslate;
}

function shouldAutoTranslate(msg: Record<string, any>): boolean {
    if (!msg?.id || !msg?.content || typeof msg.content !== "string") return false;
    const text = msg.content.trim();
    if (!text) return false;
    const messageId = String(msg.id);
    if (failed.get(messageId) === text) return false;

    const channelId = msg.channel_id ? String(msg.channel_id) : undefined;
    if (!isAutoTranslateEnabledForChannel(channelId)) return false;

    if (settings.store.skipOwnMessages) {
        const meId = UserStore.getCurrentUser()?.id;
        if (meId && String(msg.author?.id ?? "") === String(meId)) return false;
    }

    if (settings.store.skipBotMessages && msg.author?.bot) return false;

    if (msg.author?.id && getIgnoredUsers().has(String(msg.author.id).toLowerCase())) return false;
    if (channelId && getIgnoredChannels().has(channelId.toLowerCase())) return false;

    const guildId = msg.guild_id ?? (channelId ? ChannelStore.getChannel(channelId)?.guild_id : undefined);
    if (guildId && getIgnoredGuilds().has(String(guildId).toLowerCase())) return false;

    return true;
}

async function fetchTranslation(text: string, targetLang: string): Promise<TranslateResponse> {
    const query = new URLSearchParams({
        client: "gtx",
        sl: "auto",
        tl: targetLang,
        dt: "t",
        dj: "1",
        q: text,
    });
    const response = await fetch(`https://translate.googleapis.com/translate_a/single?${query}`);
    if (response.ok) {
        return await response.json<TranslateResponse>();
    }
    if (response.status === 429 || response.status === 403 || response.status >= 500) {
        const fallbackQuery = new URLSearchParams({
            client: "dict-chrome-ex",
            sl: "auto",
            tl: targetLang,
            q: text,
        });
        const fallback = await fetch(`https://clients5.google.com/translate_a/t?${fallbackQuery}`);
        if (fallback.ok) {
            const data = await fallback.json<unknown>();
            const first: unknown = Array.isArray(data) && Array.isArray(data[0]) ? data[0] : data;
            if (Array.isArray(first) && typeof first[0] === "string") {
                return {
                    src: typeof first[1] === "string" ? first[1] : undefined,
                    sentences: [{ trans: first[0] }],
                };
            }
        }
    }
    throw new Error(`Translation HTTP ${response.status}`);
}

function removeMessageAccessory(messageId: string): void {
    const remove = accessoryCleanups.get(messageId);
    if (remove) {
        remove();
        accessoryCleanups.delete(messageId);
    }
}

function attachTranslationAccessory(messageId: string, entry: CachedTranslation): void {
    if (!running) return;
    removeMessageAccessory(messageId);
    const indicator = settings.store.showIndicator ? ` (translated from ${entry.sourceLang})` : "";
    const text = settings.store.showOriginal === "orig-in-subtext"
        ? `${entry.translated} — Original: ${entry.original}${indicator}`
        : `${entry.translated}${indicator}`;

    const remove = addMessageAccessoryButton(
        `message-translate-${messageId}`,
        {
            icon: "icons/Language.svg",
            text,
            tooltip: `Translated from ${entry.sourceLang}`,
            color: "muted",
            onClick() {
                confirmAction({
                    title: "Message Translation",
                    body: translationBody(entry.original, entry),
                    confirmText: "Copy Translation",
                    onConfirm: () => { copyToClipboard?.(entry.translated); },
                });
            },
        },
        messageId,
    );
    accessoryCleanups.set(messageId, remove);
    if (accessoryCleanups.size > MAX_CACHE) {
        const oldest = accessoryCleanups.keys().next().value;
        if (oldest !== undefined) removeMessageAccessory(oldest);
    }
}

async function autoTranslateMessage(msg: Record<string, any>): Promise<void> {
    if (!shouldAutoTranslate(msg)) return;
    const messageId = String(msg.id);
    const text = String(msg.content).trim();

    const cached = messageCache.get(messageId);
    if (cached && cached.original === text) {
        attachTranslationAccessory(messageId, cached);
        return;
    }
    if (inProgress.get(messageId) === text) return;

    inProgress.set(messageId, text);
    try {
        const targetLang = settings.store.targetLanguage.trim().toLowerCase() || "en";
        const data = await fetchTranslation(text, targetLang);
        if (!running || inProgress.get(messageId) !== text) return;
        const sourceLang = String(data.src ?? "").trim().toLowerCase();
        const confidence = typeof data.confidence === "number" ? data.confidence : 1;

        if (
            !sourceLang ||
            sourceLang === targetLang ||
            confidence < settings.store.confidenceRequirement ||
            getExcludedLanguages().has(sourceLang)
        ) {
            failed.set(messageId, text);
            return;
        }

        const translatedText = data.sentences?.map(s => s.trans ?? "").filter(Boolean).join("") ?? "";
        if (!translatedText || translatedText === text) {
            failed.set(messageId, text);
            return;
        }

        const entry: CachedTranslation = {
            original: text,
            translated: translatedText,
            sourceLang: data.src || sourceLang,
        };
        messageCache.set(messageId, entry);
        if (messageCache.size > MAX_CACHE) {
            const oldest = messageCache.keys().next().value;
            if (oldest !== undefined) {
                messageCache.delete(oldest);
            }
        }
        attachTranslationAccessory(messageId, entry);
    } catch (error) {
        log.warn(`translation failed: ${error instanceof Error ? error.message : String(error)}`);
        if (inProgress.get(messageId) === text) failed.set(messageId, text);
    } finally {
        if (inProgress.get(messageId) === text) inProgress.delete(messageId);
        if (failed.size > MAX_CACHE) {
            const oldest = failed.keys().next().value;
            if (oldest !== undefined) failed.delete(oldest);
        }
    }
}

function translationBody(original: string, result: CachedTranslation): string {
    const indicator = settings.store.showIndicator ? `\n\nTranslated from ${result.sourceLang}` : "";
    switch (settings.store.showOriginal) {
        case "orig-in-subtext":
            return `${result.translated}\n\nOriginal:\n${original}${indicator}`;
        case "trans-in-subtext":
            return `${original}\n\nTranslation:\n${result.translated}${indicator}`;
        case "no-orig":
        default:
            return result.translated + indicator;
    }
}

definePlugin({
    name: "MessageTranslate",
    description: "Auto translate messages to your language with caching, per-channel toggles, and more options.",
    tags: ["Chat", "Utility"],
    authors: [Devs.creations],
    settings,

    start() {
        running = true;
    },

    stop() {
        running = false;
        for (const remove of accessoryCleanups.values()) remove();
        accessoryCleanups.clear();
        messageCache.clear();
        inProgress.clear();
        failed.clear();
    },

    gateway: {
        MESSAGE_CREATE(data: Record<string, any>) {
            void autoTranslateMessage(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (!data?.id || typeof data.content !== "string") return;
            const messageId = String(data.id);
            const trimmed = data.content.trim();
            const cached = messageCache.get(messageId);
            if (cached && cached.original !== trimmed) {
                messageCache.delete(messageId);
                failed.delete(messageId);
                removeMessageAccessory(messageId);
            }
            if (inProgress.get(messageId) !== trimmed) {
                inProgress.delete(messageId);
            }
            const full = data.author ? data : { ...MessageStore.getMessage(String(data.channel_id ?? ""), messageId), ...data };
            void autoTranslateMessage(full);
        },
        MESSAGE_DELETE(data: Record<string, any>) {
            if (!data?.id) return;
            const messageId = String(data.id);
            messageCache.delete(messageId);
            inProgress.delete(messageId);
            failed.delete(messageId);
            removeMessageAccessory(messageId);
        },
    },
});
