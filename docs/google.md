# Google

A shop reads three things from Google: where it ranks (Search Console), what its ads
cost (Google Ads) and whether its products are accepted (Merchant Center). Each needs
the consent of the Google account that owns them. A shop keeps **one connection** for
all three (#686): one place to say yes, one grant kept sealed, one "connect again".

A shop turns on the kinds of access it wants read: Search Console, Google Ads,
Merchant Center.

## Setting it up (operator, once)

1. In a Google Cloud project of the platform's, enable the **Google Search Console
   API** and the **Google Ads API**. The project's access level at Google Ads sets how
   many questions a day it may ask (see "Google Ads" below): put it in
   `google.ads_calls_a_day`.
2. Under *APIs & Services › OAuth consent screen* (Google Auth Platform), set the
   application's name, support address, home page and privacy policy, choose
   **External** users, and add the scope
   `https://www.googleapis.com/auth/webmasters.readonly` under *Data Access*, and
   `https://www.googleapis.com/auth/adwords` for Google Ads. That page is where Google
   says whether it counts a scope as sensitive.
3. Under *Credentials*, create an OAuth client of type **Web application** with one
   authorized redirect URI: `<server.url>/google/callback`.
4. Put its id and secret in `[google]`, next to `[secrets] key`, which seals what the
   accounts grant:

   ```toml
   [google]
   client_id = "….apps.googleusercontent.com"
   client_secret = "…"   # TIMADA__GOOGLE__CLIENT_SECRET in production
   ```

Without the id and the secret, or without `secrets.key`, the server says so when it
starts and no shop connects a Google account.

## What Google asks of the application

Read on 2026-11-23 in Google's documentation; check again before opening it to
merchants.

- **Publishing status.** While the consent screen is in *Testing*, only the test users
  listed on it (100 at most) can say yes, and **a grant lapses seven days after
  consent**: every shop would show "connect again" each week. Publish the application
  (*In production*) before any merchant connects.
- **Verification.** An application that asks for a *sensitive* or *restricted* scope
  and is not verified shows Google's "unverified app" warning before the consent
  screen, and is limited to **100 new users over the whole life of the project**: the
  count is never reset. Verification of a sensitive scope asks for a home page and a
  privacy policy on a domain verified in Search Console, a justification for each
  scope and a video of the consent flow; Google gives about ten working days.
- **Which scopes.** Search Console read access (`webmasters.readonly`) is **not
  sensitive**: the Cloud console lists it under the non-sensitive scopes when it is
  added (step 2), seen on 2026-11-25. Asked for alone, it needs no verification and
  is not held to 100 users. Google Ads (`adwords`) is **restricted**: verification then also
  asks for a security assessment by an assessor Google lists, every twelve months.
  Merchant Center (`content`) has to go through verification too; the page does not
  say at which of the two levels.
- **Brand.** Without brand verification the consent screen shows the application's
  domain rather than its name and logo.

So a platform that only reads Search Console has one thing to do before merchants
connect: publish the application, so that a grant no longer lapses after seven days.
Verification comes with Google Ads or Merchant Center.

Not confirmed: how long verification takes in practice, which only an application
for Google Ads or Merchant Center will tell.

## What a shop does

`/t/{slug}/google`, for members with `pages:read`; those with `pages:manage`:

1. **Connect.** The member is sent to Google with the kinds of access the shop turns
   on, and the account's e-mail address so the page can name it. Google always asks
   (`prompt=consent`), which is what makes it hand back a grant that can be renewed,
   and keeps what the account granted before (`include_granted_scopes`): turning one
   more kind of access on later replaces the grant with a wider one. An account may
   untick boxes on Google's page: the connection covers what it granted, and nothing
   at all is refused.
2. **Choose the site.** The page lists the Search Console sites the account reads,
   without the ones it added and never proved its own, and proposes the one at the
   shop's storefront address. Connecting again with the same account keeps the site;
   another account sees other sites, so the choice is made again.
3. **Disconnect.** The grant is forgotten here. It is *not* withdrawn at Google:
   Google withdraws per account and application, not per grant, so withdrawing one
   shop's would end every other shop's connected to the same account. The page links
   to the account's own settings for that.

**When the shop is deleted** (#935, `shop_withdrawal.rs`, a saga on the tenant's
`DeletionRequested` and `Deleted`):

- as soon as the deletion is asked, the campaigns timada created in the shop's Google
  Ads account are **paused** there (`Campaign::Paused`), so no ad leads to a shop that
  is offline. Paused, not removed: an owner who takes the shop back sets them running
  again from the campaigns page. One Google Ads did not take is said on the shop's home
  while it waits (`Campaign::PauseFailed`) and tried again at the deletion;
- when the shop is deleted, the grant **is withdrawn at Google** (`POST …/revoke`,
  beside the token address; `Connection::WithdrawalRequested` then `Withdrawn`), unless
  another shop holds a grant of the same Google account (`google_grants`, then each
  one's stream): that one is forgotten and left (`WithdrawalLeft`), for the reason
  above. Not before the deletion: a shop taken back would have to connect again;
- nothing here holds the deletion. Google not answering is asked three times; what is
  left then is on the stream and, for a deleted shop, a dead letter on `/admin/cluster`.

`google_grants` is new with this: on a store that held connections before it, run
`timada-dashboard rebuild google` (server stopped, one node at a time) so the shops
connected before are in it. Until then a deleted shop's grant is withdrawn even when
such a shop shares its account, and that shop has to connect again.

## How it is kept

- The connection is an aggregate of its own, `timada-google/Connection`, whose id is
  made of the shop's (`connection_id`), in the **platform's streams**: a storefront's key reads the shop's
  streams and never sees the sealed grant.
- The grant's refresh token is sealed for the shop (`seal::google_sealer`, bound to
  the shop's id) before it is recorded. It does not lapse while it is used; Google
  drops one unused for six months.
- The access a grant renews lasts an hour and is **never recorded**: each node keeps
  the one it last got, by shop, and asks for another five minutes before it lapses
  (`Google::access`). Recording them would write every connected shop's stream
  twenty-four times a day for a value any node can ask for again.
- **Connect again.** Google refusing to renew a grant (`invalid_grant`: withdrawn by
  the account, or unused too long) is recorded on the connection as `Lapsed`, once, by
  whichever page or pass met it; an access turned down within its hour is asked for
  again first (`Google::read`). Everything that reads through the connection checks
  `ConnectionState::reads` and says "connect again" until the member does. Google not
  answering says nothing of the grant.

## Search Console (#683)

`/t/{slug}/search-console`, for members with `pages:read`: the site's clicks,
impressions, click rate and average position over the last 7, 28 or 90 days, then the
queries it showed for and the pages found, the most clicked first.

### The daily read

`dashboard/src/search_passes.rs`. Every node sweeps, every `google.search_check_secs`
(five minutes), the shops the read model says are due, each node those of its part of
the shops. The shop's own streams decide: its connection says whether Google can be
read and for which site, its watch (`timada-google/SearchWatch`) from when a pass is
due.

A pass asks Google, for web search and finished days only (`dataState: final`):

1. the site's numbers **by day** over the days it may be missing. One question, not
   grouped by query or page, which also tells which days are finished: Google answers
   with those only, two to three days behind, in Pacific time;
2. for each missing day, its most clicked **queries**, then its most clicked
   **pages**: two questions over one day each;
3. for each missing day, **which page showed for which query**: one question over
   that day, grouped by both, for 5,000 pairs of which the 1,000 most shown are kept.

That shape follows Google's limits, read on 2026-11-23:

- the counted quotas are far away: 1,200 questions a minute for a site and for an
  account, 30,000,000 a day for the application. A daily pass is four questions on a
  normal day;
- the limit that matters is the **load** quota, which Google does not put a number on:
  grouping or filtering by query or by page is costly, both at once "the most
  expensive", and a longer range costs more. So a pass asks for rows one day at a
  time, and groups by both once a day only, because nothing else tells which page
  answers which query (#684). Google lists rows by clicks, and a page on the second
  page of results has few or none: more pairs are asked for than kept, and the ones
  kept are the most shown;
- a site's totals are their own question because the rows do not add up to them: the
  queries too few people typed are withheld from the rows and counted in the totals,
  and a search that shows two pages of the site counts once for the site and once for
  each page.

A shop just connected is owed 90 days, fetched the newest first, ten a pass, with the
next pass ten minutes later while older days are left; after that, once a day.

### What is kept

- **A day** is one event on a stream of its own (`SearchDay`, id made of the shop, the
  site and the day), written once: Google does not change a finished day, and two
  nodes that both fetched it record it once. Its rows live in the event (the 500 most
  clicked queries, the 500 most clicked pages and the 1,000 most shown pairs of a
  page and a query), so a rebuilt read model and every node hold the same.
- **The read model** (`google_search_days`, `google_search_queries`,
  `google_search_pages`, `google_search_page_queries`) is keyed by shop, site and day. The site's numbers are kept
  486 days (sixteen months, as far back as Search Console goes), the queries, the
  pages and the pairs 92 days: each new day drops what is older, so nothing sweeps them. A shop that
  chooses another site keeps the earlier one's rows apart, to age out.
- A day with no search that showed the site is absent from Google's answer: it holds
  no row, and counts for nothing.

### When it fails

- **Google does not answer, or refuses**: the pass leaves `SearchCheckFailed` on the
  watch with the reason, which the page shows, and the next pass waits an hour, then
  two, up to a day. The days recorded before the failure stand.
- **The grant is no longer honoured**: recorded on the connection (`Lapsed`), not as a
  failed pass. The shop is not due again until its member connects again, and the
  page says "connect again" above what was read before.
- **The store fails**: nothing is recorded; the next sweep tries again.

### What a page is

`search_console/landing.rs` reads a page's address the way the storefront serves it:
a category at its path in the tree, a product under its category or at `/p/{slug}`,
an article at `/blog/{slug}`, one of the shop's own pages at `/{slug}`, each under
`/{language}` in a language other than the main one. It is told from what is live in
the back office now: an address that moved since, or one the storefront serves on its
own (the cart, a search), reads "Other". A page's or an article's slug in another
language is not among the back office's rows, so those are told by the main
language's.

## Categories in search (#684)

`/t/{slug}/search-console/categories`, the tab beside the overview, for members with
`pages:read`. Worked out on each visit from `google_search_page_queries`
(`search_console/ranking.rs`, pure), nothing of it is stored:

- **A category's best query** is the one its page was shown for the most over the
  last 28 days (four weeks ending on the last day held): the most shown, not the
  best placed, so a rare query at position 1 does not hide a category whose main
  query sits at 14. A category served in several languages is one category.
- **On the second page**: the categories whose best query averages a position that
  rounds to 11 to 20 (10.5 up to 20.5), with the query, its impressions and its
  position, both week by week over the last six weeks, and what the catalog says of
  the category: the products its page lists, whether it has a description, when it
  last changed. A line above the table counts the categories on the first page, the
  second, further, and not shown.
- **New shop check**: shown for 180 days from the first day Search Console holds for
  the site, due on day 90. Two answers: how many categories have their best query in
  positions 1 to 20 (two wanted), and whether the site's impressions over the last 28
  days are rising, flat or falling against the 28 before (a tenth either way). The
  first day is the first Google showed the site on, as far back as was read (90 days
  before the shop connected): Search Console's own "first indexed" date is not read.
- **Queries without a category**: what the shop showed for over the last 28 days
  through no category page, the 50 most shown, each with the page Google answered
  with the most. Candidates for a new category or for an article.

A day read before the pairs were (none on a released version) holds no pair.

The browser suite runs against a stand-in (`tests/e2e/google.ts`), which
`config/e2e.toml` points the four addresses at.

## Google Ads (#688)

`/t/{slug}/ads`, for members with `orders:read`: what the shop's Google Ads account
cost and brought over the last 7, 28 or 90 days (cost, impressions, clicks,
conversions, conversion value and return on ad spend), then the same by campaign, by
country, by kind of device, by ad group, by category, by product and by search. By
country, each country's own campaigns are added up as the `ads_report` tool adds them
(#1220): the ones created from the campaigns page, each for one country, the campaign
made before each country had its own counting whole for the country it stands for;
what the campaigns made at Google Ads itself cost is told under the table, since they
name no country. The page only
reads; what timada creates in Google Ads is [the first campaign](#the-first-campaign-691).

### The account

Once the connection covers Google Ads, `/t/{slug}/google` lists the Google Ads
accounts the grant reaches and the member chooses the shop's: the accounts the Google
account reaches by itself, and the clients of the manager accounts it reaches (then
read through the manager, named in `login-customer-id`). The choice keeps the
account's number, name, currency and time zone on the connection
(`Connection::AdsAccountChosen`). The same Google account connecting again keeps it;
another account, or a grant without Google Ads, drops it.

### What Google asks (read on 2026-11-24)

- **No developer token.** Google stopped reading the `developer-token` header on
  2026-09-09: the access level belongs to the **Cloud project** of the OAuth client.
  Nothing is sent, and there is nothing to configure but the level's limit.
- **Access levels**, in operations a day (a sliding 24 hours), on real accounts:

  | Level | A day | How it is obtained |
  |---|---|---|
  | Test | none (test accounts only) | on enabling the API |
  | Explorer | 2,880 | applied for, mostly automated |
  | Basic | 15,000 | brand verification first |
  | Standard | no limit | manual audit, about ten working days |

- **One question is one operation.** A report asked as a stream
  (`googleAds:searchStream`) counts once however many rows it carries, so every
  report is asked that way, over a range of days.
- **The API's version is in the address** (`google.ads_url`, `v26` today). Google
  retires a version about a year after it ships: moving to the next one is a change
  of that default, checked against the release notes.
- **The `adwords` scope is restricted** (see "What Google asks of the application").

Not confirmed against a real account: that `search_term_view` answers for Shopping
campaigns as it does for Search ones (Google's page says only that it leaves out
Performance Max), and that an item's id comes back in lower case (it is matched that
way whatever Google does).

### The daily read

`dashboard/src/ads_passes.rs`, shaped like the read of Search Console: every node
sweeps, every `google.ads_check_secs`, the shops the read model says are due, each
node its part; the connection and the watch (`timada-google/AdsWatch`) decide.

A pass asks **four questions**, each over the same range of days:

1. `campaign` by day and device: the totals, and the account's currency;
2. `ad_group` by day;
3. `shopping_performance_view` by day and item: the feed's products;
4. `search_term_view` by day, for the searches that brought a click.

The days are the **account's own** (its time zone), up to its yesterday. Google goes
on counting a day after it ends: a conversion is counted on the day of the click that
led to it. So every pass reads the last **14 days** again, and a day is recorded again
only when its numbers moved (`AdsDay::AdsDayFetched`, the last one standing). A shop
that just chose its account is owed **90 days**, read a month a pass, the newest
first, ten minutes apart.

**The allowance.** Each pass records how many questions it asked
(`AdsChecked.calls`), and the read model adds them up by day (UTC) for all shops and
all nodes. A sweep stops once the day's passes have used **four fifths** of
`google.ads_calls_a_day`: the shops left stay due and are read when there is room,
and the pages that list the accounts to choose from keep the rest. At "Explorer" that
is about 570 shops a day. Google's own refusal (`RESOURCE_EXHAUSTED`) is recorded
like any failure and tried again later. The tally is by calendar day where Google's
window slides, and a node counts what its read model has seen: both can let a few
questions through near the limit, which Google then refuses.

### What is kept

In the read model, keyed by shop, account and day, money in millionths of the
account's currency: the day's totals, campaigns by device and ad groups for 486 days;
products (2,000 a day at most, the ones that cost the most) and searches (1,000 a day)
for 92 days. An account changed leaves the other one's days to age out. The read
model also keeps which days of the account the passes have read so far, the oldest
and the newest (`google_ads_watch`, `timada_google::ads_days_read`): a day between
them with no number cost nothing, a day outside them was not read.

### What the page tells

The return on ad spend is **Google's**: the value of the conversions Google Ads
counted over what the clicks cost. It depends on what the Google tag reports (#537),
and is not the shop's own count of its orders: that is the sales report's (#689).

"By category" adds the products up by the categories the catalog files them under
**today**; a product in two categories counts in both. An item the catalog no longer
has reads "No longer in the catalog".

## The first campaign (#691)

A new shop's first campaign is always the same shape. timada builds it from
the shop's categories, and creates it in the shop's Google Ads account once
a member approved it. The page is `/t/{slug}/ads/campaigns`, reached from
the Google Ads page; the code is `dashboard/src/campaigns.rs`, the
aggregate `Campaign` in `crates/google`.

### A campaign a country (#964)

Each country the shop delivers to has its own campaigns, in the one Google
Ads account (its conversion history serves every country). A country has
its own cost of a click, its own conversion rate and its own costs, so it
is steered alone: its campaign has its own daily budget, its own bids and
its own pause, and a country that starts is not paid for by the others,
nor hidden behind them.

- The page shows a country at a time (`?country=DE`), the shop's home
  country first: the country of the company it sells as, France for a shop
  that has not said (`campaigns::home_country`). The countries are the ones
  the shipping methods name.
- A campaign's stream is made of the shop, the kind and the country
  (`country_campaign_id`); the countries a shop has a campaign in are
  listed on one stream of the shop (`CampaignBook`), written before the
  campaign's own, so its campaigns are found again whatever it sells in
  now (`load_campaigns`: the daily read, a deleted shop's pauses).
- A Shopping campaign shows one feed: `shoppingSetting.feedLabel` carries
  the label Merchant Center knows that country's feed under, the country's
  two letters unless the member typed another. The merchant adds each
  country's feed in Merchant Center under that label (the Shopping feed's
  page gives the addresses, one a country and a language).
- The ad of a campaign on the shop's name is written in the country's
  language, among the ones the shop's pages are read in
  (`campaigns::language_for`, `brand_texts`: English, French, German,
  Dutch, Italian, Spanish), and leads to the shop's pages in that language
  (`brand_address`, the ad of a Demand Gen campaign too): the country's own
  address when the shop has one (`/en-gb`), else the language's, naming the
  country (`/en?country=GB`) as the links of the country's feed do, so a
  country priced apart is shown its prices from the first page. The country
  the shop started in is not named. The address is the one the shop has when
  the campaign is created, and the campaign keeps it: when a country gets an
  address of its own later, the ad is [led there through a
  proposal](#where-an-ad-leads-1209).
- Google Ads knows a campaign by its name, and creating one adopts the
  campaign of that name it finds in the account (an attempt that did not get
  to record it). So each of the shop's campaigns has a name of its own: a name
  another campaign of the shop holds is refused when a campaign is prepared
  (`campaign_name_taken`), and a campaign found under the name that is
  already another country's is never adopted (`create`).
- No language is told to Google Ads. A Shopping campaign has the language
  of its feed, and Google Ads refuses a language on a Search campaign from
  January 2027 (`OPERATION_NOT_PERMITTED_FOR_CONTEXT`, read on its targeting
  page on 2026-12-24).
- A running campaign is paused from the page (`PauseRequested`, then the
  saga tells Google Ads and records `Paused`), that country's alone.

**The campaign made before each country had its own.** Until #964 a shop
had one campaign of each kind for all its countries, on one budget. Such a
campaign keeps its stream (`campaign_stream_id`), its number at Google Ads
and its history, and stands as the campaign of the shop's home country
(`CampaignState::stands_for`: the home country when it shows there, the
first country it names otherwise). It goes on showing in every country it
was made for until a country gets a campaign of its own: the approval that
creates that campaign asks the first one to stop showing there
(`LeaveRequested`), the saga takes the country out of its places at Google
Ads (`CountryLeft`), and what Google Ads did not take is said on the page,
where a member asks again (`LeaveFailed`). It never leaves its last
country.

Two campaigns are offered in each country to start with (a third, once
the Shopping campaign runs, is [the Demand Gen campaign](#a-demand-gen-campaign-a-country-1061)):

| Kind | What Google Ads gets |
|---|---|
| `shopping` | A Standard Shopping campaign with manual bids, priority 0, shown in the country alone, bound to its feed by the feed's label, one ad group a category, the same starting bid on each |
| `brand` | A Search campaign with manual bids on Google's own results, shown in the country alone, one ad group, the shop's name as phrase keywords, one responsive search ad in the country's language that leads to the shop's pages in that language |

### What it waits for

The page lists what is missing and offers no form until nothing is. Each
check reads what timada already holds; none asks Google.

| Check | Read from |
|---|---|
| A Google Ads account is chosen | the shop's connection |
| The Google tag counts the sales | the tag has a Google Ads id and the label of its purchase conversion |
| The shop delivers there | a shipping method names the country |
| Merchant Center accepts every product there (`shopping`) | the last read of Merchant Center, in the campaign's country (`merchant_standing(…, Some(country)).all_accepted_for_ads()`) |
| The feed tells campaigns each product's category (`shopping`) | the feed's label for campaigns is chosen |
| A category holds products to advertise (`shopping`) | a published category with products, not kept out of ads |
| The launch path's steps before ads hold (`shopping`) | every step of [the launch path](launch.md#the-launch-path-696) marked "before ads" |
| The country's path steps before ads hold (`shopping`, a country other than the shop's home) | every step of [the path for opening that country](launch.md#the-path-for-opening-a-country-966) marked "before ads" |
| The shop's address is known (`brand`) | where shoppers find the shop, on the API keys page |

"Counts the sales" is what timada can know. Whether Google Ads recorded a
purchase cannot be read before a first ad was clicked: Google Ads counts a
conversion only after an ad click.

### One ad group a category, through the feed's label

The feed's label for campaigns (one of `custom_label_0` to `4`, chosen on
the Shopping feed's page) says, on every product, the category it is filed
under first, as the category's id in small letters. On a product whose
main category is kept out of ads it says `no_ads` instead. It takes the
place of the merchant's own value on that label.

Each ad group shows the products whose label says its category, and
excludes every other product. So a product of a category kept out of ads,
or filed nowhere, is shown by no ad group. The id is used, not the name or
the address: renaming a category leaves its ad group showing its products.

An ad group is named after its category, with the categories above it
(`Chats > Arbres`), so no two share a name. A campaign is created with a
hundred ad groups at most.

### Settings and their defaults

| Setting | Default | Limits |
|---|---|---|
| Campaign name | `Shopping · {shop} · {country}` / `{shop} · name · {country}` | no other campaign of the account bears it |
| Daily budget | 10.00 / 2.00, in the account's currency | up to 10,000.00 |
| Starting bid | 0.30 | not above the daily budget |
| Country | the one the page is on | one, among those `geo_target_of` knows |
| Feed label (`shopping`) | the country's two letters | 1 to 20 letters, digits, hyphens or underscores |
| Language (`brand`) | the country's, among the ones the shop is read in; its main one otherwise | two letters, one the shop's pages are read in |
| Phones, tablets (`shopping`) | -55 %, -40 % | -90 to 900, or nothing |
| Starts | paused | paused or live |
| Ad groups (`shopping`) | every category worth advertising | a line each: the category's id, then the ad group's name |
| Searches, headlines, descriptions (`brand`) | the shop's name; three headlines; two descriptions, in the campaign's language | 1 to 10 searches; 3 to 15 headlines of 30 characters; 2 to 4 descriptions of 90 |

A country is told to Google Ads by its number there, which is 2,000 plus
its ISO 3166-1 number (France is 2250). Google's list of geo targets
confirms it for every country checked; its documentation does not state
the rule.

### From the form to Google Ads

1. **Prepared.** The form's values become a [proposal](proposals.md) of
   kind `ads_campaign`, whose subject is the kind of campaign and the
   country (`shopping@DE`) and whose fields are the settings. One prepared
   before #964 names no country and is about nothing any more. Nothing is sent to Google Ads. While it waits,
   the page links to it in place of the form.
2. **Approved.** A member with `proposals:approve` and `ads:manage` reads
   the whole of it, changes what they want and approves.
3. **Created.** The saga that applies proposals looks in the account for a
   campaign of the approved name. One that holds the ad groups asked for is
   this one, made by an attempt that did not get to record it, and is
   recorded. Otherwise the campaign is sent as one request, which Google
   Ads takes whole or not at all, and recorded on the shop
   (`CampaignCreated`). The nodes of a work group each hear the approval,
   within the same second, and a campaign takes longer than that to
   create: the look alone would let each of them make one. So one node
   makes it, the one that claimed the approval first
   ([proposals](proposals.md)), and the others wait for its word. Should
   a second node get here all the same (a claim that lapsed while Google
   Ads was answering), Google Ads refuses its campaign for its name
   (`DUPLICATE_CAMPAIGN_NAME`): the campaign is then looked for again and
   recorded, not told as a failure.
4. **Refused.** What Google Ads refuses (Merchant Center not linked to the
   account, a name taken by another campaign, billing) ends the proposal as
   not applied, with Google's words. Nothing was created; it is prepared
   again.

Creating a campaign costs as many operations of the platform's daily
allowance as it has parts: a dozen, plus five an ad group. It is not
counted in what the daily passes may use.

### Running, and the three weeks after

A campaign created paused is set running from the page (`LiveRequested`,
then the saga `timada-dashboard/ads-campaigns` tells Google Ads), or at
Google Ads itself: the daily read records the first day it showed an ad.
Either way `WentLive` is written once, with the moment. The
[checkpoints](launch.md) count their days from it, and the page says to leave the campaign
alone for its first 21 days.

A running campaign is paused from the page the same way
(`PauseRequested`, then `Paused`), and set running again. The daily read
asks the last fourteen days again, so the day after a pause it still tells
of days on which the campaign was shown: the days up to the pause, its own
included, say nothing of it, and it stays paused. A day after the pause on
which it showed an ad tells that it was set running again at Google Ads,
and is recorded as when.

A campaign's structure is created, never changed, from timada: its bids
are tuned by [rounds](#tuning-rounds-692), the rest by hand at Google Ads. A
shop that moves to another Google Ads account may create its campaigns
again there.

### Where an ad leads (#1209)

The ad of a campaign on the shop's name, and of a Demand Gen campaign,
leads to the address the shop had for the campaign's country the day the
campaign was created (`campaigns::address_today`): `/en?country=GB` while
the shop has no address for the United Kingdom, `/en-gb` once it has. An
ad made before keeps the first one. It still works (the country is named,
so the prices are the country's), and the storefront sends its visitors on
to `/en-gb`: led there itself, the ad spares them the detour, and Google
reads the page it advertises.

- **Kept.** The campaign's stream records the address with the campaign
  (`Campaign::AdAddressSet`, written beside `CampaignCreated`), and the
  campaigns page shows it (*Ad led to, by timada*): what timada last set, not
  what a member set at Google Ads since. A campaign made before this was
  kept holds none. One found at Google Ads under its name, and taken as this
  one, is kept with where its ad leads there.
- **Told.** When the address the shop would send the ad to today is not
  the one kept (the country got an address of its own under *Languages*,
  or lost it, or the storefront's address moved), the country's campaigns
  page says so on the campaign's card, with both addresses. A campaign
  that holds none is told the same way: nobody knows where its ad leads
  until it is read. One that shows in several countries, made before each
  had its own, is not: no one address is theirs all.
- **Changed through a proposal.** *Prepare the change* (`ads:manage`)
  prepares a proposal of the kind `ads_address` about the campaign, its
  one field the address (`dashboard/src/campaigns/address.rs`); an agent
  prepares the same with `propose_ad_address`. It is marked: changing
  where an ad leads sends it back to Google's review, and it may stop
  showing until Google has looked at it again. Approved by a member who
  holds `ads:manage`, the campaign's ads are read at Google Ads
  (`FROM ad_group_ad`, their `final_urls`), the ones that lead where the
  campaign says they do are led to the address approved (`adOperation`,
  `updateMask: final_urls`), all or none, and the stream records it. An ad
  that leads there already is left alone. So is one a member led elsewhere
  at Google Ads, to a page of a sale say: when the campaign has no other,
  the proposal fails and says where it leads. Nobody knows where the ads
  of a campaign that kept no address led: each that leads elsewhere is
  changed. An address that is not the shop's own, or a page of it, is
  refused: the proposal leads an ad to the shop, nowhere else.
- **Out of date** when the shop changed its addresses again while the
  proposal waited (`/en-gb` taken off, the storefront moved): the ad would
  be led where the shop no longer is. An address the member types while
  approving is theirs to choose (`Campaign::AdAddressChosen`, with the one it
  stands in place of): the page offers the change again only once the shop
  would send the ad elsewhere than on that day.
- Nothing is changed on its own: a country's address moving prepares
  nothing, the page and `ads_report` (`ad_would_lead_to`) say it until a
  member or an agent prepares the change.

### Not confirmed against a real account

- That an ad takes a new final URL in place: the `adOperation` update
  with the mask `final_urls` is written from Google's reference of the
  mutate operations, for a responsive search ad and for a Demand Gen
  product ad alike. Google's guide of responsive search ads says their
  `final_urls` are updated so; nothing read says it of a Demand Gen
  product ad. If Google refuses it for one of the two (an ad that
  must be made again), the proposal fails with Google's words and
  nothing is recorded: to be tried with the rest of #1137.
- That Explorer access may create campaigns: the documentation restricts
  account creation, users, planning and billing, and does not list
  campaigns.
- The shape of the listing groups when the ad group is created in the same
  request (a temporary number for both), and the "everything else" node of
  a custom label keeping its index.
- That a duplicate campaign name is refused on creation as it is on a
  rename (`DUPLICATE_CAMPAIGN_NAME`).
- That labels compare whatever their capitals: the feed and the campaign
  both write the category's id in small letters, so nothing depends on it.
- Device adjustments on a Standard Shopping campaign with manual bids, sent
  when the campaign is created.
- `shoppingSetting.feedLabel` sent beside `merchantId` on creation, and the
  characters it takes (Google's reference page for it answered 404 on
  2026-12-24).
- Taking a place out of a campaign: the question
  (`FROM campaign_criterion … type IN ('LOCATION')`) is the one Google's
  location guide gives; the `remove` operation inside `googleAds:mutate` is
  written from the guide's description, which shows no JSON.

## A Demand Gen campaign a country (#1061)

A Shopping campaign shows a product to whoever searches for it. A Demand
Gen campaign shows the same products to people who are not searching: on
YouTube, Discover and Gmail, to the ones Google takes for likely buyers.
A country whose Shopping campaign runs may have one beside it (kind
`demand`), prepared, read as a proposal, approved, set running and paused
as the others are, on the same page.

**What it needs that a Shopping campaign does not.**

| | Where the shop gives it |
|---|---|
| An ad of its own: one headline (40 characters), one description (90), the name it is signed with (25) | the campaign's form, started in the country's language (`campaigns::demand_texts`), the shop's name as the signature |
| A square logo, 128 pixels a side at least | the logo of the shop's mails (`/t/{slug}/mail`, the look). timada sets it whole on a white square and sends it as a PNG with the campaign (`campaigns::square_logo`), so a wide logo does |
| A language | the campaign's form: the people of the country who read it are shown the ad, which leads to the shop's pages in that language |
| Sales already counted | nothing to give: the country's Shopping campaign must run first |

No picture of a product and no audience is asked for. The products'
pictures come from the feed, and Google looks for the people (its
"optimized targeting"), as a campaign of this kind does when it is given no
audience.

**Bound to the country's feed**, as the Shopping campaign:
`shoppingSetting.merchantId` and `shoppingSetting.feedLabel`, the label of
the country's Shopping campaign to start with. One ad group shows every
product of that feed but the ones the feed's label for campaigns marks
`no_ads` (a listing group tree of two branches). So a product or a category
kept out of ads is kept out here too.

**What Google Ads gets** (one request, all or none):

| | |
|---|---|
| Budget | its own, a day's amount, not shared (Google Ads refuses a shared one here) |
| Campaign | `advertisingChannelType: DEMAND_GEN`, no sub type, `maximizeConversions`, the feed |
| Ad group | no type, no channel named (it shows wherever such a campaign does), no audience |
| Ad group criteria | the country, the language, then the two branches of the products |
| Asset | the logo, `IMAGE` |
| Ad | `demandGenProductAd`: headline, description, name, logo, and the shop's address in the ad's language |

**Bids are Google's.** A campaign of this kind takes no manual bid, so
the form has none, and Google is asked for the most sales the day's budget
brings. That is why the country's Shopping campaign must run first (the
check "The country's Shopping campaign runs"): Google sets these bids from
the sales the account has counted. It is also why no tuning round reads
it: there is no bid, no device adjustment and no search to change. The
three weeks a new campaign is left alone are said on its card as on the
others.

**Its cost is counted as any campaign's.** The daily read asks for every
campaign of the account, whatever its kind, so its days are kept with the
others. Its cost is in the account's totals, in the checkpoints, and in
the country's line of [the sales report](#profit-after-ads-689) and of
"since each country opened" (a campaign's country is read from its
stream). An order that came from one of its ads is a Google Ads order: the
click carries the same identifier.

| Check (`demand`) | Read from |
|---|---|
| A Google Ads account is chosen, the tag counts the sales, the shop delivers there | as the other kinds |
| The country's Shopping campaign runs | the country's `shopping` campaign has a `WentLive` |
| Merchant Center accepts every product there | as `shopping` |
| The feed tells campaigns which products are kept out of ads | the feed's label for campaigns is chosen |
| The shop's address is known | as `brand` |
| The shop has a logo to sign the ad with | the look of the shop's mails has a logo, 128 pixels at least on its longer side |
| Google Ads shows ads in the country's language | the language is one of the twelve `language_constant_of` knows |

| Setting | Default | Limits |
|---|---|---|
| Campaign name | `Demand Gen · {shop} · {country}` | no other campaign of the account bears it |
| Daily budget | 20.00 | Google Ads refuses one under its least for the currency (about 5 a day), said on the proposal |
| Feed label | the one of the country's Shopping campaign | as `shopping` |
| Language | the country's, among the ones the shop is read in | two letters, one the shop is read in and Google Ads is told by here |
| Starts | paused | paused or live |
| Headline, description, name | in the campaign's language; the shop's name | 40, 90 and 25 characters, a line each |

The logo is read where the server keeps the shops' pictures when the
approval is applied. A server that does not hold it yet fails the proposal
with that reason, and nothing is sent.

**Not confirmed against a real account** (read in Google's documentation
on 2026-12-27, v26): that `maximizeConversions` alone is taken (one page
lists it, another names "Maximize Clicks, Target CPA, Maximize Conversions,
and Target ROAS"); the limits of a product ad's texts, which the reference
does not state (40, 90 and 25 are the ones of Google Ads' own form); that
a listing group may exclude a branch in a campaign of this kind; that an
ad group given no audience runs on Google's own choice of people; the
least daily budget, which Google Ads gives by currency
(`currency_constant.demand_gen_info`) and is not asked here; the numbers of
the languages (`languageConstants/1002` for French).

## Tuning rounds (#692)

After its first three weeks a manual campaign is tuned by the same few
rules every round. `/t/{slug}/ads/tuning` (from the campaigns page) asks
for a round, says what the last one did and holds the thresholds. The rules
are pure code in `crates/google/src/tuning.rs` (`tune`); the saga, and what
applies an approved change, in `dashboard/src/tuning.rs`.

A round reads a country's Shopping campaign's last days from the read model, and what
the shop sold over the same days from its orders. It asks Google nothing: a
bid is the one timada last set. Each change it finds becomes one
[proposal](proposals.md), with the numbers it was decided on as its reason.
Nothing is sent to Google Ads until a member approves.

| What | Rule (defaults) | Proposal |
|---|---|---|
| A category's bid | With 100 clicks: one step (0.02) up when the return is at or above its target, two when half again above; one step down under half the target, two under a quarter. Barely serving (under 200 impressions): one step up. | `ads_bid` about `group:{ad group}`, field `max_cpc` |
| A draining product | 150 clicks, no conversion at Google Ads and none sold by the shop's orders | `ads_exclusion` about the product, field `ads`: `shown` to `kept out` |
| A product below break-even | It sells, under its break-even | none: flagged on the page, for its price |
| A winner | 50 clicks and a return half again above its break-even | `ads_campaign` about `winners`: a Shopping campaign of its own, priority 2, two steps above the starting bid. Proposed once; later winners are flagged |
| A search | 3 clicks, no conversion, no word in common with the ad group's category or the products it showed | `ads_negative_term` about the search, field `search`: `shown` to `excluded` |
| A device | With 100 clicks: 5 points more or less when its return is a quarter off the campaign's, 10 when half off | `ads_bid` about `device:{device}`, field `adjustment` |

The target of an ad group is its category's break-even when the shop's
sales say it (#689), and the shop's target return (3.00) otherwise. With
too few clicks nothing is proposed, and the round says so under "Left
alone". A bid or an adjustment just changed is left to show for 14 days
before another round looks at it. A subject that already has a proposal
waiting gets no second one.

### A country at a time (#964)

Each country's Shopping campaign is tuned alone: its own thresholds, its
own schedule and its own rounds, on a stream of its own
(`tuning_id_of`: the country's, or the shop's for the campaign made before
each country had its own). The page shows a country at a time
(`?country=DE`), and a round reads that country's campaign only. A shop
that saved its thresholds under v0.3.2 before it had any campaign saved
them on the shop's stream, which no campaign made since reads: they are
set again on the page (the README's *Upgrading* says so).

What a proposal is about says the country when it has to. An ad group
belongs to one campaign, so its number is enough (`group:{ad group}`). A
device and a search are a country's: `device:mobile@DE`, `chaussures@DE`;
with no country named, the home country's. A winners' campaign is
proposed for the round's country (`winners@DE`). The proposals list names
each with its country (`Phones · DE`).

**The break-even is the country's own** (#1101). A round of a country's
campaign reads what the orders delivered in that country over its days
were sold for, for 1 they left before ads (`tuning::CountryEvens`, from
`sales_by_product_in` and `sales_by_category_in`): its prices, its VAT and
its costs, whatever brought the shopper. A product is told from its first
sale there that knows what it left; a category from three units
(`CATEGORY_SALES_TO_TELL`), fewer being one product's price. What sold too
little there to tell is held to the shop's break-even, over every
country, as before. The round says which it used under "Left alone": «
3 of the break-evens are Germany's own, … the other 2 are the shop's ». The
campaign made before each country had its own names no country, and is
held to the shop's.

### A product kept out of one country's ads (#1218)

A product that costs its clicks in Germany may sell in France. So a product
is kept out of ads in two ways: in every country (`Product::AdsExcluded`,
the product's own mark), or in one country at a time
(`timada-catalog/ProductAds`, a stream a product, `ExcludedIn` /
`AllowedIn`; the read model's `catalog_country_ads`). The feeds of that
country, in each of its languages, say `no_ads` on the label for campaigns
(`FeedAds::products`, filled by `feed::in_market`); the other countries'
feeds say the product's category as before. The product's Shopping feed tab
has a tick box a country, and `propose_ads_exclusion` takes `country`: for
the countries that have feeds of their own (`feed::countries_with_feeds`)
and no other. Where the shop's one feed is every country's, no box is
offered and the tool refuses `country`, saying to leave it out (#1235).

The shop's own feed (`/feeds/{token}/google`) is for no country, but it is
the first a merchant gives Merchant Center, and nothing tells whether the
campaign at home shows it or the home country's. So it marks what the home
country keeps out as well (`feed::out_of_ads_at_home`), once that country
has a feed of its own.

A round of a country whose feeds are its own then judges a product on what
the ads sold there (`CountryEvens::sold`: the units of the orders delivered
there that came from an ad of Google Ads, whatever they were paid in; the
other orders say nothing of what the clicks are worth): one that cost
clicks there and that no ad sold there is proposed to be kept out of that
country's ads alone (`{product}@DE`), and stays in the others'. Two cases
still have one mark for every country, and count what a product sold
everywhere:

- the campaign made before each country had its own, which shows every
  feed;
- a shop that never chose its languages: it has one feed, for no country,
  so there is no feed of the country to mark.

### The target return moves in small steps

The return an ad group is held to (`target_return`) is set freely until a
round decided on it. After that it moves by 0.10 at most at a time
(`MAX_TARGET_MOVE`), and not again before the days a change is left to
show (`rest_days`, 14) have passed since it was last moved: a target moved
further, or again before its effect shows, steers on a guess. The other
thresholds are changed whenever.

Every threshold is the shop's to set on the page (`Tuning::TuningSet`).
"A round every so many days" makes rounds come by themselves: when the
daily read of Google Ads ends and one is due, the saga asks for it, under
the name `timada-tuning`, and the members who may approve are mailed that
proposals wait. A round is refused while the campaign does not run or is in
its first 21 days.

### What an approval does

- **A bid** is read back from Google Ads first. One that is neither what
  the proposal was prepared against nor what it would set was changed by
  hand since: it is left alone and the proposal says what Google Ads holds.
  Otherwise the ad group and its product group are set together, and the
  campaign records it (`BidSet`).
- **A device's adjustment** goes the same way, on the campaign's criterion
  for the device (`AdjustmentSet`).
- **A search** becomes a negative keyword of the campaign, typed exactly
  so (`TermExcluded`).
- **A product** is marked "kept out of ads" in the catalog
  (`Product::AdsExcluded`, also a checkbox on its Shopping feed tab). The
  feed then says `no_ads` on its label for campaigns, so no ad group shows
  it once Merchant Center read the feed again. It is never removed from
  the shop, and nothing is sent to Google Ads. A proposal about one
  country (`{product}@DE`) marks it for that country alone
  (`ProductAds::ExcludedIn`, below).

Not built here, as the issue leaves them for later rounds: the move to a
target return per margin tier, then to profit as the conversion value.

Not confirmed against a real account: that a campaign's device criteria
are there to update before an adjustment was ever set (a missing one is
created), and that excluding the same search twice is refused rather than
doubled (timada records an exclusion and does not send it again).

## Profit after ads (#689)

The sales report (`/t/{slug}/sales`) sets what Google Ads cost against what the shop's
own orders say, on the same days (`dashboard/src/sales_report.rs`):

- **For the shop**: ad spend and profit after ads, beside the period's totals.
- **Paid and free**: the orders by the kind of click that brought the shopper last.
  An order is matched by the source it kept (#538): `google / cpc` (a `gclid`, or a
  campaign tagged with a paid medium) is Google Ads; a paid medium from anywhere else
  is "other paid clicks", whose spend is not read; everything else came without a paid
  click, and its share of the revenue is told. A second channel that tells its spend
  is one more row.
- **By product and by category**: what Google Ads cost for each (from the products
  the daily read keeps), what the orders Google Ads brought bought of it, the return
  (sales for 1 spent), the **break-even** and the gap between the two. A return above
  the break-even earns, one below costs.
- **By country**: the orders delivered in each country beside what that country's
  own campaigns cost (#964), the return and what is left after ads; the cost of a
  campaign timada did not create is told apart, in no country. The campaign made
  before each country had its own counts whole for the shop's home country.
- **Since each country opened**: from the first day one of a country's own campaigns
  cost something, its spend added up day after day against what its orders left
  before ads, and the first day it paid for itself (`sales_report/opening.rs`). The
  spend goes back as far as Google Ads' numbers are kept.

The break-even is what has to be sold for 1 left before ads, from the period's own
sales of the product or the category: the lines that kept their costs (#546). A
product with ads paid for and nothing sold costs, whatever its break-even.

What to keep in mind when reading it:

- The spend is in the **account's currency**, and so is the comparison: a sale in
  another currency is counted at the euro reference rate of the UTC day it was
  placed, its refunds at the same (`sales_report/convert.rs`). The page names the
  currencies counted that way; one the Bank publishes no rate for is left out, and
  named, and so are the days of a currency whose rates could not be read, when
  its other days were counted (« EUR of 2026-12-08 to 2026-12-17 », #1128). *Totals* sets the ad spend against the same sales: its « Profit after
  ads » counts every currency, and is not told when one was left out. A tuning
  round, a checkpoint and the last thirty days held against the target count
  the same way: a country paid in its own currency (pounds beside a euro
  account) has its sales read at their day's rate. When a rate is missing, a
  checkpoint gives no return and says that sales were left out, the thirty
  days are not told, and a round that counts over every country (the first
  campaign's, or a country's whose feed is every country's) proposes to keep
  no product out of ads: one sold only in that currency would read as never
  sold. A round of a country that has feeds of its own counts the units
  delivered there, whatever they were paid in, and does propose it.
- The days are the same calendar days on both sides: the shop's clock for the orders,
  the account's for the spend. Two different time zones shift a day's edges by their
  difference.
- The total spend covers every campaign; the products' rows only what Google Ads
  tells by product (a Search campaign on the shop's name has none).
- This is the shop's count. Google's own return, from the conversions its tag
  reports, is on `/t/{slug}/ads`.

The same numbers leave as a CSV file from the page, and on a schedule like the other
exports (#625), seventeen columns a line (`SALES_COLUMNS`), the sections told apart
by their first cell: a row a currency for the totals (`total`), what a supplier
could not fill in the period's orders and what the replacements kept of it, where
anything went missing (`goods_unfilled`, then `replacements` with `offered`, `taken`
and `refunded` in the second cell, the count in `quantity`), each source
(`source`), each kind of channel and each AI assistant (`channel_kind`, `assistant`),
the products each kind's orders bought and the pages they landed on
(`channel_product`, `channel_landing`), each kind of click (`channel`), each product,
each category, each country something was delivered or advertised in (`country`),
each country since it was opened (`since_opened`, with `opened_on` and
`paid_back_on`; its profit is of the orders that kept their costs, and a line
`since_opened_without_costs` says how many did not, where any) and each state of the United States something was delivered in
(`us_state`). The `total` and `source` lines are as sold, a row a currency; the
kinds of click, the products, the categories and the countries are in the account's
currency, as on the page. The last two columns say which kind of channel, and which
assistant, a `source` line is of.

**The days the ad spend covers (#1100).** A period and the spend held do not always
match, and the page and the file say where they do not:

- *By product and by category.* What Google Ads was paid for each product is kept 92
  days. Over a longer period (« Last 12 months ») the product and category rows count
  the sales and the spend of the same days, from the first day the spend by product
  is kept, and the page says from which day; the file has a line
  `product_ad_spend_from` with that day in its second cell. A year of sales is not
  set against three months of spend.
- *An account connected lately.* Its days are read back ninety days. A period that
  starts before them says so (`ad_spend_from`): the totals and the channels count the
  whole period's sales against the spend of the days held, and the return reads
  higher than it was.
- *The last days.* The account is read once a day, and a file that goes out an hour
  after its period ended has no spend for its last day yet. The file says up to which
  day the spend is read (`ad_spend_to`), and the page does. When no day of the period
  has its spend read (a daily file), the ad columns of the `total`, `channel` and
  `country` lines are left empty: not known, where they said 0.00 and a profit after
  ads no ad had cost.

A shop read before those days were kept says none of it until its next pass.

## Merchant Center (#687)

`/t/{slug}/merchant-center`, for members with `pages:read`: how many of the shop's
products Google accepts, still looks at or refuses, for Shopping ads and for the free
listings; what Google holds against the account; and the products it does not simply
accept, each with Google's reason, the field of the feed it names and a link to the
product. A product's own page says where it stands. Read only: nothing is changed in
Merchant Center.

### Setting it up (operator, once more)

Read on 2026-11-24. Besides enabling the **Merchant API** in the Cloud project and
adding the scope `https://www.googleapis.com/auth/content` to the consent screen:

- **The Cloud project has to be registered with a Merchant Center account**, once,
  before any call works. It is registered with **one** account, the operator's own (a
  standalone account with a verified site), not with each merchant's:

  ```sh
  curl -X POST -H "Authorization: Bearer $ACCESS" -H "Content-Type: application/json" \
    "https://merchantapi.googleapis.com/accounts/v1/accounts/$ACCOUNT/developerRegistration:registerGcp" \
    -d '{"developerEmail": "you@example.com"}'
  ```

  The caller has to be an administrator of that account, and `developerEmail` a
  Google account, not a service account. Until it is done Google answers `401`,
  "GCP project … is not registered with the merchant account": the Google account
  page shows that sentence where it would list the accounts, and nothing is recorded
  as a grant to renew.
- **The Content API for Shopping is gone** (sunset on 2026-08-18): everything here
  goes through the Merchant API, `v1`.
- **Quotas are set by Google per account**, from how many products it holds: listing
  the products is allowed about twice a full listing a day. A daily read and a few
  asked for fit; `google.merchant_ask_again_secs` (five minutes) is how long a member
  waits before asking again.

### The account

Once the connection covers Merchant Center, `/t/{slug}/google` lists the Merchant
Center accounts the grant reaches and the member chooses the one that takes the shop's
feed (`Connection::MerchantAccountChosen`). Sub-accounts of an advanced account are
not listed: connect a Google account that reaches the shop's own account.

### The read

`dashboard/src/merchant_passes.rs`, once a day per shop like the other two, and when a
member with `pages:manage` presses "Read now". A read lists every product of the
account, a thousand a question, then asks what is held against the account.

A product's standing in a place (Shopping ads, the free listings) is **refused** as
soon as one country refuses it, **pending** while one has not answered, **accepted**
otherwise, and "not sent" when Google does not name the place for it. Issues of other
places (display ads, local listings) are left out.

What moved since the read before is recorded on the shop's feed
(`MerchantFeed::MerchantRead`): every product Google does not simply accept, then the
accepted ones up to 5,000 in all (the rest are counted). A read that says the same is
not recorded again.

### A country at a time (#1017)

Google answers a country at a time (`approvedCountries`, `pendingCountries`,
`disapprovedCountries` of each place), and a shop with a feed a country sends the same
offer id once a feed: Merchant Center lists the product once a feed. The read puts a
product's listings together (where two disagree on a country, the worse stands) and
keeps, beside the standing above, where the product stands in each country it is
listed for. That is a second event of the same write, `MerchantCountriesRead`: the
countries Google accepts, still looks at and refuses the product in, for Shopping ads
and for the free listings, and what the accepted products left out count for in each
country. A read keeps 60 countries at most, the ones most products are listed for.

`merchant_standing(db, shop, account, Some("DE"))` counts one country: a product the
account holds and does not list for Germany is **not sent** there, so a country whose
feed was never added reads as nothing accepted, whatever France accepts. `None` reads
the countries together, as before. The page shows either (`?country=DE`, among the
countries the read names), and so does the `merchant_center` tool (`country`).

**Not sent** means what the country's feed lists and Merchant Center does not
have, not what that feed leaves out on purpose. A country priced apart has a feed
that lists only what has a price there: a combination the supplier does not quote
for Germany is not on sale in Germany, and is in the account through France's
feed all the same. The pages, the path and a campaign read the standing through
`dashboard/src/merchant_standing.rs`, which holds each product the account lacks
for the country against that country's own prices: one with no price there is
counted apart (« not on sale there », `not_on_sale`), and nothing waits for it.
Only the products missing are looked up, so a country that lacks nothing costs no
more than before.

A feed read before #1017 holds no country: a country's standing reads as "not read
yet" until the next read, which is written even when nothing else moved. The notice
to the owners stays about the countries together.

### What turns for the worse

The read's event says what turned since the one before: the products refused that
were not, and the issues the account did not have. A first read turns nothing, and a
product refused from its first appearance is not news. The shop's **owners** are
mailed once a day at most (`dashboard/src/merchant_notices.rs`, through the mailroom
like the other notices), with a link to the page; what was put right before the mail
left is not told.

### For the launch path

`merchant_standing(…).all_accepted_for_ads()` is what "all products accepted" reads:
every product Merchant Center holds accepted for Shopping ads, none pending, refused
or not sent there. It is read a country at a time: the shop's own path reads its home
country (the countries together for a shop no shipping method of which names its
home), a country's path and a country's campaign read that country. A country's
campaign waits for the shop's own path too, but not for its feed step: a product
refused in France is France's campaign's to wait for, not Germany's
(`launch_path::blocking_abroad`).

Not confirmed against a real account: the exact wording and status of the
"not registered" answer, and that `offerId` comes back in the case the feed gave it
(the page matches it to the catalog whatever its case; the product's own page looks
it up as the feed writes it).
