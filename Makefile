.PHONY: start cert cert.install up stop down dev reset migrate seed snapshot.chatounette aliexpress.places keywords storefront storefront.preview storefront.prod storefront.migrate storefront.template stripe.listen aliexpress.tunnel e2e e2e.cluster loadtest loadtest.compare limits wan lint fmt-check fmt test machete l10n check

# What `make seed` writes and `make storefront` reads: the key and the addresses
# of the seeded shop. Git ignores it.
STOREFRONT_SETTINGS := config/storefront.local.env

# Reads those settings into a recipe's shell. A setting in the environment wins
# over the file.
load_settings = keep=$$(export -p | grep ' STORE_' || true); \
	set -a; [ ! -f $(STOREFRONT_SETTINGS) ] || . "$(abspath $(STOREFRONT_SETTINGS))"; set +a; \
	eval "$$keep"

start: up dev

# The proxy's certificate: the development hosts, and the servers of `make e2e`
# (s<N>.timada.localhost), whose storefronts check it. Then
# `docker compose restart traefik`.
cert:
	mkdir -p .docker/traefik/certs
	sudo mkcert -key-file .docker/traefik/certs/timada.key -cert-file .docker/traefik/certs/timada.crt traefik.localhost timada.localhost storefront.localhost store.timada.localhost '*.timada.localhost'

cert.install:
		sudo mkcert -install

up:
	DOCKER_GID=$(getent group docker | cut -d: -f3) docker compose up -d --remove-orphans

stop:
	DOCKER_GID=$(getent group docker | cut -d: -f3) docker compose stop

down:
	DOCKER_GID=$(getent group docker | cut -d: -f3) docker compose down -v --rmi local --remove-orphans

# Build, serve, rebuild on change and live-reload. `topcoat dev` passes no
# arguments to the binary, so the config path travels through the environment
# and `serve` is the default subcommand. `serve` does not migrate: the store
# is migrated once here, and a migration added while this runs waits for
# `make migrate`.
dev: migrate
	TIMADA_CONFIG=config/dev.local.toml topcoat dev -p timada-dashboard

# Also removes what only meant something with that store: the storefront's copy
# of its catalogue, which would keep showing the old products, and its key.
reset:
	cargo run -p timada-dashboard -- --config config/dev.local.toml reset
	rm -f storefront.db* $(STOREFRONT_SETTINGS)

migrate:
	cargo run -p timada-dashboard -- --config config/dev.local.toml migrate

# Fills the "Chatounette" tenant with the snapshot in seeds/chatounette
# (taken by `make snapshot.chatounette`, pictures included), owned by the
# registered user OWNER names, links it to a test company unless it already
# has a company, connects it to the Stripe account of config/stripe.local.toml
# when there is one (see docs/payments.md), and writes the storefront's settings
# to STOREFRONT_SETTINGS. Runs with the server stopped; LIMIT loads only the first
# products of the snapshot (a quick seed for trying the shop), and the back office's
# lists catch up when the server next starts, so `make storefront` can follow at once:
#   OWNER=me@example.com make seed
#   LIMIT=200 OWNER=me@example.com make seed
seed:
	cargo run -p timada-dashboard -- --config config/dev.local.toml seed \
		--snapshot seeds/chatounette --tenant Chatounette --owner "$${OWNER:?set OWNER to the owner's e-mail}" \
		$${LIMIT:+--limit "$$LIMIT"} --no-catch-up --test-company \
		--storefront-url "$${STOREFRONT_URL-https://storefront.localhost}" \
		$(if $(wildcard config/stripe.local.toml),--stripe-file config/stripe.local.toml) \
		--pages storefront/pages --env-file $(STOREFRONT_SETTINGS)

# Reads AliExpress's lists of places again (one call per country, with your
# app's key) into crates/aliexpress/places.bin, which the next build embeds.
aliexpress.places:
	cargo run -p timada-dashboard -- --config config/dev.local.toml aliexpress-places

# Asks the keyword source for one seed (one paid call) and prints its keywords
# with what the call cost; without a seed, the countries it has keywords for:
#   SEED="arbre à chat" make keywords
#   SEED="cat tree" COUNTRY=US LANGUAGE=en LIMIT=200 make keywords
keywords:
	cargo run -p timada-dashboard -- --config config/dev.local.toml keywords \
		$${SEED:+"$$SEED"} $${COUNTRY:+--country "$$COUNTRY"} \
		$${LANGUAGE:+--language "$$LANGUAGE"} $${LIMIT:+--limit "$$LIMIT"}

