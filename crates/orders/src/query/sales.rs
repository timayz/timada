//! A shop's sales over a period, summed from `orders_sales` and
//! `orders_sale_lines`: the rows the read-model subscription writes for each
//! order, one for the order and one a line, each read off the index on when
//! it was placed.
//!
//! What counts: an order counts from the moment it is placed (its money
//! held) and stops counting once cancelled. It counts in the period it was
//! placed in, and so do its refunds, whenever they were made: a period's
//! figures are those of the orders placed in it. Profit is told for the
//! orders that kept what every one of their goods cost, less what was
//! refunded on them.

use timada_core::db::{Connection, Db, FromRow, Value, execute, params_from_iter};

use crate::command::{OrderState, OrderStatus};
use crate::us_state::us_state;

/// The country whose sales are summed by state, as an address writes it.
pub const UNITED_STATES: &str = "US";

/// A span of time: from `from` (included) to `to` (excluded), in Unix
/// seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    pub from: i64,
    pub to: i64,
}

/// Writes what an order counts for, and what each of its lines does, inside
/// the transaction that writes its row. The lines follow the order: goods
/// replaced by others count as what was sent in their place, and goods the
/// shopper took their money back for count no more.
pub(crate) async fn settle_sale(
    tx: &Connection,
    tenant_id: &str,
    order: &OrderState,
) -> anyhow::Result<()> {
    let counted = order.status != OrderStatus::Cancelled;
    let shipping = &order.shipping;
    let tally = order.replacement_tally();
    execute(
        tx,
        "INSERT INTO orders_sales (tenant_id, order_id, placed_at, currency, counted,
            total_cents, refunded_cents, item_count, profit_cents, source, country, region,
            unfilled, replacements_offered, replacements_accepted, replacements_refunded,
            landing)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT (tenant_id, order_id) DO UPDATE SET
            counted = excluded.counted, refunded_cents = excluded.refunded_cents,
            total_cents = excluded.total_cents, item_count = excluded.item_count,
            profit_cents = excluded.profit_cents,
            country = excluded.country, region = excluded.region,
            unfilled = excluded.unfilled,
            replacements_offered = excluded.replacements_offered,
            replacements_accepted = excluded.replacements_accepted,
            replacements_refunded = excluded.replacements_refunded,
            landing = excluded.landing",
        params_from_iter([
            Value::from(tenant_id),
            Value::from(order.id.as_str()),
            Value::from(order.placed_at as i64),
            Value::from(order.currency.as_str()),
            Value::from(counted),
            Value::from(order.total_cents as i64),
            Value::from(order.refunded_cents as i64),
            Value::from(i64::from(order.item_count())),
            order.profit_cents().map_or(Value::Null, Value::from),
            order
                .source
                .as_ref()
                .map_or(Value::Null, |source| Value::from(source.channel())),
            Value::from(shipping.country.as_str()),
            (shipping.country == UNITED_STATES)
                .then(|| us_state(&shipping.postal_code, shipping.region.as_deref()))
                .flatten()
                .map_or(Value::Null, Value::from),
            Value::from(i64::from(tally.unfilled)),
            Value::from(i64::from(tally.offered)),
            Value::from(i64::from(tally.accepted)),
            Value::from(i64::from(tally.refunded)),
            // The page the shopper last arrived on.
            order
                .source
                .as_ref()
                .and_then(|source| source.last.landing.as_deref())
                .map_or(Value::Null, Value::from),
        ]),
    )
    .await?;
    // What each line left of what the lines the order holds were charged:
    // goods that left a paid order took their money with them.
    let profits = order.line_profits();
    for (n, line) in order.lines.iter().enumerate() {
        execute(
            tx,
            "INSERT INTO orders_sale_lines (tenant_id, order_id, line, placed_at,
                currency, counted, product_id, name, quantity, amount_cents, profit_cents,
                offer_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (tenant_id, order_id, line) DO UPDATE SET
                product_id = excluded.product_id, name = excluded.name,
                quantity = excluded.quantity, amount_cents = excluded.amount_cents,
                profit_cents = excluded.profit_cents, offer_id = excluded.offer_id
             WHERE product_id <> excluded.product_id OR name <> excluded.name
                OR quantity <> excluded.quantity OR amount_cents <> excluded.amount_cents
                OR profit_cents IS NOT excluded.profit_cents
                OR offer_id IS NOT excluded.offer_id",
            (
                tenant_id,
                order.id.as_str(),
                n as i64,
                order.placed_at as i64,
                order.currency.as_str(),
                counted,
                line.product_id.as_str(),
                line.name.as_str(),
                i64::from(line.quantity),
                line.amount_cents() as i64,
                profits.as_ref().map(|profits| profits[n]),
                order.line_offers.get(n).and_then(Option::as_deref),
            ),
        )
        .await?;
    }
    // Lines that left the order.
    execute(
        tx,
        "DELETE FROM orders_sale_lines WHERE tenant_id = ?1 AND order_id = ?2 AND line >= ?3",
        (tenant_id, order.id.as_str(), order.lines.len() as i64),
    )
    .await?;
    execute(
        tx,
        "UPDATE orders_sale_lines SET counted = ?3
         WHERE tenant_id = ?1 AND order_id = ?2 AND counted <> ?3",
        (tenant_id, order.id.as_str(), counted),
    )
    .await?;
    Ok(())
}

