import * as monaco from "monaco-editor/esm/vs/editor/editor.api.js";
import "monaco-editor/esm/vs/language/css/monaco.contribution.js";
import "monaco-editor/esm/vs/basic-languages/css/css.contribution.js";
import "./editor.css";

self.MonacoEnvironment = {
    getWorker(_id, label) {
        const file = label === "css" ? "css-worker.js" : "editor-worker.js";
        return new Worker(new URL(file, document.baseURI), { type: "module" });
    },
};

const status = document.getElementById("status");
function report(message) {
    status.textContent = message;
    status.hidden = !message;
}

async function load() {
    const response = await fetch("state");
    if (!response.ok) throw new Error("QuickCSS could not be loaded. Reopen it from Kittycord.");
    const state = await response.json();
    document.documentElement.style.colorScheme = state.light ? "light" : "dark";
    let saved = state.css;
    let version = state.version;
    let inFlight = false;
    let conflicted = false;
    let timer;
    const disabledMessage = state.enabled ? "" : "QuickCSS is off in Kittycord. Edits are still saved.";
    const editor = monaco.editor.create(document.getElementById("editor"), {
        model: monaco.editor.createModel(state.css, "css", monaco.Uri.parse("inmemory://kittycord/quickCss.css")),
        theme: state.light ? "vs" : "vs-dark",
        automaticLayout: true,
        colorDecorators: true,
        minimap: { enabled: true },
        lineNumbers: "on",
        scrollBeyondLastLine: false,
        tabSize: 4,
        ariaLabel: "Kittycord QuickCSS editor",
    });

    function diagnostics(issues) {
        const model = editor.getModel();
        monaco.editor.setModelMarkers(model, "equicord", issues.map(([line, message]) => ({
            startLineNumber: line, endLineNumber: line,
            startColumn: model.getLineFirstNonWhitespaceColumn(line) || 1,
            endColumn: model.getLineMaxColumn(line),
            severity: monaco.MarkerSeverity.Warning, message,
        })));
        const first = issues[0];
        report(first ? "Line " + first[0] + ": " + first[1] + (issues.length > 1 ? " (+" + (issues.length - 1) + " more)" : "") : disabledMessage);
    }
    diagnostics(state.issues);
    editor.focus();

    function queue() {
        clearTimeout(timer);
        timer = setTimeout(save, 180);
    }

    async function save() {
        if (inFlight || conflicted) return;
        const css = editor.getValue();
        if (css === saved) return;
        inFlight = true;
        try {
            const response = await fetch("state", {
                method: "PUT",
                headers: { "Content-Type": "text/plain; charset=utf-8", "If-Match": version },
                body: css,
            });
            if (response.status === 409) {
                conflicted = true;
                report("QuickCSS changed elsewhere. Copy your edits before reloading.");
                return;
            }
            if (!response.ok) throw new Error(await response.text());
            const result = await response.json();
            version = result.version;
            saved = css;
            if (editor.getValue() === saved) diagnostics(result.issues);
            if (editor.getValue() !== saved) queue();
        } catch (error) {
            report(error.message || "QuickCSS could not be saved.");
        } finally {
            inFlight = false;
        }
    }

    editor.onDidChangeModelContent(queue);
    editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, save);
    window.addEventListener("beforeunload", event => {
        if (inFlight || editor.getValue() !== saved) event.preventDefault();
    });
}

async function themes() {
    document.title = "Kittycord themes";
    const response = await fetch("options");
    if (!response.ok) throw new Error("Reopen theme settings from Kittycord.");
    const { groups, packs, active } = await response.json();
    const main = document.querySelector("main");
    main.id = "themes";
    main.setAttribute("aria-label", "Theme settings");
    function section(title) {
        const heading = document.createElement("h2");
        heading.textContent = title;
        main.append(heading);
    }
    function control(item, file) {
        const row = document.createElement("label");
        const input = document.createElement(item.choices ? "select" : "input");
        row.append(document.createTextNode(item.label), input);
        if (item.choices) {
            for (const option of item.choices) input.add(new Option(option.label ?? option, option.key ?? option));
        } else {
            input.type = item.kind === "switch" ? "checkbox" : item.kind;
            if (item.range) {
                [input.min, input.max] = item.range;
                input.step = "any";
            }
        }
        function display(value) {
            if (item.kind === "switch") input.checked = value === "1";
            else input.value = value;
        }
        display(item.value);
        const reset = document.createElement("button");
        reset.textContent = "Reset";
        reset.type = "button";
        reset.onclick = () => { display(item.default); input.dispatchEvent(new Event("change")); };
        row.append(reset);
        input.onchange = async () => {
            const value = item.kind === "switch" ? String(Number(input.checked)) : input.value;
            if (!input.reportValidity()) return;
            input.disabled = reset.disabled = true;
            try {
                const result = await fetch("options", {
                    method: "PUT", headers: { "Content-Type": "application/json" },
                    body: JSON.stringify({ file, key: item.key, value }),
                });
                if (!result.ok) throw new Error(await result.text());
                item.value = value;
                report(file ? "" : "Restart Phoenix to refresh cached icons.");
            } catch (error) {
                display(item.value);
                report(error.message);
            } finally {
                input.disabled = reset.disabled = false;
            }
        };
        main.append(row);
    }
    section("Icon packs");
    control({ label: "Pack", value: active || "", default: "", choices: [{ key: "", label: "Default" }, ...packs] });
    const path = document.createElement("p");
    path.textContent = "Install packs in themes/icons/<pack>/manifest.json.";
    main.append(path);
    for (const group of groups) {
        section(group.name);
        for (const item of group.controls) control({ ...item, choices: item.kind === "select" ? item.choices : null }, group.file);
    }
}

(location.hash === "#themes" ? themes() : load()).catch(error => report(error.message));
