use super::{Engine, TASK_LIMIT};
use serde_json::{Value, json};
use std::time::Instant;

#[cfg(windows)]
impl Engine {
    pub(super) fn toolbox(&mut self, index: usize, label: Option<&str>) {
        let loaded = &self.loaded[index];
        let Some(worker) = &loaded.worker else { return };
        if !worker.before_events.iter().any(|key| key == "equicord:toolbox") {
            return;
        }
        let name = loaded.source.name.clone();
        if !crate::api::settings_model::get_or(
            &format!("stardust.grants.{name}.host.extension"),
            !loaded.source.userplugin,
        ) {
            return;
        }
        let Some(owner) = crate::plugins::all().into_iter().find(|p| p.name == name) else {
            return;
        };
        let Some(Value::Array(actions)) = self.deliver(
            &name,
            "equicord:toolbox",
            json!({"label":label}),
            Some(Instant::now() + TASK_LIMIT),
        ) else {
            return;
        };
        let labels: std::sync::Arc<[&'static str]> = actions
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.trim().is_empty() && s.len() <= 256)
            .take(128)
            .filter_map(|s| crate::components::gpui::interned(s).ok())
            .collect();
        let mut toolbox = super::super::TOOLBOX.lock().unwrap_or_else(|e| e.into_inner());
        if toolbox.get(owner.name).map_or(&[][..], |a| &a.labels[..]) == &labels[..] {
            return;
        }
        if labels.is_empty() {
            toolbox.remove(owner.name);
        } else {
            toolbox.insert(owner.name, super::super::ToolboxActions { owner, labels });
        }
        drop(toolbox);
        let _ = crate::plugin_api::notifications::on_app(crate::components::gpui::Gpui::notify_current_view);
    }
}

#[cfg(any(
    all(any(windows, target_os = "linux"), target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
pub(super) mod surface {
    use super::*;
    use crate::plugin_api::surface_classes::{self, FocusTarget, PointerTarget, SurfaceEvent};

    pub(in super::super) fn target(value: PointerTarget) -> Value {
        let snapshot = |node: &PointerTarget| json!({"id":node.id.to_string(),"surface":node.surface,"nativeId":node.native_id,"bounds":node.bounds});
        let mut data = snapshot(&value);
        data["parents"] = Value::Array(value.ancestors().map(snapshot).collect());
        data
    }

    pub(in super::super) fn focus(value: FocusTarget) -> Value {
        let [generation, index] = value.key;
        value
            .element
            .map(target)
            .unwrap_or_else(|| json!({"id":format!("focus:{generation}:{index}")}))
    }

    impl Engine {
        pub(in super::super) fn surface_event(
            &mut self,
            surface: &str,
            element: u64,
            event: SurfaceEvent,
            mut data: Value,
            mut flags: u8,
            deadline: Option<Instant>,
        ) -> u8 {
            data["element"] = json!(element.to_string());
            data["property"] = json!(event.property());
            data["type"] = json!(event.name());
            data["cancelable"] = json!(deadline.is_some());
            for (owner, provider) in surface_classes::event_providers(surface, event) {
                data["provider"] = json!(provider);
                data["flags"] = json!(flags);
                if let Some(value) = self.deliver(
                    &owner,
                    "equicord:surface-pointer",
                    data.clone(),
                    Some(deadline.unwrap_or_else(|| Instant::now() + TASK_LIMIT)),
                ) {
                    flags |= (value.as_u64().unwrap_or(0) as u8) & 3;
                }
            }
            flags
        }
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
#[test]
#[ignore = "requires a built worker and scratch profile"]
fn toolbox_and_surface_callbacks() {
    use super::super::{Task, toolbox_labels};
    use crate::api::{gateway, settings_model};
    use crate::plugin_api::surface_classes::{FocusTarget, SurfaceEvent};
    assert!(crate::home().starts_with(std::path::PathBuf::from(env!("STARDUST_DIR")).join("target")));
    let mut engine = Engine {
        executable: std::env::var_os("STARDUST_TEST_WORKER").unwrap().into(),
        loaded: Vec::new(),
        owner: gateway::Owner::new(),
        subscriptions: Vec::new(),
    };
    let key = "stardust.grants.StarUiTest.host.surface";
    settings_model::write_quiet(key, Some(json!(true)));
    let source = super::super::parse(r#"// @name StarUiTest
// @enabled true
let clicked = false, mounted, focus, refresh = 0;
function ref(node) { mounted = node; }
definePlugin({
    toolboxActions() { return clicked ? {Reset(){clicked=false}} : {Run(){clicked=true}}; },
    start() {
        equicord.SurfaceClasses.addSurfacePropsProvider("base", () => {
            refresh++;
            return {ref, onFocusCapture(e) {
                focus = [e.focusVisible, e.currentTarget === mounted, e.relatedTarget.id, mounted.getBoundingClientRect().right];
            }};
        });
    },
    gatewayBefore:{STATE(){return [clicked, refresh, focus, mounted === null]}}
});
"#,false).unwrap();
    engine.load(source);
    let plugin = crate::plugins::all()
        .into_iter()
        .find(|p| p.name == "StarUiTest")
        .unwrap();
    assert_eq!(&*toolbox_labels(plugin), ["Run"]);
    engine.handle(Task::ToolboxClick {
        owner: plugin,
        label: "Run",
    });
    engine.handle(Task::ToolboxRefresh);
    assert_eq!(&*toolbox_labels(plugin), ["Reset"]);
    engine.handle(Task::ToolboxClick {
        owner: plugin,
        label: "Run",
    });
    engine.handle(Task::RefreshSurface {
        owner: "other".into(),
        surface: "base".into(),
    });
    engine.handle(Task::SurfaceFrame {
        window: 8,
        elements: r#"[{"id":"12","surface":"base","bounds":[10,10,20,30],"nativeId":"workspace"}]"#.into(),
    });
    engine.handle(Task::SurfaceFocus {
        path: vec![(12, "base")],
        event: SurfaceEvent::Focus,
        target: FocusTarget {
            key: [3, 4],
            element: None,
            focus_visible: true,
        },
        related: Some(FocusTarget {
            key: [5, 6],
            element: None,
            focus_visible: false,
        }),
    });
    engine.handle(Task::SurfaceFrame {
        window: 8,
        elements: "[]".into(),
    });
    let result = engine.deliver("StarUiTest", "STATE", json!({}), Some(Instant::now() + TASK_LIMIT));
    assert_eq!(result, Some(json!([true, 2, [true, true, "focus:5:6", 30], true])));
    drop(engine);
    assert!(toolbox_labels(plugin).is_empty());
    settings_model::write_quiet(key, None);
}
