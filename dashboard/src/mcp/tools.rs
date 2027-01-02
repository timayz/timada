//! The tools of the MCP server: what each is called, what it takes, what
//! it needs of the key, and what it answers.
//!
//! A reading tool needs the permission the page it mirrors asks for. A
//! writing tool needs `proposals:prepare` and the permission to see what
//! it would change, and answers with the proposal it prepared: the change
//! itself waits for a person.

use serde_json::{Value, json};
use timada_core::format_amount;
use timada_google::{
    ACCESS_MERCHANT_CENTER, ACCESS_SEARCH_CONSOLE, AdsLine, KEPT_OUT, TUNED_ADS, Within,
    ads_account_of, ads_by_ad_group, ads_by_campaign, ads_by_product, ads_by_term, ads_totals,
    ads_within_campaign, day_before, last_ads_day, last_search_day, search_totals, top_pages,
    top_queries,
};
use timada_proposals::{
    FIELD_BODY, FIELD_DESCRIPTION, FIELD_META_DESCRIPTION, FIELD_META_TITLE, FIELD_NAME,
    FIELD_PRICE, KIND_ADS_EXCLUSION, KIND_CATEGORY, KIND_NEW_CATEGORY, KIND_PRODUCT,
};
use timada_tenancy::{
    PERMISSION_ALIEXPRESS_MANAGE, PERMISSION_DISCOUNTS_READ, PERMISSION_ORDERS_READ,
    PERMISSION_PAGES_READ, PERMISSION_PRODUCTS_READ, PERMISSION_PROPOSALS_PREPARE,
    PERMISSION_SHIPPING_MANAGE,
};

use super::{Caller, Refused};
use crate::proposals::{Draft, Refusal, prepare_marked};
use crate::sales_report::countries::{
    ads_by_country, campaign_countries, country_name, country_report,
};
use crate::sales_report::opening::openings;
use timada_tenancy::TenantState;

/// How many products, searches and pages a report names.
const TOP: i64 = 50;

/// One tool as a client is told of it.
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// What it needs of the key in the shop it is asked about.
    pub permissions: &'static [&'static str],
    /// Whether it prepares a proposal rather than only reading.
    pub writes: bool,
    /// Its arguments: name, kind, whether it must be given, what it says.
    pub arguments: &'static [(&'static str, &'static str, bool, &'static str)],
}

const SHOP: (&str, &str, bool, &str) = (
    "shop",
    "string",
    true,
    "The shop's slug, as list_shops gives it.",
);
const DAYS: (&str, &str, bool, &str) = (
    "days",
    "integer",
    false,
    "How many days back, 1 to 365. 28 when left out.",
);
const COUNTRY_OF_CAMPAIGN: (&str, &str, bool, &str) = (
    "country",
    "string",
    false,
    "The country whose campaign it is about: its two letters, as DE. The shop's home country when left out.",
);
const COUNTRY_OPENED: (&str, &str, bool, &str) = (
    "country",
    "string",
    false,
    "A country the shop opens beside the one it started in: its two letters, as DE. The shop's own when left out.",
);
const REASON: (&str, &str, bool, &str) = (
    "reason",
    "string",
    true,
    "Why, for the person who reads the proposal: what you read and what you expect of the change.",
);

/// One argument: name, kind, whether it must be given, what it says.
type Argument = (&'static str, &'static str, bool, &'static str);

impl Tool {
    /// The arguments of the tool that are lists, each with what one of its
    /// entries holds.
    fn lists(&self) -> &'static [(&'static str, &'static [Argument])] {
        match self.name {
            "propose_product_changes" => &[(
                "changes",
                &[
                    ("product_id", "string", true, "The product's id."),
                    (
                        "variant_id",
                        "string",
                        false,
                        "The variant the price is of, as get_product gives it; left out for a product sold as is.",
                    ),
                    (
                        "price",
                        "string",
                        false,
                        "The new price, as 19.90, in the product's currency.",
                    ),
                    (
                        "compare_at",
                        "string",
                        false,
                        "The price a reduction is shown against, as 24.90; empty announces none. Refused when not above the price, or above the lowest the thing was on sale at in the thirty days before its current price.",
                    ),
                    (
                        "meta_title",
                        "string",
                        false,
                        "The title search engines show.",
                    ),
                    (
                        "meta_description",
                        "string",
                        false,
                        "The description search engines show.",
                    ),
                    (
                        "category_id",
                        "string",
                        false,
                        "The category the product moves to: it leaves every one it is filed under.",
                    ),
                    (
                        "attribute",
                        "string",
                        false,
                        "The name of a fact of its table to set, with attribute_value. One more entry for each other fact of the same product.",
                    ),
                    (
                        "attribute_value",
                        "string",
                        false,
                        "The fact's value. Empty or left out removes the fact.",
                    ),
                ],
            )],
            "propose_words" => &[(
                "words",
                &[
                    (
                        "word",
                        "string",
                        true,
                        "The word as the main language writes it, as list_untranslated gives it.",
                    ),
                    (
                        "wording",
                        "string",
                        true,
                        "What the language reads for it. Empty to read it as the main language does.",
                    ),
                ],
            )],
            "propose_shipping_names" => &[(
                "names",
                &[
                    (
                        "method_id",
                        "string",
                        true,
                        "The shipping method's id, as list_shipping gives it.",
                    ),
                    (
                        "name",
                        "string",
                        true,
                        "What the language calls it. Empty to call it as the main language does.",
                    ),
                ],
            )],
            "propose_translations" => &[(
                "translations",
                &[
                    (
                        "product_id",
                        "string",
                        false,
                        "The product to word. One of product_id, category_id, page_id, article_id an entry.",
                    ),
                    ("category_id", "string", false, "The category to word."),
                    ("page_id", "string", false, "The page to word."),
                    ("article_id", "string", false, "The article to word."),
                    (
                        "name",
                        "string",
                        false,
                        "A product's or a category's name in the language. Needed the first time a thing is worded there, but for a country's wording (en-gb), which reads its language's where it says none.",
                    ),
                    (
                        "title",
                        "string",
                        false,
                        "A page's or an article's title in the language. Needed the first time it is worded there, but for a country's wording (en-gb), which reads its language's where it says none.",
                    ),
                    (
                        "slug",
                        "string",
                        false,
                        "What its address goes by in the language, as people there search it: lowercase words joined by hyphens. Left out, the name gives it. A page has none, nor has a country's wording (en-gb), which goes by its language's.",
                    ),
                    (
                        "description",
                        "string",
                        false,
                        "A product's or a category's description.",
                    ),
                    (
                        "body",
                        "string",
                        false,
                        "The text below a category's products.",
                    ),
                    ("summary", "string", false, "An article's summary."),
                    (
                        "text",
                        "string",
                        false,
                        "A page's or an article's text, in Markdown.",
                    ),
                    (
                        "meta_title",
                        "string",
                        false,
                        "The title search engines show.",
                    ),
                    (
                        "meta_description",
                        "string",
                        false,
                        "The description search engines show.",
                    ),
                    (
                        "questions",
                        "array",
                        false,
                        "The questions a category's page answers, each with a « question » and its « answer »: the list whole.",
                    ),
                    (
                        "image_alts",
                        "array",
                        false,
                        "What a product's pictures show, each with an « image_id » as get_product gives it and its « alt ».",
                    ),
                ],
            )],
            "propose_import" => &[("products", &[])],
            "propose_product_removal" => &[("variant_ids", &[])],
            "propose_product_change" => &[
                (
                    "attributes",
                    &[
                        (
                            "name",
                            "string",
                            true,
                            "The fact's name, 40 characters at most.",
                        ),
                        (
                            "value",
                            "string",
                            false,
                            "Its value, 400 characters at most. Empty or left out removes the fact.",
                        ),
                    ],
                ),
                (
                    "image_alts",
                    &[
                        ("image_id", "string", true, "The picture's id."),
                        (
                            "alt",
                            "string",
                            true,
                            "What it shows, 200 characters at most.",
                        ),
                    ],
                ),
            ],
            "propose_category_change" => &[(
                "questions",
                &[
                    ("question", "string", true, "The question, on one line."),
                    ("answer", "string", true, "Its answer, in plain text."),
                ],
            )],
            "propose_pricing_rule" => &[(
                "bands",
                &[
                    (
                        "up_to_cost",
                        "string",
                        true,
                        "The highest cost the band prices, as 10.00.",
                    ),
                    (
                        "multiplier",
                        "string",
                        true,
                        "What the cost is multiplied by, 1 to 100, as 3 or 2.5.",
                    ),
                    ("plus", "string", false, "An amount added, as 1.00."),
                    (
                        "rounding",
                        "string",
                        false,
                        "cent, 90, 99 or whole; cent when left out.",
                    ),
                ],
            )],
            "propose_order_replacement" => &[(
                "choices",
                &[
                    ("product_id", "string", true, "The product offered."),
                    (
                        "variant_id",
                        "string",
                        false,
                        "The variant offered, for a product that sells variants.",
                    ),
                ],
            )],
            "fetch_keywords" => &[("seeds", &[])],
            "fetch_first_results" => &[("keywords", &[])],
            "propose_study_checks" => {
                &[("brands", &[]), ("specialists", &[]), ("generalists", &[])]
            }
            _ => &[],
        }
    }

    /// The tool as `tools/list` names it.
    pub fn listed(&self) -> Value {
        let mut properties = serde_json::Map::new();
        let mut required = Vec::new();
        for (name, kind, needed, says) in self.arguments {
            properties.insert(
                (*name).to_owned(),
                json!({ "type": kind, "description": says }),
            );
            if *needed {
                required.push(*name);
            }
        }
        // What each entry of a list holds.
        for (name, items) in self.lists() {
            // A list of texts says nothing of its entries.
            if items.is_empty() {
                properties[*name]["items"] = json!({ "type": "string" });
                continue;
            }
            let mut entry = serde_json::Map::new();
            let mut needed = Vec::new();
            for (item, kind, must, says) in *items {
                entry.insert(
                    (*item).to_owned(),
                    json!({ "type": kind, "description": says }),
                );
                if *must {
                    needed.push(*item);
                }
            }
            properties[*name]["items"] =
                json!({ "type": "object", "properties": entry, "required": needed });
        }
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": { "type": "object", "properties": properties, "required": required },
            "annotations": { "readOnlyHint": !self.writes },
        })
    }
}

