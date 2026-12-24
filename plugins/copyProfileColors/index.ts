import { addContextMenuItem } from "@api/ContextMenu";
import { ChannelStore, SelectedChannelStore, UserProfileStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

function toHex(color: number): string {
    return (color & 0xffffff).toString(16).padStart(6, "0");
}

function profileColors(userId: string, guildId?: string) {
    const profile = guildId
        ? UserProfileStore.getGuildMemberProfile(userId, guildId)
        : UserProfileStore.getUserProfile(userId);
    if (!profile?.themeColors || profile.themeColors.length < 2) return undefined;
    return `Primary-color #${toHex(profile.themeColors[0])}, Secondary-Color #${toHex(profile.themeColors[1])}`;
}

function copyColors(userId?: string, guildId?: string): { text: string; kind: "success" | "critical" | "warning"; } {
    if (!userId) return { text: "No user selected.", kind: "warning" };
    const formatted = profileColors(userId, guildId);
    if (!formatted) return { text: "No profile colors found!", kind: "critical" };
    if (copyToClipboard?.(formatted)) {
        return { text: "Profile colors copied to clipboard!", kind: "success" };
    }
    return { text: "Error copying profile colors!", kind: "critical" };
}

function effectiveGuildId(guildId?: string, channelId?: string): string | undefined {
    return guildId || ChannelStore.getChannel(channelId ?? SelectedChannelStore.getChannelId() ?? "")?.guild_id;
}

const cleanups: (() => void)[] = [];

definePlugin({
    name: "CopyProfileColors",
    description: "A plugin to copy people's profile gradient colors to clipboard.",
    tags: ["Appearance", "Customisation"],
    authors: [EquicordDevs.Crxa, EquicordDevs.Cortex, EquicordDevs.Gir0fa],

    start() {
        for (const navId of ["user-context", "user-profile-actions"]) {
            cleanups.push(
                addContextMenuItem(navId, {
                    icon: "icons/EyeDropper.svg",
                    id: "CopyProfileColors",
                    label: "Copy Profile Colors",
                    requires: "user",
                    onClick(event) {
                        const result = copyColors(event.userId);
                        showToast?.(result.text, result.kind);
                    },
                }),
                addContextMenuItem(navId, {
                    icon: "icons/EyeDropper.svg",
                    id: "CopyServerProfileColors",
                    label: "Copy Server Profile Colors",
                    render: ({ userId, guildId, channelId }) => {
                        const guild = effectiveGuildId(guildId, channelId);
                        return userId && guild && profileColors(userId, guild) ? {} : null;
                    },
                    onClick(event) {
                        const guild = effectiveGuildId(event.guildId, event.channelId);
                        if (!guild) return;
                        const result = copyColors(event.userId, guild);
                        showToast?.(result.text, result.kind);
                    },
                }),
            );
        }
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
