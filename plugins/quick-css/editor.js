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

    report(disabledMessage);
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
            version = await response.text();
            saved = css;
            report(disabledMessage);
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

load().catch(error => report(error.message));
