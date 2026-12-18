import { confirmAction, openModal } from "@utils/modal";
import { showToast } from "@utils/native";

import { getContextMessage } from "../viewRaw/messageContext";
import { syncCommands } from "./commands";
import { openEditor } from "./editor";
import { closeAllDialogs, modalHandles } from "./modals";
import { openPacks } from "./packs";
import { openImport, openShare } from "./shareDialogs";
import { loadCommands, saveCommands } from "./store";
import { summary } from "./template";

function settingControl(id: string, title: string, description: string, icon: string): Equicord.UiNode {
    return {
        type: "stack",
        gap: 4,
        children: [
            { type: "button", id, label: title, icon, variant: "secondary", action: "open" },
            { type: "text", text: description, size: 12, color: "muted" },
        ],
    };
}

export function renderManageSetting(): Equicord.UiNode {
    return settingControl("command-studio-manage", "Manage commands", "Add, edit and delete your slash commands.", "icons/Pencil.svg");
}

export function renderPacksSetting(): Equicord.UiNode {
    return settingControl("command-studio-packs", "Browse packs", "Add commands other people shared.", "icons/MagnifyingGlass.svg");
}

function buildManagerBody(): Equicord.UiNode {
    const commands = loadCommands();
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Your slash commands, saved on this device.", size: 12, color: "muted" },
    ];
    if (commands.length === 0) {
        children.push({ type: "text", text: "No commands yet. Add one or browse packs.", color: "muted" });
    }
    for (const custom of commands) {
        children.push({
            type: "row",
            gap: 8,
            align: "center",
            children: [
                {
                    type: "stack",
                    gap: 2,
                    flexGrow: 1,
                    children: [
                        { type: "text", text: `/${custom.name}`, size: 14, weight: 700 },
                        { type: "text", text: summary(custom), size: 13, color: "muted" },
                    ],
                },
                {
                    type: "button",
                    id: `command-studio-share-${custom.name}`,
                    label: "Share",
                    variant: "secondary",
                    action: `share:${custom.name}`,
                },
                {
                    type: "button",
                    id: `command-studio-edit-${custom.name}`,
                    label: "Edit",
                    variant: "secondary",
                    action: `edit:${custom.name}`,
                },
                {
                    type: "button",
                    id: `command-studio-delete-${custom.name}`,
                    label: "Delete",
                    variant: "secondary",
                    action: `delete:${custom.name}`,
                },
            ],
        });
    }
    return { type: "scroll", maxHeight: 480, gap: 6, paddingY: 4, children };
}

function buildManagerFooter(): Equicord.CustomModalFooterButton[] {
    const empty = loadCommands().length === 0;
    return [
        { id: "command-studio-import", label: "Import", variant: "secondary", action: "import" },
        { id: "command-studio-share-all", label: "Share all", variant: "secondary", action: "share-all", disabled: empty },
        { id: "command-studio-packs", label: "Browse packs", variant: "secondary", action: "packs" },
        { id: "command-studio-new", label: "New command", variant: "primary", action: "new" },
    ];
}

function refreshManager() {
    if (!modalHandles.manager) return;
    modalHandles.manager.update({ body: buildManagerBody(), footer: buildManagerFooter() });
}

export function openManager() {
    closeAllDialogs();
    let modal: Equicord.CustomModalHandle | null = null;
    const done = () => openManager();
    modal = openModal({
        title: "Command Studio",
        size: "lg",
        body: buildManagerBody(),
        footer: buildManagerFooter(),
        onAction(action) {
            if (action === "new") {
                openEditor(null, undefined, done);
                return;
            }
            if (action === "import") {
                openImport(done);
                return;
            }
            if (action === "packs") {
                void openPacks();
                return;
            }
            if (action === "share-all") {
                const commands = loadCommands();
                if (commands.length === 0) {
                    showToast?.("Create a command first, then you can share it.", "warning");
                    return;
                }
                openShare(commands, "all your commands", done);
                return;
            }
            if (action.startsWith("edit:")) {
                const name = action.slice(5);
                const custom = loadCommands().find(entry => entry.name === name);
                if (!custom) {
                    refreshManager();
                    return;
                }
                openEditor(custom, undefined, done);
                return;
            }
            if (action.startsWith("share:")) {
                const name = action.slice(6);
                const custom = loadCommands().find(entry => entry.name === name);
                if (!custom) {
                    refreshManager();
                    return;
                }
                openShare([custom], `/${name}`, done);
                return;
            }
            if (action.startsWith("delete:")) {
                askDelete(action.slice(7));
            }
        },
        onClose() {
            if (modalHandles.manager === modal) modalHandles.manager = null;
        },
    });
    modalHandles.manager = modal;
}

function askDelete(name: string) {
    if (!loadCommands().some(entry => entry.name === name)) {
        refreshManager();
        return;
    }
    closeAllDialogs();
    confirmAction({
        title: `Delete /${name}?`,
        body: "This can't be undone.",
        confirmText: "Delete",
        onConfirm() {
            saveCommands(loadCommands().filter(entry => entry.name !== name));
            syncCommands();
            openManager();
            showToast?.(`Deleted /${name}.`, "success");
        },
    });
}

export async function saveMessageAsCommand(event: Equicord.UiClickEvent) {
    const message = await getContextMessage(event);
    const content = typeof message?.content === "string" ? message.content : "";
    if (!content.trim()) {
        showToast?.("Could not read that message.", "warning");
        return;
    }
    openEditor(null, content, closeAllDialogs);
}
