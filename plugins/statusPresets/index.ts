import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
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

interface StatusPreset {
    text: string;
    status: string;
    emojiName?: string;
    emojiId?: string;
    clearAfter?: "NEVER" | "TODAY" | "30M" | "1H" | "4H";
}

const STORAGE_KEY = "presets";
let draftName = "";
let draftText = "";
let draftEmoji = "";
let draftStatus = "online";
let draftClearAfter: StatusPreset["clearAfter"] = "NEVER";
let disposeStyle: (() => void) | null = null;

function parseEmojiInput(raw: string): { emojiName?: string; emojiId?: string } {
    const trimmed = raw.trim();
    if (!trimmed) return {};
    const custom = /^<a?:([A-Za-z0-9_~]+):(\d+)>$/.exec(trimmed);
    if (custom) {
        return { emojiName: custom[1], emojiId: custom[2] };
    }
    return { emojiName: trimmed };
}

function loadPresets(): Record<string, StatusPreset> {
    const raw = Storage.get<unknown>(STORAGE_KEY, {});
    return raw && typeof raw === "object" && !Array.isArray(raw) ? (raw as Record<string, StatusPreset>) : {};
}

function savePresets(map: Record<string, StatusPreset>): void {
    Storage.set(STORAGE_KEY, map as unknown as Equicord.Json);
}

function computeExpiresAt(clearAfter?: StatusPreset["clearAfter"]): string | undefined {
    if (!clearAfter || clearAfter === "NEVER") return undefined;
    const now = new Date();
    if (clearAfter === "TODAY") {
        return new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).toISOString();
    }
    const deltaMs = clearAfter === "30M"
        ? 30 * 60_000
        : clearAfter === "1H"
            ? 60 * 60_000
            : clearAfter === "4H"
                ? 4 * 60 * 60_000
                : 0;
    return deltaMs > 0 ? new Date(now.getTime() + deltaMs).toISOString() : undefined;
}

function applyPreset(name: string, preset: StatusPreset): void {
    const premiumType = Number(UserStore.getCurrentUser()?.premium_type ?? 0);
    if (preset.emojiId && premiumType === 0) {
        showToast?.(`Preset "${name}" uses a custom emoji that requires Nitro.`, "warning");
        return;
    }

    const expiresAt = computeExpiresAt(preset.clearAfter);
    const hasCustom = Boolean(preset.text || preset.emojiName || preset.emojiId);
    const customStatus: Record<string, Equicord.Json> | null = hasCustom
        ? {
            text: preset.text || "",
            ...(preset.emojiName ? { emoji_name: preset.emojiName } : {}),
            ...(preset.emojiId ? { emoji_id: preset.emojiId } : {}),
            ...(expiresAt ? { expires_at: expiresAt } : {}),
        }
        : null;

    const body: Record<string, Equicord.Json> = {
        status: preset.status || "online",
        custom_status: customStatus,
    };
    RestAPI.patch({ url: "/users/@me/settings", body })
        .then(() => showToast?.(`Applied status preset "${name}"`, "success"))
        .catch(() => showToast?.(`Failed to apply status preset "${name}"`, "critical"));
}

const settings = definePluginSettings({
    StatusPresets: {
        type: OptionType.COMPONENT,
        description: "Status Presets",
        render: (): Equicord.UiNode => {
            const map = loadPresets();
            const entries = Object.entries(map);
            const children: Equicord.UiNode[] = [
                { type: "heading", title: "Saved Status Presets", description: "Save custom statuses and apply them here." },
                {
                    type: "row",
                    gap: 8,
                    children: [
                        { type: "input", id: "sp-name", value: draftName, placeholder: "Preset name (e.g. coding)", action: "draftName" },
                        { type: "input", id: "sp-emoji", value: draftEmoji, placeholder: "Emoji (optional)", action: "draftEmoji" },
                    ],
                },
                {
                    type: "input",
                    id: "sp-text",
                    value: draftText,
                    placeholder: "Custom status text",
                    action: "draftText",
                },
                {
                    type: "row",
                    gap: 8,
                    children: [
                        {
                            type: "select",
                            id: "sp-status",
                            value: draftStatus,
                            grow: true,
                            options: [
                                { label: "Online", value: "online" },
                                { label: "Idle", value: "idle" },
                                { label: "Do Not Disturb", value: "dnd" },
                                { label: "Invisible", value: "invisible" },
                            ],
                            action: "draftStatus",
                        },
                        {
                            type: "select",
                            id: "sp-clear",
                            value: draftClearAfter ?? "NEVER",
                            grow: true,
                            options: [
                                { label: "Don't clear", value: "NEVER" },
                                { label: "Today", value: "TODAY" },
                                { label: "30 minutes", value: "30M" },
                                { label: "1 hour", value: "1H" },
                                { label: "4 hours", value: "4H" },
                            ],
                            action: "draftClearAfter",
                        },
                        { type: "button", id: "sp-save", label: "Save Preset", variant: "primary", size: "small", action: "save" },
                    ],
                },
            ];
            for (const [name, p] of entries) {
                const emojiPrefix = p.emojiName ? `${p.emojiName} ` : "";
                children.push({
                    type: "row",
                    gap: 8,
                    justify: "between",
                    children: [
                        { type: "text", text: `${name}: [${p.status}] ${emojiPrefix}${p.text || "(no text)"}`, size: 13 },
                        {
                            type: "row",
                            gap: 4,
                            children: [
                                { type: "button", id: `sp-apply-${name}`, label: "Apply", variant: "positive", size: "small", action: `apply:${name}` },
                                { type: "button", id: `sp-del-${name}`, label: "Delete", variant: "danger_secondary", size: "small", action: `delete:${name}` },
                            ],
                        },
                    ],
                });
            }
            return { type: "card", gap: 8, padding: 10, bordered: true, children };
        },
        onAction: (action, value) => {
            if (action === "draftName") draftName = (value ?? "").trim();
            else if (action === "draftText") draftText = value ?? "";
            else if (action === "draftEmoji") draftEmoji = (value ?? "").trim();
            else if (action === "draftStatus" && value) draftStatus = value;
            else if (action === "draftClearAfter" && value) draftClearAfter = value as StatusPreset["clearAfter"];
            else if (action === "save" && draftName) {
                const map = loadPresets();
                const parsedEmoji = parseEmojiInput(draftEmoji);
                map[draftName] = {
                    text: draftText.trim(),
                    status: draftStatus,
                    ...(parsedEmoji.emojiName ? { emojiName: parsedEmoji.emojiName } : {}),
                    ...(parsedEmoji.emojiId ? { emojiId: parsedEmoji.emojiId } : {}),
                    ...(draftClearAfter && draftClearAfter !== "NEVER" ? { clearAfter: draftClearAfter } : {}),
                };
                savePresets(map);
                draftName = "";
                draftText = "";
                draftEmoji = "";
                draftClearAfter = "NEVER";
                showToast?.("Successfully Saved Status", "success");
            } else if (action.startsWith("apply:")) {
                const key = action.slice("apply:".length);
                const preset = loadPresets()[key];
                if (preset) applyPreset(key, preset);
            } else if (action.startsWith("delete:")) {
                const key = action.slice("delete:".length);
                const map = loadPresets();
                delete map[key];
                savePresets(map);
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

    start() {
        disposeStyle = registerStyle("status-presets", STATUS_PRESETS_CSS);
    },

    stop() {
        disposeStyle?.();
        disposeStyle = null;
        draftName = "";
        draftText = "";
        draftEmoji = "";
        draftStatus = "online";
        draftClearAfter = "NEVER";
    },
});