/// Every tool, the reading ones first.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "list_shops",
        description: "The shops this key covers, each with what the key may do there.",
        permissions: &[],
        writes: false,
        arguments: &[],
    },
    Tool {
        name: "list_categories",
        description: "A shop's categories: id, name, slug, the category above, how many products each holds, whether it is a draft or kept out of ads.",
        permissions: &[PERMISSION_PRODUCTS_READ],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "list_products",
        description: "A shop's products, the most recently changed first, 100 a page: id, name, slug, status, price. Narrow with a search, a category or a status. « cursor » reads the next page. With details, each also says the start of its description and how long it is, what search engines show, its categories, how many pictures and facts it has, and what it lacks; with missing, only the products that lack that one thing are answered, among up to 300 read a call; missing « own_name » answers those imported from the supplier and never renamed since, which still go by the supplier's title.",
        permissions: &[PERMISSION_PRODUCTS_READ],
        writes: false,
        arguments: &[
            SHOP,
            (
                "search",
                "string",
                false,
                "Matched anywhere in the name or the slug.",
            ),
            (
                "category_id",
                "string",
                false,
                "Only the products of this category.",
            ),
            ("status", "string", false, "draft, published or archived."),
            (
                "cursor",
                "string",
                false,
                "Where to go on from, as the answer before gave it.",
            ),
            (
                "details",
                "boolean",
                false,
                "true to read each product's texts and what it lacks.",
            ),
            (
                "missing",
                "string",
                false,
                "Only the products without this: description, meta_title, meta_description, category, picture, attributes, or own_name (still the supplier's title).",
            ),
        ],
    },
    Tool {
        name: "get_product",
        description: "One product as the shop holds it: its texts, what search engines show, its categories, the facts of its table (attributes), the ways it varies (options) and for each variant its price, the value it takes of each option, its code, its picture, whether it is on sale and in stock and what it costs the shop; its pictures with their addresses and what each is said to show; the supplier's item it came from; whether it is kept out of ads, in every country (`kept_out_of_ads`) or in some only (`kept_out_of_ads_in`); and for each thing it sells what it leaves and the return on ad spend at which an ad pays for itself, when its cost is known, for a draft too; and the same in each country the shop prices apart or said the costs of (`margins_by_country`): at the price paid there, with the VAT and the costs of a sale there, in the product's currency.",
        permissions: &[PERMISSION_PRODUCTS_READ],
        writes: false,
        arguments: &[SHOP, ("product_id", "string", true, "The product's id.")],
    },
    Tool {
        name: "supplier_settings",
        description: "What the shop buys for on AliExpress (country, currency, language) and how it prices what it imports: its rule by cost band, in words and in numbers, how far a price may sit from the rule's before a read changes it, and whether its orders are charged duty paid.",
        permissions: &[PERMISSION_ALIEXPRESS_MANAGE],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "sales_report",
        description: "What a shop sold over the last days (whole days of the shop's clock, today the last: from and to say which, and the sales and Google Ads' spend are of those same days), a row a currency: orders, revenue, refunds, profit where every sale says what it left, the goods a supplier could not fill in the orders placed over those days with the replacements offered for them, taken and refunded, and what Google Ads cost over the same days (the account is read once a day: spend_read_up_to is the last day read when that is before « to », today's spend never being there yet, and spend_held_from the first day held when the days asked for start before it). Then the same by the country the orders were delivered in (by_country), each beside what its own campaigns cost: the return on what the orders an ad brought there were paid, and what the country left once its ads are paid. By country, everything is in one currency (the Google Ads account's): a sale in another is counted in it at the euro reference rate of the day it was placed. A campaign timada did not create says no country (ad_spend_of_no_country). Then each country since the day it was opened, whatever the days asked for (since_opened): opened the first day one of its own campaigns cost something, what its campaigns cost since and what its orders left before ads since, how far ahead or behind it stands, the furthest it fell behind, and the first day what it left reached what it cost (paid_back_on), when it has. And the same sales by the kind of channel that brought the shopper last (by_channel_kind): paid-search, other-paid, organic-search, ai-assistants, social, mail, referral, direct, each with its part of the revenue, the products its orders bought and the pages of the shop their shoppers landed on (a page's revenue in the currency paid; the ten that brought the most of each, products_not_listed and landing_pages_not_listed say how many more there are), and the AI assistants one by one (ai_assistants: ChatGPT, Perplexity, Gemini, Copilot, Claude…), known by the address they tag their links with or the site the shopper came from. Only orders are read: the shop counts no visits (visits is null), and a shopper who did not allow measuring, or an assistant that does not say where it comes from, counts as direct.",
        permissions: &[PERMISSION_ORDERS_READ],
        writes: false,
        arguments: &[SHOP, DAYS],
    },
    Tool {
        name: "ads_report",
        description: "What a shop's Google Ads account cost and brought over the last days read: totals, then by campaign, by country (the campaigns of each added up), by ad group, by product and by search, each with cost, clicks, conversions and conversion value. Each country has its own campaigns: campaigns_held lists the ones timada created, each with its country, so a row of the report is told by its campaign's id. With country, the ad groups, products and searches are the ones of that country's Shopping campaign alone. Then that country's Shopping campaign as timada holds it (campaign; the home country's when none is named): its ad groups with their ids and what a click is paid in each, the devices' adjustments, the searches excluded.",
        permissions: &[PERMISSION_ORDERS_READ],
        writes: false,
        arguments: &[SHOP, DAYS, COUNTRY_OF_CAMPAIGN],
    },
    Tool {
        name: "search_console",
        description: "What Search Console says of a shop's site over the last days read: clicks, impressions and average position, then the most clicked queries and pages.",
        permissions: &[PERMISSION_PAGES_READ],
        writes: false,
        arguments: &[SHOP, DAYS],
    },
    Tool {
        name: "merchant_center",
        description: "Where a shop's products stand in Merchant Center as of its last read: how many are accepted, still looked at, refused or not sent, for Shopping ads and for the free listings. With country, where they stand in that country alone (a product the account holds and does not list for it counts as not sent): what the country's campaign waits for. Without, its countries together, where a product refused in one country is refused. countries lists the ones the read names.",
        permissions: &[PERMISSION_PAGES_READ],
        writes: false,
        arguments: &[
            SHOP,
            (
                "country",
                "string",
                false,
                "A country the products are listed for: its two letters, as DE. Every country together when left out.",
            ),
        ],
    },
    Tool {
        name: "launch_path",
        description: "A shop's launch path: every step between a shop with a name and a shop that is advertised, each done, to do or not checked, with what was found and whether it must hold before ads. With country, the path for opening that country beside the one the shop started in: its study, the language its storefront speaks there and what the catalog says in it, delivery, payments, VAT, legal pages, feed and campaign; its steps before ads must hold before that country's Shopping campaign is prepared. other_countries lists the countries the shop has such a path for (the ones its shipping methods name, and the ones it has a study for).",
        permissions: &[PERMISSION_ORDERS_READ],
        writes: false,
        arguments: &[SHOP, COUNTRY_OPENED],
    },
    Tool {
        name: "check_shop_name",
        description: "What ties a shop's name and the domain of its storefront to another country or language, a country at a time: small words of a language the country does not read (« des », « chez », « und »), a country or a city named, letters the country does not write, and a domain's ending that is another country's (.fr in Germany). Read from fixed lists: an ordinary noun passes, nothing is said of what a name means there, and English words are not held against a name. With name or domain, tries those in place of the shop's own, before propose_shop_name. Advice: nothing here refuses a name, and the step country_name of launch_path says where a member chose to keep it.",
        permissions: &[PERMISSION_ORDERS_READ],
        writes: false,
        arguments: &[
            SHOP,
            (
                "name",
                "string",
                false,
                "A name to try. The shop's own when left out.",
            ),
            (
                "domain",
                "string",
                false,
                "A domain to try, as shop.example. The storefront's own when left out.",
            ),
            (
                "countries",
                "array",
                false,
                "The countries to read them in, each by its two letters, as DE. When left out, the ones the shop has a path for (launch_path's other_countries).",
            ),
        ],
    },
    Tool {
        name: "check_market",
        description: "Asks for the market of a country the shop opens to be checked as a shopper there finds it: the country's feed lists products, every price and delivery is in one currency (another than the one the country pays in is told, and holds nothing back), a delivery price is given for the country, a shopper can pay, every product and category the feed names answers at its address in the country's language, and the product pages say their prices in the feed's currency, offer what the feed says is in stock and no more, and are worded in the feed's language. To run before ads start there; timada asks for it again by itself ten minutes after a new storefront is deployed, and mails the shop's managers when that check fails. The check fetches the storefront's pages for a minute at most and says how many it did not read: what it found is read with launch_path (the step market_check of that country), which also holds the country's campaign back until it passed, or until a member passed over what it found on the country's page. Refused while a check asked for is still running, and for the country the shop started in, whose path has no such step.",
        permissions: &[PERMISSION_ORDERS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "country",
                "string",
                true,
                "The country to check: its two letters, as DE.",
            ),
        ],
    },
    Tool {
        name: "checkpoints",
        description: "A shop's target and its checkpoints (days 21, 45, 90 and 120 of its first campaign): what each read, what its numbers say, what was decided, and which comes next. With country, the checkpoints of a country the shop opened beside the first: days 21, 45 and 90 of that country's own Shopping campaign, judged on the country's thresholds; the target and the thirty days' profit are the shop's alone. thresholds says what each checkpoint is judged on: for a country, the ones it said for itself (own true) and the shop's for the others.",
        permissions: &[PERMISSION_ORDERS_READ],
        writes: false,
        arguments: &[SHOP, COUNTRY_OPENED],
    },
    Tool {
        name: "list_pages",
        description: "A shop's pages (legal notice, terms of sale, privacy, delivery and returns, about): id, title, address and whether each is published.",
        permissions: &[PERMISSION_PAGES_READ],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "get_page",
        description: "One page of a shop, whole: its title, its text in Markdown, what search engines show, and whether it is published.",
        permissions: &[PERMISSION_PAGES_READ],
        writes: false,
        arguments: &[SHOP, ("page_id", "string", true, "The page's id.")],
    },
    Tool {
        name: "list_shipping",
        description: "How a shop ships and takes things back: its shipping methods (name, price, countries, the goods' worth from which it is free) and its return terms (days, who pays for the way back). The launch path asks for one method at least and for return terms.",
        permissions: &[PERMISSION_SHIPPING_MANAGE],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "country_settings",
        description: "What a shop holds of its countries: the ones it prices apart, each with its currency, its multiplier, its ending and what its imported products start from (the shop's price, or what the supplier asks delivered there), and what a sale costs the shop beyond the goods, usually and in each country that says otherwise. What propose_pricing_rule with « country » and propose_country_costs prepare a change of.",
        permissions: &[PERMISSION_PRODUCTS_READ],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "storefront_settings",
        description: "The languages a shop's storefront is read in (the main one, the others, and the ones worded for a country, as en-gb), and what its robots.txt tells the crawlers of AI companies. What propose_language and propose_crawlers prepare a change of.",
        permissions: &[PERMISSION_PAGES_READ],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "list_studies",
        description: "The niche studies of the key's user, the latest first: name, country, verdict, keywords kept, search volume and break-even return.",
        permissions: &[],
        writes: false,
        arguments: &[],
    },
    Tool {
        name: "list_keyword_places",
        description: "Where a niche study may be searched: the countries the keyword source has every figure for (volume, cost per click, difficulty, intent), each with its languages, and the languages any other country may be asked in, where it has search volumes and costs per click alone. Free. Read it before fetch_keywords starts a study in a country.",
        permissions: &[],
        writes: false,
        arguments: &[],
    },
    Tool {
        name: "get_study",
        description: "One niche study of the key's user, whole: its seeds, what its keywords came to (with, under « not_checked », what the keyword source could not give for its country), the kept ones (main and long-tail, the most searched first) and the dropped ones by reason, its verdict, each test of its score with what a test not checked yet waits for (a volume test is « too_small » where the market is too small for its threshold to judge), who holds the first results (site by site with the main keywords each was found for and its place, and main keyword by main keyword with the sites of its first results in order; « without_specialist » names the main keywords whose every site is marked a generalist, where a narrower niche could start from: they are what fetch_keywords takes as seeds, with « narrowed_from » this study's id), the study it was narrowed from and the studies narrowed from it, the study it was made from for another country with the seed each of its seeds stands for, the countries its niche is studied in side by side once there are two (« countries »: each one's verdict, kept keywords, cost per click, difficulty, what one sale leaves at that country's costs, who holds its first results, and its seeds with the seed of the first study each stands for), and what an agent suggested that waits.",
        permissions: &[],
        writes: false,
        arguments: &[(
            "study_id",
            "string",
            true,
            "The study's id, as list_studies gives it.",
        )],
    },
    Tool {
        name: "list_proposals",
        description: "The proposals that wait for a person on a shop, the latest prepared first, 100 a page: what each would change, why, what prepared it and whether this key did (yours). « cursor » reads the next page. Narrow to one kind, or to what waits about one product or category (subject_id).",
        permissions: &[PERMISSION_PROPOSALS_PREPARE],
        writes: false,
        arguments: &[
            SHOP,
            (
                "kind",
                "string",
                false,
                "Only the proposals of this kind: product, category, new_category, import, ads_bid, and so on.",
            ),
            (
                "subject_id",
                "string",
                false,
                "Only what waits about this product or category, by its id.",
            ),
            (
                "cursor",
                "string",
                false,
                "Where to go on from, as the answer before gave it.",
            ),
        ],
    },
    Tool {
        name: "list_offers",
        description: "A shop's checkout offers, active or not: the product (and variant) one unit of which each prices, at what price, what the cart must hold, what it costs in each country the shop prices apart (« countries »: no price there means shoppers of that country are not offered it), its first and last day, whether shoppers are offered it now, and how many orders took it (the orders that count: a cancelled one does not; an order placed before orders named their offers is not counted).",
        permissions: &[PERMISSION_DISCOUNTS_READ],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "list_discounts",
        description: "A shop's discount codes, active or not: what each takes off, for a fixed amount what it is worth in each other currency the shop sells in (« other_currencies »: worked out once at the euro reference rate of the day, or typed by a person; no amount there means shoppers who pay in that currency get nothing off yet), its first and last day, how many orders it serves at most, and how many orders used it.",
        permissions: &[PERMISSION_DISCOUNTS_READ],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "list_imports",
        description: "The AliExpress items a shop asked to import, as its « AliExpress » page lists them, the latest asked for first, 100 at most: each with its number, where it stands (importing, linked, failed, unlinked), the product it made, and for a failed one why nothing was imported. An approved import proposal that made no product is found here as failed. propose_import takes a failed item again.",
        permissions: &[PERMISSION_ALIEXPRESS_MANAGE],
        writes: false,
        arguments: &[
            SHOP,
            (
                "status",
                "string",
                false,
                "Only the imports that stand so: failed, importing, linked or unlinked. All of them when left out.",
            ),
        ],
    },
    Tool {
        name: "list_unfilled_orders",
        description: "The orders of a shop that hold goods their supplier can no longer fill, nothing offered to the shopper for them yet, while goods may still be replaced: an order whose payment is only held, until its supplier has an order for it, and a paid one (« paid »), whose shopper is refunded what a replacement leaves them owed. The one that ends soonest first, 25 at most, with whether more wait. Each with its id and reference, the country it ships to, its currency, the time an offer must be made before (none for a paid order), whether the rest of the order was bought, and for each of the goods missing what it is, how many, what one was sold for, why the supplier cannot fill it, the time it is refunded on its own in a paid order when nothing is offered for it (« refund_after »: the shop's days, counted for each of the goods from when it was found missing or its offer taken back), and the candidates: the shop's products that could go in its place (another combination of the same product, then what its categories hold), the nearest in price first, with what is on hand, each at what the order's country pays for it in the order's currency where the shop prices that country apart. propose_order_replacement takes one to three of them. Beside them, under « not_placed », the paid orders their supplier holds no order for (never asked, on its way, refused, or not found there), each with what was charged and what went back already, what is to be done of it (« to_do »: a member places it, connects AliExpress first, sends it, or nothing as it is placed on its own), and the time it is cancelled on its own and the rest refunded: no offer is made for those. An order whose money all went back is in neither list.",
        permissions: &[PERMISSION_ORDERS_READ],
        writes: false,
        arguments: &[SHOP],
    },
    Tool {
        name: "search_supplier",
        description: "Searches AliExpress with the company's account, as the shop's « Find products » page does: twenty results a page for a keyword, in the shop's market, each with its number, title, picture, price, orders, rating, and whether the shop sells it already (in_shop, which also says an import of it failed, and why). The price, the rating and the delivery asked narrow the page read, not the search: ask the next page for more. A page is one call of the part of the day's calls to AliExpress the searches have, and so is each delivery read (delivery, within_days, ships_from, no_border): once it is spent the tool says in how long to search again. The same search asked again within ten minutes costs nothing. propose_import takes the numbers found.",
        permissions: &[PERMISSION_ALIEXPRESS_MANAGE],
        writes: false,
        arguments: &[
            SHOP,
            (
                "keyword",
                "string",
                false,
                "What to look for, in the language the shop buys in. Needed unless ae_category is given.",
            ),
            (
                "ae_category",
                "string",
                false,
                "One of AliExpress's own categories, by its number as a result gives it, to search only.",
            ),
            (
                "sort",
                "string",
                false,
                "« orders » for the most ordered first. AliExpress's own order when left out.",
            ),
            ("page", "integer", false, "From 1. The first when left out."),
            (
                "min_price",
                "string",
                false,
                "The lowest price kept, as 12.50, in the currency the shop buys in.",
            ),
            (
                "max_price",
                "string",
                false,
                "The highest price kept, as 12.50.",
            ),
            (
                "min_rating",
                "string",
                false,
                "The lowest rating kept, in stars, as 4.5. Leaves out what nobody rated yet.",
            ),
            (
                "within_days",
                "integer",
                false,
                "Delivered within this many days at the latest. Reads each result's delivery, and leaves out what AliExpress gives no delay for.",
            ),
            (
                "ships_from",
                "string",
                false,
                "Shipped from this country, by its two letters (CN). Reads each result's delivery, and leaves out what AliExpress gives no country for.",
            ),
            (
                "no_border",
                "boolean",
                false,
                "true to keep only what crosses no border on its way to the shop's market: shipped from that country, or from inside the EU for a country of the EU. No duty is owed on those. Reads each result's delivery, and leaves out what AliExpress gives no country for.",
            ),
            (
                "delivery",
                "boolean",
                false,
                "true to read what delivering each result costs and takes: one more call a result.",
            ),
            (
                "ships_to",
                "string",
                false,
                "Search for this country in place of the one the shop buys for, by its two letters (BE): what AliExpress sells and delivers there, in the shop's currency. The shop's own when left out.",
            ),
        ],
    },
    Tool {
        name: "get_supplier_item",
        description: "Reads one AliExpress item by its number or its address, with the company's account, and prepares nothing: its title, its pictures, the facts the supplier gives, each combination with the values it takes (which size, which colour), what the supplier charges, what it costs delivered and the price the shop's rule gives it, what delivery costs and takes and from where, what a sale would leave, and whether the shop sells it already. Two calls of the part of the day's calls to AliExpress the imports have. search_supplier finds items by words, not by number: this is how a link is read.",
        permissions: &[PERMISSION_ALIEXPRESS_MANAGE],
        writes: false,
        arguments: &[
            SHOP,
            (
                "product",
                "string",
                true,
                "The AliExpress product number, or its address.",
            ),
            (
                "ships_to",
                "string",
                false,
                "Read it for this country in place of the one the shop buys for, by its two letters (BE). The shop's own when left out.",
            ),
        ],
    },
    Tool {
        name: "withdraw_proposal",
        description: "Takes back a proposal this key prepared, while it still waits: it ends as withdrawn and nobody has to answer it. Only for what this very key prepared; what a person, a rule or another key prepared is a member's to refuse. A second proposal about the same fields of a product or a category withdraws the first by itself: this is for a mistake with nothing to put in its place.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE],
        writes: true,
        arguments: &[
            SHOP,
            (
                "proposal_id",
                "string",
                true,
                "The proposal's id, as the tool that prepared it or list_proposals gave it.",
            ),
            (
                "reason",
                "string",
                false,
                "Why, for whoever reads the proposal's history.",
            ),
        ],
    },
    Tool {
        name: "propose_product_change",
        description: "Prepares a change to a product for a person to approve: any of its name, description, search engines' title and description, price, the price a reduction is shown against, the category it is filed under, the facts of its table (attributes) and what its pictures are said to show; or, with « country », what it costs in a country the shop prices apart, and the price a reduction is shown against there. Nothing changes until it is approved. Give only the fields to change. A name or a description written through this tool is declared as written by a machine once approved, as Merchant Center asks; the merchant can take the mark off on the product's page.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("product_id", "string", true, "The product's id."),
            ("name", "string", false, "Its new name."),
            ("description", "string", false, "Its new description."),
            (
                "meta_title",
                "string",
                false,
                "The title search engines show.",
            ),
            (
                "meta_description",
                "string",
                false,
                "The description search engines show.",
            ),
            (
                "price",
                "string",
                false,
                "Its new price, as 19.90, in the product's currency. Only for a product sold as is. With « country »: what it costs there, in that country's currency, or empty to leave it to the country's rule again.",
            ),
            (
                "compare_at",
                "string",
                false,
                "The price a reduction is shown against, struck through beside the price, as 24.90; empty announces none. Only for a product sold as is (propose_product_changes takes a variant's). The shop refuses one that is not above the price, or above the lowest the product was on sale at in the thirty days before its current price: a reduction is measured from a price shoppers really had. With « country »: the same for the price typed there, above it and at most the lowest that country was shown over the thirty days before that price.",
            ),
            (
                "country",
                "string",
                false,
                "A country the shop prices apart, by its two letters, as GB: the change is the price typed for that country alone, which stands before the one its rule gives. Give « price », « compare_at » or both with it, and nothing else of the product.",
            ),
            (
                "variant_id",
                "string",
                false,
                "With « country », for a product that sells variants: the variant the price is for.",
            ),
            (
                "category_id",
                "string",
                false,
                "The category it moves to, as list_categories gives it: it leaves every one it is filed under.",
            ),
            (
                "attributes",
                "array",
                false,
                "Facts of its table to set, by name: one that exists takes the value, a new name is added, an empty value removes it. The others stay.",
            ),
            (
                "image_alts",
                "array",
                false,
                "What pictures are said to show, by the picture's id as get_product gives it.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_product_changes",
        description: "Prepares the same kind of change for many products in one call, a hundred at most: prices (a product's, or each variant's), the price a reduction is shown against, what search engines show, the category a product moves to, and the facts of its table. With « country »: the prices typed for that country alone, for many products at once. One proposal a product, all in one batch a person reads and answers together, with the reason said once. A product the shop would refuse is named under left_out and the others are prepared. A price that would sell below break-even, where the product's cost is known, is prepared but marked.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "changes",
                "array",
                true,
                "One entry a product; one more a variant whose price changes.",
            ),
            (
                "country",
                "string",
                false,
                "A country the shop prices apart, by its two letters, as GB: every entry is then a price typed for that country (« price », « compare_at », « variant_id »), in its currency, and nothing else of the product. An empty price leaves the thing to the country's rule again.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_category_change",
        description: "Prepares a change to a category for a person to approve: any of its name, description, the text below its products, search engines' title and description, the category above it, the questions its page answers, and whether campaigns show its products. Give only what changes.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("category_id", "string", true, "The category's id."),
            ("name", "string", false, "Its new name."),
            ("description", "string", false, "Its new description."),
            ("body", "string", false, "The text below its products."),
            (
                "meta_title",
                "string",
                false,
                "The title search engines show.",
            ),
            (
                "meta_description",
                "string",
                false,
                "The description search engines show.",
            ),
            (
                "parent_id",
                "string",
                false,
                "The category it moves under, as list_categories gives it. Empty for the top level.",
            ),
            (
                "questions",
                "array",
                false,
                "The questions its page answers below the products, in order: they replace the ones it has. An empty list takes them off.",
            ),
            (
                "kept_out_of_ads",
                "boolean",
                false,
                "true so campaigns leave out every product of the category; false to show them again.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_category_removal",
        description: "Prepares retiring a category for good, for a person to approve: once approved it leaves the shop's menu and its pages, and its address is free. Refused while live categories sit under it: move or retire those first. The products filed under it stay in the shop; the answer says how many there are, and they are better moved first (propose_product_changes).",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("category_id", "string", true, "The category's id."),
            REASON,
        ],
    },
    Tool {
        name: "propose_product_removal",
        description: "Prepares taking a product out of the shop for a person to approve: once approved it is archived for good, off sale and out of every listing, and its address is free. Or, with variant_ids, prepares removing only those variants of it (the ones priced far from the others, say): the product stays with the rest. Removing every variant is refused: remove the product.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("product_id", "string", true, "The product's id."),
            (
                "variant_ids",
                "array",
                false,
                "The variants to remove, as get_product gives them. Left out, the product itself is removed.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_category",
        description: "Prepares a new category for a person to approve. Once approved it is created as a draft, kept back from shoppers until someone publishes it.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("name", "string", true, "The category's name."),
            (
                "parent_id",
                "string",
                false,
                "The category above it; left out for the top level.",
            ),
            (
                "meta_title",
                "string",
                false,
                "The title search engines show.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_ads_exclusion",
        description: "Prepares keeping a product out of ads for a person to approve. The product stays in the shop; once approved the shopping feed says campaigns leave it out. With country, in that country's ads alone: its own feeds mark it and the other countries' go on showing it, for a product that costs its clicks there and sells elsewhere (refused for a country that has no feed of its own, as in a shop with one feed for every country: leave country out there). Without, in every country. For every product of a category at once, propose_category_change takes kept_out_of_ads.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_ORDERS_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("product_id", "string", true, "The product's id."),
            (
                "country",
                "string",
                false,
                "Two letters, as DE: keep it out of this country's ads alone, where the country has a feed of its own. Left out, out of every country's.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_ads_bid",
        description: "Prepares a change of bid in a country's Shopping campaign for a person to approve: the most a click of an ad group is paid (ad_group_id with max_cpc; the ad group says the country), or how much more or less a click on a kind of device is paid in a country (device with adjustment, and country). ads_report names the ad groups and what each holds under campaign, a country at a time. Refused while the campaign is in its first three weeks.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_ORDERS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "ad_group_id",
                "string",
                false,
                "The ad group's id, as ads_report gives it.",
            ),
            (
                "max_cpc",
                "string",
                false,
                "The most a click is paid there, as 0.32, in the account's currency.",
            ),
            ("device", "string", false, "mobile, tablet or desktop."),
            (
                "adjustment",
                "string",
                false,
                "How much less (-55) or more (20) a click on the device is paid, in %, -90 to 900. Empty for none.",
            ),
            COUNTRY_OF_CAMPAIGN,
            REASON,
        ],
    },
    Tool {
        name: "propose_ads_negative_term",
        description: "Prepares excluding a search from a country's Shopping campaign for a person to approve: once approved that country's campaign no longer shows for it, the others still do. ads_report with country names the searches that brought clicks there. Refused while the campaign is in its first three weeks.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_ORDERS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "search",
                "string",
                true,
                "The search to exclude, exactly as ads_report gives it.",
            ),
            COUNTRY_OF_CAMPAIGN,
            REASON,
        ],
    },
    Tool {
        name: "propose_ads_campaign",
        description: "Prepares a campaign of the shop in one country for a person to approve: Standard Shopping with one ad group a category, showing that country's feed (kind shopping), a small Search campaign on the shop's own name, written in the country's language (kind brand), or, once the country's Shopping campaign runs, a Demand Gen campaign that shows the same feed where people are not searching, under one ad signed with the shop's logo, Google setting the bids (kind demand). Each country has its own campaign, with its own budget, bids and pause. A setting left out takes what the dashboard's form starts from. Nothing is sent to Google Ads until it is approved. Refused, with what is missing, while the shop is not ready (launch_path says what holds), while one waits already, and once the country has one.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_ORDERS_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("kind", "string", true, "shopping, brand or demand."),
            (
                "name",
                "string",
                false,
                "What Google Ads calls it: a name no other campaign of the shop has, each country's its own (the one proposed when left out carries the country).",
            ),
            (
                "daily_budget",
                "string",
                false,
                "What it may spend in a day, as 10.00, in the account's currency.",
            ),
            (
                "bid",
                "string",
                false,
                "Shopping and brand: the most a click is paid, to start with, as 0.30.",
            ),
            (
                "country",
                "string",
                false,
                "The country it is for and shows in: its two letters, as DE, among the ones the shop delivers to. The shop's home country when left out.",
            ),
            (
                "feed_label",
                "string",
                false,
                "Shopping and demand: the label Merchant Center knows that country's feed under. The country's two letters when left out.",
            ),
            (
                "language",
                "string",
                false,
                "Brand and demand: the two letters of the language the ad is written in, among the ones the shop's pages are read in. The country's own when left out.",
            ),
            (
                "phone_adjustment",
                "string",
                false,
                "Shopping only: how much less or more a click on a phone is paid, in %.",
            ),
            (
                "tablet_adjustment",
                "string",
                false,
                "Shopping only: the same on a tablet.",
            ),
            (
                "start",
                "string",
                false,
                "paused or live. Paused when left out.",
            ),
            (
                "ad_groups",
                "string",
                false,
                "Shopping only: one ad group a line, a category's id, a space, the ad group's name.",
            ),
            (
                "keywords",
                "string",
                false,
                "Brand only: the searches the ad shows for, a line each.",
            ),
            (
                "headlines",
                "string",
                false,
                "Brand only: three to fifteen headlines, a line each, 30 characters at most.",
            ),
            (
                "descriptions",
                "string",
                false,
                "Brand only: two to four descriptions, a line each, 90 characters at most.",
            ),
            (
                "headline",
                "string",
                false,
                "Demand only: the ad's one headline, 40 characters at most.",
            ),
            (
                "description",
                "string",
                false,
                "Demand only: the ad's one description, 90 characters at most.",
            ),
            (
                "business_name",
                "string",
                false,
                "Demand only: the name the ad is signed with, 25 characters at most. The shop's name when left out.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_ad_address",
        description: "Prepares leading the ad of a country's campaign on the shop's name (kind brand), or of its Demand Gen campaign (kind demand), where the shop would send it today, for a person who may manage the ads to approve. An ad leads to the address the shop had for its country the day the campaign was created: /en?country=GB while the shop had no address for the United Kingdom, /en-gb once it has. ads_report names each campaign with where its ad leads (« ad_leads_to ») and, when the shop would send it elsewhere today, where (« ad_would_lead_to »). Once approved the ad's final URL is changed at Google Ads, which then looks at the ad again: it may stop showing until then. An ad led elsewhere at Google Ads by hand is left as it is. When the same change waits already, that proposal is named and none is added. Refused when the ad already leads there, or where a member chose over it.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_ORDERS_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("kind", "string", true, "brand or demand."),
            COUNTRY_OF_CAMPAIGN,
            REASON,
        ],
    },
    Tool {
        name: "fetch_keywords",
        description: "Fetches the keywords of seeds for a niche study of the key's user: one that exists (study_id), or one started here (name, country, language), or one started here from main keywords of another no specialist holds (name, narrowed_from: that study's country and language, its sale to start from, and a link back to it), or another of theirs made again for another country (name, country, language, country_of: the same niche searched elsewhere, with that study's sale, brands and count of products to start from; seeds are what that country searches, up to twenty, of which the first five are fetched now; with country_of, country and language and no seeds, nothing is fetched and no study started: the writer drafts what that country would search for each seed of that study, one paid call for the whole list counted in the day's budget for text drafts, for you to check and give back as seeds). The country is one list_keyword_places names, or any other by its two letters where the source has search volumes alone; a study is not started where it has nothing, nor left behind when not one seed could be fetched. Costs money: each seed is a paid call to the keyword source, made now, unless a fetch of the same seed, country and language made not long ago answers it for free. Only for a key its user let spend; counted against that user's cap of the day and the platform's, and refused with the cap named when there is no room.",
        permissions: &[],
        writes: true,
        arguments: &[
            (
                "study_id",
                "string",
                false,
                "A study of the key's user to add the seeds to. Left out, one is started.",
            ),
            ("name", "string", false, "The name of the study to start."),
            (
                "country",
                "string",
                false,
                "Its country, two letters, as FR: list_keyword_places says which the source has every figure for.",
            ),
            ("language", "string", false, "Its language, as fr."),
            (
                "narrowed_from",
                "string",
                false,
                "A study of the key's user the one started is narrowed from: the seeds are main keywords of it, as get_study names them in « without_specialist ». Its country and language are the new study's.",
            ),
            (
                "country_of",
                "string",
                false,
                "A study of the key's user the one started is made from, for the country and language given: the same niche, searched elsewhere.",
            ),
            (
                "stand_for",
                "array",
                false,
                "With country_of: for each of « seeds », in their order, the seed of that study it stands for; an empty text for a seed the country has of its own. The two studies are then read side by side, seed by seed.",
            ),
            (
                "words_excluded",
                "array",
                false,
                "With country_of: the words that drop a keyword, in the new country's language. Left out, that study's are kept as they are.",
            ),
            (
                "seeds",
                "array",
                false,
                "One to five seed keywords; with country_of, up to twenty. Left out with country_of, the writer drafts them and nothing is fetched; needed in every other case.",
            ),
        ],
    },
    Tool {
        name: "propose_study_checks",
        description: "Suggests the checks a study's owner makes by hand: brands whose keywords to drop, how many good products the supplier has, and which sites of the first results are specialist shops or generalists. A study belongs to its user and to no shop: the suggestion waits on the study's own page, and nothing of it counts until its owner takes it there.",
        permissions: &[],
        writes: true,
        arguments: &[
            ("study_id", "string", true, "The study's id."),
            (
                "brands",
                "array",
                false,
                "Brands whose keywords are another shop's.",
            ),
            (
                "products_at_the_supplier",
                "integer",
                false,
                "How many good products the supplier has for the niche.",
            ),
            (
                "specialists",
                "array",
                false,
                "Sites of the first results that are specialist shops of the niche, by domain.",
            ),
            (
                "generalists",
                "array",
                false,
                "Sites of the first results that are generalists, by domain.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_study_sale",
        description: "Suggests the typical sale a study is scored from: the price a shopper would pay, what the supplier charges, and what a sale costs beyond the goods (delivery, the border, VAT, fixed costs, the payment provider). The margin and cost-per-click tests of the score read it, and stay « not checked » without it. Like the hand checks, it waits on the study's own page, and nothing of it counts until its owner takes it there. The answer says what one such sale would leave.",
        permissions: &[],
        writes: true,
        arguments: &[
            ("study_id", "string", true, "The study's id."),
            (
                "currency",
                "string",
                false,
                "The currency of every amount, as EUR. The study's own when left out.",
            ),
            (
                "price",
                "string",
                true,
                "The average price a shopper would pay, VAT included, as 59.90.",
            ),
            (
                "supplier_cost",
                "string",
                true,
                "What the supplier charges for one, as 21.40.",
            ),
            (
                "delivery",
                "string",
                false,
                "What sending one costs, as 4.50. Nothing when left out.",
            ),
            (
                "border_charge",
                "string",
                false,
                "What the border charges for one whatever it is worth, as 2.00.",
            ),
            (
                "border_share_percent",
                "string",
                false,
                "What the border takes of the supplier's charge, in %, as 15.",
            ),
            (
                "vat_percent",
                "string",
                false,
                "The VAT rate in the price, in %, as 20.",
            ),
            (
                "fixed_costs",
                "string",
                false,
                "The share of the shop's fixed costs one sale carries, as 1.50.",
            ),
            (
                "payment_fee_percent",
                "string",
                false,
                "What the payment provider keeps of the price, in %, as 1.5.",
            ),
            (
                "payment_fee_fixed",
                "string",
                false,
                "And for each payment whatever its amount, as 0.25.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_page",
        description: "Prepares a page for a person to approve: a new one (title, text, and an address if it should not come from the title), written as a draft that someone publishes; or, with page_id, a change to one that exists (any of its title, its text, search engines' title and description). The text is Markdown. Legal pages have to say what is true of the shop's company: the reason should say what was assumed, for the person who reads it.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PAGES_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "page_id",
                "string",
                false,
                "The page to change, as list_pages gives it. Left out, a new page is written.",
            ),
            (
                "title",
                "string",
                false,
                "Its title. Needed for a new page.",
            ),
            ("body", "string", false, "Its text, in Markdown."),
            (
                "slug",
                "string",
                false,
                "A new page's address. From the title when left out.",
            ),
            (
                "meta_title",
                "string",
                false,
                "The title search engines show. For a page that exists.",
            ),
            (
                "meta_description",
                "string",
                false,
                "The description search engines show. For a page that exists.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_shipping_method",
        description: "Prepares a way to ship for a person to approve: its name, what sending a parcel costs, where it ships, and the goods' worth from which it is free. Once approved shoppers are offered it at the checkout. list_shipping names the ones the shop has.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_SHIPPING_MANAGE],
        writes: true,
        arguments: &[
            SHOP,
            ("name", "string", true, "What shoppers read, as Colissimo."),
            (
                "price",
                "string",
                false,
                "What sending a parcel costs, as 4.90. Free when left out.",
            ),
            ("currency", "string", true, "The currency, as EUR."),
            (
                "countries",
                "string",
                false,
                "Where it ships: two-letter countries, as FR, BE. Every country when left out.",
            ),
            (
                "free_above",
                "string",
                false,
                "The goods' worth from which it is free, as 50.00. Never when left out.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_return_terms",
        description: "Prepares the shop's return terms for a person to approve: how many days a buyer has to send something back, and who pays for the way back. Once approved the storefront's pages and what it tells search engines are written from them.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_SHIPPING_MANAGE],
        writes: true,
        arguments: &[
            SHOP,
            ("days", "integer", true, "Days from the delivery, 1 to 365."),
            ("paid_by", "string", true, "shop or buyer."),
            REASON,
        ],
    },
    Tool {
        name: "propose_pricing_rule",
        description: "Two rules, by whether « country » is given. With « country » (the key needs products:read): prepares pricing that country apart, or changing how, for a person who may manage products to approve: its shoppers pay in « currency », and a price nobody typed is the shop's price in that currency × « multiplier », moved up to « ending »; once approved every product's price there is worked out again by it, the typed ones aside, and what is left out stays as it is (for a country not priced apart yet: its own currency, × 1.00, to the cent). « basis » says what the products linked to a supplier's item start from there; « close » alone prepares closing the country, whose shoppers then pay the shop's own price again. country_settings gives the countries priced apart. Without « country » (the key needs aliexpress:manage): prepares how the shop prices what it imports, for a person who may manage its AliExpress settings to approve: the whole rule, replacing the one supplier_settings answers. price = cost × multiplier + plus, then rounded; a band prices the costs up to its « up_to_cost » that no lower band takes, « above » the costs past the last band (or every cost when there is no band). Once approved, what the shop imports next is priced by it, and each read of the supplier brings a linked product's price to the rule's when it sits further from it than the shop's price tolerance: say in the reason what it does to the prices already there.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE],
        writes: true,
        arguments: &[
            SHOP,
            (
                "country",
                "string",
                false,
                "A country's two letters, as GB: the rule is that country's prices, not the import rule. Give « currency », « multiplier » and « ending » with it, never « above » or « bands ».",
            ),
            (
                "currency",
                "string",
                false,
                "With « country »: the currency its shoppers pay in, as GBP. One of the currencies the shop prices in.",
            ),
            (
                "multiplier",
                "string",
                false,
                "With « country »: what the shop's price, once in that currency, is multiplied by, from 0.50 to 5.00, as 1.10.",
            ),
            (
                "ending",
                "string",
                false,
                "With « country »: what a price worked out is moved up to: cent (as it falls), 90, 99, whole (a whole unit) or 9 (a whole unit ending in 9).",
            ),
            (
                "basis",
                "string",
                false,
                "With « country »: what the products linked to an item of the supplier's start from there: price (the shop's price, as every other product) or cost (what the supplier asks for the item delivered there, priced by the import rule, from each product's next read on). Left as it is when not given.",
            ),
            (
                "close",
                "boolean",
                false,
                "With « country », and nothing else of the rule: true prepares closing the country. Its shoppers pay the shop's own price again, in the shop's currency.",
            ),
            (
                "above",
                "object",
                false,
                "Needed without « country ». The rule past the last band: « multiplier » (1 to 100, as 1.3), and where wanted « plus » (an amount added, as 1.00) and « rounding » (cent, 90, 99 or whole; cent when left out).",
            ),
            (
                "bands",
                "array",
                false,
                "Up to 10 cost bands, each with « up_to_cost » (as 10.00) and its rule: « multiplier », « plus », « rounding ». None for one rule whatever the cost.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_country_costs",
        description: "Prepares what a sale to one country costs the shop where that is not its usual, for a person who may manage products to approve: sending a parcel there, its border (an amount for one kind of item in a parcel, a share of the goods' worth, or both: a country that says one of the two says the whole of its border, and the shop's usual for the other no longer counts there), the payment fee there, and what turning the amount into the shop's currency costs. Amounts are in the currency of the shop's usual costs, which country_settings gives with what each country says already. Give only what changes: what is left out stays, and an empty value is the shop's usual again. Once approved, margins, break-evens and what the ads of that country are judged on count it.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "country",
                "string",
                true,
                "The country's two letters, as GB.",
            ),
            (
                "shipping",
                "string",
                false,
                "What sending a parcel there costs, as 6.50.",
            ),
            (
                "import",
                "string",
                false,
                "What its border charges for one kind of item in a parcel, whatever it is worth, as 2.00. Given without « import_share », where the country has none either, its border takes no share.",
            ),
            (
                "import_share",
                "string",
                false,
                "What its border charges as a percentage of what the goods are worth, as 12. Given without « import », where the country has none either, its border takes no amount beside it.",
            ),
            (
                "fee_percent",
                "string",
                false,
                "The percentage the payment provider keeps of an amount paid from there, as 2.9.",
            ),
            (
                "fee_fixed",
                "string",
                false,
                "What it keeps of each payment whatever its amount, as 0.30.",
            ),
            (
                "conversion",
                "string",
                false,
                "The percentage turning the amount paid there into the shop's currency costs, as 2; empty where the country pays in the shop's currency.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_crawlers",
        description: "Prepares what the storefront's robots.txt tells the crawlers that gather pages to train AI models, for a person who may manage the pages to approve: welcome, or kept out of the whole shop. It changes nothing for search engines nor for the crawlers an AI assistant sends to answer its user, which stay welcome: those are what bring visitors. storefront_settings gives the choice as it stands.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PAGES_READ],
        writes: true,
        arguments: &[
            SHOP,
            ("training", "string", true, "« welcome » or « kept out »."),
            REASON,
        ],
    },
    Tool {
        name: "propose_language",
        description: "Prepares one more language the storefront is read in, for a person who may manage the pages to approve: a language (de), or one worded for a country (en-gb), which is one more set of addresses (/en-gb/…) search engines are told is that country's, and says only what the country says differently. Once approved the storefront shows it at once, whatever is left to write in it: its texts are then prepared with propose_translations, propose_words and propose_shipping_names, which take a country's wording as a language. Taking a language off stays a person's. storefront_settings gives the languages as they stand.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PAGES_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "language",
                "string",
                true,
                "The language's two letters, as de, or a language and a country, as en-gb.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_shop_name",
        description: "Prepares a new name for the shop, for a person who may manage it to approve. Its address (the slug) stays as it is: moving it is a separate setting of the shop.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE],
        writes: true,
        arguments: &[
            SHOP,
            ("name", "string", true, "The shop's new name."),
            REASON,
        ],
    },
    Tool {
        name: "propose_study_link",
        description: "Prepares linking a niche study of the key's user to a shop, for a person to approve: once approved, the shop goes by that study for the study's country and language. A study stays its user's; a shop goes by one study a country and language, the last linked, so a study made again for another country (fetch_keywords with country_of) is linked beside the first one, not in its place. The launch path's first step (« A niche study says go ») reads the study of the country the shop started with.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "study_id",
                "string",
                true,
                "The study's id, as list_studies gives it.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "fetch_first_results",
        description: "Asks who holds the first results of a study's main keywords, which the competition test of its score reads: every main keyword that still wants its search (get_study says how many under still_to_search), or only the ones named. Costs money: one paid search a keyword, only for a key its user let spend, counted against that user's cap of the day and the platform's as fetch_keywords is, and refused keyword by keyword with the cap named once there is no room. The searches are made one after the other off the call: the answer says how many were asked for, how many came back while it waited, and what they cost so far; get_study reads the rest as they come.",
        permissions: &[],
        writes: true,
        arguments: &[
            ("study_id", "string", true, "The study's id."),
            (
                "keywords",
                "array",
                false,
                "Main keywords of the study to search, as get_study names them. Every one that still wants its results when left out.",
            ),
            (
                "again",
                "boolean",
                false,
                "true to search again those already searched. Costs again.",
            ),
        ],
    },
    Tool {
        name: "draft_text",
        description: "Asks the writer for the texts of a product (its name, description, search engines' title and description) or of a category, written for a search. Costs money: one paid call, made now, only for a key its user let spend, within the shop's cap of the day and the platform's. The texts wait as the proposal the writer prepares, which says what they state that the shop's data does not; nothing changes until a person approves it.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "product_id",
                "string",
                false,
                "The product to write for. Or give category_id.",
            ),
            ("category_id", "string", false, "The category to write for."),
            (
                "keyword",
                "string",
                false,
                "The search the texts are written for. Its own name when left out.",
            ),
        ],
    },
    Tool {
        name: "list_untranslated",
        description: "What a shop does not say whole yet in one of its other languages: its products, its categories, its pages or its articles, each with the fields its translation leaves empty where the main language says something (« untranslated » when nothing of it is said there yet); or, with what « words », the words its products share that the language does not read yet (option names and values, facts), and with « shipping_methods » the shipping methods it has no name for. A page marked « placeholder » holds a seed's words that say what to write, not the shop's text: all of it is still to translate, and a shop's legal pages (legal notice, terms of sale) are a person's to check for the country's law. One marked « main_placeholder » still holds a seed's words in the main language itself: it is to write there first, a translation of it would say what to write once more. With texts, each comes with what the main language says in those fields, 25 a call, to translate from. Read from each thing's own texts, 100 a call: « cursor » goes on. Pages and articles need pages:read too, shipping methods shipping:manage.",
        permissions: &[PERMISSION_PRODUCTS_READ],
        writes: false,
        arguments: &[
            SHOP,
            (
                "language",
                "string",
                true,
                "One of the shop's other languages, two letters, as de.",
            ),
            (
                "what",
                "string",
                false,
                "products, categories, pages, articles, words (of options and facts, shared by the products) or shipping_methods. products when left out.",
            ),
            (
                "texts",
                "boolean",
                false,
                "true to read what the main language says in each missing field.",
            ),
            (
                "cursor",
                "string",
                false,
                "Where to go on from, as the answer before gave it.",
            ),
        ],
    },
    Tool {
        name: "propose_words",
        description: "Prepares what one of the shop's other languages reads for the words its products share, for a person to approve: the names of their options (« Couleur »), the values these take (« Rose foncé »), the labels and the values of the facts of their tables. A word is worded once for the whole shop, on every product that carries it and in the filters of the listings; a hundred words a call, one proposal. list_untranslated with what « words » says which the language does not read yet.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "language",
                "string",
                true,
                "One of the shop's other languages, two letters, as de.",
            ),
            ("words", "array", true, "One entry a word."),
            REASON,
        ],
    },
    Tool {
        name: "propose_shipping_names",
        description: "Prepares what one of the shop's other languages calls its shipping methods, for a person to approve: one proposal for the methods named. A method not named there is called as the main language calls it.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_SHIPPING_MANAGE],
        writes: true,
        arguments: &[
            SHOP,
            (
                "language",
                "string",
                true,
                "One of the shop's other languages, two letters, as de.",
            ),
            ("names", "array", true, "One entry a shipping method."),
            REASON,
        ],
    },
    Tool {
        name: "propose_translations",
        description: "Prepares what products, categories, pages or articles say in one of the shop's other languages, for a person to approve: a hundred things a call at most, one proposal a thing, all in one batch a person reads and answers together, with the reason said once. Give only what you word: a field left out keeps what the translation holds, and one the translation leaves empty is read in the main language. The first translation of a thing gives its name (a page's or an article's title). Write the words people of that language search, not a word-for-word rendering: the address (slug) too. A thing the shop would refuse is named under left_out and the others are prepared. A product's name or description written through this tool is declared as written by a machine in that language once approved, as Merchant Center asks of the feed there; the merchant can take the mark off on the product's translations. Needs products:read for products and categories, pages:read for pages and articles.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE],
        writes: true,
        arguments: &[
            SHOP,
            (
                "language",
                "string",
                true,
                "One of the shop's other languages, two letters, as de.",
            ),
            ("translations", "array", true, "One entry a thing to word."),
            REASON,
        ],
    },
    Tool {
        name: "draft_translation",
        description: "Asks the writer for what a product, a category, a page or an article says in one of the shop's other languages: every text its translation leaves empty, and its address there, worded for what people of that language search (the keywords of the study linked to the shop for that language, when there is one) rather than rendered word for word. Costs money: one paid call, made now, only for a key its user let spend, within the shop's cap of the day and the platform's; the answer says what it cost and which search it was written for. The texts wait as a proposal; nothing changes until a person approves it, and a product's name or description is then declared as written by a machine in that language. To word things yourself at no cost, use propose_translations. Needs products:read for a product or a category, pages:read for a page or an article.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE],
        writes: true,
        arguments: &[
            SHOP,
            (
                "language",
                "string",
                true,
                "One of the shop's other languages, two letters, as de.",
            ),
            (
                "product_id",
                "string",
                false,
                "The product to translate. One of product_id, category_id, page_id, article_id.",
            ),
            ("category_id", "string", false, "The category to translate."),
            ("page_id", "string", false, "The page to translate."),
            ("article_id", "string", false, "The article to translate."),
            (
                "keyword",
                "string",
                false,
                "The search to write for. Left out, the writer picks the one that fits among the study's.",
            ),
        ],
    },
    Tool {
        name: "propose_import",
        description: "Prepares importing AliExpress products into a category for a person to approve, ten a call at most, by their number or address. Each is read from AliExpress first, so its proposal says its picture, what the supplier charges and for delivery, the price the shop's rule gives it and what a sale would leave. Once approved a product is imported as a draft, priced by that rule: nothing is published until a person publishes it. One the shop sells already, or that cannot be read, is named under left_out. An approved import may still make no product, when AliExpress then refuses the item or does not answer for a day: list_imports says which failed and why, and such an item may be proposed again.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_PRODUCTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "products",
                "array",
                true,
                "AliExpress product numbers, or their addresses.",
            ),
            (
                "category_id",
                "string",
                true,
                "The category the drafts go in, as list_categories gives it.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_offer",
        description: "Prepares a checkout offer for a person to approve: one unit of a product below its price while the cart holds something else. Give the product, the price and the last day. Or prepares stopping an offer that exists: give deactivate alone. The answer says what the offer leaves on the product where its cost is known; one that would sell below cost is not prepared. A proposal never writes a crossed-out price: what a shop shows as a reduction is the merchant's to decide.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_DISCOUNTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "product_id",
                "string",
                false,
                "The product one unit of which is offered.",
            ),
            (
                "variant_id",
                "string",
                false,
                "The variant offered, for a product that sells variants.",
            ),
            (
                "price",
                "string",
                false,
                "What the one unit costs, as 9.90, in the product's currency: below its price.",
            ),
            (
                "title",
                "string",
                false,
                "What the checkout says above it, 80 characters at most. The product's name when left out.",
            ),
            (
                "requires_product_id",
                "string",
                false,
                "Offered only while the cart holds this product too.",
            ),
            (
                "min_subtotal",
                "string",
                false,
                "Offered only while the rest of the cart is worth this much, as 30.00.",
            ),
            (
                "starts",
                "string",
                false,
                "Its first day, as 2026-12-01. At once when left out.",
            ),
            (
                "ends",
                "string",
                false,
                "Its last day, included, as 2026-12-24. An offer always has one.",
            ),
            (
                "deactivate",
                "string",
                false,
                "The id of an offer that exists, to stop offering it. Given alone.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_discount",
        description: "Prepares a discount code for a person to approve: a percentage or an amount off, with its dates and its limits. Or prepares stopping a discount that exists: give deactivate alone.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_DISCOUNTS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "code",
                "string",
                false,
                "The code shoppers type: 3 to 32 letters, digits, - and _.",
            ),
            (
                "percent",
                "string",
                false,
                "A percentage off, as 10 or 12.5. Or give amount.",
            ),
            (
                "amount",
                "string",
                false,
                "An amount off, as 5.00, with currency.",
            ),
            (
                "currency",
                "string",
                false,
                "The currency of the amount, as EUR.",
            ),
            (
                "starts",
                "string",
                false,
                "Its first day, as 2026-12-01. At once when left out.",
            ),
            (
                "ends",
                "string",
                false,
                "Its last day, included. No end when left out.",
            ),
            (
                "max_uses",
                "integer",
                false,
                "How many orders it serves at most, 1 to 10000. No limit when left out.",
            ),
            (
                "once_per_email",
                "boolean",
                false,
                "One order a shopper's e-mail.",
            ),
            (
                "deactivate",
                "string",
                false,
                "The id of a discount that exists, to stop shoppers from using it. Given alone.",
            ),
            REASON,
        ],
    },
    Tool {
        name: "propose_order_replacement",
        description: "Prepares what the shopper of an order is offered in place of goods its supplier can no longer fill, for a person who may manage the orders to approve: one to three other products of the shop, in the order the shopper reads them, as list_unfilled_orders gives the goods and their candidates. The shopper is told nothing while it waits. For a paid order the offer has a deadline all the same: goods nothing was offered for within the shop's days are refunded on their own (« refund_after » in list_unfilled_orders), so a proposal nobody approved by then ends in a refund, and expires with it. Once approved, each choice is checked where it is sold and where it is bought, the offer is made and the shopper is mailed it; they take one of the choices or their money back for the goods. A cheaper choice costs them less, a dearer one is sent at the price they paid. An offer that cannot be made any more (a choice no longer on sale or out of stock, the hold on the payment about to end) fails the proposal, with why. A second call about the same goods stands in place of the first.",
        permissions: &[PERMISSION_PROPOSALS_PREPARE, PERMISSION_ORDERS_READ],
        writes: true,
        arguments: &[
            SHOP,
            (
                "order_id",
                "string",
                true,
                "The order's id, as list_unfilled_orders gives it.",
            ),
            (
                "product_id",
                "string",
                true,
                "The product of the goods missing.",
            ),
            (
                "variant_id",
                "string",
                false,
                "Their variant, for goods sold as one.",
            ),
            (
                "choices",
                "array",
                true,
                "One to three products to offer, the first the shopper reads first: each with its « product_id », and its « variant_id » for a product that sells variants.",
            ),
            REASON,
        ],
    },
];

/// The text argument `name`, when it was given.
pub(super) fn text<'a>(arguments: &'a Value, name: &str) -> Option<&'a str> {
    arguments[name].as_str()
}

