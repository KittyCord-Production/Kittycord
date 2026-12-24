import { sendGatewayPayload } from "@api/Gateway";
import { addKeyListener, KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore, MediaEngineStore, PermissionStore, RelationshipStore, UserStore, VoiceActions, VoiceStateStore } from "@api/Stores";
import { addUserAreaButton } from "@api/UserArea";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import { openChannel, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const NO_SERVERS = "__NONE__";
const DEFAULT_KEYBIND = ["Control", "Shift", "R"];
const MODIFIER_KEYS = new Set(["control", "ctrl", "shift", "alt", "option", "meta", "cmd", "command", "mod"]);

let isRecordingKeybind = false;

function recordKeybind(event: KeyboardEvent) {
    event.preventDefault();
    if (isModifierKey(event.key)) return;
    Storage.set("keybind", eventToKeybind(event));
    stopRecording();
}

function stopRecording() {
    isRecordingKeybind = false;
    removeKeyListener("keydown", recordKeybind);
}

function formatKeybind(keybind: string | string[]) {
    return Array.isArray(keybind) ? keybind.join("+") : keybind;
}

function eventToKeybind(event: KeyboardEvent) {
    const keys: string[] = [];
    addPressedModifiers(event, keys);
    keys.push(normalizeKey(event.key));
    return keys;
}

function getConfiguredKeybind() {
    const raw = Storage.get<string[]>("keybind", DEFAULT_KEYBIND);
    if (Array.isArray(raw) && raw.some(key => !isModifierKey(key))) return raw;
    return DEFAULT_KEYBIND;
}

function matchesKeybind(event: KeyboardEvent) {
    const keybind = getConfiguredKeybind().map(key => key.toLowerCase());
    const pressed = normalizeKey(event.key).toLowerCase();
    const code = normalizeCode(event.code);
    let nonModifierMatched = false;

    if (!matchesModifiers(event, keybind)) return false;

    for (const key of keybind) {
        if (isModifierKey(key)) continue;

        if (pressed !== key && code !== key) return false;
        nonModifierMatched = true;
    }

    return nonModifierMatched;
}

function isModifierKey(key: string) {
    return MODIFIER_KEYS.has(key.toLowerCase());
}

function matchesModifiers(event: KeyboardEvent, keybind: string[]) {
    const expected = new Set(keybind.map(getModifierKey).filter(key => key !== null));
    const pressed = new Set<string>();

    if (event.ctrlKey) pressed.add("control");
    if (event.shiftKey) pressed.add("shift");
    if (event.altKey) pressed.add("alt");
    if (event.metaKey) pressed.add("meta");

    return expected.size === pressed.size && [...expected].every(key => pressed.has(key));
}

function getModifierKey(key: string) {
    switch (key) {
        case "mod":
        case "control":
        case "ctrl":
            return "control";
        case "shift":
            return "shift";
        case "alt":
        case "option":
            return "alt";
        case "meta":
        case "cmd":
        case "command":
            return "meta";
        default:
            return null;
    }
}

function addPressedModifiers(event: KeyboardEvent, keys: string[]) {
    if (event.metaKey) keys.push("Meta");
    if (event.ctrlKey) keys.push("Control");
    if (event.shiftKey) keys.push("Shift");
    if (event.altKey) keys.push("Alt");
}

function keybindUsesModifier() {
    return getConfiguredKeybind().some(isModifierKey);
}

function normalizeKey(key: string) {
    if (key === " ") return "Space";
    if (key === "Esc") return "Escape";
    return key.length === 1 ? key.toUpperCase() : key;
}

function normalizeCode(code: string) {
    return code
        .toLowerCase()
        .replace(/^key/, "")
        .replace(/^digit/, "")
        .replace(/^numpad/, "");
}

function onKeyDown(event: KeyboardEvent) {
    if (isRecordingKeybind) return;
    if (!settings.store.keybindEnabled) return;
    if (event.textInputFocused !== false && !keybindUsesModifier()) return;
    if (!matchesKeybind(event)) return;

    event.preventDefault();
    joinRandomVoice();
}

const settings = definePluginSettings({
    keybind: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            const children: Equicord.UiNode[] = [
                {
                    type: "switch",
                    id: "rv-keybind-enabled",
                    label: "Keybind",
                    value: Boolean(settings.store.keybindEnabled),
                    action: "toggle-keybind",
                },
            ];
            if (settings.store.keybindEnabled) {
                children.push({
                    type: "row",
                    gap: 8,
                    children: [
                        {
                            type: "button",
                            id: "rv-keybind-record",
                            label: isRecordingKeybind ? "Recording..." : formatKeybind(getConfiguredKeybind()),
                            variant: "secondary",
                            disabled: isRecordingKeybind,
                            action: "record-keybind",
                        },
                        {
                            type: "button",
                            id: "rv-keybind-reset",
                            label: "Reset",
                            variant: "secondary",
                            disabled: isRecordingKeybind,
                            action: "reset-keybind",
                        },
                    ],
                });
            }
            return { type: "stack", gap: 6, children };
        },
        onAction(action: string) {
            if (action === "toggle-keybind") {
                settings.store.keybindEnabled = !settings.store.keybindEnabled;
            } else if (action === "record-keybind") {
                isRecordingKeybind = true;
                addKeyListener("keydown", recordKeybind);
            } else if (action === "reset-keybind") {
                Storage.set("keybind", DEFAULT_KEYBIND);
            }
        },
    },
    keybindEnabled: { description: "Show the random voice keybind controls", type: OptionType.BOOLEAN, default: false, hidden: true },
    UserAmountOperation: {
        description: "Select an operation for the amounts of users",
        type: OptionType.SELECT,
        options: [
            { label: "More than", value: "<", default: true },
            { label: "Less than", value: ">" },
            { label: "Equal to", value: "==" },
        ],
    },
    UserAmount: { description: "Select amount of users", type: OptionType.SLIDER, markers: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], default: 3 },
    spacesLeftOperation: {
        description: "Select an operation for the maximum amounts of users",
        type: OptionType.SELECT,
        options: [
            { label: "More than", value: "<", default: true },
            { label: "Less than", value: ">" },
            { label: "Equal to", value: "==" },
        ],
    },
    spacesLeft: { description: "Select amount of max users", type: OptionType.SLIDER, markers: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], default: 3 },
    vcLimitOperation: {
        description: "Select an operation for the voice-channel.",
        type: OptionType.SELECT,
        options: [
            { label: "More than", value: "<", default: true },
            { label: "Less than", value: ">" },
            { label: "Equal to", value: "==" },
        ],
    },
    vcLimit: { description: "Select a voice-channel limit", type: OptionType.SLIDER, markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15], default: 5 },
    Servers: { description: "Servers that are included", type: OptionType.STRING, default: "" },
    autoNavigate: { type: OptionType.BOOLEAN, description: "Automatically navigates to the voice-channel.", default: false },
    autoCamera: { type: OptionType.BOOLEAN, description: "Automatically turns on camera", default: false },
    autoStream: { type: OptionType.BOOLEAN, description: "Automatically turns on stream", default: false },
    selfMute: { type: OptionType.BOOLEAN, description: "Automatically mutes your mic when joining voice-channel.", default: false },
    selfDeafen: { type: OptionType.BOOLEAN, description: "Automatically deafems your mic when joining voice-channel.", default: false },
    leaveEmpty: { type: OptionType.BOOLEAN, description: "Finds a random-call, when the voice chat is empty.", default: false },
    prioritizeFriends: { type: OptionType.BOOLEAN, description: "Prefer channels with your friends in them when possible.", default: false },
    avoidStages: { type: OptionType.BOOLEAN, description: "Avoids joining stage voice-channels.", default: false },
    avoidAfk: { type: OptionType.BOOLEAN, description: "Avoids joining AFK voice-channels.", default: false },
    video: { type: OptionType.BOOLEAN, description: "Searches for users with their video on", default: false },
    stream: { type: OptionType.BOOLEAN, description: "Searches for users who are streaming", default: false },
    mute: { type: OptionType.BOOLEAN, description: "Searches for users who are muted", default: false },
    deafen: { type: OptionType.BOOLEAN, description: "Searches for users who are deafened", default: false },
    includeStates: { type: OptionType.BOOLEAN, description: "Option to include states", default: false },
    avoidStates: { type: OptionType.BOOLEAN, description: "Option to avoid states", default: false },
});

