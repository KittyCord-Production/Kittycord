import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    science: {
        type: OptionType.BOOLEAN,
        displayName: "Block analytics events",
        description: "POST /science, Discord's batched usage events.",
        default: true,
    },
    metrics: {
        type: OptionType.BOOLEAN,
        displayName: "Block client metrics",
        description: "POST /metrics/v2, performance and error counters.",
        default: true,
    },
});

definePlugin({
    name: "NoTelemetry",
    description: "Blocks Discord's analytics events and client metrics.",
    tags: ["Privacy", "Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    onBeforeRestRequest(request) {
        if (request.method !== "POST") return;
        const { science, metrics } = settings.store;
        if (science && request.url.startsWith("/science")) return { cancel: true };
        if (metrics && request.url.startsWith("/metrics/v2")) return { cancel: true };
    },
});