/// The text argument `name`, which the tool cannot do without.
/// Whether the argument `name` was given at all, whatever it holds.
pub(super) fn is_given(arguments: &Value, name: &str) -> bool {
    !arguments[name].is_null()
}

pub(super) fn needed<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, Refused> {
    text(arguments, name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Refused::Arguments(format!("Give « {name} ».")))
}

/// How many products, and how many landing pages, a kind of channel lists
/// in `sales_report`: the answer says how many more there are.
const KIND_ROWS: usize = 10;

/// What `sales_report` says of the sales paid in one currency.
pub(super) fn sales_said(total: &timada_orders::SalesTotals) -> Value {
    json!({
        "currency": total.currency,
        "orders": total.orders,
        "revenue": amount(total.revenue_cents),
        "refunded": amount(total.refunded_cents),
        "items": total.items,
        // Known only when every order says what it left.
        "profit": (total.orders > 0 && total.costed_orders == total.orders)
            .then(|| amount(total.profit_cents)),
        // In every order placed over the days, cancelled since or not:
        // the sales at stake, and what the replacements kept of them.
        "goods_supplier_could_not_fill": total.unfilled,
        "replacements_offered": total.replacements_offered,
        "replacements_taken": total.replacements_accepted,
        "replacements_refunded": total.replacements_refunded,
    })
}