let removeBtn: (() => void) | null = null;
let lastKnownSelfChannelId: string | null = null;
const userChannelMap = new Map<string, string>();

function parseAllowedServers(raw: string): Set<string> | null {
    const trimmed = String(raw || "").trim();
    if (!trimmed) return null;
    if (trimmed === NO_SERVERS) return new Set();
    const ids = trimmed
        .split(/[/,]/)
        .map(s => s.trim())
        .filter(id => id && id !== NO_SERVERS);
    return new Set(ids);
}

function matchesOperation(op: string, left: number, right: number): boolean {
    if (op === "==") return left === right;
    if (op === ">") return left < right;
    return left > right;
}

function hasStateFilters(): boolean {
    return Boolean(settings.store.mute || settings.store.deafen || settings.store.video || settings.store.stream);
}

function matchesStateFilters(vs: Record<string, any>): boolean {
    if (settings.store.mute && !vs.self_mute) return false;
    if (settings.store.deafen && !vs.self_deaf) return false;
    if (settings.store.video && !vs.self_video) return false;
    if (settings.store.stream && !vs.self_stream) return false;
    return true;
}

function matchesChannelFilters(ch: Record<string, any>, users: Record<string, any>[]): boolean {
    const usersInChannel = users.length;
    const channelLimit = Number(ch.user_limit || 0) || 99;
    const spacesLeft = channelLimit - usersInChannel;

    if (!matchesOperation(String(settings.store.spacesLeftOperation), spacesLeft, Number(settings.store.spacesLeft))) return false;
    if (!matchesOperation(String(settings.store.UserAmountOperation), usersInChannel, Number(settings.store.UserAmount))) return false;
    if (!matchesOperation(String(settings.store.vcLimitOperation), channelLimit, Number(settings.store.vcLimit))) return false;

    if (!hasStateFilters()) return true;
    const hasMatch = users.some(matchesStateFilters);
    if (settings.store.includeStates && !hasMatch) return false;
    if (settings.store.avoidStates && hasMatch) return false;
    return true;
}

