import { getUserSettingLazy } from "@api/UserSettings";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STATUS_PRESETS_CSS = `
.vc-sp-disabled {
    opacity: 0.5;
}
.vc-sp-icon {
    transform: rotate(45deg);
    width: 16px;
    height: 16px;
    color: var(--interactive-normal);
    opacity: 0;
}
[data-menu-item="true"]:hover .vc-sp-icon {
    opacity: 1;
}
[data-menu-item="true"]:hover .vc-sp-icon:hover {
    color: var(--status-danger);
}
[data-menu-item="true"][id^="sp-custom-status-submenu"] img.emoji {
    width: 16px !important;
    height: 16px !important;
}
`;

interface DiscordStatus {
    emojiInfo: { animated: boolean; id: string | null; name: string; } | null;
    text: string;
    clearAfter: "TODAY" | number | null;
}

let draftText = "";
let draftEmoji = "";
let draftClearAfter = "NEVER";
let disposeStyle: (() => void) | null = null;

function parseEmojiInput(raw: string): DiscordStatus["emojiInfo"] {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const custom = /^<(a?):([A-Za-z0-9_~]+):(\d+)>$/.exec(trimmed);
    if (custom) return { animated: !!custom[1], id: custom[3], name: custom[2] };
    return { animated: false, id: null, name: trimmed };
}

function getExpirationMs(expiration: "TODAY" | number) {
    if (expiration !== "TODAY") return Date.now() + expiration;
    const now = new Date();
    return new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).getTime();
}

function hasNitro() {
    return Number(UserStore.getCurrentUser()?.premium_type ?? 0) > 0;
}

function setStatus(status: DiscordStatus): void {
    if (status.emojiInfo?.id != null && !hasNitro()) return;
    void getUserSettingLazy("status", "customStatus").updateSetting({
        text: status.text.trim(),
        expiresAtMs: status.clearAfter == null ? "0" : String(getExpirationMs(status.clearAfter)),
        emojiId: status.emojiInfo?.id ?? "0",
        emojiName: status.emojiInfo?.name ?? "",
        createdAtMs: String(Date.now()),
    });
}

const AccountContext: NavContextMenuPatchCallback = children => {
    const isStatusRow = (row?: Equicord.ContextMenuRow | null) => row?.label === "Edit Custom Status" || row?.label === "Set Custom Status";
    const group = children.find((g): g is Equicord.ContextMenuRow[] => Array.isArray(g) && g.some(isStatusRow));
    if (!group) return;
    const idx = group.findIndex(isStatusRow);
    const isEdit = group[idx].label === "Edit Custom Status";
    const presets = Object.entries(settings.store.StatusPresets).filter(([, status]) => status != null);
    const row = {
        id: isEdit ? "sp-edit/presets-status" : "sp-custom/presets-status",
        label: isEdit ? "Edit Custom Status" : "Set Custom Status",
        children: presets.map(([index, status]) => ({
            id: "status-presets-" + index,
            label: status.text,
            disabled: status.emojiInfo?.id != null && !hasNitro(),
            onClick: () => setStatus(status),
            children: [{
                id: "status-presets-delete-" + index,
                label: "Delete Preset",
                onClick() {
                    const next = { ...settings.store.StatusPresets };
                    delete next[status.text];
                    settings.store.StatusPresets = next;
                },
            }],
        })),
    };
    group.splice(idx + 1, 0, row);
};

const settings = definePluginSettings({
    StatusPresets: {
        type: OptionType.COMPONENT,
        description: "Status Presets",
        default: {} as Record<string, DiscordStatus>,
        render: (): Equicord.UiNode => {
            const map = settings.store.StatusPresets;
            const entries = Object.entries(map);
            const children: Equicord.UiNode[] = [
                { type: "heading", title: "Saved Status Presets", description: "Save custom statuses and apply them here." },
                {
                    type: "row",
                    gap: 8,
                    children: [
                        { type: "input", id: "sp-emoji", value: draftEmoji, placeholder: "Emoji (optional)", action: "draftEmoji" },
                        { type: "input", id: "sp-text", value: draftText, placeholder: "Custom status text", action: "draftText" },
                    ],
                },
                {
                    type: "row",
                    gap: 8,
                    children: [
                        {
                            type: "select",
                            id: "sp-clear",
                            value: draftClearAfter,
                            grow: true,
                            options: [
                                { label: "Don't clear", value: "NEVER" },
                                { label: "Today", value: "TODAY" },
                                { label: "30 minutes", value: String(30 * 60_000) },
                                { label: "1 hour", value: String(60 * 60_000) },
                                { label: "4 hours", value: String(4 * 60 * 60_000) },
                            ],
                            action: "draftClearAfter",
                        },
                        { type: "button", id: "sp-save", label: "Keep", variant: "primary", size: "small", action: "save" },
                    ],
                },
            ];
            for (const [name, p] of entries) {
                if (!p) continue;
                const emojiPrefix = p.emojiInfo?.name && !p.emojiInfo.id ? `${p.emojiInfo.name} ` : "";
                children.push({
                    type: "row",
                    gap: 8,
                    justify: "between",
                    children: [
                        { type: "text", text: `${emojiPrefix}${p.text}`, size: 13 },
                        {
                            type: "row",
                            gap: 4,
                            children: [
                                { type: "button", id: `sp-apply-${name}`, label: "Apply", variant: "positive", size: "small", action: `apply:${name}` },
                                { type: "button", id: `sp-del-${name}`, label: "Delete Preset", variant: "danger_secondary", size: "small", action: `delete:${name}` },
                            ],
                        },
                    ],
                });
            }
            return { type: "card", gap: 8, padding: 10, bordered: true, children };
        },
        onAction: (action, value) => {
            if (action === "draftText") draftText = value ?? "";
            else if (action === "draftEmoji") draftEmoji = (value ?? "").trim();
            else if (action === "draftClearAfter" && value) draftClearAfter = value;
            else if (action === "save" && draftText.trim()) {
                const status: DiscordStatus = {
                    emojiInfo: parseEmojiInput(draftEmoji),
                    text: draftText.trim(),
                    clearAfter: draftClearAfter === "NEVER" ? null : draftClearAfter === "TODAY" ? "TODAY" : Number(draftClearAfter),
                };
                settings.store.StatusPresets = { ...settings.store.StatusPresets, [status.text]: status };
                draftText = "";
                draftEmoji = "";
                draftClearAfter = "NEVER";
                showToast?.("Successfully Saved Status", "success");
            } else if (action.startsWith("apply:")) {
                const preset = settings.store.StatusPresets[action.slice("apply:".length)];
                if (preset) setStatus(preset);
            } else if (action.startsWith("delete:")) {
                const next = { ...settings.store.StatusPresets };
                delete next[action.slice("delete:".length)];
                settings.store.StatusPresets = next;
            }
        },
    },
});

definePlugin({
    name: "StatusPresets",
    description: "Allows you to remember your statuses and set them later",
    authors: [Devs.iamme],
    tags: ["Activity", "Utility"],
    settings,

    contextMenus: {
        "account": AccountContext,
    },

    start() {
        const saved = Storage.get<Record<string, DiscordStatus>>("StatusPresets", {});
        if (Object.keys(saved).length && !Object.keys(settings.store.StatusPresets).length) {
            settings.store.StatusPresets = saved;
            Storage.delete("StatusPresets");
        }
        disposeStyle = registerStyle("status-presets", STATUS_PRESETS_CSS);
    },

    stop() {
        disposeStyle?.();
        disposeStyle = null;
        draftText = "";
        draftEmoji = "";
        draftClearAfter = "NEVER";
    },
});
