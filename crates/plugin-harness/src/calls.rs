//! Which optional [`Platform`](phoenix_runtime::Platform) calls each client
//! has, read from the clients' own `impl Platform` blocks.
//!
//! A call an impl leaves out falls back to the trait's default, which
//! refuses, so the recorder refuses the same ones. A call an impl has but
//! refuses inside its body, for one tweak or when a locator missed, still
//! counts as present here.

use std::collections::BTreeSet;

use syn::{
   Attribute,
   ImplItem,
   Item,
   Meta,
   Token,
   Type,
   punctuated::Punctuated,
};

use crate::recorder::Host;

const MOBILE: &str = include_str!("../../runtime-mobile/src/lib.rs");
const DESKTOP: &str = include_str!("../../runtime-desktop/src/lib.rs");

/// The `Platform` methods `host`'s client implements in `host`'s build.
pub fn of(host: Host) -> Result<BTreeSet<String>, String> {
   let (source, client) = match host {
      Host::Android | Host::Ios => (MOBILE, "Mobile"),
      Host::Linux | Host::Macos | Host::Windows => (DESKTOP, "Desktop"),
   };
   let file = syn::parse_file(source).map_err(|err| format!("{client}'s source: {err}"))?;
   let methods = file
      .items
      .iter()
      .find_map(|item| {
         let Item::Impl(block) = item else {
            return None;
         };
         let (of, _) = block.trait_.as_ref()?;
         let Type::Path(by) = &*block.self_ty else {
            return None;
         };
         (of.is_ident("Platform") && by.path.is_ident(client)).then_some(&block.items)
      })
      .ok_or_else(|| format!("no `impl Platform for {client}` to read {host}'s calls from"))?;

   let mut calls = BTreeSet::new();
   for method in methods {
      let ImplItem::Fn(method) = method else {
         continue;
      };
      if built(&method.attrs, host)? {
         calls.insert(method.sig.ident.to_string());
      }
   }
   Ok(calls)
}

/// Whether every `cfg` in `attrs` holds in `host`'s build.
fn built(attrs: &[Attribute], host: Host) -> Result<bool, String> {
   for attr in attrs.iter().filter(|attr| attr.path().is_ident("cfg")) {
      let condition = attr.parse_args::<Meta>().map_err(|err| err.to_string())?;
      if !holds(&condition, host)? {
         return Ok(false);
      }
   }
   Ok(true)
}

fn holds(condition: &Meta, host: Host) -> Result<bool, String> {
   let (os, arch) = host.names();
   let desktop = matches!(host, Host::Linux | Host::Macos | Host::Windows);
   let unread = || "a Platform method's cfg has a condition this does not read".to_owned();
   match condition {
      // As `crates/platform.rs` sets them.
      Meta::Path(flag) if flag.is_ident("x86_desktop") => Ok(desktop && arch == "x86_64"),
      Meta::Path(flag) if flag.is_ident("arm64_desktop") => Ok(desktop && arch == "aarch64"),
      Meta::NameValue(pair) => {
         let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(value),
            ..
         }) = &pair.value
         else {
            return Err(unread());
         };
         if pair.path.is_ident("target_os") {
            Ok(value.value() == os)
         } else if pair.path.is_ident("target_arch") {
            Ok(value.value() == arch)
         } else {
            Err(unread())
         }
      },
      Meta::List(list) => {
         let inner = list
            .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            .map_err(|err| err.to_string())?
            .iter()
            .map(|inner| holds(inner, host))
            .collect::<Result<Vec<bool>, String>>()?;
         if list.path.is_ident("any") {
            Ok(inner.contains(&true))
         } else if list.path.is_ident("all") {
            Ok(!inner.contains(&false))
         } else if list.path.is_ident("not") && inner.len() == 1 {
            Ok(!inner[0])
         } else {
            Err(unread())
         }
      },
      Meta::Path(_) => Err(unread()),
   }
}
