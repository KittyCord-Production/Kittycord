//! `plugin-pack wit-check <released wit> <wit>` fails when `<wit>` changes or
//! drops anything `<released wit>` has. A plugin links only when every
//! function it imports keeps its exact type, so the interface may only grow.

use std::{
   mem::discriminant,
   path::Path,
};

use misstep::{
   bail,
   report,
};
use wit_parser::{
   Function,
   Handle,
   PackageId,
   Resolve,
   Type,
   TypeDefKind,
   TypeId,
   WorldKey,
};

pub fn run(released: &Path, current: &Path) -> misstep::Result<()> {
   let load = |dir: &Path| -> misstep::Result<(Resolve, PackageId)> {
      let mut resolve = Resolve::default();
      let (package, _) = resolve
         .push_dir(dir)
         .map_err(|err| report!("{}: {err:#}", dir.display()))?;
      Ok((resolve, package))
   };
   let (old, old_package) = load(released)?;
   let (new, new_package) = load(current)?;
   let pair = Pair {
      old: &old,
      new: &new,
   };
   let mut broken = Vec::new();
   // Components import qualified names like `sunbird:plugin/host@0.1.0`.
   let (old_name, new_name) = (&old.packages[old_package].name, &new.packages[new_package].name);
   if old_name != new_name {
      broken.push(format!("package {old_name} is now {new_name}"));
   }
   for (world, &old_id) in &old.packages[old_package].worlds {
      let Some(&new_id) = new.packages[new_package].worlds.get(world) else {
         broken.push(format!("world {world} is gone"));
         continue;
      };
      let imports = new.worlds[new_id]
         .imports
         .keys()
         .map(|key| new.name_world_key(key))
         .collect::<Vec<_>>();
      for key in old.worlds[old_id].imports.keys() {
         let import = old.name_world_key(key);
         if !imports.contains(&import) {
            broken.push(format!("world {world} no longer imports {import}"));
         }
      }
   }
   // A component must provide every function of an interface it exports, so
   // those interfaces may not grow either.
   let exported = new.packages[new_package]
      .worlds
      .values()
      .flat_map(|&world| new.worlds[world].exports.keys())
      .filter_map(|key| {
         match key {
            WorldKey::Interface(id) => new.interfaces[*id].name.clone(),
            WorldKey::Name(_) => None,
         }
      })
      .collect::<Vec<_>>();
   for (name, &old_id) in &old.packages[old_package].interfaces {
      let Some(&new_id) = new.packages[new_package].interfaces.get(name) else {
         broken.push(format!("interface {name} is gone"));
         continue;
      };
      let (before, after) = (&old.interfaces[old_id], &new.interfaces[new_id]);
      for (item, &ty) in &before.types {
         match after.types.get(item) {
            Some(&now) if pair.same_id(ty, now) => {},
            Some(_) => broken.push(format!("{name}.{item} changed")),
            None => broken.push(format!("{name}.{item} is gone")),
         }
      }
      for (item, function) in &before.functions {
         match after.functions.get(item) {
            Some(now) if pair.same_function(function, now) => {},
            Some(_) => broken.push(format!("{name}.{item} changed")),
            None => broken.push(format!("{name}.{item} is gone")),
         }
      }
      if exported.contains(name) {
         for item in after.functions.keys().filter(|item| !before.functions.contains_key(*item)) {
            broken.push(format!("{name}.{item} is new in an interface plugins export"));
         }
      }
   }
   if broken.is_empty() {
      return Ok(());
   }
   bail!(
      "plugins built against {} would stop loading:\n  {}",
      released.display(),
      broken.join("\n  ")
   )
}

/// The released and current interfaces, compared structurally since their
/// type ids index different arenas.
struct Pair<'a> {
   old: &'a Resolve,
   new: &'a Resolve,
}

impl Pair<'_> {
   fn same_function(&self, old: &Function, new: &Function) -> bool {
      discriminant(&old.kind) == discriminant(&new.kind)
         && old.params.len() == new.params.len()
         && old
            .params
            .iter()
            .zip(&new.params)
            .all(|(old, new)| old.name == new.name && self.same(old.ty, new.ty))
         && self.same_option(old.result, new.result)
   }

   fn same_option(&self, old: Option<Type>, new: Option<Type>) -> bool {
      match (old, new) {
         (Some(old), Some(new)) => self.same(old, new),
         (None, None) => true,
         _ => false,
      }
   }

   fn same(&self, old: Type, new: Type) -> bool {
      match (old, new) {
         (Type::Id(old), Type::Id(new)) => self.same_id(old, new),
         (Type::Id(_), _) | (_, Type::Id(_)) => false,
         (old, new) => old == new,
      }
   }

   fn same_id(&self, old: TypeId, new: TypeId) -> bool {
      let (before, after) = (&self.old.types[old], &self.new.types[new]);
      if before.name != after.name {
         return false;
      }
      match (&before.kind, &after.kind) {
         (TypeDefKind::Record(old), TypeDefKind::Record(new)) => {
            old.fields.len() == new.fields.len()
               && old
                  .fields
                  .iter()
                  .zip(&new.fields)
                  .all(|(old, new)| old.name == new.name && self.same(old.ty, new.ty))
         },
         (TypeDefKind::Resource, TypeDefKind::Resource) => true,
         (TypeDefKind::Handle(Handle::Own(old)), TypeDefKind::Handle(Handle::Own(new)))
         | (TypeDefKind::Handle(Handle::Borrow(old)), TypeDefKind::Handle(Handle::Borrow(new))) => {
            self.same_id(*old, *new)
         },
         (TypeDefKind::Flags(old), TypeDefKind::Flags(new)) => {
            old.flags.iter().map(|flag| &flag.name).eq(new.flags.iter().map(|flag| &flag.name))
         },
         (TypeDefKind::Tuple(old), TypeDefKind::Tuple(new)) => {
            old.types.len() == new.types.len()
               && old.types.iter().zip(&new.types).all(|(&old, &new)| self.same(old, new))
         },
         (TypeDefKind::Variant(old), TypeDefKind::Variant(new)) => {
            old.cases.len() == new.cases.len()
               && old
                  .cases
                  .iter()
                  .zip(&new.cases)
                  .all(|(old, new)| old.name == new.name && self.same_option(old.ty, new.ty))
         },
         (TypeDefKind::Enum(old), TypeDefKind::Enum(new)) => {
            old.cases.iter().map(|case| &case.name).eq(new.cases.iter().map(|case| &case.name))
         },
         (TypeDefKind::Result(old), TypeDefKind::Result(new)) => {
            self.same_option(old.ok, new.ok) && self.same_option(old.err, new.err)
         },
         (TypeDefKind::Option(old), TypeDefKind::Option(new))
         | (TypeDefKind::List(old), TypeDefKind::List(new))
         | (TypeDefKind::Type(old), TypeDefKind::Type(new)) => self.same(*old, *new),
         (TypeDefKind::Map(old_key, old), TypeDefKind::Map(new_key, new)) => {
            self.same(*old_key, *new_key) && self.same(*old, *new)
         },
         (TypeDefKind::FixedLengthList(old, old_len), TypeDefKind::FixedLengthList(new, new_len)) => {
            old_len == new_len && self.same(*old, *new)
         },
         (TypeDefKind::Future(old), TypeDefKind::Future(new))
         | (TypeDefKind::Stream(old), TypeDefKind::Stream(new)) => self.same_option(*old, *new),
         _ => false,
      }
   }
}
