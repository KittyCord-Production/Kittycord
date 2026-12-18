import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const REASONS_KEY = "BetterBanReasons_reasons";

interface BanReason {
    text: string;
    deleteSeconds?: number;
}

const DELETE_DURATION_OPTIONS = [
    { label: "Discord default", value: "default" },
    { label: "Don't delete any", value: "0" },
    { label: "Previous hour", value: "3600" },
    { label: "Previous 6 hours", value: "21600" },
    { label: "Previous 12 hours", value: "43200" },
    { label: "Previous 24 hours", value: "86400" },
    { label: "Previous 3 days", value: "259200" },
    { label: "Previous 7 days", value: "604800" },
] as const;

let customReasons: BanReason[] = [];
let active = false;
let currentRunId = 0;

function normalizeReason(entry: unknown): BanReason | null {
    if (typeof entry === "string") {
        return { text: entry };
    }
    if (entry && typeof entry === "object") {
        const obj = entry as Record<string, unknown>;
        const text = typeof obj.text === "string" ? obj.text : "";
        const deleteSeconds = typeof obj.deleteSeconds === "number" && Number.isFinite(obj.deleteSeconds)
            ? obj.deleteSeconds
            : undefined;
        return deleteSeconds === undefined ? { text } : { text, deleteSeconds };
    }
    return null;
}

function saveReasons(next: BanReason[]): void {
    customReasons = next;
    void DataStore.set(REASONS_KEY, customReasons);
}

const settings = definePluginSettings({
    reasons: {
        description: "Your custom reasons",
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 8,
                children: [
                    { type: "heading", title: "Reasons" },
                    ...customReasons.map((r, i): Equicord.UiNode => ({
                        type: "card",
                        gap: 6,
                        padding: 8,
                        bordered: true,
                        children: [
                            {
                                type: "row",
                                gap: 8,
                                justify: "between",
                                children: [
                                    {
                                        type: "input",
                                        id: `bbr-reason-${i}`,
                                        value: r.text,
                                        placeholder: "Reason",
                                        action: `set-text:${i}`,
                                    },
                                    {
                                        type: "button",
                                        id: `bbr-remove-${i}`,
                                        label: "Remove",
                                        tooltip: "Remove reason",
                                        icon: "icons/Trash.svg",
                                        variant: "danger_secondary",
                                        color: "danger",
                                        size: "small",
                                        action: `remove:${i}`,
                                    },
                                ],
                            },
                            {
                                type: "row",
                                gap: 8,
                                justify: "between",
                                children: [
                                    { type: "text", text: "Message Auto-delete duration", color: "muted" },
                                    {
                                        type: "select",
                                        id: `bbr-duration-${i}`,
                                        value: r.deleteSeconds === undefined ? "default" : String(r.deleteSeconds),
                                        grow: true,
                                        options: DELETE_DURATION_OPTIONS,
                                        action: `set-duration:${i}`,
                                    },
                                ],
                            },
                        ],
                    })),
                    {
                        type: "button",
                        id: "bbr-add-reason",
                        label: "Add another reason",
                        tooltip: "Add a custom ban reason preset",
                        icon: "icons/PlusSmall.svg",
                        variant: "secondary",
                        size: "medium",
                        action: "add",
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "add") {
                saveReasons([...customReasons, { text: "" }]);
                return;
            }
            if (action.startsWith("remove:")) {
                const idx = Number(action.slice(7));
                if (Number.isInteger(idx) && idx >= 0 && idx < customReasons.length) {
                    saveReasons(customReasons.filter((_, j) => j !== idx));
                }
                return;
            }
            if (action.startsWith("set-text:")) {
                const idx = Number(action.slice(9));
                if (Number.isInteger(idx) && idx >= 0 && idx < customReasons.length && typeof value === "string") {
                    saveReasons(customReasons.map((x, j) => (j === idx ? { ...x, text: value } : x)));
                }
                return;
            }
            if (action.startsWith("set-duration:")) {
                const idx = Number(action.slice(13));
                if (Number.isInteger(idx) && idx >= 0 && idx < customReasons.length && typeof value === "string") {
                    const deleteSeconds = value === "default" ? undefined : Number(value);
                    saveReasons(customReasons.map((x, j) => (
                        j === idx
                            ? (deleteSeconds === undefined || Number.isNaN(deleteSeconds) ? { text: x.text } : { ...x, deleteSeconds })
                            : x
                    )));
                }
            }
        },
    },
    isTextInputDefault: {
        type: OptionType.BOOLEAN,
        description: 'Shows a text input instead of a select menu by default. (Equivalent to clicking the "Other" option)',
        default: false,
    },
});

const BAN_ENDPOINT_RE = /\/guilds\/\d+\/bans\/\d+(?:\?|$)/;

definePlugin({
    name: "BetterBanReasons",
    description: "Create custom reasons to use in the Discord ban modal, and/or show a text input by default instead of the options.",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Inbestigator, EquicordDevs.yonn2222],
    settings,

    async start() {
        active = true;
        const runId = ++currentRunId;
        const saved = await DataStore.get<unknown[]>(REASONS_KEY);
        if (!active || runId !== currentRunId) return;
        if (Array.isArray(saved)) {
            customReasons = saved
                .map(normalizeReason)
                .filter((x): x is BanReason => x !== null);
        }
    },

    stop() {
        active = false;
        currentRunId++;
        customReasons = [];
    },

    onBeforeRestRequest(request) {
        if (request.method !== "PUT" || !BAN_ENDPOINT_RE.test(request.url)) return;
        if (!request.body || typeof request.body !== "object") return;
        const reasonText = typeof request.body.reason === "string" ? request.body.reason.trim() : "";
        if (!reasonText) return;
        const matched = customReasons.find(r => r.text.trim() === reasonText);
        if (
            matched?.deleteSeconds !== undefined
            && (request.body.delete_message_seconds == null || request.body.delete_message_seconds === 0)
        ) {
            request.body.delete_message_seconds = matched.deleteSeconds;
        }
    },
});
