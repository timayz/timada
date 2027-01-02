# Markets: a price per country (#967)

A shop prices in one currency. A country whose shoppers pay in another, or
that the shop wants dearer or cheaper than the rest, is opened as a
**market**: the country, its currency, and the rule that turns the shop's
price into the country's. Every other country pays the shop's own price.

A country's price is set, not converted on the way: 49.90 € is sold
43.90 £, not 43.27 £, and stays 43.90 £ while the pound moves.

The domain is in `crates/catalog` (`market.rs`, `command/market.rs`); what
works the prices out is `dashboard/src/country_prices.rs`.

## A market

`/t/{slug}/markets` (Settings) lists them, for members who read the products
(`products:read`, what the menu asks to show the entry); its forms, and the
routes they post to, are for `products:manage`. One
stream a shop (`timada-catalog/Markets`, id `markets_id()`):

| Event | What it says |
|---|---|
| `MarketOpened` | The country is priced apart, or changes how: `currency`, `multiplier_bps`, `ending` |
| `MarketClosed` | The country pays the shop's price again |
| `MarketCostBasisSet` | What the market starts from for imported products: the supplier's cost for the country, or the shop's price |

- **Currency**: one of the shop's currencies (`timada_core::CURRENCIES`).
  The form offers the country's own (`currency_of_country`); another may be
  chosen, as euros for Sweden.
- **Multiplier**: what the shop's price, once in the country's currency, is
  multiplied by, from 0.50 to 5.00. Germany a tenth dearer than France is a
  market in euros at 1.10.
- **Ending** (`PriceEnding`): the price worked out is moved up to the next
  one ending in any cent, `.90`, `.99`, a whole unit, or a whole unit in 9
  (549 kr).

A shop prices at most forty countries apart (`MAX_MARKETS`).

**A rule is changed from what it is.** Each country listed has a *Change*
link that opens the form on its present rule (`?country=GB`): the
currency, the multiplier and the ending in force are shown, and what is
left alone stays. The blank form sent for a country already priced apart
changes nothing and comes back open on its rule (`MarketForm::opened`).
The Costs page does the same for a country that said its costs.

**What a change does beyond prices is said first** (`Consequences`,
`dashboard/src/app/t/slug/markets/mod.rs`). A shipping method is offered
to a cart in its own currency only, so a country that turns to a currency
none of the methods reaching it is in can no longer check out. And a
country that changes currency forgets every price typed by hand there:
they were in the other one. Opening a country, or changing its currency,
that would do either comes back with what it does (`?ask=1`) and is done
only once the merchant says yes. The list says for each country which
shipping methods deliver there in its currency, or that none does.

## What a product costs there

One stream per product and country (`timada-catalog/CountryPrice`, id
`country_price_id(product, country)`), away from the product's own stream,
which keeps its versions for the shop's prices and stock. A thing is the
product itself when it is sold as is, or one of its variants.

