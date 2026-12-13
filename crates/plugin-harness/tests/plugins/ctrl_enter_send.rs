use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(sends_on_ctrl_enter_and_leaves_enter_a_new_line, |app| {
   assert_eq!(app.tweaks(), [Tweak::CtrlEnterSend]);
});
