import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const enum OverrideFlags {
    None = 0,
    PreferServerNicks = 1 << 0,
    DisableNicks = 1 << 1,
    KeepServerAvatar = 1 << 2,
    DisableServerAvatars = 1 << 3,
    KeepServerBanner = 1 << 4,
    DisableServerBanners = 1 << 5,
    OverrideRoleColor = 1 << 6,
    UseDefaultAvatar = 1 << 7,
}

type UserTag = "" | "BOT" | "OFFICIAL" | "SERVER" | "ORIGINAL_POSTER" | "NONE";

interface CosmeticOverride {
    skuId: string;
    name?: string;
    asset?: string;
    label?: string;
    palette?: string;
}

interface UserOverride {
    username: string;
    usernameColor: string;
    avatarUrl: string;
    bannerUrl: string;
    bannerColor: string;
    pronouns: string;
    decoration: string | CosmeticOverride;
    profileEffect: string | CosmeticOverride;
    nameplate: string | CosmeticOverride;
    profileFrame: string | CosmeticOverride;
    tag: UserTag;
    flags: OverrideFlags;
}

const TABS = [
    { id: "name", label: "Display Name" },
    { id: "avatar", label: "Avatar" },
    { id: "banner", label: "Banner" },
    { id: "profile", label: "Profile" },
] as const;

type Tab = typeof TABS[number]["id"];

const GUILD_OPTIONS = {
    name: [OverrideFlags.DisableNicks, OverrideFlags.PreferServerNicks, "nicknames"],
    avatar: [OverrideFlags.DisableServerAvatars, OverrideFlags.KeepServerAvatar, "avatars"],
    banner: [OverrideFlags.DisableServerBanners, OverrideFlags.KeepServerBanner, "banners"],
} as const;

const TAG_OPTIONS: readonly { label: string; value: UserTag; }[] = [
    { label: "Default", value: "" },
    { label: "App", value: "BOT" },
    { label: "Official", value: "OFFICIAL" },
    { label: "Server", value: "SERVER" },
    { label: "Original Poster", value: "ORIGINAL_POSTER" },
    { label: "Hide tag", value: "NONE" },
];

const emptyOverride: UserOverride = Object.freeze({
    username: "",
    usernameColor: "",
    avatarUrl: "",
    bannerUrl: "",
    bannerColor: "",
    pronouns: "",
    decoration: "",
    profileEffect: "",
    nameplate: "",
    profileFrame: "",
    tag: "",
    flags: OverrideFlags.None,
});

function hasFlag(flags: OverrideFlags | undefined, flag: OverrideFlags): boolean {
    return Boolean((flags ?? 0) & flag);
}

function getEffectiveName(userId: string | undefined, nickname?: string | null): string | undefined {
    if (!userId) return nickname ?? undefined;
    const ov = settings.plain.users?.[userId];
    if (!ov) return nickname ?? undefined;
    if (hasFlag(ov.flags, OverrideFlags.DisableNicks)) {
        return ov.username || undefined;
    }
    if (hasFlag(ov.flags, OverrideFlags.PreferServerNicks) && nickname) {
        return nickname;
    }
    return ov.username || nickname || undefined;
}

function applyToUserObject(user: Record<string, any> | undefined): boolean {
    if (!user || typeof user.id !== "string") return false;
    const ov = settings.plain.users?.[user.id];
    if (!ov) return false;
    let changed = false;
    if (ov.username) {
        user.global_name = ov.username;
        user.username = ov.username;
        changed = true;
    }
    if (ov.pronouns && user.pronouns !== ov.pronouns) {
        user.pronouns = ov.pronouns;
        changed = true;
    }
    if (ov.bannerColor) {
        const parsed = parseInt(ov.bannerColor, 16);
        if (!Number.isNaN(parsed) && user.accent_color !== parsed) {
            user.accent_color = parsed;
            changed = true;
        }
    }
    if (ov.decoration) {
        const deco = typeof ov.decoration === "string"
            ? { asset: ov.decoration, sku_id: "" }
            : { asset: ov.decoration.asset ?? "", sku_id: ov.decoration.skuId };
        user.avatar_decoration_data = deco;
        changed = true;
    }
    if (hasFlag(ov.flags, OverrideFlags.UseDefaultAvatar) && user.avatar !== null) {
        user.avatar = null;
        changed = true;
    }
    if (ov.tag === "NONE") {
        if (user.bot) { user.bot = false; changed = true; }
        if (user.system) { user.system = false; changed = true; }
    } else if (ov.tag === "BOT") {
        if (!user.bot) { user.bot = true; changed = true; }
    } else if (ov.tag === "OFFICIAL") {
        if (!user.bot) { user.bot = true; changed = true; }
        if (!user.system) { user.system = true; changed = true; }
    } else if (ov.tag === "SERVER") {
        if (!user.system) { user.system = true; changed = true; }
    }
    return changed;
}