/// The days a report looks back over.
fn days(arguments: &Value) -> Result<u32, Refused> {
    match &arguments["days"] {
        Value::Null => Ok(28),
        Value::Number(days) => days
            .as_u64()
            .filter(|days| (1..=365).contains(days))
            .map(|days| days as u32)
            .ok_or_else(|| Refused::Arguments("« days » is 1 to 365.".to_owned())),
        _ => Err(Refused::Arguments("« days » is a number.".to_owned())),
    }
}

/// A count of hundredths as an amount, kept apart from its currency.
fn amount(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    format!("{sign}{}", format_amount(cents.unsigned_abs()))
}

/// What Google Ads counted for one line.
fn ads_figures(line: &AdsLine) -> Value {
    let figures = line.figures();
    json!({
        "cost": amount(figures.cost_cents()),
        "impressions": figures.impressions,
        "clicks": figures.clicks,
        "conversions": figures.conversions_milli as f64 / 1_000.0,
        "conversion_value": amount(figures.value_cents()),
        "return_on_ad_spend": figures.return_hundredths().map(|back| back as f64 / 100.0),
    })
}

/// Prepares `draft` for the caller and answers with the proposal.
async fn proposed(
    caller: &Caller<'_>,
    tenant_id: &str,
    mut draft: Draft,
) -> Result<Value, Refused> {
    draft.source = caller.source();
    let earlier = super::proposals::earlier(caller, tenant_id, &draft)
        .await
        .map_err(|why| Refused::Tool(format!("Not prepared: {why}.")))?;
    match prepare_marked(caller.store, tenant_id, caller.user_id, draft, caller.now).await {
        Ok((id, warnings)) => {
            let mut prepared = json!({
                "proposal_id": id,
                "status": "waiting",
                "note": "Prepared. Nothing changes until a person approves it on the dashboard.",
            });
            // What this key prepared before about the same fields no
            // longer waits beside it.
            let replaced = super::proposals::replace(caller, tenant_id, &earlier, &id).await?;
            if !replaced.is_empty() {
                prepared["replaced"] = json!(replaced);
                prepared["note"] = json!(
                    "Prepared, in place of what this key had prepared about the same fields: those are withdrawn. Nothing changes until a person approves it on the dashboard."
                );
            }
            // What the person will see marked on it.
            if !warnings.is_empty() {
                prepared["marked"] = json!(warnings);
            }
            Ok(prepared)
        }
        Err(Refusal::Other(err)) => Err(Refused::Fault(err)),
        Err(refusal) => Err(Refused::Tool(format!("Not prepared: {refusal}."))),
    }
}

