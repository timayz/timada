//! The links of a shop's own marketing mails say where they come from
//! (#1116): `utm_source`, `utm_medium` and `utm_campaign` on every link
//! to the shop's storefront, so that an order whose shopper came from a
//! newsletter or an automated mail counts under « Mail » in the reports,
//! not under « Direct or not told ». A mail application is no site: a
//! click in one leaves no referrer to read.
//!
//! Only links to the storefront's own address are tagged, the ones the
//! merchant typed and the ones a template fills in alike. A link that
//! names a campaign already (`utm_…`) keeps what its writer said, and the
//! link that takes the reader off the list is left as it is: it is no
//! visit.

/// What a mail's links say of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTag<'a> {
    /// The storefront's address, as the shop gave it.
    pub storefront: &'a str,
    /// `newsletter` or `automation`.
    pub source: &'static str,
    /// The campaign or the scenario, by its id.
    pub campaign: &'a str,
    /// The path of the storefront whose links are left as they are: the
    /// page that stops the mails (`/newsletter/unsubscribe/`).
    pub leave: &'static str,
}

/// The medium every mail of a shop is tagged with: what the reports read a
/// mail by.
pub const MEDIUM: &str = "email";

impl LinkTag<'_> {
    /// Whether `url` is an address of the storefront to tag.
    fn tags(&self, url: &str) -> bool {
        let storefront = self.storefront.trim_end_matches('/');
        if storefront.is_empty() || url.contains("utm_") {
            return false;
        }
        let Some(path) = url
            .get(..storefront.len())
            .filter(|start| start.eq_ignore_ascii_case(storefront))
            .map(|_| &url[storefront.len()..])
        else {
            return false;
        };
        let leave = self.leave.trim_start_matches('/');
        if !leave.is_empty() && path.trim_start_matches('/').starts_with(leave) {
            return false;
        }
        matches!(path.chars().next(), None | Some('/' | '?' | '#'))
    }

    /// `url` with the tag, its parameters joined by `and` (`&`, or `&amp;`
    /// in an attribute), before its fragment.
    fn tagged(&self, url: &str, and: &str) -> String {
        let (address, fragment) = match url.split_once('#') {
            Some((address, fragment)) => (address, Some(fragment)),
            None => (url, None),
        };
        let first = if address.contains('?') { and } else { "?" };
        let mut tagged = format!(
            "{address}{first}utm_source={}{and}utm_medium={MEDIUM}{and}utm_campaign={}",
            self.source,
            encoded(self.campaign)
        );
        if let Some(fragment) = fragment {
            tagged.push('#');
            tagged.push_str(fragment);
        }
        tagged
    }

    /// `html` with every `href` to the storefront tagged.
    pub fn html(&self, html: &str) -> String {
        let mut out = String::with_capacity(html.len() + 64);
        let mut rest = html;
        while let Some(at) = find_href(rest) {
            // Up to and with the opening quote.
            let (before, after) = rest.split_at(at);
            out.push_str(before);
            let quote = after.chars().next().unwrap_or('"');
            let Some(end) = after[1..].find(quote) else {
                rest = after;
                break;
            };
            let written = &after[1..1 + end];
            out.push(quote);
            // As the attribute means it: a template writes a variable's
            // slashes and ampersands as entities.
            match plain(written).filter(|url| self.tags(url)) {
                Some(url) => out.push_str(&attribute(&self.tagged(&url, "&"))),
                None => out.push_str(written),
            }
            rest = &after[1 + end..];
        }
        out.push_str(rest);
        out
    }

    /// `text` (a mail's plain part) with every address of the storefront
    /// written in it tagged.
    pub fn text(&self, text: &str) -> String {
        let storefront = self.storefront.trim_end_matches('/');
        if storefront.is_empty() {
            return text.to_owned();
        }
        let mut out = String::with_capacity(text.len() + 64);
        let mut rest = text;
        while let Some(at) = rest.find(storefront) {
            out.push_str(&rest[..at]);
            let from = &rest[at..];
            // An address ends at a space or at what brackets it, and the
            // sentence's own punctuation is not part of it.
            let end = from
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | ')' | ']')
                })
                .unwrap_or(from.len());
            let url = from[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
            if self.tags(url) {
                out.push_str(&self.tagged(url, "&"));
            } else {
                out.push_str(url);
            }
            rest = &from[url.len()..];
        }
        out.push_str(rest);
        out
    }
}

/// The address an attribute's value `written` stands for, its slashes and
/// ampersands read back from their entities. `None` when it holds any other
/// entity: left as it is rather than written again wrong.
fn plain(written: &str) -> Option<String> {
    let mut url = written.to_owned();
    for (entity, means) in [
        ("&#x2f;", "/"),
        ("&#x2F;", "/"),
        ("&#47;", "/"),
        ("&#x3d;", "="),
        ("&#x3D;", "="),
        ("&#61;", "="),
        ("&#x26;", "&"),
        ("&#38;", "&"),
        ("&amp;", "&"),
    ] {
        url = url.replace(entity, means);
    }
    (!url.contains("&#")
        && !url.contains("&quot;")
        && !url.contains("&lt;")
        && !url.contains("&gt;"))
    .then_some(url)
}

