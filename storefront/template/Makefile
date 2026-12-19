.PHONY: dev migrate preview

# The settings `make dev` and `make migrate` start with: one NAME=value a line,
# the names of the README's "Settings". Git ignores `*.local.env`, and so does
# the image. Another file for another store:
#   make dev SETTINGS=config/prod.local.env
SETTINGS ?= config/dev.local.env

# Reads $(SETTINGS) when it is there. A name left without a value is as if it
# were not in the file, so the setting keeps its default. A setting already in
# the environment wins over the file:
#   PORT=3460 make dev
load_settings = keep=$$(export -p); \
	set -a; [ ! -f "$(SETTINGS)" ] || eval "$$(grep -E '^[A-Za-z_][A-Za-z0-9_]*=.' "$(SETTINGS)")"; set +a; \
	eval "$$keep"

# The shop, at http://127.0.0.1:3457/ unless HOST and PORT say otherwise.
dev:
	@$(load_settings); \
	: "$${STORE_TOKEN:?write it to $(SETTINGS), or set it}"; \
	cargo run

# Prepares the local copy of the catalogue and exits, without reaching the store.
migrate:
	@$(load_settings); cargo run -- migrate

# The pages on a sample shop, with no store behind them: http://127.0.0.1:3457/preview
preview:
	cargo run -- preview