/// The fields of `named` the arguments give, each with its value.
fn given(arguments: &Value, named: &[&str]) -> Vec<(String, String)> {
    named
        .iter()
        .filter_map(|field| Some(((*field).to_owned(), text(arguments, field)?.to_owned())))
        .collect()
}

/// What `sales_report` answers for `shop`. A function of its own, called
/// on the heap: its reading holds a great deal, and the tools' own function
/// is close to what a thread's stack holds.
async fn sales_report(
    caller: &Caller<'_>,
    shop: &timada_tenancy::TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let (db, tenant_id) = (caller.db, shop.id.as_str());
    let days = days(arguments)?;
    // The same days for the sales and for what the ads cost: whole
    // days of the shop's clock, today the last, as its sales page
    // counts them. Hours back from now on one side and dates on
    // the other set a day's sales against no spend (#1116).
    let (first_day, today, period) = {
        use jiff::ToSpan;
        let zone =
            jiff::tz::TimeZone::get(shop.shop_time_zone()).unwrap_or(jiff::tz::TimeZone::UTC);
        let today = jiff::Timestamp::from_second(caller.now as i64)
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
            .to_zoned(zone.clone())
            .date();
        let first = today
            .checked_sub((i64::from(days) - 1).days())
            .unwrap_or(today);
        let period = crate::app::t::slug::sales::period_of_days(&zone, first, today);
        (first, today, period)
    };
    let totals: Vec<Value> = timada_orders::sales_totals(db, tenant_id, period)
        .await?
        .iter()
        .map(sales_said)
        .collect();
    let (first, last) = (first_day.to_string(), today.to_string());
    let mut ads = match ads_account_of(db, tenant_id).await? {
        Some(customer_id) => {
            let spent = ads_totals(db, tenant_id, &customer_id, &first, &last).await?;
            json!({ "currency": spent.currency, "cost": amount(spent.figures().cost_cents()), "days_read": spent.days })
        }
        None => Value::Null,
    };
    // Country by country, each beside what its own campaigns cost.
    let campaigns = campaign_countries(caller.store, tenant_id).await?;
    let countries = country_report(
        db,
        caller.deps.rates,
        &campaigns,
        tenant_id,
        period,
        (&first, &last),
    )
    .await?;
    let by_country: Vec<Value> = countries
        .rows
        .iter()
        .map(|row| {
            json!({
                "country": row.country,
                "name": row.name(),
                "orders": row.orders,
                "revenue": amount(row.revenue_cents),
                "refunded": amount(row.refunded_cents),
                "items": row.items,
                // Known only when every order says what it left.
                "profit": (row.orders > 0 && row.costed_orders == row.orders)
                    .then(|| amount(row.profit_cents)),
                "orders_from_google_ads": row.ad_orders,
                "revenue_from_google_ads": amount(row.ad_revenue_cents),
                // None for a country with no campaign of its own.
                "ad_spend": row.spend_cents.map(amount),
                "return_on_ad_spend": row.return_hundredths().map(|back| back as f64 / 100.0),
                // What has to be sold there for 1 left before ads, from
                // the country's own orders: a return above it earns.
                "break_even_return_on_ad_spend": row
                    .break_even_hundredths()
                    .map(|even| even as f64 / 100.0),
                "profit_after_ads": row.after_ads_cents().map(amount),
            })
        })
        .collect();
    // Each country since the day it was opened, up to today.
    let opened = openings(db, caller.deps.rates, &campaigns, tenant_id, &last).await?;
    let since_opened: Vec<Value> = opened
        .rows
        .iter()
        .map(|row| {
            json!({
                "country": row.country,
                "name": row.name(),
                // The first day one of its campaigns cost something.
                "opened_on": row.opened_on,
                "may_have_opened_earlier": row.or_earlier,
                "days_open": row.days,
                "orders": row.orders,
                "orders_without_costs": row.orders - row.costed_orders,
                "revenue": amount(row.revenue_cents),
                "ad_spend": amount(row.spend_cents),
                "left_before_ads": amount(row.margin_cents),
                "ahead_or_behind": amount(row.ahead_cents()),
                "furthest_behind": amount(row.deepest_cents),
                "paid_back_on": row.paid_back_on,
                "paid_back_after_days": row.paid_back_after_days,
            })
        })
        .collect();
    // By the kind of channel that brought the shopper, the AI
    // assistants one by one.
    // On the heap: the report's reading is a large future, and this
    // function's own is close to what a thread's stack holds.
    let report = Box::pin(crate::sales_report::ad_report(
        db,
        caller.deps.rates,
        tenant_id,
        period,
        &first,
        &last,
    ))
    .await?;
    // The account is read once a day: where its days do not cover
    // the ones asked for, the answer says which it holds.
    if !ads.is_null() {
        ads["spend_read_up_to"] = json!(report.spend_read_to);
        ads["spend_held_from"] = json!(report.spend_from);
        ads["spend_not_read_yet"] = json!(report.spend_unread);
    }
    let kinds = &report.kinds;
    let summed = |sums: &crate::sales_report::kinds::Sums| {
        json!({
            "orders": sums.orders,
            "revenue": amount(sums.revenue_cents),
            "refunded": amount(sums.refunded_cents),
            // Known only when every order says what it left.
            "profit": sums.whole_profit_cents().map(amount),
        })
    };
    let by_channel_kind: Vec<Value> = kinds
        .rows
        .iter()
        .map(|row| {
            let mut said = summed(&row.sums);
            said["kind"] = json!(row.kind.key());
            said["name"] = json!(row.kind.label());
            said["share_of_revenue_percent"] =
                json!(kinds.share_bps(row.kind).map(|bps| bps as f64 / 100.0));
            // What the cut leaves out is counted, so ten are not
            // read as all there is.
            said["products_not_listed"] =
                json!(kinds.products_of(row.kind).skip(KIND_ROWS).count());
            said["landing_pages_not_listed"] =
                json!(kinds.landings_of(row.kind).skip(KIND_ROWS).count());
            said["products"] = kinds
                .products_of(row.kind)
                .take(KIND_ROWS)
                .map(|product| {
                    json!({
                        "product_id": product.product_id,
                        "name": product.name,
                        "assistant": product.channel.assistant,
                        "quantity": product.quantity,
                        "sales": amount(product.sales_cents),
                        "profit": product.whole_profit_cents().map(amount),
                    })
                })
                .collect();
            said["landing_pages"] = kinds
                .landings_of(row.kind)
                .take(KIND_ROWS)
                .map(|page| {
                    json!({
                        // None when the arrival did not say.
                        "path": page.landing,
                        "assistant": page.channel.assistant,
                        "orders": page.orders,
                        "revenue": amount(page.revenue_cents),
                        "currency": page.currency,
                    })
                })
                .collect();
            said
        })
        .collect();
    let assistants: Vec<Value> = kinds
        .assistants
        .iter()
        .map(|row| {
            let mut said = summed(&row.sums);
            said["assistant"] = json!(row.name);
            said
        })
        .collect();
    Ok(json!({
        "days": days,
        "from": first,
        "to": last,
        "sales": totals,
        "google_ads": ads,
        "by_channel_kind": {
            "currency": report.currency,
            "products_and_landing_pages_listed_a_kind": KIND_ROWS,
            "kinds": by_channel_kind,
            "ai_assistants": assistants,
            "ai_assistants_told_apart": timada_orders::known_assistants().collect::<Vec<_>>(),
            // Nothing counts who came and did not buy.
            "visits": Value::Null,
            "currencies_counted_in_it": report.converted,
            "currencies_left_out": report.left_out,
            "sales_left_out": report.left_out_said,
        },
        "since_opened": {
            "currency": opened.currency,
            "countries": since_opened,
            "currencies_counted_in_it": opened.converted,
            "currencies_left_out": opened.left_out,
            "sales_left_out": opened.left_out_said,
        },
        "by_country": {
            "currency": countries.currency,
            "countries": by_country,
            "ad_spend_of_no_country": amount(countries.other_spend_cents),
            // Counted in the currency above, each sale at the
            // euro reference rate of its day.
            "currencies_counted_in_it": countries.converted,
            // No rate says what they are worth: not counted.
            "currencies_left_out": countries.left_out,
            "sales_left_out": countries.left_out_said,
        },
    }))
}

