use std::cell::RefCell;

use exports::sunbird::plugin::{
   messages_handler,
   rewrite_handler,
};
use sunbird::plugin::{
   gateway::{
      Filter,
      Payload,
      Subscription,
   },
   messages::{
      SendHook,
      hook_send,
   },
   rewrite::{
      intercept,
      set_content,
   },
   types::Place,
};
use sunbird_sdk::Event;

/// Tracking parameters on every host. A trailing `*` matches any suffix.
const EVERYWHERE: &[&str] = &[
   "utm_*",
   "ref_src",
   "ref_url",
   "fbclid",
   "gclid",
   "dclid",
   "gbraid",
   "wbraid",
   "msclkid",
   "yclid",
   "twclid",
   "ttclid",
   "igshid",
   "igsh",
   "mc_eid",
   "mc_cid",
   "_hsenc",
   "_hsmi",
   "mkt_tok",
   "oly_anon_id",
   "oly_enc_id",
   "vero_id",
   "wickedid",
   "__s",
];

/// X and TikTok with their embed mirrors (fix-embeds' presets among them), so
/// links are cleaned whichever plugin's send hook runs first.
const TWITTER: &[&str] = &[
   "twitter.com",
   "x.com",
   "fixupx.com",
   "fixvx.com",
   "fxtwitter.com",
   "vxtwitter.com",
   "goyimx.com",
];
const TIKTOK: &[&str] = &["tiktok.com", "tnktok.com", "vxtiktok.com", "tfxktok.com"];
const AMAZON: &[&str] = &["amazon.*"];

/// Parameters that track only on some hosts. Elsewhere short names like `t`
/// are often real, such as a YouTube start time.
struct Site {
   domains: &'static [&'static str],
   params:  &'static [&'static str],
}

const SITES: &[Site] = &[
   Site {
      domains: TWITTER,
      params:  &["s", "t"],
   },
   Site {
      domains: TIKTOK,
      params:  &["s", "t"],
   },
   Site {
      domains: &["youtube.com", "youtu.be"],
      params:  &["feature", "pp", "si"],
   },
   Site {
      domains: &["spotify.com", "soundcloud.com"],
      params:  &["si"],
   },
   Site {
      domains: AMAZON,
      params:  &[
         "ref",
         "ref_*",
         "tag",
         "psc",
         "th",
         "content-id",
         "pd_rd_*",
         "pf_rd_*",
         "crid",
         "dib",
         "dib_tag",
         "sprefix",
         "qid",
         "sr",
         "linkCode",
         "linkId",
         "camp",
         "creative",
         "creativeASIN",
         "_encoding",
         "__mk_*",
         "ascsubtag",
         "social_share",
         "dchild",
         "rnid",
         "aaxitk",
         "hsa_cr_id",
         "colid",
         "coliid",
         "refRID",
         "spIA",
         "skipTwisterOG",
         "starsLeft",
      ],
   },
   Site {
      domains: &["reddit.com"],
      params:  &["share_id", "rdt", "ref_campaign", "ref_source"],
   },
   Site {
      domains: &["instagram.com", "threads.net", "threads.com"],
      params:  &["xmt", "slof"],
   },
   Site {
      domains: &["facebook.com", "fb.watch"],
      params:  &[
         "mibextid",
         "__cft__*",
         "__tn__",
         "rdid",
         "share_url",
         "sfnsn",
      ],
   },
   Site {
      domains: &["google.*"],
      params:  &[
         "ved", "ei", "sca_esv", "sca_upv", "sxsrf", "gs_*", "oq", "aqs", "sourceid", "ie", "rlz",
         "uact", "sclient", "bih", "biw", "client",
      ],
   },
   Site {
      domains: &["linkedin.com"],
      params:  &[
         "trk",
         "trkInfo",
         "trackingId",
         "rcm",
         "lipi",
         "refId",
         "midToken",
         "midSig",
         "eid",
         "originalSubdomain",
      ],
   },
   Site {
      domains: &["ebay.*"],
      params:  &[
         "_trkparms",
         "_trksid",
         "hash",
         "amdata",
         "mkcid",
         "mkevt",
         "mkrid",
         "campid",
         "customid",
         "toolid",
         "_from",
      ],
   },
   Site {
      domains: &["aliexpress.*", "aliexpress.us"],
      params:  &[
         "spm",
         "scm",
         "aff_*",
         "algo_*",
         "pdp_*",
         "utparam",
         "gps-id",
         "pvid",
         "btsid",
         "sk",
         "gatewayAdapt",
      ],
   },
];

