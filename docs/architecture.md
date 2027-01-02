# Architecture

Timada is a multi-tenant e-commerce back office with a headless storefront library.
A merchant (a *tenant*) signs in to the dashboard, invites a team, manages a catalog
and mints API keys; the merchant's own web app depends on `timada-storefront`,
connects with a key and sells from that catalog in its own markup.

Everything is Rust. The web layer is [topcoat](https://crates.io/crates/topcoat)
(server-rendered pages, `view!` components, cookie sessions); state is event-sourced
with [evento](https://github.com/timayz/evento) over Turso, replicated by its Accord
consensus executor; read models are SQL tables fed by subscriptions. One binary,
`timada-dashboard`, hosts all of it.

## Workspace map

| Path | Package | Role |
|---|---|---|
| `crates/identity` | `timada-identity` | Users, sign-in methods (OIDC, passkeys, e-mail + password), sessions, root's invitations to create an account, and the root account the configuration defines |
| `crates/tenancy` | `timada-tenancy` | Tenants, custom roles, members, invitations, API keys |
| `crates/catalog` | `timada-catalog` | Products, their pictures, variants and categories: the first context living in a tenant's own streams |
| `crates/catalog-import` | `timada-catalog-import` | Fills a catalog from a snapshot directory (`seeds/`, catalogue + pictures), and takes one from a WooCommerce shop (`woo-snapshot`) |
| `crates/aliexpress` | `timada-aliexpress` | The items a shop imports from AliExpress through the platform's app and its company's buyer account: the signed open-platform client, the mapping to a draft, what a read changes, one link stream per item in a tenant's store (see `docs/aliexpress.md`) |
| `crates/orders` | `timada-orders` | Carts and the orders placed from them, next to the catalog in a tenant's store |
| `crates/discounts` | `timada-discounts` | Discount codes and how often each was used, and the checkout offers, in a tenant's store |
| `crates/reviews` | `timada-reviews` | What buyers wrote about the products of their orders, and whether the merchant published it |
| `crates/shoppers` | `timada-shoppers` | A shop's customers who sign in: mailed codes, sessions, saved addresses, in a tenant's store |
| `crates/support` | `timada-support` | The messages visitors send through a shop's contact form, and whether the merchant handled them |
| `crates/newsletter` | `timada-newsletter` | The addresses that asked for a shop's news, confirmed through a mailed link (double opt-in) |
| `crates/pages` | `timada-pages` | The shop's own pages (legal notice, terms, about) and its blog's articles in Markdown: drafts, publication, pictures; the storefront picks pages by slug and lists articles |
| `crates/automations` | `timada-automations` | The scenarios a shop's team draws: a trigger, then a tree of steps, kept as a definition the editor works on (see `docs/automations.md`) |
| `crates/invoicing` | `timada-invoicing` | The invoices and credit notes of the orders, numbered under French rules, drawn as PDF (see `docs/invoicing.md`) |
| `crates/research` | `timada-research` | The niche studies a user keeps before any shop exists: seed keywords, a country and a language, and the keywords fetched for each seed, in the platform's own streams (see `docs/keywords.md`) |
| `crates/google` | `timada-google` | The one connection a shop keeps to a Google account: the grant, sealed by the host, the kinds of access it covers and the shop's Search Console site; and what Search Console says of that site, a day at a time, in the platform's own streams (see `docs/google.md`) |
| `crates/proposals` | `timada-proposals` | The changes to a shop that something prepared and a person has to approve before they apply: what would change, why, who prepared it, and what came of it (see `docs/proposals.md`) |
| `crates/writer` | `timada-writer` | First drafts of a shop's texts, written by a model for a person to correct: the requests, how the shop wants to be written for, what a draft states that the shop's data does not, and the day's caps on what the model is paid (see `docs/writer.md`) |
| `crates/storefront` | `timada-storefront` | The library a merchant app depends on (see `docs/storefront.md`) |
| `crates/loadtest` | `timada-loadtest` | Crowds of random shoppers on a storefront over plain HTTP, paying through a stand-in for Stripe: latency, capacity and anomalies (see `docs/loadtest.md`) |
| `crates/core` | `timada-core` | What every context shares and none owns: the paused-store refusal, languages and time zones, the personal-data keys (`keys`), the mailed-code MAC (`codes`), and the one form of an e-mail address, a slug, a currency, the clock, a calendar date, an amount and a `LIKE` pattern (`email`, `slug`, `currency`, `time`, `civil`, `money`, `sql`). Depends on evento only, never on a database driver or the web framework; every context depends on it |
| `dashboard` | `timada-dashboard` | The composition root: runtime, HTTP, auth, store API, CLI |
| `storefront` | `storefront` | The merchant app on the library: a French shop with no brand and no colours, to start your own from, tried on the `seeds/chatounette` snapshot and driven by the browser suite |
| `tests/e2e` | | Playwright suite against the running dashboard |
| `events.lock` | | Every persisted shape, frozen (see *Evolving events*) |

Dependencies point one way. Every context crate depends on evento and
`timada-core`, and a few on another context whose values they share:
`timada-discounts` on the catalog (currencies and amounts), `timada-orders` on the
catalog (it prices an order from the products it loads) and on the discounts,
`timada-reviews` on the orders (a reviewer bought what they review),
`timada-shoppers` on the orders (the shape of an address), `timada-aliexpress` on
the catalog, the import and the orders (what it fills, the orders it forwards) and on
tenancy (the shop's price rule and buyer account); it and `timada-catalog-import` are
the context crates that call out, with reqwest. `timada-invoicing` draws with Typst
behind its `pdf` feature. The storefront library depends on every context a shop
reads (catalog, orders, discounts through them, reviews, shoppers, support,
newsletter, pages, invoicing) and on topcoat; the dashboard depends on every crate;
nothing depends on the dashboard.

## Bounded contexts

A context crate is pure domain code: aggregates, commands, read-model queries. It
knows nothing about HTTP, cookies, files, consensus or who is allowed to do
what; the host decides permissions and hands the crate verified facts.

Each crate follows the same layout, copied from evento's `examples/bank`:
`aggregator.rs` (the `#[evento::aggregate]` enums, names pinned to
`timada-<ctx>/<Enum>` because the aggregate type is persisted), `command/` (the
verbs, a file per aggregate or theme, on a `Command<E>` gateway that holds the
executor and, in a tenant-scoped context, the tenant), `query/` (one file per read
model), `error.rs` (the refusals, each with `is_user_facing` and `code`, the stable
code a page or a storefront words in its own language), `value_object.rs`.

Recurring patterns:

- **Uniqueness without a unique index.** A slug, an e-mail address, a session or API
  token is an *index aggregate* with a deterministic id (`hash_ids([kind, value])`).
  Appending its first event at version 0 is an atomic create-unless-exists, and loading
  it reads the event store directly, so a lookup sees its own writes. A command claims
  the value, then writes its holder; a node may die in between, so a claim never waits
  for a release: a slug or a code whose holder is gone for good (archived, deleted),
  wrote past the claim without taking it, or never got written within
  `timada_core::claim::CLAIM_GRACE_SECS`, is taken over by the next claim. A product's
  and a page's claim record the holder's version it was made at for that. The grace
  compares the claim's stamp, which the cluster sets, with the clock of the node
  asking: the nodes' clocks must agree to well within it (they run NTP). A holder
  write that failed keeps its claim unless the holder has since been written past
  it, since a write the store could not answer for may still land. The entries
  themselves are freed by a release subscription per context (`timada-catalog/releases`,
  `timada-discounts/releases`, `timada-pages/releases`) on what gives a value up, from
  the holder as it is now: only what it holds no more and claimed before the event, so
  a value taken back since stays its own.
  An entry for
  something another stream also records (a user's sign-in identity) counts only while
  that stream lists it: the entry is claimed first and given back if the record
  fails, the record goes first on the way out, and a subscription frees what a crash
  in between left behind (`timada_identity::index_release_subscription`).
- **Every event says who did it** (`*_by` fields). Authorisation lives in the host.
- **Write-side state** is a strict projection with `#[evento::snapshot(none)]`, so
  commands observe the exact version they write against.
- **Read models** are SQL tables in the shared database, fed by one
  `read_model_subscription` per crate. They are eventually consistent; pages that must
  show a write immediately read the aggregate.
- **A saga never fails its pass for a tenant's or an outside service's fault.** A
  subscription's cursor serves every tenant: a handler that returned an error would
  hold it for all of them until that one shop's mail server, or that service, was
  back. A send that fails for such a reason is recorded on the stream
  (`MailDeferred`, `MailFailed`) and the event acknowledged; the node's mailroom
  (`dashboard/src/mailroom`) re-drives what is owed on a timer, a lane per shop, and
  the subscription itself only writes what is owed into the mailroom's table. Only a
  store fault fails a pass. See `docs/mail.md`, "Sending in the background".
  The sagas that issue invoices, answer checkouts and take payments tell the two apart
  with `dashboard/src/saga_fault.rs`: a typed domain error is the event's own and is
  recorded on its stream (`Order::InvoicingFailed`, `Order::CaptureFailed`, a refusal
  of the checkout), then given up on as an evento dead letter (the subscription's
  `.dead_letter()` mode, told by `saga_fault::fault` whose error it is), which
  `/admin/cluster` lists for a week; the merchant or the shopper re-drives it
  (`Order::InvoicingRequested`, "Take the payment again", paying again). Anything
  untyped is a read of the store that failed, and fails the pass. Calls to outside services inside a pass are bounded:
  VIES is asked once for five seconds (the invoice then carries the buyer's number as
  "not checked", VAT charged), Stripe answers reads in five seconds and writes in
  twenty, or the call counts as no answer.
- **A saga whose step is slow answers off its cursor.** The payments subscription
  queues each request to pay with the node's `Checkouts`
  (`dashboard/src/payments/subscription.rs`) and acknowledges it; the lanes answer up
  to 16 carts at once, a cart's requests in order, and a store fault puts a request
  back for a growing while rather than holding the cursor (#467). A request the
  retries cannot answer is refused by the sweep of unanswered requests at its claim's
  end. The same shape as the mailroom: the cursor only records what is to be done.
- **One stream per tenant for a short list.** The settings a checkout reads whole each
  time (shipping methods, checkout offers) live in one stream with a deterministic id
  (`hash_ids(["offers"])`), capped in size, and are read straight from it: no read
  model, and a change shows at once.
- **A price that changes goes into the lines.** A checkout offer prices one unit of a
  line: the quote splits that line in two (the unit at the offer's price, the rest at
  full price), so `PaymentRequested`, `Placed`, the invoice and the mail carry it
  without a new field. A discount code, by contrast, stays beside the lines at full
  price (`Discounted`).

## Where data lives

```
data/timada.db            the store: every tenant's events (the platform's own in the
                          default tenant ""), the snapshots, the subscription cursors
                          and the consensus journal — what the cluster replicates —
                          and the read-model tables (tenancy_tenants, catalog_products,
                          orders_orders, ...), each row carrying its tenant id, derived
                          from the events and rebuilt from them when emptied; `-wal`
                          and `-log` next to it belong with it
data/media/<id>/          one per tenant: the product pictures, the review photos, the
                          pages' pictures and the mail logo, each as two WebP renditions,
                          400/<image id>.webp and 1200/<image id>.webp
data/shopper-keys/<id>/   one per tenant: each shopper account's, newsletter subscriber's and
                          contact message's key, sealed, at <first character>/<key id> (an
                          empty file once destroyed)
<merchant app>/storefront.db  the shop's replica (`STORE_DB`): subscription cursor,
                          snapshots, product and category rows
```

The store is a Turso database (SQLite's format in a pure-Rust, in-process engine)
opened for several writers at once (`dashboard/src/db.rs`, `open_store`): the node
applies events on the store's own connection, the consensus journal writes on its own,
and a read model in the file is written by its subscription through
`Turso::transaction`. Every write is a `BEGIN CONCURRENT` transaction that runs
alongside the others and is run again should two of them change the same rows, so an
acknowledgement from one of the twenty-odd subscriptions never waits on the journal's
fsync. The pages read the same file through `timada_core::db::Db`, a thin layer over
the store's connections (`fetch_*`, `execute`, `write` for a handler's transaction).

A stream is identified by its tenant, its aggregate type and its id: the same product
id in two tenants is two streams. Tenant-scoped contexts carry the tenant in their
`Command` gateway (`timada_catalog::Command::new(store, tenant_id)`) and name it on
every write, load and read (`.tenant(..)` on evento's builders); the platform contexts
(identity, tenancy) live in the default tenant and keep the plain `Command(store)`. One
subscription per read model follows every tenant's streams and stamps each row with
`event.tenant`, so one query lists a tenant's products while the events stay apart
by construction.

## The runtime (dashboard)

`dashboard/src/cli/serve.rs` wires everything, in this order.

1. **Cluster** (`cluster.rs`). One Accord node per process over the store, opened
   from the `[cluster]` section by evento's host (`evento::cluster::Cluster::builder`,
   with `ClusterConfig::settings()` as its `Settings`): the node, its inbox loop and
   its recovery sweep, over TCP with the `[cluster]` peers (a majority must agree on
   every write) or an in-memory transport alone. Reads, snapshots and
   subscriptions are served from this node's own file. With several nodes a
   single-aggregate read through the store waits for the writes a quorum already
   committed (`linearizable_reads`, a consensus round per read), so a page that reads
   what it just wrote sees it whichever node answers. `cluster::open` also hands out
   the same store read from the node's file as it stands (`LocalReads`, evento's
   `ClusterExecutor::local_reads`; its writes still go through the cluster, and a node
   reads its own writes either way) for the reads that need no such round: every
   subscription, and the mailroom and the checkout lanes they feed, whose handlers
   read what the node applied before handing them the event (a write on a stale read
   is refused for its version, and the write it missed is applied here before the
   refusal, so the retry sees it); every timer (the payments sweeps, the hold
   reminders, the idle carts, the best sellers, the review requests, the newsletter
   sends, the automation runs, the AliExpress sync, the Search Console reads), which acts off read-model rows the node
   derived from that file and writes only at the version it loaded, or a claim of its
   own, so the same refusal holds (the payments and AliExpress services hold no store
   of their own: a shop and its company are read from the store their caller reads,
   the node's file for these and through the cluster for a page); the store API's
   connections; the shop's offers,
   codes and ways to ship on `GET /store/carts/{cart_id}` (the cart itself is the
   shopper's own stream, read through the cluster, and so is a line the node's catalog
   read model cannot sell, which the cart took after reading the store: a product put
   on sale or stock put back a moment ago) and the wait for the answer to a
   request to pay; and, read locally and asked of the cluster while the node does not
   hold what they ask for (`LocalReads::first`), a shopper's request to pay and its
   answer, the order their cart became, that order's parcels and documents (the order
   itself, `GET /store/orders/{order_id}`, is read through the cluster: the storefront
   sends the shopper back to it after their cancellation, whichever node took it), and
   what every request asks first, the session and its user, the
   tenant, a storefront's key, which is asked of the cluster only before it turns the
   request away (a sign-in, a tenant, an invitation accepted, a key issued or a
   suspension lifted a moment ago on another node). A browser that may
   have written a moment ago reads those through the cluster (`reads.rs`: the answer
   to any post, and any redirect, which is how the sign-in and connection callbacks
   end, sets the `timada_wrote` cookie for ten seconds), so the page a form sends it
   back to shows the change. Every finished write is kept on the other nodes until
   the node that missed it has it, so a node that stays down makes the others keep everything, up
   to `cluster.write_backlog` writes, past which this node refuses writes: a page then
   shows that changes are temporarily not accepted (the `writes_paused` code of
   `timada_core::write_refusal`, which the `is_user_facing`/`code` of every context a
   page talks to recognise), the store HTTP endpoints answer 503 with that code, and
   the store API
   carries it as a refusal a storefront shows the same way. One write too few nodes
   held in time, with every node up, is not that: evento writes it again, a fresh
   transaction each time, and one still not taken after its attempts is
   `write_not_taken`, worded as "try again" (503 on the store HTTP endpoints too).
   A node not heard from for
   `cluster.absent_after_secs` (a day by default: the backlog holds days of writes,
   and copying a large store back costs far more than catching up) is therefore
   given up: the others
   tidy up without it, and when it returns they tell it it fell behind. It then
   refuses writes, logs the procedure and marks the store for a copy (the `rejoin`
   file next to the store, written by evento's host); the next `serve` empties the
   store (events, snapshots, cursors; the journal stays), drops and recreates the
   read-model tables (the host's `before_copy` hook, `db::reset_store_read_models`:
   a drop is one schema change where deleting the rows would write every one of
   them to the database's log once more) and opens the node by
   joining, which installs a peer's store page by page (4 MiB at a time) before
   anything is served; then the read-model subscriptions catch up from it, all at
   once (each writes tables of its own), before the node listens. The pictures and
   keys this node keeps are not in the store. Before the read models catch up, it
   copies every key from a peer, a page of a thousand at a time (`GET
   /cluster/keys`, then `GET /cluster/keys/<tenant>?after=<key id>`), as the
   read models open each shopper's data with its key and would otherwise ask the
   peers for each in turn; a peer that fails part of the way leaves the rest to
   the next, and what none hands over is asked for key by key. The pictures'
   subscriptions walk their events again from the start and
   fetch from a peer only what the disk lacks, so a node rebuilt on a new machine
   should get `data/media` copied from a peer (`rsync`) before its first `serve`;
   a picture a node has not got yet is answered 404 with `Cache-Control:
   no-store`, so no cache in front keeps the miss. The
   `rebuild <read-model>…` command (server stopped; `rebuild --list` names them)
   does the same for one read model after a change to its tables or handlers:
   it drops and recreates its tables, forgets the cursors of the subscriptions
   that fill it, and leaves a `catch-up` mark so the next `serve` catches up
   before it listens; on a cluster, one node at a time, the others serving
   meanwhile. The
   `GET /ready` (`readiness.rs`) tells the balancer whether to send traffic here:
   200 while the node takes writes and no read model trails the store by more
   than `monitoring.ready_lag_secs`, 503 otherwise, the body saying how far each
   read model trails: for how long the oldest event it follows and has not applied yet has
   been waiting, asked of the store with the subscription's own filters (a store nobody
   writes to leaves it at zero; a worker that stopped, or whose handler does not return,
   reads as far behind as that event is old). Taking writes means
   that nothing ended the node's part in the cluster and that it hears from most of
   the nodes, itself counted (`cluster::reaches_majority`: a peer counts once it said
   something since this node started, and while it was heard from within 10 seconds);
   a node cut off from the others answers 503 (`out of touch with most nodes`), as no
   write it takes can go through. Until the balancer turns away, such a node still
   gets requests, and a read it must confirm with a majority fails after five seconds
   (evento's `ReadUnconfirmed`, `timada_core::is_read_unconfirmed`). That is the
   read's counterpart of a refused write, and is answered as one
   (`app/unavailable.rs`): 503 with `Retry-After`, as a page saying to try again for
   a browser and alone for anything else, which a storefront takes as the store being
   away (`store_unavailable`); it is logged as a warning, not as a failed request.
   `/ready` has one answer on purpose, not one for reads and one for writes (#727):
   where no node reaches a majority (two regions of three lost), every node answers
   503 and the back-office is away, the pages that only read included. A balancer
   cannot tell that from one region cut off from the two others, and a node ready
   to read alone would keep that region's visitors on a side that falls behind and
   refuses every write while the other side takes orders; left out, the region's
   traffic goes to the nodes that serve. Little is lost by it: a storefront serves
   its catalog from its own copy either way, and what it asks of the dashboard (a
   cart, a checkout, a sign-in) writes. The body says `serving`, `nodes_in_touch`
   and each lag apart, for an operator who wants to tell the cases apart. A
   node back from a
   night away, or one that is catching up after a copy or a `rebuild`, is left
   out until it reads low. `monitoring.metrics_listen` adds an internal port
   with `/metrics` (`metrics.rs`: Prometheus text with the same figures, the
   workers by state, the writes kept for absent nodes, the peers in touch (`timada_peers_in_touch`) and those whose link a
   certificate keeps down (`timada_peers_refused`, which the cluster page says too), the store connections by
   tenant, the size of the store's three files (`timada_store_bytes`), the pages open on the node and how often the read models were waited for on their account, with the waits that ended with one still behind (`timada_live_pages`, `timada_live_waits_total`, `timada_live_waits_late_total`) and evento's counters, every series labelled by node) and `/ready`. The
   `rejoin` command sets the same mark by hand, for a lost store file (delete the
   file first, and run `migrate` after it for `serve` to have a store to start on: an empty journal comes back under the node's own id through evento's
   amnesia fence). A node back before anything was tidied up past it is simply waited
   for again. A journal found to be an older copy of itself is marked the same way,
   journal included. A cluster brought back from one node's copy (`snapshot restore
   --from-one-node`, see *The command line*) is a new cluster: each node restored
   drops the journal that came with the copy at its next start (the `found` file
   next to the store, read by evento's host) and opens over the copy's events, and
   they serve once most of them did. A node that was not given the copy is of
   another cluster than its peers: it refuses writes, `/ready` and `/admin/cluster`
   say so (`of another cluster`, `cluster_founded_apart_total`), and it comes back
   restored the same way or by `rejoin --drop-journal`, which drops its journal
   with its store before the copy from a peer. `/admin/cluster` shows this node (`Cluster::health`): the writes
   it keeps, how each other node stands, whether a copy is needed; `Cluster::watch`
   warns in the log at four fifths of the backlog and whenever a node is given up.
   The members change while the cluster runs (#710): `cluster.founders` says how many of
   `peers` it started with, a node listed after them and started over an empty store waits,
   and an administrator adds it on `/admin/cluster` (`Cluster::add_node`): it copies the
   store, its read models fill from the copy, and it serves. A node that left is removed
   there too (`Cluster::remove_node`), from another node's page; it then answers `/ready`
   with 503 (`removed from the cluster`) and is to be stopped.
2. **Subscriptions** (`serve.rs`, `subscriptions()`). Every subscription the node runs
   is started once on the store and follows every tenant's streams: the platform's
   read models (users, the tenant catalog, the members' history), the tenants' read
   models, this node's copies of the pictures and the
   personal-data keys, the answers the dashboard writes back (payments, invoices),
   the mails it sends (order mails, message notices, newsletter opt-ins),
   the automation runs it starts.
   A handler takes the tenant from `event.tenant` and builds the gateway it writes
   back with from it. Adding a tenant-scoped context means adding one entry there.
3. **Store API** (`store_api.rs`). An evento-remote listener. Each connection opens
   with an API key token, 16 KiB at most, and at most 1024 connections wait to be
   accepted at once; nothing caps the accepted ones (`docs/storefront.md` says what
   a public store API needs in front of it). The resolver loads the key by the token's hash (from the
   node's file, asked of the cluster before a refusal) and serves the connection,
   reading from the node's file, in the key's tenant (`Session::tenant`): every request acts in that
   tenant whatever it names, the events it reads come back as from a store of its own,
   and the subscriber calls are refused (a storefront keeps its cursors locally). Every
   key gets the store wrapped by `read_only_store.rs`, since no scope writes:
   appends refused, snapshot saves dropped, and reads confined to what a storefront
   loads (`store:read`: products, categories, stock, reviews, pages; `store:checkout`
   adds the payment method, shipping, business buyers, discounts, offers, review
   links). Never the carts, the orders or the invoices: the cart and order streams
   are every shopper's cart and every placed order with the addresses they carry, and
   an invoice series (`timada-invoicing/Book`) is every invoice the shop issued with
   its buyer's name, address and e-mail, so a storefront is answered about one at a
   time, by the id it holds, through the dashboard's HTTP side (`store_carts.rs`
   behind `/store/carts/*` and `/store/orders/{order_id}`, authenticated with the
   same key, which must allow `store:checkout`): its cart priced, the items it adds,
   the code it enters, its request to pay and the answer, the order its cart became,
   an order it remembers, its shopper cancelling it while its goods are not bought from
   the supplier yet (`/store/orders/{order_id}/cancel`), and that order's invoice and
   credit notes (`/store/orders/{order_id}/documents`, which the storefront draws as PDF
   itself), where its parcels are (`/store/orders/{order_id}/parcels`), and what the
   holder of the link a parcel's mail carries may see of it
   (`/store/orders/{order_id}/tracking?key=`, 404 unless the key is the order's).
   An id the tenant has no cart or order under, another tenant's included, is 404.
   A cart starts with its first item, checked first and written in one go, so an item
   refused leaves nothing; each key, and each visitor at a shop (`X-Shopper-IP`), starts
   only so many within `[store]`'s window (`carts_per_key`, `carts_per_ip`; 429
   `too_many_carts`). A cart nobody touched for `[carts] idle_days`, with no payment
   open, none on its way back and no request to pay unanswered, is dropped
   (`Cart::Expired`, `idle_carts.rs`: each node on a timer, its own part of the carts
   among the nodes up): every command and reader then finds no such cart, a storefront
   starts another, and its row leaves `orders_carts`; its events stay in the store.
   What a shopper does is therefore written by the dashboard in the key's tenant, and
   a storefront's connection never appends: a read naming any other stream of the
   tenant, a shopper's sign-in challenge say, fails, and so does every write. Scopes are strings recorded with
   `ApiKey::Created` and replaced whole by `ApiKey::Scoped`. Revoking the key or
   changing its scopes ends its connections; suspending the tenant, or asking for
   its deletion, ends every
   connection of the tenant, and reconnects are refused. Each node holds its own
   connections and checks a key only when one opens, so this happens on every
   node: the page that took the request ends its node's at once, and every node
   runs `store_api::closing_subscription` for the others. It starts before the
   store API takes a connection, reads from the head of the store with its cursor
   in memory, and claims nothing. An event written before it started (less a
   margin for the clocks) is already in every connection's key, so it is skipped:
   right after the whole cluster restarts, the store may not know its head yet,
   and the subscription then reads from the beginning.
4. **Payments** (`payments/`). Each tenant connects its own Stripe account on
   `/t/{slug}/payments`; the secret key and the webhook signing secret are recorded
   in the tenant's platform events sealed with AES-256-GCM (`seal.rs`) under the
   operator's `[secrets] key` (no section, no payments), bound to the tenant: every
   sealed secret names its owner (the tenant, the company, the key's tenant and id,
   the webhook step) as authenticated data, so bytes copied into another owner's
   events open nothing. A storefront asks to pay through
   `POST /store/carts/{cart_id}/checkout`, which writes `Cart::CheckoutRequested`
   and waits for the answer; the subscription `timada-dashboard/payments`, on the
   node that claims the request first (`Cart::CheckoutClaimed`, written at the version
   read; the other nodes leave it alone, and the claimant goes on after an error or a
   restart), holds the goods and the code, prices the cart from the store, opens a
   PaymentIntent with the tenant's key, held only with every method that can hold (manual
   capture asked method by method; the others take the money at once; the request id is
   the idempotency key, so a retry opens the same payment, and Stripe still opening it
   (409) is asked again) and records it (`Cart::PaymentRequested`, with the supplier that
   buys some of its goods once the order is placed, if any) or the refusal, which alone
   gives the holds back. The shopper
   confirms with Stripe's card form, which holds the money; Stripe calls
   `POST /stripe/webhooks/{tenant_id}`, any node, which checks the signature, reads the
   payment back from Stripe and acts on its state (`payments/webhook.rs`): held, the
   order is placed (`place_order`, status `Authorized`); taken, it is recorded; dropped
   (the week a card holds money ran out), the order is cancelled, unless the supplier may
   have it (its fence written, no cancellation asked): the hold is then recorded gone
   and the order left open for the merchant. A second payment of a
   cart, and one confirmed after the checkout's holds lapsed and went to someone else,
   are given back, nothing taken: the cart records that the payment goes back and why
   (`Cart::PaymentReturnRequested`) before Stripe is asked, and that it went
   (`Cart::PaymentReturned`) after, only what Stripe has not refunded yet being refunded
   (a refusal for good settles it too, `Cart::PaymentReturnRefused`, shown on the order
   for the merchant to settle in Stripe; the refund it went back by is followed to its
   end like an order's, `Cart::PaymentReturnAwaited`, `PaymentReturnConfirmed`,
   `PaymentReturnFailed`, the last listed on the orders page and mailed to the
   merchants), and money Stripe took for an order cancelled
   meanwhile goes back through the order (`Order::RefundRequested`, then Stripe,
   `Refunded`). The money is taken
   (`payments/settle.rs`) once the order asks for it (`Order::CaptureRequested`): at
   once by the subscription `timada-dashboard/order-payments` when the shop holds every
   good, by the same once AliExpress took the order, or by the merchant; Stripe's answer is
   `Order::Paid` (the invoice follows) or `Order::CaptureFailed`. Anything irreversible
   (taking the money, giving it back, ordering from the supplier) is first written on the
   order at the version read, so two of them never cross: a pending capture holds off a
   cancellation and the other way round. Cancelling writes `Order::CancellationRequested`,
   then gives the hold back (`PaymentReleased` with `Cancelled`), or refunds the money
   taken first (`Order::RefundRequested`, the idempotency key, then Stripe, `Refunded`,
   `Cancelled`); `charge.refunded` reconciles refunds Stripe holds that the order does not
   know, and with `refund.updated` and `refund.failed` brings each in step with how Stripe
   says it stands (`RefundAwaited` while a bank transfer travels, `RefundConfirmed`,
   `RefundFailed`, which the merchants are mailed about: `refund_failures`; a refund made
   again in Stripe of the money of a failed one is `RefundMadeGood`, that one made good
   and no refund of its own, unless a member says it was for something else:
   `RefundToldApart`; one who sent the money another way says so: `RefundPaidBack`). No subscription handler fails on a Stripe answer, but for the checkout's 409
   (Stripe still opening the payment under the same key), which it asks again in a
   moment: what Stripe could not be asked at once (a capture, a cancellation, a refund, a
   payment to give back) is settled by the sweep `payments/pending.rs` a minute later,
   and a request to pay nobody answered is refused by `payments/unanswered.rs`. A card
   form left open past the checkout's holds is closed by `payments/lapsed.rs`, which
   also stands in for a webhook that never came: a payment it finds confirmed, its money
   held, or taken at once by a method that cannot hold it, is brought in step as the
   webhook would have (the order placed, or the money given back). All of it
   needs the tenant's keys, so stopping payments (`Tenant::PaymentsStopped`) stops new
   checkouts at once but keeps the keys, sealed, until the merchant forgets them
   (`Tenant::PaymentsForgotten`): never before the stop is eight days old (past a card's
   longest hold) nor while the orders read model shows anything held or owed, and no
   sweep forgets them on a read model's word. Saving keys again takes payments again. Setting it up and testing it locally: `docs/payments.md`.
5. **Shop mail** (`shop_mail.rs`). A merchant sets up SMTP servers of its own on
   `/t/{slug}/mail` (up to ten) and picks one for each kind of mail
   (`MailServersPicked`). The shop's mails to its shoppers (order mails, review
   requests, sign-in codes) go out through the server picked for them, and
   through the platform's `[mail]` server under the shop's name when none is
   (`ShopMail::sender_of`). Saving a server sends a test mail first. The passwords
   are recorded in the tenant's platform events (`MailServerAdded`/`Changed`)
   sealed under `[secrets] key`; secrets never enter the tenant store, which
   replicates to storefronts. Hosts on this machine or a private network are refused
   unless `mail.allow_private_hosts` is set, and the transport dials the addresses
   that check resolved, in turn, rather than the name (TLS still verifies the name),
   looking the name up again every few minutes, so a name that later answers a
   private address (DNS rebinding) gets nowhere. Account codes and invitations always go
   through the platform's server; newsletter campaigns, automated mails and their
   test mails never do, they go through the server picked for marketing only
   (`ShopMail::marketing_sender_of`). Each shop mail may be worded per language: the
   shopper's language comes from the storefront (the address's in a shop read in
   several languages, else the browser's `Accept-Language`) and is kept on
   the order (`LanguageGiven`/`LanguageSet`). Details: `docs/mail.md`.
6. **Authorisation** (`authz.rs`). Casbin RBAC with the tenant as domain and its custom
   roles as roles. Policies are not loaded at startup: every tenant-scoped request loads
   the tenant's strict state, whose version says which events it reflects, and the
   enforcer re-syncs a tenant's rules when a newer state comes along. Owners bypass.
   `manage` on a resource implies `read`. Shaping the roles and moving members between
   them is for owners alone, whatever a role grants (a member who could edit roles
   could widen their own); `members:manage` invites and removes members, with a role
   no wider than its holder's.
7. **Auth glue** (`auth/`). The web side of the identity context: OIDC discovery and
   token exchange, WebAuthn ceremonies, mailed one-time codes, the private cookies that
   carry a sign-in attempt between steps, and the session cookie. Above the users is
   the root account, which the configuration defines (`[auth.root]`: an address and a
   password's hash, from `timada-dashboard hash-password`) and no page changes. The
   login form signs it in on that pair alone, with no mailed code, so it gets in while
   no mail leaves; its stream (`ROOT_USER_ID`, written at its first sign-in) never
   holds the password, and it takes no passkey or provider. A session of root records
   the seal it was opened under (`Session::OpenedAsRoot`, a keyed mark of the
   configured address and hash, `RootAccount::seal`), and `resolve_session` refuses one
   whose seal the configuration no longer makes: changing root's address or password
   ends the sessions opened before, with nothing written. Registering makes nobody
   an administrator: root makes and unmakes them and deletes them, administrators
   delete members, nobody demotes, deletes or signs out root, and a tenant counts root
   as an owner without a seat (`TenantState::is_owner`). Anyone creates an account
   from the login page unless the configuration closes sign-up (`[auth] signup =
   "invitation"`): then the register form, the mailed code that proves a new address
   and a provider's first sign-in all create nothing (`signup_closed`), and root's
   invitation is the only way in. Root has a link mailed to an address from the page
   of users (`AccountInvitation`, mailed by its own saga through the mailroom like a
   shop's invitation, the token derived from a nonce under `auth.secret_key`, valid
   seven days), and `/auth/invitation/{token}` creates the account of that address and
   no other: with a password, the link itself being the proof of the address, or
   through a provider that says it verified that same address
   (`invitation_other_address` otherwise, the link kept). Marking the invitation
   accepted, at the version read, is the link's one use (`Admission` is what the
   domain is told lets a callback create an account). An invitation to a shop then
   lets an existing account in and creates none. Root invites whether sign-up is
   open or closed. A password sign-in
   is counted before the password is looked at, per browser address and per account
   (`[auth] login_attempts_per_ip`, `login_attempts_per_email`, `login_window_secs`;
   `too_many_logins` past them), so a password cannot be guessed by trying. Like every
   limit here (`rate_limit.rs`), it holds across the cluster: each node keeps the passes
   it let through and, before letting one more through, asks the other nodes for theirs
   (`POST /cluster/limits` on their `cluster.web_peers` address, the keys hashed). A node that does not answer within two seconds counts for nothing,
   and two nodes deciding at the same moment may each let the last pass through, so the
   limit holds to within a moment's requests.
8. **Pages** (`app/`). The topcoat router; the module tree is the URL tree.
   `/auth/*` (sign in, the account page, passkeys, e-mail, password, sessions),
   `/tenants/new` and `/t/{slug}` (members, roles, API keys, products, categories,
   orders, open carts, customers, discounts, checkout offers, shipping, reviews,
   messages, newsletter, automations, pages, payments, invoicing and the invoices,
   mail, AliExpress, the Google account and what Search Console says of the shop's
   site, the shop's name and time zone), `/companies` and
   `/companies/{id}` (the legal entities the shops sell as, their AliExpress buyer
   account), `/research` and `/research/{id}` (a user's niche studies, see *Niche
   studies*), `/aliexpress` (the platform app's callback), `/google/callback` (where Google
   sends a member back, see `docs/google.md`), `/stripe/webhooks/{tenant_id}`,
   `/store/reviews` and `/store/reviews/revise` (a storefront handing in a review, see
   *Reviews*), `/store/shoppers/*` (a storefront signing its shoppers in, see *Shopper
   accounts*), `/store/contact` (a storefront handing in a message from its contact
   form, see *Support messages*), `/store/newsletter/*` (sign-ups and their links, see
   *Newsletter*), `/store/automations/opt-out` (a customer declining a shop's
   automated mails), `/store/build` (a storefront saying which build it runs, when it
   starts and every few minutes after: `docs/launch.md`, *When a new storefront is deployed*), `/invitations/{token}` (joining a shop), `/auth/invitation/{token}`
   (creating an account root invited),
   `/admin/*` (users and root's invitations, tenants, companies, this node's cluster
   view). `ui/` holds the
   shared furniture: the chrome, the page helpers, the theme, the icons.
9. **The nodes' port** (`peer_port/`). What the nodes ask of each other besides the store,
   on a port they keep for it (`cluster.web_listen`, reached at the address
   `cluster.web_peers` gives each node): `/cluster/media/*` (a picture copied to a node
   before it is recorded, or fetched by a node that lacks it), `/cluster/keys/*` (the
   same for the personal-data keys) and `/cluster/limits` (what a node let through
   the limits). The public port serves none of it, so no request from outside the
   cluster reaches these routes. Both of the nodes' ports are mutual TLS with one
   certificate a node (`[cluster.tls]`: the authority, the node's certificate, its key),
   required with more than one node: on the store's, evento's host lets a node in as
   the node its certificate names; on this one, a connection whose certificate, issued
   by the authority, names no member as the store's port dials it ends at the handshake
   (`Members`), so a node removed is refused from its next connection on and a node
   added is let in once the cluster has its address. The certificate is read once (`cluster::node_tls`) and
   given to the node, which reads its files again every few seconds: a renewal reaches
   both ports and the requests this node makes, with no restart. A link a certificate
   keeps down is said on the cluster page and in `timada_peers_refused`, not taken for
   a node away. No secret travels between the nodes.

Shutdown ends the responses the open pages listen on, stops the HTTP server, then the store API, the nodes' port, the sweeps, the
subscriptions, the node and finally the pools.

### Deleting a shop

An owner asks from the shop's home, an administrator from the tenant's admin
page, each typing the shop's name. The request (`Tenant::DeletionRequested`)
takes the shop offline at once, exactly as a suspension does: every gate that
asked `is_suspended` asks `TenantState::is_offline`, so its pages are read-only,
its storefronts are disconnected and no job sells, sends or reads for it. Thirty
days later (`DELETION_DELAY_SECS`) `shop_deletion::DueDeletions`, a timer each
node runs for its part of the shops, finds the request due in
`tenancy_tenants.delete_at` and writes `Tenant::Deleted`. Until then an owner
takes the request back (`DeletionCancelled`); one an administrator made, only an
administrator does.

What the tenancy context cannot see, the host tells it, as it tells it who is an
administrator. `shop_deletion::standing` reads the other contexts' read models:
the request is refused while an order is not shipped, money is held or owed, a
parcel is on its way, an import runs or an order is with AliExpress (the page
lists what), and a shop with no order, no customer and nothing published is
deleted in the same commit as its request.

A deleted tenant keeps its stream, and `Command::load_tenant` answers `None` for
it: to every page, key and job it is a tenant that never was, with no gate to
add. `load_tenant_any` is for whoever acts on the deletion. The read model drops
its rows (tenant, members and their history, invitations, keys) and writes none
back for an invitation or a key heard of later. Its address is not released:
`claim_slug` hands a deleted tenant's slug to those who owned it for thirty days
(`DELETED_SLUG_KEEP_SECS`), then to anyone.

`Tenant::Deleted` is what erases. The events of a deleted shop stay in the
store, as every event does; what makes them readable or shows them goes, on
every node, since every node holds a copy of it. `shop_erasure` is a per-node
subscription that, for each tenant deleted:

- destroys every data key of the tenant (`KeyVault::destroy_all`): the personal
  data of its customers, of who wrote to it and of its subscribers was sealed
  under them, and tombstones keep a peer from handing a key back;
- deletes its rows from every table that has a `tenant_id` column, read models
  and the node's own alike, as `sqlite_schema` lists them (`db::forget_tenant`),
  all but `KEPT_OF_A_DELETED_TENANT`: its invoices, which the company keeps by
  law, and the studies of a user;
- removes its pictures (`Media::remove_all_of`).

Rows are erased a second time a minute later, for what a read model a moment
behind wrote in between. A read model rebuilt from the log writes a deleted
shop's rows again: `rebuild_read_model` forgets the erasure's cursor with the
read model's own, and a node that copied its store starts every cursor anew, so
the erasure follows the rebuild. What was never sealed stays in the log, unread:
the catalog, the pages, the settings and the sealed credentials.

What the shop was allowed elsewhere is withdrawn by a saga of its own,
`shop_withdrawal` (#935), once for the work group and not on every node as the
erasure is: the campaigns timada made in the shop's Google Ads account are paused
when the deletion is asked, and the grant of its Google account is withdrawn at
Google when the shop is deleted, unless another shop holds one of the same
account (`docs/google.md`). Nothing else was granted to the platform for the
shop: the AliExpress account is the company's and stays with it, and the payment
provider's keys and Meta's token were pasted by the merchant, who deletes them
where they made them; timada registers nothing there.

## One write, end to end

A member renames a product on `/t/{slug}/products/{id}`:

1. The page handler loads the session, the tenant state and the enforcer's answer for
   `products:manage`.
2. `timada_catalog::Command::new(store, tenant_id)` is the catalog gateway in the
   tenant's streams.
3. `rename_product` loads the product's write-side state in that tenant, checks the
   invariants, claims the slug of the new name at the product's version and commits
   `Renamed { name, slug, renamed_by }` at that version. The old slug is free to the
   next claim at once; the subscription `timada-catalog/releases` frees its entry.
4. The commit goes through the Accord node and lands in `data/timada.db`, in the
   tenant's stream of that product.
5. The `catalog` subscription writes the new name and slug into `catalog_products`, under the
   event's tenant; the next page load shows it, and a page already open on the
   products shows it without one (see *Pages that follow changes*). The
   same subscription follows the `Category` streams into `catalog_categories`, and
   rewrites a product's rows in `catalog_product_categories` whenever it is filed
   under a category or leaves one.
6. Every storefront connected to that tenant through the store API is notified at
   once; its `storefront/catalog` subscription updates the local `storefront_products`
   row.

## Pages that follow changes

A page reads the read models, which trail the store by a moment, and much of what
it shows is done off the page: an import, a mail, an invoice, a read of Google.
So a page says which parts of the platform its content shows, and is told when
one of them changed (`live.rs`, `app/ui/live.js`).

- **One subscription per node** (`live::subscription`) hears every event, whichever
  node took the write. It keeps its cursor in memory, from the head of the store,
  and writes nothing. Its handlers are built from `events.lock`, one per aggregate
  type, so a new aggregate is followed without a line here. There is never a
  subscription per open page: each is its own reader of the store, and every write
  would wake every page's.
- **A topic is a kind of stream**: the event's aggregate type without the platform's
  prefix (`timada-orders/Order` is `orders/Order`). A page asks for a context
  (`orders`, every stream of it) or for one kind (`orders/Order`): the page of a
  product, which only shows whether it was ever ordered, is not read again for every
  cart of the shop.
- **A change is a topic and whose the stream is.** A shop's streams are in its
  tenant. A stream of no shop says whose it is in its first event, which is read
  once and remembered (`live::owner_of`): a tenant is its shop's and the user's who
  made it; an invitation, a key, what is read of Google, its shop's; a study, a
  day's spend, a user's agent keys, their user's. One that does not say (the
  accounts and their sessions, the companies) is nobody's.
- **Told once the read models show it.** The read models get the event at the same
  moment and take a while over it, so a page told at once would read what it
  already shows. A change waits until every read model running on the node has
  nothing left to handle (`Worker::caught_up`, asked of each one still behind every
  50 ms), two seconds at most; told then all the same, and again every two seconds
  until they have caught up, a minute at most. Only a change some page open on
  the node is told of has them asked: what is written to a shop nobody has a page of
  open, or under a topic no open page shows, is heard and nothing more (the hub
  keeps what each open response asked for). `/metrics` gives the rounds, the
  questions and the time they took. Whoever waits for the read models (a round of changes, a
  response that opens, a page asking for itself again) does not ask them itself:
  they are asked in one place, once for all who wait and ten times a second at
  most (`Hub::look`), so what a node spends on it does not grow with its open
  pages.
- **The response** (`GET /live` and `GET /t/{slug}/live`, `?topics=`) is server-sent
  events from one channel all the node's open pages share. A shop's page is told of
  that shop's streams and no other's. A page of no shop is told of the user's own
  and of their shops'; an administrator's, whose pages show every tenant, user and
  study, of everything, nobody's streams included. The event carries the topic and
  nothing else: the page then asks for itself again, with the member's own
  permissions.
- **With several nodes** the node a page listens on is not the one that answers
  when it asks for itself again, and that one may be a moment behind. Each event
  told carries, as its id, the stamp of the newest event the telling node has
  heard; the page hands it back (`Timada-Told-After`), and the node that answers
  waits until it has heard as much and its read models have nothing left to handle
  (`Hub::shown_after`, three seconds at most) before it renders.
- **A page that loads right after a change** may be rendered before the read models
  show it and start listening after it was told. A response opened within ten
  seconds of a change its page asked for waits for the read models, then tells the
  page to read everything again.
- **In the page**, `Shell::follows("orders invoicing")` marks the content `data-follows`
  with its topics (a page whose content a load would lose, a key shown once, marks
  only its list). On an event the script fetches the page's own address, at most
  once a second, and puts in place what differs in the marked parts: a part built
  the same way keeps its nodes and takes the new texts and attributes, one built
  differently is replaced. A part with a field the user changed or is typing in is
  left alone until they leave it (`data-follows-held`). A tab in the background holds
  no connection and reads the page again when it is looked at. Without the script
  the page stays as it loaded.
- **On shutdown** the responses are ended first (`Hub::close`): they never finish by
  themselves, and each would hold the node for the whole grace period.
- **Behind a proxy** such a response must be let to last. One that bounds how long
  a whole response may take cuts it at that bound, and the page connects again a
  few seconds later and reads itself once more, for nothing: Envoy does at 15
  seconds unless the route says otherwise, so the chart's `HTTPRoute` takes the
  bound off the paths that end in `/live`. A bound on a response that stays
  silent is no trouble: the nodes write a comment every 15 seconds.

A storefront's pages are not told this way: a visitor loads a page later. Two are,
for the shopper who waits: the page Stripe sends them back to, and their order's
page, for its invoice and then each step of its parcels. The storefront keeps a
response of the dashboard open for each (`GET /store/carts/{cart_id}/live`,
`GET /store/orders/{order_id}/live`, with its key) and passes it on to the page.
The page was drawn with a mark (where the order stands, how many documents it has,
how far its parcels are: `timada_orders::order_mark`, `cart_mark`), which goes
along; the dashboard reads that one order's mark again (`live::marks`) each time
one of the streams it is read from (the order, its parcels, its invoice and credit
notes; the cart and its order) is written to in the node's own file, and writes an
event when it is another, at once if it already is. So a shopper is told of their
own order and never that another moved. This response is woken by the store's
write signal, not by the subscription the dashboard's pages are told from: a
subscription is handed an event a second after it was written (once no earlier one
can still arrive), and the mark is read from the store, not from a read model that
would have to catch up.

## What a product varies by

A product that comes in several colours or sizes declares its *options* and then one
*variant* per combination, each with its own price and optionally the merchant's own
code. The options settle first: once variants exist they cannot change, because a
variant names a value for every option exactly once and that has to stay true. A
product with variants is published without a price of its own, and what a listing
shows is the range across them. Every price on one product is in one currency, so a
range always means something.

An option can be *hidden* from shoppers at one of its values (`OptionHidden`), which
can change at any time, like labels: an imported product may vary by where it ships
from, and the merchant picks that instead of the shopper. Only the variants taking the
value are on sale (`ProductState::sold_variants`). The others stay as they are, so an
import still finds them, but a cart refuses them and every shopper-facing number leaves
them out: the price range, the stock summary, the storefront's rows and filters. A
line's label leaves the option out too, and a shop's copy of the product does not know
it exists. The value must leave something on sale; with every option hidden, that is
one variant, which the shop sells with nothing to pick.

Codes are unique across a tenant through the same index-aggregate pattern as slugs
(`timada-catalog/ProductSku`), compared without regard to case. A variant that goes,
one whose code changes, and an archived product, give their codes back.

A product also carries what a shopping feed and search engines ask of it, set on the
"Shopping feed" tab of its page (`command/feed.rs`): who makes it and the numbers it is
known under (`Identified`: brand, GTIN, part number, or that it truly has none; a
variant has its own numbers, `VariantIdentified`), where a feed files it (`Classified`:
Google's product category, age group, gender), what each option is to a feed
(`OptionKindSet`: a colour, a size, a material or a pattern, one option a kind), five
free labels for ad campaigns (`FeedLabelsSet`, which the products list sets on a page
of products at once) and whether a machine wrote its name or its description
(`AiWritingDeclared`). A GTIN is checked by its last digit. The storefront's copy takes
the brand, the numbers and the option kinds, for its structured data; the rest is for
the feed alone.

**A price reduction.** A product sold as is, and each variant, may carry the price its
reduction is announced against (`CompareAtSet`, `VariantCompareAtSet`): the storefront
strikes it through beside the price, its structured data gives it as a
`StrikethroughPrice`, and the feed sends it as `price` with what a shopper pays as
`sale_price`. French law (article L. 112-1-1 of the consumer code, from directive (EU)
2019/2161) measures a reduction from the lowest price of the thirty days before it, so
the command does: the write model keeps a `PriceTrail` per thing, the prices it was *on
sale* at (a draft's price leaves no trace, time unpublished is a gap), no further back
than thirty days before the current one, and `set_compare_at` refuses anything above the
lowest of them, and any comparison at all for a thing on sale at one price only. Later
price changes are folded, not checked again: a further cut keeps the comparison (the
reduction goes on from the same price), and a price that catches up with it drops it for
good, since a later cut would be another reduction measured from other prices.

**The shopping feed.** A shop publishes its products for Google Merchant Center at
`GET /feeds/{token}/google` on the dashboard, with no session: the address is the key.
`timada-catalog/Feed` (one stream per tenant store) holds the token, 32 random bytes;
opening the feed again moves it to a new one and the old address stops answering, and
`catalog_feeds` maps a token to its tenant. The token is kept as it is, not hashed: the
merchant reads the address again whenever Merchant Center asks for it, and what it
guards is what the storefront shows anyway.

The feed is written from the catalog's read model. `catalog_feed_products` holds one
row per product a feed carries (published, priced, and not taken out with
`FeedListingSet`), as JSON with everything a feed says of it, hidden options and
variants off sale already left out. Stock moves too often to be copied there: a page of
rows reads `catalog_stock` over its own range of ids. `timada_catalog::write_feed_items`
turns a row into Merchant Center's XML, one item per variant on sale grouped by
`item_group_id`; the rows know nothing of their readers (`FeedReader`).
The dashboard (`feed.rs`) adds what only it knows (the storefront's address, the
delivery methods, where pictures are served from) and sends the XML 200 products at a
time behind the response, so a large shop is never held in memory; a read that fails
breaks the response off instead of ending it early.

A shop read in several languages has a feed per country and language it sells in, at
`/feeds/{token}/{country}-{language}/google` (and `/meta`, `/tiktok`): the countries are
the ones its shipping methods name, the languages the ones of its Languages page
(`feed::markets_of`), and the Shopping feed page lists them. The address without a
market stays the whole shop's, in its main language. A market's feed (`feed::in_market`)
keeps that country's delivery prices alone and, in a language other than the main one,
words each product as its translation does (name, description), its variants by the
shop's word list, and links it at its address in that language (`/en/…`, each part of
the path the slug of that language). The catalog's read model keeps what that takes
(`catalog_translations`, `catalog_words`), so a feed reads no stream. A product with no
translation is listed as the main language says it, as the storefront reads it. A
country the shop prices apart (`docs/markets.md`) is listed at its own prices, in its
currency (`FeedProduct::priced_in`), a product with no price there left out; every
other country's feed lists the shop's own prices, and each feed's links say which
prices its pages show (`FeedLinks`). The reviews feed has one address: its format
names no market.

What the feed does with the data:

- an item links to the product's default address under the storefront's (under its
  main category, `CategoryPaths::product`; `/p/{slug}` filed nowhere), and to `?v={variant id}`
  for a variant; a shop that has not set the address has no feed (404);
- pictures are the 1200 px renditions (Merchant Center refuses small ones), the
  variant's own first, ten more at most;
- `availability` is `out_of_stock` for a counted thing with none left;
- a title or a description a machine wrote goes in `structured_title` /
  `structured_description` with `trained_algorithmic_media`, not in the plain
  attribute; in a feed of another language, a translated text is declared as
  its translation says, a text left to the main language as the product says;
- a product said to have no identifier sends `identifier_exists` `no`; otherwise a
  variant without GTIN nor part number sends its own code as `mpn` when the product
  has a brand;
- each delivery method gives a `shipping` price per country it names, free from its
  threshold, with the delivery time (the product's, else the shop's) as transit days.
  A method that ships everywhere names no country, and a feed needs one: it is left to
  the account's delivery settings in Merchant Center.

The storefront writes the same delivery prices, and the shop's return terms, on its
offers' structured data (`shippingDetails`, `hasMerchantReturnPolicy`). The return
terms are `timada-orders/ReturnPolicy`, one stream per tenant store: a window in days
and who pays for the way back, set under Shipping in the back office. Its storefront
copies both streams (`storefront_shipping_methods`, `storefront_return_policy`); see
`docs/storefront.md`.

**The other readers.** The same token answers three more addresses, opened, moved and
closed with the first:

- `GET /feeds/{token}/meta`, for a Meta catalogue (catalogue ads, retargeting), and
  `GET /feeds/{token}/tiktok`, for a TikTok catalogue: the same items in the same XML,
  worded for their reader. `availability` reads `in stock` / `out of stock`; a product
  without a brand gives the shop's name, since both refuse an item without one; the
  structured titles and `identifier_exists` are Merchant Center's own and left out.
  Meta takes the delivery prices as one text (`FR::Colissimo:4.90 EUR`); TikTok's are
  set on the catalogue. TikTok names an item's id `sku_id`, written beside `id`.
- `GET /feeds/{token}/google-reviews`: the shop's published reviews as Google's product
  reviews feed (schema 2.4), so Shopping listings show their stars
  (`timada_reviews::write_google_review`). Whole each time, read 200 reviews at a time
  off the table's key; each review names its product's page, GTINs, part numbers, brand
  and the ids of its items in the shopping feed. A review of a product the shopping
  feed does not carry is left out. `GET /feeds/{token}/{market}/google-reviews` is
  the same feed for one country and language (`gb-en`): every review of the shop, each
  product at the page that country's shopping feed gives for it (its address in the
  language, under the country's own address or naming the country).

An item's id is the variant's, or the product's when it is sold as is. The storefront's
Google tag and Meta pixel, and the sale the dashboard sends to Meta, name what was seen
and bought by the same ids, so an ad platform matches them to its catalogue.

A product leaves the catalog one of two ways. `Archived` is final and keeps it on
record: no more edits, its slug and codes free again, its row still listed as
archived. `Deleted` is for a product nobody ever ordered: it is archived and, on
top, every read model drops its rows and the host deletes its pictures' files, as if
it had never been. The catalog cannot see the orders, so the dashboard checks the
orders read model (`orders_order_products`, one row per product each order holds)
before it deletes; a product once ordered can only be archived.

## Stock

A shop may count what it holds of a product without variants, or of each variant.
Each counted thing has streams of its own (`timada-catalog/StockItem`, deterministic
id from the product, the variant and a generation number), so a product's stream
stays short however often it sells. A thing without a stream, or untracked, sells
without limit: counting is opt-in.

A thing's stock is written in generations of at most `STOCK_CHUNK` (1000) events,
because every checkout writes to it and a stream has 65 535 versions: a thing that
sold well would otherwise stop selling after some thirty thousand checkouts.
`timada-catalog/StockPointer` (one stream per thing) names the current generation.
The writer that finds a generation full opens the next one with `Opened`, carrying
what is on hand, the holds not lapsed and the last `RECENT_ORDERS` (256) orders,
then rolls the pointer and tries its write again. Nothing is ever appended to a full
generation (every writer checks the version it read against the cap), so every
writer that opens the next one carries the same state and the first to write it
wins; the pointer's own stream grows by one event per roll. What a paid order took
is also written to a stream of the order's own (`timada-catalog/StockTake`), once
the stock streams are: that is what makes taking, and giving back on cancellation,
happen once however often the order is delivered, long after the generations forgot
it. The read models key stock by product and variant, never by stream id, so a roll
changes nothing they show. Capped discount codes keep their uses the same way
(`timada-discounts/DiscountUsage` in generations of `USAGE_CHUNK` events, with a
`DiscountUsagePointer`; `Opened` carries the live reservations, the count of spent
uses and the last `RECENT_USES` orders).

Stock is held the way a capped discount code is:

- Adding to a cart, or raising a line, is refused (`out_of_stock`) when less is left
  than the cart wants. What other checkouts hold counts, the cart's own hold does not.
- When the shopper asks to pay, the dashboard reserves the cart's lines with an
  optimistic write on each stream before opening the payment. Two checkouts never take
  the last one twice. A refused or failed payment releases the hold; an abandoned one
  lapses after `RESERVATION_SECS` (its expiry is read, never scheduled).
- The order consumes the hold once placed, its money held (subscription
  `timada-orders/stock-usage`), and a cancelled order puts its quantity back. Both are
  idempotent per order.

The read models (`catalog_stock`, `storefront_stock`, and the `stock_state` /
`stock_json` / `in_stock` columns of the product rows) carry what is on the shelf,
worked out when the stock or the product changes. They leave holds out, since a hold
lapses without an event: a page may say "in stock" while the last one waits for
another shopper's payment, and the cart then refuses it. A stock event that leaves
the shelf as the rows have it (a hold, its release) writes nothing, and a count that
moves while the thing stays counted and neither runs out nor comes back writes its
own number without loading the product (#472): the product is replayed only when the
summary may change.

## Costs and margins

What a sale leaves is worked out from three things the merchant says, none of which a
shopper or a storefront is ever told:

- **What a thing costs the shop.** `timada-catalog/ProductCost`, one stream per
  product (deterministic id from the product's): the cost of one of a product sold as
  is, the cost of one of each variant, and what sending and importing one cost when
  they are not the shop's usual. It is not the product's own stream on purpose: a
  storefront's key reads `Product` (`read_only_store.rs`), and what a shop pays its
  supplier is not a storefront's to read; and a supplier whose cost moves every week
  fills this stream, not the product's 65 535 versions. A cost is set on the product's
  **Cost & margin** tab, on the ticked rows of the products list, or by AliExpress:
  an import, an added combination and every read that finds another cost write it
  (`cost_linked` in `crates/aliexpress/src/apply.rs`), a cost within the price
  tolerance of the catalog's being left alone. A cost typed by hand on a linked
  product lasts until the supplier's next move.
- **What a sale costs beyond the goods.** `timada-catalog/SaleCosts`, one stream per
  shop (the **Costs** page): sending a parcel, the border's charge for each kind of
  item, the fixed costs a sale carries, and the payment provider's share and fee, in
  one currency. The same stream says how margins are graded (`MarginTiers`: from which
  share of the price a margin is medium and high) and which of the feed's five labels
  carries the tier.
- **The VAT in a price**, which the catalog does not know: whoever asks gives the rate,
  and every reader of a margin takes it from `crate::margins::PriceVat` (the feed's
  labels, the launch path, the product tab, the proposals, the MCP tools). It follows
  where the shop sells, which its shipping methods say (`Sells`), as they do for its
  feeds and campaigns: none for a shop whose methods name countries outside the EU VAT
  area only (every sale is an export), else the rate of a sale at home
  (`timada_invoicing::tax::home_rate_bps`, France's for the product's kind of goods, or
  none for an exempt seller). A shop that ships on both sides, or anywhere (a method
  that names no country, or no method), is read at home, and the product tab and
  `get_product` say so. One place outside the EU has its VAT held (#969): a shop
  whose methods name Great Britain only, of a company registered for the United
  Kingdom's VAT, is read with that VAT (a parcel worth 135 £ or less), and a
  country's own feed grades its margins with the VAT of a sale in that country
  (`PriceVat::rate_in`). An order's own VAT follows its address, not this rule: a
  sale to Great Britain keeps the United Kingdom's VAT it is expected to carry with
  its costs, so the sales report, the profit after ads and the break-even return of
  the country's campaign take it out. And one kind of goods is read apart (#1073):
  those a company registered with the Import One-Stop Shop sends into the EU from
  outside it (`ProductCosts::leaves_from_outside`: a supplier's item unless a read
  found it shipped from inside the EU, the shop's own once the merchant ticked it on
  the product's costs) carry the VAT of where they go, France's where no country is
  asked about, and none once one is worth more than 150 € without it, taxed when it
  is imported (`PriceVat::rate_of`, `rate_of_in`). What reads many products at once
  hands the catalog both sets of rates and the limit (`VatInPrices`,
  `PriceVat::in_prices`), and says which products of a page are a supplier's items
  (`margins::mark_supplied`, one read of the page's range of ids, asked only of a
  company in the scheme). A price in another currency than the euro is taken to be
  under the limit.

`timada_catalog::Margin` is the arithmetic, in one place: price, less VAT, cost,
sending, border, fixed costs and payment fee; the break-even return on ad spend is the
price over the margin. The product tab shows it for each thing the product sells, at
its price or at one the merchant asks about (`?what_if=`). A feed writes the tier
(`loss`, `low`, `medium`, `high`) in the label the shop gave to it, for every item
whose cost is known, in place of the product's own label there: the costs are read
beside each page of feed rows (`catalog_product_costs`, kept by the catalog's
read-model subscription), like the stock.

An order keeps what its sale cost. When a payment is priced (`pending_payment`) the
orders read each line's cost stream and the shop's sale costs and reckon
`OrderCosts`: the unit cost of each line, sending (once for everything sent the shop's
usual way, once more for each product sent its own), the border (once a product), the
fixed costs and the payment fee on the total. The dashboard adds the VAT the sale is
expected to carry (`expected_vat_cents`: the sale taxed as its invoice will be, as a
first sale of the year, the discount off its lines and delivery on them, the goods
sent from outside the EU apart for a company with the Import One-Stop Shop, each
parcel held against its limit at the day's rates), since the orders know no tax and the
invoice comes later. It is written with the payment (`Cart::CostsReckoned`) and copied to the
order (`Order::CostsKept`), so costs that move afterwards change nothing an order
says. The costs are those of the country the order is delivered to
(`docs/markets.md`), and a sale paid in another currency than the shop's costs has
them reckoned at the day's euro reference rate and told in the currency it was paid
in (`PendingPayment::costs_currency`, `Command::costs_at_rate`,
`OrderCosts::reckon_at`). Nothing is kept for a sale none of whose goods has a cost,
nor when no rate is published between the two currencies.
An order made worth less while its money was only held (goods its supplier no
longer had left it, or cheaper ones are sent in their place) has its costs said
again for what it is now worth (#1082): the payment's fee, the border's share and
the VAT of the old total would otherwise stay with it until its invoice. The saga
that hears the answer does it (`payments::costs::say_again`, in the order-payments
subscription): the order is reckoned as it stands (`Command::costs_as_it_stands`),
the VAT worked out as at checkout (`payments::costs::expected_vat`), and
`Order::CostsKept` written again (`Command::say_costs_again`), the goods' own costs
staying what the order kept. An answer given once the money was taken changes
nothing there: the order stays worth what was charged.
`OrderState::profit_cents` is the total
less all of it, known only when every line had a cost; the order's page shows it.
Both fields are `#[serde(skip)]` on what the store API answers a storefront.

A shop that bids on profit says so on its Google tag page or its Meta pixel page
(`GoogleTag::GoogleSaleValueSet`, `MetaPixel::MetaSaleValueSet`). For that shop, and no
other, the store API tells what an order left with the order
(`conversion_profit_cents`, one number): the order's page has to write it. The Google
Ads conversion carries it, and so do the pixel's `Purchase` and the Conversions API
event, which Meta counts once and must find worth the same; Analytics, which reports
revenue, is told the total either way. An order whose profit is not known is sent at
its total, and one sold at a loss at zero (`OrderState::conversion_value_cents`).

### The sales report

`/t/{slug}/sales` sums a period's orders: revenue, orders, average basket, refunds and
profit, then the same by the channel that brought the shopper, by the kind of
channel, by country, by product (the best sellers, twenty at most in each currency
paid in) and by category. The orders
read-model subscription writes, in the transaction that writes an order's row, what the order counts for (`orders_sales`) and
what each of its lines does (`orders_sale_lines`): narrow rows, summed at the time of
asking off their `placed_at` indexes (`crates/orders/src/query/sales.rs`). Nothing is
kept per day, so a period is any two instants, and the page takes its days from the
shop's time zone.

An order counts from the day it is placed and for nothing once cancelled; its refunds
count in the period it was placed in, whenever they were made. Profit is told for the
orders that kept what each of their goods cost, their refunds taken off, and the page
says how many of the period's orders that is. A line's profit is its share of what the
order was paid once everything the sale cost beyond the goods came off (by what the
line sold for), less its own goods (`OrderCosts::line_profits`), so the lines add up
to the order. Goods that left a paid order took what they were charged with them:
its total stays what was charged and their money goes back as a refund, so what the
lines left share is the total less what those goods were charged
(`OrderState::line_profits`, `charged_for_goods_gone`, #1082). A line that stays
does not earn the money that went back for another, and its break-even stays what
it was. Rebuilding the orders' read model puts right the lines of orders recorded
before. The report by category joins the catalog's memberships as they stand
today (`catalog_product_categories`, in the same database), so a product in two
categories counts in both.

**By kind of channel.** `timada_orders::channel_kind` reads a kind off the channel an
order is counted under (`source / medium`): paid search, other paid clicks, organic
search, AI assistants, social networks, mail, other sites, direct or not told. It is
worked out when the report is read and kept nowhere, so a host added to the list
names the orders it already brought. The assistants are told one by one (ChatGPT,
Perplexity, Gemini and the others, each known by its hosts and by the bare names a
campaign gives as `utm_source`); a paid medium wins, so `chatgpt.com / cpc` is a paid
click, and a source Google Ads names itself by (`GOOGLE_ADS_SOURCES`: `google`,
`adwords`, `googleads`, `google_ads`) is a search engine's, so the click *Paid and
free* counts under Google Ads is a paid search here. For the kind picked (`?kind=`, the assistants at first) the page lists the
products its orders bought and the pages of the shop its shoppers landed on: a sale
keeps the path its shopper last arrived on (`orders_sales.landing`,
`sales_by_landing`), empty on the rows written before it was kept until the read
model is rebuilt. Only orders are read: the shop counts no visits by channel
(`dashboard/src/sales_report/kinds.rs`).

**By country.** A sale counts in the country it was delivered in
(`sales_by_country`): orders, revenue, refunds and profit, each country beside what
its own Google Ads campaigns cost over the same days, the return, and what is left
after ads, told only when each of its orders kept its costs
(`dashboard/src/sales_report/countries.rs`). A campaign timada did not create names
no country: its cost is shown apart. A second card reads each country **since it was
opened**, the first day one of its own campaigns cost something: its spend added up
day after day against what its orders left before ads, how far ahead or behind it
stands, the furthest it fell behind, and the first day it paid for itself
(`sales_report/opening.rs`). A country with no campaign of its own has no opening
day and is not listed there.

**Another currency.** The totals and the sources stay a row a currency, as sold. What
is set against the ad spend (paid and free, the kinds of channel, the products, the
categories, the countries) is counted in the report's currency (the Google Ads
account's when spend was read, else the one most orders were paid in: orders count the
same in every currency, where 45,000 kronor are fewer than 9,000 euros): a sale in another
one at the euro reference rate of the UTC day it was placed, its refunds at the same (`sales_report/convert.rs`; `sales_by_day` and
`product_sales_by_day` read only those sales, a row a day). The page names the
currencies counted that way, and those left out because no rate says. A landing
page's revenue is not converted.

A sale's row also keeps where it was delivered: the country, and for the United States
the state, read from the ZIP code (`crates/orders/src/us_state.rs`: the first three
digits name a sorting area of the postal service, each in one state; the region the
shopper picked is the fallback). A shop that delivers there reads on the same page
what it sold into each state since the year began, by amount and by number of sales
(`sales_by_us_state`, off an index led by the country), and the CSV file carries the
same for the days asked (`us_state` rows): a seller from elsewhere owes a state's
sales tax once its sales there pass the state's threshold (#869). The rows written
before this was kept name no country and count in no state until the read model is
rebuilt (`timada-dashboard rebuild`).

Each state stands on the page beside its threshold: an amount in US dollars over the
year and, in some states, a number of sales, either or both (`StateThreshold`,
`crates/orders/src/sales_tax.rs`). The thresholds are law and change, so they are the
operator's: timada carries what the states' charts said on a day
(`US_THRESHOLDS_READ_ON`), and `[us_sales_tax] thresholds` stands over it state by
state, with the day the operator last read them. Sales in another currency count in
dollars at the day's euro reference rates; a currency with no rate is left out and the
page says so. It is a count to look at, never a ruling: the states do not count the
same sales nor the same twelve months, and nothing is collected at checkout.

The owners are mailed when a state reaches `near_percent` of its threshold, and again
when it passes it (`dashboard/src/sales_tax.rs`). Nothing in the store fires when a sum
crosses a line, and a stream that counted each order would run out of versions, so
every node sweeps its part of the shops that sold into the United States, off the sales
read model, and owes the notice: a stream of its own per shop, year, state and mark
(`timada-orders/SalesTaxNotice`, created at version 0), which is the memory of what
was told. The notice's stream is followed into the mailroom like the other platform
notices, and one node mails each owner.

### Exports

The Orders, Customers and Newsletter pages each give their list as a CSV file
(`/t/{slug}/orders/export`, `/customers/export`, `/newsletter/export`), behind the
permission that reads the page, for some days of the shop's clock (`?from=&to=`) or
for everything. `dashboard/src/export.rs` writes a file behind its response, a page
of rows at a time read off a key of the read model, as a feed is written: a shop of
any size is exported without being held in memory. The orders file has one line per
item, each saying again what is the order's own (address, discount, shipping, total,
refunds, source) and, once the order is invoiced, its invoice's number and VAT.
Amounts have two decimals, times are in UTC, and the file opens with a byte-order
mark so a spreadsheet reads it as UTF-8. A cell a shopper typed that starts like a
formula (`=`, `+`, `-`, `@`) is led by an apostrophe, so a spreadsheet shows it
instead of working it out.

An owner of the shop, and nobody else whatever their role, may have each of the three
files go out on its own (`timada-orders/ExportSchedule`, one stream per kind of file):
every day, every Monday or every first of the month, for the days since the one
before, an hour after the period ended on the shop's clock (the sales file then says
which of its days have no ad spend read yet, see
[the days the ad spend covers](google.md)). By mail, the file does not
travel: the mail says it is ready and links to the export's own address for those
days, which opens for a member signed in whose role reads the page. To a web address,
the file is posted as the page writes it, signed as a scenario's webhook is
(`Timada-Signature`, HMAC-SHA256 of `"{t}.{body}"` under a secret of the schedule's
own, shown to the owner) with an `Idempotency-Key` that is the same on every try
(`{tenant}:{kind}:{first day}:{last day}`). The address has to be on the internet
(`dashboard/src/net.rs`) and is kept sealed under `secrets.key`.

Nothing in the store fires later, so every node sweeps each minute
(`dashboard/src/scheduled_exports.rs`) the schedules whose time came
(`orders_export_schedules`, read off `due_at`), each node those of its part of the
shops. The stream decides: a run is started on it at the version read
(`ExportRunStarted`, the claim), sent, then settled (`ExportRunDelivered`,
`ExportRunFailed`), so two nodes that disagree for a moment send it once. A run never
settled, its node having stopped, is started again a quarter of an hour later. An
address that does not answer is tried five times over nine hours, then the days are
given up and the schedule moves on; the page says so, and the owner exports them by
hand. A file posted is held in memory to be signed, and refused past 32 MB.

## Product pictures

The event store records what a picture is, never its bytes. The upload itself is not
kept either: the node that takes it decodes it (JPEG, PNG, WebP or GIF, at most 8 MiB
and 25 million pixels, turned the way its EXIF orientation says) and renders two WebP
files from it, a listing rendition of at most 400 px on its longest side and a page
rendition of at most 1200 px, never enlarging (`timada_core::Picture`,
`dashboard/src/media/mod.rs`). The event records the upload's dimensions and, for each
rendition, its dimensions, its size and the SHA-256 of its bytes. So a shop's pictures
weigh a few tens of kilobytes each whatever the merchant uploaded, a listing sends a
browser the small one, and a product page sends the large one with a `srcset` a phone
takes the small one from (`timada_storefront::product_image`, `large: true`). The files
are named `<tenant>/400/<image id>.webp` and `<tenant>/1200/<image id>.webp`, in the
storage the configuration names: every node's disk (`media.dir`, the default), or a
bucket of an S3-compatible service the nodes share (`[media.bucket]`). Both are
written, read, listed and removed through the `object_store` crate, under the same
names, so a library moves from a disk to a bucket by a copy of one node's directory
(`aws s3 sync`, `rclone`, `mc mirror`) before the section is set. They are served at
`/media/...` from that storage (`media::media_route`), with `Content-Type`,
`Content-Length`, `Last-Modified` (and a 304 to a request that has the file) and
`Cache-Control: immutable`, since a new picture is a new id and an address never
changes what it holds; a miss is `no-store`. There is no authentication on it: an id
is an unguessable ULID, and a shopper's browser has no session on this node. A page's body names a picture by `<image id>.webp`;
`timada_pages::render_markdown` serves the page rendition for it.

An upload renders (off the async threads, two at a time), stores the files, and then
commits, deleting them again if the commit fails; a removal commits and then deletes.
So a failure leaves files nobody references rather than a product pointing at nothing.
`media.public_url` is the address a shopper loads a picture from, shown on each
tenant's API keys page for its storefront to be configured with.

What follows is the disk; the bucket is after it. With several nodes, every node keeps every picture, so a node going down takes none
with it and `media.public_url` can point at any of them or at a balancer in front.
The node taking an upload stores the renditions, copies each to the other nodes
(`PUT /cluster/media/<tenant>/<400|1200>/<file>` on their `cluster.web_peers` address;
a copy is taken only if it is WebP and no
heavier than a rendition gets) and commits only once a majority of the cluster holds
both, the same majority the commit itself needs; short of that the upload is refused
and the copies are left unreferenced. Every file is written in full under another
name and synced before it takes its own, and its name is synced after it
(`LocalFileSystem::with_fsync`), so a power cut across the cluster keeps the picture
with the event, and no node serves an empty file after one.
Copies to the slower nodes carry on after the
commit. Each node also runs the `media` read model (`timada-dashboard/media` for the
catalog, the pages and the reviews, `timada-dashboard/mail-logos` for the tenants):
`media_files`, one row per rendition file the store knows with its size, digest and
what references it, the same on every node; and `media_wanted`, the node's own list
of files to fetch, which a per-node fetcher (`dashboard/src/media/fetcher.rs`) works
off the subscription's cursor, several files at once (`GET
/cluster/media/<tenant>/<400|1200>/<file>` on the peers),
keeping a copy only if its size and digest are the ones recorded. A file every peer lacks is dropped with a warning
(gone for good); a file some peer could not be asked for waits, longer each time, and
is given up on after twelve hours, which `/admin/cluster` shows for a week. So a
picture missing everywhere never stalls the subscription (#468, from #464). The
subscription deletes the files of the pictures removed, by what referenced them, with
no stream read. A miss on `/media` for a file the store knows fetches it from a peer
before answering, so a node that has not got a picture yet serves it all the same; a
miss for a file the store does not know is a 404 at once, no peer asked.

With `[media.bucket]` (name, endpoint, region and a key; `dashboard/src/media/bucket.rs`)
every node reads and writes the one bucket instead. That is for the libraries a volume
a node no longer suits: a million pictures weigh 100 to 200 GB, which every node of
the disk way holds whole and a new node takes from another. An upload is in the
bucket before its event, and a bucket that does not answer (two retries, 20 s at most)
refuses it with nothing recorded. Nothing is copied to a peer and no majority is
waited for; no node has a `media_wanted` list, the fetcher is not started, and
`/cluster/media` answers 404. Each node still fills `media_files` from the streams,
which the quota and the comparison below read, and asks for the deletion of the files
of a picture taken off: the first to get there deletes them, the others find nothing
left. Since one node's deletion is every node's, a picture stored for an event whose
write came back as an error is not deleted on the spot there (`Media::discard`): the
error of a write is not always the proof that nothing was written, so its files wait
for the comparison with the store. The pictures are not served from the bucket itself:
the nodes answer `/media`, behind the cache, and `media.public_url` stays what the
storefronts are given. `snapshot` leaves a bucket out, saved or put back, and `reset`
leaves it as it is. Only S3-compatible services are covered; nothing here is tested
against the other clouds `object_store` knows.

A tenant's pictures may take `media.tenant_quota_bytes` (5 GiB by default; 0 is no
quota) unless the platform set a quota apart for it on its admin page
(`MediaQuotaSet` on the tenant, in MiB on the form); what it uses is the sum of its
rows in `media_files` (`dashboard/src/media/quota.rs`), shown on its API keys page.
An upload, a review's photos or an import's picture that would go past it is refused
(`storage_full`, `review_storage_full`; an import leaves the picture out). The check
reads the read model as it stands, so two uploads landing together may overshoot by a
picture. Once a day (`media.reconcile_check_secs`) each node lists its files
(`dashboard/src/media/reconcile.rs`): a file the store does not know is deleted once a
day old (an upload whose commit failed, a node that died between storing and
recording), a file held at another size than recorded is deleted and wanted again, and
a file the store knows and the disk lacks is wanted; the run is logged. A bucket is
listed the same way, by one node a tenant (each takes its part of them,
`Share::owns`), and only by a node whose `media` read model trails the store by less
than an hour: a node still catching up does not know yet the pictures it would take
for orphans, and there what it deletes is gone for all. A file the bucket lacks or
holds at another size has no other copy to be taken from: it is logged as an error and
left as it is.

In production put a cache in front of `media.public_url` (a CDN, or the proxy's own
cache): a picture is served with `Cache-Control: public, max-age=31536000, immutable`,
so the cache may keep it for good, and the nodes then serve each file about once. Have
the cache serve what it holds when a node is down (`stale-if-error`, or the proxy's
equivalent), so a storefront kept up by its own copy of the catalog keeps its pictures
too (#454 covers the HTML; the pictures are the dashboard's). A node rebuilt on a new
machine should still get `data/media` copied from a peer (`rsync`) before its first
`serve`; the fetcher and the misses cover what the copy lacks. With a bucket there is
nothing to copy.

## Reviews

Only a buyer reviews: a review is written from a paid order (its money taken, not only
held), for a product on it, and
its id derives from the two (`hash_ids(["review", order, product])`), so there is one
per product and order. It is signed with the name the order was shipped to (`Ada L.`)
and waits until the merchant publishes it on `/t/{slug}/reviews`; a rejected one is
gone for good, and so are its photos. The rating a product shows counts published
reviews only (`reviews_product_ratings`, recounted by the read-model handler).

A storefront hands a review in over HTTP, not through the store API:
`POST /store/reviews`, multipart, with its key as a bearer token (it must allow
`store:checkout`). The photos come with it, and the dashboard treats them like product
pictures: it checks what the bytes are, stores and replicates them to a majority, and
only then records the review, deleting the files when that fails. Recording on the
dashboard's side also means no key can append a review, or describe photos that are
not there, over the store API: a storefront's key appends nothing there
(`read_only_store.rs`). The
storefront vouches that the shopper holds the order: an order id is not guessable, and a
storefront offers the form only on an order its own shopper placed. The media
subscription keeps review photos on every node like product pictures, and deletes them
when a review is rejected or a photo is taken off.

Some days after an order is fulfilled (7 unless the merchant picks 0 to 60, or turns
it off, on the Reviews page: the `ReviewRequests` stream), its buyer is mailed under
the shop's name with a link to `{storefront}/reviews/{token}`. Nothing in the event
store fires later, so every node runs a timer (`[reviews] request_check_secs`) that
walks the requests the reviews read model says are due and not mailed yet
(`reviews_requests.due_at`, indexed where set, 200 to a statement from where the last
one stopped) and mails those due within the last 3 days: a node that was down catches
up, and a shop that turns the mails on does not mail its history. The read model
follows the orders as they leave (`Fulfilled`) and the shop's policy, so a change of
delay moves the orders that can still be asked about, and a request mailed leaves the
list; the policy as it stands still decides, the read model only says where to look.
The first node to write an order's `ReviewRequest` stream (`original_version(0)`)
sends. Nothing is claimed while the shop has no storefront address, or once every
product of the order is reviewed; such an order stays listed until its 3 days are
over, and the walk goes on past it. The token is 32 random bytes
whose hash names a `ReviewLink` stream (valid 60 days), so a storefront key reading
the store learns nothing it can use. The storefront resolves the token from the
store, remembers the order as if its own browser had placed it, and sends the shopper
to the order's review forms.

## Shopper accounts

A shopper account belongs to one shop: it lives in the tenant's store
(`timada-shoppers`), so the same address at two shops is two accounts, and the platform
users (`timada-identity`) are only the merchants' staff. There is no sign-up: a shopper
asks for a six-digit code, and the first code they hand back creates the account. The
`Shopper` stream's id derives from the normalized address, so it is its own uniqueness
index; `ShopperChallenge` keeps only a MAC of the code under a key derived from
`[secrets] key` (`timada_core::CodeVerifier`; the store never holds it, so a storefront's key
reading the stream cannot try the million codes offline) and counts the wrong guesses (five
kill it, it lives ten minutes, another may be mailed a minute later); a
`ShopperSession`'s id derives from a random token the shopper's browser keeps, so
reading the store reveals no token. An account also keeps up to ten addresses.
"Sign out everywhere else" is a cutoff on the `Shopper` (`SessionsRevoked`, as on an
identity `User`). Deleting an account appends `Forgotten`: every session is void and
the Customers row goes, while the orders stay with the shop; a later sign-in with the
address registers it again on the same stream, as a fresh account.

Events cannot be erased, so they never hold a shopper's personal data in clear
(crypto-shredding). Each registration draws a random 256-bit key: `Registered` carries
the address signed in with and `AddressSaved` the shipping address, both AES-256-GCM
under that key and bound to the shopper, the key and the field; a saved address's id
is an HMAC of its fields under the key, so it says nothing once the key is gone.
`Registered` and `Forgotten` name the key by a random id; the key itself lives outside
the store, behind `timada_shoppers::ShopperKeys`. `Forgotten` destroys it, which leaves
what the account recorded unreadable in every copy of the events, the consensus journals
included. What remains are ids: the `Shopper` and `ShopperChallenge` stream ids are
plain hashes of the address, which anyone holding a candidate address can test (the
shop's orders keep the address anyway).

The sealing itself (`timada_core::keys`: a random 256-bit key, AES-GCM, the ciphertext
bound to the owner id, the key id and the field's name) and the `Keys` trait the
contexts ask for keys through are shared by every context that records personal data;
the support messages use them too (below). The dashboard keeps the keys in
`data_keys.dir/<tenant>/<first character of the key id>/<key id>`, each sealed with
`[secrets] key` (no section, no shopper accounts and no contact messages): a key id is
random, so a tenant's keys spread evenly over 64 directories, some sixteen thousand
files in each at a million accounts. Like a picture, a key is on a majority of the
cluster before `Registered` commits (`PUT /cluster/keys/<tenant>/<key id>` on the
nodes' port), and each node of that majority syncs it to its disk, name and all,
before it answers (`dashboard/src/disk.rs`), as the store syncs each write: a power cut
across the cluster keeps the key with the event.
Nothing serves these files to the outside: a node lacking a key asks
all its peers at once on the same route, with a `GET`, and takes a
peer that has not answered within two seconds for out of reach. Each node follows the
tenants' `Shopper` streams (`timada-dashboard/shopper-keys`) to fetch the keys of new
accounts and destroy those of deleted ones. Destroying puts an empty file, the
tombstone, in the key's place in one step (a rename), and a key only ever takes a name
no file holds yet (a hard link from a temporary file), so a copy or a fetch still under
way cannot bring a key back. A tombstone's name is synced too, or a power cut would
bring the key back; and every key file's bytes reach the disk before its name, a fetched
one's included, since a power cut would otherwise leave an empty file, which reads as a
tombstone. Tombstones are kept for good: an address whose account was
deleted asks for its old key when it signs in again, and a peer that has not caught up
with the deletion would otherwise hand it back. The read model opens the address for
the Customers list with the key, and fails its pass while a key on its way from a peer
has not arrived, to be started again from that event. A backup of this directory
brings deleted accounts back when restored, so keep it short-lived or skip it; losing
it on every node loses every account's data.

A storefront signs its shoppers in over HTTP, not through the store API, under
`/store/shoppers/*` with its key as a bearer token (it must allow `store:checkout`):
`code` mails the code from the shop's name, `session` checks it and answers the token,
`sign-out`, `sign-out-everywhere`, `delete`, `addresses` and `addresses/remove` act for
the shopper whose token is in `X-Shopper-Token`. A storefront's key appends nothing
over the store API (`read_only_store.rs`), so a key cannot sign anyone in by appending
the shopper events. A storefront resolves a token with
`GET /store/shoppers/me`, which answers the account opened with its key: the store API
only ever hands out the sealed events.

A shopper's orders are the shop's orders placed with their address, guest ones
included: owning the mailbox is what entitles them to it. `GET /store/shoppers/orders`
lists them from `orders_orders` (indexed on the tenant and the e-mail), so an order paid
a moment ago may show a second later.

## Support messages

A shop's contact form writes a `Message` stream in the tenant's store
(`timada-support`): who wrote (first and last name, the address to answer at), what,
and in which language they read the shop (the address's in a shop read in several,
else the browser's primary `Accept-Language` subtag), so the merchant answers in it. The id is a fresh ULID. The merchant reads the messages
on `/t/{slug}/messages` (`support:read`, from the `support_messages` read model),
answers from their own mailbox (the row links `mailto:` the address) and marks the
message handled (`support:manage`); a message marked too soon is reopened.

The members who may read the messages (the owners, and the roles granting
`support:read`) are told of each arrival by a platform mail with the visitor's first
name and a link to the inbox, nothing else the visitor wrote. A per-tenant
subscription (`timada-dashboard/message-notifications`) follows `Received` into the
node's mailroom (see `docs/mail.md`, "Sending in the background"), which claims the
notice first (`MessageNotification`, one stream per message, as the order mails do
with `OrderMail`, one stream per order and mail) so a cluster mails once, then mails
every recipient that identity holds an address for (a member who signed up with a
provider or a passkey alone has none), and records how it went on the notice's
stream. A message older than a day at the time it is seen is history being replayed
and gets no notice.

The name, address and text are personal data, and events cannot be erased: like a
shopper account, each message draws a random key and `Received` holds the four fields
sealed under it (bound to the message id, the key id and the field's name; the
language stays in clear). The key lives in the same vault as the shoppers' keys, put on
a majority of the cluster before `Received` commits, and each node follows the
`Message` streams (`timada-dashboard/message-keys`) to fetch new keys and destroy
those of erased messages. `Forgotten` (`POST /t/{slug}/messages/forget`,
`support:manage`, the "Erase" button of the row) records the erasure a sender asked
for and destroys the key: the read model drops the row, and the message answers "not
found" to every command from then on. The read model opens each message with its key
for the inbox, and retries until a key on its way from a peer arrives.

A storefront hands a message in over HTTP, not through the store API:
`POST /store/contact`, form-encoded, with its key as a bearer token (it must allow
`store:checkout`). Anyone may fill a contact form, so the dashboard counts: each key,
and each visitor at a shop (the address the storefront reports in `X-Shopper-IP`,
else the caller's), may hand in only so many messages within `[store]`'s window
(`contact_messages_per_ip`, `contact_messages_per_key`,
`contact_messages_window_secs`), past which it answers 429 `too_many_requests` and
records nothing. The limiter is the one the sign-in codes use, in this node's
memory, counted apart from the codes.

## Newsletter

The addresses that asked for a shop's news are `Subscriber` streams in the tenant's
store (`timada-newsletter`), one per address: the id is a hash of the normalized
address, so the stream also keeps an address on the list once. An address joins in two
steps (double opt-in). `Requested` records where it asked from (`form`, `checkout` or
`account`) and its language; it counts only once its owner follows the link the shop
mails (`Confirmed`). A shopper signed in with a mailed code has proved their address
already: `POST /store/shoppers/newsletter` writes both events at once, no link to
follow. `Unsubscribed` takes them off the list; asking again later writes a new
`Requested`.

The links carry no secret of their own. Each is the subscriber id with an HMAC under
the subscriber's own key: a confirmation link also names the request it confirms by
the time it was written (`{id}.{requested_at}.{mac}`, valid seven days, stale once
another request or an unsubscription follows), an unsubscribe link only the
subscriber (`{id}.{mac}`, valid until they are erased). They open pages of the shop's
storefront (`{storefront}/newsletter/confirm/{token}`,
`{storefront}/newsletter/unsubscribe/{token}`, from the address saved on the API keys
page), which hand the token back through `/store/newsletter/confirm` and
`/store/newsletter/unsubscribe`; the pages ask for a click rather than act on sight,
so a mail scanner opening a link changes nothing. A shop without a storefront address
cannot have a link mailed, and the sign-up answers 503 `newsletter_unavailable`.

A storefront hands a sign-up in with `POST /store/newsletter` (bearer key with
`store:checkout`, counted like the contact form: `newsletter_signups_per_ip`,
`newsletter_signups_per_key`, `newsletter_signups_window_secs` in `[store]`). The
answer is 202 whether the address was mailed, is subscribed already, or was mailed
less than an hour ago (nothing more is mailed then), so it says nothing of who is on
the list. At checkout, a ticked box writes the companion event `NewsletterOptedIn` on
the cart with `CheckoutRequested` (written by the dashboard for the storefront's
`POST /store/carts/{cart_id}/checkout`), and
`NewsletterOptInSet` on the order with `Placed`; a per-tenant subscription
(`timada-dashboard/newsletter-opt-ins`) then records the request and mails the link.
Every node with the tenant open runs it, and the node whose `Requested` commits first
is the one that mails. The mail is the shop's `newsletter_confirmation` template, so
the merchant may reword it per language like the other shop mails.

The address is sealed under a key of the subscriber's own, kept in the same vault as
the shoppers' and the messages' keys and followed by
`timada-dashboard/newsletter-keys`. `Forgotten` (`POST /t/{slug}/newsletter/erase`,
`newsletter:manage`, and the deletion of a shopper account with the same address)
destroys it: the read model drops the row and every link mailed to them stops
working. The merchant reads the list on `/t/{slug}/newsletter` (`newsletter:read`,
from `newsletter_subscribers`).

A campaign is a `Campaign` stream (a ULID): the subject, HTML and optional plain text
the merchant writes on `/t/{slug}/newsletter/campaigns` (`newsletter:manage`), as
templates over the shop's variables and `{{ unsubscribe_url }}`, which every campaign
must link to; it may go to the subscribers of one language only. Every link of a
mail to the storefront's own address says where it comes from
(`utm_source=newsletter&utm_medium=email&utm_campaign={campaign id}`,
`dashboard/src/mail_links.rs`), so the order it brings counts under *Mail* in the sales
report; a link that names a campaign already keeps its own words, and the link off
the list says nothing. It is a draft
(`Drafted`, `Edited`) until sent (`SendRequested`), and can then no longer be edited.
Nothing in the event store fires later, so every node looks at the campaigns going
out every `[newsletter] send_check_secs` (from `newsletter_campaigns`) and mails its
own part of their confirmed subscribers not mailed yet (from `newsletter_deliveries`).
A subscriber falls to one of the nodes up by the `shard` of their id
(`timada_core::Share`, the rule the AliExpress reads follow), so the nodes send side
by side rather than race for the same mails, and the part of a node no longer heard
from is shared out among the others. Each look starts a lane per shop, up to 16 at
once on a node, the shops served longest ago first: it mails one subscriber after
the other through the shop's server until shortly before the next look or until
`mails_per_check` of a campaign went out, so a fast server sends many and a slow one
holds up its own shop only. A node walks each campaign's list by subscriber id from
where it stopped (kept in memory), not through everyone mailed already, and once a
whole pass over its own part found nobody to mail while someone is still owed, it
walks everyone's: a node that is heard from but does not send (copying its store,
catching up, its writes refused) holds its part back for a pass or two only. Each mail is claimed first: a `Delivery` stream per
campaign and subscriber, written with `original_version(0)` and no read first, so a
subscriber gets a campaign once even while two nodes disagree on who is up; a mail
the server refuses is recorded (`Failed`) and not tried again, and a failure the
server is to blame for, rather than the address, ends the shop's lane until the next
look. A subscriber the read model still owes but who left the list (or was erased)
since is recorded as `Skipped`, so the campaign stops owing them; one whose
personal-data key is not on this node yet is left for the walk's next time through
and holds the campaign open. A node whose walk reached the end of its part writes
`Finished` once the read model owes nobody, whichever node's part. The pages read
the counts from the rows themselves, kept by the read model as the deliveries and
the subscribers change: delivered, failed and skipped on `newsletter_campaigns` and
`newsletter_editions`, the confirmed subscribers by language and time zone in
`newsletter_audience`. Every mail carries
`List-Unsubscribe` and `List-Unsubscribe-Post:
List-Unsubscribe=One-Click` (RFC 8058) pointing at the storefront's unsubscribe page,
whose POST takes the subscriber off the list; a shop without a storefront address
holds its campaign back until it has one. Marketing never borrows the platform's
server: a campaign goes through the mail server the shop picked for its marketing
only, the send page and the test mail refuse without one (`mail_server_required`),
and a sweep that finds none picked holds the campaign back, claiming nobody, until
one is. The sender is looked up at each look, so a server switched mid-campaign sends
the next mails.

A campaign may go out on a schedule instead of at once (`ScheduleSet`: once, daily,
weekly on some days or monthly on a day, between two dates, within a window of the
day, at a pace). Started (`ScheduleActivated`), each cycle of the cadence opens an
`Edition` stream (its id derives from the campaign and the cycle, so a cycle opens
once however many nodes look) holding the copy as it stood, and the sweep spreads
the edition's mails over the window's slots (`crates/newsletter/src/schedule.rs`:
at each slot passed, the share mailed so far grows). The share comes from the read
model's counts (`newsletter_edition_zones`, the edition's mails by time zone, and
`newsletter_audience`): each node mails its part of what a slot owes, and at a
zone's last slot whoever is still owed there. A slot is a time of the local
day: each subscriber's browser said where they live when they asked
(`TimeZoneSet`, an IANA name, kept in clear), so 9:00 reaches Paris six hours
before New York. A one-off edition still owed mails when its window closes rolls
into the next cycle; a recurring one closes. The copy may name
`{{ new_products }}`, the products published since the last edition, so a
recurring campaign writes itself. Stopping (`ScheduleStopped`) opens no further
edition.

## Automations

A scenario is a `Scenario` stream in the tenant's store (`timada-automations`, a
ULID): a trigger (an order placed, a review submitted, a message arriving, …) and
the steps under it, a condition holding a Yes and a No lane of steps of its own. The
whole drawing is a `Definition`, kept as JSON in the events: `Saved` rewrites the
draft whole, and `Published` freezes it as the next numbered version, which is what
runs. Kinds of trigger and step are strings and a step's settings are kept exactly as
typed, so no enum is frozen in `events.lock` and a kind a newer node wrote survives
an edit on an older one (it shows as a block that cannot be published).

The editor (`/t/{slug}/automations/{id}`, `automations:manage`) keeps the working
copy in the page, not in the store: every button posts the copy and the page comes
back with the change made, until "Save draft" writes it (with the scenario version
the copy was made from, so a copy someone else saved over is refused). Dragging is a
script on top that presses the same buttons; the "+" menu of a slot and Move / Move
here do everything without it. The list is `automations_scenarios`
(`automations:read`).

Publishing freezes the draft as a numbered version, kept as published in a read
model for the runs pinned to it. A trigger event starts a `Run` of every published
scenario listening to it (`timada-automations/triggers`; the run's id derives from
the scenario and the event, so it starts once), and the runs due move on a timer
(`[automations] check_secs`, `runs_per_check`), each move written against the run's
version so one node acts. The nodes share both out: each starts and moves the runs
that fall to it among the nodes up, and takes over any run another node left for
two minutes. The details are in `docs/automations.md`.

## Shop pages

A page is a `Page` stream in the tenant's store (`timada-pages`, a ULID): a title, a
slug unique in the shop (a `PageSlug` index aggregate) and a body in Markdown, kept as
written. The storefront decides which pages it has and where (its own routes, such
as `/mentions-legales`, and its own footer), and reads each one's text by its slug; it
starts as a draft, and only once `Published` does the storefront show it. It carries the title and description
search engines show, and pictures uploaded beside it, kept like a product's (see
*Product pictures*: on a majority of nodes before `ImageAdded`, fetched by the others
through `timada-dashboard/media`, deleted with `ImageRemoved` or `Deleted`). The body
names a picture by its file name (`![The workshop](01J….webp)`).

`timada_pages::render_markdown` turns the body into HTML each time it is shown:
CommonMark with tables, raw HTML shown as text, only the page's own pictures (served
from the shop's media address), and the result cleaned by an allow-list sanitiser.
The back office (`/t/{slug}/pages`, `pages:read` / `pages:manage`) writes a page beside
that rendering in a sandboxed frame; the list is the `pages` read model.

A shop's best sellers are ranked by the host, not by a subscription: every node, on a
timer (`best_sellers.rs`, `[best_sellers]`), walks its own part of the shops that ever
sold something, reads the products each sold the most units of over the period off the
sales read model, and writes `BestSellers::Ranked` to the shop's catalog when the
ranking moved. The stream is one per shop and calendar month, so none grows for ever,
and it names products in order, never quantities: a storefront's key reads it, and
copies each product's rank onto the pages that list it.

An article of the blog is an `Article` stream beside it, with slugs of its own (an
`ArticleSlug` index, so an article and a page may share one: they answer at two
addresses) and the same life: a draft until `Published`, moved by `Renamed`, its
pictures kept and deleted the same way. It carries three things more: a summary for
the blog's list, a cover picked among its pictures (`CoverSet`; the picture removed
takes the cover with it), and the day it says it came out, which the first `Published`
sets and `Dated` changes (today or before: nothing is published on a schedule).
`render_article` renders its body as a page's, gives its `##` and `###` headings an id
each for a table of contents, and cuts it where a line of its own names a product or a
category (`[[product:slug]]`, `[[category:slug]]`) for the storefront to draw there.
The back office (`/t/{slug}/articles`, under the pages' two permissions) lists them from
the `articles` read model, the most recent first, page after page.

The newsletter's pop-up is one more stream of the shop's here (`NewsletterPopup`): what
the storefront's dialog offers and when it opens, copied by the storefront while it is
shown. Signing up from it is signing up from the footer: nothing of the double opt-in
moved.

The shop's Google tag and Meta pixel live here too, one stream each (`GoogleTag`,
`MetaPixel`): what the storefront writes into its pages, held back as each visitor's
answer to its cookie banner says (`docs/storefront.md`). The pixel's stream also holds
its Conversions API token, sealed under `secrets.key` for the tenant before it is
recorded and never shown again. With a token, the `meta conversions` saga
(`dashboard/src/meta_conversions.rs`) tells Meta each sale from the server as well, so
it is counted when the browser's event is lost. It follows `Order::BrowserSet`, the
event a checkout writes with `Placed` only for a shopper who allowed advertising: an
order without it is told to nobody. The event carries the order's id as its event id,
the one the storefront's pixel sends with its `Purchase`, so Meta counts the two once;
the buyer's e-mail address, phone, name, city, postal code and country go hashed. The
call is made inside the pass with a five-second limit, as the VIES check is. A refusal
(a revoked token) is the shop's own: its reason is written on the pixel's stream
(`ConversionRefused`), the back office shows it beside the token, and the pass goes
on. No answer fails the pass, which is tried again while the order is younger than an
hour; after that the sale is left to the browser's event, so one pixel Meta keeps
failing on never holds the other shops' sales.

## Niche studies

A user chooses what to sell before any shop exists, so a study belongs to a user, as
a company does, and its `Study` stream lives in the platform's tenant
(`timada-research`): a name, up to 20 seed keywords, and the country and language
they are searched in. `/research` lists a user's studies (the `research_studies` read
model), `/research/new` starts one from the countries and languages the keyword
source has every figure for, or by its two letters in a country it has search volumes
alone for ([keywords](keywords.md)), and `/research/{id}` is the study's page, which only its owner opens
(anyone else gets a 404).

Fetching is asked on the page and done off it. The page writes `FetchRequested`, one
per seed; the `timada-dashboard/keyword-fetches` saga, on the nodes of the study's
work group, claims each (`FetchStarted`, written against the version it read, so one
node pays for the call), asks the keyword source (`docs/keywords.md`) and records
`KeywordsFetched` with the rows and what the call cost, or `FetchFailed` with a reason
the owner reads. A failure of the source never fails the pass; only the store does. A
request older than ten minutes is history and is left alone, and from then on the
owner may ask again, as for a seed whose fetch failed. The owner and the saga write
one stream at the same time, so every command decides again from a fresh load when
its write lost to another.

The rows of a fetch live in the event that records it, 1,000 at most (about 50 KB):
a rebuilt read model and every node of a cluster hold the same rows, which a table
outside the events would lose or let differ. A study has a handful of seeds and of
fetches, so its stream stays short. The read model (`research_keywords`) keeps the
rows of each seed's last fetch, replaced whole when the seed is fetched again, and
the page reads them by study, the most searched first, a page at a time off an index.
The write model keeps where each seed's fetch stands and how many rows it gave,
never the rows.

A keyword of the study's list, or of a look's, opens a look: what is searched around
that keyword, at `/research/{id}/look?keyword=…`, without a study of its own. It is
fetched as a seed is, by the same saga (`LookRequested`, `LookStarted`, then
`LookFetched`, `LookReused` or `LookFailed`), inside the same caps, and a paid look
answers a later fetch of its keyword as a seed's fetch does. Its rows are kept apart
(`research_look_keywords`) and the score reads none of them. A study holds 100 looks
at most; the owner forgets one (`LookForgotten`), or takes it into the study as a seed
with the rows it has, in one write (`SeedAdded`, `KeywordsReused`, `LookForgotten`):
nothing is fetched, and the study is scored again.

Who holds the first results of a study's main keywords goes the same way: the page
writes one `ResultsRequested` per main keyword, which it reads from the read model
(the score is there, not in the write model), and the `timada-dashboard/first-results`
saga claims each, searches and records `ResultsFetched` with the ten first results, or
`ResultsFailed`. Which sites are specialist shops is the user's to say and counts on
all their studies, so the marks are a stream per user (`DomainMarks`, id the user's)
beside the studies. The competition test reads two streams, whose events reach a node
in either order: the read model works it out again from its tables at each of them
(`research_checks`, `research_domain_marks`), which ends on the same rows whatever the
order.

## The storefront side

`timada-storefront` runs inside the merchant's app. Its executor is a `Sidecar`:
events go through the remote client to the store API, while the subscription cursor,
the projection snapshots and the product rows live in the app's own Turso file. One
file per replica, so replicas never fence each other out of the subscription and
nothing accumulates on the tenant's store. Carts and orders never come through that
executor: the library asks the dashboard's `/store/carts/*` and `/store/orders/*`
endpoints for the one its page holds the id of (`StoreConfig::api_url`), and the
dashboard writes what the shopper does. The library registers no page of its own
(route discovery belongs to the host); it offers queries, a guard, two components (a
price, a picture) and `GET {prefix}/status`. Details and the app are in
`docs/storefront.md`.

## Evolving events

Events are encoded with bitcode, which is positional: a stored event's layout, and
every type nested in it, is frozen once a deployment has written it. `events.lock` at
the workspace root records every event, every encoded type and every snapshotted view;
`dashboard/tests/events_lock.rs` fails when a line changes, so no shape changes by
accident. Timada is released and production holds events, so what the last release
tag has is frozen:

- A persisted variant, field or enum that a release has is never edited or removed.
  Add a variant, a companion event, or a new event with
  `#[evento(upcast_to = New)]` on the old one (as `Document::Recorded` is read as a
  `Filed`), and record it with
  `EVENTO_LOCK=update cargo test -p timada-dashboard --test events_lock`. The lock is
  never forced. Before reshaping anything, look at the last tag
  (`git show <tag>:events.lock`): only a shape no release has, written on main since
  that tag, may still change in place.
- A read-model migration that a release has is never edited: a crate's
  `query/migrations.rs` takes a new one after the last (`0005_…`, `0006_…`), which
  `migrate` applies to a database that holds the earlier ones. A column added that way
  is empty on the rows already written until the read model is rebuilt
  (`timada-dashboard rebuild`); say so where it matters.
- A shop built from an earlier release keeps reading its streams: the storefront's
  copy of the catalog projects each stream it reads whole (`catalog_reads()` in
  `dashboard/src/read_only_store.rs` names them) and stops at an event it does not
  know. A new fact goes in a stream of its own, which a shop built before it never
  asks for, not as one more event of a stream those shops read (as `CountryDelivery`
  and `CountryCost` did, `docs/markets.md`).
- An older node stops at an event it does not know until it is upgraded: during a
  rolling update the nodes are of two versions, so the code that writes a new event
  may run before every node can read it. Nothing is lost once the update ends.

A snapshotted view whose shape changes bumps `.revision(n)`; its name is pinned with
`name = "timada-<ctx>/<View>"` so a move does not orphan snapshots.

## Configuration

`config/default.toml` is the full shape with its defaults; a file given with
`--config` (or `TIMADA_CONFIG`) overrides it, and `TIMADA__<SECTION>__<KEY>`
environment variables override both. Sections: `server` (URL, bind, work group, the work groups whose background
work this node also takes on and whether it takes on the work on data created without one, trusted proxies; a work group whose nodes are all away has its sagas run by another node meanwhile, under a lease: `Cluster::cover` in `serve`), `database` (the one file), `auth` (secret, session
lifetime, sign-in limits, OIDC providers), `mail` (the platform's server), `secrets`
(the one key the shops' secrets are sealed under; omit it and no shop can connect
payments, mail servers or shopper accounts), `media` (the pictures' directory and
public address, the default quota, the daily reconcile), `data_keys` (the personal-data key vault), `payments` (Stripe's
address, for the stand-in), `invoicing` (the VAT-number check, the euro reference
rates), `advertising` (Meta's address, for the stand-in), `reviews`
(the review-request timer), `newsletter` (the send sweep), `automations` (the run
timer, the abandoned-checkout delay), `store` (the limits on what a storefront hands
in and the carts it starts), `carts` (how long an idle cart is kept), `invitations`
(their limits), `aliexpress` (the platform's app), `google` (the application the
shops connect their Google accounts to; omit its id and secret and none does), `store_api`
(omit to not expose it), `cluster` (omit for a single node), `monitoring`.
`config/dev.local.toml` is the developer's own file and is ignored by git;
`config/e2e.toml` is what the browser suite runs on. Configuration is written for
operators: it names what things do, not the libraries behind them.

## The command line

`timada-dashboard serve` runs a node, on a database it never creates or migrates by
itself: it refuses to start on one with migrations to apply, naming them (so does
`rebuild`). `migrate` creates the database and applies what is pending, and is run
before each new version starts (the helm chart does, in an init container); `reset` (debug builds) drops and recreates it; `rejoin` marks the
store for a copy from a peer at the next start (see *The runtime*); `seed` loads a
catalogue snapshot into a tenant and prints a storefront's settings for it (see
`docs/storefront.md`); `hash-password` prints the hash of the password it reads on its
standard input, for `auth.root.password_hash`, and needs no configuration; `snapshot save` keeps the platform (the database, pictures,
keys, and with `--also` a storefront's own file) in a directory, and
`snapshot restore` puts one back: on a cluster, every node from its own copy, all
taken together (`--all-nodes`), or one node's copy on every node (`--from-one-node`).
Everything but `serve` and `snapshot save` runs with the server stopped.

`snapshot save` under a running server is a node's backup with no downtime: the
server copies the database's three files while it holds back the one thing that moves
what is in one into another (the checkpoint that folds the commit log into the file),
asked over `<database>.sock`, a socket its user alone can open. The copy is the
database as stopping the server at that moment would leave it, with every write that
returned before it began; the writes go on meanwhile, into the commit log. The keys
and pictures are copied after it, so the copy holds every one its database names. What
was removed while the copy was taken is the exception: a picture deleted meanwhile is
missing where the kept database still shows it, and an account deleted meanwhile stays
unreadable, its key gone. A copy taken from a node alone goes back on a node alone.

A cluster is brought back from such a copy of one of its nodes (#597): stop every
node, run `snapshot restore <dir> --from-one-node` with the same copy on each, and
start them. The copy's consensus journal is one node's at a moment of its own, so no
node goes on from it. Each drops it at its next start and begins a new cluster over
the copy's events, read models and cursors, with its pictures and keys; the nodes
serve once most of them started over the same copy (two of three), and the last may be
restored later, or copy the store from the others (`rejoin --drop-journal`). What the
cluster wrote after the copy was taken is lost, as with any backup, and so the old
cluster must be stopped for good first: a node of it still running, or started again
over its old files, is told it is of another cluster and refuses writes. The same flag
puts any one node's copy on a cluster, one taken with the server stopped included, and
a cluster node's copy goes back on a node alone without it. The other restore of a
cluster stays: every node from its own copy, all taken together with every node
stopped (`--all-nodes`), which loses nothing. A node that lost its files needs neither:
it takes the store from its peers (`rejoin`).

## Testing

- `cargo test --workspace` (inside `nix develop`): the crates' domain tests over a
  temporary store, and the dashboard's integration tests, which boot the runtime in
  process: `cluster` (three nodes in one process: a tenant's write lands on every
  node in that tenant only, a node that missed writes catches up, a node away too
  long is given up and copies the store back at its next start, a node at its write
  backlog refuses writes), `store_api` (TCP, keys, TLS),
  `storefront` (the library against a live store), `payments` (the webhook, the late
  payments and the refunds against a fake Stripe), `styles` (the stylesheet build),
  `events_lock`. The review endpoint is covered over HTTP by the browser suite.
- `make e2e`: `scripts/e2e.sh` builds the dashboard and the storefront, starts three
  servers on fresh databases and runs Playwright through the compose stack (`make up`:
  Traefik for HTTPS, dex as an OIDC provider, MailDev as the mailbox the tests read
  codes from), one worker per server. Each server runs on `config/e2e.toml` with its
  own ports, files and address from `TIMADA__*` variables: worker N drives server N at
  `https://s<N>.timada.localhost` (`tests/e2e/shard.ts`), and the fake Stripe, VIES
  and AliExpress its specs start listen 100 ports further on for each next server. A
  spec file runs whole on one server, so specs never share a fake's port or the first
  registered user. They do share the mailbox, so a spec reads mail only for addresses
  of its own. Each server logs to `data/e2e/shard<N>.log`; `E2E_SHARDS=1` runs the
  suite on one server at `https://timada.localhost`, its output in the terminal. Pass
  a spec path or a title filter to run part of it.
- `make e2e.cluster` (`E2E_NODES=3 scripts/e2e.sh`, which takes the same filters): the
  same suite, one spec file at a time, on three nodes, each on `config/e2e.toml` with a
  `[cluster]` section added and its own ports and files (`data/e2e/node<N>`, its output
  in `data/e2e/node<N>.log`). Traefik sends each request to the next node, so a form's post
  and the page after it are answered by different nodes: the one setup where a read from
  a node's own file and a read through the cluster differ. The storefronts the specs
  start connect to node 0's store API, and their `/store/*` calls go through Traefik.
  The run fails when a node dies or is not ready at the end, as the other two would
  otherwise carry the suite without it. To pass on both setups, a spec waits on a page
  that follows what it waits for (*Pages that follow changes*), and where the page
  does not, loads it again while it waits and asserts on one load what belongs
  together: the next load may come from a node further behind.
- `make check` runs tests, clippy with warnings denied, rustfmt and cargo-machete.
