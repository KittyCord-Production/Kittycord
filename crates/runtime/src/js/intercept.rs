//! `phoenix.discord.onRequest` and `onResponse`, hooks on Phoenix's own API
//! traffic.

use std::sync::{
   Arc,
   Mutex,
   PoisonError,
   mpsc::Sender,
};

use rquickjs::{
   CatchResultExt,
   Ctx,
   Exception,
   Function,
   Object,
   Value,
};

use crate::{
   discord,
   js::{
      Engine,
      Registry,
      restart_budget,
      rewrite_refused,
      saw,
   },
   permissions::{
      Links,
      Permission,
      Permissions,
   },
};

impl Engine {
   /// Runs matching `phoenix.discord.onRequest` hooks (sync or async) on an
   /// outgoing Discord API request, settling their action on `verdict`.
   pub fn intercept_request(
      &self,
      matched: &[u64],
      method: &str,
      path: &str,
      body: &[u8],
      verdict: &Arc<discord::Verdict>,
   ) {
      let chain = RequestChain {
         remaining: matched.to_vec(),
         method:    method.to_owned(),
         path:      path.to_owned(),
         body:      body.to_vec(),
         changed:   false,
         verdict:   Arc::clone(verdict),
      };
      self.with(|ctx| run_request_chain(&ctx, chain));
   }

   /// Runs matching `phoenix.discord.onResponse` hooks (sync or async) on an
   /// incoming Discord API reply, sending the final body through `done`.
   pub fn intercept_response(
      &self,
      matched: Vec<u64>,
      method: String,
      path: String,
      status: i32,
      body: Vec<u8>,
      done: Sender<(i32, Vec<u8>)>,
   ) {
      let pending = Pending {
         remaining: matched,
         method,
         path,
         status,
         body,
         done,
      };
      self.with(|ctx| {
         saw(&ctx, &Links::scan(&String::from_utf8_lossy(&pending.body)));
         run_response_chain(&ctx, pending);
      });
   }
}

fn json_parser_fn<'js>(ctx: &Ctx<'js>, source: String) -> rquickjs::Result<Function<'js>> {
   Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
      ctx.json_parse(source.as_str())
         .unwrap_or_else(|_| Value::new_null(ctx))
   })
}

fn body_refused(ctx: &Ctx<'_>, plugin: &str, before: &[u8], after: &[u8]) -> bool {
   let scan = |body: &[u8]| Links::scan(&String::from_utf8_lossy(body));
   before != after && rewrite_refused(ctx, plugin, "onResponse", &scan(before), &scan(after))
}

/// Extracts a replacement body from `{ body: string | object }` returned by
/// `onRequest` / `onResponse`.
fn extract_hook_body<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> Option<Vec<u8>> {
   let obj = value.as_object()?;
   let new_body = obj.get::<_, Value<'js>>("body").ok()?;
   if new_body.is_undefined() || new_body.is_null() {
      return None;
   }
   if let Some(text) = new_body.as_string() {
      return text.to_string().ok().map(String::into_bytes);
   }
   ctx.json_stringify(new_body)
      .ok()
      .flatten()
      .and_then(|json| json.to_string().ok())
      .map(String::into_bytes)
}

/// Extracts a replacement status from `{ status: number }` returned by
/// `onResponse`: lets a hook turn a Discord 404 into a 200 with a body of its
/// own. Out-of-range values leave the reply's status alone.
fn extract_hook_status(value: &Value<'_>) -> Option<i32> {
   let status = value
      .as_object()?
      .get::<_, Value<'_>>("status")
      .ok()?
      .as_int()?;
   (100..=599).contains(&status).then_some(status)
}

/// Extracts `{ response: { status?, body? } }` returned by `onRequest`, which
/// answers the request without sending it. A body that fails to serialize
/// (a throwing getter, a cycle) refuses the response, so it never reads as an
/// empty 200.
fn extract_hook_response<'js>(
   ctx: &Ctx<'js>,
   plugin: &str,
   value: &Value<'js>,
) -> Option<(u16, Vec<u8>)> {
   let response = value.as_object()?.get::<_, Value<'js>>("response").ok()?;
   let fields = response.as_object()?;
   let given = fields.get::<_, Value<'js>>("status").ok()?;
   let status = if given.is_undefined() {
      200
   } else if let Some(code @ 200..=599) = given.as_int() {
      u16::try_from(code).ok()?
   } else {
      log::error!("[{plugin}] onRequest: response status must be 200 to 599");
      return None;
   };
   let has_body = fields
      .get::<_, Value<'js>>("body")
      .is_ok_and(|body| !body.is_undefined() && !body.is_null());
   let body = if has_body {
      let Some(body) = extract_hook_body(ctx, &response) else {
         log::error!("[{plugin}] onRequest: response body does not serialize");
         return None;
      };
      body
   } else {
      Vec::new()
   };
   Some((status, body))
}

/// What the rest of a request chain needs. Dropping it settles the body as
/// the hooks so far left it.
struct RequestChain {
   remaining: Vec<u64>,
   method:    String,
   path:      String,
   body:      Vec<u8>,
   changed:   bool,
   verdict:   Arc<discord::Verdict>,
}

