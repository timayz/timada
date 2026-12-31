//! The kind of channel that brought a shopper, read off the channel an
//! order is counted under ([`OrderSource::channel`](crate::OrderSource::channel),
//! `source / medium`): a paid search, a search, an AI assistant, a social
//! network, a mail, another site, or nothing said.
//!
//! The kind is worked out when a report is read, from the lists below, and
//! kept nowhere: a host added to a list names the orders it already brought
//! as well as the next ones.
//!
//! The source of a channel is what the campaign's `utm_source` says, or the
//! host of the page the visitor came from. An assistant is known by either:
//! ChatGPT tags the links it gives (`utm_source=chatgpt.com`), others only
//! leave their host as the referrer, and some leave nothing, which no list
//! can name.

/// The mediums campaigns tag a paid click with.
pub const PAID_MEDIUMS: [&str; 9] = [
    "cpc",
    "ppc",
    "cpm",
    "paid",
    "paidsearch",
    "paid_search",
    "paidsocial",
    "paid_social",
    "display",
];

/// The mediums campaigns tag a mail with.
const MAIL_MEDIUMS: [&str; 4] = ["email", "e-mail", "mail", "newsletter"];

/// The mediums campaigns tag a post on a social network with.
const SOCIAL_MEDIUMS: [&str; 6] = [
    "social",
    "social-network",
    "social_network",
    "social-media",
    "social_media",
    "sm",
];

/// An AI assistant: the name it is shown under, the bare names a campaign
/// may give as its source, and its hosts (each with its subdomains).
struct Assistant {
    name: &'static str,
    sources: &'static [&'static str],
    hosts: &'static [&'static str],
}

/// The AI assistants known, a list that grows: one more is one more line.
const ASSISTANTS: [Assistant; 10] = [
    Assistant {
        name: "ChatGPT",
        sources: &["chatgpt", "openai"],
        hosts: &["chatgpt.com", "openai.com"],
    },
    Assistant {
        name: "Perplexity",
        sources: &["perplexity"],
        hosts: &["perplexity.ai"],
    },
    Assistant {
        name: "Gemini",
        sources: &["gemini", "bard"],
        hosts: &["gemini.google.com", "bard.google.com"],
    },
    Assistant {
        name: "Copilot",
        sources: &["copilot"],
        hosts: &["copilot.microsoft.com"],
    },
    Assistant {
        name: "Claude",
        sources: &["claude"],
        hosts: &["claude.ai"],
    },
    Assistant {
        name: "Le Chat",
        sources: &["lechat", "mistral"],
        hosts: &["chat.mistral.ai"],
    },
    Assistant {
        name: "Meta AI",
        sources: &["meta-ai", "metaai"],
        hosts: &["meta.ai"],
    },
    Assistant {
        name: "Grok",
        sources: &["grok"],
        hosts: &["grok.com"],
    },
    Assistant {
        name: "DeepSeek",
        sources: &["deepseek"],
        hosts: &["deepseek.com"],
    },
    Assistant {
        name: "You.com",
        sources: &[],
        hosts: &["you.com"],
    },
];

/// The names of the assistants known, in the order of the list.
pub fn known_assistants() -> impl Iterator<Item = &'static str> {
    ASSISTANTS.iter().map(|assistant| assistant.name)
}

/// The sources a campaign of Google Ads names itself by: what a report
/// that sets sales against Google Ads' spend counts as its clicks, and
/// search engines' names like the others, so that one click reads the same
/// in every table (`google_ads / cpc` is a paid search, not another paid
/// click).
pub const GOOGLE_ADS_SOURCES: [&str; 4] = ["google", "adwords", "googleads", "google_ads"];

/// The search engines, each by the name its hosts carry whatever the
/// country (`google.fr`, `uk.search.yahoo.com`), which a campaign also
/// gives as its source.
const SEARCH_ENGINES: [&str; 14] = [
    "google",
    "bing",
    "duckduckgo",
    "yahoo",
    "ecosia",
    "qwant",
    "yandex",
    "baidu",
    "startpage",
    "kagi",
    "brave",
    "adwords",
    "googleads",
    "google_ads",
];

/// The social networks by the name their hosts carry.
const SOCIAL_NAMES: [&str; 13] = [
    "facebook",
    "instagram",
    "tiktok",
    "pinterest",
    "linkedin",
    "youtube",
    "reddit",
    "snapchat",
    "twitter",
    "threads",
    "whatsapp",
    "telegram",
    "discord",
];

/// The social networks' hosts no name above tells.
const SOCIAL_HOSTS: [&str; 7] = [
    "t.co", "x.com", "pin.it", "lnkd.in", "youtu.be", "t.me", "bsky.app",
];

