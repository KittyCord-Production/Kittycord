import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BURST_ANIMATION_MS = 3000;
let activeBurstTimestamps: number[] = [];

const settings = definePluginSettings({
    unlimitedSuperReactionPlaying: {
        type: OptionType.BOOLEAN,
        description: "Remove the limit on Super Reactions playing at once",
        default: false,
    },
    superReactionPlayingLimit: {
        description: "Max Super Reactions to play at once. 0 to disable playing Super Reactions",
        type: OptionType.SLIDER,
        default: 20,
        markers: [0, 5, 10, 20, 40, 60, 80, 100],
        disabled() { return this.store.unlimitedSuperReactionPlaying; },
    },
});

function shouldPlayBurstReaction(playingCount: number): boolean {
    if (settings.store.unlimitedSuperReactionPlaying) return true;
    if (settings.store.superReactionPlayingLimit > playingCount) return true;
    return false;
}

definePlugin({
    name: "SuperReactionTweaks",
    description: "Customize the limit of Super Reactions playing at once.",
    tags: ["Reactions", "Emotes"],
    authors: [Devs.FieryFlames, Devs.ant0n],
    isVencord: true,
    settings,

    start() {
        activeBurstTimestamps = [];
    },

    stop() {
        activeBurstTimestamps = [];
    },

    gatewayBefore: {
        MESSAGE_REACTION_ADD(data: any) {
            if (!data || (!data.burst && data.type !== 1)) return;
            const now = Date.now();
            activeBurstTimestamps = activeBurstTimestamps.filter(ts => now - ts < BURST_ANIMATION_MS);
            if (!shouldPlayBurstReaction(activeBurstTimestamps.length)) {
                const next = { ...data, burst: false, type: 0 };
                delete next.burst_colors;
                return next;
            }
            activeBurstTimestamps.push(now);
        },
        MESSAGE_CREATE(data: any) {
            if (!data || !Array.isArray(data.reactions)) return;
            if (!settings.store.unlimitedSuperReactionPlaying && settings.store.superReactionPlayingLimit === 0) {
                let changed = false;
                const reactions = data.reactions.map((r: any) => {
                    if (r?.burst_colors?.length) {
                        changed = true;
                        const copy = { ...r };
                        delete copy.burst_colors;
                        return copy;
                    }
                    return r;
                });
                if (changed) return { ...data, reactions };
            }
        },
    },
});
