import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { addServerListElement, updateServerListElement } from "@api/ServerList";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { GuildStore } from "@api/Stores";
import { getLegacyUserSetting } from "@api/UserSettings";
import { EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STORAGE_KEY = "hiddenGuildIds";
const INDICATOR_ID = "hide-servers-indicator";

interface GuildFolder {
    id: string;
    name: string;
    guildIds: string[];
}

let active = false;
let modal: Equicord.CustomModalHandle | undefined;
let removeIndicator: (() => void) | null = null;
const knownGuildNames = new Map<string, string>();

function loadHidden(): string[] {
    const raw = Storage.get<unknown>(STORAGE_KEY, []);
    return Array.isArray(raw) ? raw.filter((x): x is string => typeof x === "string" && x.length > 0) : [];
}

function getGuildFolders(): GuildFolder[] {
    const raw = getLegacyUserSetting<unknown>("guild_folders", []);
    if (!Array.isArray(raw)) return [];
    const out: GuildFolder[] = [];
    for (const f of raw) {
        if (!f || typeof f !== "object") continue;
        const id = f.id != null ? String(f.id) : "";
        const guildIds = Array.isArray(f.guild_ids) ? f.guild_ids.map(String).filter(Boolean) : [];
        if (id && guildIds.length) {
            out.push({
                id,
                name: typeof f.name === "string" && f.name.trim() ? f.name.trim() : `Folder ${id}`,
                guildIds,
            });
        }
    }
    return out;
}

function getFolderForGuild(guildId: string): GuildFolder | undefined {
    return getGuildFolders().find(f => f.guildIds.includes(guildId));
}

function hiddenGuildOnlyIds(hidden: string[]): string[] {
    return hidden.filter(id => !id.startsWith("folder-"));
}

function indicatorMeta() {
    const hiddenGuilds = hiddenGuildOnlyIds(loadHidden());
    return {
        icon: "icons/EyeSlash.svg",
        tooltip: "Hidden Servers",
        position: "below" as const,
        badge: hiddenGuilds.length,
    };
}

function updateIndicator() {
    if (!active) return;
    const meta = indicatorMeta();
    if (settings.store.showIndicator && meta.badge) {
        if (!removeIndicator) {
            removeIndicator = addServerListElement(INDICATOR_ID, {
                ...meta,
                onClick() {
                    modal = openModal({
                        title: "Hidden Servers",
                        size: "lg",
                        body: hiddenServersMenu(),
                        onAction: restore,
                        onClose() {
                            modal = undefined;
                        },
                    });
                },
            });
        } else {
            updateServerListElement(INDICATOR_ID, meta);
        }
    } else if (removeIndicator) {
        removeIndicator();
        removeIndicator = null;
    }
}

function saveHidden(ids: string[]): void {
    Storage.set(STORAGE_KEY, [...new Set(ids)]);
    updateIndicator();
    modal?.update({ body: hiddenServersMenu() });
}

function restoreGuild(guildId: string): void {
    const folder = getFolderForGuild(guildId);
    const toRemove = new Set([guildId]);
    if (folder) toRemove.add(`folder-${folder.id}`);
    saveHidden(loadHidden().filter(id => !toRemove.has(id)));
}

function toggleGuildHidden(guildId: string) {
    const hidden = loadHidden();
    const name = knownGuildNames.get(guildId) || GuildStore.getGuild(guildId)?.name || guildId;
    if (hidden.includes(guildId)) {
        restoreGuild(guildId);
    } else {
        saveHidden([...hidden, guildId]);
        showToast?.(`Hid server ${name}. Takes effect on next READY/session refresh.`, "info");
    }
}

function toggleFolderHidden(folder: GuildFolder) {
    const hidden = new Set(loadHidden());
    const allHidden = folder.guildIds.every(id => hidden.has(id));
    if (allHidden) {
        hidden.delete(`folder-${folder.id}`);
        for (const gid of folder.guildIds) hidden.delete(gid);
        saveHidden([...hidden]);
    } else {
        hidden.add(`folder-${folder.id}`);
        for (const gid of folder.guildIds) hidden.add(gid);
        saveHidden([...hidden]);
        showToast?.(`Hid folder ${folder.name} (${folder.guildIds.length} servers). Takes effect on next READY/session refresh.`, "info");
    }
}

function hiddenServersMenu(): Equicord.UiNode {
    const hidden = new Set(hiddenGuildOnlyIds(loadHidden()));
    if (!hidden.size) return { type: "text", text: "No hidden servers" };
    const children: Equicord.UiNode[] = [];
    for (const folder of [...getGuildFolders(), { id: "", name: "Guilds", guildIds: [...hidden] }]) {
        const ids = folder.guildIds.filter(id => hidden.delete(id));
        if (!ids.length) continue;
        const rows: Equicord.UiNode[] = [{
            type: "row", justify: "between",
            children: [
                { type: "text", text: folder.name, size: 13, weight: 600 },
                { type: "button", id: `hs-unhide-folder-${folder.id}`, label: "Remove All", variant: "danger_secondary", size: "small", action: `unhide-folder:${folder.id}` },
            ],
        }];
        for (const id of ids) {
            const name = knownGuildNames.get(id) || GuildStore.getGuild(id)?.name || id;
            rows.push({
                type: "row", gap: 8, justify: "between",
                children: [
                    { type: "text", text: name, size: 13 },
                    { type: "button", id: `hs-unhide-${id}`, label: "", icon: "icons/XSmall.svg", variant: "danger_secondary", size: "small", action: `unhide:${id}` },
                ],
            });
        }
        children.push({ type: "card", gap: 8, padding: 10, bordered: true, children: rows });
    }
    return { type: "stack", gap: 8, children };
}

function restore(action: string) {
    if (action.startsWith("unhide:")) {
        restoreGuild(action.slice("unhide:".length));
    } else if (action.startsWith("unhide-folder:")) {
        const folderId = action.slice("unhide-folder:".length);
        const folders = getGuildFolders();
        if (!folderId) {
            const grouped = new Set(folders.flatMap(folder => folder.guildIds));
            saveHidden(loadHidden().filter(id => id.startsWith("folder-") || grouped.has(id)));
            return;
        }
        const folder = folders.find(f => f.id === folderId);
        if (!folder) return;
        const drop = new Set([`folder-${folder.id}`, ...folder.guildIds]);
        saveHidden(loadHidden().filter(id => !drop.has(id)));
    }
}

const settings = definePluginSettings({
    showIndicator: {
        type: OptionType.BOOLEAN,
        description: "Show menu to unhide servers at the bottom of the list",
        default: true,
        onChange: updateIndicator,
    },
    guildsList: {
        type: OptionType.COMPONENT,
        description: "Remove hidden servers",
        render: hiddenServersMenu,
        onAction: restore,
    },
    resetHidden: {
        type: OptionType.COMPONENT,
        description: "Remove all hidden guilds from the list",
        render: (): Equicord.UiNode => ({
            type: "row",
            gap: 8,
            children: [
                { type: "button", id: "hs-reset", label: "Reset Hidden Servers", icon: "icons/Trash.svg", variant: "danger", size: "small", action: "reset" },
            ],
        }),
        onAction: action => {
            if (action === "reset") {
                saveHidden([]);
            }
        },
    },
});

const Patch: NavContextMenuPatchCallback = (children, { guildId }) => {
    if (!guildId || findGroupChildrenByChildId("vc-hide-server", children)) return;
    findGroupChildrenByChildId("privacy", children)?.push({
        id: "vc-hide-server",
        label: loadHidden().includes(guildId) ? "Unhide Server" : "Hide Server",
        onClick: () => toggleGuildHidden(guildId),
    });
};

definePlugin({
    name: "HideServers",
    description: "Allows you to hide servers from the guild list and quick switcher by right clicking them",
    authors: [EquicordDevs.bep, EquicordDevs.Panniku],
    tags: ["Servers", "Utility"],
    settings,

    contextMenus: {
        "guild-header-popout": Patch,
        "guild-context": (children, context) => {
            Patch(children, context);
            const folder = context.guildId ? getFolderForGuild(context.guildId) : undefined;
            if (!folder) return;
            const hidden = loadHidden();
            children.push({
                id: "vc-hide-folder",
                label: folder.guildIds.every(id => hidden.includes(id)) ? "Unhide Folder" : "Hide Folder",
                onClick: () => toggleFolderHidden(folder),
            });
        },
    },

    start() {
        active = true;
        for (const g of GuildStore.getGuilds()) {
            if (typeof g?.id === "string" && typeof g?.name === "string") {
                knownGuildNames.set(g.id, g.name);
            }
        }
        updateIndicator();
    },

    stop() {
        active = false;
        removeIndicator?.();
        removeIndicator = null;
        knownGuildNames.clear();
        modal?.close();
        modal = undefined;
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!Array.isArray(data?.guilds)) return;
            for (const g of data.guilds) {
                if (typeof g?.id === "string" && typeof g?.name === "string") knownGuildNames.set(g.id, g.name);
            }
            const hidden = new Set(loadHidden());
            if (hidden.size === 0) return;
            const before = data.guilds.length;
            data.guilds = data.guilds.filter((g: any) => !hidden.has(String(g?.id ?? "")));
            if (data.guilds.length !== before) return data;
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (typeof g?.id === "string" && typeof g?.name === "string") knownGuildNames.set(g.id, g.name);
            if (typeof g?.id === "string" && loadHidden().includes(g.id)) return false;
        },
    },
});