/// The mailboxes read in a browser, and the names a campaign gives a mail.
const MAIL_HOSTS: [&str; 6] = [
    "mail.google.com",
    "mail.yahoo.com",
    "outlook.live.com",
    "outlook.office.com",
    "outlook.office365.com",
    "mail.proton.me",
];
const MAIL_SOURCES: [&str; 3] = ["newsletter", "email", "mail"];

/// What kind of channel brought a shopper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChannelKind {
    /// A paid click from a search engine.
    PaidSearch,
    /// A paid click from anywhere else: a social network, a banner.
    OtherPaid,
    /// A search engine's own results.
    OrganicSearch,
    /// An AI assistant's answer.
    Assistant,
    /// A social network, an ad Meta tagged without a campaign included:
    /// its click id does not say whether it was paid.
    Social,
    Mail,
    /// A link on another site.
    Referral,
    /// Nothing says: an address typed in or kept, a link that names no
    /// one, or a shopper who did not allow measuring.
    Direct,
}

impl ChannelKind {
    /// Every kind, in the order a report lists them.
    pub const ALL: [Self; 8] = [
        Self::PaidSearch,
        Self::OtherPaid,
        Self::OrganicSearch,
        Self::Assistant,
        Self::Social,
        Self::Mail,
        Self::Referral,
        Self::Direct,
    ];

    /// The kind as a file and an address write it.
    pub fn key(self) -> &'static str {
        match self {
            Self::PaidSearch => "paid-search",
            Self::OtherPaid => "other-paid",
            Self::OrganicSearch => "organic-search",
            Self::Assistant => "ai-assistants",
            Self::Social => "social",
            Self::Mail => "mail",
            Self::Referral => "referral",
            Self::Direct => "direct",
        }
    }

    /// The kind a key names.
    pub fn of_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PaidSearch => "Paid search",
            Self::OtherPaid => "Other paid clicks",
            Self::OrganicSearch => "Organic search",
            Self::Assistant => "AI assistants",
            Self::Social => "Social networks",
            Self::Mail => "Mail",
            Self::Referral => "Other sites",
            Self::Direct => "Direct or not told",
        }
    }
}

/// A channel's kind, and the assistant it is when it is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Channel {
    pub kind: ChannelKind,
    /// The assistant's name; `None` for every other kind.
    pub assistant: Option<&'static str>,
}

impl Channel {
    const fn plain(kind: ChannelKind) -> Self {
        Self {
            kind,
            assistant: None,
        }
    }
}

/// Whether `source` is `host` or one of its subdomains.
fn under(source: &str, host: &str) -> bool {
    source == host
        || source
            .strip_suffix(host)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// Whether one of the names `source` is made of (between its dots) is one
/// of `names`.
fn named(source: &str, names: &[&str]) -> bool {
    source.split('.').any(|part| names.contains(&part))
}

fn assistant_of(source: &str) -> Option<&'static str> {
    ASSISTANTS
        .iter()
        .find(|assistant| {
            assistant.sources.contains(&source)
                || assistant.hosts.iter().any(|host| under(source, host))
        })
        .map(|assistant| assistant.name)
}

