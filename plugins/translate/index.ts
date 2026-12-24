import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { DeeplLanguages, deeplLanguageToGoogleLanguage, GoogleLanguages, KagiLanguages } from "./languages";
import { getContextMessage } from "../viewRaw/messageContext";

const BUTTON_ID = "translate";
const ICON = "icons/Language.svg";

function languageOptions(source: boolean) {
    const provider = settings.store.service;
    const languages = provider === "kagi" ? KagiLanguages : provider === "google" ? GoogleLanguages : DeeplLanguages;
    return Object.entries(languages)
        .filter(([value]) => source || (value !== "auto" && value !== ""))
        .map(([value, label]) => ({ label, value }));
}

function resetLanguageDefaults() {
    const deepL = settings.store.service.startsWith("deepl");
    settings.store.receivedInput = settings.store.sentInput = deepL ? "" : "auto";
    settings.store.receivedOutput = settings.store.sentOutput = deepL ? "en-us" : "en";
}

interface TranslationResult {
    text: string;
    sourceLanguage: string;
}

const MAX_ACCESSORIES = 100;
const translationAccessories = new Map<string, () => void>();
let running = false;
let shownDeeplQuotaToast = false;

async function translateTextWithMeta(text: string, from: string, to: string): Promise<TranslationResult> {
    const service = settings.store.service;
    if (service === "kagi") {
        const token = settings.store.kagiSession.trim();
        if (!token) throw new Error("Kagi session token is not configured.");

        const response = await fetch("https://translate.kagi.com/api/translate", {
            method: "POST",
            headers: { "Content-Type": "application/json", Cookie: `kagi_session=${token}` },
            body: JSON.stringify({ text, from: from || "auto", to, model: "standard" }),
        });
        if (response.status === 401) throw new Error("Invalid or expired Kagi session token.");
        if (!response.ok) throw new Error(`Kagi Translate HTTP ${response.status}`);
        const data = await response.json<{ translation?: string; detected_language?: { label?: string; }; }>();
        if (!data.translation) throw new Error("Kagi did not return a translation.");
        return {
            text: data.translation,
            sourceLanguage: data.detected_language?.label || from || "auto",
        };
    }

    if (service === "deepl" || service === "deepl-pro") {
        const key = settings.store.deeplApiKey.trim();
        if (!key) {
            settings.store.service = "google";
            resetLanguageDefaults();
            showToast?.("DeepL API key is not set. Resetting to Google Translate.", "warning");
            return googleTranslateWithMeta(text, deeplLanguageToGoogleLanguage(from), deeplLanguageToGoogleLanguage(to));
        }
        const host = service === "deepl-pro" ? "api.deepl.com" : "api-free.deepl.com";
        const body: Record<string, unknown> = { text: [text], target_lang: (to === "en" ? "en-us" : to === "pt" ? "pt-br" : to).toUpperCase() };
        if (from && from !== "auto") body.source_lang = from.toUpperCase().split("-")[0];
        const res = await fetch(`https://${host}/v2/translate`, {
            method: "POST",
            headers: {
                Authorization: `DeepL-Auth-Key ${key}`,
                "Content-Type": "application/json",
            },
            body: JSON.stringify(body),
        });
        if (res.status === 403) throw new Error("Invalid DeepL API key or version.");
        if (res.status === 456) {
            if (!shownDeeplQuotaToast) {
                shownDeeplQuotaToast = true;
                showToast?.("DeepL API quota exceeded. Falling back to Google Translate.", "warning");
            }
            return googleTranslateWithMeta(text, deeplLanguageToGoogleLanguage(from), deeplLanguageToGoogleLanguage(to));
        }
        if (!res.ok) throw new Error(`DeepL HTTP ${res.status}`);
        const data = await res.json();
        const entry = data?.translations?.[0];
        const translated = entry?.text;
        if (typeof translated !== "string") throw new Error("DeepL did not return a translation.");
        const detectedCode = typeof entry?.detected_source_language === "string"
            ? entry.detected_source_language.toLowerCase()
            : from;
        const label = (DeeplLanguages as Record<string, string>)[detectedCode] ?? detectedCode;
        return { text: translated, sourceLanguage: label };
    }

    return googleTranslateWithMeta(text, from, to);
}