/// A period's sales in one currency.
#[derive(Debug, Clone, Default, PartialEq, Eq, FromRow)]
pub struct SalesTotals {
    pub currency: String,
    /// The orders that count.
    pub orders: i64,
    /// What they were paid, all together: goods, less discounts, plus
    /// shipping, VAT included.
    pub revenue_cents: i64,
    /// What went back to their shoppers.
    pub refunded_cents: i64,
    /// How many things they sold.
    pub items: i64,
    /// The orders placed and cancelled since, which count for nothing else.
    pub cancelled: i64,
    /// How many of the orders that count know what they left.
    pub costed_orders: i64,
    /// What those left, their refunds taken off.
    pub profit_cents: i64,
    /// The goods (a product and variant of one order) a supplier could not
    /// fill, in every order placed over the period, cancelled since or not:
    /// those are the sales at stake.
    pub unfilled: i64,
    /// Those of them the shopper was offered replacements for.
    pub replacements_offered: i64,
    /// Those the shopper took another product of the shop for: sales kept.
    pub replacements_accepted: i64,
    /// Those the shopper took their money back for.
    pub replacements_refunded: i64,
}

impl SalesTotals {
    /// The revenue once the refunds went back.
    pub fn net_cents(&self) -> i64 {
        self.revenue_cents - self.refunded_cents
    }

    /// What an order was paid on average; `None` without one.
    pub fn average_basket_cents(&self) -> Option<i64> {
        (self.orders > 0).then(|| self.revenue_cents / self.orders)
    }
}

