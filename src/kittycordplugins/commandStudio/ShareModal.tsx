/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { Button, TextButton } from "@components/Button";
import { Flex } from "@components/Flex";
import { Text } from "@components/Text";
import { ensureDmChannel } from "@kittycordplugins/_shared/dm";
import { FriendPicker } from "@kittycordplugins/_shared/FriendPicker";
import { ModalCloseButton, ModalContent, ModalHeader, ModalRoot } from "@kittycordplugins/_shared/modal";
import { sendMessage } from "@utils/discord";
import { Logger } from "@utils/Logger";
import { ModalSize, openModal } from "@utils/modal";
import type { RenderModalProps, User } from "@vencord/discord-types";
import { React, showToast } from "@webpack/common";

import { packsAvailable, quickShare } from "./PackGallery";
import { CustomCommand, exportCommands } from "./settings";

const logger = new Logger("CommandStudio");
const NAME_RE = /^[\w\-'!&. ]{1,40}$/;

function packName(commands: CustomCommand[]): string {
    if (commands.length === 1 && NAME_RE.test(commands[0].trigger)) return commands[0].trigger;
    return "Shared commands";
}

function ShareDialog({ rootProps, commands, label }: { rootProps: RenderModalProps; commands: CustomCommand[]; label: string; }) {
    const [payload, setPayload] = React.useState<string | null>(packsAvailable() ? null : exportCommands(commands));
    const [target, setTarget] = React.useState<User | null>(null);
    const [busy, setBusy] = React.useState(false);

    React.useEffect(() => {
        if (!packsAvailable()) return;

        let cancelled = false;
        quickShare(packName(commands), commands)
            .then(link => { if (!cancelled) setPayload(link); })
            .catch(e => {
                logger.warn("quick share link failed, falling back to a code", e);
                if (!cancelled) setPayload(exportCommands(commands));
            });

        return () => { cancelled = true; };
    }, []);

    async function send() {
        if (!target || !payload) return;
        setBusy(true);
        try {
            const channelId = await ensureDmChannel(target.id);
            if (!channelId) throw new Error("Could not open a DM with them.");

            await sendMessage(channelId, { content: `Here's a command for you 🐱\n${payload}` });
            showToast({ text: `Sent to ${target.globalName || target.username}.`, variant: "success" });
            rootProps.onClose();
        } catch (e) {
            showToast({ text: String((e as Error)?.message ?? "Could not send that."), variant: "critical" });
        } finally {
            setBusy(false);
        }
    }

    return (
        <ModalRoot {...rootProps} size={ModalSize.SMALL}>
            <ModalHeader>
                <Text size="lg" weight="semibold" style={{ flexGrow: 1 }}>Share {label}</Text>
                <ModalCloseButton onClick={rootProps.onClose} />
            </ModalHeader>
            <ModalContent>
                <Text size="sm" style={{ opacity: 0.85, margin: "12px 0" }}>
                    They get a one-tap prompt to add it. Only the commands you picked are shared.
                </Text>

                <Text size="sm" weight="semibold" style={{ marginBottom: 4 }}>Send to a friend</Text>
                <FriendPicker value={target} onChange={setTarget} />

                <Text
                    size="sm"
                    style={{ margin: "12px 0", opacity: 0.7, userSelect: "text", overflowWrap: "anywhere" }}
                >
                    {payload ?? "Preparing a link…"}
                </Text>

                <Flex style={{ gap: 8, justifyContent: "flex-end", margin: "16px 0" }}>
                    <TextButton onClick={rootProps.onClose}>Cancel</TextButton>
                    <Button disabled={!target || !payload || busy} onClick={send}>Send</Button>
                </Flex>
            </ModalContent>
        </ModalRoot>
    );
}

export function openShareModal(commands: CustomCommand[], label: string) {
    if (!commands.length) {
        showToast({ text: "Create a command first — then you can share it.", variant: "critical" });
        return;
    }
    openModal(props => <ShareDialog rootProps={props} commands={commands} label={label} />);
}
