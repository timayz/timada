//! A period's sales by the kind of channel that brought the shopper: paid
//! search, a search engine's own results, an AI assistant, a social
//! network, a mail, another site, or nothing said
//! ([`timada_orders::channel_kind`]). The assistants are read one by one,
//! and each kind, each assistant, by the products its orders bought and
//! the pages of the shop its shoppers landed on.
//!
//! Only orders are read: the shop counts no visits, so a channel that
//! brings visitors who do not buy shows nowhere here. And only what an
//! arrival says: an assistant that opens the shop without a referrer or a
//! campaign parameter counts under "Direct or not told", with the shoppers
//! who did not allow measuring.

use std::collections::BTreeMap;

use timada_orders::{
    Channel, ChannelKind, LandingSales, ProductSourceSales, SourceSales, channel_kind,
};

/// What the orders of a kind of channel, or of one assistant, add up to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sums {
    pub orders: i64,
    pub revenue_cents: i64,
    pub refunded_cents: i64,
    pub costed_orders: i64,
    pub profit_cents: i64,
}

impl Sums {
    fn add(&mut self, source: &SourceSales) {
        self.orders += source.orders;
        self.revenue_cents += source.revenue_cents;
        self.refunded_cents += source.refunded_cents;
        self.costed_orders += source.costed_orders;
        self.profit_cents += source.profit_cents;
    }

    /// What the orders left; `None` unless every one of them says.
    pub fn whole_profit_cents(&self) -> Option<i64> {
        (self.orders > 0 && self.costed_orders == self.orders).then_some(self.profit_cents)
    }
}

/// One kind of channel over the period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindRow {
    pub kind: ChannelKind,
    pub sums: Sums,
}

/// One assistant over the period.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantRow {
    pub name: &'static str,
    pub sums: Sums,
}

/// What the orders of a kind of channel bought of one product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoughtRow {
    pub channel: Channel,
    pub product_id: String,
    pub name: String,
    pub quantity: i64,
    /// What its lines were sold for, VAT included, before any discount on
    /// the order and without shipping.
    pub sales_cents: i64,
    pub costed_quantity: i64,
    /// What the lines that kept their costs left.
    pub profit_cents: i64,
}

impl BoughtRow {
    /// What it left; `None` unless everything sold of it says.
    pub fn whole_profit_cents(&self) -> Option<i64> {
        (self.quantity > 0 && self.costed_quantity == self.quantity).then_some(self.profit_cents)
    }
}

/// What the orders of a kind of channel that landed on one page were paid.
/// In the currency they were paid in: a page's orders are not converted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandingRow {
    pub channel: Channel,
    pub currency: String,
    /// The path of the shop; `None` gathers the orders that do not say.
    pub landing: Option<String>,
    pub orders: i64,
    pub revenue_cents: i64,
}

/// A period's sales by kind of channel, in one currency (the landing pages
/// apart, each row in its own).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KindReport {
    /// A row a kind that brought an order, in the order of
    /// [`ChannelKind::ALL`].
    pub rows: Vec<KindRow>,
    /// A row an assistant that brought an order, the one that brought the
    /// most first.
    pub assistants: Vec<AssistantRow>,
    /// The products each kind, each assistant, sold: the best sold first.
    pub products: Vec<BoughtRow>,
    /// The pages each kind, each assistant, landed on: the one that
    /// brought the most orders first.
    pub landings: Vec<LandingRow>,
}

impl KindReport {
    /// The sums of one kind; `None` when it brought no order.
    pub fn kind(&self, kind: ChannelKind) -> Option<&Sums> {
        self.rows
            .iter()
            .find(|row| row.kind == kind)
            .map(|row| &row.sums)
    }

    /// What every kind was paid, together.
    pub fn revenue_cents(&self) -> i64 {
        self.rows.iter().map(|row| row.sums.revenue_cents).sum()
    }