/// The sales of a tenant over `period`, a row a currency it sold in, the
/// one most orders were paid in first.
pub async fn sales_totals(
    db: &Db,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<SalesTotals>> {
    db.fetch_all(SALES_TOTALS, (tenant_id, period.from, period.to))
        .await
}

/// See [`sales_totals`]. The rows come the currency most orders were paid
/// in first: orders count the same in every currency, amounts do not.
pub const SALES_TOTALS: &str = "SELECT currency,
        coalesce(sum(counted), 0) AS orders,
        coalesce(sum(total_cents * counted), 0) AS revenue_cents,
        coalesce(sum(refunded_cents * counted), 0) AS refunded_cents,
        coalesce(sum(item_count * counted), 0) AS items,
        coalesce(sum(1 - counted), 0) AS cancelled,
        coalesce(sum(CASE WHEN counted = 1 AND profit_cents IS NOT NULL THEN 1 ELSE 0 END), 0)
            AS costed_orders,
        coalesce(sum(CASE WHEN counted = 1 AND profit_cents IS NOT NULL
            THEN profit_cents - refunded_cents ELSE 0 END), 0) AS profit_cents,
        coalesce(sum(unfilled), 0) AS unfilled,
        coalesce(sum(replacements_offered), 0) AS replacements_offered,
        coalesce(sum(replacements_accepted), 0) AS replacements_accepted,
        coalesce(sum(replacements_refunded), 0) AS replacements_refunded
     FROM orders_sales INDEXED BY orders_sales_placed
     WHERE tenant_id = ?1 AND placed_at >= ?2 AND placed_at < ?3
     GROUP BY currency ORDER BY orders DESC, revenue_cents DESC, currency";

/// What one channel brought over a period, in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct SourceSales {
    pub currency: String,
    /// `source / medium` ([`OrderSource::channel`](crate::OrderSource::channel));
    /// `None` gathers the orders whose storefront did not say.
    pub source: Option<String>,
    pub orders: i64,
    pub revenue_cents: i64,
    pub refunded_cents: i64,
    pub costed_orders: i64,
    pub profit_cents: i64,
}

/// The sales of a tenant over `period` by the channel that brought the
/// shopper, the one that brought the most first.
pub async fn sales_by_source(
    db: &Db,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<SourceSales>> {
    db.fetch_all(SALES_BY_SOURCE, (tenant_id, period.from, period.to))
        .await
}

/// See [`sales_by_source`].
pub const SALES_BY_SOURCE: &str = "SELECT currency, source,
        count(*) AS orders,
        sum(total_cents) AS revenue_cents,
        sum(refunded_cents) AS refunded_cents,
        sum(CASE WHEN profit_cents IS NOT NULL THEN 1 ELSE 0 END) AS costed_orders,
        sum(CASE WHEN profit_cents IS NOT NULL THEN profit_cents - refunded_cents ELSE 0 END)
            AS profit_cents
     FROM orders_sales INDEXED BY orders_sales_placed
     WHERE tenant_id = ?1 AND placed_at >= ?2 AND placed_at < ?3 AND counted = 1
     GROUP BY currency, source ORDER BY revenue_cents DESC, source";

/// What the orders one channel brought to one page of the shop were paid
/// over a period, in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct LandingSales {
    pub currency: String,
    /// `source / medium`; `None` gathers the orders whose storefront did
    /// not say.
    pub source: Option<String>,
    /// The path of the shop the shopper last arrived on; `None` gathers the
    /// orders that do not say.
    pub landing: Option<String>,
    pub orders: i64,
    pub revenue_cents: i64,
}

/// The sales of a tenant over `period` by the page of the shop the shopper
/// landed on, a row a channel that brought them, the page that brought the
/// most first: where a channel sends the shoppers who buy.
pub async fn sales_by_landing(
    db: &Db,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<LandingSales>> {
    db.fetch_all(SALES_BY_LANDING, (tenant_id, period.from, period.to))
        .await
}

/// See [`sales_by_landing`]. One range of the index on when a sale was
/// placed.
pub const SALES_BY_LANDING: &str = "SELECT currency, source, landing,
        count(*) AS orders,
        sum(total_cents) AS revenue_cents
     FROM orders_sales INDEXED BY orders_sales_placed
     WHERE tenant_id = ?1 AND placed_at >= ?2 AND placed_at < ?3 AND counted = 1
     GROUP BY currency, source, landing
     ORDER BY revenue_cents DESC, source, landing";

/// What was delivered in one state of the United States over a period, in
/// one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct StateSales {
    pub currency: String,
    /// The state's two letters ([`us_state`]); `None` gathers the orders
    /// whose address does not tell.
    pub state: Option<String>,
    /// The orders that count: the number of sales.
    pub orders: i64,
    /// What they were paid, all together: goods, less discounts, plus
    /// shipping.
    pub revenue_cents: i64,
    /// What went back to their shoppers.
    pub refunded_cents: i64,
}

