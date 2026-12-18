use crate::plugins::{Dev, Plugin, define_plugin};

pub static PLUGIN: Plugin = define_plugin! {
    name: "BadgeAPI",
    description: "API to add badges to users.",
    authors: &[
        Dev { name: "Megumin", id: 545581357812678656 },
        Dev { name: "V", id: 343383572805058560 },
        Dev { name: "sunnie", id: 406028027768733696 },
        Dev { name: "kaxtusik", id: 549599621056561152 },
    ],
    required: true,
    #[cfg(windows)]
    toolbox_actions: &[crate::plugins::ToolboxAction { label: "Refetch Badges", run: crate::plugin_api::badges::recognition::refetch }],
};