impl Drop for RequestChain {
   fn drop(&mut self) {
      self.verdict.settle(if self.changed {
         discord::RequestAction::Replace(std::mem::take(&mut self.body))
      } else {
         discord::RequestAction::Pass
      });
   }
}

impl RequestChain {
   /// Applies one hook's result, and returns `false` when it dropped the
   /// request.
   fn apply<'js>(&mut self, ctx: &Ctx<'js>, plugin: &str, result: &Value<'js>) -> bool {
      if result.as_bool() == Some(false) {
         self.verdict.settle(discord::RequestAction::Drop);
         return false;
      }
      if let Some((status, body)) = extract_hook_response(ctx, plugin, result) {
         if body_refused(ctx, plugin, &[], &body) {
            return true;
         }
         self.verdict
            .settle(discord::RequestAction::Respond { status, body });
         return false;
      }
      if let Some(body) = extract_hook_body(ctx, result) {
         self.body = body;
         self.changed = true;
      }
      true
   }
}

/// Chains matching `onRequest` hooks like [`run_response_chain`].
fn run_request_chain<'js>(ctx: &Ctx<'js>, mut chain: RequestChain) {
   while !chain.remaining.is_empty() {
      let hook_id = chain.remaining.remove(0);
      let hook = ctx.userdata::<Registry<'js>>().and_then(|registry| {
         let map = registry.request_hooks.borrow();
         let (plugin, function) = map.get(&hook_id)?;
         Some((plugin.clone(), function.clone()))
      });
      let Some((plugin, function)) = hook else {
         continue;
      };
      let body_str = String::from_utf8_lossy(&chain.body).into_owned();
      let Ok(req) = Object::new(ctx.clone()) else {
         break;
      };
      let _ = req.set("method", chain.method.as_str());
      let _ = req.set("path", chain.path.as_str());
      let _ = req.set("body", body_str.as_str());
      if let Ok(json_fn) = json_parser_fn(ctx, body_str) {
         let _ = req.set("json", json_fn);
      }
      restart_budget(ctx);
      let result = match function.call::<_, Value<'js>>((req,)).catch(ctx) {
         Ok(result) => result,
         Err(err) => {
            log::error!("[{plugin}] onRequest: {err}");
            continue;
         },
      };
      let Some(promise) = result.as_promise() else {
         if !chain.apply(ctx, &plugin, &result) {
            return;
         }
         continue;
      };

      let shared = Arc::new(Mutex::new(Some(chain)));
      let ok_shared = Arc::clone(&shared);
      let ok_plugin = plugin.clone();
      let ok = Function::new(ctx.clone(), move |value: Value<'_>| {
         if let Some(mut rest) = take_pending(&ok_shared)
            && rest.apply(value.ctx(), &ok_plugin, &value)
         {
            run_request_chain(value.ctx(), rest);
         }
      });
      let err_shared = Arc::clone(&shared);
      let err_plugin = plugin.clone();
      let err_fn = Function::new(ctx.clone(), move |reason: Value<'_>| {
         log::error!("[{err_plugin}] onRequest: {reason:?}");
         if let Some(rest) = take_pending(&err_shared) {
            run_request_chain(reason.ctx(), rest);
         }
      });
      let attach = (|| -> rquickjs::Result<()> {
         let then = promise.then()?;
         then.call::<_, ()>((rquickjs::function::This(promise.clone()), ok?, err_fn?))
      })();
      if let Err(err) = attach.catch(ctx) {
         log::error!("[{plugin}] onRequest promise: {err}");
         drop(take_pending(&shared));
      }
      return;
   }
}

/// What the rest of a response chain needs. A promise's fulfil and reject
/// handlers share one, and whichever runs first takes it.
struct Pending {
   remaining: Vec<u64>,
   method:    String,
   path:      String,
   status:    i32,
   body:      Vec<u8>,
   done:      Sender<(i32, Vec<u8>)>,
}

fn take_pending<T>(shared: &Mutex<Option<T>>) -> Option<T> {
   shared.lock().unwrap_or_else(PoisonError::into_inner).take()
}

