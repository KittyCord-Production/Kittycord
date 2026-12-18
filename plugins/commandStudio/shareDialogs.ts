import { copyToClipboard } from "@utils/clipboard";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";

import { syncCommands } from "./commands";
import { closeAllDialogs, modalHandles } from "./modals";
import { exportCommands, importCommands } from "./share";
import { loadCommands, saveCommands } from "./store";
import type { CustomCommand } from "./template";

function buildImportBody(code: string): Equicord.UiNode {
    const parsed = importCommands(code);
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Paste a command pack someone shared with you.", size: 12, color: "muted" },
        { type: "text", text: "Command pack", size: 13, weight: 600, color: "muted" },
        {
            type: "input",
            id: "command-studio-import-code",
            value: code,
            placeholder: "KCMD2:... or JSON",
            action: "code",
        },
    ];
    if (code.trim() && !parsed) {
        children.push({ type: "notice", color: "danger", text: "That isn't a valid command pack." });
    }
    if (parsed) {
        children.push({
            type: "text",
            text: `Ready to import ${parsed.length} command${parsed.length === 1 ? "" : "s"}. Any with the same trigger will be replaced.`,
            size: 13,
        });
    }
    return { type: "stack", gap: 8, children };
}

function buildImportFooter(code: string): Equicord.CustomModalFooterButton[] {
    return [
        { id: "command-studio-import-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
        {
            id: "command-studio-import-done",
            label: "Import",
            variant: "primary",
            action: "import",
            disabled: !importCommands(code),
        },
    ];
}

export function openImport(onDone: () => void) {
    closeAllDialogs();
    let code = "";
    let modal: Equicord.CustomModalHandle | null = null;
    const redraw = () => modal?.update({ body: buildImportBody(code), footer: buildImportFooter(code) });
    const finish = () => {
        if (modalHandles.import === modal) modalHandles.import = null;
        modal?.close();
        onDone();
    };
    modal = openModal({
        title: "Import commands",
        size: "md",
        body: buildImportBody(code),
        footer: buildImportFooter(code),
        onAction(action, value) {
            if (action === "cancel") {
                finish();
                return;
            }
            if (action === "code") {
                code = value ?? "";
                redraw();
                return;
            }
            if (action === "import") {
                const parsed = importCommands(code);
                if (!parsed) return;
                const names = new Set(parsed.map(command => command.name));
                const next = loadCommands().filter(command => !names.has(command.name));
                next.push(...parsed);
                saveCommands(next);
                syncCommands();
                const count = parsed.length;
                finish();
                showToast?.(`Imported ${count} command${count === 1 ? "" : "s"}.`, "success");
            }
        },
        onClose() {
            if (modalHandles.import !== modal) return;
            modalHandles.import = null;
            onDone();
        },
    });
    modalHandles.import = modal;
}

export function openShare(commands: CustomCommand[], label: string, onDone: () => void) {
    closeAllDialogs();
    const code = exportCommands(commands);
    let modal: Equicord.CustomModalHandle | null = null;
    const finish = () => {
        if (modalHandles.share === modal) modalHandles.share = null;
        modal?.close();
        onDone();
    };
    modal = openModal({
        title: `Share ${label}`,
        size: "md",
        body: {
            type: "stack",
            gap: 8,
            children: [
                { type: "text", text: "Only the commands you picked are shared.", size: 12, color: "muted" },
                { type: "text", text: "Paste this code into Import on another device.", size: 12, color: "muted" },
                { type: "text", text: code, size: 12, color: "muted" },
            ],
        },
        footer: [
            { id: "command-studio-share-close", label: "Close", variant: "secondary", action: "close" },
            { id: "command-studio-share-copy", label: "Copy code", variant: "primary", action: "copy" },
        ],
        onAction(action) {
            if (action === "close") {
                finish();
                return;
            }
            if (action === "copy") {
                copyToClipboard?.(code);
                showToast?.("Code copied.", "success");
            }
        },
        onClose() {
            if (modalHandles.share !== modal) return;
            modalHandles.share = null;
            onDone();
        },
    });
    modalHandles.share = modal;
}
