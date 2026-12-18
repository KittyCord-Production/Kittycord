import { playAudio } from "@api/AudioPlayer";
import { addContextMenuItem } from "@api/ContextMenu";
import { sendGatewayPayload } from "@api/Gateway";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { GuildStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const GUILD_KEY = "soundGuildId";
const SOUND_KEY = "soundId";

let running = false;
let selfId: string | null = null;
let currentVoiceChannel: string | null = null;
let selfDeaf = false;
let lastFiredChannel: string | null = null;
let lastFiredAt = 0;
let disconnectInFlight = false;
let disconnectTimer: number | null = null;
let removeMenu: (() => void) | null = null;

function playConfiguredExitSound(channelId: string): Promise<void> {
    const soundId = Storage.get<string>(SOUND_KEY, "").trim();
    const guildId = Storage.get<string>(GUILD_KEY, "").trim();
    if (!soundId || selfDeaf) return Promise.resolve();

    const now = Date.now();
    if (lastFiredChannel === channelId && now - lastFiredAt < 2000) return Promise.resolve();
    lastFiredChannel = channelId;
    lastFiredAt = now;

    const body: Record<string, string> = { sound_id: soundId };
    if (guildId) body.source_guild_id = guildId;

    return RestAPI.post({
        url: `/channels/${channelId}/send-soundboard-sound`,
        body,
    }).then(
        () => undefined,
        () => {
            showToast?.("Oops! Something went wrong.", "critical");
        },
    );
}

function previewExitSound(): void {
    const id = Storage.get<string>(SOUND_KEY, "").trim();
    if (!id) return;
    playAudio(`https://cdn.discordapp.com/soundboard-sounds/${id}`, { volume: 50 });
}

const settings = definePluginSettings({
    soundGuildId: {
        type: OptionType.COMPONENT,
        description: "Select the server containing the sound.",
        render: (): Equicord.UiNode => {
            const currentGuildId = Storage.get<string>(GUILD_KEY, "");
            const guilds = GuildStore.getGuilds();
            const options = [
                { label: "Select a server...", value: "" },
                ...guilds
                    .filter(g => typeof g?.id === "string")
                    .map(g => ({ label: String(g.name || g.id), value: String(g.id) }))
                    .sort((a, b) => a.label.localeCompare(b.label)),
            ];
            if (currentGuildId && !options.some(o => o.value === currentGuildId)) {
                options.push({ label: `Server (${currentGuildId})`, value: currentGuildId });
            }
            return {
                type: "stack",
                gap: 6,
                children: [
                    ...(guilds.length > 0
                        ? [{
                            type: "row" as const,
                            gap: 8,
                            children: [
                                { type: "text" as const, text: "Sound Server", size: 13, weight: 600, color: "muted" as const, width: 136 },
                                {
                                    type: "select" as const,
                                    id: "exit-guild-select",
                                    value: currentGuildId,
                                    grow: true,
                                    options,
                                    action: "setGuild",
                                },
                            ],
                        }]
                        : []),
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "text", text: "Sound Guild ID", size: 13, weight: 600, color: "muted", width: 136 },
                            {
                                type: "input",
                                id: "exit-guild-id",
                                value: currentGuildId,
                                placeholder: "Server ID (optional for default sounds)",
                                action: "setGuild",
                            },
                        ],
                    },
                ],
            };
        },
        onAction: (action, value) => {
            if (action === "setGuild") Storage.set(GUILD_KEY, (value ?? "").trim());
        },
    },
    soundId: {
        type: OptionType.COMPONENT,
        description: "Enter the ID of the sound you want to play.",
        render: (): Equicord.UiNode => {
            const currentSoundId = Storage.get<string>(SOUND_KEY, "");
            return {
                type: "row",
                gap: 8,
                children: [
                    { type: "text", text: "Soundboard ID", size: 13, weight: 600, color: "muted", width: 136 },
                    {
                        type: "input",
                        id: "exit-sound-id",
                        value: currentSoundId,
                        placeholder: "Enter sound ID...",
                        action: "setSound",
                    },
                    {
                        type: "button",
                        id: "exit-preview",
                        label: "Preview",
                        tooltip: "Preview exit sound",
                        icon: "icons/Play.svg",
                        variant: "secondary",
                        size: "small",
                        disabled: !currentSoundId.trim(),
                        action: "preview",
                    },
                ],
            };
        },
        onAction: (action, value) => {
            if (action === "setSound") {
                Storage.set(SOUND_KEY, (value ?? "").trim());
            } else if (action === "preview") {
                previewExitSound();
            }
        },
    },
});