/// Answers the tool `name` for `caller`.
pub async fn call(caller: &Caller<'_>, name: &str, arguments: &Value) -> Result<Value, Refused> {
    let Some(tool) = TOOLS.iter().find(|tool| tool.name == name) else {
        return Err(no_such_tool());
    };
    // The shop asked about, with what the tool needs of the key there.
    let shop = match tool.arguments.first() {
        Some(first) if first.0 == "shop" => Some(
            caller
                .shop(needed(arguments, "shop")?, tool.permissions)
                .await?,
        ),
        _ => None,
    };
    // A group of tools a function, each on the heap: no frame holds every
    // tool's temporaries (#1236). A new tool goes in the group it reads
    // with, and one whose own body is long gets a function of its own.
    match name {
        "list_shops"
        | "list_categories"
        | "list_products"
        | "get_product"
        | "supplier_settings"
        | "propose_product_change"
        | "propose_category_change"
        | "propose_category_removal"
        | "propose_product_removal"
        | "propose_product_changes"
        | "propose_category" => Box::pin(catalog_tools(caller, &shop, name, arguments)).await,
        "sales_report" | "ads_report" | "search_console" | "merchant_center" => {
            Box::pin(report_tools(caller, &shop, name, arguments)).await
        }
        "launch_path" | "check_market" | "checkpoints" => {
            Box::pin(launch_tools(caller, &shop, name, arguments)).await
        }
        "list_studies"
        | "get_study"
        | "list_keyword_places"
        | "fetch_keywords"
        | "propose_study_checks"
        | "propose_study_sale"
        | "propose_study_link"
        | "fetch_first_results" => Box::pin(study_tools(caller, &shop, name, arguments)).await,
        "list_proposals" | "withdraw_proposal" | "list_offers" | "list_discounts"
        | "propose_offer" | "propose_discount" => {
            Box::pin(offer_tools(caller, &shop, name, arguments)).await
        }
        "list_pages"
        | "get_page"
        | "list_shipping"
        | "country_settings"
        | "storefront_settings"
        | "propose_country_costs"
        | "propose_crawlers"
        | "propose_language"
        | "propose_page"
        | "propose_shipping_method"
        | "propose_return_terms"
        | "check_shop_name"
        | "propose_shop_name"
        | "propose_pricing_rule" => Box::pin(shop_tools(caller, &shop, name, arguments)).await,
        "draft_text"
        | "draft_translation"
        | "list_untranslated"
        | "propose_words"
        | "propose_shipping_names"
        | "propose_translations" => Box::pin(wording_tools(caller, &shop, name, arguments)).await,
        "list_imports"
        | "list_unfilled_orders"
        | "propose_order_replacement"
        | "search_supplier"
        | "get_supplier_item"
        | "propose_import" => Box::pin(supply_tools(caller, &shop, name, arguments)).await,
        "propose_ads_exclusion"
        | "propose_ads_bid"
        | "propose_ads_negative_term"
        | "propose_ads_campaign"
        | "propose_ad_address" => Box::pin(ads_tools(caller, &shop, name, arguments)).await,
        _ => Err(no_such_tool()),
    }
}

/// What a name no tool bears is answered.
fn no_such_tool() -> Refused {
    Refused::Arguments("No such tool.".to_owned())
}

