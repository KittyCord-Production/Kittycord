import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { Devs, EquicordDevs } from "@utils/constants";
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
        description: "Emoji to use for react actions.",
        render(): Equicord.UiNode {
            return {
                type: "input",
                id: "mca-emoji",
                value: Storage.get<string>("reactEmoji", "💀"),
                placeholder: "💀 or name:id",
                action: "set-emoji",
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-emoji" && typeof value === "string") {
                Storage.set("reactEmoji", value.trim() || "💀");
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
        description: `Additional emojis to add when using React action (comma/newline separated, max ${MAX_ADDITIONAL_REACT_EMOJIS})`,
        render(): Equicord.UiNode | null {
            if (!settings.store.addAdditionalReacts) return null;
            return {
                type: "input",
                id: "mca-extra",
                value: Storage.get<string>("additionalReactEmojis", ""),
                placeholder: `comma/newline separated, max ${MAX_ADDITIONAL_REACT_EMOJIS}`,
                action: "set-extra",
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-extra" && typeof value === "string") {
                Storage.set("additionalReactEmojis", value);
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

definePlugin({
    name: "MessageClickActions",
    description: "Customize click actions on messages.",
    tags: ["Chat", "Shortcuts"],
    authors: [Devs.Ven, EquicordDevs.keircn, EquicordDevs.ZcraftElite, EquicordDevs.omaw],
    isVencord: true,
    isModified: true,
    settings,
});