function openExitSoundModal(initialGuildId: string): void {
    let draftGuildId = initialGuildId || Storage.get<string>(GUILD_KEY, "").trim();
    let draftSoundId = Storage.get<string>(SOUND_KEY, "").trim();

    const buildBody = (): Equicord.UiNode => {
        const guilds = GuildStore.getGuilds();
        const options = [
            { label: "Default / None", value: "" },
            ...guilds
                .filter(g => typeof g?.id === "string")
                .map(g => ({ label: String(g.name || g.id), value: String(g.id) }))
                .sort((a, b) => a.label.localeCompare(b.label)),
        ];
        if (draftGuildId && !options.some(o => o.value === draftGuildId)) {
            options.push({ label: `Server (${draftGuildId})`, value: draftGuildId });
        }
        return {
            type: "stack",
            gap: 8,
            children: [
                {
                    type: "text",
                    text: "Configure the soundboard sound played when you disconnect from voice.",
                    color: "muted",
                },
                ...(guilds.length > 0
                    ? [{
                        type: "row" as const,
                        gap: 8,
                        children: [
                            { type: "text" as const, text: "Sound Server", size: 13, weight: 600, color: "muted" as const, width: 120 },
                            {
                                type: "select" as const,
                                id: "exit-modal-guild-select",
                                value: draftGuildId,
                                grow: true,
                                options,
                                action: "set-guild",
                            },
                        ],
                    }]
                    : []),
                {
                    type: "row",
                    gap: 8,
                    children: [
                        { type: "text", text: "Sound Guild ID", size: 13, weight: 600, color: "muted", width: 120 },
                        {
                            type: "input",
                            id: "exit-modal-guild-id",
                            value: draftGuildId,
                            placeholder: "Server ID (optional for default sounds)",
                            action: "set-guild",
                        },
                    ],
                },
                {
                    type: "row",
                    gap: 8,
                    children: [
                        { type: "text", text: "Soundboard ID", size: 13, weight: 600, color: "muted", width: 120 },
                        {
                            type: "input",
                            id: "exit-modal-sound-id",
                            value: draftSoundId,
                            placeholder: "Enter soundboard sound ID...",
                            action: "set-sound",
                        },
                        {
                            type: "button",
                            id: "exit-modal-preview",
                            label: "Preview",
                            icon: "icons/Play.svg",
                            variant: "secondary",
                            size: "small",
                            disabled: !draftSoundId.trim(),
                            action: "preview",
                        },
                    ],
                },
            ],
        };
    };

    const modal = openModal({
        title: "Configure Global Exit Sound",
        size: "md",
        body: buildBody(),
        footer: [
            { id: "exit-modal-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
            { id: "exit-modal-save", label: "Save", variant: "primary", action: "save" },
        ],
        onAction(action, value) {
            if (action === "set-guild") {
                draftGuildId = (value ?? "").trim();
                modal.update({ body: buildBody() });
                return;
            }
            if (action === "set-sound") {
                draftSoundId = (value ?? "").trim();
                modal.update({ body: buildBody() });
                return;
            }
            if (action === "preview") {
                const id = draftSoundId.trim();
                if (!id) return;
                playAudio(`https://cdn.discordapp.com/soundboard-sounds/${id}`, { volume: 50 });
                return;
            }
            if (action === "cancel") {
                modal.close();
                return;
            }
            if (action === "save") {
                const id = draftSoundId.trim();
                if (!id) {
                    showToast?.("ExitSounds: enter a soundboard sound ID to save.", "warning");
                    return;
                }
                Storage.set(SOUND_KEY, id);
                Storage.set(GUILD_KEY, draftGuildId.trim());
                modal.close();
                showToast?.(`ExitSounds: set global exit sound to ${id}.`, "success");
            }
        },
    });
}

definePlugin({
    name: "ExitSounds",
    description: "Play soundboard sounds when you disconnect from voice.",
    authors: [Devs.prism],
    tags: ["Fun", "Voice"],
    settings,

    start() {
        running = true;
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") {
            selfId = me.id;
            const vs = VoiceStateStore.getVoiceStateForUser(selfId);
            currentVoiceChannel = typeof vs?.channel_id === "string" ? vs.channel_id : null;
            selfDeaf = Boolean(vs?.self_deaf || vs?.deaf);
        }

        removeMenu = addContextMenuItem("sound-button-context", {
            icon: "icons/Soundboard.svg",
            id: "set-global-exit-sound",
            label: "Set as global exit sound",
            onClick(event) {
                const soundId = (event.value || "").trim();
                const guildId = (event.guildId || "").trim();
                if (!soundId) {
                    openExitSoundModal(guildId);
                    return;
                }
                Storage.set(SOUND_KEY, soundId);
                if (guildId) Storage.set(GUILD_KEY, guildId);
                showToast?.(`ExitSounds: set global exit sound to ${soundId}.`, "success");
            },
        });
    },

    stop() {
        running = false;
        if (disconnectTimer !== null) {
            clearTimeout(disconnectTimer);
            disconnectTimer = null;
        }
        removeMenu?.();
        removeMenu = null;
        selfId = null;
        currentVoiceChannel = null;
        selfDeaf = false;
        lastFiredChannel = null;
        lastFiredAt = 0;
        disconnectInFlight = false;
    },

    gatewaySendBefore: {
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            if (typeof data?.self_deaf === "boolean") selfDeaf = data.self_deaf;
            const leaving = data && data.channel_id == null;
            if (!leaving) return;
            if (disconnectInFlight) return false;
            const soundId = Storage.get<string>(SOUND_KEY, "").trim();
            if (!soundId || !currentVoiceChannel || selfDeaf) {
                return;
            }
            // Hold the op 4 disconnect until the soundboard POST completes (204) while still connected!
            disconnectInFlight = true;
            const leavingChannel = currentVoiceChannel;
            const deferredPayload = { ...data };
            void playConfiguredExitSound(leavingChannel).finally(() => {
                if (!running) {
                    disconnectInFlight = false;
                    return;
                }
                if (disconnectTimer !== null) {
                    clearTimeout(disconnectTimer);
                }
                disconnectTimer = setTimeout(() => {
                    disconnectTimer = null;
                    disconnectInFlight = false;
                    if (!running) return;
                    try {
                        sendGatewayPayload(4, deferredPayload);
                    } catch {}
                }, 150);
            });
            return false;
        },
    },

    gateway: {
        READY(data: { user?: { id?: string; }; }) {
            if (typeof data?.user?.id === "string") {
                selfId = data.user.id;
                const vs = VoiceStateStore.getVoiceStateForUser(selfId);
                currentVoiceChannel = typeof vs?.channel_id === "string" ? vs.channel_id : null;
                selfDeaf = Boolean(vs?.self_deaf || vs?.deaf);
            }
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; channel_id?: string | null; self_deaf?: boolean; deaf?: boolean; }) {
            if (!selfId) {
                const me = UserStore.getCurrentUser();
                if (typeof me?.id === "string") selfId = me.id;
            }
            if (!selfId || vs?.user_id !== selfId) return;
            const prevChannel = currentVoiceChannel;
            const nextChannel = typeof vs.channel_id === "string" ? vs.channel_id : null;
            selfDeaf = Boolean(vs.self_deaf || vs.deaf);
            currentVoiceChannel = nextChannel;
            // Fallback for server-initiated disconnects / unit tests where outbound op 4 didn't fire first.
            // `playConfiguredExitSound` deduplicates against the outbound pre-disconnect hook via `lastFiredChannel`/`lastFiredAt`.
            if (prevChannel && !nextChannel && !disconnectInFlight) {
                void playConfiguredExitSound(prevChannel);
            }
        },
    },
});
