# The MCP server

An assistant that knows the method can do much of a launch: name the
categories, describe the products, read the reports and say what to change.
The dashboard's MCP server is what it reads and writes through.

Judgment stays with a person. Every writing tool ends in a
[proposal](proposals.md) that waits for approval. No tool approves,
publishes, refunds, or touches payments or secrets.

The protocol and the tools are `dashboard/src/mcp.rs` and
`dashboard/src/mcp/tools.rs`; the keys are in `crates/tenancy`
(`command/agent_key.rs`).

## Turning it on (operator)

```toml
[mcp]
enabled = true
```

Off by default: `POST /mcp` then answers 404 and no page offers a key.

## A key (user)

On **Account → Agent keys** a user makes a key: a label, and for each shop
they are a member of, the permissions the key gets there, among the ones
they hold. The token (`mk_…`) is shown once.

- **Never wider than its user.** A key is made only with permissions the
  user holds in the shop. On every call the user's own permission is
  checked again: a member who lost a permission, or left the shop, takes
  the key's reach with them.
- **Changed without a new token.** *Change what it may do*, under the key,
  sets its permissions in each shop, its shops (one created since
  included) and whether it may spend. The rule is the one a new key is
  made under: among what the user holds in each shop, twenty shops at
  most. The token stays, so no client is set up again; the next call
  reads the change, on every node. The page says when the key was last
  changed, and its log keeps the calls made before.
- **Withdrawn at any time**, from the same page. The next call is turned
  away.
- **Twenty keys a user**, twenty shops a key.
- **Spends only when told.** A key asks for nothing that costs money (a
  keyword fetch, a text draft) unless its user ticked *This key may spend*
  when making it, or since. Off by default, and said on the key.
- **Last use and log.** The page shows the last day a key was used, how
  many calls it made that day and what they cost, and its last twenty,
  each with the tool, the shop, what it cost, and refused ones marked.

## Connecting a client

The server speaks MCP over HTTP at `POST {dashboard}/mcp`, one JSON-RPC
request a call, answered in the response body. It keeps no session and
streams nothing, so any node answers any call.

```json
{
  "mcpServers": {
    "timada": {
      "type": "http",
      "url": "https://timada.example/mcp",
      "headers": { "Authorization": "Bearer mk_…" }
    }
  }
}
```

