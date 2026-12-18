import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    toolbarDevMenu: {
        type: OptionType.BOOLEAN,
        description: "Change the Help (?) toolbar button (top right in chat) to Discord's developer menu",
        default: false,
        restartNeeded: true,
    },
});

definePlugin({
    name: "Experiments",
    description: "Enable Access to Experiments & other dev-only features in Discord!",
    tags: ["Developers", "Utility"],
    authors: [Devs.Megu, Devs.Ven, Devs.Nickyux, Devs.BanTheNons, Devs.Nuckyz],
    isVencord: true,
    isModified: true,
    settings,

    gatewayBefore: {
        READY(data: Record<string, any>) {
            if (!data?.user || typeof data.user !== "object") return;
            const flags = Number(data.user.flags ?? 0);
            if ((flags & 1) === 0) {
                data.user.flags = flags | 1;
                return data;
            }
        },
        USER_UPDATE(data: Record<string, any>) {
            if (!data || typeof data !== "object") return;
            const me = UserStore.getCurrentUser();
            if (me?.id && data.id && data.id !== me.id) return;
            const flags = Number(data.flags ?? 0);
            if ((flags & 1) === 0) {
                data.flags = flags | 1;
                return data;
            }
        },
    },
});
