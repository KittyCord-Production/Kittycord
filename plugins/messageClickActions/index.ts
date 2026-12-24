import { addKeyListener, type KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings, migrateSettingFromStorage } from "@api/Settings";
import { PermissionStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { addSurfacePropsProvider } from "@api/SurfaceClasses";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import { insertTextIntoChatInputBox } from "@utils/discord";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const MAX_ADDITIONAL_REACT_EMOJIS = 8;

const ACTIONS = [
    { label: "None", value: "NONE" },
    { label: "Delete", value: "DELETE" },
    { label: "Copy Link", value: "COPY_LINK" },
    { label: "Copy ID", value: "COPY_ID" },
    { label: "Copy Content", value: "COPY_CONTENT" },
    { label: "Copy User ID", value: "COPY_USER_ID" },
    { label: "Edit", value: "EDIT" },
    { label: "Reply", value: "REPLY" },
    { label: "React", value: "REACT" },
    { label: "Open Thread", value: "OPEN_THREAD" },
    { label: "Open Tab", value: "OPEN_TAB" },
] as const;

const DOUBLE_CLICK_OWN_ACTIONS = [
    { label: "None", value: "NONE" },
    { label: "Delete", value: "DELETE" },
    { label: "Reply", value: "REPLY" },
    { label: "Edit", value: "EDIT" },
    { label: "Quote", value: "QUOTE" },
    { label: "Copy Content", value: "COPY_CONTENT" },
    { label: "Copy Link", value: "COPY_LINK" },
    { label: "Copy ID", value: "COPY_ID" },
    { label: "Copy User ID", value: "COPY_USER_ID" },
    { label: "React", value: "REACT" },
    { label: "Pin", value: "PIN" },
] as const;

const DOUBLE_CLICK_OTHERS_ACTIONS = [
    { label: "None", value: "NONE" },
    { label: "Delete", value: "DELETE" },
    { label: "Reply", value: "REPLY" },
    { label: "Quote", value: "QUOTE" },
    { label: "Copy Content", value: "COPY_CONTENT" },
    { label: "Copy Link", value: "COPY_LINK" },
    { label: "Copy ID", value: "COPY_ID" },
    { label: "Copy User ID", value: "COPY_USER_ID" },
    { label: "React", value: "REACT" },
    { label: "Pin", value: "PIN" },
] as const;

const MODIFIERS = [
    { label: "None", value: "NONE" },
    { label: "Shift", value: "SHIFT" },
    { label: "Ctrl", value: "CTRL" },
    { label: "Alt", value: "ALT" },
] as const;

const SINGLE_CLICK_MODIFIERS = [
    { label: "Backspace", value: "BACKSPACE" },
    { label: "Delete", value: "DELETE" },
    ...MODIFIERS,
] as const;

const settings = definePluginSettings({
    singleClickAction: {
        type: OptionType.SELECT,
        description: "Action on single click (your messages)",
        options: ACTIONS,
        default: "DELETE",
    },
    singleClickModifier: {
        type: OptionType.SELECT,
        description: "Modifier required for single click action (your messages)",
        options: SINGLE_CLICK_MODIFIERS,
        default: "BACKSPACE",
    },
    singleClickOthersAction: {
        type: OptionType.SELECT,
        description: "Action on single click (others' messages)",
        options: ACTIONS,
        default: "DELETE",
    },
    singleClickOthersModifier: {
        type: OptionType.SELECT,
        description: "Modifier required for single click action (others' messages)",
        options: SINGLE_CLICK_MODIFIERS,
        default: "BACKSPACE",
    },
    doubleClickAction: {
        type: OptionType.SELECT,
        description: "Action on double-click (your messages)",
        options: DOUBLE_CLICK_OWN_ACTIONS,
        default: "EDIT",
    },
    doubleClickOthersAction: {
        type: OptionType.SELECT,
        description: "Action on double-click (others' messages)",
        options: DOUBLE_CLICK_OTHERS_ACTIONS,
        default: "REPLY",
    },
    doubleClickModifier: {
        type: OptionType.SELECT,
        description: "Modifier required for double-click action",
        options: MODIFIERS,
        default: "NONE",
    },
    tripleClickAction: {
        type: OptionType.SELECT,
        description: "Action on triple-click",
        options: ACTIONS,
        default: "REACT",
    },
    tripleClickModifier: {
        type: OptionType.SELECT,
        description: "Modifier required for triple-click action",
        options: MODIFIERS,
        default: "NONE",
    },
    reactEmoji: {
        type: OptionType.COMPONENT,
        default: "💀" as string,
        description: "Emoji to use for react actions.",
        render(): Equicord.UiNode {
            return {
                type: "input",
                id: "mca-emoji",
                value: settings.store.reactEmoji,
                placeholder: "💀 or name:id",
                action: "set-emoji",
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-emoji" && typeof value === "string") {
                settings.store.reactEmoji = value.trim() || "💀";
            }
        },
    },
    addAdditionalReacts: {
        type: OptionType.BOOLEAN,
        description: "Also add additional configured reaction emojis",
        default: false,
    },
    additionalReactEmojis: {
        type: OptionType.COMPONENT,
        default: "" as string,
        description: `Additional emojis to add when using React action (comma/newline separated, max ${MAX_ADDITIONAL_REACT_EMOJIS})`,
        render(): Equicord.UiNode | null {
            if (!settings.store.addAdditionalReacts) return null;
            return {
                type: "input",
                id: "mca-extra",
                value: settings.store.additionalReactEmojis,
                multiline: true,
                placeholder: `comma/newline separated, max ${MAX_ADDITIONAL_REACT_EMOJIS}`,
                action: "set-extra",
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-extra" && typeof value === "string") {
                settings.store.additionalReactEmojis = value;
            }
        },
        hidden: (): boolean => !settings.store.addAdditionalReacts,
    },
    disableInDms: {
        type: OptionType.BOOLEAN,
        description: "Disable all click actions in direct messages",
        default: false,
    },
    disableInSystemDms: {
        type: OptionType.BOOLEAN,
        description: "Disable all click actions in system DMs",
        default: true,
    },
    clickTimeout: {
        type: OptionType.NUMBER,
        description: "Timeout to distinguish double/triple clicks (ms)",
        default: 300,
    },
    doubleClickHoldThreshold: {
        type: OptionType.NUMBER,
        description: "Max hold time for double-click actions (ms). Holding longer allows text selection",
        default: 150,
    },
    deferDoubleClickForTriple: {
        type: OptionType.BOOLEAN,
        description: "Delay double-click to allow triple-click actions (disables triple-click when off)",
        default: false,
    },
    selectionHoldTimeout: {
        type: OptionType.NUMBER,
        description: "Timeout to allow text selection (ms)",
        default: 300,
    },
    quoteWithReply: {
        type: OptionType.BOOLEAN,
        description: "When quoting, also reply to the message",
        default: true,
    },
    useSelectionForQuote: {
        type: OptionType.BOOLEAN,
        description: "When quoting, use selected text if available",
        default: false,
    },
});

let held = "";
let down = 0;
let pending: number | undefined;
let removeMouse: (() => void) | undefined;

function trackKey(event: KeyboardEvent) {
    if (event.key !== "Backspace" && event.key !== "Delete") return;
    held = event.type === "keydown" ? event.key.toUpperCase() : "";
}

definePlugin({
    name: "MessageClickActions",
    description: "Customize click actions on messages.",
    tags: ["Chat", "Shortcuts"],
    authors: [Devs.Ven, EquicordDevs.keircn, EquicordDevs.ZcraftElite, EquicordDevs.omaw],
    isVencord: true,
    isModified: true,
    settings,
    start() {
        addKeyListener("keydown", trackKey, { passive: true });
        addKeyListener("keyup", trackKey, { passive: true });
        removeMouse = addSurfacePropsProvider("base", () => ({
            onMouseDownCapture() {
                down = Date.now();
            },
        }));
    },
    stop() {
        removeKeyListener("keydown", trackKey);
        removeKeyListener("keyup", trackKey);
        removeMouse?.();
        held = "";
        down = 0;
        if (pending !== undefined) clearTimeout(pending);
    },
    onMessageClick(msg, channel, event) {
        const me = UserStore.getCurrentUser()?.id;
        if (!me || !msg.author?.id || !channel.id || !msg.id || msg.deleted) return;
        const s = settings.store;
        if (s.disableInDms && channel.type === 1) return;
        if (s.disableInSystemDms && channel.type === 1 && (msg.author.system || channel.recipients?.some((u: any) => u.system))) return;
        const own = me === msg.author.id;
        const count = event.detail;
        const duration = down ? Date.now() - down : 0;
        down = 0;
        if (pending !== undefined) clearTimeout(pending);
        if (duration > s.selectionHoldTimeout || (count === 2 && duration >= s.doubleClickHoldThreshold)) return;
        if (count < 1 || count > 3 || (count === 3 && !s.deferDoubleClickForTriple)) return;
        const single = own ? s.singleClickAction : s.singleClickOthersAction;
        const double = own ? s.doubleClickAction : s.doubleClickOthersAction;
        const action = count === 1 ? single : count === 2 ? double : s.tripleClickAction;
        const modifier = count === 1 ? (own ? s.singleClickModifier : s.singleClickOthersModifier)
            : count === 2 ? s.doubleClickModifier : s.tripleClickModifier;
        const modifiers = [held, event.shiftKey && "SHIFT", event.ctrlKey && "CTRL", event.altKey && "ALT"].filter(Boolean);
        if (action === "NONE" || (modifier === "NONE" ? modifiers.length : !modifiers.includes(modifier))) return;
        if (count === 2 && channel.guild_id && !PermissionStore.can(PermissionsBits.SEND_MESSAGES, channel)) return;
        if (action === "EDIT" || action === "REPLY" || action === "OPEN_THREAD") return;
        if (action === "DELETE" && !own && !PermissionStore.can(PermissionsBits.MANAGE_MESSAGES, channel)
            && msg.interaction_metadata?.authorizing_integration_owners?.[1] !== me) return;
        held = "";
        event.preventDefault();
        const perform = async () => {
            const path = `/channels/${channel.id}/messages/${msg.id}`;
            const link = `https://discord.com/channels/${channel.guild_id ?? "@me"}/${channel.id}/${msg.id}`;
            if (action === "DELETE") await RestAPI.del(path);
            else if (action === "OPEN_TAB") openExternal?.(link);
            else if (action === "QUOTE") {
                if (msg.flags & 64) return showToast?.("Cannot quote this message type", "danger");
                if (msg.content && SelectedChannelStore.getChannelId() === channel.id) {
                    insertTextIntoChatInputBox(msg.content.replace(/^/gm, "> ") + "\n");
                }
            } else if (action === "PIN") {
                if (!PermissionStore.can(PermissionsBits.MANAGE_MESSAGES, channel)) return showToast?.("Cannot pin: Missing permissions", "danger");
                const url = `/channels/${channel.id}/pins/${msg.id}`;
                if (msg.pinned) await RestAPI.del(url);
                else await RestAPI.put(url);
            } else if (action === "REACT") {
                if (channel.guild_id && (!PermissionStore.can(PermissionsBits.ADD_REACTIONS, channel)
                    || !PermissionStore.can(PermissionsBits.READ_MESSAGE_HISTORY, channel))) {
                    return showToast?.("Cannot react: Missing permissions", "danger");
                }
                const emojis = [s.reactEmoji];
                if (s.addAdditionalReacts) emojis.push(...s.additionalReactEmojis.split(/[,\n]/).map(e => e.trim()).filter(Boolean).slice(0, MAX_ADDITIONAL_REACT_EMOJIS));
                const unique = new Set(emojis.map(e => e.trim().replace(/^(?:<a?:|:)?([\w-]+)(?:~\d+)?:(\d+)>?$/, "$1:$2")));
                let first = true;
                for (const emoji of unique) {
                    if (!emoji) continue;
                    if (!first) await new Promise<void>(resolve => setTimeout(resolve, 300));
                    const url = path + "/reactions/" + encodeURIComponent(emoji) + "/@me";
                    const reacted = first && msg.reactions?.some((r: any) => r.me && (r.emoji.id ? r.emoji.name + ":" + r.emoji.id : r.emoji.name) === emoji);
                    if (reacted) await RestAPI.del(url);
                    else await RestAPI.put(url);
                    first = false;
                }
            } else {
                const [text, notice] = action === "COPY_LINK" ? [link, "Link copied!"]
                    : action === "COPY_ID" ? [msg.id, "Message ID copied!"]
                    : action === "COPY_USER_ID" ? [msg.author.id, "User ID copied!"]
                    : [msg.content ?? "", "Message content copied!"];
                if (copyToClipboard?.(text)) showToast?.(notice, "success");
            }
        };
        const defer = count === 1 ? modifier === "NONE" && double !== "NONE" && s.doubleClickModifier === "NONE"
            : count === 2 && s.deferDoubleClickForTriple && s.tripleClickAction !== "NONE" && modifier === s.tripleClickModifier;
        if (defer) pending = setTimeout(() => void perform().catch(() => {}), s.clickTimeout);
        else void perform().catch(() => {});
    },
});

migrateSettingFromStorage("reactEmoji", "reactEmoji", value => typeof value === "string");
migrateSettingFromStorage("additionalReactEmojis", "additionalReactEmojis", value => typeof value === "string");