/// The kind of the channel an order is counted under (`source / medium`,
/// lowercase, as [`OrderSource::channel`](crate::OrderSource::channel)
/// writes it); `None` is an order whose storefront did not say.
///
/// A paid medium comes first, whatever the source: an ad bought on an
/// assistant or a social network is a paid click. Then the source says: an
/// assistant before the search engine or the network whose host it lives
/// under (`gemini.google.com`), a mailbox before its search engine
/// (`mail.google.com`).
pub fn channel_kind(channel: Option<&str>) -> Channel {
    let Some(channel) = channel else {
        return Channel::plain(ChannelKind::Direct);
    };
    let (source, medium) = channel.split_once(" / ").unwrap_or((channel, ""));
    if PAID_MEDIUMS.contains(&medium) {
        return Channel::plain(if named(source, &SEARCH_ENGINES) {
            ChannelKind::PaidSearch
        } else {
            ChannelKind::OtherPaid
        });
    }
    if let Some(name) = assistant_of(source) {
        return Channel {
            kind: ChannelKind::Assistant,
            assistant: Some(name),
        };
    }
    if MAIL_MEDIUMS.contains(&medium)
        || MAIL_SOURCES.contains(&source)
        || MAIL_HOSTS.iter().any(|host| under(source, host))
    {
        return Channel::plain(ChannelKind::Mail);
    }
    if SOCIAL_MEDIUMS.contains(&medium)
        || named(source, &SOCIAL_NAMES)
        || SOCIAL_HOSTS.iter().any(|host| under(source, host))
    {
        return Channel::plain(ChannelKind::Social);
    }
    if medium == "organic" || named(source, &SEARCH_ENGINES) {
        return Channel::plain(ChannelKind::OrganicSearch);
    }
    if source.is_empty() || source == "(not set)" {
        return Channel::plain(ChannelKind::Direct);
    }
    Channel::plain(ChannelKind::Referral)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Click, OrderSource};

    fn kind(channel: &str) -> ChannelKind {
        channel_kind(Some(channel)).kind
    }

    #[test]
    fn an_assistant_is_named_by_its_host_or_by_what_the_campaign_says() {
        for (channel, name) in [
            // ChatGPT tags the links it gives.
            ("chatgpt.com / (not set)", "ChatGPT"),
            ("chatgpt.com / referral", "ChatGPT"),
            ("chat.openai.com / referral", "ChatGPT"),
            ("chatgpt / ai", "ChatGPT"),
            ("perplexity.ai / referral", "Perplexity"),
            ("perplexity / (not set)", "Perplexity"),
            ("gemini.google.com / referral", "Gemini"),
            ("copilot.microsoft.com / referral", "Copilot"),
            ("claude.ai / referral", "Claude"),
            ("chat.mistral.ai / referral", "Le Chat"),
            ("chat.deepseek.com / referral", "DeepSeek"),
        ] {
            assert_eq!(
                channel_kind(Some(channel)),
                Channel {
                    kind: ChannelKind::Assistant,
                    assistant: Some(name)
                },
                "{channel}"
            );
        }
        // A host that only ends like one is another site.
        assert_eq!(kind("notchatgpt.com / referral"), ChannelKind::Referral);
        assert_eq!(kind("claude.ai.example / referral"), ChannelKind::Referral);
    }

    #[test]
    fn every_other_channel_has_its_kind() {
        for (channel, expected) in [
            ("google / cpc", ChannelKind::PaidSearch),
            ("google_ads / cpc", ChannelKind::PaidSearch),
            ("bing / ppc", ChannelKind::PaidSearch),
            ("facebook / paid_social", ChannelKind::OtherPaid),
            // An ad bought on an assistant is a paid click.
            ("chatgpt.com / cpc", ChannelKind::OtherPaid),
            ("google.fr / referral", ChannelKind::OrganicSearch),
            ("google / organic", ChannelKind::OrganicSearch),
            ("uk.search.yahoo.com / referral", ChannelKind::OrganicSearch),
            ("duckduckgo.com / referral", ChannelKind::OrganicSearch),
            ("search.brave.com / referral", ChannelKind::OrganicSearch),
            ("facebook / fbclid", ChannelKind::Social),
            ("l.instagram.com / referral", ChannelKind::Social),
            ("t.co / referral", ChannelKind::Social),
            ("pinterest.fr / referral", ChannelKind::Social),
            ("partner / social", ChannelKind::Social),
            ("newsletter / email", ChannelKind::Mail),
            ("mail.google.com / referral", ChannelKind::Mail),
            ("brevo / email", ChannelKind::Mail),
            ("blog.example / referral", ChannelKind::Referral),
            ("partner / (not set)", ChannelKind::Referral),
            ("(not set)", ChannelKind::Direct),
            ("(not set) / (not set)", ChannelKind::Direct),
        ] {
            assert_eq!(
                channel_kind(Some(channel)),
                Channel {
                    kind: expected,
                    assistant: None
                },
                "{channel}"
            );
        }
        assert_eq!(channel_kind(None).kind, ChannelKind::Direct);
    }

    #[test]
    fn an_arrival_from_an_assistant_is_named_as_one() {
        let tagged = Click {
            utm_source: Some("chatgpt.com".to_owned()),
            ..Click::default()
        };
        let referred = Click {
            referrer: Some("https://www.perplexity.ai/search".to_owned()),
            ..Click::default()
        };
        for (click, name) in [(tagged, "ChatGPT"), (referred, "Perplexity")] {
            let source = OrderSource {
                first: click.clone(),
                last: click,
            };
            assert_eq!(channel_kind(Some(&source.channel())).assistant, Some(name));
        }
    }

    /// What a report counts as a click of Google Ads is a paid search by
    /// its kind too (#1116).
    #[test]
    fn a_source_of_google_ads_is_a_search_engine() {
        for source in GOOGLE_ADS_SOURCES {
            assert_eq!(kind(&format!("{source} / cpc")), ChannelKind::PaidSearch);
        }
    }

    #[test]
    fn a_kind_is_found_by_its_key() {
        for kind in ChannelKind::ALL {
            assert_eq!(ChannelKind::of_key(kind.key()), Some(kind));
        }
        assert_eq!(ChannelKind::of_key("nothing"), None);
        assert_eq!(known_assistants().next(), Some("ChatGPT"));
    }
}
