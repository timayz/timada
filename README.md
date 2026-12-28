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
