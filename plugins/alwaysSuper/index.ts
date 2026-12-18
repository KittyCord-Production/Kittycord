import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    alwaysSuper: {
        type: OptionType.BOOLEAN,
        displayName: "Always super",
        description: "Send every reaction you add as a super reaction.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
});

let active = false;

function apply(nitro?: boolean) {
    const hasNitro = nitro ?? Number(UserStore.getCurrentUser()?.premium_type ?? 0) > 0;
    if (active && settings.store.alwaysSuper && hasNitro) setTweak("super-reactions");
    else unsetTweak("super-reactions");
}

definePlugin({
    name: "AlwaysSuper",
    description: "Sends every reaction you add as a super reaction.",
    tags: ["Reactions", "Emotes"],
    authors: [Devs.Kittycord],
    settings,

    start() {
        active = true;
        apply();
    },

    stop() {
        active = false;
        unsetTweak("super-reactions");
    },

    gateway: {
        READY(data: { user?: { premium_type?: number; }; }) {
            if (active && typeof data?.user?.premium_type === "number") apply(data.user.premium_type > 0);
            else apply();
        },
        USER_UPDATE(data: { premium_type?: number; }) {
            if (active && typeof data?.premium_type === "number") apply(data.premium_type > 0);
            else apply();
        },
    },
});
