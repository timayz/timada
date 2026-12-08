//! What AliExpress finds for a keyword (`aliexpress.ds.text.search`), as a
//! dropshipper's account sees it: a page of items with their picture, their
//! price in the market's currency, how many were ordered and how they are
//! rated. A page is twenty items whatever is asked for, and the count is of
//! everything the keyword matches, loosely: more words find more. An item
//! says nothing of its delivery; that is asked for one item at a time
//! ([`crate::Client::freight`]), with the combination its address names.

use serde_json::Value;

use crate::client::{AeError, TRACKING_ENGLISH, tracking_language};
use crate::model::{cents, list, text};

/// How many items a page of a search holds: AliExpress answers with twenty
/// whatever `pageSize` asks for (a few pages come one short).
pub const SEARCH_PAGE_SIZE: u32 = 20;

/// The order AliExpress gives what it finds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchSort {
    /// Its own: what matches the keyword best.
    #[default]
    Relevance,
    /// The most ordered first.
    Orders,
}

impl SearchSort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Relevance => "",
            Self::Orders => "orders",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value.trim() {
            "orders" => Self::Orders,
            _ => Self::Relevance,
        }
    }

    /// How the call names it; nothing for AliExpress's own order.
    fn param(self) -> &'static str {
        match self {
            Self::Relevance => "",
            Self::Orders => "orders,desc",
        }
    }
}

/// One page of a search asked of AliExpress.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct SearchQuery {
    pub keyword: String,
    /// One of AliExpress's own categories, by its number: only what it
    /// holds.
    pub category_id: Option<String>,
    pub sort: SearchSort,
    /// From 1.
    pub page: u32,
}

/// An item a search found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchResult {
    pub product_id: String,
    /// The combination its address names, when it names one: what its
    /// delivery is asked about.
    pub sku_id: Option<String>,
    /// In the market's language.
    pub title: String,
    /// Its picture's address, `https` only.
    pub picture: Option<String>,
    /// What it sells for at the lowest, in minor units of `currency`.
    pub price_cents: Option<u64>,
    /// ISO 4217, as AliExpress answered: the market's.
    pub currency: String,
    /// How many were ordered, as AliExpress words it (`8`, `1,000+`); empty
    /// when it does not say.
    pub orders: String,
    /// Its rating in tenths of a star (`47` for 4.7); `None` for an item
    /// nobody rated.
    pub rating_tenths: Option<u16>,
    /// The share of its reviews that are good, in tenths of a percent
    /// (`933` for 93.3 %).
    pub praise_tenths: Option<u16>,
    /// AliExpress's categories it is filed under, from the widest to its
    /// own.
    pub category_ids: Vec<String>,
}

impl SearchResult {
    /// The category it is filed in itself: the narrowest.
    pub fn own_category(&self) -> Option<&str> {
        self.category_ids.last().map(String::as_str)
    }

    fn from_json(item: &Value) -> Option<Self> {
        let field = |name: &str| item.get(name).map(text).unwrap_or_default();
        let product_id = field("itemId");
        if product_id.is_empty() || !product_id.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let address = field("itemUrl");
        let sku_id = address
            .split(['?', '&'])
            .find_map(|pair| pair.strip_prefix("skuId="))
            .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
            .map(str::to_owned);
        let picture = match field("itemMainPic") {
            picture if picture.starts_with("https://") => Some(picture),
            picture if picture.starts_with("//") => Some(format!("https:{picture}")),
            _ => None,
        };
        Some(Self {
            product_id,
            sku_id,
            title: field("title"),
            picture,
            price_cents: item.get("targetSalePrice").and_then(cents),
            currency: field("targetOriginalPriceCurrency").to_ascii_uppercase(),
            orders: field("orders"),
            rating_tenths: tenths(&field("score")),
            praise_tenths: tenths(field("evaluateRate").trim_end_matches('%')),
            category_ids: field("cateId")
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }
}

/// `"4.7"` → 47; `"93.3"` → 933; `None` for what is no such number.
fn tenths(value: &str) -> Option<u16> {
    let value = value.trim();
    let (whole, fraction) = value.split_once('.').unwrap_or((value, "0"));
    let whole: u16 = whole.parse().ok()?;
    let tenth = fraction.bytes().next().filter(u8::is_ascii_digit)?;
    whole.checked_mul(10)?.checked_add(u16::from(tenth - b'0'))
}

/// A page of what a search found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchPage {
    /// How many items the search matches in all, over every page.
    pub total: u64,
    pub results: Vec<SearchResult>,
}

impl SearchPage {
    /// How many pages the search runs to.
    pub fn pages(&self) -> u64 {
        self.total.div_ceil(u64::from(SEARCH_PAGE_SIZE))
    }

