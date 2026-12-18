import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const TAG_DEFS = [
    { name: "WEBHOOK", displayName: "Webhook", description: "Messages sent by webhooks" },
    { name: "OWNER", displayName: "Owner", description: "Owns the server" },
    { name: "ADMINISTRATOR", displayName: "Admin", description: "Has the administrator permission" },
    { name: "MODERATOR_STAFF", displayName: "Staff", description: "Can manage the server, channels or roles" },
    { name: "MODERATOR", displayName: "Mod", description: "Can manage messages or kick/ban people" },
    { name: "VOICE_MODERATOR", displayName: "VC Mod", description: "Can manage voice chats" },
    { name: "CHAT_MODERATOR", displayName: "Chat Mod", description: "Can timeout people" },
] as const;

type TagName = typeof TAG_DEFS[number]["name"];

interface TagConfig {
    text: string;
    showInChat: boolean;
    showInNotChat: boolean;
}

type TagConfigMap = Record<TagName, TagConfig>;

const TAG_CONFIG_KEY = "MoreUserTags_tagSettings";

function getTagConfigs(): TagConfigMap {
    const saved = Storage.get<Partial<Record<TagName, Partial<TagConfig>>>>(TAG_CONFIG_KEY, {}) ?? {};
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
    Storage.set(TAG_CONFIG_KEY, current as unknown as Equicord.Json);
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
});