function applyToMember(userId: string | undefined, member: Record<string, any> | undefined): boolean {
    if (!userId || !member || typeof member !== "object") return false;
    const ov = settings.plain.users?.[userId];
    if (!ov) return false;
    let changed = false;
    const nextNick = getEffectiveName(userId, member.nick);
    if (hasFlag(ov.flags, OverrideFlags.DisableNicks)) {
        const target = ov.username ?? null;
        if (member.nick !== target) {
            member.nick = target;
            changed = true;
        }
    } else if (nextNick && nextNick !== member.nick && (!hasFlag(ov.flags, OverrideFlags.PreferServerNicks) || !member.nick)) {
        member.nick = nextNick;
        changed = true;
    }
    if (hasFlag(ov.flags, OverrideFlags.DisableServerAvatars) && member.avatar) {
        member.avatar = null;
        changed = true;
    }
    if (hasFlag(ov.flags, OverrideFlags.DisableServerBanners) && member.banner) {
        member.banner = null;
        changed = true;
    }
    return changed;
}

function applyToMemberList(members: unknown): boolean {
    if (!Array.isArray(members)) return false;
    let changed = false;
    for (const m of members) {
        if (!m || typeof m !== "object") continue;
        if (applyToUserObject(m.user)) changed = true;
        if (applyToMember(m.user?.id, m)) changed = true;
    }
    return changed;
}

function applyToMessage(data: Record<string, any>): boolean {
    if (!data || typeof data !== "object") return false;
    let changed = applyToUserObject(data.author);
    if (applyToMember(data.author?.id, data.member)) changed = true;
    if (data.referenced_message && typeof data.referenced_message === "object") {
        if (applyToUserObject(data.referenced_message.author)) changed = true;
        if (applyToMember(data.referenced_message.author?.id, data.referenced_message.member)) changed = true;
    }
    if (Array.isArray(data.mentions)) {
        for (const mention of data.mentions) {
            if (applyToUserObject(mention)) changed = true;
            if (applyToMember(mention?.id, mention?.member)) changed = true;
        }
    }
    return changed;
}

const settings = definePluginSettings({}).withPrivateSettings<{
    users?: Record<string, Partial<UserOverride>>;
}>();