    /// The page in the answer to `aliexpress.ds.text.search`, or why there
    /// is none. A page past the last is an empty one, counting nothing.
    pub fn from_response(body: &Value) -> Result<Self, AeError> {
        let response = body
            .get("aliexpress_ds_text_search_response")
            .unwrap_or(body);
        let code = response.get("code").map(text).unwrap_or_default();
        if !matches!(code.as_str(), "" | "0" | "00" | "200") {
            let message = response
                .get("msg")
                .or_else(|| response.get("message"))
                .map(text)
                .unwrap_or_default();
            return Err(AeError::new(code, message));
        }
        let data = response
            .get("data")
            .ok_or_else(|| AeError::new("response", "no search in the answer"))?;
        Ok(Self {
            total: data
                .get("totalCount")
                .map(text)
                .and_then(|count| count.parse().ok())
                .unwrap_or_default(),
            results: list(data.get("products"))
                .iter()
                .filter_map(SearchResult::from_json)
                .collect(),
        })
    }
}

/// How `aliexpress.ds.text.search` names the language the titles come in:
/// the locale of AliExpress's own site in it, English for a language it
/// has no site in.
pub fn search_locale(language: &str) -> &'static str {
    tracking_language(language).unwrap_or(TRACKING_ENGLISH)
}