| Event | What it says |
|---|---|
| `WorkedOut` | The prices of every thing, as the rule gave them, with what they came from (`PriceBasis`: the shop's amounts, the rule, the rate and its day) |
| `SetByHand` | The things a person typed a price for, or left to the rule again |
| `WorkedFromCost` | As `WorkedOut`, from what the shop's price rule makes of the supplier's cost for the country |

A typed price stands before the one worked out
(`CountryPriceState::amount_of`). Each price may carry the one a reduction
is shown against; worked out, it is the shop's by the same rule, kept while
it stays above the price.

**What is crossed out is never above what the country was shown
before** (`Market::work_out_after`, `CountryPriceState::compare_at_ceiling`,
#1106). The price and the one it is reduced from are both worked out at
the day's rate and by today's rule, so a rate or a multiplier that moved
since the country's prices were last worked out would cross out a price
nobody there was ever asked: sold 548.90 kr at 11.00 kr a euro, a product
reduced from 49.90 € to 39.90 € on a day at 11.50 would show 573.90 kr
crossed out. It shows 548.90 kr: the lower of what the rule gives and what
the country was shown. A reduction in the European Union is told against
the lowest price of the thirty days before (directive 98/6/EC, art. 6a).
The shop's own price is held to that by its `PriceTrail`, and each thing
has one in each country: what the country was shown is the lowest it cost
there over the thirty days before its price there began, or the price
crossed out there while a reduction is on. So a reduction the shop says a
day after it lowered its price shows in the country too. Only the time the
product was on sale counts: a draft has its prices in each country from
the day it is priced, and nobody was asked them. A country shown nothing yet (a market that opens, a new
product) starts from what the rule gives. A price typed by hand is the
merchant's to answer for.

Every event names the country's currency. A market that changes currency
leaves the stream as it is: prices in another currency than the market's
are read by nobody (`load_market_price`), and the first event in the new
one forgets them.

A product's "Prices by country" tab shows each market: the shop's price,
the price there, whether the rule or a person set it, and the fields to
type one.

## Working a price out

The saga `timada-dashboard/country-prices` hears what moves a price: a
product priced, a variant defined, priced, repriced or removed, a
reduction set, a market opened or changed. For each market of the shop it:

1. reads the product, the market and the stream of the country, as they
   are at that moment;
2. stops when the prices held came from the same amounts of the shop and
   the same rule (`PriceBasis::same_source`): a price does not follow the
   rate;
3. reads the euro reference rate of the day for both currencies
   (`dashboard/src/ecb.rs`), crossing through the euro;
4. converts each amount, multiplies it, moves it up to the ending
   (`Market::work_out`), and writes `WorkedOut`.

A market that opens walks the shop's products off the read model, two
hundred at a time.

When the rates cannot be read, the pass fails and is run again: the one
fault of an outside service this saga fails on, since nothing else would
work the prices out later. A currency the Bank publishes no rate for is
left to be typed.

## From the supplier's cost

A product imported from AliExpress costs the shop something else in each
country: the delivery differs, and so does what the border takes. A market
may start from that cost instead of the shop's price, for the products
linked to an item of the supplier's. The Markets page says which a market
starts from, and changes it (`set_market_cost_basis`, the event
`MarketCostBasisSet` on the shop's markets).

For such a market and a linked product (`Aliexpress::read_countries`):

1. the item is read as delivered to the country, in the currency the shop
   buys in: its combinations, then its delivery there, with the EU's
   charges on imports where the country is in the EU;
2. the shop's price rule (the product's own, else the shop's) makes a price
   of each combination's cost there, with what the border adds for that
   country (`timada_aliexpress::cost_amounts`): what the shop would ask
   were that country its own;
3. the market's rule turns those amounts into the country's, as it does the
   shop's own prices: converted at the day's rate, multiplied, moved up to
   the ending (`work_out_from_cost`), and kept as `WorkedFromCost` in the
   product's stream for the country.

The prices stand while the cost there and the market's rule do: they do
not follow the rate, and the shop's own price moving does not move them.
A typed price still stands before them. A combination AliExpress does not
quote for the country has no price there, and is not on sale there.

This happens after each read of the product by the sweep, at the pace of
the supplier's call budget, when a member asks for a read, and when a
member adds a combination found (see
[AliExpress](aliexpress.md#a-country-priced-from-its-own-cost)). So a
market that turns to the supplier's cost keeps its prices until its
products are next read. One that goes back to the shop's price is worked
out again at once.

Between two reads the saga works from what the last one kept
(`PriceBasis`, beside the prices; `Supplied` in `country_prices.rs`,
#1105):

- **A new multiplier or ending is applied at once** to the amounts kept,
  at the day's rate: the page's « every product is priced there again by
  the new rule » holds for imported products too.
- **A variant no combination of the supplier's fills** (one the merchant
  added by hand to an imported product) starts from the shop's own price,
  by the country's rule, and follows it; the combinations beside it keep
  what their cost gave.
- **The shop's price tolerance holds here too.** A read leaves the
  country's prices alone while what the shop's rule gives is within the
  tolerance of what they came from (`PriceBasis::stands_for`), so a cost
  that moves by a cent does not move them, at that day's rate, where the
  shop's own price would stand. A member's read follows the rule to the
  cent, as it does at home.
- **When no read can price the product there any more, it goes back to
  the shop's price**, and moves with it again: the link ended, the shop
  has no price rule left (it prices by hand), the shop now buys for that
  country, AliExpress no longer sells the item or delivers it there, or
  quotes it in another currency than the product's. The link ending is
  heard at once; the others are met at the product's next read.

What starts from the shop's price, then: a product that is not linked, a
shop that prices by hand, the country the shop buys for (its own price
already comes from that cost), a country AliExpress does not deliver the
item to, and a country it did not answer for yet (which keeps what it
had).

## What a shopper sees and pays

**The shopper's country** is the one they chose: the country chooser at the
foot of every page of a shop that prices countries apart, or an address
that names it (`?country=GB`, as the links of a country's feed and ads do).
The browser keeps it in the `country` cookie for a year
(`browser::shopper_country`, `remember_country`). Nothing is guessed from
where a request comes from; a visitor who chose nothing reads the shop's
own prices, and so does one whose address asks for them (`?country=none`,
[the shop's own feed](#a-countrys-feed)), which also drops the cookie.

**A country's own address** (`/en-gb/…`, a language worded for a country:
see [storefront](storefront.md#a-language-worded-for-a-country)) is priced
for that country whatever the browser kept, so a search engine and a
shopper read one price at one address. Showing one of its pages makes the
country the browser's, so what the shopper does next from it (adding to the
cart, paying) is priced the same; the checkout priced again for another
country (`?country=DE`) still goes before the address. From the country
chooser, a country that has an address of its own in the visitor's language
is answered from there (`/en/shop?country=GB` leads to `/en-gb/shop`), and
one that has none leads away from another country's address to its
language's own (`/en-gb/shop?country=DE` to `/en/shop?country=DE`); the
chooser at a country's address lists only the countries that lead
somewhere. The chooser sends the rest of the address along
(`query_but`): a search, a filter, a page or a variant stays.

A product with no price in the visitor's country
(`Product::is_unpriced`: sold as is, or left with no combination sold
there) shows no price and no way into a cart, on its card and on its
page; one with options leaves out the combinations not sold there.

**The language never changes with the country.** A country worded in
another language only (`fr-be` for a visitor reading Dutch or English) is
no address of theirs: `/nl/katten/halsband?country=BE` stays where it is,
priced for Belgium, as in a shop that words no country apart. The same path
under `/fr-be` would name nothing, the slugs being Dutch
(`Languages::for_country`). So a visitor changes language with the
languages' links, which lead to the same page by its slugs there, and
country with the chooser.

**On the pages**, the storefront keeps its own copy of the markets and of
what each product costs in them (`storefront_markets`,
`storefront_country_prices`, filled by the catalog subscription). When the
visitor's country is a market (`priced_for`), the library's readers return
every product at that country's prices, in its currency
(`markets::price_product`), so a page, its structured data and what it
tells the Google tag and the Meta pixel all say the same. A thing with no
price in the market is not on sale there: a variant is left out, and a
product sold as is shows no price, rather than the shop's own in a country
that pays in another currency.

**A listing** is narrowed and sorted by the prices it shows (#1036). The
copy keeps, for each market and each row of a page
(`storefront_category_products`), what the product costs there:
`storefront_country_listings`, with the two orders a sort by price reads
it in. A product listed has a row in every market, without a price while it
has none there, so it matches no band and sorts last. The rows follow the
pages that list the product, its combinations and its prices in a country
(`markets::list_in_countries`); a market opened or closed walks the
products, two hundred a transaction, before the list of markets is written.
`ProductQuery::priced_in(country)`, which the library's readers set from
the request, makes the band and a sort by price read those rows; a search
reads the row of the whole shop's page for each product it finds. The
bands the storefront offers are in the market's currency, ten times as
wide in kronor and kroner and four times in zlotys (`price_bands`).

**The cart** is quoted for the same country: the storefront asks
`GET /store/carts/{id}?country=GB`, and the dashboard prices each line from
`catalog_country_prices` (`QuoteSource::country_prices`,
`Sellable::priced_in`). The answer says which market it was priced for
(`priced_for`) and which countries the shop prices apart (`markets`).

**A cart is delivered where it was priced for** (`CartView::sells_to`): at
a market's prices, to that country alone; at the shop's own, to any country
the shop does not price apart. Shipping methods are offered in the
cart's currency, as before: a market in another currency needs a method
priced in it.

**The checkout prices the cart again when its country changes.** Its form
names the countries the cart is delivered to as priced, and those it is
delivered to at other prices (`CartView::elsewhere`,
`CartView::delivery_countries`): each country that pays other prices and
that a shipping method reaches in the currency it pays in. Picking one of
those asks for the page again with the country in its address
(`/checkout?country=DE`), which the browser keeps as the chooser's would,
and the page's script puts what the answer prices in place of what stood:
the lines, the offers, the discount, the shipping methods, the total, and
the amount and currency of Stripe's form. What the shopper typed stays, and
a notice by the country says the prices changed. Two cases:

- **Something in the cart has no price in the country picked.** The cart
  cannot be ordered there: the form goes back to the country it was priced
  for, says so, and the browser keeps that country.
- **A payment opened before the country changed.** No money is held before
  the shopper confirms, and each request to pay opens a payment of its own,
  priced for the delivery country (below): the earlier one, never
  confirmed, is cancelled with the other payments left open.

A wallet's sheet (Apple Pay, Google Pay) cannot be priced again: it offers
only the countries the page's prices hold for.

**The payment** is priced for the country the goods go to, from the
streams (`pending_payment`, `load_country_prices`): the order, its invoice
and its mails carry that country's amounts and currency. A shopper who was
shown another country's total is refused with `price_changed`, never
charged a total they did not see.

An order paid in another currency than the shop's costs keeps them at the
day's rate, in the currency it was paid in (see
[What a sale costs, and leaves, in a country](#what-a-sale-costs-and-leaves-in-a-country-970));
only one whose two currencies have no published rate between them records
no profit.

## A discount code in another currency

A percentage is the same in every currency. A fixed amount ("5 € off") is
in one, and is worth an amount of its own in each other currency the shop
sells in, kept in the discount's stream (`timada-discounts/Discount`):

| Event | What it says |
|---|---|
| `AmountWorkedOut` | What the amount is worth in `currency`, with the rate it came from and its day |
| `AmountSetByHand` | What a person says it is worth there, or `None` to go back to the one worked out |

The saga `timada-dashboard/discount-amounts`
(`dashboard/src/discount_amounts.rs`) hears a discount created and a
market opened. For each currency of the shop's markets that is not the
discount's own and has no amount worked out yet, it converts the amount at
the euro reference rate of the day and rounds it to the nearest whole unit,
one at least (`round_amount`): 5 € is 4 £, 56 kr. A discount's own amount
never changes, so an amount is worked out once for a currency and stays,
whatever the rate does after. The amount follows the currency, not a
country: a market's multiplier and ending do not touch it.

A typed amount stands before the one worked out (`AmountIn::cents`). The
discount's page lists the currencies under "In other currencies", with
where each amount comes from and a field to type one.

A cart in a currency the discount has no amount for (no rate published and
nothing typed, or a market opened a moment ago) refuses the code with
`discount_currency`, as before. What is taken off never leaves less than a
card payment takes (`min_charge_cents`): about 0.70 € in every currency
(0.60 £, 7.50 kr in Sweden), which is more than the payment service's
smallest charge in each. A charge converted to the currency the shop is
paid out in must meet that currency's smallest charge too, so thirty pence
would be refused by a shop paid out in euros.

## A checkout offer in a country

An offer prices one unit of an item below its price. In a country the shop
prices apart the item has a price of its own, so the offer has one too,
kept in the shop's offers stream (`timada-discounts/Offers`):

| Event | What it says |
|---|---|
| `OfferWorkedOut` | What the offer costs in the countries named (`OfferCountryPrice`: the price, the minimum for the rest of the cart, the rule and the rate they came from); a country named replaces what was worked out for it before |
| `OfferSetByHand` | What a person says it costs in a country, in the currency its shoppers pay in, or `None` to go back to the one worked out |

The saga `timada-dashboard/offer-prices` (`dashboard/src/offer_prices.rs`)
hears an offer created and a market opened or changed. For each market
whose price held did not come from the rule the market has now
(`OfferCountryPrice::by_rule_of`), it converts the offer's price at the
euro reference rate of the day, multiplies it and moves it up to the
market's ending, as a product's price is (`Market::price`); the offer's
minimum the same way, up to a whole unit. 12 € is 10.99 £ in a market on
`.99`, from 50 € is from 44 £. One event an offer names every country
worked out, so the stream grows by the offers, not by the countries. An
offer's own price never changes: a country's price stands until the
market's rule does.

A typed price stands before the one worked out while the country still
pays in the currency it was typed in (`OfferCountry::price_in`); it must be
below what the item costs there. The Offers page lists each offer in each
market under "Prices by country", with the field to type one.

A cart priced for a market takes the offers as that country gets them
(`OffersState::sold_in`): at the country's price and minimum, and only
below what the item costs there. An offer with no price in the market (a
currency without a published rate and nothing typed, or a market opened a
moment ago) is not made there, rather than at the shop's own price. Every
other country gets the offer as the shop made it.

## Proposed

Three kinds of [proposal](proposals.md) are about markets, read and applied
by `dashboard/src/market_proposals.rs`:

| Kind | About | Once approved |
|---|---|---|
| `market` | a country, by its two letters | it is priced apart by the rule proposed, or changes how (`open_market`): every price there nobody typed is worked out again. With `market_basis`, what its imported products start from is set in the same write (`open_market_from`): a node that stops leaves no country opened half the way. Its three values empty, the market is closed (`close_market`) |
| `country_price` | a product in a market | the price is typed for the country (`set_country_prices`), or left to the rule again; with `compare_at`, the price a reduction is shown against there |
| `country_costs` | a country, by its two letters | what a sale there costs the shop where that is not its usual (`set_country_costs`): what the proposal leaves out stays, an empty value is the shop's usual again |

An amount is only worth what its currency is: a proposal that says one, a
price typed in a country or what a sale there costs, keeps the currency it
was said in (*Amounts in*) and ends out of date when the country, or the
shop's costs, count in another by the time it is approved or made.

An agent prepares the first with `propose_pricing_rule` and a `country`
(what is left out stays as the market has it; a country not priced apart
yet starts from its own currency, × 1.00, to the cent), the second with
`propose_product_change`, a `country` and a `price`, and `variant_id` for
a product that sells variants. The second says beside the change what the
shop charges and what the country's rule gives, and what a sale at the
price proposed leaves there: with the VAT of a sale there, what a sale
there costs, and the price read at the day's rate when the country pays in
another currency. One below break-even carries a warning for whoever
answers, as a price proposed for the shop does (#1114). A price proposed for a
country that is no market is refused: its rule comes first. Typing a price
keeps the one a reduction is shown against while it is still above the new
price. Preparing asks `products:read`, approving `products:manage`, as the
Markets page and the "Prices by country" tab do.

The same tool says what the country's imported products start from
(`basis`: `price` or `cost`, [from the supplier's
cost](#from-the-suppliers-cost)) and closes a market (`close`): a closing
empties the market's values, is marked so a person answers it by itself,
and the country then pays the shop's own price again.
`propose_product_changes` with a `country` types the prices of many
products there in one batch, each marked when it would lose money.

A price a reduction is shown against in a country (`compare_at`) goes
with a price typed there, above it, and a proposal is refused one above
the lowest the country was shown for the thing over the thirty days before
that price (`CountryPriceState::compare_at_ceiling`, the same reading as
above), or while the product is not on sale. It may come with a lower
price, or alone once the price was lowered. The tab lets a member type any
price above; a proposal may only measure a reduction from a price the
country's shoppers had.

`propose_country_costs` prepares a country's costs (the Costs page's
second card, [what a sale costs in a
country](#what-a-sale-costs-and-leaves-in-a-country-970)); the shop's
usual costs come first and stay a person's to say. A country that says one
part of its border, an amount or a share, says the whole of it: a proposal
that leaves the other part empty is marked when the shop's usual has one,
which no longer counts there.

## A country's feed

The feed of a market (`/feeds/{token}/gb-en/google`, and the Meta and
TikTok ones) lists each product at that country's prices, in its currency
(`FeedProduct::priced_in`, read off `catalog_country_prices`), and a
product with no price there is left out. The delivery prices listed are the
ones given in the market's currency.

**Every feed says in its links what its page is priced by**
(`FeedShop.links`, a `FeedLinks`), so the page a shopper lands on, and its
structured data, show the price the feed gave: Google compares the two, and
asks for the same price whatever cookies the browser holds. Without it, a
link that says nothing is priced for the country the browser kept from an
earlier visit, which may be another one's.

- **A country's feed names the country** (`/p/blue-mug?country=GB`,
  `?v={id}&country=GB` for a variant), whether the shop prices it apart or
  not. A country it does not price apart is shown the shop's own prices.
- **A country whose language the shop words for it** has its own address
  (`/en-gb/…`, see [storefront](storefront.md#a-language-worded-for-a-country)):
  the feed of that country and language (`gb-en`) leads under it
  (`/en-gb/p/blue-mug`), which says the country by itself, and words each
  product, each shared word and each shipping method as the country does,
  over what the language says. A brand campaign's ad for that country leads
  there too. The country's feed in another language (`gb-fr`) names the
  country in its links as before, and its pages are read in that language,
  priced for the country: a visitor is never moved to the country's address
  in another language.
- **A feed is in a language the storefront has an address in for that
  country** (`ShopLanguages::spoken_for`): the main one, each other
  language, and a language worded for that very country. English for the
  United Kingdom alone (`en-gb` without `en`) gives the United Kingdom an
  English feed and Ireland none; the country path, the campaigns and the
  market check choose a country's language the same way.
- **The shop's own feed** (`/feeds/{token}/google`) is for no country. Once
  the shop prices a country apart, its links ask for the shop's own prices
  (`?country=none`, `timada_catalog::OWN_PRICES`). In a shop that prices no
  country apart, every page shows one price, and these links say nothing.

A link's country is the visitor's from then on, as one chosen at the foot
of a page is: someone who chose Germany and then follows a link of the
French feed reads French prices on the pages that follow, until they choose
again. `?country=none` makes the browser forget the country it kept.

The market check of a country (`launch.md`) reads the same feed, and asks
each product page at the address the feed gives, as a browser going there
does, so the currency it finds there is the market's. The country path's currency step holds once the
country's market pays in the country's currency, whatever the shop's own
prices are in.

## What a sale costs, and leaves, in a country (#970)

The same product does not leave the same in two countries: a card from
abroad costs more to take, the supplier does not ask the same to deliver
there, the border does not charge the same way, the VAT differs, and money
paid in another currency costs something to turn into the shop's. A
country is **read apart** when the shop prices it apart (a market) or said
what a sale there costs. Every other country is read as the shop's usual.

- **What a sale there costs** is said on the Costs page, under the shop's
  own costs (`SaleCosts::CountryCostsSet`, one event a country, whole;
  `CountryCostsForgotten` goes back to the shop's usual): sending a parcel,
  the border (a share of the goods' value and an amount, which go
  together), the payment fee (a share and an amount), and what turning the
  payment into the shop's currency costs. A field left empty is the shop's
  usual (`ShopCosts::in_country`, `SaleCostsState::costs_in`). The amounts
  are in the currency of the shop's costs, which are said first. Costs
  told in another currency forget the amounts each country said in the
  one left (`CountryCosts::in_another_currency`: 4.00 € is not 4.00 $),
  and the page names the countries; shares, and an amount that is
  nothing, stay.
- **What the supplier asks for a product delivered there** is read from
  AliExpress for that destination, after an import and at each sync, for a
  linked product and each country read apart but the one the shop buys
  for (`Aliexpress::read_countries`: the item, then its delivery, two
  calls a product and a country, at the products' lane's pace). It is
  kept in a stream per product and country (`timada-catalog/CountryCost`,
  `SupplierRead`), which no storefront key reads, and stands in for the
  product's own costs in that country (`ProductCosts::in_country`,
  `load_product_costs_in`). A read within the shop's price tolerance of
  what is kept writes nothing. A country the supplier does not deliver
  the item to has its costs forgotten, and its delivery time with them:
  « it delivers this item nowhere there » is an answer, not a read that
  failed (`AeError::no_delivery`). A quote in another currency than the
  product's own is no cost of it either, as for the main read: a shop
  that came to buy in dollars does not have 12.40 $ counted as 12.40 €.
- **Both are forgotten once nothing reads the product for the country any
  more** (#1104), or they would stand for ever, only a read writing them:
  a product the merchant now stocks would go on telling a country the
  supplier's days and counting the supplier's cost in its margins there.
  The saga `timada-dashboard/country-reads`
  (`dashboard/src/country_reads.rs`) hears the link to the supplier's item
  end, the product archived or deleted, a country no longer priced apart
  and a country that no longer says its costs, and forgets what was kept
  (`CostForgotten`, and the country's delivery days set to none); a
  country still read apart for the other reason keeps everything. Each
  read of a linked product forgets what is kept for a country it no
  longer reads (`forget_after_read`), which is what catches a shop that
  comes to buy for that country. The product's own cost and delivery time
  count there again. A person cannot type a product's cost or delivery
  time for one country: with this, a product that is no longer the
  supplier's is no dead end, it has one cost and one time everywhere.
- **The VAT** in a price is the one of a sale there (`PriceVat::rate_in`):
  the United Kingdom's for a company registered there, none in any other
  country outside the EU, the country's own rate for a company in the
  One-Stop Shop, the rate at home for every other.
- **A price paid in another currency** than the shop's costs is read at the
  European Central Bank's reference rate of the day (`margins::sale_in`,
  `Turned`). A margin is told in the product's own currency; without a
  rate nothing is told.

Read with all of it:

- the product's **Cost & margin** tab, a table a country under the shop's
  own, with the break-even return of an ad there;
- the **margin tiers** of a country's feed (`FeedMargin.costs`, `rate`,
  `country`), so a campaign for that country bids by what a sale there
  leaves;
- `get_product` (`margins_by_country`);
- **the costs an order keeps**: those of the country it is delivered to,
  and, for an order paid in another currency than the shop's costs, reckoned
  at the day's rate and told in the currency it was paid in
  (`PendingPayment::costs_currency`, `Command::costs_at_rate`,
  `OrderCosts::reckon_at`). The sales report, which is told from the
  orders, follows: what a country leaves is what its orders left. Turning
  the payment is kept with the payment fee: an order's costs have no line
  of their own for it.

### Delivery time to a country

A shopper is shown how long delivery takes to their country, and the
country's feed says it:

1. what was said of the product for that country
   (`timada-catalog/CountryDelivery`, a stream per product and country: what
   the supplier's read for that destination found);
2. else the product's own delivery time;
3. else the shop's time for that country
   (`timada-catalog/CountryDeliveryDefaults`, set on the Shipping page);
4. else the shop's usual.

The storefront copies both streams (`storefront_country_delivery`,
`storefront_country_delivery_defaults`) and overlays a page's products for
the country its visitor chose, priced apart or not. A cart is quoted the
same way for the country its visitor chose, priced apart or not too
(`store_carts::cart` hands the quote the country the storefront names,
and keeps `priced_for` for the ones priced apart), from the read model
when shown and from the streams when paid, for the country delivered to.
At the checkout the time follows the country picked in the form: in a
shop that gives some country a time of its own
(`delivery_follows_country`), the page asks itself again for that country
and takes the answer's delivery time (`retime` in the checkout's script).
So the order and its mails say the time the shopper was shown. Both are streams of their own, not more events of
the product or of the shop's default: a storefront built before them
reads those whole and would stop at an event it does not know.