| Request | Answer |
|---|---|
| `initialize` | The protocol revision (the client's when it is `2025-06-18`, `2025-03-26` or `2024-11-05`, else `2025-06-18`), `tools` as the one capability |
| `ping` | `{}` |
| `tools/list` | The tools below, each with its JSON schema |
| `tools/call` | The tool's answer as one text block of JSON; a refusal as text with `isError: true` |
| a notification | 202, no answer |

| Status | When |
|---|---|
| 401 | no key, or one that does not stand |
| 429 | more than 30 calls of a tool in a minute with one key, every node together |
| 400 | not JSON, or not a request (batches are not taken) |

## The tools

A tool about a shop takes the shop's slug as `shop`; `list_shops` names the
slugs. It needs its permissions both of the key and of the key's user.

### Reading

| Tool | Answers | Needs |
|---|---|---|
| `list_shops` | The shops the key covers, with what it may do in each | none |
| `list_categories` | A shop's categories, their tree and product counts | `products:read` |
| `list_products` | A shop's products, 100 a page, by search, category or status; with `details` what each holds and lacks, with `missing` only those that lack one thing | `products:read` |
| `get_product` | One product whole: texts, categories, facts (attributes), options and each variant's values, code, cost and stock, pictures, the supplier's item, kept out of ads, margin and break-even | `products:read` |
| `list_untranslated` | What a shop does not say whole yet in one of its other languages: products, categories, pages or articles, each with the fields its translation leaves empty; the shared words and the shipping methods it does not word yet | `products:read`; `pages:read` too for pages and articles, `shipping:manage` for shipping methods |
| `supplier_settings` | The market the shop buys for on AliExpress and the rule that prices what it imports | `aliexpress:manage` |
| `sales_report` | Orders, revenue, refunds, profit and Google Ads cost over the last days (whole days of the shop's clock, today the last: `from` and `to`, the same days for the sales and the spend; `google_ads.spend_read_up_to` says the last day read when the account, read once a day, was not read through `to`), a row a currency, with the goods a supplier could not fill in the orders placed over those days and the replacements offered, taken and refunded; then by the country delivered in, each beside what its own campaigns cost (`by_country`, in the Google Ads account's currency, a sale in another counted at its day's rate; `break_even_return_on_ad_spend` is what has to be sold there for 1 left before ads, to hold the country's return against); each country since the day it was opened (`since_opened`, with `paid_back_on`); and by the kind of channel that brought the shopper (`by_channel_kind`, with the products bought and the pages landed on, the ten that brought the most of each: `products_not_listed` and `landing_pages_not_listed` say how many more), the AI assistants one by one (`ai_assistants`) | `orders:read` |
| `ads_report` | Google Ads: totals, campaigns, ad groups, products, searches (with `country`, the ones of that country's Shopping campaign alone); the campaigns timada holds, each with its country; then that country's Shopping campaign: ad groups (ids, what a click is paid), devices and excluded searches | `orders:read` |
| `search_console` | Clicks, impressions, position, top queries and pages | `pages:read` |
| `merchant_center` | How many products Google accepts, looks at, refuses; with `country`, in that country alone | `pages:read` |
| `launch_path` | Every step of [the launch path](launch.md), with what was found; with `country`, [the path for opening that country](launch.md#the-path-for-opening-a-country-966) | `orders:read` |
| `check_market` | Asks for [the market check](launch.md#the-market-check-966) of a country; what it found is the step `market_check` of `launch_path` for that country. timada asks for it by itself ten minutes after a new storefront is deployed (#1222) | `orders:read` |
| `check_shop_name` | What ties a shop's name and its storefront's domain to another country or language, a country at a time: the shop's own, or a `name` and a `domain` to try before proposing one ([the name abroad](launch.md#the-name-and-the-address-abroad-1062)) | `orders:read` |
| `checkpoints` | The target, the checkpoints read, the next one and the thresholds they are judged on; with `country`, [that country's](launch.md#the-checkpoints-of-a-country-966), with the thresholds it said for itself (`own`) | `orders:read` |
| `list_offers` | A shop's checkout offers, active or not, and how many orders took each | `discounts:read` |
| `list_discounts` | A shop's discount codes, active or not, what a fixed amount is worth in each other currency the shop sells in (`other_currencies`), and how many orders used each | `discounts:read` |
| `list_pages` | A shop's pages, with whether each is published | `pages:read` |
| `get_page` | One page whole: title, text (Markdown), what search engines show | `pages:read` |
| `list_shipping` | A shop's shipping methods and its return terms | `shipping:manage` |
| `country_settings` | The countries a shop prices apart (currency, multiplier, ending, and what its imported products start from), and what a sale costs it, usually and in each country that says otherwise | `products:read` |
| `storefront_settings` | The languages the storefront is read in (the main one, the others, the ones worded for a country) and what it tells the crawlers of AI companies | `pages:read` |
| `list_studies` | The niche studies of the key's user | none |
| `list_keyword_places` | Where a study may be searched: the countries the keyword source has every figure for, with their languages, and the languages any other country may be asked in (search volumes and costs per click alone there) | none |
| `get_study` | One study whole: its seeds, the kept and the dropped keywords, its verdict, each test and what one not checked waits for (or that the market is too small for it), what the keyword source could not give for its country, the first results site by site and main keyword by main keyword, the main keywords no specialist holds, the study it was narrowed from or made from for another country, and, once its niche is studied in two countries, those countries side by side (`countries`) | none |
| `list_proposals` | What waits for a person on a shop, 100 a page, by kind or about one product or category, with whether this key prepared each | `proposals:prepare` |
| `search_supplier` | What AliExpress finds for a keyword, twenty results a page, each with whether the shop sells it already | `aliexpress:manage` |
| `get_supplier_item` | One AliExpress item by its number or address: what it is, each combination with its values, costs and the price the shop's rule gives, its delivery, and whether the shop sells it | `aliexpress:manage` |
| `list_imports` | The items a shop asked to import, where each stands, and why a failed one made no product | `aliexpress:manage` |
| `list_unfilled_orders` | The orders that hold goods their supplier can no longer fill, nothing offered for them yet: the goods, the shop's products that could go in their place, and the time each of a paid order's goods is refunded on its own; then the paid orders nobody placed with their supplier (`not_placed`), each with the time it is cancelled and refunded | `orders:read` |

Amounts are text with two decimals (`19.90`), beside their currency.

`get_product` says what a product **is**, not only what it is called: the
facts of its table (`attributes`), the ways it varies (`options`) and, for
each variant, the value it takes of each option (`selections`), what a
shopper reads for it (`label`), its code, its picture, whether it is on
sale and in stock, and what it costs the shop where the shop said. Its
pictures come with an address anyone can load and with what each is said
to show. A draft is in no feed, and its `margins` are read from its
prices all the same.

`list_products` reads a page of a hundred; `cursor`, as an answer gives
it, reads the next. The read model behind the list keeps no text beyond
the name, so what a product holds and lacks is read from the product
itself when `details` is asked: the start of its description and its
length, what search engines show, its categories, how many pictures and
facts it has, and `lacks` (among `description`, `meta_title`,
`meta_description`, `category`, `picture`, `attributes`). With `missing`
set to one of those, only the products that lack it are answered.
`missing` also takes `own_name`: the products an import filled whose name
never changed since, which still go by the title their supplier gave them
(`renamed`, with `details`, says whether a product's name ever changed).
Such a call reads 300 products at most: its answer says how many it read
(`read`), and the `cursor` goes on from there.

### Preparing

Each answers with the id of the proposal it prepared, which waits under
**Proposals** on the dashboard. Nothing changes in the shop until a person
with the right to approve does.

| Tool | Proposes | Needs |
|---|---|---|
| `propose_product_change` | A product's name, description, search engines' title and description, price, the price a reduction is shown against (`compare_at`), the category it moves to, the facts of its table and what its pictures show. With `country`: the price typed for a country the shop prices apart, and the one a reduction is shown against there | `proposals:prepare`, `products:read` |
| `propose_product_changes` | The same for many products in one call, a hundred at most: prices (a variant's too), the price a reduction is shown against, search engines' title and description, the category each moves to, and facts. With `country`: that country's prices for many products at once | `proposals:prepare`, `products:read` |
| `withdraw_proposal` | Takes back a waiting proposal this key prepared | `proposals:prepare` |
| `propose_product_removal` | A product archived for good, or only the variants named removed from it | `proposals:prepare`, `products:read` |
| `propose_category_change` | A category's name, description, text below the products, search engines' title and description, the category above it, the questions its page answers, and whether campaigns show its products | `proposals:prepare`, `products:read` |
| `propose_category_removal` | A category retired for good, once nothing live sits under it | `proposals:prepare`, `products:read` |
| `propose_category` | A new category, created as a draft once approved | `proposals:prepare`, `products:read` |
| `propose_ads_exclusion` | A product kept out of ads, in every country or with `country` in that one's alone (refused for a country with no feed of its own); it stays in the shop | `proposals:prepare`, `orders:read` |
| `fetch_keywords` | **Spends.** The keywords of one to five seeds, for a study of the key's user or one started here: on its own, narrowed from another (`narrowed_from`), or another made again for another country (`country_of`: up to twenty seeds as that country searches, the first five fetched now; without `seeds`, the writer drafts what that country would search for each seed of that study, one paid call, and nothing is fetched or started, [#1208](writer.md#the-seeds-of-a-study-for-another-country-1208)) | a key that may spend |
| `draft_text` | **Spends.** The writer's texts for a product or a category, as the proposal the writer prepares | a key that may spend, `proposals:prepare`, `products:read` |
| `draft_translation` | **Spends.** The writer's translation of a product, a category, a page or an article into one of the shop's other languages, as a proposal | a key that may spend, `proposals:prepare`; `products:read` or `pages:read` |
| `propose_study_checks` | A study's hand checks: brands to drop, products at the supplier, specialists and generalists of the first results | none |
| `propose_study_sale` | The typical sale a study is scored from: price, supplier cost, delivery, the border, VAT, fixed costs, payment fees | none |
| `fetch_first_results` | **Spends.** Asks for the paid searches of a study's main keywords that still want theirs (a key that may spend) | none |
| `propose_study_link` | A study of the key's user linked to a shop, which its launch path then reads | `proposals:prepare`, `products:read` |
| `propose_page` | A new page, written as a draft, or a change to one that exists | `proposals:prepare`, `pages:read` |
| `propose_shipping_method` | A way to ship: name, price, countries, the worth from which it is free | `proposals:prepare`, `shipping:manage` |
| `propose_return_terms` | The shop's return terms: days, and who pays for the way back | `proposals:prepare`, `shipping:manage` |
| `propose_shop_name` | The shop's name (its address stays) | `proposals:prepare` |
| `propose_pricing_rule` | The rule that prices what the shop imports, whole: its cost bands and the rule above them. With `country`: how that country is priced apart (currency, multiplier, ending, and with `basis` what its imported products start from), or with `close` that it pays the shop's price again, see [markets](markets.md#proposed) | `proposals:prepare`, and `aliexpress:manage` for the import rule, `products:read` for a country's |
| `propose_country_costs` | What a sale to one country costs the shop where that is not its usual: sending, the border, the payment fee, the conversion | `proposals:prepare`, `products:read` |
| `propose_crawlers` | Whether the crawlers that train AI models are welcome or kept out of the shop | `proposals:prepare`, `pages:read` |
| `propose_language` | One more language the storefront is read in, or one worded for a country (`en-gb`) | `proposals:prepare`, `pages:read` |
| `propose_translations` | What products, categories, pages or articles say in one of the shop's other languages, a hundred things a call at most | `proposals:prepare`; `products:read` for products and categories, `pages:read` for pages and articles |
| `propose_words` | What one of the shop's other languages reads for the words its products share (option names and values, facts), a hundred a call | `proposals:prepare`, `products:read` |
| `propose_shipping_names` | What one of the shop's other languages calls its shipping methods | `proposals:prepare`, `shipping:manage` |
| `propose_import` | AliExpress products, by number or address, imported as drafts into a category; ten a call at most | `proposals:prepare`, `products:read` |
| `propose_offer` | A checkout offer to create (a product, a price, a last day), or one to stop | `proposals:prepare`, `discounts:read` |
| `propose_discount` | A discount code to create (a percentage or an amount, dates, limits), or one to stop | `proposals:prepare`, `discounts:read` |
| `propose_order_replacement` | The one to three products the shopper of an order is offered in place of goods its supplier can no longer fill | `proposals:prepare`, `orders:read` |
| `propose_ads_bid` | In a country's Shopping campaign: what a click of an ad group is paid at most, or a kind of device's adjustment (`country`; the home country when left out) | `proposals:prepare`, `orders:read` |
| `propose_ads_negative_term` | A search a country's Shopping campaign no longer shows for, as typed (`country`; the home country when left out) | `proposals:prepare`, `orders:read` |
| `propose_ads_campaign` | A country's Shopping campaign, its Search campaign on the shop's name, or its Demand Gen campaign (`country`; the shop's home country when left out): the settings given, the dashboard's own for the rest | `proposals:prepare`, `orders:read` |
| `propose_ad_address` | Leading the ad of a country's campaign on the shop's name, or of its Demand Gen campaign, where the shop would send it today (`country`; the home country when left out) | `proposals:prepare`, `orders:read` |

A proposal an agent prepared says so: it is prepared under the key's user,
and its source reads `agent {the key's label}`, which the waiting list is
grouped by. What the shop would refuse (a price that is no amount, a name
too long) is told to the agent in the shop's words, and nothing is
prepared.

`propose_product_changes` prepares one proposal a product, all in one
[batch](proposals.md#batches-and-marks) the waiting list shows and answers
together, with the reason said once. Its answer lists what was prepared
and, under `left_out`, each product the shop would refuse with why: the
others are prepared all the same. A price at which a sale would lose
money, where the product's cost is known, is prepared but marked
(`marked`): a person approves it by itself, not with the rest of the
batch. A single `propose_product_change` is marked the same way.

### A second proposal about the same thing

A key that prepares a proposal about fields of a product or a category
(or of a translation of one thing in one language, or about what a product
or a sale costs in one country, or about what replaces the same goods of
an order) it already has a waiting proposal about does not leave two for a
person to sort out:

- When the earlier one changes nothing but those fields, it is
  **withdrawn**: it ends saying which proposal stands in its place, and
  the answer names it under `replaced`. A corrected text is one call.
- When the earlier one changes other fields too, the new one is
  **refused**, with the earlier one's id and the fields it would have
  dropped: give them again in one proposal, or take the earlier one back
  first.
- `withdraw_proposal` takes back a mistake with nothing to put in its
  place.

Only what the same key prepared is ever withdrawn: a proposal a person, a
rule or another key prepared stays, and is a member's to refuse.
`propose_product_changes` does the same product by product, a product
whose earlier proposal would lose fields going under `left_out`.

`list_proposals` reads a page of a hundred and gives the `cursor` of the
next. `subject_id` answers what waits about one product or category in one
call; `kind` narrows the list to one kind. Each row says `yours` when this
key prepared it.

### Where things sit, and what leaves

- A product **moves** with `category_id`: it leaves every category it is
  filed under for that one. The proposal names the category by its id and
  says what it is called beside it.
- A category **moves** with `parent_id` (empty for the top level), takes
  the **questions** its page answers (`questions`, which replace the ones
  it has), and is **kept out of ads** with `kept_out_of_ads`: one
  proposal for every product of the category, where
  `propose_ads_exclusion` is one a product.
- `propose_product_removal` archives a product for good. With
  `variant_ids` it removes those variants only and says which, in a
  shopper's words and with their prices; every variant of a product is
  refused, as that is the product itself.
- `propose_category_removal` retires a category. It is refused while live
  categories sit under it, as the category's own page refuses. Products
  still filed under it do not stop it: the answer counts them
  (`products_filed_under_it`) and the proposal is marked, as they would
  stay in the shop under a category that is gone.

A name or a description an agent writes is declared as written by a
machine once approved: the shopping feed says so, as Merchant Center asks.

### The countries

What a shop holds of its countries is read with `country_settings` and
`storefront_settings`, and each part of it is proposed as everything else
is: a person who holds the page's own permission approves (#1207).

- **A market.** `propose_pricing_rule` with `country` opens a country or
  changes its rule. `basis` says what the products linked to a supplier's
  item start from there: `price`, the shop's price as every other product,
  or `cost`, what the supplier asks for the item delivered there
  ([markets](markets.md#from-the-suppliers-cost)). `close: true`, alone,
  prepares closing the country: its shoppers pay the shop's own price
  again. A closing is marked, so a person answers it by itself.
- **A country's prices.** `propose_product_change` with `country` types
  one; `propose_product_changes` with `country` types them for a hundred
  products in one batch, a variant an entry. Each says what the shop
  charges, what the country's rule gives and what a sale at that price
  leaves there, and one that would lose money is prepared but marked, as
  a price of the shop's own is.
- **The price a reduction is shown against** (`compare_at`, with either
  tool; empty announces none). For the shop's own price the shop refuses
  one that is not above the price, or above the lowest the thing was on
  sale at in the thirty days before its current price, as the product's
  page does: a reduction is measured from a price shoppers really had.
  Given with a new price, it is read as it will stand beside it, so the
  price never goes on sale without its reduction. With `country` it is the
  one shown beside the price typed there: above that price, and at most
  the lowest the country was shown for the thing over the thirty days
  before it (the price it sees crossed out while a reduction is on). What
  the rules on announced reductions ask beyond that is still the
  merchant's to know: the proposal is theirs to approve.
- **A country's costs.** `propose_country_costs` says what differs from
  the shop's usual for one country; what it leaves out stays, and an
  empty value is the shop's usual again. Its border is one thing: with an
  amount and no share, or a share and no amount, the other is nothing
  there, and the proposal is marked when the shop's usual has one. The
  shop's usual costs come first, on the Costs page.
- **AI crawlers.** `propose_crawlers` takes `training`: `welcome` or
  `kept out`. Search engines and the crawlers an assistant sends to
  answer its user are not a choice: they are what brings visitors.
- **A language.** `propose_language` opens one more (`de`), or one worded
  for a country (`en-gb`). Its texts are then proposed with
  `propose_translations`, `propose_words` and `propose_shipping_names`,
  which take a country's wording as their `language`: it says only what
  the country says differently, so `list_untranslated` and
  `draft_translation` refuse it and say which language it reads for the
  rest. A text worded for a country needs no name or title, and takes no
  `slug`: its address is its language's. Taking a language off stays a
  person's.

### Facts and pictures

An import brings a product's facts as the supplier wrote them.
`propose_product_change` takes `attributes`, a list of names with their
values: a name the product has takes the value, a new one is added, an
empty value removes it, and the facts not named stay. In
`propose_product_changes` a fact is one entry (`attribute`,
`attribute_value`), several entries for several facts of one product.
`image_alts` says what pictures show, by the picture's id.

### What spends

Four tools cost the platform money, and are only for a key its user let
spend:

- `fetch_keywords` makes the call a study's page makes
  ([keywords](keywords.md)): it is counted against the **user's** cap of
  the day and the platform's, and refused with the cap named and when it
  frees. A seed fetched not long ago for the same country and language
  answers at no cost. `list_keyword_places` says where a study may be
  searched; where the source has nothing for the country and language no
  study is started, and a study started by the call does not stay when not
  one of its seeds could be fetched. With `narrowed_from`, the study started takes that
  study's country, language and sale, and keeps a link back to it: the
  seeds to give are the main keywords `get_study` names in
  `first_results.without_specialist`
  ([a narrower study](keywords.md#who-holds-the-first-results)).
- `draft_text` makes the call the writer's pages make
  ([writer](writer.md)), counted against the **shop's** cap of the day and
  the platform's. Its proposal says `writer, agent {label}` prepared it,
  and is applied as any text the writer drafted.

- `draft_translation` asks the writer for what a product, a category, a
  page or an article says in one of the shop's other languages
  ([writer](writer.md#translations)): the texts its translation leaves
  empty, written for the searches of the study linked to the shop for that
  language. Counted as `draft_text` is. The answer says `written_for`, the
  search the writer picked or was given. A thing that says everything in
  the language already costs nothing and is refused saying so.

- `fetch_first_results` asks for one paid search a main keyword of a
  study, counted as `fetch_keywords` is (below,
  [A study's sale, its first results, its shop](#a-studys-sale-its-first-results-its-shop)).

The first three are made while the agent waits, and the searches of the
fourth one after the other off the call, all by the code the pages' own
requests go through, so a cap holds whoever asks. The answer says what the
call cost (for the fourth, so far), and so does the key's log.

### A study's hand checks

A study belongs to a user and to no shop, and proposals belong to a shop.
So what `propose_study_checks` suggests waits **on the study itself**
(`Study::ChecksSuggested`): its owner reads it at the top of the study's
page, and takes it or dismisses it. Taken, its brands join the ones the
owner listed and its count of products replaces theirs, in one write
(`ChecksTaken` with `InputsSet`), and its sites are marked for the owner a
moment later. Nothing of it counts before, and a new suggestion replaces
one that still waits.

### A study's sale, its first results, its shop

The margin and cost-per-click tests of a study's score read **one typical
sale**, which only the study's form could say. `propose_study_sale`
suggests it: the price, what the supplier charges, and what a sale costs
beyond the goods. It waits on the study as the hand checks do
(`Study::SaleSuggested`), and the answer says what one such sale would
leave. Taken by its owner, it replaces the sale the study is scored from
(`SaleTaken` with `InputsSet`, with the day's rate of its currency); the
brands, the excluded words and the count of products stay. Amounts are
text (`59.90`), percentages too (`20`, `1.5`).

The competition test reads who holds the **first results** of the main
keywords. `get_study` says how many still want their search
(`still_to_search`); `fetch_first_results` asks for them, all or the ones
named. It is the request the study's page makes: one paid search a
keyword, made by the node's own saga one after the other, held against
the user's cap of the day and the platform's exactly as `fetch_keywords`
is, a keyword past the cap failing with the cap named. So it needs a key
that may spend. The call waits a few seconds: its answer says how many
were asked for, how many came back, which failed and why, and what they
cost so far, which is what the call's log says it cost. The rest come
while the agent reads on.

A shop's launch path starts from "A niche study says go", read from the
study **linked to the shop**. `propose_study_link` prepares that link as a
proposal on the shop (kind `study_link`): a study is its user's, but
which one a shop goes by is the shop's to say. Approved, the study of
whoever prepared it is linked; someone else's never is. A shop goes by one
study a country and language, the last linked for them: a study made again
for another country (`fetch_keywords` with `country_of`) is linked beside
the first one, not in its place. The launch path's first step reads the
study of the country the shop started with (`study_of_shop`); a country's
launch path reads the study linked for that country, and the texts
drafted in a language read the shop's study of that language
(`shop_studies`). No campaign is written from a study: it advertises what
the feed lists.

### What the shop says of itself

The launch path asks for more than a catalog: pages written for the
company, a way to ship, return terms. Each is now read and proposed.

- `list_pages` and `get_page` read the shop's pages. `propose_page`
  writes a **new page as a draft** (title, text in Markdown, an address
  when it should not come from the title), or with `page_id` changes one
  that exists (title, text, what search engines show). Nothing an agent
  writes is published: a person publishes the draft. Legal pages have to
  say what is true of the company, so the reason should say what was
  assumed.
- `list_shipping` reads the shipping methods and the return terms.
  `propose_shipping_method` adds a method (a name and a currency at
  least; no price is free, no country is every country);
  `propose_return_terms` states the days and who pays for the way back
  (`shop` or `buyer`).
- `propose_shop_name` renames the shop. Its address does not move. Its
  answer says under `abroad` what the new name is read as in the countries
  the shop has a path for (`check_shop_name` tries one beforehand).
- `propose_pricing_rule` replaces the rule `supplier_settings` answers,
  whole: `above` (`multiplier`, and where wanted `plus` and `rounding`) and
  up to ten `bands`, each with its `up_to_cost` and its own rule. The
  proposal shows it a line a band (`up to 10.00: x3.00 +0.00 round 90`,
  then `above: x1.30 +0.00 round 90`), which the person approving may
  correct. Once approved, what is imported next is priced by it, and each
  read of the supplier brings a linked product's price to the rule's when
  it sits further from it than the shop's price tolerance. Approving asks
  `aliexpress:manage`.

Approving each asks what its own page asks: `pages:manage`,
`shipping:manage`, `tenant:manage`. A page or a method to create goes by
an id made of the proposal's, so an approval seen by two nodes makes one.

### Another language

Opening a country is mostly translation. Two tools do it without the
writer, the agent wording each text itself (`draft_translation`, under
[What spends](#what-spends), has the writer do it for money):

- `list_untranslated` takes one of the shop's other languages and `what`
  (`products`, `categories`, `pages` or `articles`). It answers the things
  the language does not say whole: for each, `missing` names the fields
  its translation leaves empty where the main language says something,
  and `untranslated` is true when nothing of it is said there yet. With
  `texts`, each comes with what the main language says in those fields
  (`source`), 25 a call, which is what a translation is written from: an
  article's text is read nowhere else. A call reads 100 things at most
  from their own texts; `cursor` goes on. A page whose translation is
  still the placeholder a seed left (words that say what to write) comes
  with `placeholder` true and everything the main language says in
  `missing`: none of it is the shop's text yet. One whose own text, in the
  main language, is still a seed's comes with `main_placeholder` true: it
  is to write there first. A legal notice or terms of
  sale an agent words are still a person's to check against the country's
  law before approving.
- `propose_translations` takes the language, a reason said once, and up
  to a hundred `translations`, each naming one thing (`product_id`,
  `category_id`, `page_id` or `article_id`) with the fields it words:
  `name` or `title`, `slug`, `description`, `body`, `summary`, `text`,
  `meta_title`, `meta_description`, a category's `questions`, a product's
  `image_alts`. One proposal a thing, all in one batch. A field left out
  keeps what the translation holds. The first translation of a thing
  gives its name. A thing the shop would refuse is named under `left_out`.

- The short texts a language words once for the whole shop have their
  own two tools. `list_untranslated` with `what` set to `words` answers
  the words the products share that the language does not read yet (an
  option's name, a value it takes, a fact's label or value), each once
  with a product that carries it; `propose_words` words up to a hundred of
  them in one proposal, each `word` given as the main language writes it.
  With `what` set to `shipping_methods` it answers the shipping methods the
  language has no name for (`shipping:manage`), and
  `propose_shipping_names` names them.

The words are the ones the country searches, not a word-for-word
rendering, and the address (`slug`) is one of them: the keywords of the
study made for that country (`get_study`) are where to read them. A shop
read in one language only has nothing to translate into: a person adds a
language on the dashboard first.

### The supplier: a search, then an import

`search_supplier` is the search of the shop's *Find products* page
([AliExpress](aliexpress.md#finding-products)), with the company's account
and for the shop's country, currency and language. So it asks what that
page asks, `aliexpress:manage`, of the key and of its user:

- it takes a `keyword`, or one of AliExpress's categories (`ae_category`),
  `sort: "orders"` for the most ordered first, and a `page`;
- `min_price`, `max_price`, `min_rating`, `within_days` and `ships_from`
  narrow the page read, here, not the search: `total` and `pages` are
  AliExpress's, `read` is how many the page held before the filters;
- a result says its number (`ae_product_id`), title, address, picture,
  price, orders, rating, and `in_shop`: `linked` with the shop's
  `product_id` for one it sells already, `importing` for one on its way
  in, `failed` for one asked for that made no product, with why under
  `import_failed`, and `no` otherwise;
- `delivery: true`, or a filter on the delivery, reads what delivering
  each result costs and takes, one call each and one after the other. One
  not read says `"read": false` and stays listed; the same call again
  reads the rest;
- a page and a delivery are each a call of the searches' lane of the day's
  calls, the one the members' own searches spend. Empty, the search is
  refused with how long to wait; a page whose deliveries ran short says it
  in `wait_seconds`. Nothing is queued. The same search within ten minutes
  is answered from what the node kept, at no call;
- an argument that does not read (a price that is no amount, a country
  that is not two letters) is refused, where the page would ignore it.

- `ships_to` searches for another country than the one the shop buys for
  (two letters), in the shop's currency and language: comparing two
  destinations needs no change of the shop's setting. The answer says so
  (`ships_to_is_the_shops: false`); an import is still read for the
  shop's own country.

It writes nothing. What it found goes to `propose_import` by number or
address.

The search matches titles: a number typed as a keyword finds unrelated
things. `get_supplier_item` reads **one item by its number or its
address**, the way a pasted link is read, and prepares nothing: its
title, pictures and the facts the supplier gives; each combination with
the values it takes, what the supplier charges, what it costs delivered
and the price the shop's rule gives it; what delivery costs and takes and
from where; what a sale would leave; and `in_shop`. It takes `ships_to`
too, and then says what a sale in that country would leave: with the VAT
of a sale there and what a sale there costs the shop (#1114), at the
price the shop's rule gives. It is the read `propose_import` makes, so it costs what that costs:
two calls of the imports' part of the day's calls, and it is refused with
how long to wait when they are spent.

`propose_import` reads each product from AliExpress when it prepares
its proposal, as the shop's own import would: the proposal says its
picture, what the supplier charges and for delivery, the price the shop's
rule gives it, and what a sale would then leave. So:

- one proposal a product, all in one batch; approving one asks
  `aliexpress:manage`, as importing by hand does;
- once approved it goes through the import that exists
  ([AliExpress](aliexpress.md)): a draft, priced by the shop's rule, filed
  in the category. Nothing an agent imports is published;
- a product the shop sells already, one being imported, and one AliExpress
  does not sell are named under `left_out`;
- an approved import may still make no product: AliExpress is read again
  when the item is imported, and may then refuse it. `list_imports` (the
  shop's *AliExpress* page, so `aliexpress:manage`) names the shop's
  imports, the latest asked for first, all of them or those of one
  `status`: a `failed` one says `why`; one still `importing` whose last
  try met an AliExpress that did not answer says so under `last_try`, and
  is tried again on its own for about a day before it fails;
- an item whose import failed can be proposed again, into the same
  category or another: its entry under `prepared` then says why the import
  before failed (`failed_before`);
- each read takes a call from the part of the day's calls the products'
  sweep spends (see *Keeping in step* in [AliExpress](aliexpress.md)); when none is left the
  product is left out with how long to wait, never queued.

### An order's missing goods

When AliExpress can no longer fill goods of an order, whether its money is
only held or it closed an order it had taken once the money was taken
(`paid` in the list), the order waits for a member to offer the shopper
something else (see *Goods AliExpress no longer has* and *An order
AliExpress closes after taking it* in [AliExpress](aliexpress.md)). An
agent prepares that offer; a person approves it; only then is the shopper
told.

- `list_unfilled_orders` names the orders that wait: those with goods
  missing, nothing offered for them yet, while goods may still be
  replaced. The one that ends soonest comes first, 25 at most, and
  `more_orders` says whether others wait. Each says its id,
  its reference, the country it ships to, its currency and the time an
  offer must be made before (`offer_before`; none for a `paid` order,
  whose shopper is refunded what a replacement leaves them owed), and
  whether what AliExpress sells of its other goods was bought
  (`rest_of_the_order`). Each of
  the goods missing says what it is, how many, what one was sold for, why
  the supplier cannot fill it, and its `candidates`: the shop's products
  nearest in price that could go in its place, with what is on hand
  (`null` for a product the shop does not count). Where the shop prices
  the order's country apart in the currency the order was paid in, a
  candidate is priced as that country buys it, and what has no price
  there is not one. It asks `orders:read` and says nothing of the
  shopper;
- a `paid` order does not wait for ever all the same: each of its goods
  missing says the time it is refunded on its own, and the shopper told,
  when nothing is offered for it (`refund_after`: the shop's days,
  `days_before_a_refund`, counted for each from when it was found missing
  or its offer taken back; *An order AliExpress closes after taking it* in
  [AliExpress](aliexpress.md)). Goods that are all the order holds have it
  cancelled then;
- the same answer names, under `not_placed`, the paid orders their
  supplier holds no order for. `supplier` says where that stands: `not
  asked`, `being placed` (on its way, or waiting its turn), `not placed
  yet` (an attempt failed and the next is made at `placed_again_at`),
  `refused` (by AliExpress or before it was asked, `supplier_said` says
  why) or `not there` (a member looked on AliExpress). No offer is made
  for those: `to_do` says what each waits for, a member placing it,
  AliExpress to be connected again, the shop to send it, or nothing when
  it is placed on its own. Goods a member bought on AliExpress by hand are
  known to nothing here: such an order is marked as sent, not placed.
  Each says what was charged and what went back already (`total`,
  `refunded`), since when it waits and the time it is cancelled on its own
  and the rest refunded (`cancelled_after`; none for an order no supplier
  buys anything of: the shop's own goods, or products unlinked from
  AliExpress since, which `to_do` tells apart);
- an order whose money all went back, refunded by hand in Stripe say, is
  in neither list: goods sent for it would be given away;
- `propose_order_replacement` takes the order, the goods (`product_id`,
  and `variant_id` for one combination) and one to three `choices`, the
  first the shopper reads first. A choice that is not a published product
  priced in the order's currency, the goods themselves, or goods the
  order does not hold are refused, and nothing is prepared. A choice is
  read at the price the order's country pays, as the candidates are and
  as the offer is made (`replacements::sold_there`): the proposal says
  that price to the person who approves;
- the proposal names every place of the offer, so a second call about the
  same goods stands in place of the first, which is withdrawn;
- for a paid order the offer has a deadline: a proposal nobody approved
  by `refund_after` ends in the goods being refunded. The proposal is
  worth approving until then and no longer (`valid_until`; `offer_before`
  for an order whose money is only held): past it, it is expired;
- approving asks `orders:manage` of a person. Once approved, each choice
  is checked where it is sold and where it is bought, the offer is made
  and the shopper is mailed it. Nothing is sent to the shopper before;
- an approved offer that can no longer be made fails the proposal, which
  says which choice and why (no longer on sale, not enough left,
  AliExpress cannot send it there now), or that the order can no longer
  take a replacement, or that the hold on the card ends too soon.

An offer or a discount an agent prepares is created, once approved,
through the command its page uses, by a member who holds
`discounts:manage`:

- `propose_offer` says what the offer leaves on the product where its
  cost is known (`leaves`), and prepares none that would sell below cost;
- an offer always says its last day, which the person reads on the
  proposal;
- an offer's proposal writes no crossed-out price: the price a reduction
  is shown against is proposed on the product itself
  (`propose_product_change`, `compare_at`; see [the
  countries](#the-countries)), where the shop refuses one its shoppers
  never had;
- a shop holds twenty offers at most: one more is refused when it is
  prepared, and again when it is approved, since what waits holds no
  place;
- an order names the offer that priced one of its units, and
  `list_offers` counts the orders that took each: the ones that count, so
  not a cancelled one. An order placed before orders named their offers
  is not counted.

The ads tools prepare what a [tuning round](google.md#tuning-rounds-692) and the campaigns
page prepare, of the same kind about the same subject. So:

- approving one still asks `ads:manage` of a person;
- a bid and an excluded search are refused while the campaign does not
  run or is in its first three weeks, as a round is;
- a campaign is refused, with what is missing, while the shop is not
  ready for it, and while one waits already;
- when a round and an agent each prepared a bid for one ad group, the
  agent is told (`also_waiting`), and once one is approved the other is
  found out of date: it was prepared against a bid that no longer holds;
- an ad of a campaign on the shop's name or of a Demand Gen campaign
  leads where the shop sent it the day the campaign was created.
  `ads_report` says where (`ad_leads_to` under `campaigns_held`) and,
  when the shop would send it elsewhere today, where
  (`ad_would_lead_to`): `propose_ad_address` prepares the change (or names
  the proposal that waits to make the same one), which is marked, as Google looks at an ad again once where it leads changed
  ([Google Ads](google.md#where-an-ad-leads-1209)).

## What is not there yet

- A call's arguments in the log: it keeps the tool, the shop, what it cost
  and whether it was answered.
- Changing or removing a shipping method that exists, and publishing a
  page: each stays a person's click.
- Taking a language off the storefront, and the shop's usual costs (the
  Costs page's first card) with the shares its margins are graded by: a
  person's. A country's own costs, a market and a language to open are
  proposed ([the countries](#the-countries)).
- Placing again a paid order its supplier holds no order for:
  `list_unfilled_orders` names it, a member places it.
- Taking an offer of replacements back, and recording the answer a
  shopper gave: each stays a person's click on the order's page.
- The supplier's own title of a product once it was renamed: it is not
  kept, so `own_name` tells a product never renamed, not what it was
  called.
