# Timada

A multi-tenant commerce platform in Rust: a dashboard where merchants run their
shops (catalog, orders, payments through Stripe, French invoicing, mail, reviews,
newsletters, automations, pages), a store API that headless storefronts read their
shop's events from, and a storefront library with a shop to start your own from
(`storefront/`). Every bounded context is event-sourced on
[evento](https://crates.io/crates/evento); the web layer is
[topcoat](https://crates.io/crates/topcoat).

It is released and runs shops: what a release stored, events and read-model tables,
is read by every later one. A stored event is never edited nor removed, and a
migration that shipped is never edited (*Evolving events* in `docs/architecture.md`).

## Working on it

The dev shell (`nix develop`, or direnv) holds the toolchain, Playwright, the Stripe
CLI, Tailwind and mkcert. Inside it:

```sh
make up          # Traefik, dex, MailDev and stripe-mock (compose)
make cert        # once: local certificates for *.localhost
make dev         # the dashboard at https://timada.localhost, rebuilt on change
make check       # tests, clippy, formatting, unused dependencies
make e2e         # the browser suite on three fresh servers at once (needs `make up`)
make e2e.cluster # the same suite on three nodes behind the balancer
```

The dashboard reads `config/dev.local.toml` (gitignored; start from
`config/default.toml`). It needs the root account, `[auth.root]`: an address and what
`cargo run -p timada-dashboard -- hash-password` prints for a password typed on its
standard input. Root signs in with that pair, and makes the administrators. With
`signup = "invitation"` under `[auth]`, nobody creates an account on their own: root
invites each address from the page of users. To fill a shop with a real catalogue and run the storefront
against it, see `seeds/README.md` and `docs/storefront.md`.

## Where things are

| | |
|---|---|
| `crates/*` | the bounded contexts (identity, tenancy, catalog, orders, discounts, invoicing, reviews, shoppers, newsletter, automations, pages, support, aliexpress, research, google, launch, proposals, writer), `timada-core` for what they share, `timada-storefront` for headless shops, `catalog-import` to fill a catalog from a snapshot, `loadtest` for crowds of random shoppers |
| `dashboard/` | the composition root: the web app, the store API, the subscriptions, the CLI (`serve`, `migrate`, `reset`, `seed`, `snapshot`) |
| `storefront/` | a shop on the storefront library with no brand and no colours, to start your own from; each release writes it to [timada-storefront-template](https://github.com/timayz/timada-storefront-template), the repository a merchant makes theirs from |
| `tests/e2e` | the Playwright suite |
| `docs/` | `architecture.md` first, then one file per area (`storefront`, `payments`, `invoicing`, `markets`, `mail`, `automations`, `aliexpress`, `keywords`, `google`, `launch`, `proposals`, `writer`, `mcp`, `loadtest`, `sizing`) |

## Releasing

Three workflows, as in the other timayz services:

- **Builder** (by hand) pushes `timayz/timada:builder` from `builder.Dockerfile`: the
  toolchain, the Tailwind and topcoat CLIs, and a first build of the dashboard. Run it
  once before the first release, and again when the toolchain or the topcoat version
  moves (the CLI versions are pinned in that file).
- **Release** (by hand) reads the commits since the last tag, bumps the crates'
  versions, writes the GitHub release and pushes the `v…` tag.
- **Publish** (on that tag) builds `Dockerfile` on top of the builder image and pushes
  `timayz/timada:<version>`: the `timada-dashboard` binary and its asset bundle, run as
  user 10001, with `/var/lib/timada` as the place for its data.

`helm/` deploys that image: a StatefulSet with one volume a node for the store, the
personal-data keys and the pictures (or the pictures in a bucket the nodes share,
`config.media.bucket`), the configuration from `values.yaml` (`config`,
written as the server's file) and the secrets as `TIMADA__…` variables
(`extraSecretEnv`). `replicas` is one node by default. With three, the chart writes the
`[cluster]` section itself: each pod is named to the others through a headless Service
(`timada-<i>.timada-headless`), its ordinal is its `node_id`, and the nodes talk over
mutual TLS, each pod with a certificate of its own from cert-manager's CSI driver
(`clusterCa`). The pods start together and are
updated one at a time, each serving a few seconds more (`preStopSeconds`) while the
Service stops sending it requests. A cluster takes a node more while it runs: `founders`
says how many it started with, the new pod waits over its empty volume, and a platform
administrator adds it on the cluster page (`values.yaml` has the steps). One cluster may also run over
several Kubernetes clusters, a release in each: `peers` then names every node as the others
reach it (on 7000 for the store, 7001 for the rest), `firstNodeId` numbers this
release's pods among them, and `clusterCa.secretName` gives them all one authority. `zones`
names the zones to run in instead, one node in each. Each pod takes its own name as its
`server.work_group`, so the background work on what a node created is done by that node
alone; `workGroups` names each pod's instead, and `config.server.work_group` gives them
all the same one.

Every change goes through a branch and a pull request; `make check` must be green
before one is opened.

## Upgrading

A dashboard and the shops it serves are upgraded apart: a shop is a repository of its
own, built on the library at a tag. One order works: **the dashboard first, then each
shop, the same day.**

1. **The dashboard.** Do what the release's notes say under *Upgrading* (the image's
   tag, a migration when there is one). With several nodes, let the roll go through in
   one go, at a quiet hour, and do not leave it half-way. While the nodes are of two
   releases, one not yet upgraded stops at the events the others write: an order placed
   through an upgraded node is an error page when the older one is asked for it, a
   shopper back from paying waits up to thirty seconds for their order, and a page drawn
   by one node and styled by another is not styled. Nothing is lost: each node catches
   up when it is upgraded.
2. **Each shop.** Change the tag in its `Cargo.toml`, change in its own pages what the
   release's notes ask, build and deploy. When the release reads something more of the
   shop, the first start copies the shop again by itself (`docs/storefront.md`,
   *What a released storefront reads*).

Never the shop first. A library newer than the dashboard asks for streams that
dashboard does not give: the shop comes up empty and stays so, `/store/status` says
« connected », and only its log says « this API key may not read … events ».

Between the two steps an older shop goes on showing the catalog and filling carts, and
no more is promised: what a release adds is for shops built on it. So until every shop
is on the release, leave alone what the notes say an older shop cannot follow. From
v0.3.2 to the release after it:

- an older shop takes no payment until its payment form is changed (the template's
  README, *Taking a later release*);
- do not open a country on *Markets*: its orders would be refused, the page showing
  one price and the payment another;
- do not record a United Kingdom VAT number or an IOSS number: the order page of a sale
  invoiced under them is an error;
- do not offer a replacement: the order page has no form to answer it, and the offer
  lapses;
- the choice about training crawlers is not followed.

The same release asks one thing more of the dashboard itself. A paid order that waits
with goods nobody will send is found through columns the release adds, written at the
order's next event: one already waiting when the node is upgraded is not marked on the
list of orders, its merchants are not mailed, and it is not refunded when the shop's
days are over. So on a store that holds paid orders, after `migrate`, run
`timada-dashboard rebuild orders` on each node (server stopped, one node at a time,
the others serving meanwhile). The same rebuild gives the sales from before the
upgrade their landing page: until it, the sales report's *By kind of channel* lists
them under no page.

The thresholds of the tuning rounds are kept a country at a time. A shop that saved
them under v0.3.2 before it had a campaign finds the defaults on its *Tuning* page:
set them again there, for each country that has a campaign or is about to.

A shop goes by the study linked last for a country and a language, read from a time
the release starts to keep, written at a study's next event. Where a shop was linked
two studies for the same country and language under an earlier release, the one that
was replaced can become the one the shop goes by again, as soon as either gets an
event (a rename is enough): its launch path and the drafts of its translations then
read the wrong study. On a store with such a shop, run
`timada-dashboard rebuild research` the same way.

## License

Timada is source-available, in two parts:

- **The storefront library and the shop to start from** (`crates/storefront/`,
  `storefront/`) are under [MIT](storefront/LICENSE-MIT) or
  [Apache 2.0](storefront/LICENSE-APACHE), as you prefer: the shop you write from
  them is yours. They build on the crates below, which you may run for your own shop.
- **Everything else** (the dashboard, the other crates, the chart, the tests and the
  tooling) is under the [Business Source License 1.1](LICENSE). You may read it,
  change it, and run it in production for shops you own, as many as you like.
  Offering it to others as a hosted or managed service needs a commercial license,
  and so does an agency hosting a shop for a client.
  Four years after a version is published, that version becomes AGPL-3.0-or-later.
