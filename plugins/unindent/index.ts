import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

function unindentContent(content: string): string {
    if (!content.includes("```")) return content;
    return content.replace(/```(.|\n)*?```/g, block => {
        const lines = block.split("\n");
        if (lines.length < 2) return block;
        const suffix = lines[lines.length - 1] === "```" ? lines.pop()! : "";
        const rawCode = lines.slice(1).join("\n");
        const code = rawCode.replace(/\t/g, "    ");
        const indent = code.match(/^ *(?=\S)/gm)?.reduce((min, spaces) => Math.min(min, spaces.length), Infinity) ?? 0;
        if (!indent && !rawCode.includes("\t")) return block;
        return `${lines[0]}\n${indent ? code.replace(new RegExp(`^ {${indent}}`, "gm"), "") : code}\n${suffix}`;
    });
}

function unindent(message: { content: string; }) {
    message.content = unindentContent(message.content);
}

function unindentIncoming(message: Record<string, any>) {
    if (typeof message?.content !== "string" || !message.content.includes("```")) return;
    const next = unindentContent(message.content);
    if (next !== message.content) return { ...message, content: next };
}

definePlugin({
    name: "Unindent",
    description: "Trims leading indentation from codeblocks",
    authors: [Devs.Ven],
    isVencord: true,
    tags: ["Chat", "Utility"],
    gatewayBefore: {
        MESSAGE_CREATE: unindentIncoming,
        MESSAGE_UPDATE: unindentIncoming,
    },
    onBeforeMessageSend(_, message) {
        unindent(message);
    },
    onBeforeMessageEdit(_, __, message) {
        unindent(message);
    },
});
