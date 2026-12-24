import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const TAG_DEFS = [
    { name: "WEBHOOK", displayName: "Webhook", description: "Messages sent by webhooks" },
    { name: "OWNER", displayName: "Owner", description: "Owns the server" },
    { name: "ADMINISTRATOR", displayName: "Admin", description: "Has the administrator permission", permissions: ["ADMINISTRATOR"] },
    { name: "MODERATOR_STAFF", displayName: "Staff", description: "Can manage the server, channels or roles", permissions: ["MANAGE_GUILD", "MANAGE_CHANNELS", "MANAGE_ROLES"] },
    { name: "MODERATOR", displayName: "Mod", description: "Can manage messages or kick/ban people", permissions: ["MANAGE_MESSAGES", "KICK_MEMBERS", "BAN_MEMBERS"] },
    { name: "VOICE_MODERATOR", displayName: "VC Mod", description: "Can manage voice chats", permissions: ["MOVE_MEMBERS", "MUTE_MEMBERS", "DEAFEN_MEMBERS"] },
    { name: "CHAT_MODERATOR", displayName: "Chat Mod", description: "Can timeout people", permissions: ["MODERATE_MEMBERS"] },
] as const;

type TagName = typeof TAG_DEFS[number]["name"];

interface TagConfig {
    text: string;
    showInChat: boolean;
    showInNotChat: boolean;
}

type TagConfigMap = Record<TagName, TagConfig>;

function getTagConfigs(): TagConfigMap {
    const saved: Partial<Record<TagName, Partial<TagConfig>>> = settings.store.tagSettings ?? {};
    const out = {} as TagConfigMap;
    for (const def of TAG_DEFS) {
        const cur = saved[def.name];
        out[def.name] = {
            text: typeof cur?.text === "string" ? cur.text : def.displayName,
            showInChat: typeof cur?.showInChat === "boolean" ? cur.showInChat : true,
            showInNotChat: typeof cur?.showInNotChat === "boolean" ? cur.showInNotChat : true,
        };
    }
    return out;
}

function updateTagConfig(name: TagName, patch: Partial<TagConfig>): void {
    const current = getTagConfigs();
    current[name] = { ...current[name], ...patch };
    settings.store.tagSettings = current as any;
}

function getTag(user: any, channel: any, isChat: boolean, message?: any): string | null {
    if (!user?.id) return null;
    if (isChat && user.id === "1") return null;
    if (user.bot && settings.store.dontShowForBots) return null;
    if (!channel) return null;

    const configs = getTagConfigs();
    const ownerId = GuildStore.getGuild(channel.guild_id ?? "")?.owner_id;
    const perms = PermissionStore.computePermissions(channel, user.id) ?? 0n;

    for (const tag of TAG_DEFS) {
        if (isChat ? !configs[tag.name].showInChat : !configs[tag.name].showInNotChat) continue;
        if (tag.name !== "OWNER" && ownerId === user.id && (isChat ? !configs.OWNER.showInChat : !configs.OWNER.showInNotChat)) continue;

        const matches = "permissions" in tag
            ? tag.permissions.some(perm => (perms & PermissionsBits[perm]) !== 0n)
            : tag.name === "OWNER"
                ? ownerId === user.id
                : !!message?.webhook_id && user.bot && user.discriminator === "0000"
                    && !(message.type === 0 && message.message_reference && !settings.store.showWebhookTagFully);
        if (matches) return configs[tag.name].text || tag.displayName;
    }

    return null;
}

const settings = definePluginSettings({
    dontShowForBots: {
        description: "Don't show extra tags for bots (excluding webhooks)",
        type: OptionType.BOOLEAN,
        default: false,
    },
    dontShowBotTag: {
        description: "Only show extra tags for bots / Hide [APP] text",
        type: OptionType.BOOLEAN,
        default: false,
        restartNeeded: true,
    },
    showWebhookTagFully: {
        description: "Show Webhook tag in followed channels like announcements",
        type: OptionType.BOOLEAN,
        default: false,
    },
    noAppsAllowed: {
        description: "Replaces app for bot",
        type: OptionType.BOOLEAN,
        default: false,
        restartNeeded: true,
    },
    tagSettings: {
        type: OptionType.COMPONENT,
        description: "Configure tag labels and visibility",
        default: {} as Partial<Record<TagName, Partial<TagConfig>>>,
        render(): Equicord.UiNode {
            const configs = getTagConfigs();
            return {
                type: "stack",
                gap: 10,
                children: [
                    ...TAG_DEFS.map(def => {
                        const cfg = configs[def.name];
                        return {
                            type: "card" as const,
                            gap: 6,
                            padding: 10,
                            bordered: true,
                            children: [
                                { type: "heading" as const, title: `${def.displayName} Tag`, description: def.description },
                                {
                                    type: "input" as const,
                                    id: `mut-text-${def.name}`,
                                    value: cfg.text,
                                    placeholder: `Text on tag (default: ${def.displayName})`,
                                    action: `text:${def.name}`,
                                },
                                {
                                    type: "switch" as const,
                                    id: `mut-chat-${def.name}`,
                                    label: "Show in messages",
                                    value: cfg.showInChat,
                                    action: `chat:${def.name}`,
                                },
                                {
                                    type: "switch" as const,
                                    id: `mut-notchat-${def.name}`,
                                    label: "Show in member list and profiles",
                                    value: cfg.showInNotChat,
                                    action: `notchat:${def.name}`,
                                },
                            ],
                        };
                    }),
                ],
            };
        },
        onAction(action: string, value?: string) {
            const [kind, tagName] = action.split(":") as [string, TagName];
            if (!TAG_DEFS.some(t => t.name === tagName)) return;
            const cfg = getTagConfigs()[tagName];
            if (kind === "text") {
                updateTagConfig(tagName, { text: value ?? "" });
            } else if (kind === "chat") {
                updateTagConfig(tagName, { showInChat: value !== undefined ? value === "true" : !cfg.showInChat });
            } else if (kind === "notchat") {
                updateTagConfig(tagName, { showInNotChat: value !== undefined ? value === "true" : !cfg.showInNotChat });
            }
        },
    },
});

definePlugin({
    name: "MoreUserTags",
    description: "Adds tags for webhooks and moderative roles (owner, admin, etc.)",
    tags: ["Appearance", "Chat"],
    authors: [Devs.Cyn, Devs.TheSun, Devs.RyanCaoDev, Devs.LordElias, Devs.AutumnVN, EquicordDevs.Hen, EquicordDevs.meowabyte],
    settings,
    renderNicknameIcon({ userId }) {
        const text = getTag(UserStore.getUser(userId), ChannelStore.getChannel(SelectedChannelStore.getChannelId() ?? ""), false);
        return text && { type: "badge", text, color: "#ffffff", bg: "#5865f2" };
    },
    renderMessageDecoration({ message, channel }) {
        const text = getTag(message.author, channel, true, message);
        return text && { type: "badge", text, color: "#ffffff", bg: "#5865f2" };
    },
    renderMemberListDecorator({ user }) {
        const text = getTag(user, ChannelStore.getChannel(SelectedChannelStore.getChannelId() ?? ""), false);
        return text ? { text, color: "#ffffff", background: "#5865f2" } : null;
    },
});
