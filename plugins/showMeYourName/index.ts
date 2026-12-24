import { findGroupChildrenByChildId } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { definePluginSettings, migratePluginSetting } from "@api/Settings";
import { RelationshipStore, UserStore } from "@api/Stores";
import { getLegacyUserSetting } from "@api/UserSettings";
import { Devs, EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const CUSTOM_NICKNAMES_KEY = "SMYNCustomNicknames";
const DEFAULT_TEMPLATE = "{custom, friend, nick} [{display}] (@{user})";
const ROLE_COLOR_PATTERN = /^role((?:\+|-)\d{0,4})?$/iu;
const SYMBOL_PATTERN = /^[^\w\s]{1,3}$/u;
let running = false;
let customNicknames: Record<string, string> = {};

function isValidColor(color: string): boolean {
    const trimmed = color.trim();
    if (!color) return true;
    if (trimmed.length !== color.length) return false;
    if (trimmed.toLowerCase() === "role") return true;
    if (color.toLowerCase().includes("role")) {
        const m = ROLE_COLOR_PATTERN.exec(color);
        const pct = parseInt(m?.[1] || "", 10);
        return !isNaN(pct) && pct <= 100 && pct >= -100;
    }
    return /^(#[0-9a-f]{3,8}|(?:rgb|hsl)a?\([^)]+\)|var\(--[^)]+\)|[a-z]{3,20})$/i.test(trimmed);
}

function isValidTemplate(value: string): boolean {
    const items = splitTemplate(value);
    if (!items.length || items.length > 4) return false;
    return !items.some(item => {
        const { prefix, suffix, keys } = parseTemplateItem(item);
        return (
            prefix.length > 3
            || suffix.length > 3
            || (Boolean(prefix) && !SYMBOL_PATTERN.test(prefix))
            || (Boolean(suffix) && !SYMBOL_PATTERN.test(suffix))
            || !keys.length
            || keys.length > 5
            || keys.some(k => !["custom", "friend", "nick", "display", "user"].includes(k))
        );
    });
}

const settings = definePluginSettings({
    messages: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display custom name format in messages.",
    },
    replies: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display custom name format in replies.",
    },
    mentions: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display custom name format in mentions.",
    },
    typingIndicator: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display the first available name listed in your custom name format in the typing indicator.",
    },
    memberList: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display the first available name listed in your custom name format in the members list, DMs list, friends list, and Active Now.",
    },
    searchAutocomplete: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display the first available name listed in your custom name format in mention and search autocomplete.",
    },
    profilePopout: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display the first available name listed in your custom name format in profile popouts.",
    },
    voiceChannels: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display the first available name listed in your custom name format in voice channels.",
    },
    reactions: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Display the first available name listed in your custom name format in reaction tooltips, and the full name in reaction popouts.",
    },
    styleDirectMessagesList: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show display name effects on unselected entries without requiring hover. Selected and hovered entries are still styled when disabled.",
    },
    styleDirectMessagesMessages: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show display name effects on message authors without requiring hover. Hovered names are still styled when disabled.",
    },
    styleFriendsList: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show display name effects without requiring hover. Hovered entries are still styled when disabled.",
    },
    styleActiveNow: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show display name effects without requiring hover. Hovered entries are still styled when disabled.",
    },
    discriminators: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Append discriminators to usernames for bots. Discriminators were deprecated for users, but are still used for bots. By default, a bot's username is equivalent to a user's global name, therefore multiple bots can have the same username. Appending discriminators makes them unique again.",
    },
    hideDefaultAtSign: {
        type: OptionType.BOOLEAN,
        default: false,
        description: 'Hide the default "@" symbol before the name in mentions and replies. Only applied if either feature is enabled.',
    },
    truncateAllNamesWithStreamerMode: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Truncate all names, not just usernames, while in Streamer Mode.",
    },
    removeDuplicates: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "If any of the names are equivalent, remove them, leaving only the unique names.",
    },
    ignoreFonts: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "For the non-primary names, use Discord's default fonts regardless of the user's custom nitro font.",
    },
    ignoreEffects: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "For non-primary names, use only the primary role color and omit display name effects.",
    },
    animateEffects: {
        type: OptionType.BOOLEAN,
        default: false,
        description: 'Animate role gradients and display name effects on non-primary names. This is disabled by "Ignore Effects" and reduced motion.',
    },
    alwaysAnimateEffects: {
        type: OptionType.BOOLEAN,
        default: false,
        displayName: "Always Animate Effects",
        description: "Force display name effects to animate when they would already be visible, even without hover.",
    },
    gradientGlow: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Add a glow to animated user gradients the same way server role gradients glow.",
    },
    nameSeparator: {
        type: OptionType.STRING,
        description: "The separator to use between names. The default is a single space.",
        default: " ",
    },
    friendNameOnlyInDirectMessages: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Only display friend names when in DMs, and not in servers.",
    },
    customNameOnlyInDirectMessages: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Only display custom names when in DMs, and not in servers.",
    },
    includedNames: {
        type: OptionType.STRING,
        description: "The order to display usernames, display names, nicknames, friend names, and custom names. Use the following placeholders: {user}, {display}, {nick}, {friend}, {custom}. You can provide multiple name options to use as fallbacks if one is unavailable by separating them with commas as such: {custom, friend, nick}. You can have up to three prefixes and three suffixes per name.",
        default: "{custom, friend, nick} [{display}] (@{user})",
        isValid: isValidTemplate,
    },
    customNameColor: {
        type: OptionType.STRING,
        description: 'The color to use for the custom name you assigned a user if it\'s not the first displayed. Accepts any valid CSS input. Use "Role" to follow the user\'s top role colors, nitro effect colors, or IRCColors color if enabled. Use "Role+-#" to adjust the brightness by that percentage (ex: "Role+15")',
        default: "Role-25",
        isValid: isValidColor,
    },
    friendNameColor: {
        type: OptionType.STRING,
        description: 'The color to use for a friend\'s nickname if it\'s not the first displayed. Accepts any valid CSS input. Use "Role" to follow the user\'s top role colors, nitro effect colors, or IRCColors color if enabled. Use "Role+-#" to adjust the brightness by that percentage (ex: "Role+15")',
        default: "Role-25",
        isValid: isValidColor,
    },
    nicknameColor: {
        type: OptionType.STRING,
        description: 'The color to use for the nickname if it\'s not the first displayed. Accepts any valid CSS input. Use "Role" to follow the user\'s top role colors, nitro effect colors, or IRCColors color if enabled. Use "Role+-#" to adjust the brightness by that percentage (ex: "Role+15")',
        default: "Role-25",
        isValid: isValidColor,
    },
    displayNameColor: {
        type: OptionType.STRING,
        description: 'The color to use for the display name if it\'s not the first displayed. Accepts any valid CSS input. Use "Role" to follow the user\'s top role colors, nitro effect colors, or IRCColors color if enabled. Use "Role+-#" to adjust the brightness by that percentage (ex: "Role+15")',
        default: "Role-25",
        isValid: isValidColor,
    },
    usernameColor: {
        type: OptionType.STRING,
        description: 'The color to use for the username if it\'s not the first displayed. Accepts any valid CSS input. Use "Role" to follow the user\'s top role colors, nitro effect colors, or IRCColors color if enabled. Use "Role+-#" to adjust the brightness by that percentage (ex: "Role+15")',
        default: "Role-25",
        isValid: isValidColor,
    },
    triggerNameRerender: {
        type: OptionType.BOOLEAN,
        description: "Trigger a name rerender by toggling this setting.",
        default: false,
        hidden: true,
    },
});

