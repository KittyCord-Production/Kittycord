import * as DataStore from "@api/DataStore";
import { ChannelStore, SelectedChannelStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openChannel } from "@utils/native";
import definePlugin from "@utils/types";

interface PreviousChannel {
    guildId: string | null;
    channelId: string | null;
}

let didStart = false;
let pending: PreviousChannel | undefined;

function restore() {
    if (!pending?.channelId || !ChannelStore.getChannel(pending.channelId)) return;
    openChannel?.(pending.channelId, pending.guildId);
    pending = undefined;
}

function save(data: PreviousChannel) {
    void DataStore.set("KeepCurrentChannel_previousData", data);
}

definePlugin({
    name: "KeepCurrentChannel",
    description: "Attempt to navigate to the channel you were in before switching accounts or loading Discord.",
    tags: ["Utility", "Organisation"],
    authors: [Devs.Nuckyz],
    isVencord: true,

    gateway: {
        "equicord:channel-select"({ channelId, guildId }: { channelId: string; guildId: string | null; }) {
            if (didStart) save({ guildId, channelId });
        },
        READY() {
            restore();
        },
    },

    async start() {
        const previous = await DataStore.get<PreviousChannel>("KeepCurrentChannel_previousData");
        if (!previous) {
            const channelId = SelectedChannelStore.getChannelId() ?? null;
            save({ guildId: channelId ? ChannelStore.getChannel(channelId)?.guild_id ?? null : null, channelId });
        } else {
            pending = previous;
            restore();
        }
        didStart = true;
    },

    stop() {
        didStart = false;
        pending = undefined;
    },
});