/// `url` as an attribute's value holds it.
fn attribute(url: &str) -> String {
    url.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Where the next `href="` or `href='` of `html` opens its quote.
fn find_href(html: &str) -> Option<usize> {
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find("href=") {
        let quote = from + found + "href=".len();
        if matches!(lower.as_bytes().get(quote), Some(b'"' | b'\'')) {
            return Some(quote);
        }
        from = quote;
    }
    None
}

/// `value` as a query parameter holds it: an id is letters and digits,
/// anything else is written by its bytes.
fn encoded(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAG: LinkTag<'static> = LinkTag {
        storefront: "https://shop.example/",
        source: "newsletter",
        campaign: "01JCAMPAIGN",
        leave: "/newsletter/unsubscribe/",
    };

    #[test]
    fn the_links_to_the_shop_say_they_come_from_the_mail() {
        let html = r#"<p>New: <a href="https://shop.example/p/mug">Mug</a>, <a href='https://SHOP.example/boutique?page=2#top'>more</a>, <a class="x" HREF="https://shop.example">home</a>.</p>"#;
        assert_eq!(
            TAG.html(html),
            r#"<p>New: <a href="https://shop.example/p/mug?utm_source=newsletter&amp;utm_medium=email&amp;utm_campaign=01JCAMPAIGN">Mug</a>, <a href='https://SHOP.example/boutique?page=2&amp;utm_source=newsletter&amp;utm_medium=email&amp;utm_campaign=01JCAMPAIGN#top'>more</a>, <a class="x" HREF="https://shop.example?utm_source=newsletter&amp;utm_medium=email&amp;utm_campaign=01JCAMPAIGN">home</a>.</p>"#
        );
    }

    /// A template writes the address it fills in with its slashes as
    /// entities: it is the shop's all the same.
    #[test]
    fn a_link_a_template_filled_in_is_read_as_the_address_it_is() {
        assert_eq!(
            TAG.html(
                r#"<a href="https:&#x2f;&#x2f;shop.example&#x2f;p&#x2f;mug?a=1&amp;b=2">Mug</a>"#
            ),
            r#"<a href="https://shop.example/p/mug?a=1&amp;b=2&amp;utm_source=newsletter&amp;utm_medium=email&amp;utm_campaign=01JCAMPAIGN">Mug</a>"#
        );
        // The way out, written the same way, is still left alone, and so
        // is an address that holds an entity this does not read.
        for html in [
            r#"<a href="https:&#x2f;&#x2f;shop.example&#x2f;newsletter&#x2f;unsubscribe&#x2f;TOKEN">Leave</a>"#,
            r#"<a href="https://shop.example/p/mug?name=&#x27;x&#x27;">x</a>"#,
        ] {
            assert_eq!(TAG.html(html), html);
        }
    }

    #[test]
    fn other_sites_a_campaign_already_named_and_the_way_out_are_left_alone() {
        for html in [
            // Another site, and one whose name only starts like the shop's.
            r#"<a href="https://elsewhere.example/p/mug">x</a>"#,
            r#"<a href="https://shop.example.evil.test/">x</a>"#,
            // The merchant named the campaign: their word stands.
            r#"<a href="https://shop.example/?utm_source=spring">x</a>"#,
            // Off the list is no visit.
            r#"<a href="https://shop.example/newsletter/unsubscribe/TOKEN">Leave</a>"#,
            // No address at all, and a quote never closed.
            r#"<a href="/p/mug">x</a><a href="mailto:hello@shop.example">y</a>"#,
            r#"<a href="https://shop.example/p/mug>x</a>"#,
        ] {
            assert_eq!(TAG.html(html), html);
        }
        // A shop with no address tags nothing.
        let bare = LinkTag {
            storefront: "",
            ..TAG
        };
        let html = r#"<a href="https://shop.example/">x</a>"#;
        assert_eq!(bare.html(html), html);
        assert_eq!(bare.text("https://shop.example/"), "https://shop.example/");
    }

    #[test]
    fn the_plain_part_is_tagged_as_it_is_written() {
        let text = "See https://shop.example/p/mug. Or (https://shop.example/boutique?page=2), or https://elsewhere.example/x\nLeave: https://shop.example/newsletter/unsubscribe/TOKEN";
        assert_eq!(
            TAG.text(text),
            "See https://shop.example/p/mug?utm_source=newsletter&utm_medium=email&utm_campaign=01JCAMPAIGN. Or (https://shop.example/boutique?page=2&utm_source=newsletter&utm_medium=email&utm_campaign=01JCAMPAIGN), or https://elsewhere.example/x\nLeave: https://shop.example/newsletter/unsubscribe/TOKEN"
        );
    }

    #[test]
    fn a_campaign_is_named_as_a_parameter_holds_it() {
        let tag = LinkTag {
            campaign: "spring sale & more",
            ..TAG
        };
        assert!(
            tag.text("https://shop.example/")
                .ends_with("utm_campaign=spring%20sale%20%26%20more")
        );
    }
}
