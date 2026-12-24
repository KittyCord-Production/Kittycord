import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, SelectedChannelStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, PermissionsBits } from "@utils/constants";
import { confirmAction, openModal } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const STICKER_EXT_MAP: Record<number, string> = {
    1: "png",
    2: "png",
    3: "json",
    4: "gif",
};

interface FoundExpression {
    kind: "emojis" | "stickers";
    id: string;
    name: string;
    url: string;
    guildId: string;
    formatType: number;
}

const expressions = new WeakMap<Equicord.ContextMenuContext, FoundExpression | null>();

function openExpressionModal(url: string, name: string, target?: FoundExpression) {
    const sticker = target?.kind === "stickers";
    const guilds = target ? [] : GuildStore.getGuilds().filter(guild =>
        PermissionStore.can(PermissionsBits.CREATE_GUILD_EXPRESSIONS, guild)
    );
    const current = ChannelStore.getChannel(SelectedChannelStore.getChannelId() ?? "")?.guild_id;
    let guildId = target?.guildId ?? guilds.find(guild => guild.id === current)?.id ?? guilds[0]?.id;
    let saving = false;
    const children: Equicord.UiNode[] = [{ type: "image", src: url, size: 96 }];
    if (!target) {
        children.push({
            type: "select", id: "guild", action: "guild", value: guildId ?? "",
            options: guilds.map(guild => ({ label: guild.name, value: guild.id })),
        });
    }
    children.push({ type: "input", id: "name", action: "name", value: name, placeholder: "Name" });
    const modal = openModal({
        title: sticker ? "Edit Sticker" : target ? "Edit Emoji" : "Upload as Emoji",
        body: { type: "stack", gap: 8, children },
        footer: [{ label: target ? "Save" : "Upload", action: "save", variant: "primary" }],
        async onAction(action, value) {
            if (saving) return;
            if (action === "name") name = (value ?? "").trim();
            if (action === "guild") guildId = value;
            if (action !== "save") return;
            const guild = guildId && GuildStore.getGuild(guildId);
            if (!guild || !PermissionStore.can(target ? PermissionsBits.MANAGE_GUILD_EXPRESSIONS : PermissionsBits.CREATE_GUILD_EXPRESSIONS, guild)) {
                showToast?.("Select a server where you can manage this expression.", "danger");
                return;
            }
            if (sticker ? name.length < 2 || name.length > 30 : !/^[a-zA-Z0-9_]{2,32}$/.test(name)) {
                showToast?.(sticker ? "Invalid sticker name." : "Invalid emoji name.", "danger");
                return;
            }
            saving = true;
            try {
                if (target) {
                    await RestAPI.patch({ url: `/guilds/${target.guildId}/${target.kind}/${target.id}`, body: { name } });
                } else {
                    const response = await fetch(url);
                    const type = response.headers.get("content-type")?.split(";")[0];
                    if (!response.ok || !type || !/^image\/(png|jpeg|gif|webp)$/.test(type)) throw new Error("Invalid image.");
                    const bytes = await response.bytes();
                    let binary = "";
                    for (let i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
                    await RestAPI.post({ url: `/guilds/${guildId}/emojis`, body: { name, image: `data:${type};base64,${btoa(binary)}` } });
                }
                modal.close();
            } catch (error) {
                showToast?.(String(error), "critical");
            } finally {
                saving = false;
            }
        },
    });
}

function expressionAction(run: (target: FoundExpression) => void, mode: "edit" | "delete" | "clone" | "sticker") {
    return (context: Equicord.ContextMenuContext) => {
        const { emojiId, stickerId } = context;
        const id = stickerId ?? emojiId;
        if (!id || (mode === "sticker" && !stickerId)) return null;
        if (!expressions.has(context)) {
            expressions.set(context, null);
            const kind = stickerId ? "stickers" : "emojis";
            for (const guild of GuildStore.getGuilds()) {
                if (!Array.isArray(guild[kind])) continue;
                const item = guild[kind].find((entry: any) => String(entry?.id) === id);
                if (!item) continue;
                const formatType = Number(item.format_type ?? 1);
                const url = stickerId
                    ? `https://media.discordapp.net/stickers/${id}.${STICKER_EXT_MAP[formatType] ?? "png"}?size=512&lossless=true&animated=true`
                    : `https://cdn.discordapp.com/emojis/${id}.webp?size=128&lossless=true&animated=true`;
                expressions.set(context, { kind, id, name: item.name || id, url, guildId: guild.id, formatType });
                break;
            }
        }
        const target = expressions.get(context);
        if (!target || (mode === "sticker" && target.formatType === 3)) return null;
        if (mode === "clone" && stickerId) return null;
        if (mode === "edit" || mode === "delete") {
            if (!PermissionStore.can(PermissionsBits.MANAGE_GUILD_EXPRESSIONS, GuildStore.getGuild(target.guildId))) return null;
            return { label: (mode === "edit" ? "Edit " : "Delete ") + (stickerId ? "Sticker" : "Emoji"), onClick: () => run(target) };
        }
        return { onClick: () => run(target) };
    };
}

const cleanups: (() => void)[] = [];

function clearMenus(): void {
    while (cleanups.length) cleanups.pop()?.();
}

function registerMenus(): void {
    clearMenus();

    cleanups.push(
        addContextMenuItem("expression-picker", {
            icon: "icons/ReactionPlus.svg",
            id: "vc-em-clone",
            label: "Clone Emoji",
            render: expressionAction(target => openExpressionModal(target.url, target.name), "clone"),
        }),
    );

    if (settings.store.stickerCopyAndOpen) {
        cleanups.push(
            addContextMenuItem("expression-picker", {
                icon: "icons/Link.svg",
                id: "vc-copy-sticker-link",
                label: "Copy Sticker Link",
                render: expressionAction(target => {
                    if (copyToClipboard?.(target.url)) showToast?.("Link copied!", "success");
                }, "sticker"),
            }),
            addContextMenuItem("expression-picker", {
                icon: "icons/LinkExternalSmall.svg",
                id: "vc-open-sticker-link",
                label: "Open Sticker Link",
                render: expressionAction(target => {
                    openExternal?.(target.url);
                }, "sticker"),
            }),
        );
    }

    if (settings.store.editAndDelete) {
        cleanups.push(
            addContextMenuItem("expression-picker", {
                icon: "icons/Pencil.svg",
                id: "vc-em-edit",
                label: "Edit Expression",
                render: expressionAction(target => openExpressionModal(target.url, target.name, target), "edit"),
            }),
            addContextMenuItem("expression-picker", {
                icon: "icons/Trash.svg",
                id: "vc-em-delete",
                label: "Delete Expression",
                danger: true,
                render: expressionAction(target => {
                    if (!PermissionStore.can(PermissionsBits.MANAGE_GUILD_EXPRESSIONS, GuildStore.getGuild(target.guildId))) return;
                    const kindLabel = target.kind === "emojis" ? "Emoji" : "Sticker";
                    confirmAction({
                        title: `Delete ${target.name}`,
                        body: `Are you sure you want to delete this ${kindLabel.toLowerCase()}?`,
                        confirmText: "Delete",
                        onConfirm() {
                            void RestAPI.del(`/guilds/${target.guildId}/${target.kind}/${target.id}`)
                                .then(() => showToast?.(`${kindLabel} deleted successfully.`, "success"))
                                .catch(() => showToast?.(`Failed to delete ${kindLabel}`, "critical"));
                        },
                    });
                }, "delete"),
            }),
        );
    }

    cleanups.push(
        addContextMenuItem("message", {
            icon: "icons/ImagePlus.svg",
            id: "vc-em-upload-as-emoji",
            label: "Upload as Emoji",
            render(context) {
                if (!context.attachmentId || !context.messageId || !context.channelId) return null;
                return {
                    async onClick() {
                        const rawMsg = await getContextMessage(context);
                        const msg = rawMsg?.message_snapshots?.[0]?.message ?? rawMsg;
                        const attachments: any[] = Array.isArray(msg?.attachments) ? msg.attachments : [];
                        const img = attachments.find(a =>
                            String(a?.id) === context.attachmentId && typeof a?.url === "string" &&
                            (String(a?.content_type ?? "").startsWith("image/") || /\.(?:png|jpe?g|gif|webp)(?:\?|$)/i.test(a.url)),
                        );
                        if (!img?.url) {
                            showToast?.("ExpressionManager: no image attachment found on this message.", "warning");
                            return;
                        }
                        const name = String(img.filename ?? "").replace(/\.[^.]+$/, "").replace(/[^a-zA-Z0-9_]/g, "_").slice(0, 32);
                        openExpressionModal(img.url, name);
                    },
                };
            },
        }),
    );
}

const settings = definePluginSettings({
    editAndDelete: {
        type: OptionType.BOOLEAN,
        description: 'Add "Edit" and "Delete" options to the expression picker context menu',
        default: true,
        onChange: () => registerMenus(),
    },
    stickerCopyAndOpen: {
        type: OptionType.BOOLEAN,
        description: 'Add "Copy Sticker Link" and "Open Sticker Link" options to the sticker context menu',
        default: true,
        onChange: () => registerMenus(),
    },
    recents: {
        type: OptionType.BOOLEAN,
        description: 'Add "Remove from Recents" option to the context menu of frequently used expressions',
        default: true,
        disabled: true,
    },
});

definePlugin({
    name: "ExpressionManager",
    description: "Clone Emotes & Stickers. Adds context menu options to quickly clone, edit, or delete them. Also adds Copy & Save options for stickers",
    tags: ["Emotes", "Servers"],
    authors: [Devs.Ven, Devs.Nuckyz, Devs.scattagain, Devs.sadan],
    isVencord: true,
    settings,

    start() {
        registerMenus();
    },

    stop() {
        clearMenus();
    },
});
