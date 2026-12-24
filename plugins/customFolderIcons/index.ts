import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { getLegacyUserSetting } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

interface FolderIcon {
    url: string;
    size: number;
}

const settings = definePluginSettings({
    solidIcon: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Use a solid background on the background of the image",
    },
    folderIcons: {
        type: OptionType.COMPONENT,
        hidden: true,
        description: "folder icon settings",
        default: {} as Record<string, FolderIcon | null>,
        render: () => null,
    },
});

function openImageModal(folderId: string): void {
    let url = settings.store.folderIcons[folderId]?.url ?? "";
    let size = 100;
    const body = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "input", id: "cfi-url", value: url, placeholder: "https://example.com/image.png", action: "url" },
            ...(url ? [
                { type: "image" as const, src: url, size: 96 },
                { type: "text" as const, text: "Change the size of the folder icon" },
                { type: "slider" as const, id: "cfi-size", value: size, markers: [25, 50, 100, 150, 200], stickToMarkers: false, action: "size" },
            ] : []),
            { type: "text", text: "You might have to hover the folder after setting in order for it to refresh.", color: "muted" },
        ],
    });
    const modal = openModal({
        title: "Set a New Icon.",
        size: "sm",
        body: body(),
        footer: [
            { label: "Save", action: "save" },
            { label: "Unset", variant: "secondary", action: "unset" },
        ],
        onAction(action, value) {
            if (action === "url") {
                url = value ?? "";
                modal.update({ body: body() });
            } else if (action === "size") {
                size = Math.round(Number(value) || 100);
            } else if (action === "save") {
                settings.store.folderIcons = { ...settings.store.folderIcons, [folderId]: { url, size } };
                modal.close();
            } else if (action === "unset") {
                if (settings.store.folderIcons[folderId]) {
                    settings.store.folderIcons = { ...settings.store.folderIcons, [folderId]: null };
                }
                modal.close();
            }
        },
    });
}

const guildContextMenuPatch: NavContextMenuPatchCallback = (children, { guildId }) => {
    if (!guildId) return;
    const folders = getLegacyUserSetting<any[]>("guild_folders", []);
    const folder = Array.isArray(folders)
        ? folders.find(f => f?.id != null && Array.isArray(f.guild_ids) && f.guild_ids.map(String).includes(guildId))
        : undefined;
    if (folder?.id == null) return;
    children.push({
        id: "custom-folder-icons",
        label: "Change Icon",
        onClick: () => openImageModal(String(folder.id)),
    });
};

definePlugin({
    name: "CustomFolderIcons",
    description: "Customize folder icons with any png",
    tags: ["Appearance", "Customisation", "Organisation"],
    authors: [Devs.sadan],
    settings,

    contextMenus: {
        "guild-context": guildContextMenuPatch,
    },
});
