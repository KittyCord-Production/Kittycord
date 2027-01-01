/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2025 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { Button } from "@components/Button";
import { ErrorBoundary } from "@components/index";
import { Text } from "@components/Text";
import { INVITE_FILENAME } from "@kittycordplugins/_shared/inviteCard";
import { openInvite } from "@kittycordplugins/_shared/inviteModal";
import definePlugin from "@utils/types";
import type { Message, User } from "@vencord/discord-types";
import { Menu, UserStore } from "@webpack/common";

function InviteAccessoryInner({ message }: { message: Message; }) {
    const own = message.author?.id === UserStore.getCurrentUser()?.id;
    return (
        <div style={{ display: "flex", alignItems: "center", gap: 12, padding: 12, margin: "4px 0", borderRadius: 8, background: "var(--background-secondary)" }}>
            <Text weight="semibold" style={{ flex: 1 }}>
                {own ? "💌 Your Kittycord invite" : "💖 You already have Kittycord — share the love!"}
            </Text>
            {!own && (
                <Button size="small" onClick={() => openInvite(null)}>
                    Invite someone
                </Button>
            )}
        </div>
    );
}

const InviteAccessory = ErrorBoundary.wrap(InviteAccessoryInner, { noop: true });

export default definePlugin({
    name: "InviteFriend",
    description: "Invite friends to Kittycord with a cute, ready-to-send invite card — works even if they don't have Kittycord yet.",
    authors: [{ name: "Kittycord", id: 0n }],
    tags: ["Utility"],
    dependencies: ["MessageAccessoriesAPI", "ContextMenuAPI"],
    enabledByDefault: true,

    toolboxActions: {
        "Invite a friend"() {
            openInvite(null);
        }
    },

    contextMenus: {
        "user-context"(children, { user }: { user?: User; }) {
            if (!user || user.bot || user.id === UserStore.getCurrentUser()?.id) return;
            children.push(
                <Menu.MenuItem
                    id="vc-invitefriend-send"
                    label="Invite to Kittycord…"
                    action={() => openInvite(user)}
                />
            );
        }
    },

    renderMessageAccessory({ message }) {
        const hasInvite = message.attachments?.some(a => a.filename === INVITE_FILENAME);
        if (!hasInvite) return null;
        return <InviteAccessory message={message} />;
    }
});