impl SearchQuery {
    /// What the call is asked with, for a market.
    pub(crate) fn params(&self, market: &crate::Market) -> Vec<(&'static str, String)> {
        vec![
            ("keyWord", self.keyword.trim().to_owned()),
            ("local", search_locale(&market.language).to_owned()),
            ("countryCode", market.ship_to_country.to_ascii_uppercase()),
            ("currency", market.currency.to_ascii_uppercase()),
            ("categoryId", self.category_id.clone().unwrap_or_default()),
            ("sortBy", self.sort.param().to_owned()),
            ("pageSize", SEARCH_PAGE_SIZE.to_string()),
            ("pageIndex", self.page.max(1).to_string()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer as AliExpress gave it on 2026-12-08 (`cat tree`, to France,
    /// in euros), cut to two items: one rated, one not.
    fn answer() -> Value {
        serde_json::json!({ "aliexpress_ds_text_search_response": {
            "code": "00",
            "data": {
                "pageIndex": 1,
                "pageSize": 20,
                "totalCount": 4714,
                "products": { "selection_search_product": [
                    {
                        "originalPrice": "1653.33",
                        "originalPriceCurrency": "CNY",
                        "salePrice": "810.13",
                        "discount": "0%",
                        "itemMainPic": "https://ae-pic-a1.aliexpress-media.com/kf/S91d731be76244d96ae02cc127b45bb33u.jpg",
                        "title": "Medium Cat Tree",
                        "type": "search",
                        "score": "4.7",
                        "itemId": "1005012000945896",
                        "targetSalePrice": "114.39",
                        "cateId": "15,100006664,202251002,200003696",
                        "targetOriginalPriceCurrency": "EUR",
                        "evaluateRate": "93.3",
                        "salePriceFormat": "111,69€",
                        "orders": "1,000+",
                        "targetOriginalPrice": "233.45",
                        "itemUrl": "//www.aliexpress.com/item/1005012000945896.html?skuId=12000057245957630&pdp_ext_f=%7B%22sku_id%22%3A%2212000057245957630%22%7D?appkey=557078",
                        "salePriceCurrency": "CNY",
                    },
                    {
                        "itemMainPic": "//ae-pic-a1.aliexpress-media.com/kf/S2c59.jpg",
                        "title": "Flower Design Cat Tree",
                        "score": "",
                        "itemId": "1005010776869914",
                        "targetSalePrice": "158.40",
                        "cateId": "15,100006664",
                        "targetOriginalPriceCurrency": "EUR",
                        "evaluateRate": "",
                        "orders": "",
                        "itemUrl": "//www.aliexpress.com/item/1005010776869914.html",
                    },
                    { "title": "No number", "itemId": "" },
                ] },
            },
            "request_id": "0bb49d8517967611026654419",
        } })
    }

    #[test]
    fn a_page_is_read_as_aliexpress_answers_it() {
        let page = SearchPage::from_response(&answer()).unwrap();
        assert_eq!(page.total, 4714);
        assert_eq!(page.pages(), 236);
        assert_eq!(
            page.results,
            vec![
                SearchResult {
                    product_id: "1005012000945896".into(),
                    sku_id: Some("12000057245957630".into()),
                    title: "Medium Cat Tree".into(),
                    picture: Some(
                        "https://ae-pic-a1.aliexpress-media.com/kf/S91d731be76244d96ae02cc127b45bb33u.jpg".into()
                    ),
                    price_cents: Some(11_439),
                    currency: "EUR".into(),
                    orders: "1,000+".into(),
                    rating_tenths: Some(47),
                    praise_tenths: Some(933),
                    category_ids: vec![
                        "15".into(),
                        "100006664".into(),
                        "202251002".into(),
                        "200003696".into()
                    ],
                },
                SearchResult {
                    product_id: "1005010776869914".into(),
                    sku_id: None,
                    title: "Flower Design Cat Tree".into(),
                    picture: Some("https://ae-pic-a1.aliexpress-media.com/kf/S2c59.jpg".into()),
                    price_cents: Some(15_840),
                    currency: "EUR".into(),
                    orders: String::new(),
                    rating_tenths: None,
                    praise_tenths: None,
                    category_ids: vec!["15".into(), "100006664".into()],
                },
            ]
        );
        assert_eq!(page.results[0].own_category(), Some("200003696"));
    }

    #[test]
    fn a_page_past_the_last_is_empty_and_a_refusal_is_an_error() {
        // As AliExpress answers a page past the last.
        let past = serde_json::json!({ "aliexpress_ds_text_search_response": {
            "code": "00",
            "data": { "pageIndex": 1, "pageSize": 10, "totalCount": 0, "products": {} },
        } });
        assert_eq!(
            SearchPage::from_response(&past).unwrap(),
            SearchPage::default()
        );
        let refused = serde_json::json!({ "aliexpress_ds_text_search_response": {
            "code": "500", "msg": "system error",
        } });
        let err = SearchPage::from_response(&refused).unwrap_err();
        assert_eq!(err.code, "500");
        assert!(err.retryable);
        let bare = serde_json::json!({ "aliexpress_ds_text_search_response": { "code": "00" } });
        assert_eq!(
            SearchPage::from_response(&bare).unwrap_err().code,
            "response"
        );
    }

    #[test]
    fn a_search_is_asked_for_the_market() {
        let market = crate::Market {
            ship_to_country: "fr".into(),
            currency: "eur".into(),
            language: "fr".into(),
        };
        let query = SearchQuery {
            keyword: " arbre à chat ".into(),
            category_id: Some("200003696".into()),
            sort: SearchSort::Orders,
            page: 0,
        };
        assert_eq!(
            query.params(&market),
            vec![
                ("keyWord", "arbre à chat".to_owned()),
                ("local", "fr_FR".to_owned()),
                ("countryCode", "FR".to_owned()),
                ("currency", "EUR".to_owned()),
                ("categoryId", "200003696".to_owned()),
                ("sortBy", "orders,desc".to_owned()),
                ("pageSize", "20".to_owned()),
                ("pageIndex", "1".to_owned()),
            ]
        );
        // A language AliExpress has no site in is asked for in English.
        assert_eq!(search_locale("la"), "en_US");
        assert_eq!(search_locale("en"), "en_US");
    }

    #[test]
    fn a_rating_reads_in_tenths() {
        assert_eq!(tenths("4.7"), Some(47));
        assert_eq!(tenths("5"), Some(50));
        assert_eq!(tenths("100.0"), Some(1000));
        assert_eq!(tenths(""), None);
        assert_eq!(tenths("n/a"), None);
    }
}
