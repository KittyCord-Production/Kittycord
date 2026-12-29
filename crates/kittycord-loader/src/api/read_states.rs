use std::collections::HashMap;

use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct ReadStates(HashMap<u64, ChannelReadState>);

#[derive(Default)]
struct ChannelReadState {
    guild: Option<u64>,
    latest: u64,
    acked: u64,
    mentions: bool,
    eligible: Option<bool>,
    joined: Option<bool>,
    archived: bool,
    thread_only: bool,
    live: bool,
}

impl ChannelReadState {
    fn needs_ack(&self, target: u64) -> bool {
        self.eligible == Some(true)
            && !self.archived
            && target > 0
            && target <= self.latest.max(self.acked)
            && (target > self.acked || (target == self.acked && self.mentions && self.latest <= target))
    }
}

fn id(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok().filter(|&id| id != 0)
}

impl ReadStates {
    pub(super) fn ready(&mut self, data: &Value) {
        self.0.clear();
        let entries = data["read_state"]
            .as_array()
            .or_else(|| data["read_state"]["entries"].as_array());
        for entry in entries.into_iter().flatten() {
            if entry["read_state_type"].as_u64().unwrap_or(0) == 0
                && let Some(channel) = id(&entry["id"])
            {
                let state = self.0.entry(channel).or_default();
                state.acked = id(&entry["last_message_id"])
                    .or_else(|| id(&entry["last_acked_id"]))
                    .unwrap_or(0);
                state.mentions = entry["mention_count"].as_u64().unwrap_or(0) > 0;
            }
        }
    }

    pub(super) fn channel(&mut self, data: &Value, guild: Option<&str>) {
        let Some(channel) = id(&data["id"]) else { return };
        let state = self.0.entry(channel).or_default();
        state.guild = guild.and_then(|id| id.parse().ok()).or(state.guild);
        match data["type"].as_u64() {
            Some(10..=12) => {
                if let Some(member) = data.get("member") {
                    state.eligible = Some(member.is_object());
                    state.joined = state.eligible;
                } else {
                    state.eligible.get_or_insert(false);
                }
                if let Some(archived) = data["thread_metadata"]["archived"].as_bool() {
                    state.archived = archived;
                }
            }
            Some(kind) => {
                state.eligible = Some(matches!(kind, 0..=3 | 5 | 13 | 15 | 16));
                state.thread_only = matches!(kind, 15 | 16);
            }
            None => {}
        }
        if let Some(latest) = id(&data["last_message_id"]) {
            state.latest = state.latest.max(latest);
        }
    }

    pub(super) fn joined_thread(&mut self, value: &Value, joined: bool) {
        if let Some(channel) = id(value) {
            let state = self.0.entry(channel).or_default();
            state.eligible = Some(joined);
            state.joined = Some(joined);
        }
    }

    /// Whether the user follows this open thread, or `None` when the gateway has not said.
    pub(super) fn follows(&self, thread: &str) -> Option<bool> {
        let state = self.0.get(&thread.parse().ok()?)?;
        if state.archived { Some(false) } else { state.joined }
    }

    pub(super) fn channel_updates(&mut self, guild: &str, updates: &Value) {
        let guild = guild.parse().ok();
        for update in updates.as_array().into_iter().flatten() {
            if let (Some(channel), Some(latest)) = (id(&update["id"]), id(&update["last_message_id"])) {
                let state = self.0.entry(channel).or_default();
                state.guild = guild.or(state.guild);
                state.latest = state.latest.max(latest);
                state.eligible.get_or_insert(true);
            }
        }
    }

    pub(super) fn thread_created(&mut self, data: &Value, own: bool) {
        if data["newly_created"].as_bool() == Some(true)
            && let (Some(parent), Some(thread)) = (id(&data["parent_id"]), id(&data["id"]))
            && let Some(state) = self.0.get_mut(&parent).filter(|state| state.thread_only)
        {
            state.latest = state.latest.max(thread);
            if own && thread >= state.acked {
                state.acked = thread;
                state.mentions = false;
            }
        }
    }

    pub(super) fn remove(&mut self, channel: &str) {
        if let Ok(channel) = channel.parse() {
            self.0.remove(&channel);
        }
    }

