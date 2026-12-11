use std::cell::RefCell;

use exports::sunbird::plugin::discord_write_handler::RequestVerdict;
use sunbird::plugin::{
   discord::{
      Endpoint,
      Interceptor,
      Method,
      Pattern,
      Request,
      Route,
   },
   discord_write::intercept_requests,
   entities::Body,
};

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "science",
      title = "Block analytics events",
      description = "POST /science, Discord's batched usage events",
      default = true
   )]
   science: bool,
   #[setting(
      key = "metrics",
      title = "Block client metrics",
      description = "POST /metrics/v2, performance and error counters",
      default = true
   )]
   metrics: bool,
}

#[derive(Clone, Copy, sunbird_sdk::Tag)]
enum Hook {
   Science,
   Metrics,
}

thread_local! {
   static HOOKS: RefCell<Vec<Interceptor>> = const { RefCell::new(Vec::new()) };
}

struct NoTelemetry;

#[sunbird_sdk::plugin(
   tags: Hook,
   settings: Options,
   grants: [discord_write],
   description: "Blocks Discord's analytics events and client metrics",
   version: "0.1.0",
   author: "Toxin.Zero, Fluxenite",
)]
impl Plugin for NoTelemetry {
   async fn init() -> Result<(), String> {
      let hooks = [(Hook::Science, "/science"), (Hook::Metrics, "/metrics/v2")]
         .map(|(hook, path)| {
            intercept_requests(hook.into(), &Route {
               method:   Some(Method::Post),
               endpoint: Endpoint::Path(Pattern {
                  prefix: path.to_owned(),
                  suffix: None,
               }),
            })
         });
      HOOKS.set(hooks.into());
      Ok(())
   }

   fn discord_request(tag: Hook, _request: Request, _body: &Body) -> RequestVerdict {
      let options = Options::load();
      let block = match tag {
         Hook::Science => options.science,
         Hook::Metrics => options.metrics,
      };
      if block { RequestVerdict::Drop } else { RequestVerdict::Keep }
   }
}