/// What the catalog holds, and what is proposed of a product or a category.
async fn catalog_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    let db = caller.db;
    Ok(match name {
        "list_shops" => {
            let shops: Vec<Value> = caller
                .shops()
                .await?
                .iter()
                .map(|shop| {
                    let held: Vec<&str> = caller
                        .key
                        .shops
                        .iter()
                        .filter(|covered| covered.tenant_id == shop.id)
                        .flat_map(|covered| &covered.permissions)
                        .map(String::as_str)
                        // What the user no longer holds, the key does not.
                        .filter(|permission| shop.can(caller.user_id, permission))
                        .collect();
                    json!({ "slug": shop.slug, "name": shop.name, "permissions": held })
                })
                .collect();
            json!({ "shops": shops })
        }
        "list_categories" => {
            let categories: Vec<Value> = timada_catalog::categories_of_tenant(db, tenant_id)
                .await?
                .iter()
                .map(|category| {
                    json!({
                        "id": category.id,
                        "name": category.name,
                        "slug": category.slug,
                        "parent_id": category.parent_id,
                        "products": category.product_count,
                        "draft": category.draft,
                        "kept_out_of_ads": category.out_of_ads,
                    })
                })
                .collect();
            json!({ "categories": categories })
        }
        "list_products" => super::products::list(caller, tenant_id, arguments).await?,
        "get_product" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            super::products::get(caller, shop, arguments).await?
        }
        "supplier_settings" => {
            super::products::supplier_settings(shop.as_ref().expect("a tool that takes a shop"))
        }
        "propose_product_change" if is_given(arguments, "country") => {
            let draft = Box::pin(super::markets::price_draft(caller, tenant_id, arguments)).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "propose_product_change" | "propose_category_change" => {
            let product = name == "propose_product_change";
            let (kind, id, fields): (&str, &str, &[&str]) = if product {
                (
                    KIND_PRODUCT,
                    "product_id",
                    &[
                        FIELD_NAME,
                        FIELD_DESCRIPTION,
                        FIELD_META_TITLE,
                        FIELD_META_DESCRIPTION,
                        FIELD_PRICE,
                        timada_proposals::FIELD_COMPARE_AT,
                    ],
                )
            } else {
                (
                    KIND_CATEGORY,
                    "category_id",
                    &[
                        FIELD_NAME,
                        FIELD_DESCRIPTION,
                        FIELD_BODY,
                        FIELD_META_TITLE,
                        FIELD_META_DESCRIPTION,
                    ],
                )
            };
            let mut values = given(arguments, fields);
            let subject_id = needed(arguments, id)?;
            let placed = if product {
                values.extend(super::products::facts_and_texts(arguments)?);
                super::catalog::product_place(caller, tenant_id, arguments).await?
            } else {
                super::catalog::category_place(caller, tenant_id, subject_id, arguments).await?
            };
            values.extend(placed.values);
            if values.is_empty() {
                return Err(Refused::Arguments(
                    "Give at least one field to change.".to_owned(),
                ));
            }
            let draft = Draft {
                kind: kind.to_owned(),
                subject_id: subject_id.to_owned(),
                values,
                reason: needed(arguments, "reason")?.to_owned(),
                facts: placed.facts,
                ..Draft::default()
            };
            proposed(caller, tenant_id, draft).await?
        }
        "propose_category_removal" => {
            let (draft, products) =
                super::catalog::category_removal(caller, tenant_id, arguments).await?;
            let mut prepared = proposed(caller, tenant_id, draft).await?;
            prepared["products_filed_under_it"] = json!(products);
            prepared
        }
        "propose_product_removal" => {
            let draft = super::catalog::product_removal(caller, tenant_id, arguments).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "propose_product_changes" => {
            Box::pin(super::bulk::product_changes(caller, tenant_id, arguments)).await?
        }
        "propose_category" => {
            let mut values = vec![(FIELD_NAME.to_owned(), needed(arguments, "name")?.to_owned())];
            values.extend(given(arguments, &[FIELD_META_TITLE]));
            let draft = Draft {
                kind: KIND_NEW_CATEGORY.to_owned(),
                subject_id: text(arguments, "parent_id").unwrap_or_default().to_owned(),
                values,
                reason: needed(arguments, "reason")?.to_owned(),
                ..Draft::default()
            };
            proposed(caller, tenant_id, draft).await?
        }
        _ => return Err(no_such_tool()),
    })
}

/// What was sold, and what Google says of the shop.
async fn report_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    Ok(match name {
        "sales_report" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            Box::pin(sales_report(caller, shop, arguments)).await?
        }
        "ads_report" => Box::pin(ads_report(caller, tenant_id, arguments)).await?,
        "search_console" => Box::pin(search_console(caller, tenant_id, arguments)).await?,
        "merchant_center" => Box::pin(merchant_center(caller, tenant_id, arguments)).await?,
        _ => return Err(no_such_tool()),
    })
}

/// The path to a first sale and its checkpoints.
async fn launch_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    Ok(match name {
        "launch_path" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            Box::pin(launch_path(caller, shop, arguments)).await?
        }
        "check_market" => Box::pin(check_market(caller, tenant_id, arguments)).await?,
        "checkpoints" => Box::pin(checkpoints(caller, tenant_id, arguments)).await?,
        _ => return Err(no_such_tool()),
    })
}

/// The niche studies of the key's user.
async fn study_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    let db = caller.db;
    Ok(match name {
        "list_studies" => {
            let studies: Vec<Value> = timada_research::studies_of_user(db, caller.user_id, TOP)
                .await?
                .iter()
                .map(|study| {
                    json!({
                        "id": study.id,
                        "name": study.name,
                        "country": study.country,
                        "language": study.language,
                        "verdict": study.verdict,
                        "keywords_scored": study.scored_keywords,
                        "searches_a_month": study.kept_volume,
                        "break_even_return_on_ad_spend": study.break_even_roas.map(|even| even as f64 / 100.0),
                    })
                })
                .collect();
            json!({ "studies": studies })
        }
        "get_study" => super::studies::get(caller, arguments).await?,
        "list_keyword_places" => super::studies::places(caller).await?,
        "fetch_keywords" => super::studies::fetch(caller, arguments).await?,
        "propose_study_checks" => super::studies::suggest_checks(caller, arguments).await?,
        "propose_study_sale" => super::studies::suggest_sale(caller, arguments).await?,
        "propose_study_link" => {
            let draft = super::studies::link(caller, arguments).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "fetch_first_results" => super::studies::first_results(caller, arguments).await?,
        _ => return Err(no_such_tool()),
    })
}

/// The proposals that wait, the offers and the discount codes.
async fn offer_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    Ok(match name {
        "list_proposals" => super::proposals::list(caller, tenant_id, arguments).await?,
        "withdraw_proposal" => super::proposals::withdraw(caller, tenant_id, arguments).await?,
        "list_offers" => super::promotions::offers(caller, tenant_id).await?,
        "list_discounts" => super::promotions::discounts(caller, tenant_id).await?,
        "propose_offer" => {
            let (draft, leaves) = super::promotions::offer(caller, tenant_id, arguments).await?;
            let mut prepared = proposed(caller, tenant_id, draft).await?;
            if let Some(leaves) = leaves {
                prepared["leaves"] = leaves;
            }
            prepared
        }
        "propose_discount" => {
            let draft = super::promotions::discount(caller, tenant_id, arguments).await?;
            proposed(caller, tenant_id, draft).await?
        }
        _ => return Err(no_such_tool()),
    })
}

/// What the shop says of itself and how it sells: pages, shipping, countries, name.
async fn shop_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    Ok(match name {
        "list_pages" => super::shop::pages(caller, tenant_id).await?,
        "get_page" => super::shop::page(caller, tenant_id, arguments).await?,
        "list_shipping" => super::shop::shipping(caller, tenant_id).await?,
        // Each on the heap: what they read is deep.
        "country_settings" => Box::pin(super::markets::settings(caller, tenant_id)).await?,
        "storefront_settings" => Box::pin(super::shop::storefront(caller, tenant_id)).await?,
        "propose_country_costs" => {
            let draft = Box::pin(super::markets::costs_draft(caller, tenant_id, arguments)).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "propose_crawlers" => {
            proposed(caller, tenant_id, super::shop::crawlers_draft(arguments)?).await?
        }
        "propose_language" => {
            let draft = Box::pin(super::shop::language_draft(caller, tenant_id, arguments)).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "propose_page" => proposed(caller, tenant_id, super::shop::page_draft(arguments)?).await?,
        "propose_shipping_method" => {
            let draft = super::shop::shipping_method_draft(arguments)?;
            proposed(caller, tenant_id, draft).await?
        }
        "propose_return_terms" => {
            let draft = super::shop::return_terms_draft(arguments)?;
            proposed(caller, tenant_id, draft).await?
        }
        "check_shop_name" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            super::shop::name_abroad(caller, shop, arguments).await?
        }
        "propose_shop_name" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            let draft = super::shop::name_draft(arguments)?;
            // What the new name is read as where the shop opens: said with
            // the answer, and refuses nothing.
            // For a key that may read the shop's path alone.
            let abroad = if caller.holds(shop, PERMISSION_ORDERS_READ).is_ok() {
                super::shop::read_abroad(caller, shop, Some(&draft.values[0].1), None, None).await?
            } else {
                Vec::new()
            };
            let mut prepared = proposed(caller, tenant_id, draft).await?;
            let found = |country: &Value| {
                country["found"]
                    .as_array()
                    .is_some_and(|found| !found.is_empty())
            };
            if abroad.iter().any(found) {
                prepared["abroad"] = json!(abroad);
            }
            prepared
        }
        "propose_pricing_rule" => {
            // What it needs of the key depends on what it prices: a
            // country's rule is the Markets page's, the import rule the
            // AliExpress settings'.
            let shop = shop.as_ref().expect("a tool that takes a shop");
            let draft = if is_given(arguments, "country") {
                caller.holds(shop, PERMISSION_PRODUCTS_READ)?;
                Box::pin(super::markets::rule_draft(caller, tenant_id, arguments)).await?
            } else {
                caller.holds(shop, PERMISSION_ALIEXPRESS_MANAGE)?;
                super::shop::pricing_rule_draft(arguments)?
            };
            proposed(caller, tenant_id, draft).await?
        }
        _ => return Err(no_such_tool()),
    })
}

/// The writer's drafts and the shop's other languages.
async fn wording_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    Ok(match name {
        "draft_text" => super::drafts::draft(caller, tenant_id, arguments).await?,
        "draft_translation" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            super::drafts::translation(caller, shop, arguments).await?
        }
        "list_untranslated" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            super::translations::untranslated_list(caller, shop, arguments).await?
        }
        "propose_words" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            let draft = super::translations::words_draft(caller, shop, arguments).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "propose_shipping_names" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            let draft = super::translations::shipping_names_draft(caller, shop, arguments).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "propose_translations" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            super::translations::propose(caller, shop, arguments).await?
        }
        _ => return Err(no_such_tool()),
    })
}

/// The supplier: what it sells, what was imported, the orders it cannot fill.
async fn supply_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    Ok(match name {
        "list_imports" => super::imports::listed(caller, tenant_id, arguments).await?,
        "list_unfilled_orders" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            Box::pin(super::orders::unfilled(caller, shop)).await?
        }
        "propose_order_replacement" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            let mut draft = super::orders::replacement_draft(arguments)?;
            // Worth approving until the offer can no longer be made.
            draft.valid_until =
                Box::pin(super::orders::offer_deadline(caller, shop, &draft)).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "search_supplier" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            super::supplier::search(caller, shop, arguments).await?
        }
        "get_supplier_item" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            super::supplier::item(caller, shop, arguments).await?
        }
        "propose_import" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            super::imports::import(caller, shop, arguments).await?
        }
        _ => return Err(no_such_tool()),
    })
}

/// What is proposed of the shop's ads.
async fn ads_tools(
    caller: &Caller<'_>,
    shop: &Option<TenantState>,
    name: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.as_ref().map_or("", |shop| shop.id.as_str());
    Ok(match name {
        "propose_ads_exclusion" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            Box::pin(ads_exclusion(caller, shop, arguments)).await?
        }
        "propose_ads_bid" | "propose_ads_negative_term" => {
            let draft = if name == "propose_ads_bid" {
                super::ads::bid(caller, tenant_id, arguments).await?
            } else {
                super::ads::negative_term(caller, tenant_id, arguments).await?
            };
            // One a tuning round or another call prepared about the same.
            let waits =
                super::ads::waits_already(caller, tenant_id, &draft.kind, &draft.subject_id)
                    .await?;
            let about = super::ads::about(&draft);
            let mut prepared = proposed(caller, tenant_id, draft).await?;
            if let Some(about) = about {
                prepared["about"] = json!(about);
            }
            if let Some(waits) = waits {
                prepared["also_waiting"] = json!(waits);
                prepared["note"] = json!(
                    "Prepared. Another proposal waits about the same thing: once one of the two is approved, the other is found out of date."
                );
            }
            prepared
        }
        "propose_ads_campaign" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            let draft = super::ads::campaign(caller, shop, arguments).await?;
            proposed(caller, tenant_id, draft).await?
        }
        "propose_ad_address" => {
            let shop = shop.as_ref().expect("a tool that takes a shop");
            let draft = Box::pin(super::ads::ad_address(caller, shop, arguments)).await?;
            // One for the same address waits, whoever prepared it: an agent
            // that asks each day does not have a person read it each day.
            let waits = Box::pin(crate::campaigns::address::waits(
                caller.db,
                tenant_id,
                &draft.subject_id,
                &draft.values[0].1,
                caller.now,
            ))
            .await?;
            match waits {
                Some(id) => json!({
                    "proposal_id": id,
                    "status": "waiting",
                    "note": "Prepared already: this proposal leads the ad to the same address and waits for a person. Nothing was added.",
                }),
                None => proposed(caller, tenant_id, draft).await?,
            }
        }
        _ => return Err(no_such_tool()),
    })
}

