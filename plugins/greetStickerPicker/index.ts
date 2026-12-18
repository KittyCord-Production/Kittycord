import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_WELCOME_STICKER_ID = "749054660769218631";

const settings = definePluginSettings({
    greetMode: {
        type: OptionType.SELECT,
        options: [
            { label: "Greet (you can only greet 3 times)", value: "Greet", default: true },
            { label: "Normal Message (you can greet spam)", value: "Message" },
        ],
        description: "Choose the greet mode",
    },
    multiGreetChoices: {
        type: OptionType.CUSTOM,
        description: "Selected welcome sticker IDs for multi-greet",
        default: [] as string[],
        hidden: true,
    },
    unholyMultiGreetEnabled: {
        type: OptionType.BOOLEAN,
        description: "Allow up to three greet stickers in normal message mode",
        default: false,
        hidden: true,
    },
});

const cleanups: (() => void)[] = [];
let active = false;

function readConfiguredChoices(): string[] {
    const raw = settings.store.multiGreetChoices as unknown;
    const list = Array.isArray(raw)
        ? raw.map(v => String(v).trim()).filter(Boolean)
        : typeof raw === "string"
            ? raw.split(/[\s,]+/).map(v => v.trim()).filter(Boolean)
            : [];
    const deduped = [...new Set(list)];
    return deduped.length ? deduped : [DEFAULT_WELCOME_STICKER_ID];
}

function sendStickers(channelId: string, stickerIds: string[], replyId?: string) {
    const ids = [...new Set(stickerIds.map(id => id.trim()).filter(Boolean))];
    const normalMessage = settings.store.greetMode === "Message" || ids.length > 1;
    const limit = settings.store.unholyMultiGreetEnabled ? 3 : 1;
    if (!ids.length || ids.length > limit || ids.some(id => !/^\d{17,20}$/.test(id))) {
        showToast?.(
            limit === 1
                ? "Choose one valid sticker ID (or enable unholyMultiGreetEnabled for up to 3)."
                : "Choose 1 to 3 valid sticker IDs.",
            "warning",
        );
        return;
    }
    const isReplyGreet = !normalMessage && Boolean(replyId);
    const guildId = ChannelStore.getChannel(channelId)?.guild_id;
    const messageReference = replyId && normalMessage
        ? {
            type: 0,
            channel_id: channelId,
            message_id: replyId,
            ...(guildId ? { guild_id: guildId } : {}),
        }
        : undefined;
    const url = normalMessage
        ? `/channels/${channelId}/messages`
        : isReplyGreet
            ? `/channels/${channelId}/messages/${replyId}/greet`
            : `/channels/${channelId}/greet`;
    const body = isReplyGreet
        ? { sticker_ids: ids }
        : {
            ...(normalMessage ? { content: "", tts: false } : {}),
            sticker_ids: ids,
            ...(messageReference ? { message_reference: messageReference, allowed_mentions: { parse: [], replied_user: true } } : {}),
        };
    void RestAPI.post({
        url,
        body,
    }).catch(() => {
        if (active) showToast?.("Discord could not send the selected greet sticker.", "warning");
    });
}

definePlugin({
    name: "GreetStickerPicker",
    description: "Allows you to use any greet sticker instead of only the random one by right-clicking the 'Wave to say hi!' button",
    tags: ["Emotes", "Customisation"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    start() {
        active = true;
        cleanups.push(
            addContextMenuItem("message", {
                id: "greet-with-sticker",
                label: "Reply with greet sticker",
                icon: "icons/Sticker.svg",
                onClick(event) {
                    const { channelId, messageId } = event;
                    if (!channelId || !messageId) return;
                    const choices = readConfiguredChoices();
                    const toSend = settings.store.unholyMultiGreetEnabled ? choices.slice(0, 3) : [choices[0]];
                    confirmAction({
                        title: "Reply with greet sticker",
                        body: `Send greet sticker${toSend.length > 1 ? "s" : ""} (${settings.store.greetMode} mode)?\n${toSend.join(", ")}`,
                        confirmText: "Send sticker",
                        onConfirm() { if (active) sendStickers(channelId, toSend, messageId); },
                    });
                },
            }),
        );
    },

    stop() {
        active = false;
        while (cleanups.length) cleanups.pop()?.();
    },
});
