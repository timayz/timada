# A shop to start your own from

A shop on the `timada-storefront` library
([what it does](https://github.com/timayz/timada/blob/main/docs/storefront.md)),
with no brand and no colours: the structure to start your own from. It connects to a
[timada](https://github.com/timayz/timada) store with an API key, keeps its own copy of
the published catalogue in one local file, and serves the shop in plain HTML: home,
categories, products, search, cart, checkout, orders, shopper accounts, reviews, blog,
the shop's own pages. No asset bundle, no stylesheet build.

This repository is written from `storefront/` in timada's repository at each release, and
tagged with that release. Changes to the base are made there; what is here is yours to
change once you have made your own repository from it ("Use this template").

## The repository's settings

GitHub copies the files of a template and none of its settings. Once, after "Use this
template":

```sh
scripts/repo-settings.sh
```

sets your repository the way timada's own is, with [`gh`](https://cli.github.com) signed
in as one of its admins: pull requests merged by squash only, their branch deleted once
merged, and a ruleset on the default branch (no deletion, no force-push, changes through
a pull request only, which admins may bypass). GitHub keeps rulesets from private
repositories on its free plan: the script says so and sets the rest.

## Running it

You need a tenant on a running timada, and an API key from its *API keys* page (tick
`store:checkout` on the key to sell; without it the catalogue shows but nothing can be
added to the cart). The same page shows the three values below.

```sh
export STORE_ADDR=store.example.com:4321   # the store API
export STORE_TOKEN=tk_…                    # the key's token, shown once
export STORE_MEDIA_URL=https://timada.example.com/media/<tenant id>
export STORE_API_URL=https://timada.example.com
cargo run
```

The shop is then at <http://127.0.0.1:3457/>. Its copy of the catalogue fills from the
store on the first start, which takes a while for a large one.

To keep them in a file instead, copy `config/dev.env.example` to `config/dev.local.env`,
which git ignores, fill it in and start the shop with `make dev`. A name left without a
value keeps its default. A setting in the environment wins over the file, and
`make dev SETTINGS=config/prod.local.env` reads another one.

Build it with Rust 1.99, the version the `Dockerfile` and the workflow name: the store's
full-text search does not compile on 1.100 yet. With [Nix](https://nixos.org),
`nix develop` opens a shell holding that version and what `make dev` needs (`flake.nix`).

## Looking at the pages without a store

```sh
cargo run -- preview
```

serves the same pages on a sample shop, with no timada to connect to and no key.
<http://127.0.0.1:3457/preview> lists every page in each state it can be in, a link
each: a product sold out, with options or with no picture, a cart with a promo code or a
line that left the shop, an order recorded, paid, shipped, late, delivered, cancelled or
refunded, an account with orders and one without, the blog, the legal pages, the page
shown while timada is away. It is what to open while you work on `theme.css` and on the
markup: change, build, reload. Every page of the preview carries the same list in a bar
on its left, with arrows to the previous and the next state and a button to hide it.

The sample shop is real to the pages: a cart takes what you add and prices it, a promo
code applies, an address is saved, any e-mail address signs in with any six digits.
Nothing is sold, charged or mailed, and everything is as it was at the next start.
`PREVIEW_STRIPE_KEY=pk_test_…` shows Stripe's own form on the checkout; without it the
checkout says the shop takes no card yet. A page you add to the shop goes in the list in
`src/app/preview/mod.rs`.

## Settings

Each is a flag too (`cargo run -- serve --help`).

| Variable | What it is |
| --- | --- |
| `STORE_ADDR` | The store API: one node, or a host name in front of several. `127.0.0.1:4321` by default |
| `STORE_TOKEN` | The API key's token. Required |
| `STORE_TLS_CA` | The CA to check the store's TLS certificate against. Without it the token travels in clear text: trusted networks only |
| `STORE_TLS_SERVER_NAME` | The name that certificate must carry, when it is not the host of `STORE_ADDR` |
| `STORE_MEDIA_URL` | Where the product pictures are loaded from |
| `STORE_API_URL` | The dashboard's address, where the shop sells, hands in reviews and signs shoppers in. Without it the shop only shows its catalogue |
| `STORE_COOKIE_KEY` | At least 32 bytes the shoppers' cookies are encrypted with, shared by every replica. Unset, a random one is made at startup and the cookies are lost on restart |
| `PUBLIC_URL` | The address shoppers reach the shop at (`https://shop.example`): the sitemap and `robots.txt` are written under it, and over https the cookies are `Secure` |
| `HOST`, `PORT` | Where to listen: `127.0.0.1` and `3457` by default |
| `TRUSTED_PROXIES` | The reverse proxies in front of the shop, as addresses or CIDR networks, whose `X-Forwarded-For` names the shopper. Set it behind a proxy, or every shopper shares the proxy's address |
| `STORE_DB` | The local file holding the copy of the catalogue: `storefront.db` by default. It belongs to one tenant: remove it before starting with another tenant's key |
| `SHUTDOWN_TIMEOUT` | Seconds the requests under way get to finish when the shop is told to stop: 10 by default |
| `RUST_LOG` | What is logged: `info` by default |

`cargo run -- migrate` prepares the local file and exits, without reaching the store.

## Making it yours

- `src/app/theme.css` is the one stylesheet, inlined in every page: layout only, so the
  colours and the type are yours to add.
- `src/app/l10n/` holds every sentence the shop says, in French, English, German, Dutch,
  Italian and Spanish, a file per area. `topcoat l10n check` (from [`topcoat-cli`](https://crates.io/crates/topcoat-cli),
  at the version of `topcoat` in `Cargo.toml`) names a key a language lacks.
- `src/app/` is the pages, a directory per address: `p/` is a product, `c/` a category,
  `cart/`, `checkout/`, `account/`, and so on. The markup is all here; the data comes
  from the library.
- `src/app/preview/` is the list `cargo run -- preview` serves at `/preview`: add a page
  of yours to it, with the states worth a look.
- `pages/` holds starting texts for the shop's own pages (legal notice, terms of sale,
  privacy, delivery, refunds, about), in Markdown. They are not read by the shop: the
  pages are written in the dashboard, where these can be pasted and completed. Each
  directory named after a language (`pages/de/`) holds the same texts in that language,
  to paste under a page's translations before the shop is shown in it.

## In a container

```sh
docker build -t my-shop .
docker run --rm -p 3457:3457 \
  -e STORE_ADDR -e STORE_TOKEN \
  -e STORE_MEDIA_URL -e STORE_API_URL \
  my-shop
```

The image holds the binary and nothing else. The copy of the catalogue is kept in
`/var/lib/storefront`; it fills again from the store when lost, and a volume there
spares a restart that wait.

## On Kubernetes

`helm/` is a chart for the image above. It runs `storefront serve` as a StatefulSet:
each replica keeps its copy of the catalogue on a small volume of its own, so a new
version starts on the whole catalogue rather than filling it again while it answers.

```sh
helm install my-shop ./helm \
  --set image.repository=registry.example/my-shop \
  --set image.tag=1.0.0 \
  --set hostname=shop.example \
  --set store.addr=timada.timada:4321 \
  --set store.mediaUrl=https://timada.example.com/media/<tenant id> \
  --set store.apiUrl=https://timada.example.com \
  --set secretEnv.STORE_TOKEN=tk_… \
  --set secretEnv.STORE_COOKIE_KEY=<at least 32 bytes>
```

`helm/values.yaml` explains each value. Worth knowing:

- The token and the cookie key go to a Secret the chart writes, or name one of your own
  in `existingSecret` to keep them out of the values.
- The route and the certificate are written for a Gateway API gateway and cert-manager
  (`gateway`, `certificate`); `gateway.enabled=false` leaves you the Service `my-shop`
  on port 3457 to expose your own way.
- Set `trustedProxies` to the cluster's pod network, or every shopper is seen as the
  gateway.
- `storefront migrate` runs in an init container before each start (`migrate`).
- The probes watch the port and not `/store/status`: while timada is away the shop still
  shows its catalogue, and must stay reachable to say what it cannot do.

## Taking a later release

What the library does (reading the store, the cart, the checkout, the tags, the
languages) comes from timada's repository at the tag `Cargo.toml` names:

```toml
timada-storefront = { git = "https://github.com/timayz/timada", tag = "v0.1.2" }
```

Change the tag to the release you want, along with `topcoat` when that release moved
it, and build: cargo fetches the rest. The library still moves between releases, so
expect the build to name what to adapt.

Upgrade timada first, then the shop, the same day. A shop built on a later release
than the timada it reads comes up empty: `/store/status` says « connected », and only
the log says « this API key may not read … events ». A shop left on an earlier release
goes on showing the catalog and filling carts, and no more is promised: the release's
notes say, under *Upgrading*, what it cannot follow meanwhile
([Upgrading](https://github.com/timayz/timada#upgrading)).

The shop keeps its copy of the catalog across releases (`STORE_DB`, on the chart's
volume). When a release makes the library read something more of the shop (a country's
prices, a new setting), its first start reads the shop again from the beginning, by
itself: the pages serve the copy it had meanwhile, and `/store/status` shows
`lag_seconds` high, then falling. To ask for the same by hand, on a shop that is
stopped:

```sh
storefront resync     # the next start copies the shop again
```

### What a release asks of your own pages

The build names what the library changed. It cannot name what a release expects of the
scripts in your pages, so those are listed here, and in the release's notes under
*Upgrading*.

- **After v0.3.2: the payment form.** A shop made from the base up to v0.3.2 opens
  Stripe's form with `captureMethod: "manual"`, in `src/app/checkout/mod.rs` and in
  `src/app/cart/drawer.rs`. timada no longer opens a payment held as a whole: it asks
  for the hold method by method, so that the methods that cannot hold money (iDEAL,
  Bancontact) are offered too. Stripe wants the form and the payment to agree, so take
  the line out of both files when you take the release, and leave out of the form the
  methods timada leaves out of the payment:

  ```js
  elements = stripe.elements({
    mode: "payment",
    amount: Number(form.dataset.amount),
    currency: form.dataset.currency,
    // no captureMethod any more
    excludedPaymentMethodTypes: form.dataset.leftOut.split(","),
  });
  ```

  with `data-left-out=(timada_storefront::payments_left_out())` on the element the
  script reads (the checkout's form, the cart's drawer). The base's diff shows both.
  A shop that keeps the line most likely takes no payment: Stripe refuses to confirm,
  nothing is charged and no order is made. Do it in the same deployment as the
  dashboard's upgrade, or with payments off meanwhile.

- **Each deployment is checked.** From the release after v0.3.2 the shop tells the
  dashboard which build it runs, and ten minutes after it changed the dashboard reads
  each country you opened again, as a shopper there finds it: every address of the
  country's feed, the currency of the prices, and, on each product page, whether it
  offers what the feed says is in stock and is worded in the feed's language. It reads
  what the base's pages already say: `<html lang>` (`src/app/mod.rs`) and the product's
  structured data (`timada_storefront::product_ld`). Keep both if you rewrite those
  pages; a page that says neither is passed, not failed. What does not hold is mailed
  to the shop's managers. `make dev` is a debug build and says nothing, so your machine
  is never taken for a deployment, whatever key it holds.

What changed in the base's own files is yours to take or leave. Each release is one
commit and one tag in the template repository, so the difference between two of them is
what to look at:

```sh
git remote add base https://github.com/timayz/timada-storefront-template
git fetch base --tags
git diff v0.1.1 v0.1.2            # what the base changed
git diff v0.1.1 v0.1.2 | git apply --3way   # the same, onto your shop
```

`git apply --3way` leaves the usual conflict markers where you changed the same lines.

## Licence

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), as you prefer: the shop you write
from this is yours. The crates it builds on are timada's, under the
[Business Source License 1.1](https://github.com/timayz/timada/blob/main/LICENSE), which
lets you run them for shops you own.
