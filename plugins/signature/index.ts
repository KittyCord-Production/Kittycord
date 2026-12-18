import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, sendBotMessage } from "@api/Commands";
import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

let running = false;
let removeButton: (() => void) | undefined;
let removeMenu: (() => void) | undefined;

const settings = definePluginSettings({
    name: {
        type: OptionType.STRING,
        description: "The signature that will be added to the end of your messages",
        default: "a chronic discord user",
    },
    textHeader: {
        type: OptionType.STRING,
        description: "What header to preface text with",
        default: ">",
    },
    showIcon: {
        type: OptionType.BOOLEAN,
        description: "Show an icon for toggling the plugin in the chat bar",
        default: true,
        restartNeeded: true,
        onChange(value: boolean) {
            syncSlots({ showIcon: value });
        },
    },
    contextMenu: {
        type: OptionType.BOOLEAN,
        description: "Add option to toggle the functionality in the chat input context menu",
        default: true,
        onChange(value: boolean) {
            syncSlots({ contextMenu: value });
        },
    },
    isEnabled: {
        type: OptionType.BOOLEAN,
        description: "Toggle functionality",
        default: true,
        onChange(value: boolean) {
            refreshButton(value);
        },
    },
});

function buttonState(enabledOverride?: boolean) {
    const active = enabledOverride ?? settings.store.isEnabled;
    return {
        icon: "icons/Pencil.svg",
        active,
        color: active ? "brand" : "default",
        tooltip: active ? "Disable Signature" : "Enable Signature",
    };
}

function refreshButton(enabledOverride?: boolean) {
    if (!running) return;
    const state = buttonState(enabledOverride);
    if (removeButton) updateChatBarButton("signature", state);
    if (removeMenu) updateContextMenuItem("textarea-context", "vc-Signature", { checked: state.active });
}

function toggle(enabled = !settings.store.isEnabled) {
    settings.store.isEnabled = enabled;
    refreshButton(enabled);
}

function syncSlots(override?: { showIcon?: boolean; contextMenu?: boolean; }) {
    if (!running) return;
    const showIcon = override?.showIcon ?? settings.store.showIcon;
    const contextMenu = override?.contextMenu ?? settings.store.contextMenu;
    if (showIcon && !removeButton) {
        removeButton = addChatBarButton("signature", {
            chat: "main",
            ...buttonState(),
            onClick: () => toggle(),
        });
    } else if (!showIcon && removeButton) {
        removeButton();
        removeButton = undefined;
    }
    if (contextMenu && !removeMenu) {
        removeMenu = addContextMenuItem("textarea-context", {
            id: "vc-Signature",
            label: "Enable Signature",
            checked: settings.store.isEnabled,
            onClick: () => toggle(),
        });
    } else if (!contextMenu && removeMenu) {
        removeMenu();
        removeMenu = undefined;
    }
}

definePlugin({
    name: "Signature",
    description: "Automated fingerprint/end text",
    authors: [Devs.Ven, Devs.Rini, Devs.ImBanana, EquicordDevs.KrystalSkull],
    tags: ["Appearance", "Chat"],
    settings,
    start() {
        running = true;
        syncSlots();
    },
    stop() {
        running = false;
        removeButton?.();
        removeMenu?.();
        removeButton = removeMenu = undefined;
    },
    commands: [{
        name: "signature",
        description: "Toggle your signature",
        inputType: ApplicationCommandInputType.BUILT_IN,
        options: [
            {
                name: "value",
                description: "Toggle your signature (default is toggle)",
                required: false,
                type: ApplicationCommandOptionType.BOOLEAN,
            },
        ],
        execute(args, ctx) {
            toggle(!!findOption(args, "value", !settings.store.isEnabled));
            sendBotMessage(ctx.channel.id, {
                content: settings.store.isEnabled ? "Signature enabled!" : "Signature disabled!",
            });
        },
    }],
    onBeforeMessageSend(_, message) {
        if (message.content.trim().startsWith("/")) return;
        const { isEnabled, textHeader, name } = settings.store;
        if (isEnabled) message.content += `\n${textHeader ? textHeader + " " : ""}${name}`;
    },
});
