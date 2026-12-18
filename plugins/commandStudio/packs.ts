import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";

import { syncCommands } from "./commands";
import { closeAllDialogs, modalHandles } from "./modals";
import { fetchPack, listPacks, loadCommands, saveCommands, type PackSort, type PackSummary } from "./store";

function packRow(pack: PackSummary): Equicord.UiNode {
    const plural = pack.count === 1 ? "" : "s";
    const byline = pack.author === "" ? `${pack.count} command${plural}` : `By ${pack.author}, ${pack.count} command${plural}`;
    const details: Equicord.UiNode[] = [];
    if (pack.featured) details.push({ type: "badge", text: "Featured" });
    details.push(
        { type: "text", text: pack.name, size: 14, weight: 700 },
        { type: "text", text: byline, size: 13, color: "muted" },
    );
    if (pack.triggers.length > 0) {
        details.push({ type: "text", text: pack.triggers.map(trigger => `/${trigger}`).join(" "), size: 12, color: "muted" });
    }
    return {
        type: "row",
        gap: 8,
        align: "center",
        children: [
            { type: "stack", gap: 2, flexGrow: 1, children: details },
            {
                type: "button",
                id: `command-studio-add-${pack.id}`,
                label: "Add",
                variant: "secondary",
                action: `add:${pack.id}`,
            },
        ],
    };
}

const SORTS: readonly (readonly [PackSort, string])[] = [
    ["top", "Top"],
    ["featured", "Featured"],
    ["new", "New"],
];

function buildPacksBody(state: { sort: PackSort; packs: PackSummary[] | null; error: boolean; }): Equicord.UiNode {
    const sortButtons: Equicord.UiNode[] = SORTS.map(([sort, label]) => ({
        type: "button",
        id: `command-studio-sort-${sort}`,
        label,
        variant: state.sort === sort ? "primary" : "secondary",
        size: "small",
        action: `sort:${sort}`,
    }));
    const children: Equicord.UiNode[] = [
        { type: "text", text: "Commands other people shared.", size: 12, color: "muted" },
        { type: "row", gap: 6, children: sortButtons },
    ];
    const rows: Equicord.UiNode[] = [];
    if (state.packs === null) {
        rows.push({ type: "text", text: "Loading packs.", color: "muted" });
    } else if (state.error) {
        rows.push({ type: "text", text: "Could not load packs.", color: "muted" });
    } else if (state.packs.length === 0) {
        rows.push({ type: "text", text: "No packs yet.", color: "muted" });
    } else {
        for (const pack of state.packs) rows.push(packRow(pack));
    }
    children.push({ type: "scroll", maxHeight: 440, gap: 6, paddingY: 4, children: rows });
    return { type: "stack", gap: 8, children };
}

export async function openPacks() {
    closeAllDialogs();
    const state: { sort: PackSort; packs: PackSummary[] | null; error: boolean; } = {
        sort: "top",
        packs: null,
        error: false,
    };
    let modal: Equicord.CustomModalHandle | null = null;
    let loadToken = 0;
    let adding = false;
    const load = async (sort: PackSort) => {
        state.sort = sort;
        state.packs = null;
        state.error = false;
        const token = ++loadToken;
        modal?.update({ body: buildPacksBody(state) });
        const packs = await listPacks(sort);
        if (!modal || modalHandles.packs !== modal || token !== loadToken) return;
        if (packs === null) {
            state.error = true;
            state.packs = [];
        } else {
            state.packs = packs;
        }
        modal.update({ body: buildPacksBody(state) });
    };
    const add = async (id: string) => {
        if (adding) return;
        adding = true;
        const details = await fetchPack(id);
        adding = false;
        if (!modal || modalHandles.packs !== modal) return;
        if (!details) {
            showToast?.("Could not load this pack.", "danger");
            return;
        }
        if (details.commands.length === 0) {
            showToast?.("This pack has no commands that work here.", "warning");
            return;
        }
        const names = new Set(details.commands.map(command => command.name));
        const next = loadCommands().filter(command => !names.has(command.name));
        next.push(...details.commands);
        saveCommands(next);
        syncCommands();
        const count = details.commands.length;
        showToast?.(`Added ${count} command${count === 1 ? "" : "s"} from ${details.name}.`, "success");
    };
    modal = openModal({
        title: "Command Packs",
        size: "lg",
        body: buildPacksBody(state),
        onAction(action) {
            if (action.startsWith("sort:")) {
                void load(action.slice(5) as PackSort);
                return;
            }
            if (action.startsWith("add:")) {
                void add(action.slice(4));
            }
        },
        onClose() {
            if (modalHandles.packs === modal) modalHandles.packs = null;
        },
    });
    modalHandles.packs = modal;
    void load("top");
}