async function googleTranslateWithMeta(text: string, from: string, to: string): Promise<TranslationResult> {
    const sl = from || "auto";
    const tl = to || "en";
    const headers = {
        "User-Agent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        Accept: "application/json, text/plain, */*",
    };
    const gtxUrl =
        "https://translate.googleapis.com/translate_a/single?" +
        new URLSearchParams({
            client: "gtx",
            sl,
            tl,
            dt: "t",
            dj: "1",
            source: "input",
            q: text,
        }).toString();
    const res = await fetch(gtxUrl, { headers });
    if (res.ok) {
        const data = await res.json();
        const sentences = Array.isArray(data?.sentences) ? data.sentences : [];
        const translated = sentences.map((s: any) => s?.trans ?? "").join("") || text;
        const srcCode = typeof data?.src === "string" ? data.src : sl;
        const sourceLanguage = (GoogleLanguages as Record<string, string>)[srcCode] ?? srcCode;
        return { text: translated, sourceLanguage };
    }
    if (res.status === 429 || res.status === 403 || res.status >= 500) {
        const fallbackUrl =
            "https://clients5.google.com/translate_a/t?" +
            new URLSearchParams({
                client: "dict-chrome-ex",
                sl,
                tl,
                q: text,
            }).toString();
        const fbRes = await fetch(fallbackUrl, { headers });
        if (fbRes.ok) {
            const fbData = await fbRes.json<any>();
            let translated = text;
            let srcCode = sl;
            if (Array.isArray(fbData)) {
                if (Array.isArray(fbData[0])) {
                    translated = String(fbData[0][0] ?? text);
                    if (typeof fbData[0][1] === "string") srcCode = fbData[0][1];
                } else if (typeof fbData[0] === "string") {
                    translated = fbData[0];
                }
            }
            const sourceLanguage = (GoogleLanguages as Record<string, string>)[srcCode] ?? srcCode;
            return { text: translated, sourceLanguage };
        }
    }
    throw new Error(`Google Translate HTTP ${res.status}`);
}

const settings = definePluginSettings({
    receivedInput: {
        type: OptionType.STRING,
        description: "Language incoming messages are translated from",
        default: "auto",
        hidden: true,
    },
    receivedOutput: {
        type: OptionType.STRING,
        description: "Language incoming messages are translated to",
        default: "en",
        hidden: true,
    },
    sentInput: {
        type: OptionType.STRING,
        description: "Language your messages are translated from",
        default: "auto",
        hidden: true,
    },
    sentOutput: {
        type: OptionType.STRING,
        description: "Language your messages are translated to",
        default: "en",
        hidden: true,
    },
    service: {
        type: OptionType.SELECT,
        description: "Translation provider",
        options: [
            { label: "Google Translate", value: "google", default: true },
            { label: "DeepL Free - API key required", value: "deepl" },
            { label: "DeepL Pro - API key required", value: "deepl-pro" },
            { label: "Kagi Translate - API key required", value: "kagi" },
        ],
        onChange: resetLanguageDefaults,
    },
    deeplApiKey: {
        displayName: "DeepL API Key",
        type: OptionType.STRING,
        description: "Your DeepL API key (from deepl.com/your-account)",
        default: "",
        hidden() { return this.store.service !== "deepl" && this.store.service !== "deepl-pro"; },
    },
    kagiSession: {
        type: OptionType.STRING,
        description: "Your Kagi session token (from kagi.com/settings?p=user_details)",
        default: "",
        hidden() { return this.store.service !== "kagi"; },
    },
    autoTranslate: {
        type: OptionType.BOOLEAN,
        description: "Automatically translate your messages before sending. You can also Shift+click or right-click the translate button to toggle this",
        default: false,
        onChange: refreshButton,
    },
    showAutoTranslateTooltip: {
        type: OptionType.BOOLEAN,
        description: "Show a tooltip on the chat bar button when a message is auto-translated",
        default: true,
    },
    dismissedAutoTranslateAlert: {
        type: OptionType.BOOLEAN,
        default: false,
        hidden: true,
    },
    manageTranslateSettings: {
        type: OptionType.COMPONENT,
        render: (): Equicord.UiNode => ({ type: "button", id: "tr-manage", label: "Customize translation languages & Auto-Translate", action: "open" }),
        onAction: openTranslateModal,
    },
});

function openTranslateModal() {
    const keys = ["receivedInput", "receivedOutput", "sentInput", "sentOutput"] as const;
    const body = (): Equicord.UiNode => ({
        type: "stack",
        gap: 12,
        children: [
            ...keys.flatMap((key): Equicord.UiNode[] => [
                { type: "text", text: settings.def[key].description, weight: 600 },
                { type: "select", id: `tr-${key}`, value: settings.store[key], options: languageOptions(key.endsWith("Input")), grow: true, action: key },
            ]),
            { type: "divider" },
            { type: "switch", id: "tr-auto", label: "Auto Translate", description: settings.def.autoTranslate.description, value: settings.store.autoTranslate, action: "autoTranslate" },
        ],
    });
    const modal = openModal({
        title: "Translate",
        body: body(),
        onAction(action, value) {
            if (action === "autoTranslate") setAutoTranslate(value === undefined ? !settings.store.autoTranslate : value === "true");
            else if (value !== undefined && (keys as readonly string[]).includes(action)) settings.store[action as typeof keys[number]] = value;
            modal.update({ body: body() });
        },
    });
}

const removeSlots: (() => void)[] = [];
let tooltipTimer: number | undefined;

function buttonState() {
    const active = settings.store.autoTranslate;
    return { icon: ICON, active, color: active ? "brand" : "default", tooltip: "Open Translate Modal" };
}

function refreshButton() {
    updateChatBarButton(BUTTON_ID, buttonState());
}

function setAutoTranslate(active: boolean) {
    settings.store.autoTranslate = active;
    refreshButton();
    if (active && !settings.store.dismissedAutoTranslateAlert) {
        const body = (): Equicord.UiNode => ({
            type: "stack",
            gap: 16,
            children: [
                { type: "text", text: "You just enabled Auto Translate! Any message will automatically be translated before being sent." },
                { type: "checkbox", label: "Don't show this again", value: settings.store.dismissedAutoTranslateAlert === true, action: "hide" },
            ],
        });
        const modal = openModal({
            title: "Kittycord Auto-Translate Enabled",
            size: "md",
            body: body(),
            footer: [
                { label: "Got it", variant: "secondary", action: "dismiss" },
                { label: "Disable Auto-Translate", variant: "primary", action: "disable" },
            ],
            onAction(action) {
                if (action === "hide") {
                    settings.store.dismissedAutoTranslateAlert = !settings.store.dismissedAutoTranslateAlert;
                    modal.update({ body: body() });
                    return;
                }
                if (action === "disable") setAutoTranslate(false);
                modal.close();
            },
        });
    }
}

function showTranslationError(error: unknown) {
    showToast?.(`Translate failed: ${error instanceof Error ? error.message : String(error)}`, "danger");
}

function getMessageContent(message: Record<string, any>): string | undefined {
    return message.content || message.message_snapshots?.[0]?.message?.content
        || message.embeds?.find((embed: { type: string }) => embed.type === "auto_moderation_message")?.description;
}

const messageCtxPatch: NavContextMenuPatchCallback = (children, { channelId, messageId }) => {
    const message = channelId && messageId ? MessageStore.getMessage(channelId, messageId) : undefined;
    if (message && !getMessageContent(message)) return;
    const group = findGroupChildrenByChildId("copy-text", children);
    if (!group) return;
    group.splice(group.findIndex(row => row.id === "copy-text") + 1, 0, {
        id: "vc-trans",
        label: "Translate",
        icon: ICON,
        onClick: translateMessage,
    } as Equicord.ContextMenuRow);
};

async function translateMessage(event: Equicord.UiClickEvent) {
    const { channelId, messageId } = event;
    if (!channelId || !messageId) return;
    try {
        const message = await getContextMessage(event);
        if (!message) return;
        const text = getMessageContent(message);
        if (!text?.trim()) return;
        const result = await translateTextWithMeta(text, settings.store.receivedInput, settings.store.receivedOutput);
        if (!running) return;
        const existing = translationAccessories.get(messageId);
        if (existing) {
            existing();
            translationAccessories.delete(messageId);
        }
        if (translationAccessories.size >= MAX_ACCESSORIES) {
            const oldest = translationAccessories.keys().next().value;
            if (oldest !== undefined) {
                translationAccessories.get(oldest)?.();
                translationAccessories.delete(oldest);
            }
        }
        const dispose = addMessageAccessoryButton(
            `translation-${messageId}`,
            {
                icon: ICON,
                label: `Translated from ${result.sourceLanguage}`,
                text: result.text,
                tooltip: "Click to dismiss translation",
                onClick() {
                    dispose();
                    translationAccessories.delete(messageId);
                },
            },
            messageId,
        );
        translationAccessories.set(messageId, dispose);
    } catch (error) {
        showTranslationError(error);
    }
}

definePlugin({
    name: "Translate",
    description: "Translate messages with Google Translate, DeepL or Kagi.",
    authors: [Devs.Ven, Devs.AshtonMemer, Devs.koish1],
    isVencord: true,
    tags: ["Chat", "Utility"],
    settings,

    contextMenus: {
        "message": messageCtxPatch,
    },

    messagePopoverButton: {
        icon: ICON,
        render(message) {
            if (message.author && !getMessageContent(message)) return null;
            return {
                label: "Translate",
                icon: ICON,
                onClick: translateMessage,
            };
        },
    },

    start() {
        running = true;
        shownDeeplQuotaToast = false;
        removeSlots.push(
            addChatBarButton(BUTTON_ID, {
                chat: "main",
                ...buttonState(),
                onClick: event => event.shiftKey ? setAutoTranslate(!settings.store.autoTranslate) : openTranslateModal(),
                onContextMenu: () => setAutoTranslate(!settings.store.autoTranslate),
            }),
        );
    },

    stop() {
        running = false;
        shownDeeplQuotaToast = false;
        clearTimeout(tooltipTimer);
        tooltipTimer = undefined;
        removeSlots.splice(0).forEach(remove => remove());
        for (const dispose of translationAccessories.values()) {
            dispose();
        }
        translationAccessories.clear();
    },

    gateway: {
        MESSAGE_DELETE(data: Record<string, any>) {
            const id = typeof data?.id === "string" ? data.id : "";
            if (!id) return;
            const dispose = translationAccessories.get(id);
            if (dispose) {
                dispose();
                translationAccessories.delete(id);
            }
        },
        MESSAGE_DELETE_BULK(data: Record<string, any>) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) {
                const key = String(id);
                const dispose = translationAccessories.get(key);
                if (dispose) {
                    dispose();
                    translationAccessories.delete(key);
                }
            }
        },
    },

    onBeforeMessageSend(channelId, message, options) {
        if (!settings.store.autoTranslate || !message.content.trim() || message.content.startsWith("/")) return;
        if (settings.store.showAutoTranslateTooltip) {
            updateChatBarButton(BUTTON_ID, { tooltip: "Auto Translate Enabled" });
            clearTimeout(tooltipTimer);
            tooltipTimer = setTimeout(refreshButton, 2000);
        }
        const translated = translateTextWithMeta(message.content, settings.store.sentInput, settings.store.sentOutput);
        if (options.uploads.length || options.messageReference || options.stickerIds.length || message.tts) {
            return translated.then(result => {
                message.content = result.text;
            }).catch(showTranslationError);
        }
        void translated.catch(error => {
            showTranslationError(error);
            return { text: message.content };
        }).then(({ text }) => RestAPI.post({
            url: `/channels/${channelId}/messages`,
            body: { content: text, flags: message.flags ?? 0, ...(message.nonce ? { nonce: message.nonce } : {}) },
        })).catch(showTranslationError);
        return { cancel: true };
    },
});