/// The sales of a tenant delivered in the United States over `period`, by
/// state, the one that brought the most first: what each state's sales tax
/// threshold is set against.
pub async fn sales_by_us_state(
    db: &Db,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<StateSales>> {
    db.fetch_all(SALES_BY_US_STATE, (tenant_id, period.from, period.to))
        .await
}

/// See [`sales_by_us_state`]. Read off the index led by the country: the
/// orders delivered elsewhere are not gone through.
pub const SALES_BY_US_STATE: &str = "SELECT currency, region AS state,
        count(*) AS orders,
        sum(total_cents) AS revenue_cents,
        sum(refunded_cents) AS refunded_cents
     FROM orders_sales INDEXED BY orders_sales_country
     WHERE country = 'US' AND tenant_id = ?1 AND placed_at >= ?2 AND placed_at < ?3
        AND counted = 1
     GROUP BY currency, region ORDER BY revenue_cents DESC, region";

/// What was delivered in one country over a period by the orders one
/// channel brought, in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct CountrySales {
    pub currency: String,
    /// The country's two letters, as the delivery address writes them;
    /// `None` gathers the orders written before the country was kept.
    pub country: Option<String>,
    /// `source / medium` ([`OrderSource::channel`](crate::OrderSource::channel));
    /// `None` gathers the orders whose storefront did not say.
    pub source: Option<String>,
    pub orders: i64,
    /// What they were paid, all together: goods, less discounts, plus
    /// shipping, VAT included.
    pub revenue_cents: i64,
    /// What went back to their shoppers.
    pub refunded_cents: i64,
    /// How many things they sold.
    pub items: i64,
    /// How many of them know what they left.
    pub costed_orders: i64,
    /// What those left, their refunds taken off.
    pub profit_cents: i64,
}

/// The sales of a tenant over `period` by the country they were delivered
/// in, a row a channel that brought the shopper: what a country's ad spend
/// is set against. The country that brought the most first.
pub async fn sales_by_country(
    db: &Db,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<CountrySales>> {
    db.fetch_all(SALES_BY_COUNTRY, (tenant_id, period.from, period.to))
        .await
}

/// See [`sales_by_country`]. One range of the index on when a sale was
/// placed: a shop's period, whatever the countries.
pub const SALES_BY_COUNTRY: &str = "SELECT currency, country, source,
        count(*) AS orders,
        sum(total_cents) AS revenue_cents,
        sum(refunded_cents) AS refunded_cents,
        sum(item_count) AS items,
        sum(CASE WHEN profit_cents IS NOT NULL THEN 1 ELSE 0 END) AS costed_orders,
        sum(CASE WHEN profit_cents IS NOT NULL THEN profit_cents - refunded_cents ELSE 0 END)
            AS profit_cents
     FROM orders_sales INDEXED BY orders_sales_placed
     WHERE tenant_id = ?1 AND placed_at >= ?2 AND placed_at < ?3 AND counted = 1
     GROUP BY currency, country, source
     ORDER BY revenue_cents DESC, country, source";

/// The next shop, after `after` in the order of their ids, with a sale
/// delivered in the United States since `from` (unix seconds; `""` starts
/// from the first): one step of a walk over the shops whose sales are set
/// against the states' thresholds.
pub async fn next_shop_selling_to_us(
    db: &Db,
    after: &str,
    from: i64,
) -> anyhow::Result<Option<String>> {
    let next: Option<(String,)> = db
        .fetch_optional(NEXT_SHOP_SELLING_TO_US, (after, from))
        .await?;
    Ok(next.map(|(tenant_id,)| tenant_id))
}

/// See [`next_shop_selling_to_us`]. A shop's older sales are gone through
/// before the next shop is reached: a year's, at most, once a pass.
pub const NEXT_SHOP_SELLING_TO_US: &str =
    "SELECT tenant_id FROM orders_sales INDEXED BY orders_sales_country
     WHERE country = 'US' AND tenant_id > ?1 AND placed_at >= ?2
     ORDER BY tenant_id LIMIT 1";

/// What one product sold over a period, in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ProductSales {
    pub currency: String,
    pub product_id: String,
    /// Its name on the last line sold.
    pub name: String,
    /// How many of it were sold.
    pub quantity: i64,
    /// What its lines were sold for, VAT included, before any discount on
    /// the order and without shipping.
    pub sales_cents: i64,
    /// How many of them know what they left.
    pub costed_quantity: i64,
    /// What those left; refunds are an order's and are not taken off here.
    pub profit_cents: i64,
}

