# Invoicing

Every paid order gets an invoice and every refund a credit note (*avoir*), issued by
the merchant to the shopper under French rules. Nobody has to press a button: the
dashboard issues them a moment after the money is taken (`Order::Paid`) or the refund.
An order whose money was only held on the shopper's card, then given back, has
neither: nothing was sold.

## Before the first sale

Invoices name a **company**, the legal entity that sells. One company can sell
through several tenants (shops); its tenants' invoices then count together towards
its VAT obligations.

- **Registering.** A signed-in user registers a company on `/companies/new`, or
  through "Register a new company" on a tenant's `/t/<slug>/invoicing` page. The
  user becomes its first owner. A company holds:
  - its legal name and form, and its share capital;
  - its SIRET, which must pass its Luhn check;
  - its RCS city, registered address and contact e-mail;
  - its VAT, one of two ways:
    - a VAT number, which must embed the SIREN under its key, and whether the
      company is registered for the EU One-Stop Shop;
    - nothing, for the exemption for small businesses. The invoices then carry
      *TVA non applicable, art. 293 B du CGI*.
- **Registered in the United Kingdom or not.** On its page, a company's owners
  say whether it is registered for the United Kingdom's VAT, with the number
  HMRC gave it (`GB` and nine digits, whose check digits are verified). It is
  kept apart from the identity above: a company under the French exemption may
  be registered there. What it changes is under
  [The United Kingdom](#the-united-kingdom).
- **A SIREN is unique on the platform.** A second registration of the same SIREN is
  refused (`siren_taken`). A platform administrator releases a SIREN someone
  registered without owning it, on `/admin/companies`.
- **Owners.** A company's owners, and nobody else, see and edit its page
  `/companies/<id>`: its identity, its owners (added by the e-mail of a registered
  user), its tenants, its EU sales of the year, its IOSS number, and its three
  returns: the One-Stop Shop's, the Import One-Stop Shop's (monthly) and the
  United Kingdom's VAT.
- **Linking a tenant.** On the tenant's `/t/<slug>/invoicing`, which needs
  `tenant:manage`, the member links the tenant to one of the companies they own.
  - The tenant takes a **series code**:
    - the company's first tenant usually keeps the plain series (`F2026-000001`);
    - every other one needs a code (`PRO` numbers `PRO-F2026-000001`).
  - A code stays its tenant's for good, even after unlinking, so no two tenants of
    a company ever number the same way.
- **No company, no sale.** Until the tenant is linked to a company with an
  identity, checkout refuses to take a payment (`invoicing_not_configured`).
- **Kind of goods, as sold.** Each order line carries the product's tax category at
  the time of the sale (`OrderLine.tax_category`); the invoice reads it there, so a
  product re-filed or deleted later changes nothing about an invoice already owed.
- **Kind of goods.** A VAT-registered company's tenants say on each product page
  what kind of goods it is: standard, books, food, medicines or press. In France
  that is 20, 5.5, 5.5, 10 and 2.1 %. Catalog prices always include VAT.

## What a document says

These are the mentions of CGI art. 242 nonies A and Code de commerce L441-9, plus the
cheap ones of the 2026 e-invoicing reform:

- **Number and dates.** The number, the issue date, and the date of the sale (when
  it was paid).
- **The seller.** Legal name, form and capital, registered address, SIRET (and RCS),
  VAT number.
- **The buyer.** Name and address, e-mail, the delivery address, and the category of
  the operation (*livraison de biens*).
- **The lines.** Quantity, unit price excluding VAT, VAT rate and amount including
  VAT.
- **The discount.** When the order was paid with a discount code, a negative
  *Remise CODE* row under the lines, before and including VAT.
- **VAT and totals.** VAT per rate: base, tax and total. Then the totals excluding
  VAT, of VAT, and including VAT.
- **Payment.** *Facture acquittée : payée par carte bancaire le …*, naming what the
  shopper paid with as the payment provider says it: *par iDEAL*, *par PayPal*, *par
  Bancontact*… An order whose method the provider did not say reads *payée en ligne*.

VAT is worked out once per rate on the sum of its lines, never per line, so the
rounding never drifts. A credit note corrects one invoice: it names it, and takes
back the VAT of what the refund is for (#1092):

- **A refund for named goods** takes back the VAT of those goods, at their rate and
  under their regime, and no other's. The order knows which goods when an answer to
  an offer of replacements asked for the refund in its own write
  (`OrderRefund::answer`): the goods a supplier will not send, whose money the
  shopper took back, or the goods sent in place of dearer ones, whose difference goes
  back. The amount is shared between those goods in proportion to what each was sold
  for (`NewCreditNote::goods`). A sofa taxed at import that goes back leaves the
  French VAT of the mug delivered with it alone.
- **A refund given as an amount** (a member's, a cancellation's, one made at the
  provider) is spread over what the order's documents still charge, each rate in
  proportion, to the cent: the invoice as the exchanges of goods and the earlier
  refunds left it. Before any of those, that is the invoice's own rates. An order
  refunded whole after an exchange gives back the VAT it was charged, no more.

A discount code takes its amount off the whole order. The lines keep their full
price; the discount is spread over them in proportion to the cent (largest
remainders), and the VAT, the totals and the EU distance sales are those of what was
really paid. A credit note against a discounted invoice therefore credits VAT at
the rates that were paid.

## Goods sent in place of others

An invoice never changes, so when goods of an invoiced order do not go and the
shopper takes others of the shop in their place (*Goods AliExpress no longer has*,
[aliexpress.md](aliexpress.md)), two documents say so, issued together
(`issue_exchange`, `Book::CreditNoteItemized` and `Book::InvoiceCompletes` beside the
usual events):

- **A credit note that names the goods taken back**, at the price paid for them,
  against the order's invoice. No money goes back with it, and it says so (*avoir
  sans remboursement*); it carries no refund.
- **An invoice for the goods sent instead**, worth the same, which names the
  order's invoice as *Facture d'origine*. It takes the next number of the invoice
  series, like any invoice.

Both are taxed as the order's invoice was: its regime and its country, each kind of
goods at its rate there, so a book sent in place of a mug is invoiced at the book's
rate. The share of a discount code that had come off the goods comes off both. The
sale itself stays the first invoice's: it is not counted a second time against the
threshold of EU distance sales, and the two documents cancel out in the VAT of the
period unless the rates differ.

A replacement that costs less than what it replaces is still invoiced at the price
paid; the difference goes back to the shopper as a refund, with the credit note
every refund gets: it names the order's first invoice, before and after an
exchange, and takes back the VAT of the goods sent in place, at their rate. A
refund given as an amount after an exchange is spread over what the invoice and
the exchange's two documents charge together.

The shopper has both documents: their order's page lists every document of the order
in the order they were issued, each said for what it is (the invoice, a credit note
for goods not sent, an invoice for goods sent in their place, a refund's credit
note), and a mail tells them once the two of an exchange are issued (*New
documents*, [mail.md](mail.md)).

## Selling abroad

The shopper always pays the catalog price: VAT is included and never added on top.
What changes with the destination is how that price splits into base and tax. The
invoice decides it when it is issued, seconds after the money is taken.

| Where the goods go | Who buys | Regime | VAT on the invoice |
|---|---|---|---|
| France (and Monaco) | anyone | `domestic` | French rate of the product's kind |
| Another EU country | a business whose VAT number VIES confirms | `reverse_charge` | none: "Autoliquidation", art. 262 ter I du CGI, both VAT numbers |
| Another EU country | a consumer, under the yearly threshold | `distance_origin` | French rate |
| Another EU country | a consumer, past the threshold or with OSS ticked | `oss` | that country's rate for the product's kind |
| Great Britain, in a parcel whose goods are worth 135 £ or less | anyone, from a company registered for the United Kingdom's VAT | `uk_vat` | the United Kingdom's rate of the product's kind, under the company's number there |
| Outside the EU VAT area (US, CA, AE, every other parcel to Great Britain, French overseas departments, Canary Islands…) | anyone | `export` | none: art. 262 I du CGI (the merchant keeps the VAT share) |
| anywhere | the merchant has no VAT number | `franchise` | none: art. 293 B du CGI (an export says so instead) |

- **The threshold** is €10,000 a year of sales to consumers in other EU countries,
  excluding VAT, all countries together, and **every tenant of the company
  together** (art. 258 A du CGI).
  - It is counted in the company's ledger, in the platform store; each such
    invoice carries the running total.
  - The sale that passes the threshold is already taxed at destination, and so is
    everything after it, until the end of the next year.
  - The sale is counted, with the decision it got, before it takes its number.
    That count is an append at the version the ledger was read at, so two tenants
    selling at once never both count against a stale total. A retry finds its
    sale counted and gets the same decision back. The ledger is chunked like a
    book (1,000 events a chunk, a pointer per company and year naming the open
    one, the chunk's opening total carried forward), and the invoice's index notes
    the chunk open when it was reserved, where a retry starts looking.
  - The count is in euros. A sale priced in another currency counts for what it
    is worth at the **European Central Bank's euro reference rate** of the day it
    is invoiced (the latest the Bank published on or before that day: before the
    day's publication, on a weekend or a holiday, the working day before's; a
    rate more than seven days old does not stand). The invoice records the rate
    it was counted at (currency, rate, day, source), and a retry after a crash
    records the rate the ledger counted it at, not a later day's.
  - A VAT-registered company without the One-Stop Shop therefore sells to
    consumers in other EU countries in euros or in a currency the Bank publishes
    a rate for (dollars, pounds, francs). A request to pay for such a sale
    in a currency the Bank does not publish is refused (`oss_required_for_currency`)
    rather than taxed at destination without the registration that lets the
    company remit it; one made while the rates cannot be read is refused as
    `payments_unavailable`, to be asked again. With the One-Stop Shop ticked, the
    sale goes ahead in any currency, taxed at destination, and is counted when a
    rate exists.
  - The `[invoicing] euro_rates_url` setting points elsewhere (tests use a
    fixture). The dashboard reads the Bank's ninety-day file once, then the
    day's file when a day later than the ones it holds is asked for, at most
    once an hour. The day's file says one day: when it does not follow the
    days held (the process asked for nothing over a weekend, or for weeks),
    the ninety-day file is read again, so no day in between is missing
    (#1128); what a silence longer than ninety days leaves out is read from
    the Bank's whole history when a day of it is asked for, as a day older
    than the ninety is. While no rate is held at all (the first read
    failed), the read is tried again after a minute. Each node holds its
    own table.
- **VAT in euros.** A document in another currency than the euro also states its
  VAT in euros (CGI art. 289; directive 2006/112/CE art. 230), converted at the
  rate recorded on it: *TVA en euros : 4,00 € (1 € = 1,25 USD, taux de référence
  de la Banque centrale européenne du 14/10/2026)*. A credit note converts at its
  invoice's rate, the tax having been chargeable that day. A document issued while
  the rates could not be read (a sale whose tax does not hang on them) states no
  VAT in euros.
- **One-Stop Shop.** The merchant ticks "One-Stop Shop" on the invoicing page to
  apply destination VAT from the first euro.
  - The company's page shows the year's total.
  - `/companies/<id>/oss?quarter=2026-Q4` sums each country's VAT and rate across
    every tenant of the company, for the quarterly OSS return, in euros: what
    was invoiced in another currency counts at the Bank's rate of the last day
    of the quarter (or of the next day one was published), the page says which
    rate and which day, and a quarter that is not over is told at the last rate
    known, as an estimate (the same rule as the import scheme's return, below).
    A credit note counts in the period it is issued in, at that period's rate.
    A country whose
    credit notes of the quarter come to more than its sales is written negative,
    and the page says what it is: a correction of an earlier period.
- **VIES.** A business buyer types its VAT number at checkout. The dashboard
  checks it with VIES when invoicing, naming the seller's own number, and keeps
  VIES's reference on the invoice.
  - An invalid number makes the buyer a consumer.
  - If VIES is unreachable after three tries, the invoice charges VAT (the safe
    side) and a warning is logged.
  - The `[invoicing] vies_url` setting points elsewhere (tests use a stand-in).
- **Rates.** A product's kind (standard, books, food, medicines, press) maps to a
  rate level in each EU country, and in the United Kingdom, through
  `crates/invoicing/data/tax_categories.json`.
  The rate of each level comes from the `world-tax` crate, pinned exactly. A rate
  that crate lacks (Latvia's 5 % on books and press) is an entry of the file's
  `_overrides`, in basis points and for one country; a category points a country
  at it instead of a level.
  - The table was reviewed on 2026-10-17 against the Commission's "VAT rates
    applied in the Member States" (January 2025) and the national changes of 2025
    and 2026. That review is not a professional opinion: what counts as a
    reduced-rate good differs from country to country and changes, so **have an
    accountant confirm the table** before relying on it for a new market.
  - The file's `_review` block records the date, the sources, what the review
    changed and what it could not settle. A test fails once the date is more than
    eighteen months old, so the check comes back on its own.
  - The categories are coarse on purpose. A country that taxes basic food, daily
    newspapers or prescription medicines differently from the rest of the kind
    gets the rate of the wider group; the `_review.to_confirm` list names those.

### The United Kingdom

The United Kingdom asks a seller from abroad to charge its VAT, at the sale, on
every parcel sent to a buyer in Great Britain whose goods are worth 135 £ or
less, and to register with HMRC for it from the first one. A dearer parcel is
taxed at the border instead: import VAT and duty, asked of whoever receives it.
That is our reading of HMRC's rules for goods sent from overseas, not a
professional opinion: **have an accountant confirm it** before selling there.

- **Registered or not.** A company's owners enter its United Kingdom VAT number
  on the company's page. Without one, every sale to Great Britain is an
  `export`, as before; the page says the VAT of those parcels is owed all the
  same.
- **What a parcel is worth.** The goods, at the price paid for them (a discount
  code taken off), without the United Kingdom's VAT at the rate of each kind
  and without delivery. 135.00 £ is under the limit, 135.01 £ above it. The
  order is the parcel: an order the supplier sends in several is still held
  against the limit as one.
- **Under the limit: `uk_vat`.** The price does not change; the invoice splits
  it at the United Kingdom's rates (20 % standard, books, food and press at
  0 %), delivery taxed with the goods it carries. It names the company's number
  there and says why: *TVA du Royaume-Uni, n° de TVA du vendeur GB… : envoi
  d'une valeur de 135 £ au plus*, with the French export mention, since for
  France the goods are exported all the same.
- **Above it: `export`.** No VAT on the invoice. The shopper is asked for import
  VAT and duty when the parcel arrives, unless the supplier sends it duty paid.
- **Another currency than the pound.** The parcel is held against the limit at
  the European Central Bank's rates of the day the invoice is issued (the
  pound's, and the currency's own when it is not the euro), and the invoice
  states its VAT in pounds at those rates: *TVA du Royaume-Uni en livres
  sterling : 4,48 £ (1 € = 0,86 GBP, …)*. It does not state it in euros: that
  is for French VAT. While the rates cannot be read the invoice is not issued
  (`Order::InvoicingFailed`, asked again from the order's page). A credit note
  converts at its invoice's rates.
- **Later documents.** A credit note, and the two documents of goods sent in
  place of others, are taxed as the invoice was and carry the same number.
- **What HMRC is owed.** Each such document says its VAT by rate in pence
  (`Book::UkVatCharged`), kept in `invoicing_uk_vat_lines`.
  `/companies/<id>/uk-vat-return?ending=2026-12` sums three months of them
  across every tenant of the company, credit notes deducted: the VAT due on
  sales (box 1 of the return), the sales excluding VAT (box 6), and both by
  rate. HMRC gives each company the months its quarters end in, so a period is
  named by its last month and moves by three months, or by one to reach
  quarters that end in other months. A period whose credit notes come to more
  than its sales at a rate is written negative, and the boxes count it: a VAT
  return takes a credit note in the period it is issued in. The company's page
  links to it.
- **Said on the order.** The order's page says, under its invoices, that the
  sale carries the United Kingdom's VAT, or plainly why it does not: the
  company is not registered, or the parcel was worth more than 135 £ and is
  taxed at the border.
- **Northern Ireland** (an address in `GB` with a postcode in `BT`) follows the
  EU's rules for goods: a sale there is an EU distance sale like one to any
  member, counted against the 10,000 € threshold, then taxed at the United
  Kingdom's rates through the One-Stop Shop, under the code the EU gives it
  (`XI`), which is how the OSS return lists it. A business there with an `XI`
  number that VIES confirms is reverse-charged. The Isle of Man is in the
  United Kingdom's VAT area and is treated as Great Britain; Jersey and
  Guernsey are not.

Not held:

- A business buyer in Great Britain. Its United Kingdom VAT number would move
  the VAT to it (a reverse charge); VIES does not know those numbers, so it is
  charged as a consumer is.
- Goods already in the United Kingdom when they are sold (a supplier's
  warehouse there): the United Kingdom's VAT is then due whatever the parcel is
  worth. They are taxed like goods sent from abroad.
- The checkout's line "of which VAT" is estimated without the pound's rate:
  a parcel priced in pounds is held against the 135 £ as its invoice will be,
  the discount code off its goods first; one priced in another currency is
  taken to be under them. The VAT kept with the order is told at the day's
  rates, as the invoice is.
- Children's clothing (0 %) and the 5 % rate have no kind of goods here.

### Goods sent from outside the EU (IOSS)

Goods sent to a consumer in the EU from outside it are imports. The EU's
Import One-Stop Shop (IOSS) lets the seller charge the VAT of the buyer's
country at the sale, on a parcel whose goods are worth 150 € or less, and
declare it each month in one member state: the parcel is then not stopped
for import VAT. A dearer parcel is taxed when it is imported: VAT and duty,
asked of whoever receives it. That is our reading of the EU's rules for
distance sales of imported goods (directive 2006/112/CE, art. 369l and
following), not a professional opinion: **have an accountant confirm it**
before registering. AliExpress, for its part, adds the EU's VAT to what a
shop pays it for a parcel into the EU (#557): that is the supplier's sale
to the shop, counted in the shop's costs, and says nothing of the shop's own
sale to the shopper, which is what is invoiced here.

- **Registered or not.** A company's owners enter its IOSS number on the
  company's page (`Company::IossSet`: `IM`, the three digits of the member
  that registered it, seven more). Without one, nothing changes: every sale
  is taxed as if its goods left France.
- **Which goods.** A line at a time. A product is sent from outside the EU
  when it is a supplier's item (an AliExpress link fills it) and the last
  read of the supplier did not find it shipped from inside the EU (for the
  buyer's country when it was read for it, else as the product's own costs
  say). A product with no supplier is when the merchant ticked "The shop
  sends it from outside the EU" on its Cost & margin tab
  (`ProductCost::SentFromOutsideSet`, #1073); a supplier's item is told by
  its reads alone, whatever was ticked before it was linked. A product
  neither says so of, and one shipped from a warehouse in the EU, is taxed
  as before. The answer is read when the invoice is issued
  (`ProductCosts::leaves_from_outside`).
- **Who buys.** A consumer in the EU's VAT area: France, the other members,
  Northern Ireland. A business that gave a VAT number VIES confirms buys as
  before (reverse charge), and so does everyone outside the EU.
- **What the parcel is worth.** The goods sent from outside the EU, all of
  them as one parcel, at the price paid (a discount code taken off), without
  the buyer's country's VAT and without delivery, in euros. 150.00 € is
  under the limit, 150.01 € above it. An order the supplier sends in several
  parcels is still held against the limit as one.
- **Under the limit: `ioss`.** The price does not change; those lines carry
  the VAT of the buyer's country at its rates, France's for a buyer in
  France, delivery taxed with the goods it carries. They count for nothing
  against the 10,000 € threshold of EU distance sales, and are not on the
  OSS return. The invoice says: *TVA due en Allemagne au taux de ce pays,
  déclarée au guichet unique à l'importation (IOSS) : biens expédiés depuis
  un pays tiers dans un envoi d'une valeur intrinsèque de 150 € au plus.*
  The IOSS number is not printed: it is for customs alone.
- **Above it: `import`.** Those lines carry no VAT, and the invoice says so:
  *Vente hors TVA : biens expédiés depuis un pays tiers dans un envoi d'une
  valeur intrinsèque supérieure à 150 €. La TVA à l'importation et les droits
  de douane sont demandés au destinataire à la livraison.*
- **An order of both kinds** is one invoice. Its regime and country are those
  of its other goods (France's VAT, the One-Stop Shop…), and it holds apart
  the goods sent from outside the EU (`imported`: their regime, the country,
  which lines, their VAT by rate, what was paid for them). The mention names
  them: *Pour « Arbre à chat » : TVA due en…*. An invoice of such goods alone
  has their regime as its own.
- **Another currency than the euro.** The parcel is held against the limit at
  the European Central Bank's rate of the day the invoice is issued. While
  the rates cannot be read the invoice is not issued
  (`Order::InvoicingFailed`, asked again from the order's page).
- **Later documents.** A credit note gives back each part its own VAT, in
  proportion to what the invoice charged for each. The two documents of
  goods sent in place of others are taxed as the goods they replace were.
- **What the scheme is owed.** Each such document's goods from outside the
  EU are kept by rate in `invoicing_import_lines`, with what they are in
  euros. `/companies/<id>/ioss-return?month=2026-12` sums a month of them
  across every tenant of the company, credit notes deducted, by country and
  rate: the scheme's return is monthly. What was invoiced in another
  currency is summed in that currency and turned at one rate, the European
  Central Bank's of the last day of the month, or of the next day one was
  published when that day had none, as the scheme asks; not at the rate
  each invoice states its own VAT in euros at, which is the one of the day
  it was issued. The page names each such currency, what was sold in it, the
  rate and its day. A month that is not over, or whose last day's rate is
  not published yet, is told at the last rate known, and the page says the
  figure is an estimate. A currency no rate could be read for is left out of
  the euros and listed apart. Parcels taxed at import are not on it. A refund in a later
  month than its sale leaves that month's figure for the country negative: it
  is written as one, in the row and in the totals, and the page says what it
  is, a correction of an earlier period, which the scheme asks for by country
  and by the period corrected. The company's page links to it.
- **Said on the order.** The order's page says, under its invoices, that
  goods of the sale carry a country's VAT under the scheme, or that their
  parcel is taxed at import and who is asked for it.
- **At the checkout.** The line "of which VAT" is estimated the same way
  (#1073): the dashboard tells the storefront, with the cart, how the
  company stands with VAT and which of the cart's products leave from
  outside the EU (`CartAnswer::tax`, for each country a supplier's read says
  otherwise of too). Under the limit the line names the buyer's country and
  its rate (`VAT DE 19%`); a cart of both kinds taxed in two countries names
  both (`VAT FR + DE`); above the limit the total holds no VAT for those
  goods and the line leaves them out. The limit is held against what is
  charged, a discount code taken off each line first, as the invoice holds
  it. A cart in another currency than the euro is taken to be under the
  limit: a storefront has no rate.
- **In the margins.** A product's margin, in each country and in the
  feeds' labels, the launch path, the proposals and `get_product`, and the
  VAT an order is expected to carry before its invoice, take the same
  rates (#1073): the buyer's country's on goods sent from outside the EU,
  none on one worth more than 150 € without it (`crate::margins::PriceVat`,
  `tax::expected_vat_cents`). A margin is of one thing sold alone, so the
  150 € are held against that one thing; an order's expected VAT holds all
  its goods from outside against them, as its invoice will: the invoice,
  the checkout's line and the VAT kept with the order tax one sale through
  one function (`tax::Charged::parcels`: the discount off each line and
  delivery on them, then each parcel against its limit), the last at the
  day's rates when the sale is in another currency (#1085).
- **In the store.** `Book::ImportedGoodsTaxed` is written beside the
  document's `InvoiceIssued` or `CreditNoteIssued`. For a document of both
  kinds, the `vat` of that first event is of the other goods alone (so the
  OSS return and `invoicing_vat_lines` read it unchanged) and its totals are
  of the whole; `TaxDocument.vat` is the whole.

Not held:

- A shop that buys for a country outside the EU and sells into the EU a
  product never read for that EU country: the product's own costs speak of
  the border of the country it buys for.
- A currency the European Central Bank publishes no rate for: the invoice of
  such goods is not issued.
- Duty. Under 150 € there is none; above it, it is asked with the import
  VAT.

### Rates by country

The VAT a product of each kind carries when its sale is taxed in that country
(the EU's members and the United Kingdom, `GB`), from the table and the pinned
`world-tax` rates. A test rebuilds this table and
fails when it differs from the data; its message holds the replacement.

<!-- tax-categories:start -->
| Country | Standard | Books | Food | Medicines | Press |
|---|---|---|---|---|---|
| AT | 20 % | 10 % | 10 % | 10 % | 10 % |
| BE | 21 % | 6 % | 6 % | 6 % | 6 % |
| BG | 20 % | 9 % | 20 % | 20 % | 9 % |
| CY | 19 % | 5 % | 5 % | 5 % | 5 % |
| CZ | 21 % | 0 % | 12 % | 12 % | 12 % |
| DE | 19 % | 7 % | 7 % | 19 % | 7 % |
| DK | 25 % | 25 % | 25 % | 25 % | 0 % |
| EE | 24 % | 9 % | 24 % | 9 % | 9 % |
| ES | 21 % | 4 % | 10 % | 4 % | 4 % |
| FI | 25.5 % | 14 % | 14 % | 10 % | 10 % |
| FR | 20 % | 5.5 % | 5.5 % | 10 % | 2.1 % |
| GB | 20 % | 0 % | 0 % | 20 % | 0 % |
| GR | 24 % | 6 % | 13 % | 6 % | 6 % |
| HR | 25 % | 5 % | 5 % | 5 % | 5 % |
| HU | 27 % | 5 % | 5 % | 5 % | 5 % |
| IE | 23 % | 0 % | 0 % | 0 % | 9 % |
| IT | 22 % | 4 % | 10 % | 10 % | 4 % |
| LT | 21 % | 5 % | 21 % | 5 % | 5 % |
| LU | 17 % | 3 % | 3 % | 3 % | 3 % |
| LV | 21 % | 5 % | 21 % | 12 % | 5 % |
| MT | 18 % | 5 % | 0 % | 0 % | 5 % |
| NL | 21 % | 9 % | 9 % | 9 % | 9 % |
| PL | 23 % | 5 % | 5 % | 8 % | 8 % |
| PT | 23 % | 6 % | 6 % | 6 % | 6 % |
| RO | 21 % | 11 % | 11 % | 11 % | 11 % |
| SE | 25 % | 6 % | 12 % | 25 % | 6 % |
| SI | 22 % | 5 % | 9.5 % | 9.5 % | 5 % |
| SK | 23 % | 5 % | 5 % | 5 % | 5 % |
<!-- tax-categories:end -->

Known gaps, waiting on an accountant or on `world-tax`:

- Latvia's 5 % on books and press (law of 18 December 2025) is applied to every
  book or periodical; the law's language condition (5 % only for publications in
  Latvian and the other listed languages) is not, so a merchant selling
  other-language publications to Latvia should check.
- Lithuania abolished its 9 % band on 1 January 2026; books moved to 5 %, but
  periodicals are not named in that band, so their rate is unconfirmed.
- Belgium zero-rates daily and weekly newspapers; other periodicals are 6 %.
- Spain and Italy tax basic foodstuffs at 4 % and other food at 10 %.

## Numbering

There is one series per tenant, kind and calendar year (UTC): `F2026-000001`,
`F2026-000002` and so on for invoices, `A2026-000001` for credit notes. A tenant
with a series code gets `PRO-F2026-…` and `PRO-A2026-…`, so the numbers of a
company's tenants never collide. A credit note follows its invoice's code, and so
does an invoice for goods sent in place of others. Within a series the numbers
follow each other with no gap, in the order the documents were issued.

How it holds under retries and several nodes (details in
`crates/invoicing/src/command/mod.rs`):

- **Each document is written whole, once.** It goes into the stream of its series
  (a *book*), at the version the book was read at. The number and its document are
  therefore one write: a number is never taken without its document, and two
  writers never take the same one.
- **A book is written in chunks of 1,000 events** (a document is one to five: the document, then its discount, its
  shipping, its euro rate, and the United Kingdom's VAT or the goods taxed under
  the IOSS, each when it has one), each
  a stream of its own, and a pointer stream per series names the open chunk, so
  issuing reads the pointer and that one chunk however many documents the series
  holds. The writer that finds the chunk full opens the next one with the last
  number, then moves the pointer; nothing is ever appended to a full chunk.
- **A document first reserves its series.** It does so in a small index stream of
  its own, noting the chunk open at the time. A retry after a crash looks for the
  document from that chunk to the open one and finds it instead of taking a second
  number, even across New Year.

## Keeping them

A document never changes once issued. It copies everything it says: the seller as
it was then, the buyer, the lines, the VAT. Changing the legal identity later does
not touch invoices already issued.

The PDF is not stored. It is drawn on demand from the document with Typst, in
PDF/A-2b, and the same document always draws the same bytes. The layout is
versioned (`template` in the event): a new layout is a new template file, and old
documents keep the one they were issued with. That is how they stay readable for the
ten years the law asks.

## Where to find them

- **Dashboard.**
  - The order page lists its invoice and credit notes.
  - `/t/<slug>/invoices` lists every document, newest first. It needs `orders:read`,
    and each entry downloads as PDF.
- **Storefront.**
  - `timada_storefront::documents(cx, order_id)` lists an order's documents.
  - `document_pdf(cx, order_id, document_id)` draws one. It only answers for a
    document of that order.
  - The storefront links them from the order confirmation page, for the browser
    that placed the order.

## Not yet

- Mailing the invoice to the shopper.
- Factur-X (the PDF/A-3 with embedded XML that French B2B e-invoicing will need).
- A business buyer's SIREN (French B2B e-invoicing).
- Special territories beyond the ones listed above.
- The `_overrides` of `tax_categories.json` stand in for rates the `world-tax`
  table lacks; once the crate carries them, the entries can go.
