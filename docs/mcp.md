# The MCP server

An assistant that knows the method can do much of a launch: name the
categories, describe the products, read the reports and say what to change.
The dashboard's MCP server is what it reads and writes through.

Judgment stays with a person. Every writing tool ends in a
[proposal](proposals.md) that waits for approval. No tool approves,
publishes, refunds, or touches payments or secrets.

The protocol and the tools are `dashboard/src/mcp.rs` and
`dashboard/src/mcp/tools.rs`; the keys are in `crates/tenancy`
(`command/agent_key.rs`).

## Turning it on (operator)

```toml
[mcp]
enabled = true
```

Off by default: `POST /mcp` then answers 404 and no page offers a key.

## A key (user)

On **Account → Agent keys** a user makes a key: a label, and for each shop
they are a member of, the permissions the key gets there, among the ones
they hold. The token (`mk_…`) is shown once.

- **Never wider than its user.** A key is made only with permissions the
  user holds in the shop. On every call the user's own permission is
  checked again: a member who lost a permission, or left the shop, takes
  the key's reach with them.
- **Withdrawn at any time**, from the same page. The next call is turned
  away.
- **Twenty keys a user**, twenty shops a key.
- **Last use and log.** The page shows the last day a key was used, how
  many calls it made that day, and its last twenty, refused ones marked.

## Connecting a client

The server speaks MCP over HTTP at `POST {dashboard}/mcp`, one JSON-RPC
request a call, answered in the response body. It keeps no session and
streams nothing, so any node answers any call.

```json
{
  "mcpServers": {
    "timada": {
      "type": "http",
      "url": "https://timada.example/mcp",
      "headers": { "Authorization": "Bearer mk_…" }
    }
  }
}
```