/// The products a tenant sold the most of over `period` to the shoppers
/// who paid in `currency`, by what they were sold for, `limit` at most. A
/// currency at a time: amounts of two currencies do not rank against each
/// other, and one list cut at `limit` would hold the kronor and drop the
/// euros.
pub async fn best_sellers(
    db: &Db,
    tenant_id: &str,
    period: Period,
    currency: &str,
    limit: i64,
) -> anyhow::Result<Vec<ProductSales>> {
    db.fetch_all(
        BEST_SELLERS,
        (tenant_id, period.from, period.to, limit, currency),
    )
    .await
}

/// See [`best_sellers`].
pub const BEST_SELLERS: &str = "SELECT currency, product_id, max(name) AS name,
        sum(quantity) AS quantity,
        sum(amount_cents) AS sales_cents,
        sum(CASE WHEN profit_cents IS NOT NULL THEN quantity ELSE 0 END) AS costed_quantity,
        sum(coalesce(profit_cents, 0)) AS profit_cents
     FROM orders_sale_lines INDEXED BY orders_sale_lines_placed
     WHERE tenant_id = ?1 AND placed_at >= ?2 AND placed_at < ?3 AND counted = 1
        AND currency = ?5
     GROUP BY currency, product_id
     ORDER BY sales_cents DESC, product_id LIMIT ?4";

/// What one product sold over a period in the orders one channel brought,
/// in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ProductSourceSales {
    pub currency: String,
    pub product_id: String,
    /// Its name on the last line sold.
    pub name: String,
    /// `source / medium`; `None` gathers the orders whose storefront did
    /// not say.
    pub source: Option<String>,
    pub quantity: i64,
    /// What its lines were sold for, VAT included, before any discount on
    /// the order and without shipping.
    pub sales_cents: i64,
    /// How many of them know what they left, and what those were sold for.
    pub costed_quantity: i64,
    pub costed_sales_cents: i64,
    /// What those left; refunds are an order's and are not taken off here.
    pub profit_cents: i64,
}

/// What each product of a tenant sold over `period`, by the channel that
/// brought the shopper: what a channel's spend on a product is set against.
/// Every product sold in the period, a row a channel.
pub async fn sales_by_product_source(
    db: &Db,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<ProductSourceSales>> {
    db.fetch_all(SALES_BY_PRODUCT_SOURCE, (tenant_id, period.from, period.to))
        .await
}

/// See [`sales_by_product_source`]. Each line finds its order by the
/// order's whole key.
pub const SALES_BY_PRODUCT_SOURCE: &str = "SELECT l.currency AS currency,
        l.product_id AS product_id, max(l.name) AS name, s.source AS source,
        sum(l.quantity) AS quantity,
        sum(l.amount_cents) AS sales_cents,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.quantity ELSE 0 END) AS costed_quantity,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.amount_cents ELSE 0 END)
            AS costed_sales_cents,
        sum(coalesce(l.profit_cents, 0)) AS profit_cents
     FROM orders_sale_lines l INDEXED BY orders_sale_lines_placed
     JOIN orders_sales s INDEXED BY sqlite_autoindex_orders_sales_1
        ON s.tenant_id = l.tenant_id AND s.order_id = l.order_id
     WHERE l.tenant_id = ?1 AND l.placed_at >= ?2 AND l.placed_at < ?3 AND l.counted = 1
     GROUP BY l.currency, l.product_id, s.source
     ORDER BY sales_cents DESC, l.product_id, s.source";

