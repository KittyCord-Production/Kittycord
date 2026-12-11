//! The host side of `sunbird:plugin/json`: the same paths into a parsed
//! document the entity views use, so plugins read any JSON without shipping a
//! parser.

use std::borrow::Cow;

use serde_json::Value as Json;
use wasmtime::component::Resource;

use crate::wasm::{
   Guest,
   bindings::sunbird::plugin::json::{
      Host,
      HostValue,
      Kind,
   },
   entities::{
      Doc,
      Entity,
      Lease,
      Step,
      snowflake,
   },
};

impl Guest {
   fn scalar<R>(
      &self,
      value: &Resource<Entity>,
      read: impl FnOnce(&Json) -> Option<R>,
   ) -> Option<R> {
      self.table.get(value).ok()?.read(read)
   }
}

impl Host for Guest {}

impl HostValue for Guest {
   fn parse(&mut self, text: String) -> Option<Resource<Entity>> {
      let parsed = serde_json::from_str::<Json>(&text).ok()?;
      self.give_one(Some(Lease::new(&Doc::shared(parsed), true).root()))
   }

   fn kind(&mut self, value: Resource<Entity>) -> Kind {
      self
         .scalar(&value, |json| {
            Some(match json {
               Json::Null => Kind::Null,
               Json::Bool(_) => Kind::Boolean,
               Json::Number(_) => Kind::Number,
               Json::String(_) => Kind::Text,
               Json::Array(_) => Kind::Array,
               Json::Object(_) => Kind::Object,
            })
         })
         .unwrap_or(Kind::Null)
   }

   fn get(&mut self, value: Resource<Entity>, key: String) -> Option<Resource<Entity>> {
      let child = self
         .table
         .get(&value)
         .ok()
         .and_then(|value| value.existing(Step::Key(Cow::Owned(key))));
      self.give_one(child)
   }

   fn fields(
      &mut self,
      value: Resource<Entity>,
      keys: Vec<String>,
   ) -> Vec<Option<Resource<Entity>>> {
      let parent = self.table.get(&value).ok().cloned();
      keys
         .into_iter()
         .map(|key| {
            let child = parent
               .as_ref()
               .and_then(|parent| parent.existing(Step::Key(Cow::Owned(key))));
            self.give_one(child)
         })
         .collect()
   }

   fn items(&mut self, value: Resource<Entity>) -> Vec<Resource<Entity>> {
      let items = self.table.get(&value).map_or_else(
         |_| Vec::new(),
         |value| {
            let count = value
               .read(|json| json.as_array().map(Vec::len))
               .unwrap_or(0);
            (0..count)
               .map(|index| value.child(Step::Index(index)))
               .collect()
         },
      );
      self.give(items)
   }

   fn entries(&mut self, value: Resource<Entity>) -> Vec<(String, Resource<Entity>)> {
      let entries = self.table.get(&value).map_or_else(
         |_| Vec::new(),
         |value| {
            value
               .read(|json| Some(json.as_object()?.keys().cloned().collect::<Vec<_>>()))
               .unwrap_or_default()
               .into_iter()
               .map(|key| {
                  let child = value.child(Step::Key(Cow::Owned(key.clone())));
                  (key, child)
               })
               .collect::<Vec<_>>()
         },
      );
      entries
         .into_iter()
         .filter_map(|(key, child)| Some((key, self.table.push(child).ok()?)))
         .collect()
   }

   fn boolean(&mut self, value: Resource<Entity>) -> Option<bool> {
      self.scalar(&value, Json::as_bool)
   }

   fn number(&mut self, value: Resource<Entity>) -> Option<f64> {
      self.scalar(&value, Json::as_f64)
   }

   fn integer(&mut self, value: Resource<Entity>) -> Option<i64> {
      self.scalar(&value, |json| {
         match json {
            Json::String(text) => text.parse().ok(),
            _ => json.as_i64(),
         }
      })
   }

   fn unsigned(&mut self, value: Resource<Entity>) -> Option<u64> {
      self.scalar(&value, snowflake)
   }

   fn text(&mut self, value: Resource<Entity>) -> Option<String> {
      self.scalar(&value, |json| json.as_str().map(str::to_owned))
   }

   fn to_pretty_text(&mut self, value: Resource<Entity>) -> String {
      self
         .scalar(&value, |json| serde_json::to_string_pretty(json).ok())
         .unwrap_or_default()
   }

   fn to_text(&mut self, value: Resource<Entity>) -> String {
      self
         .scalar(&value, |json| Some(json.to_string()))
         .unwrap_or_default()
   }

   fn set(&mut self, value: Resource<Entity>, key: String, json: String) -> bool {
      let Ok(parsed) = serde_json::from_str::<Json>(&json) else {
         return false;
      };
      self.table.get(&value).is_ok_and(|value| {
         value
            .edit(|object| {
               object.insert(key, parsed);
            })
            .is_ok()
      })
   }

   fn remove(&mut self, value: Resource<Entity>, key: String) -> bool {
      self.table.get(&value).is_ok_and(|value| {
         value
            .edit_value(|json| json.as_object_mut()?.remove(&key))
            .is_ok()
      })
   }

   fn remove_deep(
      &mut self,
      value: Resource<Entity>,
      keys: Vec<String>,
      keep: Option<u64>,
   ) -> bool {
      let Ok(value) = self.table.get(&value) else {
         return false;
      };
      value
         .edit_value(|json| remove_deep(json, &keys, keep, None).then_some(true))
         .unwrap_or(false)
   }

   fn drop(&mut self, value: Resource<Entity>) -> wasmtime::Result<()> {
      self.table.delete(value)?;
      Ok(())
   }
}

/// Walks `json` once, removing `keys` from every object whose owner is not
/// `keep`. An object's owner is its `user.id`, else its `id`, else `parent`.
fn remove_deep(json: &mut Json, keys: &[String], keep: Option<u64>, parent: Option<u64>) -> bool {
   match json {
      Json::Array(items) => {
         items.iter_mut().fold(false, |removed, item| {
            remove_deep(item, keys, keep, parent) | removed
         })
      },
      Json::Object(object) => {
         let owner = object
            .get("user")
            .and_then(|user| user.get("id"))
            .or_else(|| object.get("id"))
            .and_then(snowflake)
            .or(parent);
         let mut removed = false;
         if keep.is_none() || owner != keep {
            for key in keys {
               removed |= object.remove(key).is_some();
            }
         }
         object.values_mut().fold(removed, |removed, child| {
            remove_deep(child, keys, keep, owner) | removed
         })
      },
      _ => false,
   }
}
