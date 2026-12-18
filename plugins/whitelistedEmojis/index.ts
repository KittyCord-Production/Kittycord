import { addContextMenuItem } from "@api/ContextMenu";
import { pickJson, saveJson } from "@api/Files";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { GuildStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STORAGE_KEY = "whitelistedEmojis";
let draftEmoji = "";
const menuCleanups: (() => void)[] = [];

function loadWhitelist(): string[] {
    const raw = Storage.get<unknown>(STORAGE_KEY, []);
    return Array.isArray(raw) ? raw.filter((x): x is string => typeof x === "string" && x.length > 0) : [];
}

function saveWhitelist(list: string[]): void {
    Storage.set(STORAGE_KEY, [...new Set(list.filter(Boolean))]);
}

function notifyToast(text: string, kind: "info" | "success" | "danger" = "success"): void {
    if (settings.store.disableToasts) return;
    showToast?.(text, kind);
}

function extractImportedEntries(parsed: unknown): string[] | null {
    const rawArr = Array.isArray(parsed)
        ? parsed
        : (parsed && typeof parsed === "object" && Array.isArray((parsed as { emojis?: unknown }).emojis)
            ? (parsed as { emojis: unknown[] }).emojis
            : null);
    if (!rawArr) return null;
    const out: string[] = [];
    for (const item of rawArr) {
        if (typeof item === "string" && item.trim()) {
            out.push(item.trim());
        } else if (item && typeof item === "object") {
            const obj = item as { id?: string; name?: string; surrogates?: string };
            if (typeof obj.id === "string" && obj.id) out.push(obj.id);
            else if (typeof obj.surrogates === "string" && obj.surrogates) out.push(obj.surrogates);
            else if (typeof obj.name === "string" && obj.name) out.push(obj.name);
        }
    }
    return out;
}

const CUSTOM_EMOJI_RE = /<a?:([a-zA-Z0-9_]+):(\d+)>/g;
const UNICODE_EMOJI_RE = /\p{Extended_Pictographic}(?:\uFE0F|\u200D\p{Extended_Pictographic})*/gu;

function filterMessageContent(msg: Record<string, any>): Record<string, any> | undefined {
    const list = loadWhitelist();
    if (list.length === 0 || typeof msg?.content !== "string") return;
    const allow = new Set(list);
    let next = msg.content;
    if (settings.store.serverEmojis) {
        next = next.replace(CUSTOM_EMOJI_RE, (full, name: string, id: string) =>
            allow.has(id) || allow.has(name) || allow.has(full) ? full : "",
        );
    }
    if (settings.store.defaultEmojis) {
        next = next.replace(UNICODE_EMOJI_RE, ch => (allow.has(ch) ? ch : ""));
    }
    if (next !== msg.content) {
        msg.content = next;
        return msg;
    }
}

const settings = definePluginSettings({
    defaultEmojis: {
        type: OptionType.BOOLEAN,
        description: "Hide default Unicode emojis from the autocomplete unless whitelisted.",
        default: true,
    },
    serverEmojis: {
        type: OptionType.BOOLEAN,
        description: "Hide custom server emojis from the autocomplete unless whitelisted.",
        default: true,
    },
    disableToasts: {
        type: OptionType.BOOLEAN,
        description: "Don't show toasts when adding or removing emojis.",
        default: false,
    },
    whiteListedEmojis: {
        type: OptionType.COMPONENT,
        description: "Whitelisted Emojis",
        render: (): Equicord.UiNode => {
            const list = loadWhitelist();
            return {
                type: "card",
                gap: 8,
                padding: 10,
                bordered: true,
                children: [
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "input", id: "we-input", value: draftEmoji, placeholder: "Emoji name, ID, or Unicode emoji", action: "draft" },
                            { type: "button", id: "we-add", label: "Whitelist", icon: "icons/PlusSmall.svg", variant: "primary", size: "small", action: "add" },
                        ],
                    },
                    ...(list.length === 0
                        ? [{ type: "text" as const, text: "No emojis in the whitelist.", size: 12, color: "muted" as const }]
                        : list.map((e): Equicord.UiNode => ({
                              type: "row",
                              gap: 8,
                              justify: "between",
                              children: [
                                  { type: "text", text: e, size: 13 },
                                  { type: "button", id: `we-del-${e}`, label: "Remove", icon: "icons/Trash.svg", variant: "danger_secondary", size: "small", action: `remove:${e}` },
                              ],
                          }))),
                ],
            };
        },
        onAction: (action, value) => {
            if (action === "draft") {
                draftEmoji = (value ?? "").trim();
            } else if (action === "add" && draftEmoji) {
                const current = loadWhitelist();
                if (current.includes(draftEmoji)) {
                    notifyToast(`"${draftEmoji}" is already in the list`, "danger");
                } else {
                    saveWhitelist([...current, draftEmoji]);
                    notifyToast(`Added "${draftEmoji}" to the list`, "success");
                }
                draftEmoji = "";
            } else if (action.startsWith("remove:")) {
                const target = action.slice("remove:".length);
                saveWhitelist(loadWhitelist().filter(e => e !== target));
                notifyToast(`Removed "${target}" from the list`, "success");
            }
        },
    },
    exportEmojis: {
        type: OptionType.COMPONENT,
        description: "Export Emojis",
        render: (): Equicord.UiNode => ({
            type: "row",
            gap: 8,
            children: [{ type: "button", id: "we-export", label: "Export Emojis", icon: "icons/Download.svg", variant: "secondary", size: "small", action: "export" }],
        }),
        onAction: action => {
            if (action === "export") {
                saveJson("whitelisted-emojis.json", JSON.stringify({ emojis: loadWhitelist() }, null, 4))
                    .then(ok => {
                        if (ok) notifyToast("Successfully exported emojis", "success");
                    })
                    .catch(() => {});
            }
        },
    },
    importEmojis: {
        type: OptionType.COMPONENT,
        description: "Import Emojis",
        render: (): Equicord.UiNode => ({
            type: "row",
            gap: 8,
            children: [{ type: "button", id: "we-import", label: "Import Emojis", icon: "icons/Upload.svg", variant: "secondary", size: "small", action: "import" }],
        }),
        onAction: action => {
            if (action === "import") {
                pickJson()
                    .then(text => {
                        if (!text) return;
                        const entries = extractImportedEntries(JSON.parse(text));
                        if (entries) {
                            saveWhitelist(entries);
                            notifyToast("Successfully imported emojis", "success");
                        } else {
                            notifyToast("Invalid JSON data", "danger");
                        }
                    })
                    .catch(err => {
                        notifyToast(`Failed to import emojis: ${err}`, "danger");
                    });
            }
        },
    },
    resetEmojis: {
        type: OptionType.COMPONENT,
        description: "Reset Emojis",
        render: (): Equicord.UiNode => ({
            type: "row",
            gap: 8,
            children: [{ type: "button", id: "we-reset", label: "Reset Emojis", icon: "icons/Trash.svg", variant: "danger", size: "small", action: "reset" }],
        }),
        onAction: action => {
            if (action === "reset") {
                saveWhitelist([]);
                notifyToast("Reset emojis", "success");
            }
        },
    },
});

