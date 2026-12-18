import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const PREMIUM_OFFER_URL_RE = /^\/users\/@me\/billing\/(?:user-)?(?:trial-|discount-)?offers?(?:\/|\?|$)/;

const settings = definePluginSettings({
    hideFriendRequestsCount: {
        type: OptionType.BOOLEAN,
        description: "Hide incoming friend requests count",
        default: true,
        restartNeeded: true,
    },
    hideMessageRequestsCount: {
        type: OptionType.BOOLEAN,
        description: "Hide message requests count",
        default: true,
        restartNeeded: true,
    },
    hidePremiumOffersCount: {
        type: OptionType.BOOLEAN,
        description: "Hide nitro offers count",
        default: true,
        restartNeeded: true,
    },
});

function clearMessageRequestFlag(ch: Record<string, any>): boolean {
    if (ch?.is_message_request && !ch.is_spam) {
        ch.is_message_request = false;
        return true;
    }
    return false;
}

definePlugin({
    name: "NoPendingCount",
    description: "Removes the ping count of incoming friend requests, message requests, and nitro offers.",
    authors: [Devs.amia],
    isVencord: true,
    tags: ["Notifications", "Appearance"],
    settings,

    gatewayBefore: {
        READY(data: Record<string, any>) {
            let changed = false;
            if (settings.store.hideFriendRequestsCount && Array.isArray(data?.relationships)) {
                const before = data.relationships.length;
                data.relationships = data.relationships.filter((r: any) => r?.type !== 3);
                if (data.relationships.length !== before) changed = true;
            }
            if (settings.store.hideMessageRequestsCount && Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) {
                    if (clearMessageRequestFlag(ch)) changed = true;
                }
            }
            if (settings.store.hidePremiumOffersCount) {
                for (const key of ["user_trial_offer", "user_discount_offer"]) {
                    if (data && key in data && data[key] != null) {
                        delete data[key];
                        changed = true;
                    }
                }
            }
            if (changed) return data;
        },
        RELATIONSHIP_ADD(r: { type?: number }) {
            if (settings.store.hideFriendRequestsCount && r?.type === 3) return false;
        },
        RELATIONSHIP_UPDATE(r: { type?: number }) {
            if (settings.store.hideFriendRequestsCount && r?.type === 3) return false;
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (settings.store.hideMessageRequestsCount && clearMessageRequestFlag(ch)) return ch;
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            if (settings.store.hideMessageRequestsCount && clearMessageRequestFlag(ch)) return ch;
        },
        USER_TRIAL_OFFER_UPDATE() {
            if (settings.store.hidePremiumOffersCount) return false;
        },
        USER_DISCOUNT_OFFER_UPDATE() {
            if (settings.store.hidePremiumOffersCount) return false;
        },
    },

    onBeforeRestRequest(req) {
        if (settings.store.hidePremiumOffersCount && PREMIUM_OFFER_URL_RE.test(req.url)) {
            return { cancel: true };
        }
    },
});