/// Whether `host` is one of `domains` or under one. `name.*` stands for
/// `name` under any country domain, such as `amazon.co.jp`.
fn on(host: &str, domains: &[&str]) -> bool {
   domains.iter().any(|domain| {
      let Some(name) = domain.strip_suffix(".*") else {
         return host == *domain
            || host
               .strip_suffix(domain)
               .is_some_and(|rest| rest.ends_with('.'));
      };
      let labels = host.split('.').collect::<Vec<_>>();
      labels
         .iter()
         .rposition(|label| *label == name)
         .is_some_and(|at| {
            let tld = &labels[at + 1..];
            (1..=2).contains(&tld.len()) && tld.iter().all(|label| (2..=3).contains(&label.len()))
         })
   })
}

fn matches(pattern: &str, key: &str) -> bool {
   pattern
      .strip_suffix('*')
      .map_or(pattern == key, |prefix| key.starts_with(prefix))
}

fn tracker(key: &str, host: &str) -> bool {
   EVERYWHERE.iter().any(|pattern| matches(pattern, key))
      || SITES
         .iter()
         .filter(|site| on(host, site.domains))
         .any(|site| site.params.iter().any(|pattern| matches(pattern, key)))
}

/// Whether `path` is a post on X or TikTok. Those take no query, so every
/// parameter is a share tracker, including ones added after this list.
fn post(host: &str, path: &str) -> bool {
   let id_after = |marker: &str| {
      path
         .split_once(marker)
         .is_some_and(|(_, id)| id.starts_with(|c: char| c.is_ascii_digit()))
   };
   (on(host, TWITTER) && id_after("/status/"))
      || (on(host, TIKTOK) && (id_after("/video/") || id_after("/photo/")))
}

/// `%XX` escapes decoded, or `None` for a malformed escape or bad UTF-8.
fn percent_decoded(text: &str) -> Option<String> {
   let bytes = text.as_bytes();
   let mut out = Vec::with_capacity(bytes.len());
   let mut at = 0;
   while at < bytes.len() {
      if bytes[at] == b'%' {
         let hex = text.get(at + 1..at + 3)?;
         out.push(u8::from_str_radix(hex, 16).ok()?);
         at += 3;
      } else {
         out.push(bytes[at]);
         at += 1;
      }
   }
   String::from_utf8(out).ok()
}

