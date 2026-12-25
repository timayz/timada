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

`/t/{slug}/markets` (Settings, for `products:manage`) lists them. One
stream a shop (`timada-catalog/Markets`, id `markets_id()`):

| Event | What it says |
|---|---|
| `MarketOpened` | The country is priced apart, or changes how: `currency`, `multiplier_bps`, `ending` |
| `MarketClosed` | The country pays the shop's price again |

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

## What a product costs there

One stream per product and country (`timada-catalog/CountryPrice`, id
`country_price_id(product, country)`), away from the product's own stream,
which keeps its versions for the shop's prices and stock. A thing is the
product itself when it is sold as is, or one of its variants.

| Event | What it says |
|---|---|
| `WorkedOut` | The prices of every thing, as the rule gave them, with what they came from (`PriceBasis`: the shop's amounts, the rule, the rate and its day) |
| `SetByHand` | The things a person typed a price for, or left to the rule again |

A typed price stands before the one worked out
(`CountryPriceState::amount_of`). Each price may carry the one a reduction
is shown against; worked out, it is the shop's by the same rule, kept while
it stays above the price.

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
