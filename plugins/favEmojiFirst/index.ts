import { addContextMenuItem } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { GuildStore, MessageStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { confirmAction, openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const ALIAS_KEY = "FavoriteEmojiFirst_aliases";
const UPSTREAM_ALIAS_KEY = "emoji-aliases";
const ALIAS_NAME_RE = /^[a-z0-9_]{2,32}$/;

let aliasMap: Record<string, string> = {};
let draftAlias = "";
let draftEmoji = "";
let active = false;
let currentRunId = 0;
const cleanups: (() => void)[] = [];

function normalizeAlias(input: string): string {
    return input.trim().replace(/^:+|:+$/g, "").toLowerCase();
}

function validateAlias(input: string): string | null {
    const normalized = normalizeAlias(input);
    if (!normalized) return "Alias is required.";
    if (!ALIAS_NAME_RE.test(normalized)) {
        return "Alias must be 2-32 characters and only use lowercase letters, numbers, or underscores.";
    }
    return null;
}

function persistAliases(): void {
    void DataStore.set(UPSTREAM_ALIAS_KEY, Object.fromEntries(Object.entries(aliasMap).map(([alias, target]) => {
        const custom = target.match(/^<(a?):([a-zA-Z0-9_]+):(\d+)>$/);
        return [alias, custom
            ? { kind: "custom", id: custom[3], name: custom[2], animated: !!custom[1] }
            : { kind: "unicode", name: target, surrogates: target }];
    })));
}

function expandAliases(content: string): string {
    if (!content || Object.keys(aliasMap).length === 0) return content;
    return content.replace(/<a?:[a-zA-Z0-9_]+:\d+>|:([a-z0-9_]{2,32}):/gi, (full, name?: string) => {
        if (!name) return full;
        const key = name.toLowerCase();
        return Object.hasOwn(aliasMap, key) ? aliasMap[key] : full;
    });
}

function extractEmojiFromSource(source: string): { target: string; suggestedAlias: string; } | null {
    const trimmed = source.trim();
    const customMatch = trimmed.match(/<(a?):([a-zA-Z0-9_]+):(\d{17,20})>/);
    if (customMatch) {
        const candidate = normalizeAlias(customMatch[2]);
        return {
            target: customMatch[0],
            suggestedAlias: ALIAS_NAME_RE.test(candidate) ? candidate : `emoji_${customMatch[3].slice(-4)}`,
        };
    }
    const urlMatch = trimmed.match(/\/emojis\/(\d{17,20})\.(png|gif|webp|jpe?g)/i);
    if (urlMatch) {
        const id = urlMatch[1];
        const isAnimated = urlMatch[2].toLowerCase() === "gif" || trimmed.includes("animated=true");
        let name = URL.parse(trimmed)?.searchParams.get("name") || "";
        if (!name) {
            for (const g of GuildStore.getGuilds()) {
                const found = Array.isArray(g?.emojis) ? g.emojis.find((e: any) => String(e?.id) === id) : undefined;
                if (found?.name) { name = String(found.name); break; }
            }
        }
        const safeName = name.replace(/[^a-zA-Z0-9_]/g, "") || `emoji_${id.slice(-4)}`;
        const candidate = normalizeAlias(safeName);
        return {
            target: `<${isAnimated ? "a" : ""}:${safeName}:${id}>`,
            suggestedAlias: ALIAS_NAME_RE.test(candidate) ? candidate : `emoji_${id.slice(-4)}`,
        };
    }
    const unicodeMatch = trimmed.match(/\p{Extended_Pictographic}(?:\uFE0F|\u200D\p{Extended_Pictographic})*/u);
    if (unicodeMatch) {
        const code = unicodeMatch[0].codePointAt(0)?.toString(16) ?? "uni";
        return {
            target: unicodeMatch[0],
            suggestedAlias: `u_${code}`,
        };
    }
    return null;
}

const settings = definePluginSettings({
    aliases: {
        type: OptionType.COMPONENT,
        description: "Manage your emoji aliases.",
        render(): Equicord.UiNode {
            const entries = Object.entries(aliasMap).sort(([a], [b]) => a.localeCompare(b));
            const rows: Equicord.UiNode[] = entries.length > 0
                ? entries.map(([alias, target]) => ({
                    type: "row",
                    gap: 8,
                    justify: "between",
                    children: [
                        { type: "text", text: `:${alias}: → ${target}`, size: 13 },
                        {
                            type: "button",
                            id: `remove-alias-${alias}`,
                            label: "Remove",
                            icon: "icons/Trash.svg",
                            variant: "danger_secondary",
                            size: "small",
                            action: `remove:${alias}`,
                        },
                    ],
                }))
                : [{ type: "text", text: "No aliases set yet.", color: "muted", size: 13 }];

            return {
                type: "stack",
                gap: 8,
                children: [
                    ...rows,
                    { type: "divider" },
                    {
                        type: "row",
                        gap: 6,
                        children: [
                            {
                                type: "input",
                                id: "fav-alias-name",
                                value: draftAlias,
                                placeholder: "alias (2-32 chars)",
                                action: "draftAlias",
                            },
                            {
                                type: "input",
                                id: "fav-alias-emoji",
                                value: draftEmoji,
                                placeholder: "<:name:id> or unicode emoji",
                                action: "draftEmoji",
                            },
                            {
                                type: "button",
                                id: "fav-alias-add",
                                label: "Add",
                                icon: "icons/PlusSmall.svg",
                                variant: "primary",
                                size: "small",
                                action: "add",
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "draftAlias") {
                draftAlias = value ?? "";
                return;
            }
            if (action === "draftEmoji") {
                draftEmoji = value ?? "";
                return;
            }
            if (action === "add") {
                const err = validateAlias(draftAlias);
                if (err) {
                    showToast?.(err, "warning");
                    return;
                }
                const target = draftEmoji.trim();
                if (!target) {
                    showToast?.("Enter an emoji or <:name:id> target.", "warning");
                    return;
                }
                const key = normalizeAlias(draftAlias);
                if (Object.hasOwn(aliasMap, key) && aliasMap[key] !== target) {
                    showToast?.(`Duplicate alias :${key}: already exists.`, "warning");
                    return;
                }
                aliasMap[key] = target;
                draftAlias = "";
                draftEmoji = "";
                persistAliases();
                showToast?.(`Alias set: :${key}: -> ${target}`, "success");
                return;
            }
            if (action.startsWith("remove:")) {
                const key = action.slice(7);
                if (Object.hasOwn(aliasMap, key)) {
                    delete aliasMap[key];
                    persistAliases();
                    showToast?.(`Removed alias :${key}:`, "success");
                }
            }
        },
    },
    clearAll: {
        type: OptionType.COMPONENT,
        description: "Delete all aliases.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "clear-aliases",
                label: "Delete all aliases",
                icon: "icons/Trash.svg",
                variant: "danger",
                size: "small",
                disabled: Object.keys(aliasMap).length === 0,
                action: "clear",
            };
        },
        onAction(action: string) {
            if (action === "clear" && Object.keys(aliasMap).length > 0) {
                confirmAction({
                    title: "Delete all aliases",
                    body: `Are you sure you want to delete all ${Object.keys(aliasMap).length} emoji alias(es)? This cannot be undone.`,
                    confirmText: "Delete all aliases",
                    onConfirm() {
                        aliasMap = {};
                        persistAliases();
                        showToast?.("Deleted all emoji aliases.", "success");
                    },
                });
            }
        },
    },
});

definePlugin({
    name: "FavoriteEmojiFirst",
    description: "Puts your favorite emoji first in the emoji autocomplete and also has emoji alias.",
    tags: ["Emotes", "Customisation"],
    authors: [Devs.Aria, Devs.Ven, EquicordDevs.justjxke],
    isVencord: true,
    isModified: true,
    settings,

    async start() {
        active = true;
        const runId = ++currentRunId;
        const saved = await DataStore.get<Record<string, any>>(UPSTREAM_ALIAS_KEY)
            ?? await DataStore.get<Record<string, any>>(ALIAS_KEY);
        if (!active || runId !== currentRunId) return;
        for (const [k, v] of Object.entries(saved ?? {})) {
            if (!ALIAS_NAME_RE.test(k)) continue;
            if (typeof v === "string") aliasMap[k] = v;
            else if (v?.kind === "custom" && v.id && v.name) {
                aliasMap[k] = `<${v.animated ? "a" : ""}:${v.name}:${v.id}>`;
            } else if (v?.kind === "unicode" && (v.surrogates || v.name)) {
                aliasMap[k] = String(v.surrogates || v.name);
            }
        }

        const menuItem = {
            id: "vc-emoji-alias-set",
            label: "Set alias",
            render({ emojiId, selectedText, channelId, messageId }: Equicord.ContextMenuContext) {
                let source = selectedText ?? "";
                if (emojiId) {
                    for (const guild of GuildStore.getGuilds()) {
                        const emoji = guild.emojis?.find((e: any) => e.id === emojiId);
                        if (!emoji) continue;
                        source = `<${emoji.animated ? "a" : ""}:${emoji.name}:${emojiId}>`;
                        break;
                    }
                } else if (!source && channelId && messageId) {
                    const content = MessageStore.getMessage(channelId, messageId)?.content;
                    const matches = content?.match(/<a?:\w+:\d+>|\p{Extended_Pictographic}(?:\uFE0F|\u200D\p{Extended_Pictographic})*/gu);
                    if (matches?.length === 1) source = matches[0];
                }
                const extracted = extractEmojiFromSource(source);
                if (!extracted) return null;
                const { target } = extracted;
                const existing = Object.keys(aliasMap).find(key => aliasMap[key] === target);
                return {
                    label: existing ? "Edit alias" : "Set alias",
                    onClick() {
                        let input = existing ?? "";
                        const modal = openModal({
                            title: "Set alias",
                            size: "sm",
                            body: {
                                type: "stack",
                                gap: 8,
                                children: [
                                    { type: "text", text: target },
                                    { type: "input", id: "alias", action: "alias", value: input, placeholder: 'Alias, e.g. "sob"' },
                                ],
                            },
                            footer: [{ id: "save", label: "Save", action: "save", variant: "primary" }],
                            onAction(action, value) {
                                if (action === "alias") input = value ?? "";
                                if (action !== "save") return;
                                const key = normalizeAlias(input);
                                const error = validateAlias(input);
                                if (error) return showToast?.(error, "warning");
                                if (Object.hasOwn(aliasMap, key) && aliasMap[key] !== target) {
                                    return showToast?.("Duplicate alias", "warning");
                                }
                                if (existing && existing !== key) delete aliasMap[existing];
                                aliasMap[key] = target;
                                persistAliases();
                                modal.close();
                                showToast?.(`Alias set for ${target}.`, "success");
                            },
                        });
                    },
                };
            },
        };
        cleanups.push(
            addContextMenuItem("expression-picker", menuItem),
            addContextMenuItem("message", menuItem),
            addContextMenuItem("message-actions", menuItem),
            addContextMenuItem("textarea-context", menuItem),
        );
    },

    stop() {
        active = false;
        currentRunId++;
        while (cleanups.length) cleanups.pop()?.();
        aliasMap = {};
        draftAlias = "";
        draftEmoji = "";
    },

    onBeforeMessageSend(_channelId, message) {
        if (!message.content) return;
        const next = expandAliases(message.content);
        if (next !== message.content) message.content = next;
    },

    onBeforeMessageEdit(_channelId, _messageId, message) {
        if (!message.content) return;
        const next = expandAliases(message.content);
        if (next !== message.content) message.content = next;
    },
});