/// What one product sold over a period in the orders delivered in one
/// country, by the channel that brought the shopper, in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct ProductCountrySales {
    pub currency: String,
    pub product_id: String,
    /// `source / medium`; `None` gathers the orders whose storefront did
    /// not say.
    pub source: Option<String>,
    pub quantity: i64,
    /// How many of them know what they left, what those were sold for and
    /// what they left.
    pub costed_quantity: i64,
    pub costed_sales_cents: i64,
    pub profit_cents: i64,
}

/// What each product of a tenant sold over `period` in the orders
/// delivered in `country` (two letters, upper case), a row a channel: what
/// a country's own campaign is tuned on, where the shop's sales whole
/// would let one country's prices and costs speak for another's.
pub async fn sales_by_product_in(
    db: &Db,
    tenant_id: &str,
    period: Period,
    country: &str,
) -> anyhow::Result<Vec<ProductCountrySales>> {
    db.fetch_all(
        SALES_BY_PRODUCT_IN,
        (tenant_id, period.from, period.to, country),
    )
    .await
}

/// See [`sales_by_product_in`]. The period's lines, each finding its order
/// by the order's whole key, as [`SALES_BY_PRODUCT_SOURCE`] does.
pub const SALES_BY_PRODUCT_IN: &str = "SELECT l.currency AS currency,
        l.product_id AS product_id, s.source AS source,
        sum(l.quantity) AS quantity,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.quantity ELSE 0 END) AS costed_quantity,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.amount_cents ELSE 0 END)
            AS costed_sales_cents,
        sum(coalesce(l.profit_cents, 0)) AS profit_cents
     FROM orders_sale_lines l INDEXED BY orders_sale_lines_placed
     JOIN orders_sales s INDEXED BY sqlite_autoindex_orders_sales_1
        ON s.tenant_id = l.tenant_id AND s.order_id = l.order_id
     WHERE l.tenant_id = ?1 AND l.placed_at >= ?2 AND l.placed_at < ?3 AND l.counted = 1
        AND s.country = ?4
     GROUP BY l.currency, l.product_id, s.source
     ORDER BY l.product_id, l.currency, s.source";

/// What the products of one category sold over a period in the orders
/// delivered in one country, in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct CategoryCountrySales {
    pub currency: String,
    /// `None` gathers what was sold of products in no category.
    pub category_id: Option<String>,
    pub costed_quantity: i64,
    pub costed_sales_cents: i64,
    pub profit_cents: i64,
}

/// [`sales_by_category`] for the orders delivered in `country` alone, with
/// what the lines that know what they left were sold for: a category's
/// break-even there.
pub async fn sales_by_category_in(
    db: &Db,
    tenant_id: &str,
    period: Period,
    country: &str,
) -> anyhow::Result<Vec<CategoryCountrySales>> {
    db.fetch_all(
        SALES_BY_CATEGORY_IN,
        (tenant_id, period.from, period.to, country),
    )
    .await
}

/// See [`sales_by_category_in`].
pub const SALES_BY_CATEGORY_IN: &str =
    "SELECT l.currency AS currency, pc.category_id AS category_id,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.quantity ELSE 0 END) AS costed_quantity,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.amount_cents ELSE 0 END)
            AS costed_sales_cents,
        sum(coalesce(l.profit_cents, 0)) AS profit_cents
     FROM orders_sale_lines l INDEXED BY orders_sale_lines_placed
     JOIN orders_sales s INDEXED BY sqlite_autoindex_orders_sales_1
        ON s.tenant_id = l.tenant_id AND s.order_id = l.order_id
     LEFT JOIN catalog_product_categories pc
        ON pc.tenant_id = l.tenant_id AND pc.product_id = l.product_id
     WHERE l.tenant_id = ?1 AND l.placed_at >= ?2 AND l.placed_at < ?3 AND l.counted = 1
        AND s.country = ?4
     GROUP BY l.currency, pc.category_id
     ORDER BY pc.category_id, l.currency";