const TEMPLATE_PATTERN = /(?:\{(?:custom|friend|nick|display|user)(?:,\s*(?:custom|friend|nick|display|user))*\})/iu;

interface RenderedPart {
    prefix: string;
    name: string;
    type: string;
    suffix: string;
}

function splitTemplate(template: string): string[] {
    return template.trim().split(/(?<!,\s*)\s+/).filter(Boolean);
}

function parseTemplateItem(entry: string) {
    const [prefix, suffix] = entry.split(TEMPLATE_PATTERN);
    const body = entry.slice(prefix?.length ?? 0, suffix ? entry.length - suffix.length : entry.length);
    const keys = body.trim().replace(/[{}]/g, "").split(/,\s*/).map(s => s.trim().toLowerCase()).filter(Boolean);
    return {
        prefix: prefix ? prefix.trim() : "",
        suffix: suffix ? suffix.trim() : "",
        keys,
    };
}

function maybeTruncate(name: string | null, rawUsername: string, streamerMode: boolean): string | null {
    if (!name) return null;
    if (streamerMode && (settings.store.truncateAllNamesWithStreamerMode || name.toLowerCase() === rawUsername.toLowerCase())) {
        return name[0] + "...";
    }
    return name;
}

function resolveAuthorNameParts(
    author: Record<string, any>,
    nick: string | null,
    inGuild: boolean,
    isWebhook = false,
): RenderedPart[] | null {
    if (!author || typeof author.username !== "string") return null;
    const streamerMode = Boolean(getLegacyUserSetting("streamer_mode", false));
    const userId = String(author.id ?? "");
    const isBot = Boolean(author.bot);
    const hasBotDisc = isBot && author.discriminator && !isNaN(Number(author.discriminator)) && Number(author.discriminator) !== 0;

    const rawUser = settings.store.discriminators && hasBotDisc ? `${author.username}#${author.discriminator}` : author.username;
    const userVal = streamerMode ? author.username[0] + "..." : rawUser;

    const rawDisplay = settings.store.discriminators && hasBotDisc
        ? author.username
        : (typeof author.global_name === "string" && author.global_name ? author.global_name : null);
    const displayVal = maybeTruncate(rawDisplay, author.username, streamerMode);

    const rawNick = !isWebhook && typeof nick === "string" && nick ? nick : null;
    const nickVal = maybeTruncate(rawNick, author.username, streamerMode);

    const rel = !isWebhook && userId ? RelationshipStore.getRelationship(userId) : undefined;
    const rawFriend = typeof rel?.nickname === "string" && rel.nickname ? rel.nickname : null;
    const friendVal = (inGuild && settings.store.friendNameOnlyInDirectMessages)
        ? null
        : maybeTruncate(rawFriend, author.username, streamerMode);

    const rawCustom = !isWebhook && userId && customNicknames[userId] ? customNicknames[userId] : null;
    const customVal = (inGuild && settings.store.customNameOnlyInDirectMessages)
        ? null
        : maybeTruncate(rawCustom, author.username, streamerMode);

    const values: Record<string, string | null> = {
        custom: customVal,
        friend: friendVal,
        nick: nickVal,
        display: displayVal,
        user: userVal,
    };

    const rawTemplate = settings.store.includedNames || DEFAULT_TEMPLATE;
    const template = isValidTemplate(rawTemplate) ? rawTemplate : DEFAULT_TEMPLATE;
    const items = splitTemplate(template);
    const outputs: (RenderedPart | null)[] = [];

    for (const item of items) {
        const { prefix, suffix, keys } = parseTemplateItem(item);
        let chosenName: string | null = null;
        let chosenType = "";
        for (const k of keys) {
            if (!(k in values)) continue;
            if (values[k]) {
                chosenName = values[k];
                chosenType = k;
                break;
            }
        }
        if (chosenName) {
            outputs.push({ prefix, name: chosenName, type: chosenType, suffix });
        }
    }

    if (!outputs.length) {
        outputs.push({ prefix: "", name: userVal || "Unknown", type: "user", suffix: "" });
    }

    if (settings.store.removeDuplicates) {
        const uniqueCount = new Set(outputs.filter(Boolean).map(p => p!.name.toLowerCase())).size;
        const prioritizeUsername = uniqueCount > 1;
        for (let i = outputs.length - 1; i > 0; i--) {
            const later = outputs[i];
            if (!later) continue;
            for (let j = i - 1; j >= 0; j--) {
                const earlier = outputs[j];
                if (!earlier) continue;
                if (later.name.toLowerCase() === earlier.name.toLowerCase()) {
                    if (later.type === "user" && prioritizeUsername) {
                        outputs[j] = null;
                    } else {
                        outputs[i] = null;
                        break;
                    }
                }
            }
        }
    }

    const remaining = outputs.filter((p): p is RenderedPart => p !== null);
    return remaining.length ? remaining : null;
}

