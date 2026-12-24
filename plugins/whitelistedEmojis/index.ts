import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { pickJson, saveJson } from "@api/Files";
import { definePluginSettings } from "@api/Settings";
import { GuildStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface SavedEmoji {
    type: string;
    id: string;
    name: string;
    guildId?: string;
    surrogates?: string;
    url?: string;
    animated?: boolean;
}

const DATA_COLLECTION_NAME = "whitelisted-emojis";
let draftEmoji = "";
let allowedList: SavedEmoji[] = [];

function saveWhitelist(list: SavedEmoji[]): void {
    allowedList = list;
    void DataStore.set(DATA_COLLECTION_NAME, list);
}

function notifyToast(text: string, kind: "info" | "success" | "danger" = "success"): void {
    if (settings.store.disableToasts) return;
    showToast?.(text, kind);
}

function guildEmojis(guildId: string): SavedEmoji[] {
    const emojis: Array<{ id?: string; name?: string; animated?: boolean; }> = GuildStore.getGuild(guildId)?.emojis ?? [];
    return emojis.filter(emoji => emoji.id && emoji.name).map(emoji => ({
        type: "emoji",
        id: emoji.id!,
        name: emoji.name!,
        guildId,
        animated: !!emoji.animated,
        url: `https://cdn.discordapp.com/emojis/${emoji.id}.${emoji.animated ? "gif" : "webp"}?size=64`,
    }));
}

function parseDraft(raw: string): SavedEmoji {
    const custom = /^<(a?):([a-zA-Z0-9_]+):(\d+)>$/.exec(raw);
    if (custom) return { type: "emoji", id: custom[3], name: custom[2], animated: !!custom[1] };
    if (/^\p{Extended_Pictographic}/u.test(raw)) return { type: "emoji", id: "", name: raw, surrogates: raw };
    return { type: "emoji", id: /^\d+$/.test(raw) ? raw : "", name: raw };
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
            const list = allowedList;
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
                                  { type: "text", text: e.surrogates ? `${e.name} ${e.surrogates}` : e.name, size: 13 },
                                  { type: "button", id: `we-del-${e.name}`, label: "Remove", icon: "icons/Trash.svg", variant: "danger_secondary", size: "small", action: `remove:${e.name}` },
                              ],
                          }))),
                ],
            };
        },
        onAction: (action, value) => {
            if (action === "draft") {
                draftEmoji = (value ?? "").trim();
            } else if (action === "add" && draftEmoji) {
                const item = parseDraft(draftEmoji);
                if (allowedList.some(emoji => emoji.name === item.name)) {
                    notifyToast(`"${item.name}" is already in the list`, "danger");
                } else {
                    saveWhitelist([...allowedList, item]);
                    notifyToast(`Added "${item.name}" to the list`, "success");
                }
                draftEmoji = "";
            } else if (action.startsWith("remove:")) {
                const target = action.slice("remove:".length);
                saveWhitelist(allowedList.filter(e => e.name !== target));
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
                saveJson("whitelisted-emojis.json", JSON.stringify({ emojis: allowedList }, null, 4))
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
                        const parsed = JSON.parse(text);
                        if (parsed && typeof parsed === "object" && Array.isArray(parsed.emojis)) {
                            saveWhitelist(parsed.emojis);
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

const guildContextPatch: NavContextMenuPatchCallback = (children, { guildId }) => {
    if (!guildId) return;
    children.push([
        {
            id: "add-white-list-guild-emojis",
            label: "Add All Guild Emojis",
            onClick() {
                const items = guildEmojis(guildId);
                const toAdd = items.filter(item => !allowedList.some(emoji => emoji.name === item.name));
                saveWhitelist([...allowedList, ...toAdd]);
                notifyToast(`Added ${toAdd.length} emojis to the list, ${items.length - toAdd.length} already in the list`, "success");
            },
        },
        {
            id: "remove-white-list-guild-emojis",
            label: "Remove All Guild Emojis",
            onClick() {
                const names = new Set(guildEmojis(guildId).map(item => item.name));
                const next = allowedList.filter(emoji => !names.has(emoji.name));
                const removed = allowedList.length - next.length;
                saveWhitelist(next);
                notifyToast(`Removed ${removed} emojis from the list`, "success");
            },
        },
    ]);
};

definePlugin({
    name: "WhitelistedEmojis",
    description: "Adds the ability to disable all message emojis except for a whitelisted set.",
    authors: [Devs.creations],
    tags: ["Chat", "Emotes"],
    settings,

    contextMenus: {
        "guild-context": guildContextPatch,
        "expression-picker"(children, { emojiId }) {
            if (!emojiId) return;
            for (const guild of GuildStore.getGuilds()) {
                if (!guild.emojis?.some((emoji: any) => emoji.id === emojiId)) continue;
                const item = guildEmojis(guild.id).find(emoji => emoji.id === emojiId);
                if (!item) return;
                const listed = allowedList.some(emoji => emoji.name === item.name);
                children.push([{
                    id: "white-list-emoji",
                    label: listed ? "Remove from Whitelist" : "Add to Whitelist",
                    onClick() {
                        if (listed) {
                            saveWhitelist(allowedList.filter(emoji => emoji.name !== item.name));
                            notifyToast(`Removed "${item.name}" from the list`);
                        } else {
                            saveWhitelist([...allowedList, item]);
                            notifyToast(`Added "${item.name}" to the list`);
                        }
                    },
                }]);
                return;
            }
        },
    },

    async start() {
        allowedList = await DataStore.get<SavedEmoji[]>(DATA_COLLECTION_NAME) ?? [];
    },

    stop() {
        draftEmoji = "";
        allowedList = [];
    },
});
