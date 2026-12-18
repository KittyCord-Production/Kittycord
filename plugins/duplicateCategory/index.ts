import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, PermissionStore } from "@api/Stores";
import { EquicordDevs, PermissionsBits } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const cleanups: (() => void)[] = [];
let saving = false;

type SerializedOverwrite = {
    id: string;
    type: number;
    allow: string;
    deny: string;
};

function serializePermissionOverwrites(category: Record<string, any>): SerializedOverwrite[] {
    const raw = category.permission_overwrites ?? category.permissionOverwrites;
    const list: any[] = Array.isArray(raw)
        ? raw
        : raw && typeof raw === "object"
            ? Object.values(raw)
            : [];
    return list
        .filter(ow => ow && typeof ow.id === "string")
        .map(ow => ({
            id: ow.id,
            type: Number(ow.type ?? 0),
            allow: String(ow.allow ?? "0"),
            deny: String(ow.deny ?? "0"),
        }));
}

async function duplicateCategory(categoryId: string, copyPermissions: boolean, rawName: string): Promise<void> {
    const name = rawName.trim();
    if (!name) throw new Error("Category name cannot be empty.");
    if (name.length > 100) throw new Error("A category name can contain up to 100 characters.");

    const source = getCategory(categoryId);
    if (!source) throw new Error("The original category no longer exists.");

    await RestAPI.post({
        url: `/guilds/${source.guild_id}/channels`,
        body: {
            name,
            type: 4,
            permission_overwrites: copyPermissions ? serializePermissionOverwrites(source) : [],
        },
    });
}

function getCategory(id?: string): Record<string, any> | undefined {
    const channel = id && ChannelStore.getChannel(id);
    return channel && Number(channel.type) === 4 && channel.guild_id ? channel : undefined;
}

function handleContextMenuClick(event: Equicord.UiClickEvent): void {
    const category = getCategory(event.channelId);
    if (!category || !PermissionStore.can(PermissionsBits.MANAGE_CHANNELS, category)) return;
    let name = String(category.name ?? "");
    let copyPermissions = true;
    let error: string | null = null;

    const buildBody = (): Equicord.UiNode => ({
        type: "stack",
        gap: 12,
        children: [
            ...(error ? [{ type: "notice", color: "danger", text: error } as const] : []),
            { type: "text", text: "Category Name", weight: 600 },
            { type: "input", id: "name", value: name, placeholder: "New Category", action: "name" },
            { type: "switch", id: "copy", label: "Copy Permissions", description: "Copy the original category's permissions to the new category. Turn this off to use the server's default permissions.", value: copyPermissions, disabled: saving, action: "copy" },
        ],
    });
    const buildFooter = (): Equicord.CustomModalFooterButton[] => [
        { id: "cancel", label: "Cancel", variant: "secondary", disabled: saving, action: "cancel" },
        { id: "create", label: "Create Category", variant: "primary", disabled: saving || !name.trim(), action: "create" },
    ];

    const modal = openModal({
        title: "Create Category",
        size: "md",
        body: buildBody(),
        footer: buildFooter(),
        onAction(action, value) {
            if (action === "name") name = value ?? "";
            else if (action === "copy") copyPermissions = !copyPermissions;
            else if (action === "cancel") {
                if (!saving) modal.close();
                return;
            } else if (action === "create") {
                if (saving || !name.trim()) return;
                saving = true;
                error = null;
                void duplicateCategory(category.id, copyPermissions, name)
                    .then(() => {
                        saving = false;
                        modal.close();
                        showToast?.("Category created.", "success");
                    })
                    .catch(err => {
                        saving = false;
                        error = err instanceof Error && err.message
                            ? err.message
                            : "Could not create the category. Check your permissions and try again.";
                        modal.update({ body: buildBody(), footer: buildFooter() });
                    });
            }
            modal.update({ body: buildBody(), footer: buildFooter() });
        },
    });
}

definePlugin({
    name: "DuplicateCategory",
    description: "Adds an option to duplicate a category with the same permissions.",
    tags: ["Utility"],
    authors: [EquicordDevs.lethied],

    start() {
        const menuItem = {
            icon: "icons/Copy.svg",
            id: "vc-duplicate-category",
            label: "Duplicate Category",
            after: ["Edit Channel", "Edit Category"],
            render: ({ channelId }: Equicord.ContextMenuContext) => {
                const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
                return channel?.type === 4 && PermissionStore.can(PermissionsBits.MANAGE_CHANNELS, channel) ? {} : null;
            },
            onClick: handleContextMenuClick,
        };
        cleanups.push(
            addContextMenuItem("channel-context", menuItem),
            addContextMenuItem("channel-category-context", menuItem),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
        saving = false;
    },
});