# Takes the snapshot from the live shop, pictures included (see
# seeds/README.md); run again, it fetches only the pictures not there yet.
snapshot.chatounette:
	cargo run -p timada-catalog-import --bin woo-snapshot -- --site https://www.chatounette.com \
		--out seeds/chatounette --hide ventes-privees \
		--menu-order accessoires-pour-chat,couchage-chat,goodies-chat,jeux-pour-chat,transport-chat,toilette-chat,vetement-pour-chat \
		--tab-stop-at "À propos"

# The shop at https://storefront.localhost, listening on every interface so the
# compose Traefik reaches it, with the settings `make seed` wrote. A setting in the
# environment wins over the file, as for another tenant's key (STORE_TOKEN and
# STORE_MEDIA_URL, where the product pictures load from, are on its API keys page):
#   STORE_TOKEN=... STORE_MEDIA_URL=... make storefront
# It talks to one node's store API (127.0.0.1:4321) unless told otherwise; to
# go through Traefik's balancer over the cluster nodes instead:
#   STORE_ADDR=store.timada.localhost:4320 STORE_TLS_CA=/etc/ssl/certs/ca-certificates.crt ...
# Traefik reaches it from the Docker bridge, so its X-Forwarded-For names the
# shopper the dashboard limits sign-in codes for. STORE_API_URL is the dashboard
# the reviews, sign-ins and contact messages go to; the dev one unless set.
# PUBLIC_URL is the address the sitemap and robots.txt are written under.
storefront:
	@$(load_settings); \
	: "$${STORE_TOKEN:?run make seed first, or set it}"; \
	HOST=0.0.0.0 PORT=3457 TRUSTED_PROXIES=$${TRUSTED_PROXIES-172.16.0.0/12} STORE_API_URL=$${STORE_API_URL-https://timada.localhost} PUBLIC_URL=$${PUBLIC_URL-https://storefront.localhost} STORE_COOKIE_KEY=$$(printf 'local-dev-cookie-key-%.0s' 1 2) cargo run -p storefront

# The same shop at https://storefront.localhost, selling a tenant of the
# production platform (https://timada.co): its catalogue, its pictures, and real
# carts, orders and payments. The key and the picture address (it ends with the
# tenant's id) are on the tenant's API keys page there, kept in
# $(STOREFRONT_PROD_SETTINGS), which git ignores:
#   STORE_TOKEN=tk_...
#   STORE_MEDIA_URL=https://timada.co/media/<tenant id>
# The copy of the catalogue is kept apart from the dev shop's (storefront.prod.db),
# and so are the shopper cookies. A setting in the environment wins over the file.
STOREFRONT_PROD_SETTINGS := config/storefront.prod.local.env
storefront.prod:
	@keep=$$(export -p | grep ' STORE_' || true); \
	set -a; [ ! -f $(STOREFRONT_PROD_SETTINGS) ] || . "$(abspath $(STOREFRONT_PROD_SETTINGS))"; set +a; \
	eval "$$keep"; \
	: "$${STORE_TOKEN:?set it, or write it to $(STOREFRONT_PROD_SETTINGS)}"; \
	: "$${STORE_MEDIA_URL:?set it to the picture address of the API keys page, or write it to $(STOREFRONT_PROD_SETTINGS)}"; \
	HOST=0.0.0.0 PORT=3457 TRUSTED_PROXIES=$${TRUSTED_PROXIES-172.16.0.0/12} \
	STORE_ADDR=$${STORE_ADDR-timada.co:4321} STORE_TLS_CA=$${STORE_TLS_CA-/etc/ssl/certs/ca-certificates.crt} \
	STORE_DB=$${STORE_DB-storefront.prod.db} \
	STORE_API_URL=$${STORE_API_URL-https://timada.co} \
	PUBLIC_URL=$${PUBLIC_URL-https://storefront.localhost} \
	STORE_COOKIE_KEY=$$(printf 'local-prod-cookie-key-%.0s' 1 2) cargo run -p storefront

# The shop's pages on a sample shop, with nothing behind them: no timada, no
# key, no `make seed`. http://127.0.0.1:3458/preview lists every page in each
# state it can be in (docs/storefront.md, "Looking at the pages without a store").
# PREVIEW_STRIPE_KEY=pk_test_... shows Stripe's form on the checkout.
storefront.preview:
	PORT=$${PORT-3458} cargo run -p storefront -- preview

storefront.migrate:
	cargo run -p storefront -- migrate

# The shop as its template repository holds it (#865), written to a directory
# of its own, built and tested there outside the workspace, on this checkout's
# `timada-storefront`. A first build, so it takes a while.
storefront.template:
	scripts/storefront-template.sh "$$(mktemp -d)" --local --check

# Forwards Stripe's test payments and refunds to the shop `make seed` filled, until stopped;
# `stripe login` first, once (docs/payments.md). It goes to the dev server rather
# than https://timada.localhost, so the CLI does not trip over the mkcert certificate.
stripe.listen:
	@$(load_settings); \
	stripe listen \
		--events payment_intent.amount_capturable_updated,payment_intent.succeeded,payment_intent.canceled,charge.refunded \
		--forward-to http://localhost:3000/stripe/webhooks/$${STORE_TENANT_ID:?run make seed first, or set it}

# A public HTTPS address for AliExpress's pushes (its message push callback) to
# reach the dev server, until stopped; `ngrok config add-authtoken` first, once
# (docs/aliexpress.md, *Trying the pushes from a development machine*). Set
# NGROK_URL to the account's free static domain and the address survives a
# restart, so the App Console is told it once; it is read from the environment
# or from $(NGROK_SETTINGS), which git ignores:
#   echo NGROK_URL=https://quiet-fox.ngrok-free.app > config/ngrok.local.env
NGROK_SETTINGS := config/ngrok.local.env
aliexpress.tunnel:
	@keep=$$(export -p | grep ' NGROK_' || true); \
	set -a; [ ! -f $(NGROK_SETTINGS) ] || . "$(abspath $(NGROK_SETTINGS))"; set +a; eval "$$keep"; \
	ngrok http $${NGROK_URL:+--url=$$NGROK_URL} http://localhost:3000

# Browser tests on fresh databases behind the compose Traefik, with the compose
# dex container as the OIDC provider (`make up` first). Three servers run the
# spec files side by side, one Playwright worker each, at s0 to
# s2.timada.localhost (`make cert` names them); each logs to
# data/e2e/shard<N>.log. E2E_SHARDS=1 runs the suite on one server at
# https://timada.localhost instead, its output in the terminal.
e2e:
	scripts/e2e.sh

# The same tests on a cluster of three nodes, one spec file at a time. Traefik
# sends each request to the next node, so the page after a change is answered
# by a node that did not make it. It takes about four times as long; each node
# logs to data/e2e/node<N>.log.
e2e.cluster:
	E2E_NODES=3 scripts/e2e.sh

# Random shoppers on the three-node cluster through the storefront,
# on a platform made afresh under data/load (`make up` first); the arguments
# go to timada-loadtest (`ramp` by default):
#   make loadtest ARGS="soak --rate 5 --secs 1800"
loadtest:
	scripts/loadtest.sh $(ARGS)

# The same on two branches in turn, each built once in a checkout of its own,
# every run from the same seeded copy:
#   make loadtest.compare REFS="main my-branch" ARGS="soak --rate 10 --secs 420"
loadtest.compare:
	scripts/loadtest-compare.sh $(REFS) -- $(ARGS)

# What the rate limits cost: a flood of sign-ins on one node, alone and as
# one of three (docs/sizing.md has the figures).
limits:
	scripts/limits.sh

# Nine nodes in three regions on one machine, a delay between the regions:
# what a write, a sign-in and `/ready` take, and what a region cut off does
# (docs/sizing.md has the figures). Needs docker, kind, helm and kubectl:
#   nix shell nixpkgs#kind nixpkgs#kubernetes-helm nixpkgs#kubectl --command make wan
wan:
	scripts/wan.sh

# Run Clippy linter for code quality
lint:
	cargo clippy --workspace --all-targets --all-features -- -D warnings

# Check code formatting (fails if not formatted)
fmt-check:
	cargo fmt --all -- --check

# Auto-fix code formatting
fmt:
	cargo fmt --all

# Every test of the workspace. The cluster suite is sensitive to load: a
# `preaccept quorum not reached` on a busy machine is the machine, not the
# code; run it again alone.
test:
	cargo test --workspace

# Unused dependencies (cargo-machete is in the dev shell).
machete:
	cargo machete --with-metadata

# The storefront's sentences: a key a language lacks, one no page uses, an
# argument a page does not give.
l10n:
	cd storefront && topcoat l10n check

# The gate before a pull request: tests, lint, formatting, unused
# dependencies, the storefront's sentences. The browser suite (`make e2e`) needs the compose stack and is
# run separately.
check: test lint fmt-check machete l10n
	@echo "✓ All checks passed!"