function formatAuthorName(author: Record<string, any>, nick: string | null, inGuild: boolean, isWebhook = false): string | null {
    const remaining = resolveAuthorNameParts(author, nick, inGuild, isWebhook);
    if (!remaining) return null;
    const sep = settings.store.nameSeparator ?? " ";
    const [first, ...rest] = remaining;
    return [first.name, ...rest.map(p => `${p.prefix}${p.name}${p.suffix}`)].join(sep);
}

function formatPrimaryName(author: Record<string, any>, nick: string | null, inGuild: boolean): string | null {
    const remaining = resolveAuthorNameParts(author, nick, inGuild, false);
    return remaining?.[0]?.name ?? null;
}

function rewriteMemberPrimaryName(member: Record<string, any> | undefined, inGuild: boolean): boolean {
    if (!member || typeof member !== "object") return false;
    const user = member.user && typeof member.user === "object"
        ? member.user
        : (member.user_id ? UserStore.getUser(String(member.user_id)) : undefined);
    if (!user) return false;
    const nick = typeof member.nick === "string" ? member.nick : null;
    const primary = formatPrimaryName(user, nick, inGuild);
    if (primary && member.nick !== primary) {
        member.nick = primary;
        return true;
    }
    return false;
}

function rewriteMessageNames(msg: Record<string, any>): boolean {
    if (!msg || typeof msg !== "object") return false;
    const inGuild = Boolean(msg.guild_id || msg.member);
    const isWebhook = Boolean(msg.webhook_id && !msg.interaction);
    let changed = false;

    if (settings.store.messages && msg.author) {
        const nick = typeof msg.member?.nick === "string" ? msg.member.nick : null;
        const formatted = formatAuthorName(msg.author, nick, inGuild, isWebhook);
        if (formatted) {
            if (msg.member && typeof msg.member === "object") {
                if (msg.member.nick !== formatted) {
                    msg.member.nick = formatted;
                    changed = true;
                }
            } else if (msg.author.global_name !== formatted) {
                msg.author.global_name = formatted;
                changed = true;
            }
        }
    }

    if (settings.store.replies && msg.referenced_message?.author) {
        const refMsg = msg.referenced_message;
        const refWebhook = Boolean(refMsg.webhook_id && !refMsg.interaction);
        const refNick = typeof refMsg.member?.nick === "string" ? refMsg.member.nick : null;
        const formatted = formatAuthorName(refMsg.author, refNick, Boolean(refMsg.guild_id ?? msg.guild_id ?? refMsg.member), refWebhook);
        if (formatted) {
            if (refMsg.member && typeof refMsg.member === "object") {
                if (refMsg.member.nick !== formatted) {
                    refMsg.member.nick = formatted;
                    changed = true;
                }
            } else if (refMsg.author.global_name !== formatted) {
                refMsg.author.global_name = formatted;
                changed = true;
            }
        }
    }

    if (settings.store.mentions && Array.isArray(msg.mentions)) {
        for (const m of msg.mentions) {
            if (!m || typeof m !== "object" || typeof m.username !== "string") continue;
            const mNick = typeof m.member?.nick === "string" ? m.member.nick : null;
            const formatted = formatAuthorName(m, mNick, inGuild, false);
            if (!formatted) continue;
            if (m.member && typeof m.member === "object") {
                if (m.member.nick !== formatted) {
                    m.member.nick = formatted;
                    changed = true;
                }
            } else if (m.global_name !== formatted) {
                m.global_name = formatted;
                changed = true;
            }
        }
    }

    return changed;
}

