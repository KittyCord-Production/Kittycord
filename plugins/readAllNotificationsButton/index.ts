import { RestAPI } from "@api/RestAPI";
import { addServerListElement } from "@api/ServerList";
import { definePluginSettings } from "@api/Settings";
import { ReadStateStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin, { OptionType } from "@utils/types";

let removeBtn: (() => void) | undefined;
let pending = false;
let running = false;
let hydratedFromReady = false;

function buildButtonMeta(compact: boolean): Omit<Equicord.UiSlotMeta, "onClick"> {
    return {
        icon: compact ? undefined : "icons/DoubleCheckmark.svg",
        label: "Read All",
        tooltip: "Read All",
        showLabel: compact,
        color: "default",
    };
}

function mountButton(compact: boolean): void {
    removeBtn?.();
    removeBtn = undefined;
    if (!running) return;
    removeBtn = addServerListElement("read-all", {
        ...buildButtonMeta(compact),
        onClick: readAll,
    });
}

const settings = definePluginSettings({
    compact: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Show a small text button instead of a server list icon",
        onChange(value) {
            if (running) {
                mountButton(Boolean(value));
            }
        },
    },
});

type ReadState = {
    channel_id: string;
    message_id: string;
    read_state_type: 0;
};

async function readAll(): Promise<void> {
    if (pending) {
        log.warn("readAll: ignored, a previous run is still in progress");
        return;
    }
    if (!hydratedFromReady) {
        log.warn("readAll: ignored, not hydrated from READY yet");
        return;
    }
    const unread: ReadState[] = [];
    for (const { channel_id, message_id } of ReadStateStore.getUnreadChannels()) {
        unread.push({ channel_id, message_id, read_state_type: 0 });
    }
    log.info(`readAll: ${unread.length} unread`);
    if (!unread.length) return;
    pending = true;
    try {
        let marked = 0;
        for (let i = 0; i < unread.length; i += 100) {
            if (!running) return;
            const chunk = unread.slice(i, i + 100);
            let attempt = 0;
            for (; ;) {
                try {
                    await RestAPI.post({ url: "/read-states/ack-bulk", body: { read_states: chunk } });
                    break;
                } catch (error) {
                    const status = (error as { status?: number; } | undefined)?.status;
                    if (status !== 429 || ++attempt > 5) throw error;
                    const retryAfter = Number((error as { headers?: Record<string, string>; }).headers?.["retry-after"]);
                    const delay = (Number.isFinite(retryAfter) && retryAfter > 0 ? retryAfter : attempt) * 1000;
                    await new Promise(resolve => setTimeout(resolve, delay));
                    if (!running) return;
                }
            }
            if (!running) return;
            marked += chunk.length;
        }
        log.info(`readAll: marked ${marked} channels as read`);
    } catch (error) {
        log.warn(`readAll: request failed: ${error instanceof Error ? error.message : String(error)}`);
    } finally {
        pending = false;
    }
}

definePlugin({
    name: "ReadAllNotificationsButton",
    description: "Read all server notifications with a single button click!",
    authors: [Devs.kemo, EquicordDevs.KrystalSkull],
    isVencord: true,
    tags: ["Notifications", "Shortcuts"],
    settings,

    start() {
        running = true;
        hydratedFromReady = true;
        mountButton(Boolean(settings.store.compact));
    },

    stop() {
        running = false;
        hydratedFromReady = false;
        removeBtn?.();
        removeBtn = undefined;
        pending = false;
    },
});
