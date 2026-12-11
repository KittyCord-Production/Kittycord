//! `#[derive(FromJson)]` and `#[derive(ToJson)]`: typed structs and unit enums
//! read from the host's parsed JSON and written as JSON text, so a plugin
//! ships no JSON parser.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{
   Data,
   DeriveInput,
   Fields,
   LitStr,
};

/// A field's or variant's `#[json(..)]` options.
#[derive(Default)]
struct Options {
   rename:       Option<LitStr>,
   default:      bool,
   skip_if_none: bool,
}

impl Options {
   fn parse(attrs: &[syn::Attribute]) -> syn::Result<Self> {
      let mut options = Self::default();
      for attr in attrs.iter().filter(|attr| attr.path().is_ident("json")) {
         attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") {
               options.rename = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("default") {
               options.default = true;
            } else if meta.path.is_ident("skip_if_none") {
               options.skip_if_none = true;
            } else {
               return Err(meta.error("expected `rename`, `default` or `skip_if_none`"));
            }
            Ok(())
         })?;
      }
      Ok(options)
   }

   fn key(&self, ident: &syn::Ident) -> String {
      self
         .rename
         .as_ref()
         .map_or_else(|| ident.to_string(), LitStr::value)
   }
}

/// Each named field with its options, or each unit variant with its options.
enum Shape<'input> {
   Struct(Vec<(&'input syn::Field, Options)>),
   Enum(Vec<(&'input syn::Variant, Options)>),
}

impl<'input> Shape<'input> {
   fn of(input: &'input DeriveInput) -> syn::Result<Self> {
      match &input.data {
         Data::Struct(data) => {
            let Fields::Named(fields) = &data.fields else {
               return Err(syn::Error::new_spanned(
                  &input.ident,
                  "JSON derives take structs with named fields",
               ));
            };
            fields
               .named
               .iter()
               .map(|field| Ok((field, Options::parse(&field.attrs)?)))
               .collect::<syn::Result<_>>()
               .map(Self::Struct)
         },
         Data::Enum(data) => {
            data
               .variants
               .iter()
               .map(|variant| {
                  if !variant.fields.is_empty() {
                     return Err(syn::Error::new_spanned(
                        variant,
                        "JSON derives take enums of unit variants, written as strings",
                     ));
                  }
                  Ok((variant, Options::parse(&variant.attrs)?))
               })
               .collect::<syn::Result<_>>()
               .map(Self::Enum)
         },
         Data::Union(_) => Err(syn::Error::new_spanned(&input.ident, "JSON derives take no unions")),
      }
   }
}

pub fn derive_from_json(input: &DeriveInput) -> syn::Result<TokenStream> {
   let ty = &input.ident;
   let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
   let body = match Shape::of(input)? {
      Shape::Struct(fields) => {
         let keys = fields
            .iter()
            .map(|(field, options)| options.key(field.ident.as_ref().expect("named field")))
            .collect::<Vec<_>>();
         let reads = fields.iter().map(|(field, options)| {
            let ident = &field.ident;
            let ty = &field.ty;
            if options.default {
               quote! {
                  #ident: fields
                     .next()
                     .flatten()
                     .and_then(<#ty as crate::FromJson>::from_json)
                     .unwrap_or_default()
               }
            } else {
               quote!(#ident: <#ty as crate::FromJson>::from_field(fields.next().flatten())?)
            }
         });
         quote! {
            let mut fields = value
               .fields(&[#(#keys.to_owned()),*])
               .into_iter();
            Some(Self { #(#reads,)* })
         }
      },
      Shape::Enum(variants) => {
         let names = variants
            .iter()
            .map(|(variant, options)| options.key(&variant.ident));
         let idents = variants.iter().map(|(variant, _)| &variant.ident);
         quote! {
            match value.text()?.as_str() {
               #(#names => Some(Self::#idents),)*
               _ => None,
            }
         }
      },
   };
   Ok(quote! {
      impl #impl_generics crate::FromJson for #ty #ty_generics #where_clause {
         fn from_json(value: crate::sunbird::plugin::json::Value) -> Option<Self> {
            #body
         }
      }
   })
}

pub fn derive_to_json(input: &DeriveInput) -> syn::Result<TokenStream> {
   let ty = &input.ident;
   let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
   let body = match Shape::of(input)? {
      Shape::Struct(fields) => {
         let writes = fields.iter().map(|(field, options)| {
            let ident = &field.ident;
            let key = format!("\"{}\":", options.key(ident.as_ref().expect("named field")));
            let write = quote! {
               if !first {
                  out.push(',');
               }
               first = false;
               out.push_str(#key);
               crate::ToJson::write_json(&self.#ident, out);
            };
            if options.skip_if_none {
               quote! {
                  if self.#ident.is_some() {
                     #write
                  }
               }
            } else {
               write
            }
         });
         quote! {
            let mut first = true;
            out.push('{');
            #(#writes)*
            let _ = first;
            out.push('}');
         }
      },
      Shape::Enum(variants) => {
         let names = variants
            .iter()
            .map(|(variant, options)| format!("\"{}\"", options.key(&variant.ident)));
         let idents = variants.iter().map(|(variant, _)| &variant.ident);
         quote! {
            out.push_str(match self {
               #(Self::#idents => #names,)*
            });
         }
      },
   };
   Ok(quote! {
      impl #impl_generics crate::ToJson for #ty #ty_generics #where_clause {
         fn write_json(&self, out: &mut String) {
            #body
         }
      }
   })
}

/// The traits and their impls for std types, emitted once into each plugin.
#[expect(clippy::too_many_lines, reason = "one template of std impls every plugin gets")]
pub fn traits() -> TokenStream {
   let unsigned = [quote!(u8), quote!(u16), quote!(u32), quote!(u64), quote!(usize)];
   let signed = [quote!(i8), quote!(i16), quote!(i32), quote!(i64), quote!(isize)];
   quote! {
      /// A type read from JSON the host parsed. `#[derive(sunbird_sdk::FromJson)]`
      /// writes it for structs and unit enums.
      trait FromJson: Sized {
         fn from_json(value: sunbird::plugin::json::Value) -> Option<Self>;

         /// A struct field's value, None when the key is missing.
         fn from_field(field: Option<sunbird::plugin::json::Value>) -> Option<Self> {
            Self::from_json(field?)
         }

         /// Parses `text` on the host.
         fn parse(text: &str) -> Option<Self> {
            Self::from_json(sunbird::plugin::json::Value::parse(text)?)
         }
      }

      impl FromJson for sunbird::plugin::json::Value {
         fn from_json(value: Self) -> Option<Self> {
            Some(value)
         }
      }

      impl FromJson for String {
         fn from_json(value: sunbird::plugin::json::Value) -> Option<Self> {
            value.text()
         }
      }

      impl FromJson for bool {
         fn from_json(value: sunbird::plugin::json::Value) -> Option<Self> {
            value.boolean()
         }
      }

      impl FromJson for f64 {
         fn from_json(value: sunbird::plugin::json::Value) -> Option<Self> {
            value.number()
         }
      }

      #(
         impl FromJson for #unsigned {
            fn from_json(value: sunbird::plugin::json::Value) -> Option<Self> {
               value.unsigned()?.try_into().ok()
            }
         }

         impl ToJson for #unsigned {
            fn write_json(&self, out: &mut String) {
               write_digits(u64::try_from(*self).unwrap_or(u64::MAX), out);
            }
         }
      )*

      #(
         impl FromJson for #signed {
            fn from_json(value: sunbird::plugin::json::Value) -> Option<Self> {
               value.integer()?.try_into().ok()
            }
         }

         impl ToJson for #signed {
            fn write_json(&self, out: &mut String) {
               let wide = i64::try_from(*self).unwrap_or(i64::MAX);
               if wide < 0 {
                  out.push('-');
               }
               write_digits(wide.unsigned_abs(), out);
            }
         }
      )*

      /// `core::fmt` would add several KB to each plugin for this.
      fn write_digits(mut number: u64, out: &mut String) {
         let mut digits = [0u8; 20];
         let mut at = digits.len();
         loop {
            at -= 1;
            digits[at] = b'0' + (number % 10) as u8;
            number /= 10;
            if number == 0 {
               break;
            }
         }
         for digit in &digits[at..] {
            out.push(char::from(*digit));
         }
      }

      /// A missing key and `null` are both None. A value of the wrong type is
      /// None too, so one odd field never drops the whole object.
      impl<T: FromJson> FromJson for Option<T> {
         fn from_json(value: sunbird::plugin::json::Value) -> Option<Self> {
            if value.kind() == sunbird::plugin::json::Kind::Null {
               return Some(None);
            }
            Some(T::from_json(value))
         }

         fn from_field(field: Option<sunbird::plugin::json::Value>) -> Option<Self> {
            field.map_or(Some(None), Self::from_json)
         }
      }

      /// Items that fail to read are skipped.
      impl<T: FromJson> FromJson for Vec<T> {
         fn from_json(value: sunbird::plugin::json::Value) -> Option<Self> {
            Some(value.items().into_iter().filter_map(T::from_json).collect())
         }
      }

      impl<T: FromJson> FromJson for ::std::collections::BTreeMap<String, T> {
         fn from_json(value: sunbird::plugin::json::Value) -> Option<Self> {
            Some(
               value
                  .entries()
                  .into_iter()
                  .filter_map(|(key, value)| Some((key, T::from_json(value)?)))
                  .collect(),
            )
         }
      }

      /// A type written as JSON text. `#[derive(sunbird_sdk::ToJson)]` writes it
      /// for structs and unit enums.
      trait ToJson {
         fn write_json(&self, out: &mut String);

         fn to_json(&self) -> String {
            let mut out = String::new();
            self.write_json(&mut out);
            out
         }
      }

      impl ToJson for str {
         fn write_json(&self, out: &mut String) {
            out.push('"');
            for char in self.chars() {
               match char {
                  '"' => out.push_str("\\\""),
                  '\\' => out.push_str("\\\\"),
                  '\n' => out.push_str("\\n"),
                  '\r' => out.push_str("\\r"),
                  '\t' => out.push_str("\\t"),
                  '\u{0}'..='\u{1f}' => {
                     const HEX: &[u8; 16] = b"0123456789abcdef";
                     let code = char as usize;
                     out.push_str("\\u00");
                     out.push(char::from(HEX[code >> 4]));
                     out.push(char::from(HEX[code & 0xf]));
                  },
                  _ => out.push(char),
               }
            }
            out.push('"');
         }
      }

      impl ToJson for String {
         fn write_json(&self, out: &mut String) {
            self.as_str().write_json(out);
         }
      }

      impl ToJson for bool {
         fn write_json(&self, out: &mut String) {
            out.push_str(if *self { "true" } else { "false" });
         }
      }

      impl ToJson for f64 {
         /// JSON has no NaN or infinity, so those are written as `null`.
         fn write_json(&self, out: &mut String) {
            if self.is_finite() {
               out.push_str(&::std::string::ToString::to_string(self));
            } else {
               out.push_str("null");
            }
         }
      }

      impl ToJson for sunbird::plugin::json::Value {
         fn write_json(&self, out: &mut String) {
            out.push_str(&self.to_text());
         }
      }

      impl<T: ToJson + ?Sized> ToJson for &T {
         fn write_json(&self, out: &mut String) {
            (**self).write_json(out);
         }
      }

      impl<T: ToJson> ToJson for Option<T> {
         fn write_json(&self, out: &mut String) {
            match self {
               Some(value) => value.write_json(out),
               None => out.push_str("null"),
            }
         }
      }

      impl<T: ToJson> ToJson for [T] {
         fn write_json(&self, out: &mut String) {
            out.push('[');
            for (index, item) in self.iter().enumerate() {
               if index > 0 {
                  out.push(',');
               }
               item.write_json(out);
            }
            out.push(']');
         }
      }

      impl<T: ToJson> ToJson for Vec<T> {
         fn write_json(&self, out: &mut String) {
            self.as_slice().write_json(out);
         }
      }

      impl<T: ToJson> ToJson for ::std::collections::BTreeMap<String, T> {
         fn write_json(&self, out: &mut String) {
            out.push('{');
            for (index, (key, value)) in self.iter().enumerate() {
               if index > 0 {
                  out.push(',');
               }
               key.write_json(out);
               out.push(':');
               value.write_json(out);
            }
            out.push('}');
         }
      }
   }
}
