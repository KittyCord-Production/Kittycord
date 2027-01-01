/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { get, set } from "@api/DataStore";
import { isPluginEnabled, plugins } from "@api/PluginManager";
import { Button } from "@components/Button";
import { Flex } from "@components/Flex";
import { FormSwitch } from "@components/FormSwitch";
import { Heading } from "@components/Heading";
import { Margins } from "@components/margins";
import { Paragraph } from "@components/Paragraph";
import { getKittyAuth } from "@kittycordplugins/_shared/kittyAuth";
import { settings as commandSettings } from "@kittycordplugins/commandStudio/settings";
import { getThemes, loadThemes } from "@kittycordplugins/kittycordStudio/store";
import { settings as soundSettings } from "@kittycordplugins/soundStudio/store";
import { copyWithToast } from "@utils/discord";
import type { Guild, RenderModalProps } from "@vencord/discord-types";
import { Modal, openModal, showToast, TextInput, useMemo, UserStore,useState } from "@webpack/common";

import { importablePlugin, KIT_TOKENS_KEY, kitLink, ServerKit } from "./kit";
import { Native } from "./native-bridge";

function candidatePlugins() {
    return Object.values(plugins)
        .filter(p => importablePlugin(p.name) && isPluginEnabled(p.name))
        .map(p => p.name)
        .sort();
}