    pub(super) fn remove_guild(&mut self, guild: &str) {
        if let Ok(guild) = guild.parse() {
            self.0.retain(|_, state| state.guild != Some(guild));
        }
    }

    pub(super) fn message(&mut self, data: &Value, own_message: bool) {
        if let (Some(channel), Some(message)) = (id(&data["channel_id"]), id(&data["id"]))
            && let Some(state) = self.0.get_mut(&channel)
        {
            state.live = true;
            state.latest = state.latest.max(message);
            if own_message && message >= state.acked {
                state.acked = message;
                state.mentions = false;
            }
        }
    }

    pub(super) fn ack(&mut self, data: &Value) {
        if data["ack_type"]
            .as_u64()
            .or_else(|| data["read_state_type"].as_u64())
            .unwrap_or(0)
            == 0
            && let (Some(channel), Some(message)) = (id(&data["channel_id"]), id(&data["message_id"]))
        {
            let state = self.0.entry(channel).or_default();
            if message >= state.acked || data["manual"].as_bool() == Some(true) {
                state.acked = message;
                if let Some(mentions) = data["mention_count"].as_u64() {
                    state.mentions = mentions > 0;
                }
            }
        }
    }

    pub(super) fn cached(user: u64) -> Option<Vec<[u64; 5]>> {
        crate::sqlite::Db::cache(user)?.rows(
            c"WITH guilds AS MATERIALIZED (
                SELECT substr(k, 22) AS channel, substr(k, 1, 20) AS guild FROM channels
            )
            SELECT k,
            json_extract(CAST(v AS TEXT), '$.last_message_id'),
            json_extract(CAST(v AS TEXT), '$.ack_message_id'),
            json_extract(CAST(v AS TEXT), '$.mention_count'),
            guild FROM read_states LEFT JOIN guilds ON channel = k",
        )
    }

    pub(super) fn merge_cache(&mut self, rows: Vec<[u64; 5]>) {
        if rows.is_empty() {
            return;
        }
        // A partial READY includes old last-message IDs even for inaccessible channels.
        for state in self.0.values_mut() {
            if state.acked == 0 && !state.live && !state.mentions {
                state.latest = 0;
            }
        }
        for [channel, latest, acked, mentions, guild] in rows {
            let state = self.0.entry(channel).or_default();
            state.guild = state.guild.or((guild != 0).then_some(guild));
            state.eligible.get_or_insert(true);
            state.latest = state.latest.max(latest);
            if acked >= state.acked {
                state.acked = acked;
                state.mentions = mentions > 0;
            }
        }
    }

    pub(super) fn unread(&self, batch: &str) -> String {
        let unread = if batch.is_empty() {
            self.0
                .iter()
                .filter_map(|(channel, state)| {
                    let target = state.latest.max(state.acked);
                    state.needs_ack(target).then(|| {
                        json!({
                            "channel_id": channel.to_string(),
                            "message_id": target.to_string(),
                            "guild_id": state.guild.map(|guild| guild.to_string()),
                        })
                    })
                })
                .collect()
        } else {
            let mut batch: Vec<Value> = serde_json::from_str(batch).unwrap_or_default();
            batch.retain(|ack| {
                let (Some(channel), Some(target)) = (id(&ack["channel_id"]), id(&ack["message_id"])) else {
                    return false;
                };
                self.0.get(&channel).is_some_and(|state| state.needs_ack(target))
            });
            batch
        };
        serde_json::to_string(&unread).unwrap_or_else(|_| "[]".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_channels_keep_their_guild_after_a_partial_ready() {
        let mut states = ReadStates::default();
        states.ready(&json!({ "read_state": { "entries": [], "partial": true } }));
        states.merge_cache(vec![[11, 15, 10, 0, 90], [12, 16, 10, 0, 0], [13, 10, 10, 0, 90]]);

        let mut unread: Vec<Value> = serde_json::from_str(&states.unread("")).unwrap();
        unread.sort_by_key(|ack| id(&ack["channel_id"]));
        assert_eq!(
            unread,
            [
                json!({ "channel_id": "11", "message_id": "15", "guild_id": "90" }),
                json!({ "channel_id": "12", "message_id": "16", "guild_id": null }),
            ]
        );
    }
}