fn clean(url: &str) -> String {
   let (before, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
   let (base, query) = before
      .split_once('?')
      .map_or((before, None), |(base, query)| (base, Some(query)));
   let authority_at = base.find("//").map_or(base.len(), |start| start + 2);
   let path_at = base[authority_at..]
      .find('/')
      .map_or(base.len(), |at| authority_at + at);
   let (origin, path) = base.split_at(path_at);
   let host = origin[authority_at..]
      .rsplit('@')
      .next()
      .unwrap_or_default()
      .split(':')
      .next()
      .unwrap_or_default()
      .to_ascii_lowercase();
   let host = host.trim_end_matches('.');
   // Amazon puts a `ref=` segment last in product and search paths.
   let path = if on(host, AMAZON) {
      path.split_once("/ref=").map_or(path, |(kept, _)| kept)
   } else {
      path
   };
   let post = post(host, path);
   let pairs = query.map_or_else(Vec::new, |query| query.split('&').collect());
   let kept = pairs
      .iter()
      .filter(|pair| {
         !post
            && !pair.is_empty()
            && percent_decoded(pair.split('=').next().unwrap_or_default())
               .is_none_or(|key| !tracker(&key, host))
      })
      .copied()
      .collect::<Vec<_>>();
   if kept.len() == pairs.len() && path.len() + origin.len() == base.len() {
      return url.to_owned();
   }
   let mut cleaned = format!("{origin}{path}");
   if !kept.is_empty() {
      cleaned.push('?');
      cleaned.push_str(&kept.join("&"));
   }
   cleaned.push_str(fragment);
   cleaned
}

/// Whether `text` has a query or an Amazon `ref=` segment to clean, so most
/// messages skip [`clean_links`].
fn may_track(text: &str) -> bool {
   text.contains('?') || text.contains("/ref=")
}

const fn stops(byte: u8) -> bool {
   byte.is_ascii_whitespace() || matches!(byte, b'<' | b'>' | b'(' | b')' | b'`' | b'|')
}

/// The length of the link starting at `text`, which starts with a scheme,
/// taking balanced parentheses like a Wikipedia URL.
fn link_length(text: &str) -> usize {
   let bytes = text.as_bytes();
   let mut at = 0;
   while at < bytes.len() {
      if !stops(bytes[at]) {
         at += 1;
         continue;
      }
      if bytes[at] != b'(' {
         break;
      }
      let inner = bytes[at + 1..]
         .iter()
         .position(|byte| stops(*byte))
         .map(|offset| at + 1 + offset);
      match inner {
         Some(close) if bytes[close] == b')' => at = close + 1,
         _ => break,
      }
   }
   at
}

/// The punctuation after a link that belongs to the sentence.
fn trailing(link: &str) -> usize {
   let mut rest = link;
   loop {
      if let Some(stripped) = rest.strip_suffix("**").or_else(|| rest.strip_suffix("~~")) {
         rest = stripped;
      } else if let Some(stripped) = rest.strip_suffix(['.', ',', '!', '?', ';', ':', ']']) {
         rest = stripped;
      } else {
         return link.len() - rest.len();
      }
   }
}

fn clean_links(text: &str) -> String {
   let mut out = String::with_capacity(text.len());
   let mut rest = text;
   loop {
      let lower = rest.to_ascii_lowercase();
      let start = [lower.find("https://"), lower.find("http://")]
         .into_iter()
         .flatten()
         .min();
      let Some(start) = start else {
         out.push_str(rest);
         return out;
      };
      out.push_str(&rest[..start]);
      let link = &rest[start..start + link_length(&rest[start..])];
      let (url, suffix) = link.split_at(link.len() - trailing(link));
      out.push_str(&clean(url));
      out.push_str(suffix);
      rest = &rest[start + link.len()..];
   }
}

/// The handles that keep the plugin's hooks registered.
struct Hooks {
   _rewrites: [Subscription; 2],
   _send:     SendHook,
}

thread_local! {
   static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) };
}

struct ClearUrls;

#[sunbird_sdk::plugin(
   grants: [rewrite, messages],
   description: "Removes tracking parameters from links you send and receive",
   version: "0.4.0",
   author: "amaanq",
)]
impl Plugin for ClearUrls {
   async fn init() -> Result<(), String> {
      let all = || {
         Filter {
            channel: None,
            guild:   None,
            author:  None,
         }
      };
      let create = intercept(0, Event::MessageCreate.name(), all())?;
      let update = intercept(0, Event::MessageUpdate.name(), all())?;
      HOOKS.set(Some(Hooks {
         _rewrites: [create, update],
         _send:     hook_send(0),
      }));
      Ok(())
   }

   fn rewrite(_tag: u32, payload: &Payload) -> rewrite_handler::Verdict {
      if let Some(content) = payload.content().filter(|content| may_track(content)) {
         let cleaned = clean_links(&content);
         if cleaned != content {
            let _ = set_content(payload, &cleaned);
         }
      }
      rewrite_handler::Verdict::Keep
   }

   fn send(_tag: u32, text: String, _place: Place) -> messages_handler::Verdict {
      if !may_track(&text) {
         return messages_handler::Verdict::Keep;
      }
      let cleaned = clean_links(&text);
      if cleaned == text {
         messages_handler::Verdict::Keep
      } else {
         messages_handler::Verdict::Replace(cleaned)
      }
   }
}
