import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

let selfId: string | null = null;

function getSelfId(): string | null {
    return selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? UserStore.getCurrentUser()!.id : null);
}

function disableVideoInState(state: any): boolean {
    if (!state || typeof state !== "object") return false;
    const me = getSelfId();
    if (me && state.user_id === me) return false;
    if (state.self_video === true) {
        state.self_video = false;
        return true;
    }
    return false;
}

definePlugin({
    name: "DisableCameras",
    description: "Disables cameras in a call by default",
    tags: ["Appearance", "Customisation", "Media", "Privacy"],
    authors: [Devs.Joona],

    start() {
        const me = UserStore.getCurrentUser();
        selfId = typeof me?.id === "string" ? me.id : null;
    },

    stop() {
        selfId = null;
    },

    gatewayBefore: {
        READY(data: any) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            let changed = false;
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (Array.isArray(g?.voice_states)) {
                        for (const vs of g.voice_states) {
                            if (disableVideoInState(vs)) changed = true;
                        }
                    }
                }
            }
            if (changed) return data;
        },
        READY_SUPPLEMENTAL(data: any) {
            let changed = false;
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (Array.isArray(g?.voice_states)) {
                        for (const vs of g.voice_states) {
                            if (disableVideoInState(vs)) changed = true;
                        }
                    }
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(data: any) {
            let changed = false;
            if (Array.isArray(data?.voice_states)) {
                for (const vs of data.voice_states) {
                    if (disableVideoInState(vs)) changed = true;
                }
            }
            if (changed) return data;
        },
        VOICE_STATE_UPDATE(data: any) {
            if (disableVideoInState(data)) return data;
        },
    },
});
