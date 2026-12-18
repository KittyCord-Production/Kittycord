import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    format: {
        type: OptionType.SELECT,
        description: "Choose the image format to use for non-animated images. Animated images will always use .webp",
        options: [
            { label: "webp", value: "webp", default: true },
            { label: "png", value: "png" },
            { label: "jpg", value: "jpg" },
        ],
    },
    imgSize: {
        displayName: "Image Size",
        type: OptionType.SELECT,
        description: "The image size to use",
        options: [
            { label: "128", value: "128" },
            { label: "256", value: "256" },
            { label: "512", value: "512" },
            { label: "1024", value: "1024", default: true },
            { label: "2048", value: "2048" },
            { label: "4096", value: "4096" },
        ],
    },
});

const cleanups: (() => void)[] = [];
const CDN = "https://cdn.discordapp.com";

function assetUrl(path: string, hash: string, animated = hash.startsWith("a_")): string {
    const format = animated ? "webp" : settings.store.format;
    return `${CDN}/${path}/${hash}.${format}?size=${settings.store.imgSize}${animated ? "&animated=true" : ""}`;
}

function userAvatar(userId: string, user: Record<string, any>): string {
    if (user.avatar) return assetUrl(`avatars/${userId}`, user.avatar);
    const index = user.discriminator && user.discriminator !== "0"
        ? Number(user.discriminator) % 5
        : /^\d+$/.test(userId)
            ? Number((BigInt(userId) >> 22n) % 6n)
            : 0;
    return `${CDN}/embed/avatars/${index}.png`;
}

function showAsset(title: string, url?: string) {
    if (!url) {
        showToast?.(`${title} is unavailable.`, "info");
        return;
    }
    const copied = copyToClipboard?.(url);
    confirmAction({
        title,
        body: copied ? `${url}\n\nCopied to clipboard.` : url,
        confirmText: "Open Image",
        onConfirm: () => openExternal?.(url),
    });
}

function getGuildId(event: Equicord.UiClickEvent): string | undefined {
    return event.guildId || (event.channelId && ChannelStore.getChannel(event.channelId)?.guild_id);
}

async function fetchUserAsset(event: Equicord.UiClickEvent, kind: "avatar" | "banner" | "decoration" | "member") {
    const id = event.userId;
    if (!id) {
        showToast?.("No user selected.", "info");
        return;
    }
    const guildId = kind === "member" || kind === "banner" ? getGuildId(event) : undefined;
    if (kind === "member" && !guildId) {
        showToast?.("No server selected.", "info");
        return;
    }
    let user = UserStore.getUser(id);
    let member = guildId && GuildStore.getGuild(guildId)?.members?.find((item: any) => item?.user?.id === id || item?.user_id === id);
    let profileBanner: string | undefined;
    let memberBanner: string | undefined;
    try {
        if (
            !user
            || (kind === "banner" && (!user.banner || Boolean(guildId)))
            || (kind === "decoration" && !user.avatar_decoration_data && !user.avatar_decoration)
            || (kind === "member" && !member?.avatar)
        ) {
            const { body } = await RestAPI.get({
                url: `/users/${id}/profile`,
                query: guildId ? { guild_id: guildId } : undefined,
            });
            user = body?.user ?? user;
            member = body?.guild_member ?? member;
            profileBanner = body?.user_profile?.banner ?? body?.user?.banner;
            memberBanner = body?.guild_member_profile?.banner ?? body?.guild_member?.banner;
        }
    } catch {
        // Cache entries can still supply the user's standard avatar.
    }

    switch (kind) {
        case "avatar":
            showAsset("Avatar", user && userAvatar(id, user));
            break;
        case "banner": {
            if (guildId && memberBanner) {
                showAsset("Server Banner", assetUrl(`guilds/${guildId}/users/${id}/banners`, memberBanner));
                break;
            }
            const bannerHash = profileBanner ?? user?.banner;
            showAsset("Banner", bannerHash ? assetUrl(`banners/${id}`, bannerHash) : undefined);
            break;
        }
        case "member":
            showAsset("Server Avatar", member?.avatar ? assetUrl(`guilds/${guildId}/users/${id}/avatars`, member.avatar) : undefined);
            break;
        case "decoration": {
            const asset = user?.avatar_decoration_data?.asset ?? user?.avatar_decoration;
            showAsset("Avatar Decoration", typeof asset === "string" ? `${CDN}/avatar-decoration-presets/${asset}.png?size=${settings.store.imgSize}&passthrough=true` : undefined);
            break;
        }
    }
}

