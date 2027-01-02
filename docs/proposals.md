# Proposals

A proposal is a change to a shop that something prepared and a person has
to read before it applies: a text a model drafted, a price a rule
suggests, a category an agent wants to create, or a change a member wrote
who may not edit the catalog themselves. Nothing a proposal says is
written until a member approves it.

The domain lives in `crates/proposals` (`timada-proposals`); what a kind of
proposal means, and how it is applied, in `dashboard/src/proposals/`.

## What a proposal holds

| Field | What it says |
|---|---|
| kind | What it is about: `product`, `category`, `new_category`, `ads_campaign`, `ads_address`, `ads_bid`, `ads_exclusion`, `ads_negative_term`, and for [offers and discounts](#offers-and-discounts) `new_offer`, `new_discount`, `offer`, `discount`, `import` for [an item of the supplier's](#imports), `study_link` for a niche study the shop goes by, and for what the shop says of itself `shop_name`, `returns`, `new_shipping_method`, `new_page`, `page` and `pricing_rule`, `market`, `country_price` and `country_costs` for [what a country priced apart pays and costs](markets.md#proposed), `crawlers` and `language` for two choices of the storefront, and for [what a thing says in another language](#translations) `product_translation`, `category_translation`, `page_translation`, `article_translation`, `words` and `shipping_names`, and `order_replacement` for [what replaces goods of an order](#replacements-for-an-orders-goods) |
| subject | The product's or the category's id; for a category to create, the category above it (empty for the top level) |
| changes | The fields it changes (a product's texts and each variant's price at most), each with the value it held when the proposal was prepared (`before`) and the value it would take (`after`) |
| reason | Why: the rule and the numbers it read, or the note of whoever prepared it |
| source | What prepared it (`person`, `writer` for a [text draft](writer.md), `tuning round`, `agent {label}` for an [agent's key](mcp.md)). The waiting list is grouped by it |
| prepared by | The member, or the name the rule or the agent acts under |
| valid until | After it the proposal can be refused, no longer approved. Thirty days by default, ninety at most |

The fields a kind may change:

| Kind | Fields |
|---|---|
| `product` | `name`, `description`, `meta_title`, `meta_description`, `price`, and `price:{variant id}` for one variant; `compare_at`, and `compare_at:{variant id}`, the price a reduction is shown against (empty for none), refused as the product's page refuses it: not above the price, or above the lowest the thing was on sale at in the thirty days before its current price. Where it sits and whether it stays: `categories` (the ids of the categories it is filed under, a comma apart), `variant:{variant id}` (`kept` to `(removed)`), `removed` (`no` to `yes`: archived for good). What it says of itself: `attribute:{name}` (a fact of its table, empty for none) and `alt:{picture id}` |
| `category` | `name`, `description`, `body`, `meta_title`, `meta_description`. Where it sits and whether it stays: `parent` (the id of the category above it, empty for the top level), `ads` (`shown` or `kept out`), `questions` (blocks an empty line apart, a question then its answer, as its own form takes them), `removed` (`no` to `yes`: archived for good) |
| `new_category` | `name`, `meta_title` |
| `ads_campaign` | the campaign's settings (`name`, `daily_budget`, `bid`, `country`, `feed_label`, `language`, …); the subject is the kind of campaign (`shopping`, `brand`, `demand`) and its country. See [the first campaign](google.md#the-first-campaign-691) |
| `ads_address` | `final_url`: where the ad of a campaign on the shop's name, or of a Demand Gen campaign, leads. The subject is the campaign's, as `ads_campaign`'s. See [where an ad leads](google.md#where-an-ad-leads-1209) |
| `ads_bid` | `max_cpc` of an ad group (`group:{id}`), or `adjustment` of a kind of device (`device:{device}`) |
| `ads_exclusion` | `ads` of a product: `shown` or `kept out` |
| `ads_negative_term` | `search` of a search: `shown` or `excluded`. The subject is the search as typed, the one subject with spaces in it |
| `new_offer` | `variant`, `price`, `title`, `requires_product`, `min_subtotal`, `starts`, `ends` |
| `new_discount` | `percent` or `amount` with `currency`, `starts`, `ends`, `max_uses`, `once_per_email` |
| `offer`, `discount` | `state`: `active` to `inactive` |
| `import` | `category`: the id of the category the draft goes in. The subject is the item's number at the supplier |
| `shop_name` | `name`. The subject is `shop` |
| `returns` | `return_days` (empty for none stated) and `return_paid_by` (`shop` or `buyer`), given together. The subject is `shop` |
| `new_shipping_method` | `name`, `shipping_price`, `currency`, `countries` (two letters each, a comma apart; empty for every country), `free_above`. No subject |
| `new_page` | `page_title`, `page_body` (Markdown), `page_slug` (empty: from the title). No subject; the page is written as a draft |
| `page` | `page_title`, `page_body`, `meta_title`, `meta_description`. The subject is the page's id |
| `pricing_rule` | `pricing_rule`: how the shop prices what it imports, a line a cost band (`up to 10.00: x3.00 +0.00 round 90`), then `above: x1.30 +0.00 round 90` for the costs past them; `round` is `cent`, `90`, `99` or `whole`; empty for a shop that prices by hand. The subject is `shop`; approving asks `aliexpress:manage` |
| `market` | `market_currency`, `market_multiplier` (as `1.10`), `market_ending` (`cent`, `90`, `99`, `whole` or `9`), all three once approved, and `market_basis` (`price` or `cost`: what its imported products start from). The subject is the country's two letters; one that is no market yet is opened, and the three values empty close the market |
| `country_price` | `price`, or `price:{variant id}` for a variant: what it costs in the country, typed, in the market's currency; empty leaves it to the country's rule. `compare_at`, or `compare_at:{variant id}`: the price a reduction is shown against there, above the price typed and at most the lowest the country was shown over the thirty days before it. The subject is the product and the country, `{product id}:{country}` |
| `country_costs` | `cost_shipping`, `cost_import`, `cost_import_share` (a percentage), `cost_fee_percent`, `cost_fee_fixed`, `cost_conversion` (a percentage): what a sale to the country costs where that is not the shop's usual, each empty for the usual; but `cost_import` and `cost_import_share` are the two parts of one border, and one empty beside the other is nothing. The subject is the country's two letters. Beside them the proposal says the currency its amounts are in (*Amounts in*), and ends out of date once the shop counts its costs in another |
| `crawlers` | `training_crawlers`: `welcome` or `kept out`, what the storefront's `robots.txt` tells the crawlers that train AI models. The subject is `shop` |
| `language` | `language_shown`: `yes`, one more language the storefront is read in. The subject is the language's code (`de`), or one worded for a country (`en-gb`). A proposal opens a language, beside whatever the list holds when it is approved; taking one off stays a person's |
| `product_translation`, `category_translation`, `page_translation`, `article_translation` | What the thing says in one of the shop's other languages: see [Translations](#translations). The subject is the thing's id and the language, `{id}:{language}` |
| `order_replacement` | `choice_1`, `choice_2`, `choice_3`: the products the shopper is offered, in the order they read them, each as `{product id}` or `{product id}:{variant id}`, empty for none at that place. The subject is the order and the goods its supplier cannot fill, `{order id}:{product id}` or `{order id}:{product id}:{variant id}`; approving asks `orders:manage` |
| `study_link` | `link`: `not linked` to `linked`. The subject is a niche study of whoever prepared it; applied, the shop's launch path reads that study |

A value is kept as a person reads and types it: a text as it is, a price
as `19.90` in the product's currency. It is normalized the way the command
that writes it would normalize it before it is recorded, so what a
proposal says it would write is what the shop holds once it is applied.

A category is named by its id, as the shop names it; what it is called is
said beside the change, as a fact ("Moves to", "Moves under"). A category
that is not the shop's, one put under itself or below itself, and
anything that would bring back what was retired are refused when the
proposal is prepared, and again when a member approves it with a value
they typed. The form a member fills by hand ("Suggest a change") offers
the texts and the price only: where a thing sits is changed on its own
page, or prepared by an agent.

## Its life

```
Prepared ──► Approved ──► Applied
   │             ├──────► FoundOutOfDate
   │             └──────► ApplyFailed
   ├──► Refused
   ├──► Withdrawn
   └──► FoundOutOfDate
```

- **Prepared.** `crate::proposals::prepare` reads what the subject holds
  and records each change against it. A field that would take what it
  holds already is left out; a proposal with nothing left is refused.
- **Approved.** A member says yes, to the values prepared or to the ones
  they typed instead. The event carries the values approved and who
  approved them. A field set back to what the shop holds leaves the
  proposal.
  A value the shop would not take (an address with an accent, a name too
  long) leaves the proposal waiting: the page comes back with the shop's
  own reason and everything as it was typed.
- **Withdrawn.** What prepared a proposal takes it back while it waits:
  the member who prepared it, through the same source (a key takes back
  what that key prepared, not what its user wrote by hand or another key
  prepared). It ends with why, or with the proposal that stands in its
  place. Nobody answered it, so it names nobody. Anyone else's proposal
  is a member's to refuse.
- **Applied.** The saga `timada-dashboard/proposal-changes` sees
  `Approved` on every node of the work group and makes each change through
  the command the product or category page uses, under the name of the
  member who approved. So an approved change meets the checks a typed one
  does, and the product's own history names a person.
  One node makes the changes of an approval: the one that writes the
  claim on it first (`Applying::ApplyClaimed`, a stream of its own beside
  the proposal's). The others wait for what it says on the proposal, and
  do nothing more once it is settled. The claim lapses after five minutes
  with nothing said (a node that died half-way): the next node takes the
  changes over, and each step made already is passed over. Much of what
  an approval asks for is made outside timada (a campaign at Google Ads,
  an offer checked at AliExpress), where « is it there already? » does
  not keep two nodes from making it at the same moment.
- **Out of date.** Before a change is made, each field is read again. One
  that holds neither `before` nor `after` was changed since the proposal
  was prepared: nothing is written over it and the proposal ends. The same
  check runs when the member clicks Approve, so they are told at once.
- **Not applied.** The shop refused the change (a product archived
  meanwhile, a slug taken): the reason is kept on the proposal.
- **Refused.** A member said no, with an optional reason.

A proposal past its date stays in the waiting list, marked *Expired*,
until someone refuses it: it is not dropped silently.

Applying is safe to repeat. A field that already holds the approved value
is passed over, and a category to create goes by an id made of the
proposal's, so two nodes that see the same approval, or one that stopped
half-way, end on the same values. A product changes categories one at a
time, leaving before it joins, and only once every category it joins is
known to be there. A product or a category to retire is retired last,
after the other fields of the same proposal: nothing retired takes an
edit.

A name or a description that the writer drafted, or that an agent wrote
through its key, is declared as written by a machine once applied, so the
shopping feed says so as Merchant Center asks. The merchant takes the
mark off on the product's page. A product's translation is declared the
same way in its own language, for the feeds of that language, and the
mark is taken off on the language's card of the product's translations.

## Offers and discounts

Four kinds are about a shop's checkout offers and discount codes,
read and applied by `dashboard/src/promotions.rs`:

| Kind | About | Once approved |
|---|---|---|
| `new_offer` | the product one unit of which is offered | the offer is created (`create_offer_with_id`) |
| `new_discount` | the code | the discount is created (`create_discount_with_id`) |
| `offer` | an offer that exists | it is no longer offered (`state`: `inactive`) |
| `discount` | a discount that exists | shoppers can no longer use it |

An offer or a discount is created under an id made of the proposal's, so
an approval seen twice makes one. What the shop would refuse (a price not
below the product's, a code taken, a window that ends before it starts)
is refused when the proposal is prepared and again when it is approved,
with what the member changed. An offer always says its last day. Days read
`2026-12-24`, the last one included, as on the pages. Preparing asks
`discounts:read`, approving `discounts:manage`.

## Imports

The kind `import` is about an AliExpress item, by its number; its one
field, `category`, is the category the draft goes in
(`dashboard/src/aliexpress/proposed.rs`). What the item costs and what the
shop's rule makes of it are read from AliExpress when the proposal is
prepared and kept as its facts. Approved, the category is recorded for
the item (`timada-aliexpress/ImportFiling`), the import is asked for as a
member's own is, and the node that imports the item files the draft
there. An item the shop sells already, or a category gone, refuses the
proposal when it is prepared and when it is approved. Preparing asks
`products:read`, approving `aliexpress:manage`.

*Applied* says the import was asked for, not that it made a draft: the
import reads AliExpress again and may fail (see *Importing* in
[AliExpress](aliexpress.md)). What a proposal is compared against is the
category of the item's import on its way or done; an import that failed
leaves nothing, so the same item can be proposed again into the same
category.

## Replacements for an order's goods

The kind `order_replacement` is about goods of an order its supplier can
no longer fill (see *Goods AliExpress no longer has* in
[AliExpress](aliexpress.md)): its three fields are the products the
shopper is offered in their place (`dashboard/src/replacements/proposed.rs`).
What a field holds is the pick at that place of the offer standing for
those goods, nothing while none stands, so a proposal prepared against an
offer a member changed since ends out of date.

It is refused when it is prepared, and again when it is approved, when
the order does not hold the goods, when goods may no longer be replaced
(`OrderState::may_replace`: the order left or is being cancelled, or, its
payment only held, the supplier has an order for it; a paid order's goods
are replaced as *An order AliExpress closes after taking it* tells), when
a choice is the goods themselves or picked twice, and when a choice is not
a published product priced in the order's currency. Beside its changes it
says the goods, how many and at what price, and each choice by its name
and its price.

Approved, the offer is made as the order's page makes it
(`crate::replacements::offer`), under the name of the member who
approved: each choice is checked again where it is sold and where it is
bought, `Order::ReplacementOffered` is written, and the shopper is mailed.
Nothing reaches the shopper while the proposal waits. An offer that can no
longer be made fails the proposal with which choice and why: no longer on
sale, not enough left, AliExpress cannot send it there now, the order can
no longer take a replacement, or the hold ends too soon. Seen twice, an
approval offers once: the second pass finds the offer standing.
Preparing asks `orders:read`, approving `orders:manage`.

## Translations

A product, a category, a page or an article holds a translation a
language, with its own address. A proposal words one of them in one of the
shop's **other** languages (the main language's texts are the thing's own,
proposed as `product`, `category` or `page`), or in a wording the shop has
for one country (`en-gb`), which says only what that country says
differently:

| kind | fields |
|---|---|
| `product_translation` | `name`, `slug`, `description`, `meta_title`, `meta_description`, and `alt:{picture id}` for what a picture shows |
| `category_translation` | `name`, `slug`, `description`, `body`, `meta_title`, `meta_description`, `questions` |
| `page_translation` | `title`, `text` (Markdown), `meta_title`, `meta_description`; a page's address is the storefront's |
| `article_translation` | `title`, `slug`, `summary`, `text` (Markdown), `meta_title`, `meta_description` |

A thing that has no translation in the language holds nothing in every
field, so the first proposal for it has to give its `name` (`title`). A
`slug` left out, or empty, is the one the name gives; one that is taken is
refused when the proposal is applied. Only the fields a proposal changes
are compared with what the translation holds when it is approved, so two
proposals about different fields of one translation do not put each other
out of date. A country's wording (`en-gb`) is asked for neither: it may
leave its name to its language's, and a `slug` given for it is refused, as
it goes by its language's address.

Applied, the translation is written whole through the command the
translations pages use: what the proposal changes, over what the
translation held. A proposal for a language the shop is no longer read in,
or for a thing retired meanwhile, ends out of date. Dropping a translation
stays a person's. Approving asks `products:manage` for a product or a
category, `pages:manage` for a page or an article.

### Words and shipping method names

Two more kinds word, for a whole language, the short texts no thing
holds by itself. Their subject is the language.

| kind | fields |
|---|---|
| `words` | `word:{the word as the main language writes it}` for each word the shop's products share: the name of an option, a value it takes, the label or the value of a fact. It holds what the language reads for it; empty reads it as the main language does |
| `shipping_names` | `method:{shipping method id}`: what the language calls the method; empty calls it as the main language does |

A word is worded once for the whole shop, on every product that carries it
and in the filters of the listings, so a proposal of words is about the
words it names and nothing else: it is read against those words when it is
prepared, approved and applied. Approving asks `products:manage` for
words, `shipping:manage` for shipping method names.

## Batches and marks

A call that prepares many proposals at once (an agent's
`propose_product_changes`) gives them one **batch**: `Prepared.batch_id`.
Each stays a proposal of its own, approved, edited, refused and found out
of date alone. The list names the batches that hold something waiting, and
`?batch={id}` shows one alone: its reason once, its rows, and one answer
for all of them.

A proposal may be **marked** (`Prepared.warnings`): what a person should
see before saying yes. Preparing a product's price marks one at which a
sale loses money, where the shop said what the product costs
(`price_warnings`): its cost, the VAT of where the shop sells, sending it, the
border and the payment fee are taken off. A marked proposal is shown in
red in the lists and on its page, and "Approve all shown" leaves it out:
it is ticked, or opened, by whoever approves it.

A proposal may also say **facts** (`Prepared.facts`): a label and a value
each, read when it was prepared and shown beside its changes. A product's
price that leaves something says how much ("What a sale of it leaves at
14.90: 3.20 EUR").

## Permissions

| Permission | Lets a member |
|---|---|
| `proposals:prepare` | Write a change for someone else to approve ("Suggest a change" on a product or a category), and see what waits |
| `proposals:approve` | Approve, edit or refuse what waits |

Approving also asks for the permission the change itself needs
(`products:manage` for the three catalog kinds, for a market, a country's
prices and a country's costs, `pages:manage` for the AI crawlers and a
language to open, `ads:manage` for a
campaign, for [where an ad leads](google.md#where-an-ad-leads-1209) and for what a [tuning round](google.md#tuning-rounds-692)
prepares, `discounts:manage` for an offer or a discount, `products:manage` or `pages:manage` for a translation, `orders:manage` for what replaces goods of an order): a proposal is not a way around it. A member who holds `proposals:approve` alone can read and
refuse. Owners hold everything.

## Pages

- `/t/{slug}/proposals`: what waits, grouped by what prepared it, with the
  values before and after. Tick rows and approve or refuse them together,
  or answer every row a group shows. The *Answered* tab keeps what was
  approved, refused or ended, and by whom.
- `/t/{slug}/proposals?batch={id}`: what still waits of one batch.
- `/t/{slug}/proposals/{id}`: one proposal beside what the shop holds
  now. The values can be edited before approving.
- `/t/{slug}/proposals/new?kind=…&subject=…`: a change written by hand.

The lists come from the read model `proposals` (rebuilt with
`timada-dashboard rebuild proposals`); the page of one proposal reads its
stream.

## The notice

When a proposal is prepared by someone who may not approve it, the members
who may are mailed that changes wait, with a link to the list. One mail a
day per shop at most, however many proposals arrive: the notice is a
stream keyed by the UTC day, and the node that claims it first sends, as
for the contact-form notices.

## Preparing from code

A rule, a writer or an agent prepares through the same function the form
uses:

```rust
crate::proposals::prepare(
    &store,
    tenant_id,
    actor,              // who the proposal says prepared it
    Draft {
        kind: KIND_PRODUCT.to_owned(),
        subject_id: product_id,
        values: vec![(FIELD_META_TITLE.to_owned(), title)],
        reason: "Wording for the keyword \"gants moto été\".".to_owned(),
        source: "writer".to_owned(),
        ..Draft::default()
    },
    now,
)
```

A new kind needs no new event: add it to `KINDS`, name its fields in
`is_field_of`, and teach `dashboard/src/proposals` to read it
(`subject`), check a value (`normalized`) and write it (`apply`).