async function saveCustomNickname(userId: string, nickname: string): Promise<void> {
    const trimmed = nickname.trim().slice(0, 32).trim();
    if (trimmed) customNicknames[userId] = trimmed;
    else delete customNicknames[userId];
    await DataStore.set(CUSTOM_NICKNAMES_KEY, customNicknames);
    settings.store.triggerNameRerender = !settings.store.triggerNameRerender;
}

migratePluginSetting("ShowMeYourName", "ignoreEffects", "ignoreGradients");
migratePluginSetting("ShowMeYourName", "animateEffects", "animateGradients");
migratePluginSetting("ShowMeYourName", "alwaysAnimateEffects", "alwaysShowEffects");

definePlugin({
    name: "ShowMeYourName",
    description: "Display any permutation of custom nicknames, friend nicknames, server nicknames, display names, and usernames in chat.",
    authors: [EquicordDevs.Etorix, Devs.Rini, Devs.TheKodeToad, Devs.sadan, Devs.prism, EquicordDevs.penguinwokrs],
    isVencord: true,
    isModified: true,
    tags: ["Appearance", "Customisation"],
    settings,

    contextMenus: {
        "user-context"(children, { userId }) {
            if (!userId || userId === UserStore.getCurrentUser()?.id) return;
            const group = findGroupChildrenByChildId("user-profile", children);
            const item = {
                id: "smyn-custom-nickname",
                label: customNicknames[userId] ? "Change SMYN Nickname" : "Add SMYN Nickname",
                onClick() {
                    const existing = customNicknames[userId];
                    const user = UserStore.getUser(userId);
                    const label = user?.global_name || user?.username || userId;
                    let draft = existing ?? "";
                    const buildBody = (): Equicord.UiNode => ({
                        type: "stack",
                        gap: 8,
                        children: [
                            { type: "text", text: "Set a custom SMYN nickname for this user. Make use of it by specifying {custom} in the SMYN template settings.", color: "muted" },
                            { type: "text", text: "SMYN Nickname", weight: 600 },
                            { type: "input", id: "smyn-nickname", value: draft, placeholder: label, action: "set-nickname" },
                            { type: "row", children: [{ type: "button", id: "smyn-reset", label: "Reset SMYN Nickname", variant: "secondary", size: "small", action: "reset" }] },
                        ],
                    });
                    const modal = openModal({
                        title: existing ? "Change SMYN Nickname" : "Add SMYN Nickname",
                        size: "sm",
                        body: buildBody(),
                        footer: [
                            { id: "smyn-save", label: "Save", variant: "primary", action: "save" },
                            { id: "smyn-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
                        ],
                        onAction(action, value) {
                            if (action === "set-nickname") {
                                draft = (value ?? "").slice(0, 32);
                                modal.update({ body: buildBody() });
                                return;
                            }
                            if (action === "reset") {
                                draft = "";
                                void saveCustomNickname(userId, "");
                                modal.update({ body: buildBody() });
                                return;
                            }
                            if (action === "save") void saveCustomNickname(userId, draft);
                            modal.close();
                        },
                    });
                },
            };
            if (group) group.push(item);
            else children.push([item]);
        },
    },

    async start() {
        running = true;
        const saved = await DataStore.get<Record<string, string>>(CUSTOM_NICKNAMES_KEY);
        if (!running) return;
        customNicknames = saved && typeof saved === "object" ? { ...saved } : {};
    },

    stop() {
        running = false;
        customNicknames = {};
    },

    gateway: {
        RELATIONSHIP_UPDATE() {
            settings.store.triggerNameRerender = !settings.store.triggerNameRerender;
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (rewriteMessageNames(msg)) return msg;
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (rewriteMessageNames(msg)) return msg;
        },
        GUILD_MEMBER_ADD(member: Record<string, any>) {
            if (settings.store.memberList && rewriteMemberPrimaryName(member, true)) return member;
        },
        GUILD_MEMBER_UPDATE(member: Record<string, any>) {
            if (settings.store.memberList && rewriteMemberPrimaryName(member, true)) return member;
        },
        GUILD_MEMBERS_CHUNK(chunk: Record<string, any>) {
            if (!settings.store.memberList || !Array.isArray(chunk?.members)) return;
            let changed = false;
            for (const m of chunk.members) {
                if (rewriteMemberPrimaryName(m, true)) changed = true;
            }
            if (changed) return chunk;
        },
        VOICE_STATE_UPDATE(vs: Record<string, any>) {
            if (settings.store.voiceChannels && rewriteMemberPrimaryName(vs?.member, Boolean(vs?.guild_id))) return vs;
        },
        TYPING_START(ev: Record<string, any>) {
            if (settings.store.typingIndicator && rewriteMemberPrimaryName(ev?.member, Boolean(ev?.guild_id))) return ev;
        },
        MESSAGE_REACTION_ADD(ev: Record<string, any>) {
            if (settings.store.reactions && rewriteMemberPrimaryName(ev?.member, Boolean(ev?.guild_id))) return ev;
        },
    },
});
