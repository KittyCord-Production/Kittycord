import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { GuildStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const OPT_IN_CHANNELS_OFF = 1 << 13;
const OPT_IN_CHANNELS_ON = 1 << 14;

const settings = definePluginSettings({
    guild: {
        description: "Mute Guild automatically",
        type: OptionType.BOOLEAN,
        default: true,
    },
    messages: {
        description: "Server Notification Settings",
        type: OptionType.SELECT,
        options: [
            { label: "All messages", value: 0 },
            { label: "Only @mentions", value: 1 },
            { label: "Nothing", value: 2 },
            { label: "Server default", value: 3, default: true },
        ],
    },
    everyone: {
        description: "Suppress @everyone and @here",
        type: OptionType.BOOLEAN,
        default: true,
    },
    role: {
        description: "Suppress All Role @mentions",
        type: OptionType.BOOLEAN,
        default: true,
    },
    highlights: {
        description: "Suppress Highlights automatically",
        type: OptionType.BOOLEAN,
        default: true,
    },
    events: {
        description: "Mute New Events automatically",
        type: OptionType.BOOLEAN,
        default: true,
    },
    showAllChannels: {
        description: "Show all channels automatically",
        type: OptionType.BOOLEAN,
        default: true,
    },
    mobilePush: {
        description: "Mute Mobile Push Notifications automatically",
        type: OptionType.BOOLEAN,
        default: true,
    },
    voiceChannels: {
        description: "Hide names in Voice channels automatically",
        type: OptionType.BOOLEAN,
        default: false,
    },
});

const knownGuilds = new Set<string>();
const guildFlags = new Map<string, number>();
const cleanups: (() => void)[] = [];
let readyReceived = false;
let selfId: string | null = null;
let running = false;

function isOptInGuild(guildId: string, providedFeatures?: unknown[]): boolean {
    const guild = GuildStore.getGuild(guildId);
    const features: unknown[] = Array.isArray(providedFeatures)
        ? providedFeatures
        : Array.isArray(guild?.features)
            ? guild.features
            : [];
    return features.includes("COMMUNITY") || features.includes("GUILD_ONBOARDING");
}

function applyDefaultSettings(guildId: string | null | undefined, notify = false, features?: unknown[]): void {
    if (!guildId || guildId === "@me" || guildId === "null") return;

    const body: Record<string, Equicord.Json> = {
        muted: settings.store.guild,
        mobile_push: !settings.store.mobilePush,
        suppress_everyone: settings.store.everyone,
        suppress_roles: settings.store.role,
        mute_scheduled_events: settings.store.events,
        notify_highlights: settings.store.highlights ? 1 : 0,
    };

    if (settings.store.messages !== 3) {
        body.message_notifications = settings.store.messages;
    }

    if (settings.store.showAllChannels && isOptInGuild(guildId, features)) {
        const currentFlags = guildFlags.get(guildId) ?? 0;
        body.flags = (currentFlags & ~OPT_IN_CHANNELS_OFF) | OPT_IN_CHANNELS_ON;
    }

    void RestAPI.patch({ url: `/users/@me/guilds/${guildId}/settings`, body })
        .then(() => {
            if (notify && running) {
                const name = GuildStore.getGuild(guildId)?.name || guildId;
                showToast?.(`Applied NewGuildSettings to ${name}.`, "success");
            }
        })
        .catch(() => {
            if (notify && running) {
                showToast?.("Failed to apply NewGuildSettings.", "danger");
            }
        });
}

function recordGuildFlags(entry: any): void {
    if (entry?.guild_id && typeof entry.flags === "number") {
        guildFlags.set(String(entry.guild_id), entry.flags);
    }
}

definePlugin({
    name: "NewGuildSettings",
    description: "Automatically mute new servers and change various other settings upon joining",
    authors: [Devs.Glitch, Devs.Nuckyz, Devs.carince, Devs.Mopi, Devs.GabiRP],
    isVencord: true,
    isModified: true,
    tags: ["Servers", "Customisation"],
    settings,

    start() {
        running = true;
        knownGuilds.clear();
        guildFlags.clear();
        const me = UserStore.getCurrentUser();
        const existingGuilds = GuildStore.getGuilds();
        if (me?.id || existingGuilds.length > 0) {
            readyReceived = true;
            selfId = typeof me?.id === "string" ? me.id : null;
            for (const g of existingGuilds) {
                if (typeof g?.id === "string") knownGuilds.add(g.id);
            }
        } else {
            readyReceived = false;
            selfId = null;
        }

        const handleMenuClick = ({ guildId }: Equicord.UiClickEvent) => {
            if (!guildId) {
                showToast?.("NewGuildSettings: no server selected.", "warning");
                return;
            }
            applyDefaultSettings(guildId, true);
        };

        cleanups.push(
            addContextMenuItem("guild-context", {
                id: "vc-newguildsettings-apply",
                label: "Apply NewGuildSettings",
                icon: "icons/Settings.svg",
                requires: "guild",
                onClick: handleMenuClick,
            }),
            addContextMenuItem("guild-header-popout", {
                id: "vc-newguildsettings-apply",
                label: "Apply NewGuildSettings",
                icon: "icons/Settings.svg",
                requires: "guild",
                onClick: handleMenuClick,
            }),
        );
    },

    stop() {
        running = false;
        while (cleanups.length) cleanups.pop()?.();
        knownGuilds.clear();
        guildFlags.clear();
        readyReceived = false;
        selfId = null;
    },

    gateway: {
        READY(data: { user?: { id?: string }; guilds?: { id?: string }[]; user_guild_settings?: any }) {
            readyReceived = true;
            knownGuilds.clear();
            guildFlags.clear();
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (typeof g?.id === "string") knownGuilds.add(g.id);
                }
            }
            const ugs = Array.isArray(data?.user_guild_settings)
                ? data.user_guild_settings
                : Array.isArray(data?.user_guild_settings?.entries)
                    ? data.user_guild_settings.entries
                    : [];
            for (const entry of ugs) recordGuildFlags(entry);
        },
        USER_GUILD_SETTINGS_UPDATE(data: Record<string, any>) {
            recordGuildFlags(data);
        },
        GUILD_CREATE(data: { id?: string; features?: unknown[] }) {
            const id = data?.id;
            if (typeof id !== "string" || !id) return;
            const isNew = readyReceived && !knownGuilds.has(id);
            knownGuilds.add(id);
            if (isNew) {
                applyDefaultSettings(id, false, data.features);
            }
        },
        GUILD_DELETE(data: { id?: string; unavailable?: boolean }) {
            if (typeof data?.id === "string" && !data.unavailable) {
                knownGuilds.delete(data.id);
                guildFlags.delete(data.id);
            }
        },
        GUILD_JOIN_REQUEST_UPDATE(data: { guild_id?: string; status?: string; request?: { user_id?: string } }) {
            const uid = selfId || (UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()!.id) : null);
            if (
                data?.status === "APPROVED" &&
                typeof data.guild_id === "string" &&
                uid &&
                data.request?.user_id === uid
            ) {
                knownGuilds.add(data.guild_id);
                applyDefaultSettings(data.guild_id);
            }
        },
    },
});