definePlugin({
    name: "WhitelistedEmojis",
    description: "Adds the ability to disable all message emojis except for a whitelisted set.",
    authors: [Devs.creations],
    tags: ["Chat", "Emotes"],
    settings,

    start() {
        menuCleanups.push(
            addContextMenuItem("expression-picker", {
                id: "white-list-emoji",
                label: "Toggle Emoji Whitelist",
                icon: "icons/ExperimentalCreateEmoji.svg",
                onClick(event) {
                    const raw = typeof event.value === "string" ? event.value.trim() : "";
                    const isSnowflake = /^\d+$/.test(raw);
                    const isCustomTag = /^<a?:[a-zA-Z0-9_]+:\d+>$/.test(raw);
                    const isUnicodeEmoji = /^\p{Extended_Pictographic}(?:\uFE0F|\u200D\p{Extended_Pictographic})*$/u.test(raw);
                    if (!raw || (!isSnowflake && !isCustomTag && !isUnicodeEmoji)) {
                        notifyToast("No emoji ID or Unicode emoji was supplied. Add emojis in WhitelistedEmojis settings.", "info");
                        return;
                    }
                    const key = raw;
                    const current = loadWhitelist();
                    if (current.includes(key)) {
                        saveWhitelist(current.filter(e => e !== key));
                        notifyToast(`Removed "${key}" from the list`, "success");
                    } else {
                        saveWhitelist([...current, key]);
                        notifyToast(`Added "${key}" to the list`, "success");
                    }
                },
            }),
            addContextMenuItem("guild-context", {
                id: "add-white-list-guild-emojis",
                label: "Add All Guild Emojis",
                icon: "icons/ExperimentalCreateEmoji.svg",
                onClick(event) {
                    const guild = event.guildId ? GuildStore.getGuild(event.guildId) : undefined;
                    const emojis: Array<{ id?: string; name?: string }> = Array.isArray(guild?.emojis) ? guild.emojis : [];
                    if (emojis.length === 0) {
                        notifyToast("No custom emojis found for this server.", "info");
                        return;
                    }
                    const current = new Set(loadWhitelist());
                    let added = 0;
                    for (const em of emojis) {
                        const key = em.id || em.name;
                        if (key && !current.has(key)) {
                            current.add(key);
                            added++;
                        }
                    }
                    saveWhitelist(Array.from(current));
                    notifyToast(`Added ${added} emojis to the list, ${emojis.length - added} already in the list`, "success");
                },
            }),
            addContextMenuItem("guild-context", {
                id: "remove-white-list-guild-emojis",
                label: "Remove All Guild Emojis",
                icon: "icons/Trash.svg",
                danger: true,
                onClick(event) {
                    const guild = event.guildId ? GuildStore.getGuild(event.guildId) : undefined;
                    const emojis: Array<{ id?: string; name?: string }> = Array.isArray(guild?.emojis) ? guild.emojis : [];
                    const toRemove = new Set<string>();
                    for (const em of emojis) {
                        if (em.id) toRemove.add(em.id);
                        if (em.name) toRemove.add(em.name);
                    }
                    const current = loadWhitelist();
                    const next = current.filter(entry => !toRemove.has(entry));
                    saveWhitelist(next);
                    notifyToast(`Removed ${current.length - next.length} emojis from the list`, "success");
                },
            }),
        );
    },

    stop() {
        while (menuCleanups.length) menuCleanups.pop()?.();
        draftEmoji = "";
    },

    gatewayBefore: {
        MESSAGE_CREATE: filterMessageContent,
        MESSAGE_UPDATE: filterMessageContent,
    },
});