function joinRandomVoice() {
    const allowedServers = parseAllowedServers(settings.store.Servers);
    const meId = String(UserStore.getCurrentUser()?.id ?? "");
    const currentChannelId = meId ? String(VoiceStateStore.getVoiceStateForUser(meId)?.channel_id ?? "") : "";
    const friendIds = settings.store.prioritizeFriends
        ? new Set(RelationshipStore.getFriends().map(f => String(f?.id ?? f?.user?.id ?? "")).filter(Boolean))
        : null;

    const joinable = ChannelStore.getChannels().filter(ch => {
        const t = Number(ch?.type);
        if (t !== 2 && !(t === 13 && !settings.store.avoidStages)) return false;
        if (allowedServers !== null && !allowedServers.has(String(ch.guild_id ?? ""))) return false;
        if (settings.store.avoidAfk && ch.guild_id) {
            const guild = GuildStore.getGuild(String(ch.guild_id));
            if (guild?.afk_channel_id && String(guild.afk_channel_id) === String(ch.id)) return false;
        }
        if (!PermissionStore.can(PermissionsBits.CONNECT, ch)) return false;
        if (currentChannelId && String(ch.id) === currentChannelId) return false;
        const limit = Number(ch.user_limit ?? 0);
        const occ = VoiceStateStore.getVoiceStatesForChannel(String(ch.id)).length;
        if (limit > 0 && occ >= limit) return false;
        return true;
    });

    const candidates = joinable.filter(ch => {
        const users = VoiceStateStore.getVoiceStatesForChannel(String(ch.id));
        return users.length > 0 && matchesChannelFilters(ch, users);
    });

    if (!candidates.length) {
        showToast?.("Failed to find a voice channel.");
        return;
    }

    let pool = candidates;
    if (friendIds && friendIds.size > 0) {
        const withFriends = candidates.filter(ch =>
            VoiceStateStore.getVoiceStatesForChannel(String(ch.id)).some(u => friendIds.has(String(u?.user_id ?? u?.id ?? ""))),
        );
        if (withFriends.length > 0) pool = withFriends;
    }

    const picked = pool[Math.floor(Math.random() * pool.length)];
    sendGatewayPayload(4, {
        guild_id: picked.guild_id ?? null,
        channel_id: picked.id,
        self_mute: MediaEngineStore.isSelfMute(),
        self_deaf: MediaEngineStore.isSelfDeaf(),
        self_video: Boolean(settings.store.autoCamera),
    });
    if (settings.store.autoNavigate) openChannel?.(String(picked.id), picked.guild_id ? String(picked.guild_id) : null);

    const postJoinActions: (() => void)[] = [];
    if (settings.store.selfMute && !MediaEngineStore.isSelfMute()) postJoinActions.push(VoiceActions.toggleSelfMute);
    if (settings.store.selfDeafen && !MediaEngineStore.isSelfDeaf()) postJoinActions.push(VoiceActions.toggleSelfDeaf);
    if (!postJoinActions.length) return;
    let attempts = 0;
    const interval = setInterval(() => {
        attempts++;
        if (String(VoiceStateStore.getVoiceStateForUser(meId)?.channel_id ?? "") !== String(picked.id)) {
            if (attempts >= 40) clearInterval(interval);
            return;
        }
        clearInterval(interval);
        for (const action of postJoinActions) action();
    }, 100);
}