/// Chains matching `onResponse` hooks sequentially, supporting both synchronous
/// and Promise-returning handlers without blocking Phoenix's `wasm-guest`
/// thread.
fn run_response_chain<'js>(ctx: &Ctx<'js>, mut pending: Pending) {
   while !pending.remaining.is_empty() {
      let hook_id = pending.remaining.remove(0);
      let hook = ctx.userdata::<Registry<'js>>().and_then(|registry| {
         let map = registry.response_hooks.borrow();
         let (plugin, function) = map.get(&hook_id)?;
         Some((plugin.clone(), function.clone()))
      });
      let Some((plugin, function)) = hook else {
         continue;
      };
      let body_str = String::from_utf8_lossy(&pending.body).into_owned();
      let Ok(res_obj) = Object::new(ctx.clone()) else {
         break;
      };
      let _ = res_obj.set("method", pending.method.as_str());
      let _ = res_obj.set("path", pending.path.as_str());
      let _ = res_obj.set("status", pending.status);
      let _ = res_obj.set("body", body_str.as_str());
      if let Ok(json_fn) = json_parser_fn(ctx, body_str) {
         let _ = res_obj.set("json", json_fn);
      }
      restart_budget(ctx);
      let result = match function.call::<_, Value<'js>>((res_obj,)).catch(ctx) {
         Ok(result) => result,
         Err(err) => {
            log::error!("[{plugin}] onResponse: {err}");
            continue;
         },
      };
      let Some(promise) = result.as_promise() else {
         if let Some(next_body) = extract_hook_body(ctx, &result)
            && !body_refused(ctx, &plugin, &pending.body, &next_body)
         {
            pending.body = next_body;
         }
         if let Some(next_status) = extract_hook_status(&result) {
            pending.status = next_status;
         }
         continue;
      };

      let shared = Arc::new(Mutex::new(Some(pending)));
      let ok_shared = Arc::clone(&shared);
      let ok_plugin = plugin.clone();
      let ok = Function::new(ctx.clone(), move |value: Value<'_>| {
         let Some(mut rest) = take_pending(&ok_shared) else {
            return;
         };
         if let Some(next_body) = extract_hook_body(value.ctx(), &value)
            && !body_refused(value.ctx(), &ok_plugin, &rest.body, &next_body)
         {
            rest.body = next_body;
         }
         if let Some(next_status) = extract_hook_status(&value) {
            rest.status = next_status;
         }
         run_response_chain(value.ctx(), rest);
      });
      let err_shared = Arc::clone(&shared);
      let err_plugin = plugin.clone();
      let err_fn = Function::new(ctx.clone(), move |reason: Value<'_>| {
         log::error!("[{err_plugin}] onResponse: {reason:?}");
         if let Some(rest) = take_pending(&err_shared) {
            run_response_chain(reason.ctx(), rest);
         }
      });
      let attach = (|| -> rquickjs::Result<()> {
         let then = promise.then()?;
         then.call::<_, ()>((rquickjs::function::This(promise.clone()), ok?, err_fn?))
      })();
      if let Err(err) = attach.catch(ctx) {
         log::error!("[{plugin}] onResponse promise: {err}");
         // Dropping the sender causes `run_response_hooks` to deliver the
         // original frame.
         drop(take_pending(&shared));
      }
      return;
   }
   let _ = pending.done.send((pending.status, pending.body));
}

pub fn add_discord_hooks<'js>(
   ctx: &Ctx<'js>,
   plugin: &str,
   object: &Object<'js>,
   permissions: &Arc<Permissions>,
) -> rquickjs::Result<()> {
   let owner = plugin.to_owned();
   let granted = Arc::clone(permissions);
   object.set(
      "onRequest",
      Function::new(
         ctx.clone(),
         move |ctx: Ctx<'js>, filter: Object<'js>, handler: Function<'js>| {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let parsed = discord::RequestFilter {
               method:        filter.get::<_, Option<String>>("method")?,
               path_prefix:   filter.get::<_, Option<String>>("pathPrefix")?,
               path_suffix:   filter.get::<_, Option<String>>("pathSuffix")?,
               path_includes: filter.get::<_, Option<String>>("pathIncludes")?,
            };
            ctx.userdata::<Registry<'js>>()
               .ok_or_else(|| Exception::throw_internal(&ctx, "no registry"))?
               .request_hooks
               .borrow_mut()
               .insert(id, (owner.clone(), handler));
            discord::add_request_hook(id, owner.clone(), parsed, Arc::clone(&granted));
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
               if let Some(registry) = ctx.userdata::<Registry<'js>>() {
                  registry.request_hooks.borrow_mut().remove(&id);
               }
               discord::remove_request_hook(id);
            })
         },
      )?,
   )?;
   let owner_res = plugin.to_owned();
   let granted = Arc::clone(permissions);
   object.set(
      "onResponse",
      Function::new(
         ctx.clone(),
         move |ctx: Ctx<'js>, filter: Object<'js>, handler: Function<'js>| {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let parsed = discord::RequestFilter {
               method:        filter.get::<_, Option<String>>("method")?,
               path_prefix:   filter.get::<_, Option<String>>("pathPrefix")?,
               path_suffix:   filter.get::<_, Option<String>>("pathSuffix")?,
               path_includes: filter.get::<_, Option<String>>("pathIncludes")?,
            };
            ctx.userdata::<Registry<'js>>()
               .ok_or_else(|| Exception::throw_internal(&ctx, "no registry"))?
               .response_hooks
               .borrow_mut()
               .insert(id, (owner_res.clone(), handler));
            discord::add_response_hook(
               id,
               owner_res.clone(),
               parsed,
               Arc::clone(&granted),
               Permission::DiscordWrite,
            );
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
               if let Some(registry) = ctx.userdata::<Registry<'js>>() {
                  registry.response_hooks.borrow_mut().remove(&id);
               }
               discord::remove_response_hook(id);
            })
         },
      )?,
   )?;
   Ok(())
}
