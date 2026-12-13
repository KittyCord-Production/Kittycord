pub fn pad(id: u64) -> String {
    format!("{id:020}")
}

pub fn unpad(key: &str) -> u64 {
    key.trim_start_matches('0').parse().unwrap_or(0)
}

pub fn has_role(roles: &[u64], role_id: u64) -> bool {
    roles.contains(&role_id)
}

pub fn title(role_name: &str, count: usize) -> String {
    if count == 1 {
        format!("{role_name} has 1 member in cache")
    } else {
        format!("{role_name} has {count} members in cache")
    }
}

pub fn empty_text() -> &'static str {
    "No cached members with this role were found. Scroll the member list or open more of this server to cache more people."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pads_and_unpads() {
        assert_eq!(pad(42), "00000000000000000042");
        assert_eq!(unpad("00000000000000000042"), 42);
        assert_eq!(unpad(&pad(123456789012345678)), 123456789012345678);
    }

    #[test]
    fn checks_role() {
        assert!(has_role(&[1, 2, 3], 2));
        assert!(!has_role(&[1, 2, 3], 4));
    }

    #[test]
    fn titles() {
        assert_eq!(title("Mods", 1), "Mods has 1 member in cache");
        assert_eq!(title("Mods", 5), "Mods has 5 members in cache");
    }
}
