import { saveBytes, zipSync } from "@api/Files";
import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const settings = definePluginSettings({
    downloadAllFileTypes: {
        type: OptionType.BOOLEAN,
        description: "Also download non-media attachments. Only enable this if you trust what people send you.",
        default: false,
    },
});

const MAX_ZIP_BYTES = 1024 ** 3;

function uniqueFilenames(originals: string[]) {
    const used = new Set<string>();

    return originals.map(original => {
        const dot = original.lastIndexOf(".");
        const base = dot > 0 ? original.slice(0, dot) : original;
        const ext = dot > 0 ? original.slice(dot) : "";

        let name = original;
        for (let i = 1; used.has(name.toLowerCase()); i++) name = `${base}_${i}${ext}`;
        used.add(name.toLowerCase());
        return name;
    });
}

async function fetchAttachment(attachment: Record<string, any>) {
    const sources = [attachment.proxy_url];
    if (settings.store.downloadAllFileTypes) sources.push(attachment.url);
    if (!sources.some(Boolean)) throw new Error("Missing attachment URL");

    let res: Equicord.FetchResponse | undefined;
    for (const source of sources) {
        if (!source) continue;
        res = await fetch(source).catch(() => undefined);
        if (res?.ok) break;
    }
    if (!res?.ok) throw new Error(res ? `HTTP ${res.status}` : "Network error");

    return new Uint8Array(await res.arrayBuffer());
}

async function downloadAll(message: Record<string, any>) {
    const { id, attachments } = message as { id: string; attachments: Record<string, any>[]; };
    if (attachments.reduce((sum, a) => sum + a.size, 0) > MAX_ZIP_BYTES)
        return showToast?.("These attachments are too large to zip. Save them one by one instead.", "critical");

    const names = uniqueFilenames(attachments.map(a => a.filename));
    const results: PromiseSettledResult<Uint8Array>[] = [];
    let next = 0;
    await Promise.all(Array.from({ length: Math.min(4, attachments.length) }, async () => {
        while (next < attachments.length) {
            const i = next++;
            results[i] = await fetchAttachment(attachments[i]).then(
                value => ({ status: "fulfilled", value }),
                reason => ({ status: "rejected", reason }),
            );
        }
    }));

    const files: Record<string, Uint8Array> = {};
    results.forEach((result, i) => {
        if (result.status === "fulfilled") files[names[i]] = result.value;
        else log.warn("Failed to download attachment:", result.reason);
    });

    const saved = Object.keys(files);
    const failed = attachments.length - saved.length;
    if (!saved.length)
        return showToast?.("Could not download any attachments.", "critical");

    const written = saved.length === 1
        ? await saveBytes(saved[0], files[saved[0]])
        : await saveBytes(`attachments-${id}.zip`, zipSync(files, { level: 0 }));
    if (!written) return;

    if (failed === 0)
        showToast?.(`Saved ${saved.length} attachment${saved.length === 1 ? "" : "s"}.`, "success");
    else
        showToast?.(`Saved ${saved.length} of ${attachments.length} attachments. ${failed} failed.`, "critical");
}

let active = false;

definePlugin({
    name: "DownloadAllAttachments",
    description: "Adds a popover button to download all attachments in a message at once.",
    tags: ["Utility", "Chat"],
    authors: [EquicordDevs.dhopcs, EquicordDevs.ShaunLWM],
    settings,

    messagePopoverButton: {
        icon: "icons/CloudDownload.svg",
        render(message) {
            if (Array.isArray(message.attachments) && !message.attachments.length) return null;
            return {
                label: "Download All Attachments",
                icon: "icons/CloudDownload.svg",
                async onClick(event) {
                    const msg = await getContextMessage(event);
                    if (!active || !msg?.attachments?.length) return;
                    await downloadAll(msg);
                },
            };
        },
    },

    start() {
        active = true;
    },

    stop() {
        active = false;
    },
});
