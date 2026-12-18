import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const tarExtMatcher = /\.tar\.\w+$/i;

const extensionMap: Record<string, string[]> = {
    ogg: [".ogv", ".oga", ".ogx", ".ogm", ".spx", ".aac", ".wma"],
    jpg: [".jpe", ".jif", ".jfi", ".pjpeg", ".pjp", ".bmp", ".tiff", ".tif"],
    svg: [".svgz", ".ai", ".eps"],
    mp4: [".m4v", ".m4r", ".m4p", ".avi", ".mkv", ".wmv", ".flv", ".3gp"],
    m4a: [".m4b", ".aiff"],
    mov: [".movie", ".qt", ".asf", ".rm", ".rmvb"],
    png: [".ico", ".cur"],
};

const reverseExtensionMap: Record<string, string> = {};
for (const [target, exts] of Object.entries(extensionMap)) {
    for (const ext of exts) reverseExtensionMap[ext] = `.${target}`;
}

function fixFilename(file: string): string {
    const tarMatch = tarExtMatcher.exec(file);
    const extIdx = tarMatch?.index ?? file.lastIndexOf(".");
    if (extIdx === -1) return file;
    const base = file.slice(0, extIdx);
    const ext = file.slice(extIdx);
    const replacement = reverseExtensionMap[ext.toLowerCase()];
    return replacement ? base + replacement : file;
}

definePlugin({
    name: "FixFileExtensions",
    description: "Fixes file extensions by renaming them to a compatible supported format if possible",
    authors: [Devs.thororen],
    tags: ["Media", "Utility"],

    onBeforeRestRequest(req) {
        if ((req.method !== "POST" && req.method !== "PATCH") || !req.body || typeof req.body !== "object") return;
        if (req.method === "POST" && /^\/channels\/\d+\/attachments(?:\?|$)/.test(req.url) && Array.isArray(req.body.files)) {
            for (const f of req.body.files) {
                if (f && typeof f.filename === "string") f.filename = fixFilename(f.filename);
            }
        } else if (/^\/channels\/\d+\/messages(?:\/\d+)?(?:\?|$)/.test(req.url)) {
            if (Array.isArray(req.body.attachments)) {
                for (const att of req.body.attachments) {
                    if (att && typeof att.filename === "string") att.filename = fixFilename(att.filename);
                }
            }
            if (Array.isArray(req.body.files)) {
                for (const f of req.body.files) {
                    if (f && typeof f.filename === "string") f.filename = fixFilename(f.filename);
                }
            }
        } else if (req.method === "POST" && /^\/channels\/\d+\/threads(?:\?|$)/.test(req.url) && Array.isArray(req.body.message?.attachments)) {
            for (const att of req.body.message.attachments) {
                if (att && typeof att.filename === "string") att.filename = fixFilename(att.filename);
            }
        }
    },
});