function KitDialog({ modalProps, guild }: { modalProps: RenderModalProps; guild: Guild; }) {
    const [name, setName] = useState(`${guild.name} starter kit`);
    const [themeFile, setThemeFile] = useState<string | null>(null);
    const [includeCommands, setIncludeCommands] = useState(true);
    const [includeSounds, setIncludeSounds] = useState(true);
    const [chosenPlugins, setChosenPlugins] = useState<string[]>([]);
    const [link, setLink] = useState<string | null>(null);
    const [kitId, setKitId] = useState<string | null>(null);
    const [busy, setBusy] = useState(false);

    const themes = useMemo(() => Object.entries(getThemes()), []);
    const available = useMemo(candidatePlugins, []);

    const commands = Object.values(commandSettings.store.commands);
    const sounds = soundSettings.store.rules.filter(r => r.targetId === guild.id || r.scope === "channel");

    function build(): ServerKit | null {
        const kit: ServerKit = { v: 1, name: name.trim(), guildName: guild.name };

        if (themeFile) {
            const params = themes.find(([file]) => file === themeFile)?.[1];
            if (params) kit.theme = params;
        }
        if (includeCommands && commands.length) kit.commands = commands;
        if (includeSounds && sounds.length)
            kit.sounds = sounds
                .filter(r => r.sound.kind === "curated")
                .map(r => ({
                    scope: r.scope === "friend" ? "user" as const : r.scope as "channel" | "guild",
                    targetId: r.targetId,
                    sound: r.sound.kind === "curated" ? r.sound.id : "",
                    volume: r.volume
                }));
        if (chosenPlugins.length) kit.plugins = chosenPlugins;

        if (!kit.theme && !kit.commands && !kit.sounds?.length && !kit.plugins) return null;
        return kit;
    }

    async function publish() {
        const kit = build();
        if (!kit) return showToast({ text: "Pick at least one thing to put in the kit.", variant: "critical" });
        if (!Native) return showToast({ text: "Kits are only available in the desktop app.", variant: "critical" });

        const auth = await getKittyAuth();
        if (!auth) return;
        setBusy(true);
        const result = await Native.publishKit(UserStore.getCurrentUser()?.id ?? "", kit, auth);
        setBusy(false);

        if (!result.ok) return showToast({ text: result.error, variant: "critical" });

        const tokens = await get<Record<string, string>>(KIT_TOKENS_KEY) ?? {};
        tokens[result.id] = result.ownerToken;
        await set(KIT_TOKENS_KEY, tokens);

        setKitId(result.id);
        setLink(kitLink(result.id));
    }

    async function unpublish() {
        if (!Native || !kitId) return;

        const tokens = await get<Record<string, string>>(KIT_TOKENS_KEY) ?? {};
        const token = tokens[kitId];
        if (!token) return showToast({ text: "This kit was published from another device, so it can only be taken down there.", variant: "critical" });

        setBusy(true);
        const removed = await Native.deleteKit(kitId, token);
        setBusy(false);

        if (!removed) return showToast({ text: "Could not take that kit down. Try again in a moment.", variant: "critical" });

        delete tokens[kitId];
        await set(KIT_TOKENS_KEY, tokens);
        showToast({ text: "Kit taken down. The link no longer works.", variant: "success" });
        modalProps.onClose();
    }

    return (
        <Modal
            {...modalProps}
            size="lg"
            title="Create a server kit"
            subtitle={`Everyone in ${guild.name} who uses Kittycord can apply this in one click.`}
            actions={link ? [
                {
                    text: "Copy the link",
                    variant: "primary",
                    onClick: () => copyWithToast(link, "Link copied. Paste it into your server description.")
                },
                { text: busy ? "Taking down…" : "Take it down", variant: "critical-secondary", disabled: busy, onClick: unpublish },
                { text: "Done", variant: "secondary", onClick: modalProps.onClose }
            ] : [
                { text: "Cancel", variant: "secondary", onClick: modalProps.onClose },
                { text: busy ? "Publishing…" : "Publish", variant: "primary", disabled: busy, onClick: publish }
            ]}
        >
            {link ? (
                <Flex flexDirection="column" gap={12}>
                    <Paragraph>
                        Your kit is live. Paste this link into your server description, and members running Kittycord
                        get the offer when they open the server. Everyone else lands on a page that shows what is in it.
                    </Paragraph>
                    <TextInput value={link} onChange={() => { }} />
                </Flex>
            ) : (
                <Flex flexDirection="column" gap={12}>
                    <section>
                        <Heading className={Margins.bottom8}>Name</Heading>
                        <TextInput value={name} onChange={setName} maxLength={60} />
                    </section>

                    <section>
                        <Heading className={Margins.bottom8}>Theme</Heading>
                        {themes.length === 0 ? (
                            <Paragraph size="sm" style={{ color: "var(--text-muted)" }}>
                                Build one in Theme Studio first and it shows up here.
                            </Paragraph>
                        ) : (
                            <Flex gap={4} style={{ flexWrap: "wrap" }}>
                                <Button
                                    variant={themeFile === null ? "primary" : "secondary"}
                                    size="small"
                                    onClick={() => setThemeFile(null)}
                                >
                                    No theme
                                </Button>
                                {themes.map(([file, params]) => (
                                    <Button
                                        key={file}
                                        variant={themeFile === file ? "primary" : "secondary"}
                                        size="small"
                                        onClick={() => setThemeFile(file)}
                                    >
                                        {params.name}
                                    </Button>
                                ))}
                            </Flex>
                        )}
                    </section>

                    <FormSwitch
                        title={`Your ${commands.length} chat command${commands.length === 1 ? "" : "s"}`}
                        description="Personal things like where a command may run and any files it sends stay with you."
                        value={includeCommands && commands.length > 0}
                        disabled={commands.length === 0}
                        onChange={setIncludeCommands}
                        hideBorder
                    />

                    <FormSwitch
                        title={`${sounds.length} notification sound rule${sounds.length === 1 ? "" : "s"}`}
                        description="Only the built-in sounds travel, never files you uploaded yourself."
                        value={includeSounds && sounds.length > 0}
                        disabled={sounds.length === 0}
                        onChange={setIncludeSounds}
                        hideBorder
                    />

                    <section>
                        <Heading className={Margins.bottom8}>Recommended plugins</Heading>
                        <Paragraph size="sm" style={{ color: "var(--text-muted)" }}>
                            Members choose whether to turn these on.
                        </Paragraph>
                        <Flex gap={4} style={{ flexWrap: "wrap", marginTop: 6 }}>
                            {available.map(pluginName => (
                                <Button
                                    key={pluginName}
                                    variant={chosenPlugins.includes(pluginName) ? "primary" : "secondary"}
                                    size="small"
                                    onClick={() => setChosenPlugins(list =>
                                        list.includes(pluginName) ? list.filter(p => p !== pluginName) : [...list, pluginName])}
                                >
                                    {pluginName}
                                </Button>
                            ))}
                        </Flex>
                    </section>
                </Flex>
            )}
        </Modal>
    );
}

export function openKitStudio(guild: Guild) {
    loadThemes().then(() => openModal(modalProps => <KitDialog modalProps={modalProps} guild={guild} />));
}
