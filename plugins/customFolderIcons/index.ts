import { addContextMenuItem } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { getUserSetting } from "@api/UserSettings";
import { readClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { confirmAction, showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface FolderIconEntry {
    url: string;
    size: number;
}

const STORE_KEY = "CustomFolderIcons_icons";
const DEFAULT_SIZE = 100;
const MIN_SIZE = 25;
const MAX_SIZE = 200;

let folderIconMap: Record<string, FolderIconEntry> = {};
let started = false;
let removeMenu: (() => void) | null = null;
let removeStyle: (() => void) | null = null;

function clampSize(value: number): number {
    if (!Number.isFinite(value)) return DEFAULT_SIZE;
    return Math.min(MAX_SIZE, Math.max(MIN_SIZE, Math.round(value)));
}

function normalizeStore(raw: unknown): Record<string, FolderIconEntry> {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
    const result: Record<string, FolderIconEntry> = {};
    for (const [id, entry] of Object.entries(raw as Record<string, any>)) {
        if (typeof entry === "string" && entry.trim()) {
            result[id] = { url: entry.trim(), size: DEFAULT_SIZE };
        } else if (entry && typeof entry === "object" && typeof entry.url === "string" && entry.url.trim()) {
            result[id] = { url: entry.url.trim(), size: clampSize(Number(entry.size ?? DEFAULT_SIZE)) };
        }
    }
    return result;
}

function escapeCssUrl(url: string): string {
    return url.replace(/["\\()\r\n]/g, "");
}

function syncFolderStyles(): void {
    if (!started) return;
    const alpha = settings.store.solidIcon ? 1 : 0.4;
    const rules: string[] = [`:root { --vc-cfi-bg-alpha: ${alpha}; }`];
    for (const [folderId, entry] of Object.entries(folderIconMap)) {
        if (!/^[a-zA-Z0-9_-]+$/.test(folderId) || !entry?.url) continue;
        const safeUrl = escapeCssUrl(entry.url);
        const size = clampSize(entry.size);
        rules.push(
            `[data-list-item-id="guildsnav___folder-${folderId}"] [class*="folderIconWrapper"] { background-image: url("${safeUrl}"); background-size: ${size}%; background-position: center; background-repeat: no-repeat; }`,
        );
    }
    removeStyle?.();
    removeStyle = registerStyle("custom-folder-icons", rules.join("\n"));
}

function persistIcons(): void {
    void DataStore.set(STORE_KEY, folderIconMap);
    syncFolderStyles();
}

const settings = definePluginSettings({
    solidIcon: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Use a solid background on the background of the image",
        onChange: () => syncFolderStyles(),
    },
    folderIcons: {
        type: OptionType.COMPONENT,
        hidden: true,
        description: "folder icon settings",
        render(): Equicord.UiNode {
            return {
                type: "text",
                text: `${Object.keys(folderIconMap).length} custom folder icon(s) saved.`,
                color: "muted",
            };
        },
    },
});

function resolveFolderKey(event: Equicord.UiClickEvent): string {
    if (event.guildId) {
        const folders = getUserSetting<any[]>("guild_folders", []);
        if (Array.isArray(folders)) {
            const match = folders.find(
                f => f?.id != null && Array.isArray(f.guild_ids) && f.guild_ids.map(String).includes(String(event.guildId)),
            );
            if (match?.id != null) return String(match.id);
        }
        return "";
    }
    return event.value && /^[a-zA-Z0-9_-]+$/.test(event.value) ? event.value : "";
}

definePlugin({
    name: "CustomFolderIcons",
    description: "Customize folder icons with any png",
    tags: ["Appearance", "Customisation", "Organisation"],
    authors: [Devs.sadan],
    settings,

    async start() {
        started = true;
        removeMenu = addContextMenuItem("guild-context", {
            icon: "icons/Folder.svg",
            id: "custom-folder-icons",
            label: "Change Icon",
            onClick(event) {
                const folderKey = resolveFolderKey(event);
                if (!folderKey) {
                    showToast?.("Select a server in a folder.", "info");
                    return;
                }
                const clip = (readClipboard?.() ?? "").trim();
                const isUrl = /^https?:\/\/\S+$/i.test(clip);

                if (isUrl) {
                    const existing = folderIconMap[folderKey];
                    const nextSize = existing?.size ?? DEFAULT_SIZE;
                    confirmAction({
                        title: "Set a New Icon.",
                        body: `Set custom icon for folder ${folderKey} (size: ${nextSize}%)?\n\nNew URL: ${clip}${existing ? `\nCurrent URL: ${existing.url}` : ""}`,
                        confirmText: "Save",
                        onConfirm() {
                            if (!started) return;
                            folderIconMap[folderKey] = { url: clip, size: nextSize };
                            persistIcons();
                            showToast?.(`Saved custom folder icon for ${folderKey}.`, "success");
                        },
                    });
                    return;
                }

                if (folderIconMap[folderKey]) {
                    const current = folderIconMap[folderKey];
                    confirmAction({
                        title: "Set a New Icon.",
                        body: `Current icon for folder ${folderKey} (${current.size}%):\n${current.url}\n\nCopy a new https:// image URL to clipboard to replace it, or confirm to unset.`,
                        confirmText: "Unset",
                        onConfirm() {
                            if (!started) return;
                            delete folderIconMap[folderKey];
                            persistIcons();
                            showToast?.(`Cleared custom folder icon for ${folderKey}.`, "info");
                        },
                    });
                    return;
                }

                const savedEntries = Object.entries(folderIconMap);
                const list = savedEntries.length
                    ? `\n\nSaved icons (${savedEntries.length}):\n${savedEntries.slice(0, 10).map(([k, v]) => `• ${k} (${v.size}%): ${v.url}`).join("\n")}`
                    : "";
                showAlert(
                    "Set a New Icon.",
                    `Copy an https:// PNG/image URL to your clipboard and click "Change Icon" again.${list}`,
                );
            },
        });

        const saved = await DataStore.get<unknown>(STORE_KEY);
        if (!started) return;
        folderIconMap = { ...normalizeStore(saved), ...folderIconMap };
        syncFolderStyles();
    },

    stop() {
        started = false;
        removeMenu?.();
        removeMenu = null;
        removeStyle?.();
        removeStyle = null;
        folderIconMap = {};
    },
});
