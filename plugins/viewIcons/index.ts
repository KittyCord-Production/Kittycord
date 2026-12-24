import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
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
    openModal({
        size: "xl",
        body: { type: "image", src: url, width: 720, height: 720 },
        footer: [{ label: "Open in Browser", variant: "secondary", action: "open" }],
        onAction: action => action === "open" && openExternal?.(url.replace(/(?<=[?&]size=)\d+/, "4096")),
    });
}

function getGuildId(event: Equicord.UiClickEvent): string | undefined {
    return event.guildId || (event.channelId && ChannelStore.getChannel(event.channelId)?.guild_id);
}

async function fetchUserAsset(event: Equicord.UiClickEvent, kind: "avatar" | "decoration" | "member") {
    const id = event.userId;
    if (!id) {
        showToast?.("No user selected.", "info");
        return;
    }
    const guildId = kind === "member" ? getGuildId(event) : undefined;
    if (kind === "member" && !guildId) {
        showToast?.("No server selected.", "info");
        return;
    }
    let user = UserStore.getUser(id);
    let member = guildId && GuildStore.getGuild(guildId)?.members?.find((item: any) => item?.user?.id === id || item?.user_id === id);
    try {
        if (
            !user
            || (kind === "decoration" && !user.avatar_decoration_data && !user.avatar_decoration)
            || (kind === "member" && !member?.avatar)
        ) {
            const { body } = await RestAPI.get({
                url: `/users/${id}/profile`,
                query: guildId ? { guild_id: guildId } : undefined,
            });
            user = body?.user ?? user;
            member = body?.guild_member ?? member;
        }
    } catch {
        // Cache entries can still supply the user's standard avatar.
    }

    switch (kind) {
        case "avatar":
            showAsset("Avatar", user && userAvatar(id, user));
            break;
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

const UserContext: NavContextMenuPatchCallback = (children, context) => {
    const { userId, guildId } = context;
    if (!userId) return;
    const member = guildId && GuildStore.getGuild(guildId)?.members?.find((item: any) => item?.user?.id === userId || item?.user_id === userId);
    const user = UserStore.getUser(userId);
    const group: Equicord.ContextMenuRow[] = [
        { id: "view-avatar", label: "View Avatar", onClick: event => fetchUserAsset({ ...event, ...context }, "avatar") },
    ];
    if (guildId && (!member || member.avatar)) {
        group.push({ id: "view-server-avatar", label: "View Server Avatar", onClick: event => fetchUserAsset({ ...event, ...context }, "member") });
    }
    if (user?.avatar_decoration_data !== null || user.avatar_decoration) {
        group.push({ id: "view-avatar-decoration", label: "View Avatar Decoration", onClick: event => fetchUserAsset({ ...event, ...context }, "decoration") });
    }
    children.splice(-1, 0, group);
};

const GuildContext: NavContextMenuPatchCallback = (children, { guildId }) => {
    if (!guildId) return;
    const cached = GuildStore.getGuild(guildId);
    const group: Equicord.ContextMenuRow[] = [];
    if (!cached || cached.icon) {
        group.push({
            id: "view-icon",
            label: "View Icon",
            async onClick() {
                const guild = cached ?? await RestAPI.get(`/guilds/${guildId}`).then(res => res.body).catch(() => undefined);
                showAsset("Server Icon", guild?.icon ? assetUrl(`icons/${guildId}`, guild.icon) : undefined);
            },
        });
    }
    if (!cached || cached.banner !== null) {
        group.push({
            id: "view-banner",
            label: "View Banner",
            async onClick() {
                const guild = cached?.banner ? cached : await RestAPI.get(`/guilds/${guildId}`).then(res => res.body).catch(() => cached);
                showAsset("Server Banner", guild?.banner ? assetUrl(`banners/${guildId}`, guild.banner) : undefined);
            },
        });
    }
    if (group.length) children.splice(-1, 0, group);
};

const GroupDMContext: NavContextMenuPatchCallback = (children, context) => {
    const channel = context.channelId ? ChannelStore.getChannel(context.channelId) : undefined;
    if (!context.channelId || channel && Number(channel.type) !== 3) return;
    children.splice(-1, 0, [{ id: "view-group-channel-icon", label: "View Icon", onClick: event => showGroupIcon({ ...event, ...context }) }]);
};

definePlugin({
    name: "ViewIcons",
    description: "Makes avatars and banners in user profiles clickable, adds View Icon/Banner/Avatar Decoration entries in the user, server and group channel context menu.",
    tags: ["Media", "Servers", "Appearance"],
    authors: [Devs.Ven, Devs.TheKodeToad, Devs.Nuckyz, Devs.nyx],
    isVencord: true,
    settings,

    contextMenus: {
        "user-context": UserContext,
        "avatar-edit-context": UserContext,
        "guild-context": GuildContext,
        "gdm-context": GroupDMContext,
        "channel-context": GroupDMContext,
    },
});
