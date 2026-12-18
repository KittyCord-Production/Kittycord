pub mod backup_restore;
pub mod changelog;
pub mod cloud;
pub mod equicord;
pub mod plugin_page;
pub mod plugins;
mod quick_css;
pub mod startup_timings;
pub mod themes;
pub mod updater;

const REPO_URL: &str = env!("CARGO_PKG_REPOSITORY");
const MOST_LOG_IDS: usize = 2048;
const MOST_LOG_ID_BYTES: usize = 256 << 10;
/// Ids and link targets of commits and changelog entries, kept apart from the shared gpui ids.
static LOG_IDS: crate::utils::intern::Interner =
    crate::utils::intern::Interner::new("changelog and updater ids", MOST_LOG_IDS, MOST_LOG_ID_BYTES);

// Writes a tab's own state file under settings/, whole or not at all. The
// caller holds its file's lock from its read to here.
fn store(name: &str, state: &serde_json::Value) -> std::io::Result<()> {
    let dir = crate::home().join("settings");
    let staged = dir.join(format!("{name}.tmp"));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(&staged, state.to_string())?;
    std::fs::rename(&staged, dir.join(name))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn the_repository_url_is_the_equicord_2_repository() {
        assert_eq!(super::REPO_URL, "https://github.com/KittyCord-Production/Kittycord");
    }

    #[test]
    fn a_state_file_that_cannot_be_written_keeps_its_old_content() {
        let _lock = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let home = std::env::temp_dir().join(format!("eq-state-test-{}", std::process::id()));
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe { std::env::set_var("KITTYCORD_HOME", &home) };
        let _ = std::fs::remove_dir_all(&home);
        let file = home.join("settings").join("made-up.json");

        super::store("made-up.json", &json!({ "written": 1 })).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"written":1}"#);
        assert!(!home.join("settings").join("made-up.json.tmp").exists());

        std::fs::create_dir_all(home.join("settings").join("made-up.json.tmp")).unwrap();
        assert!(super::store("made-up.json", &json!({ "written": 2 })).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"written":1}"#);
        let _ = std::fs::remove_dir_all(&home);
    }
}