    /// The part of the revenue one kind brought, in hundredths of a
    /// percent; `None` when nothing was sold.
    pub fn share_bps(&self, kind: ChannelKind) -> Option<i64> {
        let all = self.revenue_cents();
        let part = self.kind(kind).map_or(0, |sums| sums.revenue_cents);
        (all > 0).then(|| (part * 10_000 + all / 2) / all)
    }

    /// The products the orders of `kind` bought.
    pub fn products_of(&self, kind: ChannelKind) -> impl Iterator<Item = &BoughtRow> {
        self.products
            .iter()
            .filter(move |row| row.channel.kind == kind)
    }

    /// The pages the orders of `kind` landed on.
    pub fn landings_of(&self, kind: ChannelKind) -> impl Iterator<Item = &LandingRow> {
        self.landings
            .iter()
            .filter(move |row| row.channel.kind == kind)
    }
}

/// The report from the period's sales by source (`sources`) and by product
/// and source (`sold`), both already counted in `currency` where a rate
/// says, and its sales by landing page, as they were paid.
pub fn kind_report(
    sources: &[SourceSales],
    sold: &[ProductSourceSales],
    landed: &[LandingSales],
    currency: &str,
) -> KindReport {
    let mut kinds: BTreeMap<ChannelKind, Sums> = BTreeMap::new();
    let mut assistants: BTreeMap<&'static str, Sums> = BTreeMap::new();
    for source in sources.iter().filter(|row| row.currency == currency) {
        let channel = channel_kind(source.source.as_deref());
        kinds.entry(channel.kind).or_default().add(source);
        if let Some(name) = channel.assistant {
            assistants.entry(name).or_default().add(source);
        }
    }
    let mut assistants: Vec<AssistantRow> = assistants
        .into_iter()
        .map(|(name, sums)| AssistantRow { name, sums })
        .collect();
    assistants.sort_by(|a, b| {
        (b.sums.revenue_cents, b.sums.orders, a.name).cmp(&(
            a.sums.revenue_cents,
            a.sums.orders,
            b.name,
        ))
    });

    let mut products: BTreeMap<(Channel, &str), BoughtRow> = BTreeMap::new();
    for line in sold.iter().filter(|row| row.currency == currency) {
        let channel = channel_kind(line.source.as_deref());
        let row = products
            .entry((channel, line.product_id.as_str()))
            .or_insert_with(|| BoughtRow {
                channel,
                product_id: line.product_id.clone(),
                name: line.name.clone(),
                quantity: 0,
                sales_cents: 0,
                costed_quantity: 0,
                profit_cents: 0,
            });
        row.quantity += line.quantity;
        row.sales_cents += line.sales_cents;
        row.costed_quantity += line.costed_quantity;
        row.profit_cents += line.profit_cents;
    }
    let mut products: Vec<BoughtRow> = products.into_values().collect();
    products.sort_by(|a, b| {
        (a.channel, b.sales_cents, &a.product_id).cmp(&(b.channel, a.sales_cents, &b.product_id))
    });

    let mut landings: BTreeMap<(Channel, &str, Option<&str>), LandingRow> = BTreeMap::new();
    for page in landed {
        let channel = channel_kind(page.source.as_deref());
        let row = landings
            .entry((channel, page.currency.as_str(), page.landing.as_deref()))
            .or_insert_with(|| LandingRow {
                channel,
                currency: page.currency.clone(),
                landing: page.landing.clone(),
                orders: 0,
                revenue_cents: 0,
            });
        row.orders += page.orders;
        row.revenue_cents += page.revenue_cents;
    }
    let mut landings: Vec<LandingRow> = landings.into_values().collect();
    landings.sort_by(|a, b| {
        (
            a.channel,
            b.orders,
            b.revenue_cents,
            &a.landing,
            &a.currency,
        )
            .cmp(&(
                b.channel,
                a.orders,
                a.revenue_cents,
                &b.landing,
                &b.currency,
            ))
    });

    KindReport {
        rows: ChannelKind::ALL
            .into_iter()
            .filter_map(|kind| kinds.remove(&kind).map(|sums| KindRow { kind, sums }))
            .collect(),
        assistants,
        products,
        landings,
    }
}
