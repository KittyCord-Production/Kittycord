import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { GuildStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    copyUnicode: {
        type: OptionType.BOOLEAN,
        description: "Copy the raw unicode character instead of :name: for default emojis (👽)",
        default: true,
    },
});

const cleanups: (() => void)[] = [];

definePlugin({
    name: "CopyEmojiMarkdown",
    description: "Allows you to copy emojis as formatted string (<:blobcatcozy:1026533070955872337>)",
    tags: ["Emotes", "Utility"],
    authors: [Devs.HappyEnderman, Devs.Vishnya],
    isVencord: true,
    settings,

    start() {
        cleanups.push(addContextMenuItem("expression-picker", {
            icon: "icons/Copy.svg",
            id: "vc-copy-emoji-markdown",
            label: "Copy Emoji Markdown",
            render({ emojiId }) {
                if (!emojiId) return null;
                for (const guild of GuildStore.getGuilds()) {
                    if (!Array.isArray(guild.emojis)) continue;
                    const emoji = guild.emojis.find((item: any) => String(item?.id) === emojiId);
                    if (!emoji?.name) continue;
                    const markdown = `<${emoji.animated ? "a" : ""}:${emoji.name.replace(/~\d+$/, "")}:${emojiId}>`;
                    return {
                        onClick() {
                            if (copyToClipboard?.(markdown)) showToast?.("Success! Copied emoji markdown.", "success");
                        },
                    };
                }
                return null;
            },
        }));
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
