//! The filters of a listing, under "Afficher les filtres": a price band
//! among seven fixed ones ("Filtrer par tarif") and, for each option the
//! merchant marked as a filter in the back office ("Couleur", "Taille"; the
//! colour alone until they choose) or fact of the products' tables
//! ("Matière"), a value among those the listed products come in, each a
//! link. The library reads them from the address and works out the links
//! ([`FilterPanel`]); this draws them. No JavaScript: the panel is a
//! `<details>`, open while a filter is on. The links are `nofollow`: a
//! narrowed listing shows the products of the plain one again, and search
//! engines are kept out of it.

use timada_storefront::{FacetValue, FilterPanel, Filters, ShopFilter};
use topcoat::{
    Result,
    context::Cx,
    view::{View, view},
};

use super::{money, words::t};

/// The bands, in cents, as the shop offers them in euros, and in the
/// currencies a unit of which is worth about as much (dollars, pounds,
/// francs).
pub const PRICE_BANDS: &[(i64, i64)] = &[
    (0, 5_000),
    (5_000, 7_000),
    (7_000, 10_000),
    (10_000, 15_000),
    (15_000, 25_000),
    (25_000, 50_000),
    (50_000, 200_000),
];

/// The bands a listing priced in `currency` offers, in its cents:
/// [`PRICE_BANDS`], ten times as wide in kronor and kroner and four times in
/// zlotys, whose unit is worth about that much less, so a band holds what
/// it holds in euros and its bounds stay round.
pub fn price_bands(currency: &str) -> Vec<(i64, i64)> {
    let times = match currency {
        "SEK" | "NOK" | "DKK" => 10,
        "PLN" => 4,
        _ => 1,
    };
    PRICE_BANDS
        .iter()
        .map(|(lo, hi)| (lo * times, hi * times))
        .collect()
}

/// The options a listing is narrowed by until the merchant chooses theirs.
pub const DEFAULT_FILTERS: &[&str] = &["Couleur"];

/// The options the shop's listings are narrowed by: the merchant's, or
/// [`DEFAULT_FILTERS`] while they never chose.
pub async fn shop_filters(cx: &Cx) -> Result<Vec<ShopFilter>> {
    timada_storefront::shop_filters(cx, DEFAULT_FILTERS).await
}

/// The panel of a listing: `link` is the page's own address for a filter
/// state, at its first page. The bands are those of the currency the
/// listing is priced in: the visitor's country's, when the shop prices it
/// apart, else the shop's own, which need not be the euro.
pub async fn panel(
    cx: &Cx,
    filters: &Filters,
    offered: &[(ShopFilter, Vec<FacetValue>)],
    link: impl Fn(&Filters) -> String,
) -> Result<FilterPanel> {
    let currency = timada_storefront::listing_currency(cx)
        .await?
        .unwrap_or_else(|| "EUR".to_owned());
    Ok(FilterPanel::build(
        filters,
        offered,
        &price_bands(&currency),
        |lo, hi| {
            t!(listing_price_band, from: money(lo, &currency).resolve(cx), to: money(hi, &currency).resolve(cx))
                .resolve(cx)
                .into_owned()
        },
        link,
    ))
}

/// The panel under a listing's heading.
#[topcoat::view::component]
pub async fn filter_panel(cx: &Cx, panel: &FilterPanel) -> Result<impl View> {
    Ok(view! {
        <details class="filters" data-filters="" open=(panel.active)>
            <summary>(t!(listing_filters))</summary>
            <div class="filters-body">
                <section>
                    <h3>(t!(listing_filter_by_price))</h3>
                    <ul class="chips">
                        for band in &panel.bands {
                            <li>
                                <a data-price-band=(&band.key) href=(&band.href) rel="nofollow"
                                    aria-current=(band.active.then_some("true"))>(&band.label)</a>
                            </li>
                        }
                    </ul>
                </section>
                for group in &panel.groups {
                    <section data-filter-group=(&group.filter.key)>
                        <h3>(t!(listing_filter_by, name: group.filter.label.to_lowercase()))</h3>
                        <ul class="chips">
                            for value in &group.links {
                                <li>
                                    <a data-filter=(&group.filter.key) data-filter-value=(&value.key)
                                        href=(&value.href) rel="nofollow"
                                        aria-current=(value.active.then_some("true"))>(&value.label)</a>
                                </li>
                            }
                        </ul>
                    </section>
                }
                if panel.active {
                    <p class="filters-clear">
                        <a data-filters-clear="" href=(&panel.clear)>(t!(listing_filters_clear))</a>
                    </p>
                }
            </div>
        </details>
    })
}

/// The filters a `GET` form must carry on, so sorting keeps them.
#[topcoat::view::component]
pub async fn filter_fields(cx: &Cx, filters: &Filters) -> Result<impl View> {
    Ok(view! {
        if let Some(min) = filters.min_price {
            <input type="hidden" name="min_price" value=(min)>
        }
        if let Some(max) = filters.max_price {
            <input type="hidden" name="max_price" value=(max)>
        }
        for (option, value) in &filters.options {
            <input type="hidden" name=(option) value=(value)>
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bands_follow_what_a_unit_of_the_currency_is_worth() {
        assert_eq!(price_bands("EUR"), PRICE_BANDS);
        assert_eq!(price_bands("GBP"), PRICE_BANDS);
        assert_eq!(price_bands("SEK")[0], (0, 50_000));
        assert_eq!(price_bands("PLN")[1], (20_000, 28_000));
    }
}