function openUserEditModal(userId: string): void {
    const user = UserStore.getUser(userId);
    const original: UserOverride = { ...emptyOverride, ...settings.plain.users?.[userId] };
    let override: UserOverride = { ...original };
    let tab: Tab = "name";
    let error: { tab?: Tab; message: string; } | undefined;

    const toggleFlag = (flag: OverrideFlags, value: string) => {
        const enabled = value === "true" || (value !== "false" && !hasFlag(override.flags, flag));
        override.flags = enabled ? override.flags | flag : override.flags & ~flag;
    };

    const buildBody = (): Equicord.UiNode => {
        const children: Equicord.UiNode[] = [{ type: "tabs", items: TABS, active: tab, action: "tab" }];
        if (error && (!error.tab || error.tab === tab)) children.push({ type: "notice", color: "danger", text: error.message });
        if (tab === "name") {
            children.push(
                { type: "heading", title: "Display Name" },
                { type: "input", id: "username", value: override.username, placeholder: user?.global_name || user?.username || "", action: "username" },
                { type: "heading", title: "Username Colour" },
                { type: "color", id: "usernameColor", value: override.usernameColor ? `#${override.usernameColor}` : "", placeholder: "Default", action: "usernameColor" },
                { type: "switch", id: "overrideRoleColor", label: "Override server role colours", description: "Use the custom username colour even when the user has a coloured role.", value: hasFlag(override.flags, OverrideFlags.OverrideRoleColor), disabled: !override.usernameColor, action: "overrideRoleColor" },
            );
        } else if (tab === "avatar" || tab === "banner") {
            const useDefault = tab === "avatar" && hasFlag(override.flags, OverrideFlags.UseDefaultAvatar);
            const urlKey = tab === "avatar" ? "avatarUrl" : "bannerUrl";
            children.push({ type: "heading", title: tab === "avatar" ? "Avatar Image" : "Banner Image" });
            if (useDefault) {
                children.push({ type: "text", text: "Using Discord's default avatar.", color: "muted" });
            } else {
                children.push(
                    { type: "input", id: urlKey, value: override[urlKey], placeholder: `Optional ${tab} URL`, action: urlKey },
                    { type: "button", id: "resetImage", label: "Reset Image", variant: "secondary", disabled: !override[urlKey], action: "resetImage" },
                );
            }
            if (tab === "avatar") {
                children.push({ type: "switch", id: "useDefaultAvatar", label: "Use Discord’s default avatar", description: "Show the default Discord avatar for this user in every server and DM.", value: useDefault, action: "useDefaultAvatar" });
            } else {
                children.push(
                    { type: "heading", title: "Banner Colour" },
                    { type: "color", id: "bannerColor", value: override.bannerColor ? `#${override.bannerColor}` : "", placeholder: "Default", action: "bannerColor" },
                );
            }
        } else {
            children.push(
                { type: "heading", title: "Pronouns" },
                { type: "input", id: "pronouns", value: override.pronouns, placeholder: "Enter pronouns", action: "pronouns" },
                { type: "divider" },
                { type: "heading", title: "Message Tag" },
                { type: "select", id: "tag", value: override.tag, options: TAG_OPTIONS, action: "tag" },
            );
        }
        if (tab !== "profile") {
            const [hideFlag, preferFlag, noun] = GUILD_OPTIONS[tab];
            const disabled = tab === "avatar" && hasFlag(override.flags, OverrideFlags.UseDefaultAvatar);
            children.push(
                { type: "divider" },
                { type: "switch", id: "hideServer", label: `Hide server ${noun}`, value: hasFlag(override.flags, hideFlag), disabled, action: "hideServer" },
                { type: "switch", id: "preferServer", label: `Prefer server ${noun} over the override`, value: hasFlag(override.flags, preferFlag), disabled: disabled || hasFlag(override.flags, hideFlag), action: "preferServer" },
            );
        }
        return { type: "stack", gap: 12, children };
    };

    const modal = openModal({
        title: `Edit User ${user?.username ?? userId}`,
        size: "lg",
        body: buildBody(),
        footer: [
            { id: "reset", label: "Reset All", variant: "critical-primary", action: "reset" },
            { id: "save", label: "Save", variant: "primary", action: "save" },
        ],
        onAction(action, value) {
            const text = value ?? "";
            if (action === "tab") {
                tab = text as Tab;
            } else if (action === "save") {
                const next = { ...override };
                for (const key of ["username", "pronouns", "avatarUrl", "bannerUrl"] as const) next[key] = next[key].trim();
                const badKind = (["avatar", "banner"] as const).find(kind => {
                    const key = kind === "avatar" ? "avatarUrl" : "bannerUrl";
                    return next[key] && next[key] !== original[key] && !/^https?:\/\//i.test(next[key]);
                });
                if (badKind) {
                    error = { tab: badKind, message: "Image URLs must start with http:// or https://." };
                    tab = badKind;
                } else {
                    const users = settings.store.users ??= {};
                    if (Object.values(next).some(Boolean)) users[userId] = next;
                    else delete users[userId];
                    modal.close();
                    showToast?.("User edits saved.", "success");
                    return;
                }
            } else if (action === "reset") {
                override = { ...emptyOverride };
                error = undefined;
            } else if (action === "username" || action === "pronouns" || action === "avatarUrl" || action === "bannerUrl") {
                override[action] = text;
            } else if (action === "usernameColor" || action === "bannerColor") {
                const hex = text.trim().replace(/^#/, "").toLowerCase();
                if (!hex || /^[0-9a-f]{6}$/.test(hex)) override[action] = hex;
            } else if (action === "tag") {
                override.tag = text as UserTag;
            } else if (action === "resetImage") {
                override[tab === "avatar" ? "avatarUrl" : "bannerUrl"] = "";
                error = undefined;
            } else if (action === "overrideRoleColor") {
                toggleFlag(OverrideFlags.OverrideRoleColor, text);
            } else if (action === "useDefaultAvatar") {
                toggleFlag(OverrideFlags.UseDefaultAvatar, text);
                error = undefined;
            } else if ((action === "hideServer" || action === "preferServer") && tab !== "profile") {
                toggleFlag(GUILD_OPTIONS[tab][action === "hideServer" ? 0 : 1], text);
            }
            modal.update({ body: buildBody() });
        },
    });
}

const addEditUser: NavContextMenuPatchCallback = (children, { userId }) => {
    if (!userId) return;
    children.push({
        id: "vc-edit-user",
        label: "Edit User",
        onClick: () => openUserEditModal(userId),
    });
};

definePlugin({
    name: "EditUsers",
    description: "Customize how users appear in your Discord client.",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    contextMenus: {
        "user-context": addEditUser,
        "user-profile-overflow-menu": addEditUser,
    },

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            let changed = applyToUserObject(data.user);
            if (Array.isArray(data.users)) {
                for (const u of data.users) {
                    if (applyToUserObject(u)) changed = true;
                }
            }
            if (Array.isArray(data.guilds)) {
                for (const g of data.guilds) {
                    if (applyToMemberList(g?.members)) changed = true;
                }
            }
            if (Array.isArray(data.private_channels)) {
                for (const ch of data.private_channels) {
                    if (Array.isArray(ch?.recipients)) {
                        for (const u of ch.recipients) {
                            if (applyToUserObject(u)) changed = true;
                        }
                    }
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(data: Record<string, any>) {
            if (applyToMemberList(data?.members)) return data;
        },
        GUILD_MEMBERS_CHUNK(data: Record<string, any>) {
            if (applyToMemberList(data?.members)) return data;
        },
        MESSAGE_CREATE(data: Record<string, any>) {
            if (applyToMessage(data)) return data;
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (applyToMessage(data)) return data;
        },
        GUILD_MEMBER_UPDATE(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            let changed = applyToUserObject(data.user);
            if (applyToMember(data.user?.id, data)) changed = true;
            if (changed) return data;
        },
        GUILD_MEMBER_ADD(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            let changed = applyToUserObject(data.user);
            if (applyToMember(data.user?.id, data)) changed = true;
            if (changed) return data;
        },
        TYPING_START(data: Record<string, any>) {
            if (!data?.member) return;
            let changed = applyToUserObject(data.member.user);
            if (applyToMember(data.user_id ?? data.member.user?.id, data.member)) changed = true;
            if (changed) return data;
        },
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            if (!data?.member) return;
            let changed = applyToUserObject(data.member.user);
            if (applyToMember(data.user_id ?? data.member.user?.id, data.member)) changed = true;
            if (changed) return data;
        },
        MESSAGE_REACTION_ADD(data: Record<string, any>) {
            if (!data?.member) return;
            let changed = applyToUserObject(data.member.user);
            if (applyToMember(data.user_id ?? data.member.user?.id, data.member)) changed = true;
            if (changed) return data;
        },
        USER_UPDATE(data: Record<string, any>) {
            if (applyToUserObject(data)) return data;
        },
    },
});
