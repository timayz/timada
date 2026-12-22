//! `/research/{study_id}/countries`: the countries a niche is studied in,
//! side by side. One line a country with what its keywords come to, what a
//! click costs there, how hard its main keywords are, what one sale leaves
//! at that country's costs and who holds its first results; then the seeds,
//! each beside the seeds that stand for it elsewhere. Read from the read
//! model and from each study's own stream (`crate::study_countries`):
//! nothing is fetched, and nothing is paid.

use topcoat::{
    Result,
    context::{Cx, context},
    router::{href, page},
    view::{View, attributes, view},
};

use super::{country, require_owned, study_id, study_url};
use crate::app::research::row_verdict;
use crate::cluster::LocalReads;
use crate::components::table::{
    table, table_body, table_cell, table_head, table_header, table_row,
};
use crate::db::Db;
use crate::research::{format_click, format_ratio};
use crate::study_countries::{CountryReading, SeedReading, read_countries, seed_lines};
use crate::ui::{
    LINK, Shell, Tone, document, empty_state, icons, page_header, section_card, signed_money,
    status_badge,
};

/// One country, as the page words it.
struct CountryLine {
    id: String,
    name: String,
    /// `DE:de`, which a test reads.
    place: String,
    /// `DE · de`.
    searched_in: String,
    /// Whether it is the study the page was opened from.
    here: bool,
    verdict: &'static str,
    tone: Tone,
    main: i64,
    long_tail: i64,
    volume: i64,
    click: String,
    difficulty: String,
    leaves: String,
    break_even: String,
    ratio: String,
    needed: String,
    holders: Vec<(String, &'static str)>,
    /// Where its first results stand when no site is named.
    unheld: &'static str,
}

impl CountryLine {
    fn of(country: &CountryReading, here: &str) -> Self {
        let row = &country.row;
        let (verdict, tone) = row_verdict(row);
        let sale = country.judgement.sale;
        let dash = || "–".to_owned();
        Self {
            id: row.id.clone(),
            name: row.name.clone(),
            place: format!("{}:{}", row.country, row.language),
            searched_in: format!("{} · {}", row.country, row.language),
            here: row.id == here,
            verdict,
            tone,
            main: row.main_count,
            long_tail: row.long_tail_count,
            volume: row.kept_volume,
            click: row.avg_cpc_millis.map_or_else(dash, |millis| {
                format_click(millis as u64, &country.click_currency)
            }),
            difficulty: country
                .main_difficulty
                .map_or_else(dash, |difficulty| difficulty.to_string()),
            leaves: sale.map_or_else(dash, |sale| {
                signed_money(sale.margin.margin_cents(), &country.currency)
            }),
            break_even: sale
                .and_then(|sale| sale.margin.break_even_roas())
                .map_or_else(dash, format_ratio),
            ratio: country
                .judgement
                .price_per_click
                .map_or_else(dash, format_ratio),
            needed: sale
                .and_then(|sale| sale.needed_price_per_click)
                .map_or_else(dash, format_ratio),
            holders: country
                .holders
                .iter()
                .map(|site| {
                    (
                        site.domain.clone(),
                        match site.specialist {
                            Some(true) => "specialist",
                            Some(false) => "generalist",
                            None => "not marked",
                        },
                    )
                })
                .collect(),
            unheld: if row.main_count == 0 {
                "No main keyword yet"
            } else {
                "Not searched yet"
            },
        }
    }
}

/// A seed in one country, as its cell words it.
struct SeedCell {
    seed: String,
    /// `5,400 searches · $0.80 a click · difficulty 30`, or why there is
    /// none.
    figures: String,
    volume: Option<u64>,
}

impl SeedCell {
    fn of(seed: &SeedReading) -> Self {
        let figures = match &seed.figures {
            None => "no figure yet".to_owned(),
            Some(figures) => {
                let mut parts = Vec::new();
                parts.push(match figures.volume {
                    Some(volume) => format!("{volume} searches a month"),
                    None => "no volume".to_owned(),
                });
                if let Some(cents) = figures.cpc_usd_cents {
                    parts.push(format!("${} a click", timada_core::format_amount(cents)));
                }
                if let Some(difficulty) = figures.difficulty {
                    parts.push(format!("difficulty {difficulty}"));
                }
                parts.join(" · ")
            }
        };
        Self {
            seed: seed.seed.clone(),
            figures,
            volume: seed.figures.as_ref().and_then(|figures| figures.volume),
        }
    }
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let (study, user_id) = require_owned(cx).await?;
    let countries = read_countries(
        &context::<LocalReads>(cx).0,
        context::<Db>(cx),
        &user_id,
        study.origin(),
    )
    .await
    .map_err(topcoat::Error::from_anyhow)?;
    let lines: Vec<CountryLine> = countries
        .iter()
        .map(|country| CountryLine::of(country, &study.id))
        .collect();
    let seeds: Vec<(String, Vec<Option<SeedCell>>)> = seed_lines(&countries)
        .into_iter()
        .map(|(root, cells)| {
            (
                root,
                cells
                    .into_iter()
                    .map(|cell| cell.map(SeedCell::of))
                    .collect(),
            )
        })
        .collect();
    let heads: Vec<String> = lines.iter().map(|line| line.searched_in.clone()).collect();
    let alone = lines.len() < 2;
    let title = format!("{} · Countries", study.name);
    let back = study_url(cx, &study.id, None, None);
    let another = country::country_url(cx, &study.id, None, None);
    Ok(view! {
        document(
            title: &title,
            shell: Shell::page("research").follows("research"),
            page_header(
                title: "Countries side by side",
                subtitle: Some("The same niche where it is studied: each country as it was last scored, with its own keywords, its own cost per click, its own costs of a sale and its own first results."),
            )
            <p class="mb-4 flex flex-wrap gap-x-4 gap-y-1 text-sm">
                <a class=(LINK) href=(&back)>"Back to " (&study.name)</a>
                <a class=(LINK) href=(&another) data-countries-another="">"The same study for another country"</a>
            </p>
            if alone {
                empty_state(
                    title: "This niche is studied in one country",
                    hint: Some("Make the study again for another country to read the two side by side."),
                    symbol: Some(icons::RESEARCH),
                )
            } else {
                section_card(
                    title: Some("The niche, country by country"),
                    description: Some("A cost per click is the kept keywords' average by volume; the difficulty is the main keywords' average. What a sale leaves, the break-even return on ad spend and the price over a click's cost are worked out from what you said of each study's sale."),
                    attrs: attributes! { data-countries=(lines.len()) },
                    table(
                        table_header(
                            table_row(
                                table_head("Study")
                                table_head("Searched in")
                                table_head("Verdict")
                                table_head("Main")
                                table_head("Long tail")
                                table_head("Kept searches a month")
                                table_head("Cost per click")
                                table_head("Difficulty")
                                table_head("A sale leaves")
                                table_head("Break-even")
                                table_head("Price / CPC")
                                table_head("Needed")
                                table_head("First results held by")
                            )
                        )
                        table_body(
                            for line in &lines {
                                table_row(
                                    attrs: attributes! { data-country=(&line.place) data-country-verdict=(line.verdict) },
                                    table_cell(
                                        <a class=(LINK) href=(href!(super::index, study_id: line.id.clone()))>(&line.name)</a>
                                        if line.here {
                                            <span class="block text-xs text-muted-foreground">"this study"</span>
                                        }
                                    )
                                    table_cell((&line.searched_in))
                                    table_cell(status_badge(tone: line.tone, (line.verdict)))
                                    table_cell(attrs: attributes! { class="tabular-nums" data-country-main="" }, (line.main))
                                    table_cell(attrs: attributes! { class="tabular-nums" }, (line.long_tail))
                                    table_cell(attrs: attributes! { class="tabular-nums" data-country-volume="" }, (line.volume))
                                    table_cell(attrs: attributes! { class="tabular-nums" data-country-click="" }, (&line.click))
                                    table_cell(attrs: attributes! { class="tabular-nums" data-country-difficulty="" }, (&line.difficulty))
                                    table_cell(attrs: attributes! { class="tabular-nums" data-country-leaves="" }, (&line.leaves))
                                    table_cell(attrs: attributes! { class="tabular-nums" data-country-break-even="" }, (&line.break_even))
                                    table_cell(attrs: attributes! { class="tabular-nums" }, (&line.ratio))
                                    table_cell(attrs: attributes! { class="tabular-nums" }, (&line.needed))
                                    table_cell(
                                        attrs: attributes! { class="whitespace-normal" data-country-holders=(line.holders.len()) },
                                        if line.holders.is_empty() {
                                            <span class="text-muted-foreground">(line.unheld)</span>
                                        }
                                        for (domain, mark) in &line.holders {
                                            <span class="block" data-country-holder=(domain)>(domain) <span class="text-muted-foreground">" · " (*mark)</span></span>
                                        }
                                    )
                                )
                            }
                        )
                    )
                )
                section_card(
                    title: Some("Seed by seed"),
                    description: Some("Each seed of the niche's first study beside what stands for it in the other countries, with the seed's own searches a month, its cost per click in US dollars and its difficulty. A seed a country has of its own stands alone at the bottom."),
                    attrs: attributes! { id="seeds" data-seed-lines=(seeds.len()) },
                    table(
                        table_header(
                            table_row(
                                for head in &heads {
                                    table_head((head))
                                }
                            )
                        )
                        table_body(
                            for (root, cells) in &seeds {
                                table_row(
                                    attrs: attributes! { data-seed-line=(root) },
                                    for cell in cells {
                                        table_cell(
                                            attrs: attributes! { class="whitespace-normal align-top" },
                                            if let Some(cell) = cell {
                                                <span class="block font-medium" data-seed-there=(&cell.seed) data-seed-volume=(cell.volume.map(|volume| volume.to_string()).unwrap_or_default())>(&cell.seed)</span>
                                                <span class="block text-xs text-muted-foreground">(&cell.figures)</span>
                                            } else {
                                                <span class="text-muted-foreground">"–"</span>
                                            }
                                        )
                                    }
                                )
                            }
                        )
                    )
                )
            }
        )
    })
}