/// What Google Ads spent and brought back over the days asked.
async fn ads_report(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let db = caller.db;
    let days = days(arguments)?;
    let Some(customer_id) = ads_account_of(db, tenant_id).await? else {
        return Err(Refused::Tool(
            "The shop has no Google Ads account chosen.".to_owned(),
        ));
    };
    let Some(last) = last_ads_day(db, tenant_id, &customer_id).await? else {
        return Err(Refused::Tool("Google Ads was not read yet.".to_owned()));
    };
    let first = day_before(&last, days - 1);
    let totals = ads_totals(db, tenant_id, &customer_id, &first, &last).await?;
    let figures = totals.figures();
    let items = timada_catalog::feed_items(db, tenant_id).await?;
    let lines = |lines: Vec<AdsLine>, named: bool| -> Vec<Value> {
        lines
            .iter()
            .map(|line| {
                let mut row = ads_figures(line);
                row["id"] = json!(line.key);
                if named {
                    row["name"] = json!(line.name);
                }
                row
            })
            .collect()
    };
    // With a country named, that country's Shopping campaign alone.
    let named = text(arguments, "country").map(str::trim);
    if let Some(country) = named
        && timada_google::geo_target_of(&country.to_ascii_uppercase()).is_none()
    {
        return Err(Refused::Arguments(
            "« country » is a country's two letters, as DE.".to_owned(),
        ));
    }
    let (campaign, held) = super::ads::campaign_report(caller, tenant_id, named).await?;
    let within = named.map(|_| held.map(|held| held.campaign_id));
    // The rows of that campaign alone; none for a country that
    // has no campaign; `None` for the whole account.
    let alone = async |by: Within| -> anyhow::Result<Option<Vec<AdsLine>>> {
        Ok(match &within {
            None => None,
            Some(None) => Some(Vec::new()),
            Some(Some(campaign_id)) => Some(
                ads_within_campaign(
                    db,
                    by,
                    tenant_id,
                    (&customer_id, campaign_id),
                    (first.as_str(), last.as_str()),
                    TOP,
                )
                .await?,
            ),
        })
    };
    let by_product = match alone(Within::Products).await? {
        Some(lines) => lines,
        None => ads_by_product(db, tenant_id, &customer_id, &first, &last, TOP).await?,
    };
    let by_term = match alone(Within::Terms).await? {
        Some(lines) => lines,
        None => ads_by_term(db, tenant_id, &customer_id, &first, &last, TOP).await?,
    };
    let by_group = match alone(Within::AdGroups).await? {
        Some(lines) => lines,
        None => ads_by_ad_group(db, tenant_id, &customer_id, &first, &last).await?,
    };
    let products: Vec<Value> = by_product
        .iter()
        .map(|line| {
            let mut row = ads_figures(line);
            row["item"] = json!(line.key);
            if let Some((product_id, name)) = items.product_of(&line.key) {
                row["product_id"] = json!(product_id);
                row["name"] = json!(name);
            }
            row
        })
        .collect();
    let terms: Vec<Value> = by_term
        .iter()
        .map(|line| {
            let mut row = ads_figures(line);
            row["search"] = json!(line.key);
            row
        })
        .collect();
    // The campaigns added up by the country each is for.
    let campaigns = campaign_countries(caller.store, tenant_id).await?;
    let (spent, of_no_country) =
        ads_by_country(db, &campaigns, tenant_id, &customer_id, (&first, &last)).await?;
    let by_country: Vec<Value> = spent
        .iter()
        .map(|country| {
            let figures = country.figures;
            json!({
                "country": country.country,
                "name": country_name(&country.country),
                "campaign_ids": country.campaigns,
                "cost": amount(figures.cost_cents()),
                "impressions": figures.impressions,
                "clicks": figures.clicks,
                "conversions": figures.conversions_milli as f64 / 1_000.0,
                "conversion_value": amount(figures.value_cents()),
                "return_on_ad_spend": figures.return_hundredths().map(|back| back as f64 / 100.0),
            })
        })
        .collect();
    Ok(json!({
        "first_day": first,
        "last_day": last,
        "currency": totals.currency,
        "totals": {
            "cost": amount(figures.cost_cents()),
            "impressions": figures.impressions,
            "clicks": figures.clicks,
            "conversions": figures.conversions_milli as f64 / 1_000.0,
            "conversion_value": amount(figures.value_cents()),
            "return_on_ad_spend": figures.return_hundredths().map(|back| back as f64 / 100.0),
        },
        "campaigns": lines(ads_by_campaign(db, tenant_id, &customer_id, &first, &last).await?, true),
        "ad_groups": lines(by_group, true),
        "products": products,
        "searches": terms,
        "by_country": by_country,
        "cost_of_no_country": amount(of_no_country.cost_cents()),
        "campaigns_held": Box::pin(super::ads::campaigns_held(caller, tenant_id)).await?,
        "campaign": campaign,
    }))
}

/// What Search Console read of the shop over the days asked.
async fn search_console(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let (store, db) = (caller.store, caller.db);
    let days = days(arguments)?;
    let site = timada_google::Command(store.clone())
        .load_connection(tenant_id)
        .await?
        .filter(|connection| connection.covers(ACCESS_SEARCH_CONSOLE))
        .and_then(|connection| connection.site);
    let Some(site) = site else {
        return Err(Refused::Tool(
            "Search Console is not connected for the shop.".to_owned(),
        ));
    };
    let Some(last) = last_search_day(db, tenant_id, &site).await? else {
        return Err(Refused::Tool("Search Console was not read yet.".to_owned()));
    };
    let first = day_before(&last, days - 1);
    let totals = search_totals(db, tenant_id, &site, &first, &last).await?;
    let row = |key: &str, line: &timada_google::SearchLine| {
        json!({
            key: line.key,
            "clicks": line.clicks,
            "impressions": line.impressions,
            "position": line.figures().position_tenths().map(|tenths| tenths as f64 / 10.0),
        })
    };
    let queries: Vec<Value> = top_queries(db, tenant_id, &site, &first, &last, TOP)
        .await?
        .iter()
        .map(|line| row("query", line))
        .collect();
    let pages: Vec<Value> = top_pages(db, tenant_id, &site, &first, &last, TOP)
        .await?
        .iter()
        .map(|line| row("page", line))
        .collect();
    Ok(json!({
        "site": site,
        "first_day": first,
        "last_day": last,
        "clicks": totals.clicks,
        "impressions": totals.impressions,
        "position": totals.figures().position_tenths().map(|tenths| tenths as f64 / 10.0),
        "queries": queries,
        "pages": pages,
    }))
}

/// Where the shop's products stand in Merchant Center.
async fn merchant_center(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let (store, db) = (caller.store, caller.db);
    let account = timada_google::Command(store.clone())
        .load_connection(tenant_id)
        .await?
        .filter(|connection| connection.covers(ACCESS_MERCHANT_CENTER))
        .and_then(|connection| connection.merchant);
    let Some(account) = account else {
        return Err(Refused::Tool(
            "Merchant Center is not connected for the shop.".to_owned(),
        ));
    };
    let country =
        match text(arguments, "country") {
            None => None,
            Some(given) => Some(timada_launch::normalize_country(given).ok_or_else(|| {
                Refused::Arguments("« country » is two letters, as DE.".to_owned())
            })?),
        };
    let Some(standing) =
        crate::merchant_standing::standing(db, tenant_id, &account.account_id, country.as_deref())
            .await?
    else {
        return Err(Refused::Tool(
            "Merchant Center was not read yet.".to_owned(),
        ));
    };
    let countries = timada_google::merchant_countries(db, tenant_id, &account.account_id).await?;
    let tally = |tally: timada_google::MerchantTally| {
        json!({
            "accepted": tally.accepted,
            "pending": tally.pending,
            "refused": tally.refused,
            "not_sent": tally.absent,
        })
    };
    Ok(json!({
        "account": account.account_id,
        "country": country,
        "countries": countries,
        "read_at": standing.read_at,
        "shopping_ads": tally(standing.ads),
        "free_listings": tally(standing.listings),
        "not_on_sale_in_the_country": standing.not_on_sale,
        "every_product_accepted_for_ads": standing.all_accepted_for_ads(),
    }))
}

/// The shop's path, or the one of a country it opens.
async fn launch_path(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.id.as_str();
    let (store, db) = (caller.store, caller.db);
    let home = crate::campaigns::home_country(store, tenant_id).await?;
    let country =
        match text(arguments, "country") {
            None => None,
            Some(given) => Some(timada_launch::normalize_country(given).ok_or_else(|| {
                Refused::Arguments("« country » is two letters, as DE.".to_owned())
            })?),
        }
        // The shop's own path is its home country's.
        .filter(|country| *country != home);
    let (steps, language) = match &country {
        Some(country) => {
            let no_rates = timada_invoicing::rates::RateTable::default();
            let rates = caller.deps.rates.unwrap_or(&no_rates);
            let path = Box::pin(crate::launch_path::country::country_path(
                store,
                (db, rates),
                shop,
                country,
            ))
            .await?;
            (path.steps, path.language)
        }
        None => (crate::launch_path::path(store, db, shop).await?, None),
    };
    let others = crate::launch_path::country::countries(store, db, tenant_id).await?;
    let steps: Vec<Value> = steps
        .iter()
        .map(|step| {
            json!({
                "step": step.key,
                "part": step.group,
                "label": step.label,
                "state": step.state.key(),
                "found": step.detail,
                "before_ads": step.before_ads,
                "a_member_confirms": step.confirms,
            })
        })
        .collect();
    Ok(json!({
        "country": country.as_deref().unwrap_or(&home),
        "shown_in": language,
        "steps": steps,
        "other_countries": others,
    }))
}

/// Asks for a country's market to be checked.
async fn check_market(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let store = caller.store;
    let country = timada_launch::normalize_country(needed(arguments, "country")?)
        .ok_or_else(|| Refused::Arguments("« country » is two letters, as DE.".to_owned()))?;
    Ok(
        match crate::market_check::ask(store, tenant_id, caller.user_id, &country, caller.now).await
        {
            Ok(()) => json!({
                "country": country,
                "asked": true,
                "note": "The check runs now. Read launch_path with this country in a moment: the step market_check says what was found.",
            }),
            Err(timada_launch::LaunchError::MarketCheckRunning) => {
                return Err(Refused::Tool(
                "The market is being checked already: read launch_path with this country in a moment."
                    .to_owned(),
            ));
            }
            Err(timada_launch::LaunchError::MarketCheckAtHome) => {
                return Err(Refused::Tool(format!(
                    "{country} is the country the shop started in: its path is the shop's own (launch_path without a country), which has no market check."
                )));
            }
            Err(err) => return Err(anyhow::Error::from(err).into()),
        },
    )
}

/// The checkpoints of the shop, or of a country's campaign.
async fn checkpoints(
    caller: &Caller<'_>,
    tenant_id: &str,
    arguments: &Value,
) -> Result<Value, Refused> {
    let (store, db) = (caller.store, caller.db);
    let home = crate::campaigns::home_country(store, tenant_id).await?;
    let country =
        match text(arguments, "country") {
            None => None,
            Some(given) => Some(timada_launch::normalize_country(given).ok_or_else(|| {
                Refused::Arguments("« country » is two letters, as DE.".to_owned())
            })?),
        }
        // The shop's own checkpoints are its home country's.
        .filter(|country| *country != home);
    let launches = timada_launch::Command::new(store.clone(), tenant_id);
    let (launch, standing) = match &country {
        Some(country) => (
            launches.load_country_launch(country).await?,
            crate::checkpoints::standing_in(store, tenant_id, country, caller.now).await?,
        ),
        None => {
            // Without a source of rates, sales in another
            // currency are told as left out.
            let no_rates = timada_invoicing::rates::RateTable::default();
            let rates = caller.deps.rates.unwrap_or(&no_rates);
            (
                launches.load_launch().await?,
                crate::checkpoints::standing(store, (db, rates), tenant_id, caller.now).await?,
            )
        }
    };
    let target = launch
        .as_ref()
        .and_then(|launch| launch.target())
        .map(|target| {
            json!({
                "monthly_profit_after_ads": format_amount(target.monthly_profit_cents),
                "currency": target.currency,
                "by": target.by_day,
            })
        });
    let reached: Vec<Value> = launch
        .iter()
        .flat_map(|launch| &launch.reached)
        .map(|reached| {
            json!({
                "day": reached.checkpoint,
                "read_at": reached.reached_at,
                "numbers": reached.figures.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>(),
                "says": reached.advice,
                "why": reached.why,
                "decided": reached.decision.as_ref().map(|decision| json!({ "decision": decision.decision, "note": decision.note })),
            })
        })
        .collect();
    // A reading of a campaign started before this one says nothing
    // of this one.
    let reached: Vec<Value> = match &country {
        Some(_) => launch
            .iter()
            .flat_map(|launch| &launch.reached)
            .zip(reached)
            .filter(|(held, _)| Some(held.started_at) == standing.started_at)
            .map(|(_, said)| said)
            .collect(),
        None => reached,
    };
    // What the checkpoints are judged on: a country's own where
    // it said one, the shop's otherwise.
    let judged_on = match &country {
        Some(country) => launches.country_thresholds(country).await?,
        None => launch
            .as_ref()
            .map(|launch| launch.thresholds())
            .unwrap_or_default(),
    };
    let thresholds: Vec<Value> = timada_launch::THRESHOLDS
        .iter()
        .filter(|(name, _)| country.is_none() || timada_launch::COUNTRY_THRESHOLDS.contains(name))
        .map(|(name, _)| {
            let mut said = json!({ "name": name, "value": judged_on.value(name) });
            if country.is_some() {
                said["own"] = json!(
                    launch
                        .as_ref()
                        .is_some_and(|launch| launch.said(name).is_some())
                );
            }
            said
        })
        .collect();
    if let Some(country) = &country {
        return Ok(json!({
            "country": country,
            "thresholds": thresholds,
            "campaign_live_since": standing.started_at,
            "next": standing.ahead.map(|(day, at)| json!({ "day": day, "at": at })),
            "read": reached,
        }));
    }
    Ok(json!({
        "target": target,
        "first_campaign_live_since": standing.started_at,
        "next": standing.ahead.map(|(day, at)| json!({ "day": day, "at": at })),
        "last_thirty_days_profit_after_ads": standing.month_cents.map(amount),
        "sales_left_out_for_want_of_a_rate": standing.left_out,
        "currency": standing.currency,
        "thresholds": thresholds,
        "read": reached,
    }))
}

/// Prepares keeping a product out of the ads, everywhere or in one country.
///
/// A country whose feed is every country's is refused: the proposal would
/// read as applied once approved, with no feed to carry the mark (#1235).
async fn ads_exclusion(
    caller: &Caller<'_>,
    shop: &TenantState,
    arguments: &Value,
) -> Result<Value, Refused> {
    let tenant_id = shop.id.as_str();
    let product_id = needed(arguments, "product_id")?;
    let subject_id = match text(arguments, "country") {
        None => product_id.to_owned(),
        Some(given) => {
            let country = given.trim().to_ascii_uppercase();
            if timada_google::geo_target_of(&country).is_none() {
                return Err(Refused::Arguments(
                    "« country » is two letters, as DE, of a country Google Ads shows in."
                        .to_owned(),
                ));
            }
            let marked = crate::feed::countries_with_feeds(caller.store, shop).await?;
            if !marked.contains(&country) {
                return Err(Refused::Tool(format!(
                    "{country} has no feed of its own: the shop's one feed is every country's, so nothing would mark the product for {country} alone. Leave « country » out to keep it out of every country's ads."
                )));
            }
            format!("{product_id}@{country}")
        }
    };
    let draft = Draft {
        kind: KIND_ADS_EXCLUSION.to_owned(),
        subject_id,
        values: vec![(TUNED_ADS.to_owned(), KEPT_OUT.to_owned())],
        reason: needed(arguments, "reason")?.to_owned(),
        ..Draft::default()
    };
    proposed(caller, tenant_id, draft).await
}
