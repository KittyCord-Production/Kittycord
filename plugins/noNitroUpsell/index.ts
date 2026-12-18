import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

let selfId: string | null = null;

function applyNitro(user: Record<string, any>): boolean {
    let changed = false;
    if (user.premium_type !== 2) {
        user.premium_type = 2;
        changed = true;
    }
    if ("premium" in user && user.premium !== true) {
        user.premium = true;
        changed = true;
    }
    return changed;
}

definePlugin({
    name: "NoNitroUpsell",
    description: "Removes all of Discord's nitro upsells by tricking the client into thinking you have nitro.",
    authors: [Devs.thororen],
    tags: ["Utility"],

    start() {
        const me = UserStore.getCurrentUser();
        selfId = typeof me?.id === "string" ? me.id : null;
    },

    stop() {
        selfId = null;
    },

    gatewayBefore: {
        READY(data: any) {
            if (!data?.user || typeof data.user !== "object") return;
            if (typeof data.user.id === "string") selfId = data.user.id;
            let changed = applyNitro(data.user);
            if (selfId && Array.isArray(data.users)) {
                for (const u of data.users) {
                    if (u && typeof u === "object" && u.id === selfId && applyNitro(u)) {
                        changed = true;
                    }
                }
            }
            if (changed) return data;
        },
        USER_UPDATE(data: any) {
            if (!data || typeof data !== "object") return;
            const currentId = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? (UserStore.getCurrentUser()!.id as string) : null);
            if (currentId && data.id && data.id !== currentId) return;
            if (applyNitro(data)) return data;
        },
    },
});
