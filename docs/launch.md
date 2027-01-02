# Launch: the path, the target and the checkpoints

A new shop loses money for weeks by design. Without a target fixed
beforehand and dates to read the numbers at, "is this working" is answered
by mood, and a niche that should be dropped is kept.

`/t/{slug}/checkpoints` (Sales, for `orders:read`) holds both. The domain
is `crates/launch` (`timada-launch`): one stream a shop, in the shop's own
tenant. What reads the numbers and mails the owners is
`dashboard/src/checkpoints.rs`.

## The launch path (#696)

Between "a shop with a name" and "a shop that is advertised" there are some
twenty things to get right, in an order, spread over a dozen pages.
`/t/{slug}/launch` (Sales, for `orders:read`) lists them, each done, to do
or not checked, with a link to where it is put right. The code is
`dashboard/src/launch_path.rs`.

A step reads what timada already holds; nothing is fetched from outside to
draw the page. Where timada cannot know, the step takes a member's word
(`tenant:manage`), kept with who gave it (`Launch::StepConfirmed`, taken
back with `StepUnconfirmed`). A word does not make up for what timada can
tell is missing: with no page published, the legal pages cannot be said to
hold.

| Part | Step | How it is known | Before ads |
|---|---|---|---|
| Niche | A niche study says go | the study linked to the shop (#682) and its verdict | |
| Categories | The shop has its categories | a category shown to shoppers | |
| | Every category at the bottom of the tree holds products | each holds 10 or more (a setting) | |
| | No two categories hold the same products | the categories' product sets | |
| Catalog | The catalog is as large as planned | published products against 200 (a setting) | |
| | No product has the address of a category | product slugs against category slugs | yes |
| | Every product leaves something, and its break-even is known | the margin of every thing on sale, from its cost | yes |
| | No product is left with its supplier's text | a member's word | |
| Shop | The company's details are filled | the shop's company has its legal identity | yes |
| | The legal pages are written for this company | a page is published, and a member's word | yes |
| | The storefront asks before it measures | a member's word | yes |
| | Shoppers have a way to reach the shop that answers | a member's word | |
| | Delivery and returns are stated | a shipping method and the return terms | yes |
| Found | The sitemap and the robots file answer | the shop's address is set, and a member's word | |
| | Search Console is connected and has the sitemap | the site is chosen, and a member's word | |
| Measured | The Google tag is set and counts the sales | its Google Ads id and purchase label | yes |
| | A real test order went through, its purchase counted | a member's word | yes |
| Speed | The home, a category and a product pass Core Web Vitals on a phone | a member's word, with a link to PageSpeed Insights | |
| Feed | Merchant Center accepts every product | the last read of Merchant Center, in the shop's home country when it delivers there (#1017) | yes |
| Ads | The first campaign is prepared | a proposal waits, or the campaign exists | |
| | The first campaign runs | its live date | |

The steps marked "before ads" must hold before the first campaign is
prepared: the campaigns page lists the ones that do not among what the
campaign waits for, and its form does not show until they hold. The
campaign of another country waits for them as well, but for the feed step,
which reads the home country: that country's own path has a feed step of
its own, and a refusal at home does not hold it back.

Delivery and returns are "the same as in the structured data" by
construction: the storefront writes both its pages and what it tells search
engines from the shop's shipping methods and return terms (#606).

Why some steps are a member's word:

- **Supplier's text.** An imported product keeps no copy of the text it
  came with, so timada cannot tell an edited text from the supplier's.
- **Consent banner and contact.** They are the storefront's, which is the
  merchant's own application; timada holds no setting for them.
- **Sitemap and robots, and the sitemap in Search Console.** Reading them
  means fetching the storefront or asking Search Console's sitemaps list,
  which nothing does yet.
- **Core Web Vitals.** A new shop has no field data, and a lab run from
  the dashboard would need Google's PageSpeed service, its key and its
  limits. The step links to PageSpeed Insights for the shop's address.

## The path for opening a country (#966)

A shop that sells well at home earns more by opening the next country than
by starting a new niche. That country has a path of its own, on the same
page (`/t/{slug}/launch?country=DE`), in the same style: read from what the
shop holds, with a few steps a member confirms. The code is
`dashboard/src/launch_path/country.rs`.

The countries listed are the ones the shop's shipping methods name and the
ones it has a study for, less its home country (the company's, France for
a shop that has not said), whose path is the shop's own. A country can be
named by hand in the address before anything names it: the path then says
where to start.

| Part | Step | How it is known | Before ads |
|---|---|---|---|
| Niche | A niche study of the country says go | the study linked to the shop for that country (#961) and its verdict | |
| Name | The shop's name and its address read well there | [what ties them to another country or language](#the-name-and-the-address-abroad-1062); a member's word that they stay as they are | |
| Language | The storefront speaks the country's language | one of the languages the country reads is among the shop's (#554) | yes |
| | Every product is translated | each published product has a translation in that language | yes |
| | Every category is translated | each category shoppers see has one | yes |
| | Every page is written in the language | no published page is missing there, or still a placeholder (#991) | |
| | The shop mails its shoppers in the language | the mails follow the storefront's languages, so it is done, until the shop saves a list of its own on the Mail page (#1108): from then on the language has to be one of that list, otherwise a shopper there is mailed in the default language | |
| Delivery | A shipping method names the country | a method lists it (one that ships everywhere names none: a feed gives a price a country) | yes |
| | Prices and delivery are in the country's currency | the currency of those methods and of the published products | |
| | Every product leaves something when it is sold there | the margin of every thing on sale in the country: at the price it pays (its market's, when priced apart), with the VAT of a sale there, what a sale there costs and what the supplier asks for it delivered there (#1114) | yes |
| Payments | Shoppers there are offered the payment methods they expect | the shop takes payments, and the methods the country expects are turned on in its Stripe account, as last read from Stripe within thirty days (#1113): the step then holds by itself. One turned off is named, and the step waits for a member's word that the country is worth advertising in without it, as it does for a method the checkout cannot offer, for a country nothing is known of, and while the account was not read | yes |
| VAT | The VAT of a sale there is settled | the company is registered with the One-Stop Shop (the step says what an Import One-Stop Shop number covers beside it), or, for the United Kingdom, for its VAT; a member's word otherwise | yes |
| Legal | The legal pages and the return terms read in the language | a page is published, the return terms are set, no page is left to write, and a member's word | yes |
| Feed | Merchant Center holds the country's feed and accepts it | the last read of Merchant Center, in that country: every product the country's feed lists is accepted for Shopping ads there (#1017); one with no price there is left out of that feed and is not waited for | yes |
| Market | The market answers as a shopper there finds it | the last [market check](#the-market-check-966) passed, or a member passed over what it found | yes |
| Ads | The country's campaign is prepared | a proposal waits, or the country's own campaign exists (#964) | |
| | The country's campaign runs | its live date | |

### The name and the address abroad (#1062)

A name and a domain are chosen once, for the first country. The step reads
both as a shopper in the country does, from fixed lists (no outside call,
the same answer each time; `dashboard/src/naming.rs`):

- words of a language the country does not read: the small words a name
  is built with (« des », « chez », « und », « het ») and a few words for
  a shop (« maison », « haus », « tienda »). A word of several languages
  (« de », « la ») is held against the name only where none of them is
  read, and is called by the shop's main language;
- a country or a city named in it (« France », « Paris », « Swiss »),
  everywhere but in that country;
- letters the country's languages do not write (« î » in Germany, « ß »
  in France);
- the same in the words of the storefront's domain, and its ending when it
  is another country's (`.fr` in Germany). An ending that is no country's
  (`.com`, `.shop`) or that anyone uses (`.co`, `.io`, `.me`) passes;
  `.eu` is told outside the European Union.

It is a list of words, not a dictionary: an ordinary noun passes, and
nothing is said of what a name means elsewhere. English words are not held
against a name.

The step is advice. It never holds a campaign back. When something is
found it is « To do », and a member who may manage the shop says « They
stay as they are »: the step is then done for that country, with who said
so. The word is shown only while something is found.

Where the name is chosen (the shop's creation, its settings) and where the
storefront's address is given, a line says what ties it to one language or
country, whatever country reads it. Nothing is refused.

An agent reads the step with `launch_path`, and tries a name or a domain
against countries with `check_shop_name` before it proposes one
(`propose_shop_name`, whose answer carries what the check found for the
countries the shop has a path for).

The language a country is shown in is the first of its own languages the
shop has (Belgium: Dutch, then French, then German). A country that reads
the shop's main language has nothing to translate. A country timada knows
no language of is shown the main one.

The steps marked "before ads" must hold before that country's Shopping
campaign is prepared: the campaigns page lists the ones that do not
(`country_path`, beside the shop's own `launch`), and the form does not
show until they hold. A campaign on the shop's name waits for neither.

A member's word is kept on the country's own stream
(`timada_launch::country_launch_id`, the same `StepConfirmed` and
`StepUnconfirmed` as the shop's): what holds in Germany says nothing of the
Netherlands.

Why some steps are a member's word:

- **Payments.** What a shopper is offered is decided by the shop's Stripe
  account and the shopper's address, which timada does not read. The step
  says what the country expects (iDEAL in the Netherlands, Bancontact in
  Belgium, Klarna and PayPal in Germany…), which of those take the money
  when the shopper pays because they cannot hold it (#971), and which the
  checkout cannot offer at all (cash on delivery): the member says whether
  the country is worth advertising in without.
- **VAT.** Registered with the One-Stop Shop, a sale to another EU country
  carries that country's VAT from the first one: the step holds by itself.
  Otherwise the company's own VAT applies under 10,000 € a year of sales
  to other EU countries, which the member watches. Outside the EU VAT area
  (Switzerland, the United States) timada charges no VAT, and what the
  country asks of a seller from abroad is the member's to settle. The
  United Kingdom is the exception (#969): once the company's page holds
  its United Kingdom VAT number, a parcel to Great Britain worth 135 £ or
  less carries that VAT and the step holds by itself; without the number
  it is the member's to settle like the others. A company with an Import
  One-Stop Shop number has the goods it sends into the EU from outside it
  taxed apart (#1063): the step of a country in the EU says so first (that
  country's VAT in a parcel of them worth 150 € or less, none above, taxed
  at import), then what the other goods follow. With the One-Stop Shop too
  it holds by itself; without it the member still answers for the
  threshold, or says the shop sends nothing from inside the EU.
- **Legal pages.** timada can tell that a page is written in the language,
  not that it says what is true of a sale there.

The margin step reads the country alone (`margins::on_sale_in`, the rule
the country's feed grades its labels with): a product that earns at home
and loses money once the country's delivery, its border or its fee is paid
holds the country's ads back, where the shop's own path, which reads its
usual sale, passes. A country paid in another currency is read at the
day's reference rate; while none can be read the step says so and waits:
nothing tells what a sale there leaves. A product with no price in a country priced apart is not on
sale there.

The currency step does not hold a campaign back: a shop that sells in
euros to the United Kingdom is told, and decides. Neither does the market
check for that reason (#1098): it holds a feed in two currencies back, not
one in another currency than the country pays in.

## The target

Before the first campaign the merchant sets a monthly profit after ads, in
a currency, and a day to reach it by (`tenant:manage`). Each
`Launch::TargetSet` carries who set it; the time is the event's. A change
is another event: the page shows the target that stands and, under it, the
ones before.

Progress is the last thirty days' profit once Google Ads is paid, over the
target. It is known only when every sale of those days says what it left
(#546) and the shop has a Google Ads account chosen; a month in the red
reads as 0 %.

## The checkpoints

Four, counted in days from the moment the first campaign went live
(`Campaign::WentLive`, see [the first campaign](google.md#the-first-campaign-691)).

| Day | Reads | Go on | Fix | Stop or change niche |
|---|---|---|---|---|
| 21 | The first campaign's return on ad spend, as Google Ads counts it, over its first 21 days | 0.70 or more | 0.40 to 0.70, or under 0.40 on 1,000 clicks or fewer | under 0.40 with over 1,000 clicks |
| 45 | What the orders that came from a Google ad sold for 1 spent, over the 21 days before, against what those sales must bring to break even | at or above break-even | within 30 % of it; or lower with no tuning round made yet; or break-even not known | under half of it, after a tuning round |
| 90 | Search Console, over the four weeks before and the four before those | two categories in positions 1 to 20 | fewer, impressions rising; or Search Console not read | fewer, impressions not rising |
| 120 to 180 | What is left of the revenue once goods, costs and Google Ads are paid, every channel, over the thirty days before and the thirty before those | 15 % or more | 5 to 15 %; or under 5 % and improving; or not known | under 5 % and not improving |

The rules are pure code (`timada_launch::judge`). Every number in the
table is a shop setting with that default (`Launch::ThresholdsSet`); they
come from one case study and are expected to be tuned. A threshold changed
later does not rewrite a checkpoint read before.

### When a checkpoint is read

Nothing in the event store fires on a date. A checkpoint is read when the
daily read of Google Ads ends for the shop (`AdsChecked`) and its day has
come: one checkpoint a pass, the earliest owed first, so a node that was
away catches up over a few passes. Two nodes that read the same checkpoint
record it once (`Launch::CheckpointReached`, keyed by the checkpoint and
the campaign's start). A shop whose Google connection lapsed is not read
until it connects again.

The event keeps the numbers as they were that day, what they say and why.
A campaign started again in another Google Ads account has its checkpoints
read again, in place of the old readings.

### The notice

`CheckpointReached` owes the shop's owners a mail: the checkpoint, what its
numbers say, the numbers, and a link to the page. It goes through the
mailroom (`Kind::CheckpointNotice`) like the other platform notices: once a
checkpoint, retried for a week when the mail server fails.

### The decision

At each checkpoint read, a member with `tenant:manage` records what they
decided (go on, fix, stop) and why (`Launch::DecisionRecorded`). Said
again, the last word stands and both stay in the stream.

A "stop" is advice. Nothing is paused, unpublished or switched off by
timada because of a checkpoint or a decision.

## The market check (#966)

A shop can read as ready on every page of the back office and still be
broken where it is sold: a feed that answers and lists nothing, a feed in
two currencies, twenty-eight pages of twenty-nine that answer 404 once the
storefront speaks Italian. The market check looks at a country as a
shopper there finds it. It is run before ads start there, and again each
time a new storefront is deployed ([below](#when-a-new-storefront-is-deployed-1222)):
the button is on the country's path, and an agent has `check_market`. The
code is `dashboard/src/market_check.rs`.

| Looked at | Holds when |
|---|---|
| `feed` | the country's feed, in the language the country is shown in, lists a product |
| `currency` | every price and every delivery price of that feed is in one currency. Another than the one the country pays in is told (with whether the shop can price the country in it on the Markets page, or timada cannot price in it: CZK, HUF, RON, NZD, JPY) and holds (#1098) |
| `delivery` | the feed gives a delivery price for the country (without one, nothing reads as delivered there) |
| `payments` | the shop takes payments |
| `addresses` | every product and every category the feed names answers 200 at its address in the country's language |
| `prices` | no product page says its price in another currency than the feed's (read from what the page tells search engines, `priceCurrency`; a storefront that says none passes) |
| `stock` | every product page offers what the feed says is in stock, and none offers what it says is sold out (#1222). Read from the page's `availability` (`https://schema.org/InStock`, `OutOfStock`): a product is offered when one of its offers is, as the feed lists it in stock when one of its combinations is left. A storefront that says none, or only words schema.org does not have, passes |
| `language` | every product page is worded in the language the feed is (#1222): the language of its `<html lang>` against the feed's, whatever the case or the country beside it (`en-GB` is the feed's English: `/en-gb` is the United Kingdom's wording of it). A storefront that says none passes |

The last three read the first megabyte of each product page that answered.
The stock is read twice, a moment apart: the feed's from the shop's rows,
the page's from the storefront's copy, which trails them by a second or
so. A product sold out between the two reads as a difference; the next
check puts it right. The language is what the page declares: a page that
says `de` and shows a French text where nothing was translated is not
caught here: the path's steps on the catalog's texts count what says
nothing in the language.

A check recorded before a line existed does not have it: the page shows
the lines it was made with.

Asking is an event on the country's stream (`Launch::MarketCheckRequested`);
a saga (`timada-dashboard/market-checks`) reads, and records what it found
(`Launch::MarketChecked`), each line with a sentence. A check asked for is
not asked again for ten minutes, unless it was answered.

Every node of the work group hears the asking. One of them checks: the one
that writes the claim on the country's check first
(`MarketChecking::CheckClaimed`, a stream of its own), so the storefront is
read once and not once a node. The others wait for its answer. The claim
lapses after the same ten minutes with nothing recorded (a node that died
while it read): the next node that looks takes the check over.

The addresses are fetched from the merchant's storefront, eight at a time,
each waited on fifteen seconds, five thousand at most, for one minute in
all (#1098): past it the check says how many it did not read, and judges
the ones it read. A storefront that hangs does not hold the checks of the
other shops longer than that, nor a node that stops. When none answered in
that minute the line does not hold. Each is asked for
as a browser going to the page asks (`Sec-Fetch-Mode: navigate`, an
`Accept` that names a page), since a storefront only sends a visitor
elsewhere, not a script. A redirect is not followed: an address that moved
does not answer 200, which is what the feed promises. The storefront has to be on the internet
(`mail.allow_private_hosts` lifts that for development and tests, as for
the other hosts a merchant names).

A member with `tenant:manage` may pass over a check that failed (« Go on
as it is », on the country's path): a host that answers timada's requests
with 403 or 429 where it answers a shopper, which the line says, or a page
left out on purpose. The step then holds, says what was found and who
passed over it, and the campaign is no longer held back. Their word is on
that check: it is taken only of a check that failed, and the next check
drops it (`timada_launch::STEP_COUNTRY_MARKET`).

The country the shop started in has no market check: its path is the
shop's own, which has no such step. Asked for it, the page and
`check_market` refuse.

### When a new storefront is deployed (#1222)

A shop rebuilt from a later release, or with other pages of its own, may
answer other addresses, other currencies, other texts. timada does not
deploy a merchant's storefront and is told nothing when one is, so the
storefront says which build it is: in a header of every call it makes to
the dashboard (`x-storefront-build`), and in a call of its own when it
starts and every few minutes after (`POST /store/build`), for a shop
nobody visits. The build is the library's version and the first bytes of
the SHA-256 of the program that runs (`0.3.2+3fa9c1d2e07b`), unless the
shop names its builds itself (`docs/storefront.md`, *Which build a shop
runs*).

The dashboard keeps the build that stands on a stream of the shop's own
(`timada-launch/Storefront`): `BuildStated` when another is stated, with
the one it takes the place of, then `BuildSettled` when it is still stated
ten minutes later (`BUILD_ROLL_SECS`). Only then does the saga of the
market checks ask for the check of each country again, under the name
`storefront-release` (`request_release_check`), and the country's path
says « Checked on …, after a new storefront was deployed ».

- **Why ten minutes.** The first instance of a new build says so as it
  starts, before it answers anybody, while the instances it takes the
  place of still answer every shopper: read at that moment, the market
  would be read on the old pages, and the new ones never. With a single
  instance nobody answers at all for a while. Ten minutes is the time a
  deployment has to roll; one slower than that may still have a few of its
  addresses answered by the build before.
- **Which countries.** The ones whose market was checked at least once.
  A country the path has not brought to its check yet has nothing to
  check again.
- **The first build a shop states** is no deployment: the dashboard only
  learns which one runs. Nothing is checked.
- **While a deployment rolls**, the instances of the builds it takes the
  place of call beside the new ones, and are not taken for a deployment
  back: the build before, and the ones before that when a fix followed
  within the ten minutes. Past that, a build gone back to is a deployment
  of its own, which settles ten minutes later and is checked.
- **Twelve builds a day at most** are kept (`MAX_BUILDS_A_DAY`), each
  with its checks and its mails; one more waits for the day to pass, and
  the node that heard it logs a warning. Two replicas that each state a
  build of their own, for good, are a mistake in the shop's setting: the
  bound keeps it from filling the shop's streams and its members'
  mailboxes.
- **Once a deployment.** Every node hears the build settle; a check asked
  for since (by another node, or by a member) is not asked for again. A
  check being made at that moment is left to finish, and none is added: it
  reads the new storefront already.
- **No shopper waits on it.** A node remembers what the shop's stream
  answered about a build and until when that holds, ten minutes at most,
  so a call that states the same again costs a look in memory. Past that
  the node asks again, off the call, in its own copy first
  (`dashboard/src/storefront_build.rs`).
- **A storefront that states no build** is left as it was: one built on a
  library up to v0.3.2, a shop of one's own that calls with another
  client, or one run from a debug build, which is a developer's machine
  whatever key it holds. One that says it is run at another address than
  the shop's own (`x-storefront-address`, the library's `public_url`) is
  left out too: an image tried on a staging host with the live shop's key
  is no deployment of it. The dashboard logs a warning when it leaves one
  out: a live shop whose `public_url` is not the address the shop gives its
  shoppers would otherwise have its deployments go unheard. Nothing is run, nothing fails. Its check is a
  member's click.

Only the countries a shipping method names are checked again: one the shop
has a study for and does not deliver to would fail on every line. These
checks are made by a saga of their own
(`timada-dashboard/market-release-checks`), so a shop with twenty countries
does not keep a member of another waiting on *Check the market*.

A check made this way is read by nobody, so when it finds something the
check before did not say, the members who may answer it are mailed
(`tenant:manage`, the ones who can pass over a check or ask for another,
and `orders:read`, which the path asks): what does not hold since, then
what did not hold before either, and a link to the country's path. One mail a country and a check, from the platform's own sender
(`dashboard/src/market_check/notices.rs`, saga
`timada-dashboard/market-check-notices`): the node that writes
`Launch::MarketFailureTold` on the country's stream first is the one that
mails. A check that passes, or finds the same as the one before, is told to
nobody, and so is one a member asked for. Nothing is paused or switched off by a check that fails.

As any other check, this one drops the word of a member who passed over
the check before it: a host that turns timada's requests away (403, 429)
is passed over again after each deployment.

What it does not do: place an order, or read which payment methods Stripe
offers a shopper of the country (the path's payments step asks a member).

## The checkpoints of a country (#966)

A country opened beside the first has checkpoints of its own, on the same
page (`/t/{slug}/checkpoints?country=DE`): three, counted in days from the
moment that country's own Shopping campaign went live (#964), and judged on
the country's thresholds: its own where it said one, the shop's otherwise
(below).

| Day | Reads |
|---|---|
| 21 | The country's campaign's return on ad spend, as Google Ads counts it, over its first 21 days |
| 45 | What the orders delivered in the country that came from a Google ad sold for 1 its campaigns cost, over the 21 days before, against what the sales there must bring to break even (#965) |
| 90 | Search Console over the country's own pages: the categories in the first positions, and the impressions of those pages over the four weeks before and the four before those |

Day 120, the margin of every channel together, stays the shop's alone, as
do the target and the thresholds of day 120.

### A country's own thresholds (#1219)

A country opened with a smaller budget reaches fewer clicks in three weeks,
and one whose costs are higher needs more of a sale: held to the home
country's numbers, it would be told to stop, or to go on, on a verdict
that is not its own. So each country may say its own thresholds, on its
checkpoints page (`tenant:manage`), as it says its own costs (#970): the
six of days 21, 45 and 90, each field left empty following the shop's,
which the field shows. They are kept on the country's stream
(`Launch::ThresholdsSet` there holds what the country said, whole; an
empty list gives it back to the shop's), and
`Command::country_thresholds` reads the two together
(`Thresholds::in_country`).

A country's bar to stop is never above its bar to go on, counting the
shop's for the one it left empty: saying such a pair is refused. Should the
shop move its own later and leave one of its bars on the wrong side of
what a country said, the bar the country said stands and the other follows
it, so no return reads as both. The days themselves (21, 45, 90) are the
same in every country. A threshold changed later does not rewrite a
checkpoint read before.

The `checkpoints` tool says what each checkpoint is judged on
(`thresholds`), and for a country which ones are its own (`own`).

Day 45's break-even is known once every order delivered there over the
period says what it left. Its tuning round is the country's own (#964).

Search Console's pages, as timada reads them, do not say where they were
searched from: day 90 tells a country by the addresses its feed and its ads
lead to (`checkpoints::pages_of`, #1099). A country worded apart (#968) is
read at its own, `/en-gb/…` for the United Kingdom, whether or not the shop
also has `/en/…`; another country at the addresses of the language it is
shown in. A country that reads the shop's main language (Belgium for a
French shop) is read over the main language's pages, which it shares with
the home country, unless it is worded apart (`/fr-be/…`). The addresses are
told apart as the Search Console page tells them; the shop's own day 90
reads every page, each category by what its pages did together wherever
they are.

They are read on the same pass as the shop's (`read_due_abroad`), one a
country a pass, and recorded on the country's stream
(`Launch::CountryCheckpointReached`, which names the country). The owners
are mailed as for the shop's (« Day 21 in Germany »), once a checkpoint and
a country (`Notice::OwedIn`), and a member records the decision on the
country's page. The campaign a shop was given before each country had its
own is the shop's first, wherever it shows: it has no country checkpoints.

**The shop's first campaign** is what the shop's own checkpoints count
from, what the last two steps of its path wait for, and what a tuning
proposal that names no country is about:

1. the campaign made before each country had its own, wherever it shows (a
   French company whose one campaign shows in Germany alone, a Belgian
   company that delivers to France only);
2. for a shop that has none of those, its home country's;
3. for a shop that delivers nowhere at home, the first campaign it
   created, in whichever country. That country then has no checkpoints of
   its own: the shop's read its campaign.

## On the shop's home

Once the first campaign runs, a tile shows the next checkpoint and its
date, the last one's result, and how far the last thirty days are toward
the target.
