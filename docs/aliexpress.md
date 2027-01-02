# AliExpress

A shop imports products from AliExpress's dropshipping catalogue through the
**platform's** AliExpress app, which acts for the AliExpress buyer account of the
company the shop sells as. The dashboard keeps each imported product in step with
AliExpress: its stock, its price when a rule prices it, and whether AliExpress still
sells it.

## Setting it up (operator, once)

1. On AliExpress's open platform, create an app with access to the dropshipping API.
   AliExpress has to approve that access before product calls work.
2. Register `/aliexpress/callback` under `server.url` as the app's callback, and
   `/aliexpress/webhook` as its message push callback with the topic
   `DROPSHIPPER_ORDER_STATUS_UPDATE` ticked (the App Console's notification tab).
   AliExpress only pushes to an HTTPS address with a CA-issued OV or EV certificate.
3. Put the app's key and secret in `[aliexpress]` (`app_key`, `app_secret`), with
   `secrets.key` set so the tokens can be sealed. Without both, nobody can connect.

AliExpress counts every call against the one app, whichever company it acts for. Read
the app's daily quota in the open platform's console and set `calls_per_day` from it,
leaving a margin (see *The day's calls*).

## Connecting the account (company owner)

On the company's page (`/companies/{id}`), press *Connect the AliExpress account*.
AliExpress asks the buyer account to say yes to the app, then sends the owner back.
The tokens are kept sealed on the company (`Company::AliexpressAuthorized`). Every
tenant selling as the company imports through that account and places its orders
with it; *Disconnect* forgets it for all of them.

Connecting the same buyer account again, from the same or another company, gives a
new token: AliExpress may retire the earlier one, so one buyer account belongs to one
company.

## Setting up a shop (merchant)

On `/t/{slug}/aliexpress`, for members with `aliexpress:manage`:

1. The shop must sell as a company (linked on its Invoicing page) whose account is
   connected. The page says which of the two is missing.
2. Choose what the shop buys in:
   - the country goods ship to;
   - the currency, one the shop sells in;
   - the language products are worded in.
3. Keep or change the **price rule**: multiply the cost, add an amount, and round to
   the cent, up to the next .90, up to the next .99, or up to a whole amount. A rule
   never goes below cost, and what it gives is the catalog price, VAT included. Blanking
   every row prices by hand: the import uses the cost as the starting price and later
   reads leave prices alone.

   Cheap items usually bear a higher rate than dear ones, so the rule can go by
   **cost band**: each row prices costs up to its amount (inclusive) that no lower
   band took, and the last row prices any higher cost. Up to ten bands; each has its
   own multiplier, amount added and rounding. A blank row is dropped, and two bands
   ending at the same amount are refused. A product's own rule (on its page) is one
   rate for every cost.

   A price never falls below the price at the end of a lower band, so a supplier's
   one-cent rise cannot cut it at the next read. With ×2.5 up to 25.00 and ×2.2 above,
   a cost of 25.01 stays at 62.50 until ×2.2 catches up, at about 28.41. A price held
   this way still takes its own band's rounding.

   A tenant is created with the usual rates for dropshipping as its rule, each rounded
   up to the next .90: ×3 up to 10.00, ×2.5 up to 25.00, ×2.2 up to 50.00, ×1.8 up to
   100.00, ×1.5 up to 250.00, ×1.3 above.

   The **price tolerance** (up to 20 %, blank by default) leaves a price alone while
   what the rule gives is within that much of it, so a small move in the cost neither
   changes the price nor stops a shopper at checkout. It is measured from the price as
   it stands, so small moves that add up are not each let through. The shop absorbs
   the difference until the rule's price leaves the tolerance. *Sync now* always gives
   the rule's price.

*Stop importing* forgets what the shop buys and how its orders go. The imported
products stay as they are, and so do the price rule and the company's account.

## Importing

Paste a product's number or address and press *Import*. The dashboard fetches the
product in the background, on the first node to take it on. It then fills a **draft**:

- the name, the description as plain text, the facts, and up to twenty pictures,
  including each colour's own;
- one option per AliExpress property and one variant per priced combination, the
  AliExpress sku id as its code;
- each variant's stock from AliExpress, with stock counted from then on (see
  *Stock* in `docs/architecture.md`).

Some items vary by a property that is not the shopper's to choose, such as where they
ship from or to. On the product's *Options & variants* tab the merchant hides that
option at the value the shop buys (*Shoppers see Ships From*: *No, always France*). Only
the combinations taking that value are then on sale, shown without the option, and an
order is placed for the combination the shopper's choices resolve to, so it names that
value. The other combinations stay linked and keep being read, so the merchant can
change the value later.

An import that makes nothing says why on the shop's *AliExpress* page. What would go
the same way again fails it at once: AliExpress saying no (it no longer sells the item,
or delivers it nowhere in the shop's country), a shop not set up. What may pass does
not: when AliExpress did not answer, or the store failed before anything was made, the
import is put off (`ImportDeferred`) and the node the item belongs to tries again on
its own, 2 minutes later, then 15 minutes, 1 hour, 6 hours and 12 hours after the try
before (`IMPORT_RETRY_DELAYS_SECS`). The page shows *Trying again* with what the last
try met. A sixth try that makes nothing fails the import, with that reason. Asking for
the import again by hand starts the tries over.

One worker takes the imports asked for, of every shop, one after the other, and each
ends when its draft is made. A request that waited more than ten minutes for its turn
(many asked for at once, or a node that was away) is put off the same way, with « The
import waited too long for its turn. »: the sweep makes it within minutes, and none
stays *Importing* with nobody to make it. In a shop that reads countries apart
([below](#a-country-priced-from-its-own-cost)), what the item costs delivered to each
is read after the import, on its own: the imports behind do not wait for it.

The merchant checks the draft and publishes it. The same item can be imported once per
shop; one whose import failed, or that was unlinked, can be imported again. So can one
whose product was archived: archiving unlinks it (a read that finds the product
archived or gone does too), and an import asked for anyway unlinks it first.

An import can also come from a [proposal](proposals.md#imports): an agent names the
products and a category (`propose_import`, see [the MCP server](mcp.md)), and a member
who holds `aliexpress:manage` approves each. The category is kept for the item on a
stream of its own (`timada-aliexpress/ImportFiling`: `Wanted`, then `Filed` once the
draft is in it), so the import itself is the one above and the draft it makes is filed
there. A category wanted for an import that failed stands for the item's next import
by hand; a proposal is not compared against it, so an item whose import failed can be
proposed again, into that category or another.

## Finding products

*Find products by keyword* on the AliExpress page, or *Find products on AliExpress* on
a category's page (which searches the category's name and files what is imported
there), opens `/t/{slug}/aliexpress/find`, for members with `aliexpress:manage`. The
search goes through the company's account (`aliexpress.ds.text.search`), for the
shop's country, currency and language.

AliExpress answers **twenty results a page**, whatever is asked, with how many it
found in all. Each result has its title, picture, price in the shop's currency, how
many were ordered, its rating when somebody rated it, and whether the shop sells it
already or is importing it. The match is loose: more words find more results, not
fewer, and a count is a count of matches, not a judgment of them.

What narrows a search:

| Asked of | By |
|---|---|
| AliExpress | the keyword; *Most ordered* in place of its own order; *Only its category* under a result, which searches that one category of AliExpress's alone |
| the page read, here | a price range, a minimum rating, a delivery within a number of days, a country shipped from |

The filters applied here keep what passes among the twenty results of the page read:
the next page holds more. A minimum rating leaves out what nobody rated yet.

A result says nothing of its delivery. Ticking *Read what delivering each result
costs and takes*, or filling a filter on the delivery, asks AliExpress for it, **one
more call a result** (`aliexpress.ds.freight.query`, for the combination the result's
address names). AliExpress refuses calls that come together, so they are asked one
after the other, for twelve seconds at most: what is left is read by the next look at
the page. A result whose delivery was not read says so and stays in the list; one AliExpress delivers nowhere in the shop's country, or gives no delay or no
country for, does not pass a filter on them.

Tick results and press *Import the ticked products*: each is imported as above, as a
draft, filed in the category chosen (kept on `ImportFiling`, as a proposal's is).
Nothing is published.

Opened from a [niche study](keywords.md) (*Count them at AliExpress with* a shop,
under the study's count of products), the page searches the study's first keyword and
offers the count AliExpress gives as the study's products at the supplier: *Offer N to
the study*. The count is the search's own, for the keyword and the AliExpress category
it is narrowed to; the filters applied here do not change it. It waits on the study as
a suggestion its owner takes or dismisses, and counts for nothing before.

Searches spend the searches' lane of the day's calls (see *The day's calls*): a page
of results is a call, a delivery read is a call. When the lane is empty the page says
in how long to search again; nothing waits, and nothing is taken from the sweeps.
What AliExpress answered is kept on the node for a while (a page of results ten
minutes, a delivery an hour), so going back to a page costs nothing.

An agent makes the same search with `search_supplier` (see
[the MCP server](mcp.md#the-supplier-a-search-then-an-import)), with a key that holds
`aliexpress:manage`: the same lane, the same answers kept, the same filters.

## Keeping in step

A read of AliExpress is one call per product for its combinations
(`aliexpress.ds.product.get`) and one for what delivering one costs and takes
(`aliexpress.ds.freight.query`). Dropshippers have no call that reads several
products, and no push when one changes (checked in the open platform's API list), so
what keeps a catalogue in step is reads, and the app's calls are limited while
catalogues are not. A routine read (the sweep's, or a cart's) spends one call on most
products: delivery seldom moves on its own, so the node keeps what it last read of it
(`aliexpress_deliveries`, its own table) and asks again only when the combination it
asked about costs something else, or a week went by. A read before a payment, or for a
member, asks both every time.

What a combination **costs** the shop, which its price rule prices from, is three
things:

- what AliExpress asks for it, VAT included (`price_include_tax`);
- what delivering one to the shop's country costs;
- for goods AliExpress ships into the EU from outside, what it adds to the order for
  them. That is the flat customs duty of a parcel worth 150 EUR or less, with the
  destination's VAT on it, and the processing fee of any parcel, each counted per
  kind of goods in the parcel. The amounts are operator settings, as the law dates
  them: `[aliexpress] import_duty_cents` (3 EUR from 2026-07-01 until 2028-07-01) and
  `import_fee_cents` (2 EUR from 2026-11-01).

Each product is priced as one kind of goods. The delivery answer says where goods ship
from (`ship_from_country`); an answer that does not say is taken for China, where most
of them ship from. A shop buying in another currency converts the euro amounts at the
day's rate of the European Central Bank, and prices without them when it has none. A
product worth more than 150 EUR before VAT carries the fee alone: the duties it pays
instead hang on its customs heading, which no read tells. The product read carries no
import charge, and AliExpress bills these charges with the order (#557: an order shipped
from China to Italy on 2026-11-04 paid 5.66 of tax on 6.28 of goods and delivery, an
order from a German warehouse its 19 % VAT alone).

Each node goes through the imported products due, its own share, and reads each
again. A read asked for is no event: the node a product belongs to reads it, and the
item's stream hears only of what a read found (#472), so a product read every day for
years stays far from the 65,535 versions a stream holds. A product is due when it was
last tried longer ago than `[aliexpress] sync_every_secs` (a day).
A read that failed, or a shop that cannot read for now (suspended, or no account
connected), waits for the next period like one that worked, so it takes no turn from
the others.

On a timer of its own (`sync_check_secs`, an hour by default), a node renews every
connected company's access a quarter of its lifetime before it lapses, a day at most
(a token living a day is renewed with six hours left, not at every sweep, #472),
whether or not its shops have anything imported: the platform keeps which companies are connected and until when
(`tenancy_aliexpress_accounts`), and one node per token renews it (a
`timada-aliexpress/TokenRefresh` claim, keyed by company and token). An access
AliExpress no longer renews means an owner connects again.

The expiry the company keeps is AliExpress's own date when its answer gives one
(`expire_time`, `refresh_token_valid_time`), else the time of the answer plus how
long it says the token lasts (`expires_in`); an answer that says neither gets a day,
never "lapsing now".

That expiry is only the dashboard's reckoning, and AliExpress may end a token before
it: the account said yes again elsewhere with the same app (another deployment, a
local dashboard), or took its yes back. It then answers every call
`IllegalAccessToken` (#789). The client takes that answer as its own case, whatever
the call was (`AeError::access_refused`): the node renews the token at once through
the same claim, so one node asks, and makes the refused call again, once, with the
new token (`Aliexpress::client_of`, `renew_refused`). A node still holding the old
token finds the company's new one the same way, without a second renewal. When no
token is to be had now (another node holds the claim, AliExpress does not answer),
the call fails as it did and the next one tries again.

A token the host itself renewed less than ten minutes ago and AliExpress already
refuses is not renewed again before those ten minutes are over: two deployments
sharing one account would end each other's tokens call after call. The log then asks
whether the account is connected to another deployment of the app.

When the renewal is refused too (a code of AliExpress's own, not the network or a
limit), when the refresh token is past its date, or when the renewal answers the
very token AliExpress refuses, nothing more can be done from the platform: the
company records `AliexpressLapsed`. From then on nothing is asked in the account's
name (no client is made for it, so the sweeps pass its shops over and no call is
spent), its renewal is no longer due, and the company's page and its shops'
AliExpress pages say *Access refused* with where to connect it again. The owners are
mailed once per lapse through the mailroom (`timada-aliexpress/LapseNotice`,
`dashboard/src/aliexpress/notices.rs`), like the other platform notices. An owner
connecting the account again (`AliexpressAuthorized`) starts anew.

How long AliExpress renews an access is the app's own setting on its console, not
the dashboard's: an app in *Test* status gets an access token of a day and a refresh
token of two, counted from the moment the account said yes, and a renewal does not
push that second date on. Two days after connecting, nothing renews the access any
more, and it lapses with its last token (what #789 saw on production, every two
days). Only the app leaving *Test* lengthens it. So the company's page shows until
when the access is renewed (*Renewable until*), warns once that moment is within a
day, and the owners are mailed ahead, once per such date: the renewal sweep owes the
notice (`aliexpress_accounts_ending`, `owe_lapse_ahead`: a `LapseNotice` owed
`ahead`), and the same subscription mails it. An access whose renewals do push the
date on never comes within a day of it, and nobody is told anything.

AliExpress may answer a renewal with an access that lapses when the old one did (the
same lifetime, counted from the same second). That renews nothing: the company gets
the new tokens once, the log says so, and AliExpress is asked again once the claim
is ten minutes old, with the refresh token it gave last, as after a refusal.

Each imported product, and each order placed on AliExpress, belongs to one of the
nodes up, by a hash of its stream's id over the nodes heard from in the last 30
seconds, so one node sweeps it and one node answers a request for it, and the app's
quota is spent once. A request (a cart add, a push) is answered
among the nodes that see it: those serving its work group or, for one written without a
work group, the nodes without one and those that say `server.also_works_for_ungrouped`
(what a deployment given work groups later sets on a node, so the links and orders
from before are still read), each counted once the work groups it serves came in with
its gossip. A node that stops is left out once it has been silent that long:
what it held and had not read yet is shared out to the others, and the sweep finds it
still due. Two nodes that disagree for a moment read one twice or leave it for later,
neither of which harms it.

*Sync now*, on the AliExpress page or on the product page, reads the product on the
node serving the page, in the member's name, and waits up to ten seconds so the page
can say what the read found. Past that, the page says the read is on its way, and it
carries on. A read does four things:

- each variant's stock becomes what AliExpress has;
- with a rule (the product's own, else the shop's), each price follows the cost. The
  combinations a read reprices are written in one event (`VariantsRepriced`), not one
  each: a product's stream holds 65,535 changes, and one of a hundred combinations whose
  supplier moved a quarter of its prices daily would otherwise fill it in seven years.
  The product page says how many it holds (*Changes*);
- the product's delivery time becomes the days the service an order would ship with
  takes to the shop's country (`min_delivery_days` and `max_delivery_days` of
  `aliexpress.ds.freight.query`, the call that already prices the delivery, so it
  costs nothing more). AliExpress's days always win: the product page shows them
  without a form. No days given clears the product's, and the shop's default (the
  Shipping page) stands in. A shopper in a country the shop reads apart is shown the
  days the supplier's read for that country found (below, and
  [markets](markets.md#delivery-time-to-a-country)); every other shopper sees these;
- an item AliExpress no longer sells gets stock 0 everywhere and is taken off sale.
  It stays a draft until the merchant publishes it again.

A combination AliExpress dropped goes to 0. A read that fails is shown on the link;
the product keeps what it had. Unlinking stops the reads and leaves the product as it
is.

### A country priced from its own cost

A country is read apart when the shop prices it apart (a market) or said
what a sale there costs (see
[markets](markets.md#what-a-sale-costs-and-leaves-in-a-country-970)). After
the sweep read a linked product, it reads it again for each such country
but the one the shop buys for (`Aliexpress::read_countries`): the item,
then its delivery there, two calls, each pair waited for in the products'
lane. An item just imported is read the same way, after its import and
away from the imports behind it. A member's own read does the same
without waiting. Each read keeps what the supplier asks for the product delivered
there (its costs in that country, which its margins there and the orders
delivered there are read with) and the days the delivery takes; a country
AliExpress does not deliver the item to has both forgotten, and so has
every country once the link ends or the country is no longer read apart
(see [markets](markets.md#what-a-sale-costs-and-leaves-in-a-country-970)). In a market
that starts from the supplier's cost, instead of the shop's price (see
[markets](markets.md#from-the-suppliers-cost)), the read also prices the
product there. Reads before a payment and a cart's read no country: they
go by what is kept. A shop with a thousand linked products and two such
countries spends four thousand more calls each time the sweep goes round.

### The day's calls

`[aliexpress] calls_per_day` (12,000 by default) is what the app may spend in a day,
over every shop and node. **Read the app's quota in the open platform's console and
set it from that**, with a margin: the default is only the ceiling the dropshipping
API was known for (500 calls an hour), and the sweeps starve under it as soon as a
few hundred orders a day are placed through the app. Each node holds its part (the
day's calls over the nodes up), and spends it evenly over the day: at 12,000 alone,
one call every 7.2 seconds, never a burst. A node that idled keeps a minute of calls
at most.

Every call this node makes counts: a read for a sale, a member or a cart, an import,
an order placed, a push read, a renewal. Those never wait, since a sale cannot. The
sweeps spend what they leave, so a busy day reads fewer of the other products, not
more calls in all. A burst of sales costs the sweeps at most a day's calls. The
budget is per node, each counting its own calls, so it holds as long as the nodes
are about as busy.

What is left is split into four lanes, each a part of the day's calls, so that one of
them wanting more than its part waits at its own floor while the others go on at
theirs. A season's parcels never take the products' calls, nor the products the open
orders', nor a member's searches any of them:

| Lane | Part | What it reads |
|---|---|---|
| Products | 50 % | the imported products, for their price and stock, one call each (two when the cost moved), then two more for each country the shop reads apart |
| Orders | 10 % | the open orders on AliExpress that no push came for in `order_read_every_secs`, one call per AliExpress order |
| Parcels | 30 % | where the parcels of the orders shipped are, one call per AliExpress order, two when it has news and the shopper does not read English |
| Search | 10 % | what members and their agents look for (*Finding products*): a page of results, the delivery of a result, one call each |

The first three are sweeps, each waiting for its lane. The searches' lane is spent by
members as they ask and never waits: empty, a search is refused with the time to come
back. It keeps an hour of its calls rather than a minute (fifty at 12,000 a day), as a
person searches in bursts, and starts full.

What sales and members spend otherwise comes out of every lane by its part. A lane goes
through what is due a batch at a time (five minutes of its calls, 100 rows at most),
and sleeps a minute when nothing is. The renewals of the companies' access run on the
hourly timer (`sync_check_secs`), and the records a node could not write and the
stalled forwards on another of the same period, so a slow AliExpress answering
renewals holds neither up; the orders placed again on their own (below) are looked for
every minute. None of them waits for a lane.

The products lane spends its calls by priority:

1. What shoppers wanted in the last 30 days: put in a cart, or bought.
2. What is on sale.
3. The rest: drafts, and what was taken off sale.

Within each of those the shops take turns, each its oldest first, so one huge catalogue
cannot starve the others; the orders and parcels lanes give the shops turns the same
way. When the budget does not cover a period, the last rank waits: a draft may be
stale when a merchant publishes it, and the read at payment protects the sale.
Pressing *Sync now* brings it up to date.

What a quota buys, with three nodes and the shops together placing a thousand orders
a day (the calls that never wait come to about 11,000 a day then: four per order
placed, one per push, two per payment):

| `calls_per_day` | Products read a day | Each of 100,000 products read every | Parcels followed |
|---|---|---|---|
| 12,000 | ~600 | ~170 days | a few hundred a day: most wait |
| 50,000 | ~23,000 | ~4 days | ~12,000 calls a day: about what a thousand shipments a day need |
| 250,000 | ~140,000 | daily (`sync_every_secs`) | all, as often as `parcel_read_every_secs` says |

`calls_per_day = 0` leaves only what sales and members ask for.

### What a read writes

A product read often must not grow its stream with every read, so a read writes to
the item's stream (`Synced`, `SyncFailed`) only when it has something to say: a cost,
a combination or whether AliExpress sells it changed, a failure for a new reason, or a
problem that is over. A read a member asked for always records how it went, since they
wait for it. Otherwise only this node notes the time (`aliexpress_read_times`:
`synced_at` for a read that worked, `tried_at` for any read made), which other nodes
learn from the next record. The item's state is snapshotted on each node, so loading
it reads the last snapshot and the events after it, not the whole stream.

What AliExpress has left goes to the variant's stock in the catalog and nowhere else:
it moves with every sale, and the stock streams are made for that. It is counted as is
while it is few, and as 20 once it is more (`PLENTY`, #472): shoppers are told how many
are left under six, and a checkout may want every one left, but a well-stocked item's
sales elsewhere would otherwise write its stock at every read, replicated to every
storefront, for nothing a shopper sees. A checkout takes at most 20 of a combination.

### Before a payment

A shopper must not be charged at a cost the shop's price no longer covers, and goods
must not be sold after AliExpress ran out. So when a shopper asks to pay, the payments
subscription first reads every imported product in the cart, at once, and only then
prices it. The checks that were already there do the refusing:

- The rule moved the price, so the total is not the one the shopper saw:
  `price_changed`. The checkout shows the new total, and the second request finds the
  product read a moment ago.
- AliExpress ran out: `out_of_stock`, before any payment is opened, so no refund is
  owed later (`PaymentReturned` remains for a hold that lapsed during the payment).
- AliExpress stopped selling it: the product is off sale.

A product read in the last minute (`[aliexpress] read_fresh_secs`) is not read again,
so a popular product costs one call a minute per node however many shoppers pay.

AliExpress unreadable does not stop a sale. A failed read logs and the payment goes by
the last read: an unknown price is not a price that moved. Payments of every shop are
answered one at a time, so the wait is short (three seconds), and when AliExpress does
not answer in that time, payments on that node go by the last reads for a minute
without asking. The reads already under way finish on their own, and the next payment
finds them done.

A product priced by hand has no rule to move its price: the read updates its stock and
its cost, and a cost that rises above the price still sells. That is the merchant's
choice.

Each node answers a request to pay, so on a cluster each reads the cart unless its
last read is under a minute old.

### When a shopper adds to a cart

When a shopper puts an imported product in a cart, the node it belongs to reads it,
unless the product was tried in the last hour. The read lands well before the pay
click, so what the checkout shows is usually already what AliExpress asks and the read
before the payment finds nothing to refuse. The hour spares the app's calls: a product
selling around the clock costs one read an hour, and the payment reads it anyway.

### New combinations

A read also notes the priced combinations AliExpress sells that the product does not
(`CombinationsFound`, written with the read's `Synced`). The product page lists them
under *New on AliExpress*, and the AliExpress page counts them. Nothing changes in the
catalog until the merchant acts:

- *Add as variant* (or *Add all*) adds the values its options lack, its picture, a
  price by the rule (the cost without one) and AliExpress's stock, then records the
  link (`CombinationsAdded`). The next reads keep it in step like the others. If an
  add is not recorded, for example because a read came in between, adding the
  combination again links the variant it already made.
- *Ignore* stops offering it (`CombinationIgnored`); *Offer again* undoes that.
- A combination that does not fit is listed with the reason. That is one that varies
  by an option the product lacks, or one of a product that does not vary. The catalog
  takes no new option once variants exist, so the merchant imports the item again.
- A combination taking another value of a hidden option is listed the same way: it would
  not be on sale. Showing the option again makes it fit.

## Orders

An order whose items were imported from AliExpress can be bought there for the
shopper: its AliExpress items go into one `aliexpress.ds.order.create` call, shipped
to the order's address. AliExpress answers with one order per seller. The shopper's
money is only held on their card until then: once AliExpress took the order, the
money is taken and the invoice issued (for the whole order, its own goods too in a
mixed one). The order page has an *AliExpress* card that shows where this stands.
Two settings on the AliExpress page (`AliexpressForwardingSet`) decide how it works:

- **Place paid orders on AliExpress automatically.** Without it, the merchant presses
  *Place on AliExpress* on the order page.
- **Ask AliExpress to pay them** (`try_to_pay`). AliExpress charges the account's saved
  payment method. Without it, or when AliExpress could not charge it, the merchant
  pays in AliExpress.

What is bought:

- Each order line is the combination its variant (or the product that does not vary)
  was linked to. Lines of one combination are merged.
- A line of the shop's own, or a variant added by hand, stays with the merchant, and
  the card says so.
- How AliExpress orders the combination (`sku_attr`) is read again from the product
  when the order is placed, and so is its stock.
- Each item ships with **a delivery AliExpress runs itself** (a Cainiao service):
  free before paid, tracked first, the cheapest paid one otherwise. Without one, the
  cheapest **tracked service of the seller's**, as an item in a local warehouse often
  has only that (`SELLER_SHIPPING_DE`). When nothing offered can be followed, nothing
  is placed and the card says what was offered.
- The address goes as given, with the phone split into its calling code and national
  number: the shopper's, or the shop's phone from the AliExpress page when they gave
  none. AliExpress also wants a `province`, from its own list where the country has one: a
  French address names the postal code's department (`Rhone`, `Paris`…), and Belgium,
  Spain, Canada and Italy work the same way. Other countries with a list send its `Other`,
  and those without one send the city. A French overseas department goes as the
  country AliExpress lists it under (`MQ`, `GP`, `GF`, `RE`, `YT`), for the delivery
  as well. The town then finds AliExpress's city, and the province where the postal
  code named none, in the country's list; a town the list files under a city stays in
  the address's second line. [aliexpress-provinces.md](aliexpress-provinces.md) has
  every country.

Before anything is bought, Stripe is asked whether it holds the payment the order
names, opened for this shop's cart: an order written into the shop's store by other
means than the checkout is refused with *it was not placed
through the shop's checkout*, a hold that went back meanwhile is refused too, and
Stripe not answering fails the forward to try again.

A failure is shown on the card with *Place again*. One before AliExpress was asked to
place the order, when nothing can have been bought (AliExpress not answering a product
or delivery read, Stripe not answering, the store failing), is placed again on its own
(`Failed { retry }`, #470): the sweep of the node it belongs to asks for it again 15
minutes after the first failure, then one, three, six and twelve hours after the
following ones, about a day in all, and the card says so. An outage of AliExpress or
Stripe then asks no merchant to place each order again by hand. Past the fifth try, and
for any refusal (an item no longer sold, no phone, a lapsing hold), the merchant
decides; their *Place again* starts the tries over. An attempt that may have bought the
order is never tried again on its own (below).

`[aliexpress] orders_per_hour` (0, off, by default) paces each company's buyer account,
over every shop it sells for: an order its account may not place yet stays asked for,
untouched, and the sweep places it when its turn comes, one at most every hour /
`orders_per_hour`, and no more than that many in an hour. AliExpress publishes no limit,
but one buyer account placing many retail orders an hour to many addresses, from nodes
racing each other, is the pattern a marketplace's risk control flags, and a flagged
account can no longer place orders at all. The pace goes by what the node's read model
knows the account was asked to place (`Asking` carries the company), so two nodes
placing at the same moment may each let one through: a pace, not a lock. The sweep
also places an order asked for that no node took on within a minute, up to a day after
it was asked for. One node takes each order on
(`Started`, like an import), and right before asking AliExpress writes `Asking` on the
forward at the version it took it on at: an attempt overtaken in between (asked for
again, given up as stalled) asks nothing. What AliExpress took is recorded at once,
tried again for a few seconds while the store refuses writes; past that it is kept on
the node that placed it (`aliexpress_unrecorded`, one row per placement, in the
read-model database, which a copy from a peer leaves alone) and recorded by that node's
sweep once the store takes writes again, however long that is. The stall sweep may give
up a forward whose node is only slow (it does not know which node asks); what that node
records later still places it. An attempt whose orders land on a forward an
overlapping attempt placed meanwhile records them beside it (`AlsoPlaced`), and the
card asks the merchant to cancel them on AliExpress. If AliExpress did not answer, or a
node stopped, the order may be on AliExpress anyway: a forward taken on and not heard
of for half an hour fails saying so (the sweep of the node it belongs to), and the card
offers *Place again* for a forward taken on that long. It is then never placed again on
its own: the merchant checks the account's orders on AliExpress first.

Right before AliExpress is asked, the forwarder writes `Order::SupplierOrderStarted` on
the shop's order, at the version it read, on every try. A cancellation (the shopper's,
the merchant's) landing first refuses it, so nothing is bought for a cancelled order;
one landing after finds it, and then knows AliExpress may have the order: the shopper
can no longer cancel, and the merchant ticks that they cancel it on AliExpress too
(there is no API to). A sure refusal (`SupplierOrderRefused`) lets the shopper cancel
again; an attempt that may have placed the order (`SupplierOrderUncertain`) does not,
and keeps the fence whatever a later attempt is told, until the merchant, having looked
on AliExpress, presses *Not on AliExpress* on the card (`SupplierOrderRuledOut`). An
attempt begun while the one before never said how it went counts that one uncertain
too. The card offers *Not on AliExpress* only once the forward failed, and half an hour
after the order became uncertain, as AliExpress's list of orders may take that long to
show one it took. The order is told how an attempt went before the forward is, tried
again while the store refuses; an attempt the order never hears of leaves the forward
taken on, for the stall sweep. An order whose card hold lapses within twelve hours is
not placed: the merchant takes the payment first. A hold that lapses anyway while
AliExpress may have the order cancels nothing: the order records the hold gone and
stays open, for the merchant to settle with the shopper and cancel. Nothing is held, so
that cancellation asks Stripe nothing, and it settles even when the shop took its
Stripe keys away. Once every parcel of such an order is known, its forward closes and
is no longer read, so a later change on AliExpress (the delivery, a refund to the
account) does not show on its card.

### Goods AliExpress no longer has

When an order cannot be placed because AliExpress stopped selling one of its items,
has not enough of it left, or offers no delivery of it to the order's country that
can be followed, the forward fails as before and the order is told which of its goods
are missing (`Order::LineUnfilled`, with the reason the card shows). Nothing was
bought. The order page then has a *Replacements* card (#973). What follows is the
usual case, a payment that is only held. An order whose money was taken already (a
method that takes it at checkout, as iDEAL or Bancontact, `docs/payments.md`; or a
member who took it by hand) is replaced as a paid order is, which
*An order AliExpress closes after taking it* tells: the shop's days to answer, a
refund in place of a smaller amount taken, and a credit note.

- **What it proposes.** Up to three other products of the shop for each of the
  missing goods: on sale, priced in the order's currency, among the other
  combinations of the missing product (another colour, another size) and what the
  categories it is filed under hold, the nearest in price first, with enough in
  stock as the last read counted it. One product is proposed once; a combination that
  reads as the one that went (the same size and colour) comes before another of the
  same price. The merchant changes any of the three among the twelve nearest, or
  leaves a place empty. A product sold as one thing and filed in no category has
  nothing proposed.
- **What is checked before it is offered.** Each pick again, where it is sold (the
  product's own stream: published, that combination on sale, enough left) and
  where it is bought: a pick imported from AliExpress is read there as an order is
  before it is placed (still sold, enough of it, a delivery to the order's country
  that can be followed). A pick that fails is named, and nothing is offered.
- **As the order's country buys.** Where the shop prices the order's country apart
  ([markets](markets.md)), in the currency the order was paid in, what is
  proposed and offered costs the shopper what it costs in that country, and what has
  no price there is neither proposed nor offered. An order paid before the country
  was priced apart in another currency is replaced at the shop's own prices. The
  cost kept for the order's profit is what the supplier asks for the product
  delivered to that country, where a read said, turned into the order's currency at
  the day's reference rate when the shop's costs are in another (without a rate the
  replacement carries no cost). Its delivery time is the one to that country: the
  product's there, before its own, before the shop's for that country, before its
  usual one.
- **The offer** (`Order::ReplacementOffered`). The shopper is mailed, in the
  language they ordered in, the products offered, what each costs them, and the day
  they answer before (the *Replacement offered* mail, `docs/mail.md`): a day before
  the hold on their card lapses, so that what they choose can still be bought and
  the money taken. They answer on their order's page in the shop
  (`POST /store/orders/{order_id}/replacement`). While they choose, the order is
  not placed on AliExpress (*Place again* fails saying so) and its payment is not
  taken. The merchant may take the offer back (`ReplacementWithdrawn`), and
  offering again replaces what stood and mails again.
- **No answer.** Past that day the payments sweep cancels the order, as an order
  nobody could fill is cancelled today: the hold is given back, nothing charged,
  and the shopper gets the cancellation mail.
- **The answer.** One of the products (`ReplacementAccepted`): every line of the
  missing goods becomes a line of it, as many, at its price and never more than the
  line cost. Or the money back (`ReplacementDeclined`): the lines leave the order;
  when they were all it held, the order is cancelled and its hold given back, as
  any cancellation. A member records the answer from the card when the shopper
  gave it to them.
- **The money.** A replacement is a change to the order, not another order: the
  payment is the one the card already holds, and it is taken once, for what the
  order is then worth. A cheaper product, or goods that left, leave the difference
  on the shopper's card (Stripe takes the new total and drops the rest of the
  hold); a dearer product is sent at the price paid, the difference being the
  shop's. A discount code keeps its share of the goods. The invoice, issued when
  the money is taken, names what is sent, and the cost kept for the order's profit
  is the cost of what is sent. The product taken leaves the shop's shelf, as many
  as it replaces, when it is chosen, and comes back if the order is cancelled; what
  it replaces stays counted as the supplier's reads have it. An offer holds
  nothing on the shelf (three choices would be held for as long as the answer
  may take): what the shop counts of a choice is looked at when the offer is made
  and again when it is taken (`replacements::take`). With too few left by then,
  the choice is refused as a cart's line is (`out_of_stock`) and the offer
  stands: another choice, or the money back.
- **Nothing offered.** A member may also offer nothing (*Take out of the order* on
  the card, under the choices, or alone when the shop has nothing to send in their
  place): the goods leave the order as if the shopper had taken their money back for
  them (`ReplacementDeclined`, `refund_missing`). An offer standing is answered or
  taken back first. The shopper is mailed which goods left and what goes back for
  them (the *Goods taken out* mail, [mail.md](mail.md)); the card says where that
  mail stands beside the answer.
- **After the answer.** A shop that places its orders as they come has the order
  placed again, as it now stands; otherwise the merchant presses *Place on
  AliExpress*. An order that holds nothing bought on AliExpress any more has its
  payment taken at once.

An agent may prepare the offer in a member's place ([the MCP server](mcp.md)):
`list_unfilled_orders` names the orders with goods missing and nothing offered for
them yet (the read model keeps how many in `orders_orders.replacements_wanted`), with
the same candidates the card proposes, and `propose_order_replacement` prepares one to
three of them as a [proposal](proposals.md#replacements-for-an-orders-goods). A member
who holds `orders:manage` approves it; the offer is then checked and made as the card
makes it, under that member's name. Nothing is sent to the shopper before the
approval. The tool says the day each of a paid order's goods is refunded on its own when
nothing is offered (`refund_after`), and names the paid orders nobody placed or that
AliExpress refused (`not_placed`), each with the day it is cancelled and refunded
(#1157): the deadlines of *An order AliExpress closes after taking it* below, which an agent would otherwise
learn from a proposal that can no longer be made.

The sales report (`/t/{slug}/sales`, *Totals*) counts, for the orders placed over
its period, the products a supplier could not fill (a product and variant of an
order count once, however many units, and whether or not the order was cancelled
since), those replacements were offered for, and how the shoppers answered: taken, or
refunded. The line shows once a period has any.

While the payment is only held, goods are replaced as above as long as AliExpress
surely has no order: once it took one (or may have) with the money still held, the
order goes on as before. The merchant can also say that goods are missing when the
forwarder could not tell which (AliExpress refusing the whole order): *The supplier
no longer has another of these goods* on the card.

### An order AliExpress closes after taking it

The frequent case: a seller takes the order, the shop takes the shopper's money and
issues the invoice, and days later the seller says the model is gone and AliExpress
closes its order. The shop's order is then not cancelled (#993). The goods the closed
order held (*Orders*, below: `Forward::Dropped`) are told to the order
(`Order::LineUnfilled`), and its *Replacements* card works as above, with what a paid
order changes:

- **The time to answer** is not a card's hold any more: the shopper has the days the
  shop sets on the AliExpress page (*Days to answer an offer of replacements on a paid
  order*, `AliexpressReplacementDaysSet`, 7 unless set, 30 at most), counted from the
  offer.
- **The order stays worth what was charged**, and its invoice stands. A replacement
  is sent at the price paid for what it replaces: its line says so.
- **A cheaper product refunds the difference.** The refund is asked for in the write
  that records the answer (`RefundRequested` beside `ReplacementAccepted`), made with
  Stripe at once by `timada-dashboard/order-payments` (the payments sweep otherwise),
  and gets the credit note every refund gets. A discount code keeps its share: of
  5.00 less at full price on an order paid 10 % off, 4.50 goes back. A dearer
  product moves no money.
- **The money back for the goods** (`ReplacementDeclined`) takes them out of the
  order and refunds what they were charged, the same way; when they were all it
  held, the order is cancelled and refunded whole.
- **No answer.** Past the day, the payments sweep settles the offer as if the
  shopper had taken their money back (`expire_replacement`): those goods are
  refunded and the rest of the order goes on. Only an order they were all of is
  cancelled. An order settles one refund at a time, so an answer that asks for one
  while another is on its way is refused for that moment (`refund_pending`).
- **No offer.** The shop has the same days to offer something, counted from the
  moment the goods were told missing (or the offer made for them taken back). Past
  them (counted from the payment for goods found missing while the money was only
  held) the sweep settles the goods as it does an offer nobody answered
  (`expire_missing`): refunded, and the order cancelled when they were all it held
  (#1096). Until then the order's page says the day at its top, the list of orders
  marks it *Goods missing* and counts it above its rows (*Goods nobody sends* keeps
  those alone), and the members who may manage the orders are mailed once, when the
  goods are found missing, with the goods and the day (`Order::UnsentGoodsTold`,
  written before the mail goes out). The shopper is told nothing while the shop
  decides; once the goods are settled without them, by the sweep or by a member,
  they are mailed which goods left and what is refunded (the *Goods taken out*
  mail, #1154), unless the order is cancelled whole, which its own mail tells.
  The list, the mail and the sweep find such an order through columns of its row
  (`unsent`, `unsent_since`, `unsent_notice_at`), written at its next event: on a
  store that held paid orders before them, run `timada-dashboard rebuild orders`
  (server stopped, one node at a time) once the release is taken, or an order
  already waiting is neither listed, mailed about nor refunded past its days
  (#1156). Its own page reads the order's stream and is right either way.
- **The documents.** A replacement taken gets a credit note that names what did not
  go and an invoice for what was sent, at the price paid
  ([invoicing.md](invoicing.md#goods-sent-in-place-of-others)), issued by
  `timada-dashboard/invoicing` from the answer; the shopper finds them on their
  order's page with the others, each said for what it is, and is mailed once both
  are issued (the *New documents* mail, [mail.md](mail.md)). Goods refunded get the
  refund's credit note alone.
- **What is bought.** Only the replacement: a forward of its own, one per answer,
  asked for when the shop places its orders as they come and otherwise by *Place
  the replacements on AliExpress* on the card, which lists what each came to:
  placed and still to pay in AliExpress, as the order's own card says, bought once
  AliExpress has its money, or why it was not placed. One whose attempt bought
  nothing is placed again on its own as an order's is (the sweep asks for that
  forward, #1124); one AliExpress refused, or may have taken, waits for the
  merchant's button, and a later answer on the order does not ask for it again. What
  the order's other AliExpress orders ship is not bought again, and the order is
  fulfilled once every parcel is known, the replacement's with the others. A
  replacement that AliExpress closes in turn is told missing like the first.
- **Not fulfilled meanwhile.** *Mark as fulfilled* is refused while the shopper is
  choosing (`replacement_pending`) and while goods are told missing with nothing
  settled for them (`goods_missing`), and the order's page says which in place of
  the form: an order that left is one whose goods are no longer replaced, so the
  choice would be gone and the refund promised past the day never made (#1081). The
  merchant who shipped the shop's own goods of a mixed order waits for the answer,
  or settles the missing goods (an offer answered, taken back, or the goods taken
  out of the order), then marks it. AliExpress's parcels fulfil nothing meanwhile
  either.
- **The mail and the shop's page** word it for a paid order (`paid` in the
  *Replacement offered* template): the payment was taken, what is owed back is
  refunded, and without an answer the goods are refunded and the rest goes on. A
  template a shop rewrote keeps its own wording.

An order whose money was taken while AliExpress has no order for it waits the same
way (#1096): paid with a method that takes the money at checkout and not placed yet,
or refused by AliExpress; or a card's money taken by hand before the order was
placed. A card's hold would have lapsed within the week and cancelled the order;
here the shop's days stand in for it, counted from the money being taken, AliExpress
last refusing the order, or the shopper's last answer to an offer, whichever came
last. Past them the order is cancelled and refunded whole (`expire_unordered`). Its
page says the day, the list marks it *Not placed*, and the members who manage the
orders are mailed at once when AliExpress refused it, after a day when nobody placed
it. Placing it ends the wait. An order of which AliExpress buys nothing any more
(its AliExpress goods were taken out, or its products unlinked) is the shop's to send,
and left alone: its page and the mail say so, with no day.

**Goods bought on AliExpress by hand** (#1249). A member who bought an order's goods
on AliExpress themselves, on its own site (the shop was not connected that day, the
forward was refused for a reason they worked around, or they chose to), says so on the
order's AliExpress card: *Bought on AliExpress by hand*, with the AliExpress order
number and a note, both optional. It asks `aliexpress:manage`. The order then has its
supplier's order as one placed from here has (`Order::SupplierOrderBoughtByHand`,
`OrderState::bought_by_hand`): it waits for nothing, is neither told as *Not placed*
nor mailed about, the sweep does not cancel and refund it, the shopper no longer
cancels it, and `list_unfilled_orders` no longer names it. Goods AliExpress had told
missing are no longer missing: the member bought the order as it stands. It is refused
while an offer of replacements waits for the shopper, and for an order placed from
here, or being so.

Nothing places from here an order bought by hand, which would buy it twice
(`OrderError::BoughtByHand`): the card offers no *Place on AliExpress*, the shop that
places its orders as they come leaves it alone, and a forward asked for before fails
with the reason. Said by mistake, it is taken back (*Not bought by hand after all*,
`Order::SupplierOrderByHandTakenBack`): the order stands as before, the shop's days
counted again from then, and may be placed from here. Nothing follows at AliExpress
an order bought by hand, even with its number: no status, no parcel, no bill is read,
and the member marks the shop's order as fulfilled once it left. What a shopper takes
in place of goods of such an order is the member's to buy too.

An order whose money the merchant collected outside timada has nothing to refund
through Stripe: its goods are not replaced here. One whose every AliExpress order
closed with none of it told from the order's lines is still cancelled and refunded
whole, as before; a closed order nobody could tell the goods of is the merchant's to
settle with *The supplier no longer has another of these goods*.

AliExpress pushes each status change of an order to `/aliexpress/webhook` (message type
53, the body signed with the app's key and secret in `Authorization`). The push is
recorded in the platform's stream of that AliExpress order (`timada-aliexpress/AeOrder`)
and answered, within the half second AliExpress allows; one the store did not take is
answered with an error, and AliExpress sends it again. The subscription
`timada-dashboard/aliexpress-pushes` then reads the order again
(`aliexpress.trade.ds.order.get`) on the node the order belongs to. A push may come
twice: the read records against the version it started from, so a second one changes
nothing. Each forward records its AliExpress orders in those streams as AliExpress
answers (`Claimed`), so a push finds its shop without a read model; one that came first
(AliExpress pushing as it answers) waits there, and is read once the record lands. The
reads run beside the subscription, a few at a time, so a burst of pushes while
AliExpress is slow holds none of them up. A number already recorded for another
forward is refused and logged as an error.

### Trying the pushes from a development machine

AliExpress cannot reach a laptop, so `make aliexpress.tunnel` opens an ngrok tunnel
to the dev server (`make dev`, port 3000), as `make stripe.listen` does for Stripe.
The dev shell has ngrok; `ngrok config add-authtoken <token>` once, with the token of
a free ngrok account. Claim the account's free static domain in ngrok's dashboard and
put it in `config/ngrok.local.env` as `NGROK_URL=https://<that domain>` (git ignores
the file; `NGROK_URL` in the environment wins over it), so the address outlives a
restart; then register `https://<that domain>/aliexpress/webhook` as the app's
message push callback in the App Console, with `DROPSHIPPER_ORDER_STATUS_UPDATE`
ticked. ngrok's inspector at http://127.0.0.1:4040 shows every push with its answer
and replays one. A push answered 401 was signed with another key or secret than
`[aliexpress]` in `config/dev.local.toml` holds: the pushes come from the app whose
callback it is. AliExpress documents an OV or EV certificate for the callback, and
ngrok's domains carry a DV one; whether AliExpress holds to that is to be seen.

To connect a buyer account through the same tunnel (AliExpress sends the owner back
to `server.url`), start the dev server with `TIMADA__SERVER__URL=https://<that domain>`
and register `/aliexpress/callback` under it as the app's callback.

To check the route with no AliExpress at all, sign a push by hand with the app's key
and secret (HMAC-SHA256 over the key followed by the body, keyed by the secret) and
post it:

```sh
BODY='{"data":{"orderId":1105933950463697,"orderStatus":"OrderShipped"},"message_type":53}'
SIGNATURE=$(printf '%s%s' "$APP_KEY" "$BODY" \
  | openssl dgst -sha256 -mac HMAC -macopt key:"$APP_SECRET" | sed 's/^.* //')
curl -i -X POST https://<that domain>/aliexpress/webhook \
  -H "content-type: application/json" -H "authorization: $SIGNATURE" -d "$BODY"
```

It answers 200 and the push waits in the order's stream (`timada-aliexpress/AeOrder`)
until a forward records that order; the dashboard logs it as *the status of an order
no forward recorded yet*.

A push can still be lost, past its twelve retries half an hour apart, and a node
catching up leaves the reads of pushes older than ten minutes. So the node an order
belongs to also reads it once it has gone unread for
`[aliexpress] order_read_every_secs` (a day), the shops taking
turns, oldest read first. Without the callback registered, tracking arrives that late:
lower the setting.

Once each order has its parcel number, every line of the shop's order was bought
there and its money was taken, the order is fulfilled with those numbers as its
tracking. No carrier page goes with them: Cainiao's would tell the shopper where the
goods come from.

The parcels are then followed for the shopper's order page: the node whose share the
forward is asks AliExpress where the parcels of each of its orders are
(`aliexpress.ds.order.tracking.get`, one call per AliExpress order, from the parcels
lane of the day's calls) and records each parcel's journey on the order's shipment
(`timada-orders/Shipment`, one stream per order) when it changed: its steps, each with
its time, who carries it and when it should arrive. AliExpress is asked in English,
and an order with news a second time in the language its page is read in, when
AliExpress has a site in it (`fr_FR` for `fr`): a step is kept in both wordings. That
language is the one the shopper ordered in when the shop is read in it, else the
shop's main one; in a shop that never said what it is read in, the shopper's own. A
journey AliExpress will not say in that language stays in English.

How far a parcel is (announced, on its way, out for delivery, waiting at a pick-up
point, delivered, delivery attempted, in trouble) is read from the English wording
of its last step each time it is shown (`timada_orders::ParcelStatus`), never
recorded: AliExpress gives no status beside the words, and a wording first met on a
real parcel is taught to the code without touching what was recorded. One it does
not know reads as on its way. The storefront shows the status and the day the parcel
should arrive, then the steps, latest first, each in the carrier's words when it has
them in the visitor's language and as its status otherwise; it never shows the
carrier's name, which can tell where the goods come from. The merchant's order page
shows the English wording and the carrier. A bar shows how many of the journey's four
legs are behind the parcel (announced, on its way, out for delivery, delivered): as
far as its furthest step says, so a parcel in trouble still shows where it had come
to. The same cards make the page the shipping and parcel mails link to, which opens
without signing in (see `docs/mail.md`). The dashboard answers the storefront over
`GET /store/orders/{order_id}/parcels`. The merchant's orders page counts the
parcels to look at and lists them (`?parcels=watch`, from `orders_parcels`): those not
delivered that are in trouble (a failed delivery, a return, held or lost), past the
last day their order was promised for, or without news for a week
(`STUCK_AFTER_DAYS`), the longest silent first; one silent for ninety days leaves the
list. A row keeps the status read when its parcel last had news, so a wording taught
to the code later shows on the rows written from then on, and on all once the read
models are rebuilt. Once every parcel the shipment knows is delivered, the automations
listening to `order.delivered` start, once per order (see `docs/automations.md`). A parcel that moves is asked about again
`[aliexpress] parcel_read_every_secs` (six hours) after the last time; one that stays
still waits as long as it has been still, up to eight periods (two days): a parcel at
customs for a week costs a call every two days, not four a day. The following ends
when every parcel is at the door (its status is *delivered*; the wordings await the
real-app test, #253), when a push says
the buyer confirmed receiving the goods (`OrderConfirmed`: the push reads the last
steps once more, then no more), or 60 days after the forward closed, as long as an
order is read. The node keeps which forwards it followed to the door
(`aliexpress_read_times.delivered`, its own table), so a node taking a forward over
asks once and finds the same; the hourly sweep forgets those rows once their order's
60 days are over, or they would pile up for good (#472). An order AliExpress will not
tell of is logged and the others still followed; one it has no news of yet
(`TRACKING DATA NOT FOUND`) is only asked about again.

AliExpress may close an order without shipping it: its push says `OrderClosed`, which
stands even when the order cannot be read, and a read showing `FINISH` with no parcel
ever known says the same (that read-side rule awaits the real-app test, #253). Once
every AliExpress order of a shop's order AliExpress alone was to fill is closed, the
shop's order is cancelled when its money is only held: its hold is given back by
the dashboard's payments (`timada-dashboard/order-payments`). Once the money is
taken, the goods it held are told missing instead and the shopper is offered
replacements (*An order AliExpress closes after taking it*), whatever else the order
holds: the shop's own goods beside them, or other AliExpress orders still open.
While the money is only held, a mixed order, or one only partly closed, is shown on
the card for the merchant to settle.

What a closed order held is recorded on the forward (`Forward::Dropped`, written with
the read that tells it), so the goods that are no longer to come are told from those
that are: the items AliExpress lists in the order (`child_order_list`: `product_id`,
`sku_id`), or, when it lists none, all that is still to come once no other order of
the forward could hold any of it (it was the only one, or the others are closed and
theirs is known). Once every order is closed, whatever was left is lost with them. A
closed order nobody can tell the goods of stays so, and the order is then never
fulfilled from here: the merchant settles it.

What a shopper takes in place of goods AliExpress closed its order for is bought by
a forward of its own (`replacement_forward_id`, one per answer), which goes through
the same steps as the order's and buys that replacement alone, so what was bought
and shipped is not bought twice. It writes no fence on the order, which already knows
AliExpress may hold goods of it; the order is read once more right before AliExpress
is asked, and a cancelled one is bought nothing. A paid order is fulfilled from
AliExpress once, over every forward of it, each order has a parcel number or was
closed, and what is still to come covers every line of the order as it now stands
(no goods missing or waiting for the shopper's answer), with every parcel number
together. The read model lists those forwards beside the order's
(`replacement_forwards_of_order`). An order fulfilled by hand,
cancelled, or placed more than 60 days ago is no longer read. The request and
response shapes follow ae_sdk, like the rest: the real-app smoke test (#253) covers
these calls too.

The order and the forward are two streams, so this is three writes: what was read, the
order's `Fulfilled`, then the forward's `Done`. A node that stops in between loses
nothing. Only that leaves an order open with every parcel known, so such an order is
due again a sweep period later (`sync_check_secs`) rather than a day. The next read
fulfils it from the reads recorded, or closes the forward with the tracking the order
was fulfilled with, whether AliExpress answers or not.

## Where things live

- **Platform store (`timada-tenancy`).** On the company, the sealed tokens of its
  buyer account: `Company::AliexpressAuthorized`, `Company::AliexpressDisconnected`.
  On the tenant, the market, the shop's rule and how orders go:
  `AliexpressConfigured`, `AliexpressPricingSet`, `AliexpressRemoved`,
  `AliexpressForwardingSet`. The tokens
  are sealed under `secrets.key` with the purpose `aliexpress`; the app's key and
  secret are host configuration.
- **Tenant store (`timada-aliexpress/Product`).** One stream per item: the import's
  steps (a try put off among them), the catalog product, each sku's variant and cost, the reads asked for, those
  that found something, and the product's own rule. The `aliexpress_products` read
  model lists them.
- **Tenant store (`timada-aliexpress/Forward`).** One stream per order placed on
  AliExpress: the request, the claim, what was bought and the AliExpress orders, each
  read that changed something, and the end. The `aliexpress_forwards` read model
  lists the ones the sweep still reads, and those left being placed.
- **Tenant store (`timada-orders/Shipment`).** One stream per order fulfilled from
  AliExpress, written by the sweep: each parcel's journey as AliExpress last told it
  (`ParcelFollowed`; `ParcelTracked` before the steps had a time and a second
  wording, read as one), for the shopper's order page.
- **Platform store (`timada-aliexpress/AeOrder`).** One stream per order AliExpress
  holds for a company's account, by its AliExpress number: the forward that placed it
  (`Claimed`, with its tenant) and every push for it (`Pushed`). A push names nothing
  else, so this is where it finds its shop.
- **This node's own tables.** Beside the read models, what no peer holds and a copy
  of the store leaves alone: `aliexpress_read_times` (when this node last read each
  item and open order, when it last asked where each shipped order's parcels were,
  and whether they are at the door), `aliexpress_deliveries` (what delivering each
  item last cost and took, which routine reads reuse) and `aliexpress_unrecorded`
  (what AliExpress took and the store would not record yet). A node that loses them
  reads each once more, which is all the harm a lost row does.
- **Calls.** These are signed like moh3a/ae_sdk: HMAC-SHA256 over the API path (for
  path calls), then every parameter sorted by name as `name` + `value`, in upper-case
  hex. Dotted methods go to `/sync` and path methods to `/rest<path>`. The response
  field names follow ae_sdk's types, and every field is read leniently.

Pictures are fetched without following redirects, and only from public hosts unless
`mail.allow_private_hosts` is set.