async function showGroupIcon(event: Equicord.UiClickEvent) {
    if (!event.channelId) return;
    let channel = ChannelStore.getChannel(event.channelId);
    if (channel && Number(channel.type) !== 3) {
        showToast?.("This channel is not a Group DM.", "info");
        return;
    }
    if (!channel?.icon) {
        try {
            channel = (await RestAPI.get(`/channels/${event.channelId}`)).body;
        } catch {
            showToast?.("Could not fetch the group DM icon.", "warning");
            return;
        }
    }
    if (Number(channel?.type) !== 3) {
        showToast?.("This channel is not a Group DM.", "info");
        return;
    }
    showAsset("Group DM Icon", channel?.icon ? assetUrl(`channel-icons/${event.channelId}`, channel.icon) : undefined);
}


definePlugin({
    name: "ViewIcons",
    description: "Makes avatars and banners in user profiles clickable, adds View Icon/Banner/Avatar Decoration entries in the user, server and group channel context menu.",
    tags: ["Media", "Servers", "Appearance"],
    authors: [Devs.Ven, Devs.TheKodeToad, Devs.Nuckyz, Devs.nyx],
    isVencord: true,
    settings,

    start() {
        for (const nav of ["user-context", "avatar-edit-context"]) {
            cleanups.push(
                addContextMenuItem(nav, {
                    icon: "icons/Image.svg",
                    id: "vc-view-avatar",
                    label: "View Avatar",
                    requires: "user",
                    onClick: event => fetchUserAsset(event, "avatar"),
                }),
                addContextMenuItem(nav, {
                    icon: "icons/Image.svg",
                    id: "vc-view-banner",
                    label: "View Banner",
                    onClick: event => fetchUserAsset(event, "banner"),
                }),
                addContextMenuItem(nav, {
                    icon: "icons/Image.svg",
                    id: "vc-view-server-avatar",
                    label: "View Server Avatar",
                    render({ userId, guildId }) {
                        if (!userId || !guildId) return null;
                        const member = GuildStore.getGuild(guildId)?.members?.find((item: any) => item?.user?.id === userId || item?.user_id === userId);
                        return !member || member.avatar ? {} : null;
                    },
                    onClick: event => fetchUserAsset(event, "member"),
                }),
                addContextMenuItem(nav, {
                    icon: "icons/Image.svg",
                    id: "vc-view-avatar-decoration",
                    label: "View Avatar Decoration",
                    render({ userId }) {
                        if (!userId) return null;
                        const user = UserStore.getUser(userId);
                        return user?.avatar_decoration_data === null && !user.avatar_decoration ? null : {};
                    },
                    onClick: event => fetchUserAsset(event, "decoration"),
                }),
            );
        }
        cleanups.push(
            addContextMenuItem("guild-context", {
                icon: "icons/Image.svg",
                id: "vc-view-guild-icon",
                label: "View Server Icon",
                render({ guildId }) {
                    const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
                    return !guild || guild.icon ? {} : null;
                },
                async onClick(event) {
                    const guildId = getGuildId(event);
                    if (!guildId) return;
                    const guild = GuildStore.getGuild(guildId) ?? await RestAPI.get(`/guilds/${guildId}`).then(res => res.body).catch(() => undefined);
                    showAsset("Server Icon", guild?.icon ? assetUrl(`icons/${guildId}`, guild.icon) : undefined);
                },
            }),
            addContextMenuItem("guild-context", {
                icon: "icons/Image.svg",
                id: "vc-view-guild-banner",
                label: "View Server Banner",
                async onClick(event) {
                    const guildId = getGuildId(event);
                    if (!guildId) return;
                    const cached = GuildStore.getGuild(guildId);
                    const guild = cached?.banner ? cached : await RestAPI.get(`/guilds/${guildId}`).then(res => res.body).catch(() => cached);
                    showAsset("Server Banner", guild?.banner ? assetUrl(`banners/${guildId}`, guild.banner) : undefined);
                },
            }),
        );
        for (const nav of ["gdm-context", "channel-context"]) {
            cleanups.push(addContextMenuItem(nav, {
                icon: "icons/Image.svg",
                id: "vc-view-gdm-icon",
                label: "View Group DM Icon",
                render({ channelId }) {
                    const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
                    return !channel || Number(channel.type) === 3 ? {} : null;
                },
                onClick: showGroupIcon,
            }));
        }
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