/// The next shop, after `after` in the order of their ids, that ever sold
/// something (`""` starts from the first): one step of a walk over the
/// shops with sales, a seek each, however many lines each one has.
pub async fn next_shop_with_sales(db: &Db, after: &str) -> anyhow::Result<Option<String>> {
    let next: Option<(String,)> = db.fetch_optional(NEXT_SHOP_WITH_SALES, (after,)).await?;
    Ok(next.map(|(tenant_id,)| tenant_id))
}

/// See [`next_shop_with_sales`].
pub const NEXT_SHOP_WITH_SALES: &str =
    "SELECT tenant_id FROM orders_sale_lines INDEXED BY orders_sale_lines_placed
     WHERE tenant_id > ?1 ORDER BY tenant_id LIMIT 1";

/// The ids of the products a tenant sold the most units of since `from`
/// (unix seconds), the best first, `limit` at most: what its best sellers
/// are ranked from. Whatever the currency: a unit is a unit.
pub async fn best_selling_products(
    db: &Db,
    tenant_id: &str,
    from: i64,
    limit: i64,
) -> anyhow::Result<Vec<String>> {
    let rows: Vec<(String,)> = db
        .fetch_all(BEST_SELLING_PRODUCTS, (tenant_id, from, limit))
        .await?;
    Ok(rows.into_iter().map(|(product_id,)| product_id).collect())
}

/// See [`best_selling_products`].
pub const BEST_SELLING_PRODUCTS: &str =
    "SELECT product_id FROM orders_sale_lines INDEXED BY orders_sale_lines_placed
     WHERE tenant_id = ?1 AND placed_at >= ?2 AND counted = 1
     GROUP BY product_id
     ORDER BY sum(quantity) DESC, product_id LIMIT ?3";

/// What the products of one category sold over a period, in one currency.
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct CategorySales {
    pub currency: String,
    /// `None` gathers what was sold of products in no category.
    pub category_id: Option<String>,
    pub name: Option<String>,
    pub quantity: i64,
    pub sales_cents: i64,
    pub costed_quantity: i64,
    pub profit_cents: i64,
}

/// The sales of a tenant over `period` by category, as the catalog files
/// its products now (the catalog's `catalog_product_categories` and
/// `catalog_categories`, in the same database): a product in two categories
/// counts in both, so the rows do not add up to the period's sales.
pub async fn sales_by_category(
    db: &Db,
    tenant_id: &str,
    period: Period,
) -> anyhow::Result<Vec<CategorySales>> {
    db.fetch_all(SALES_BY_CATEGORY, (tenant_id, period.from, period.to))
        .await
}

/// See [`sales_by_category`].
pub const SALES_BY_CATEGORY: &str = "SELECT l.currency AS currency, c.id AS category_id,
        max(c.name) AS name,
        sum(l.quantity) AS quantity,
        sum(l.amount_cents) AS sales_cents,
        sum(CASE WHEN l.profit_cents IS NOT NULL THEN l.quantity ELSE 0 END) AS costed_quantity,
        sum(coalesce(l.profit_cents, 0)) AS profit_cents
     FROM orders_sale_lines l INDEXED BY orders_sale_lines_placed
     LEFT JOIN catalog_product_categories pc
        ON pc.tenant_id = l.tenant_id AND pc.product_id = l.product_id
     LEFT JOIN catalog_categories c ON c.tenant_id = pc.tenant_id AND c.id = pc.category_id
     WHERE l.tenant_id = ?1 AND l.placed_at >= ?2 AND l.placed_at < ?3 AND l.counted = 1
     GROUP BY l.currency, c.id
     ORDER BY sales_cents DESC, c.id";