definePlugin({
    name: "RandomVoice",
    description: "Adds a button near mute to join a random voice channel.",
    tags: ["Fun", "Voice"],
    authors: [EquicordDevs.xijexo, EquicordDevs.omaw, Devs.thororen],
    settings,

    start() {
        removeBtn = addUserAreaButton("random-voice", {
            icon: "icons/Dice.svg",
            tooltip: "Random Voice",
            label: "Random Voice",
            color: "default",
            onClick() {
                joinRandomVoice();
            },
        });
        addKeyListener("keydown", onKeyDown);
    },

    stop() {
        removeBtn?.();
        removeBtn = null;
        removeKeyListener("keydown", onKeyDown);
        stopRecording();
        lastKnownSelfChannelId = null;
        userChannelMap.clear();
    },

    gateway: {
        READY(data: Record<string, any>) {
            userChannelMap.clear();
            const meId = String(data?.user?.id ?? UserStore.getCurrentUser()?.id ?? "");
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (!Array.isArray(g?.voice_states)) continue;
                    for (const vs of g.voice_states) {
                        const uid = String(vs?.user_id ?? "");
                        const cid = vs?.channel_id ? String(vs.channel_id) : "";
                        if (uid && cid) {
                            userChannelMap.set(uid, cid);
                            if (uid === meId) lastKnownSelfChannelId = cid;
                        }
                    }
                }
            }
        },
        VOICE_STATE_UPDATE(vs: Record<string, any>) {
            const meId = String(UserStore.getCurrentUser()?.id ?? "");
            const userId = String(vs?.user_id ?? "");
            const newChannelId = vs?.channel_id ? String(vs.channel_id) : null;
            const prevChannelId = userId ? (userChannelMap.get(userId) ?? null) : null;
            if (userId) {
                if (newChannelId) userChannelMap.set(userId, newChannelId);
                else userChannelMap.delete(userId);
            }
            if (!meId) return;

            if (userId === meId) {
                lastKnownSelfChannelId = newChannelId;
                return;
            }
            if (!settings.store.leaveEmpty) return;
            const myChannelId = String(VoiceStateStore.getVoiceStateForUser(meId)?.channel_id ?? lastKnownSelfChannelId ?? "");
            if (!myChannelId) return;
            // Only react when a user actually left our current voice channel
            if (prevChannelId !== myChannelId || newChannelId === myChannelId) return;

            const others = VoiceStateStore.getVoiceStatesForChannel(myChannelId).filter(u => String(u?.user_id ?? u?.id ?? "") !== meId);
            if (others.length === 0) {
                joinRandomVoice();
            }
        },
    },
});