| Request | Answer |
|---|---|
| `initialize` | The protocol revision (the client's when it is `2025-06-18`, `2025-03-26` or `2024-11-05`, else `2025-06-18`), `tools` as the one capability |
| `ping` | `{}` |
| `tools/list` | The tools below, each with its JSON schema |
| `tools/call` | The tool's answer as one text block of JSON; a refusal as text with `isError: true` |
| a notification | 202, no answer |

| Status | When |
|---|---|
| 401 | no key, or one that does not stand |
| 429 | more than 30 calls of a tool in a minute with one key, every node together |
| 400 | not JSON, or not a request (batches are not taken) |

## The tools

A tool about a shop takes the shop's slug as `shop`; `list_shops` names the
slugs. It needs its permissions both of the key and of the key's user.

### Reading

| Tool | Answers | Needs |
|---|---|---|
| `list_shops` | The shops the key covers, with what it may do in each | none |
| `list_categories` | A shop's categories, their tree and product counts | `products:read` |
| `list_products` | A shop's products, 100 at most, by search, category or status | `products:read` |
| `get_product` | One product: texts, prices, kept out of ads, margin and break-even | `products:read` |
| `sales_report` | Orders, revenue, refunds, profit and Google Ads cost over the last days | `orders:read` |
| `ads_report` | Google Ads: totals, campaigns, ad groups, products, searches; then the first campaign's ad groups (ids, what a click is paid), devices and excluded searches | `orders:read` |
| `search_console` | Clicks, impressions, position, top queries and pages | `pages:read` |
| `merchant_center` | How many products Google accepts, looks at, refuses | `pages:read` |
| `launch_path` | Every step of [the launch path](launch.md), with what was found | `orders:read` |
| `checkpoints` | The target, the checkpoints read, the next one | `orders:read` |
| `list_offers` | A shop's checkout offers, active or not, and how many single units sold at each one's price since it was created | `discounts:read` |
| `list_discounts` | A shop's discount codes, active or not, and how many orders used each | `discounts:read` |
| `list_studies` | The niche studies of the key's user | none |
| `list_proposals` | What waits for a person on a shop | `proposals:prepare` |

Amounts are text with two decimals (`19.90`), beside their currency.

### Preparing

Each answers with the id of the proposal it prepared, which waits under
**Proposals** on the dashboard. Nothing changes in the shop until a person
with the right to approve does.

| Tool | Proposes | Needs |
|---|---|---|
| `propose_product_change` | A product's name, description, search engines' title and description, price | `proposals:prepare`, `products:read` |
| `propose_product_changes` | The same for many products in one call, a hundred at most: prices (a variant's too) and search engines' title and description | `proposals:prepare`, `products:read` |
| `propose_category_change` | A category's name, description, text below the products, search engines' title and description | `proposals:prepare`, `products:read` |
| `propose_category` | A new category, created as a draft once approved | `proposals:prepare`, `products:read` |
| `propose_ads_exclusion` | A product kept out of ads; it stays in the shop | `proposals:prepare`, `orders:read` |
| `propose_import` | AliExpress products, by number or address, imported as drafts into a category; ten a call at most | `proposals:prepare`, `products:read` |
| `propose_offer` | A checkout offer to create (a product, a price, a last day), or one to stop | `proposals:prepare`, `discounts:read` |
| `propose_discount` | A discount code to create (a percentage or an amount, dates, limits), or one to stop | `proposals:prepare`, `discounts:read` |
| `propose_ads_bid` | In the first Shopping campaign: what a click of an ad group is paid at most, or a kind of device's adjustment | `proposals:prepare`, `orders:read` |
| `propose_ads_negative_term` | A search the first Shopping campaign no longer shows for, as typed | `proposals:prepare`, `orders:read` |
| `propose_ads_campaign` | The first Shopping campaign, or the Search campaign on the shop's name: the settings given, the dashboard's own for the rest | `proposals:prepare`, `orders:read` |

A proposal an agent prepared says so: it is prepared under the key's user,
and its source reads `agent {the key's label}`, which the waiting list is
grouped by. What the shop would refuse (a price that is no amount, a name
too long) is told to the agent in the shop's words, and nothing is
prepared.

`propose_product_changes` prepares one proposal a product, all in one
[batch](proposals.md#batches-and-marks) the waiting list shows and answers
together, with the reason said once. Its answer lists what was prepared
and, under `left_out`, each product the shop would refuse with why: the
others are prepared all the same. A price at which a sale would lose
money, where the product's cost is known, is prepared but marked
(`marked`): a person approves it by itself, not with the rest of the
batch. A single `propose_product_change` is marked the same way.

`propose_import` reads each product from AliExpress when it prepares
its proposal, as the shop's own import would: the proposal says its
picture, what the supplier charges and for delivery, the price the shop's
rule gives it, and what a sale would then leave. So:

- one proposal a product, all in one batch; approving one asks
  `aliexpress:manage`, as importing by hand does;
- once approved it goes through the import that exists
  ([AliExpress](aliexpress.md)): a draft, priced by the shop's rule, filed
  in the category. Nothing an agent imports is published;
- a product the shop sells already, one being imported, and one AliExpress
  does not sell are named under `left_out`;
- each read takes a call from the part of the day's calls the products'
  sweep spends (see *Keeping in step* in [AliExpress](aliexpress.md)); when none is left the
  product is left out with how long to wait, never queued.

An offer or a discount an agent prepares is created, once approved,
through the command its page uses, by a member who holds
`discounts:manage`:

- `propose_offer` says what the offer leaves on the product where its
  cost is known (`leaves`), and prepares none that would sell below cost;
- an offer always says its last day, which the person reads on the
  proposal;
- a proposal writes no crossed-out price: what a shop may show as a
  reduction (the rules on announced price reductions, Merchant Center's on
  prices that match the page) is the merchant's to decide;
- a shop holds twenty offers at most: one more is refused when it is
  prepared, and again when it is approved, since what waits holds no
  place;
- an order does not name the offer a unit was priced by, so `list_offers`
  counts the single units of the product sold at exactly the offer's price
  since it was created.

The ads tools prepare what a [tuning round](google.md#tuning-rounds-692) and the campaigns
page prepare, of the same kind about the same subject. So:

- approving one still asks `ads:manage` of a person;
- a bid and an excluded search are refused while the campaign does not
  run or is in its first three weeks, as a round is;
- a campaign is refused, with what is missing, while the shop is not
  ready for it, and while one waits already;
- when a round and an agent each prepared a bid for one ad group, the
  agent is told (`also_waiting`), and once one is approved the other is
  found out of date: it was prepared against a bid that no longer holds.

## What is not there yet

The issue (#695) lists more than this first set; the server is made to
grow a tool at a time (`TOOLS` and `call` in `tools.rs`).

- The tools that spend money: a keyword fetch, a text draft (#694). They
  need the caps of the user and of the platform held around an agent's
  calls.
- A search of the supplier (`search_supplier`): it waits for the search
  itself (#693). Until then `propose_import` takes the products' numbers
  or addresses.
- A study's hand checks.
- A call's arguments in the log: it keeps the tool, the shop and whether it
  was answered.
