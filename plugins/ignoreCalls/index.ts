import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    permanentlyIgnoredUsers: {
        type: OptionType.STRING,
        description: "User or DM channel IDs (comma + space) who should be permanently ignored",
        default: "",
    },
});

type Call = { channel_id: string; ringing?: string[]; ongoing_rings?: string[]; };
const temporary = new Set<string>();
const removers: (() => void)[] = [];
let self: string | undefined;

function permanent(): Set<string> {
    return new Set(settings.store.permanentlyIgnoredUsers.split(",").map(id => id.trim()).filter(Boolean));
}

function isChannelIgnored(channelId: string): boolean {
    const perm = permanent();
    if (temporary.has(channelId) || perm.has(channelId)) return true;

    const ch = ChannelStore.getChannel(channelId);
    if (ch?.type === 1) {
        const recipientIds: string[] = [];
        if (Array.isArray(ch.recipient_ids)) {
            for (const id of ch.recipient_ids) recipientIds.push(String(id));
        }
        if (Array.isArray(ch.recipients)) {
            for (const u of ch.recipients) {
                if (u?.id) recipientIds.push(String(u.id));
            }
        }
        for (const uid of recipientIds) {
            if (temporary.has(uid) || perm.has(uid)) return true;
        }
    }
    return false;
}

function intercept(call: Call) {
    const selfId = self || (UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()?.id) : undefined);
    const id = call?.channel_id ? String(call.channel_id) : "";
    if (!selfId || !id) return;

    const inRinging = Array.isArray(call.ringing) && call.ringing.includes(selfId);
    const inOngoing = Array.isArray(call.ongoing_rings) && call.ongoing_rings.includes(selfId);
    if (!inRinging && !inOngoing) return;
    if (!isChannelIgnored(id)) return;

    return {
        ...call,
        ...(Array.isArray(call.ringing) ? { ringing: call.ringing.filter(uid => uid !== selfId) } : {}),
        ...(Array.isArray(call.ongoing_rings) ? { ongoing_rings: call.ongoing_rings.filter(uid => uid !== selfId) } : {}),
    };
}

function isUserDmChannel(channel: Record<string, any> | undefined, userId: string): boolean {
    return Boolean(
        channel?.type === 1 && (
            channel.recipient_ids?.includes(userId)
            || channel.recipients?.some((user: { id: string; }) => String(user.id) === userId)
        ),
    );
}

function dmChannelOrUser(event: Pick<Equicord.UiClickEvent, "target" | "channelId" | "userId">, navId?: "user-context" | "gdm-context"): string | undefined {
    const isUserContext = navId === "user-context" || event.target === "user-context";
    if (isUserContext) {
        if (!event.userId) return undefined;
        if (event.channelId) {
            const channel = ChannelStore.getChannel(event.channelId);
            if (isUserDmChannel(channel, event.userId)) return event.channelId;
        }
        const direct = ChannelStore.getChannels().find(channel => isUserDmChannel(channel, event.userId!));
        if (direct?.id) return String(direct.id);
        return String(event.userId);
    }
    if (event.channelId) {
        const channel = ChannelStore.getChannel(event.channelId);
        if (channel?.type === 1 || channel?.type === 3) return event.channelId;
    }
    if (event.userId) {
        const direct = ChannelStore.getChannels().find(channel => isUserDmChannel(channel, event.userId!));
        if (direct?.id) return String(direct.id);
        return String(event.userId);
    }
    return undefined;
}

definePlugin({
    name: "IgnoreCalls",
    description: "Allows you to ignore calls from specific users or dm groups.",
    authors: [EquicordDevs.TheArmagan, Devs.thororen],
    tags: ["Voice"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (me?.id) self = String(me.id);
        for (const navId of ["user-context", "gdm-context"] as const) {
            for (const item of [
                { duration: "temporary" as const, id: "vc-ignore-calls-temp", label: "Temporarily Ignore Calls" },
                { duration: "permanent" as const, id: "vc-ignore-calls-perm", label: "Permanently Ignore Calls" },
            ]) {
                removers.push(addContextMenuItem(navId, {
                    id: item.id,
                    label: item.label,
                    icon: "icons/HeadphonesSlash.svg",
                    render(context) {
                        const id = dmChannelOrUser(context, navId);
                        return id ? { checked: (item.duration === "permanent" ? permanent() : temporary).has(id) } : null;
                    },
                    onClick(event) {
                        const id = dmChannelOrUser(event, navId);
                        if (!id) {
                            showToast?.("No DM or group DM channel found.", "warning");
                            return;
                        }
                        const list = item.duration === "permanent" ? permanent() : temporary;
                        const ignored = !list.delete(id);
                        if (ignored) list.add(id);
                        if (item.duration === "permanent") {
                            settings.store.permanentlyIgnoredUsers = [...list].join(", ");
                        }
                        showToast?.(
                            ignored
                                ? `${item.duration === "permanent" ? "Permanently" : "Temporarily"} ignoring calls for this channel.`
                                : "Stopped ignoring calls for this channel.",
                            "info",
                        );
                    },
                }));
            }
        }
    },

    stop() {
        for (const remove of removers.splice(0)) remove();
        temporary.clear();
        self = undefined;
    },

    gateway: {
        READY(data: { user?: { id?: string; }; }) {
            if (data?.user?.id) self = String(data.user.id);
        },
    },

    gatewayBefore: {
        CALL_CREATE: intercept,
        CALL_UPDATE: intercept,
    },
});
