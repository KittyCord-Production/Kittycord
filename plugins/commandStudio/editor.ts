import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";

import { syncCommands } from "./commands";
import { closeAllDialogs, modalHandles } from "./modals";
import { loadCommands, saveCommands } from "./store";
import {
    cleanName,
    expand,
    HELP,
    parameters,
    parseArguments,
    PLACEHOLDERS,
    splitSteps,
    validateDraft,
    type CustomCommand,
    type Draft,
} from "./template";

function fieldNodes(title: string, input: Equicord.UiNode): Equicord.UiNode[] {
    return [
        { type: "text", text: title, size: 13, weight: 600, color: "muted" },
        input,
    ];
}

function buildPreview(draft: Draft): Equicord.UiNode[] {
    if (!draft.response.trim()) return [];
    const parsed = parseArguments(draft.arguments);
    const names = parsed.error ? [] : parsed.names;
    const declared = parameters(names, draft.response);
    const values: [string, string][] = declared.map((parameter, index) => [parameter.name, index === 0 ? "Max morgen" : parameter.name]);
    const steps = splitSteps(expand(draft.response, {
        values,
        server: "Your server",
        clipboard: "whatever you copied",
        now: new Date(),
        count: 7,
        random: () => 0.42,
    }));
    if (steps.length === 0) return [];
    const name = cleanName(draft.name) || "name";
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Preview", size: 13, weight: 600, color: "muted" },
        {
            type: "text",
            text: `With /${name} Max morgen${steps.length > 1 ? `, sent as ${steps.length} messages:` : ":"}`,
            size: 12,
            color: "muted",
        },
    ];
    for (const step of steps) children.push({ type: "text", text: step, size: 13 });
    return children;
}

function buildEditorBody(draft: Draft, error: string, guide: boolean): Equicord.UiNode {
    const children: Equicord.UiNode[] = [];
    if (error) children.push({ type: "notice", color: "danger", text: error });
    children.push(
        ...fieldNodes("Name", {
            type: "input",
            id: "command-studio-name",
            value: draft.name,
            placeholder: "greet",
            action: "name",
        }),
        ...fieldNodes("Description", {
            type: "input",
            id: "command-studio-description",
            value: draft.description,
            placeholder: "Says hi to someone",
            action: "description",
        }),
        ...fieldNodes("Arguments", {
            type: "input",
            id: "command-studio-arguments",
            value: draft.arguments,
            placeholder: "target, reason",
            action: "arguments",
        }),
        ...fieldNodes("Response", {
            type: "input",
            id: "command-studio-response",
            value: draft.response,
            placeholder: "Hi {target}!",
            action: "response",
        }),
        { type: "checkbox", label: "Only show the response to me", value: draft.onlyMe, action: "onlyMe" },
        { type: "text", text: HELP, size: 12, color: "muted" },
    );
    children.push(...buildPreview(draft));
    children.push({
        type: "button",
        id: "command-studio-guide",
        label: guide ? "Hide placeholder guide" : "Placeholder guide",
        icon: "icons/CircleInformation.svg",
        variant: "secondary",
        size: "small",
        action: "guide",
    });
    if (guide) {
        for (const item of PLACEHOLDERS) {
            children.push({ type: "text", text: `${item.token} ${item.label}`, size: 12, color: "muted" });
        }
        children.push({
            type: "text",
            text: "A line containing only --- splits the template into several messages.",
            size: 12,
            color: "muted",
        });
    }
    return { type: "stack", gap: 8, children };
}

export function openEditor(original: CustomCommand | null, presetResponse: string | undefined, onDone: () => void) {
    closeAllDialogs();
    const draft: Draft = original
        ? {
            name: original.name,
            description: original.description,
            arguments: original.arguments.join(", "),
            response: original.response.replaceAll("\n", "\\n"),
            onlyMe: original.onlyMe,
        }
        : {
            name: "",
            description: "",
            arguments: "",
            response: (presetResponse ?? "").replaceAll("\n", "\\n"),
            onlyMe: false,
        };
    let error = "";
    let guide = false;
    let modal: Equicord.CustomModalHandle | null = null;
    const redraw = () => modal?.update({ body: buildEditorBody(draft, error, guide) });
    const finish = () => {
        if (modalHandles.editor === modal) modalHandles.editor = null;
        modal?.close();
        onDone();
    };
    modal = openModal({
        title: original ? "Edit Command" : "New Command",
        size: "md",
        body: buildEditorBody(draft, error, guide),
        footer: [
            { id: "command-studio-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
            { id: "command-studio-save", label: "Save", variant: "primary", action: "save" },
        ],
        onAction(action, value) {
            if (action === "cancel") {
                finish();
                return;
            }
            if (action === "guide") {
                guide = !guide;
                redraw();
                return;
            }
            if (action === "onlyMe") {
                draft.onlyMe = !draft.onlyMe;
                error = "";
                redraw();
                return;
            }
            if (action === "name") {
                draft.name = value ?? "";
                error = "";
                redraw();
                return;
            }
            if (action === "description") {
                draft.description = value ?? "";
                error = "";
                redraw();
                return;
            }
            if (action === "arguments") {
                draft.arguments = value ?? "";
                error = "";
                redraw();
                return;
            }
            if (action === "response") {
                draft.response = value ?? "";
                error = "";
                redraw();
                return;
            }
            if (action === "save") {
                const existing = loadCommands();
                const result = validateDraft(draft, existing.map(entry => entry.name), original ? original.name : null);
                if (result.command === null) {
                    error = result.error;
                    redraw();
                    return;
                }
                const command = result.command;
                const next = existing.filter(entry => entry.name !== original?.name && entry.name !== command.name);
                next.push(command);
                saveCommands(next);
                const refused = syncCommands();
                finish();
                if (refused.has(command.name)) {
                    showToast?.(`Saved, but /${command.name} is taken by another command.`, "warning");
                } else {
                    showToast?.(`Saved /${command.name}.`, "success");
                }
            }
        },
        onClose() {
            if (modalHandles.editor !== modal) return;
            modalHandles.editor = null;
            onDone();
        },
    });
    modalHandles.editor = modal;
}
